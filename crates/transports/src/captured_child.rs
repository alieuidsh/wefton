use std::io::{Read, Write};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use wefton_contracts::child_env::{child_env, validate_child_env};
use wefton_contracts::platform_records::{
    ClockEvidence, PlatformDeadline, interface_revision, schema_version,
};
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseMode, TreeCloseRequest,
};
use wefton_execution_ports::process::{ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};

pub const SPAWN_CONFIRM_TIMEOUT_MS: u64 = 10_000;

pub fn default_max_output_bytes() -> u64 {
    16 * 1024 * 1024
}

pub fn stderr_tail_chars() -> usize {
    8192
}

pub fn default_result_grace_ms() -> u64 {
    30_000
}

pub fn abort_ack_bound_ms() -> u64 {
    500
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureOutcome {
    Exited,
    Signalled(String),
    TimedOut,
    Cancelled,
    OutputLimit,
    SpawnError,
    ResumeMissing,
}

#[derive(Clone, PartialEq, Eq)]
pub struct CaptureRequest {
    pub command: String,
    pub argv: Vec<String>,
    pub cwd: std::path::PathBuf,
    pub env: wefton_contracts::child_env::ChildEnvironment,
    pub exact_env: bool,
    pub input: Option<Vec<u8>>,
    pub timeout_ms: u64,
    pub spawn_timeout_ms: Option<u64>,
    pub max_output_bytes: Option<u64>,
    pub result_grace_ms: u64,
    pub stop_on_result: bool,
    pub result_is_json: bool,
    pub result_event: Option<String>,
    pub event_type_field: Option<String>,
    pub fallback_type_field: Option<String>,
}

impl std::fmt::Debug for CaptureRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptureRequest")
            .field("command", &self.command)
            .field("argv", &self.argv)
            .field("cwd", &self.cwd)
            .field("env", &format_args!("<redacted>"))
            .field("exact_env", &self.exact_env)
            .field("input", &format_args!("<redacted>"))
            .field("timeout_ms", &self.timeout_ms)
            .field("spawn_timeout_ms", &self.spawn_timeout_ms)
            .field("max_output_bytes", &self.max_output_bytes)
            .field("result_grace_ms", &self.result_grace_ms)
            .field("stop_on_result", &self.stop_on_result)
            .field("result_is_json", &self.result_is_json)
            .field("result_event", &self.result_event)
            .field("event_type_field", &self.event_type_field)
            .field("fallback_type_field", &self.fallback_type_field)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportEventMark {
    pub event_type: String,
    pub timestamp: std::time::SystemTime,
}

/// Report a measured stop before cleanup can retire its evidence. A memory
/// stop lets a surviving turn go
/// on: when the root is alive or exited zero, a killed child (a compiler
/// the kernel took for memory) is no reason to lose the turn. Returns the
/// stop to note then, and the caller notes the kill once for the leader
/// with [`memory_kill_note`]. Any other stop, and a memory stop whose
/// root died of it, fail as before.
pub(crate) fn check_limit_stop_or_note(
    stop: Option<wefton_execution_ports::process::LimitStop>,
    root_survived: bool,
) -> Result<Option<wefton_execution_ports::process::LimitStop>, WeftonError> {
    use wefton_execution_ports::process::LimitResource;
    match stop {
        None => Ok(None),
        Some(stop) if stop.resource == LimitResource::Memory && root_survived => Ok(Some(stop)),
        Some(stop) => Err(stop.failure()),
    }
}

/// The once-per-turn note that something in the turn's scope was killed
/// for memory while the turn goes on. The leader reads it as a progress
/// detail; the turn's own outcome stands beside it.
pub(crate) fn memory_kill_note(stop: &wefton_execution_ports::process::LimitStop) -> JsonValue {
    let mut detail = std::collections::BTreeMap::from([
        (
            "kind".to_string(),
            JsonValue::String("scope_memory_kill".to_string()),
        ),
        (
            "text".to_string(),
            JsonValue::String(
                "Something in the turn's scope was killed for memory; the turn goes on / 回合範圍內有處理程序因記憶體不足被終止；回合繼續"
                    .to_string(),
            ),
        ),
    ]);
    if let Some(observed) = stop.observed {
        detail.insert(
            "observedBytes".to_string(),
            JsonValue::Number(JsonNumber::from_u64(observed)),
        );
    }
    if let Some(budget) = stop.budget {
        detail.insert(
            "budgetBytes".to_string(),
            JsonValue::Number(JsonNumber::from_u64(budget)),
        );
    }
    JsonValue::Object(detail)
}

pub trait CaptureObserver {
    fn on_started(&mut self, _tree: &ProcessTreeIdentity) -> Result<(), WeftonError> {
        Ok(())
    }
    fn on_input_ready(&mut self) {}
    fn before_cleanup(
        &mut self,
        _process: &dyn ProcessPort,
        _tree: &ProcessTreeIdentity,
        _exit_code: Option<i32>,
    ) -> Result<(), WeftonError> {
        Ok(())
    }
    fn on_spawn_refused(&mut self, _error: &WeftonError) -> Result<(), WeftonError> {
        Ok(())
    }
    fn on_activity(&mut self);
    fn on_stderr_chunk(&mut self, _bytes: &[u8]) {}
    fn on_stderr(&mut self, _tail: &str) -> bool;
    fn on_event(&mut self, _event: &wefton_foundation::core_error::JsonValue);
    fn on_transport_event(&mut self, _mark: &crate::captured_child::TransportEventMark);
    fn is_final_result(&mut self, _stdout: &str) -> bool;
    fn on_result(&mut self) -> bool;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureResult {
    pub outcome: crate::captured_child::CaptureOutcome,
    pub exit_code: Option<i32>,
    pub os_error_code: Option<String>,
    pub stdout: String,
    pub stderr_tail: String,
    pub duration_ms: u64,
    pub result_grace_expired: bool,
    pub cleanup: wefton_execution_ports::bounded_run::BoundedCleanup,
}

impl CaptureResult {
    pub(crate) fn cleanup_status(&self) -> wefton_contracts::turn_contract::CleanupStatus {
        use wefton_contracts::turn_contract::CleanupStatus;
        if self.cleanup == wefton_execution_ports::bounded_run::BoundedCleanup::VerifiedDead {
            CleanupStatus::VerifiedStopped
        } else {
            CleanupStatus::CleanupUnconfirmed
        }
    }
}

pub fn run_captured(
    process: &dyn wefton_execution_ports::process::ProcessPort,
    parent_env: &wefton_contracts::child_env::ChildEnvironment,
    request: &crate::captured_child::CaptureRequest,
    cancel: &dyn wefton_contracts::turn_contract::CancellationState,
    observer: &mut dyn crate::captured_child::CaptureObserver,
) -> Result<crate::captured_child::CaptureResult, wefton_foundation::core_error::WeftonError> {
    run_captured_with_clock(process, parent_env, request, cancel, observer, Instant::now)
}

fn run_captured_with_clock(
    process: &dyn ProcessPort,
    parent_env: &wefton_contracts::child_env::ChildEnvironment,
    request: &CaptureRequest,
    cancel: &dyn wefton_contracts::turn_contract::CancellationState,
    observer: &mut dyn CaptureObserver,
    clock: impl Fn() -> Instant,
) -> Result<CaptureResult, WeftonError> {
    validate_request(request)?;
    // A session running from a fetched or snapshot copy holds the shared
    // `.in-use` lock for the vendor's whole run, so the pruning leaves the
    // folder alone. Sandboxed launches hold theirs through the launch
    // record; this covers direct ones. Best effort, never fatal.
    let _in_use = wefton_process::in_use::folder_for_path(std::path::Path::new(&request.command))
        .and_then(|folder| wefton_process::in_use::hold_shared(&folder));
    let environment = if request.exact_env {
        validate_child_env(&request.env)?;
        request.env.clone()
    } else {
        child_env(parent_env, &request.env)?
    };
    let started = clock();
    if cancel.is_cancelled() {
        let stop = Stopped::plain(CaptureOutcome::Cancelled);
        return Ok(settled(&stop, &Collected::new(), started));
    }
    let spawn_request = ProcessSpawnRequest {
        controls: wefton_execution_ports::process::SpawnControls::none(),
        command: request.command.clone(),
        argv: request.argv.clone(),
        cwd: request.cwd.clone(),
        environment,
        deadline: deadline(
            "spawn",
            request.spawn_timeout_ms.unwrap_or(SPAWN_CONFIRM_TIMEOUT_MS),
        ),
    };
    let handle = match process.spawn_owned(&spawn_request).into_result() {
        Ok(handle) => handle,
        Err(mut error) if wefton_execution_ports::process::is_spawn_uncertain(&error) => {
            error.details.insert(
                "deadline".into(),
                JsonValue::String("spawn_confirmation".into()),
            );
            return Err(error);
        }
        Err(error) => {
            observer.on_spawn_refused(&error)?;
            let stop = Stopped::plain(CaptureOutcome::SpawnError);
            let mut result = settled(&stop, &Collected::new(), started);
            if let Some(JsonValue::String(code)) = error.details.get("code") {
                result.os_error_code = Some(code.clone());
            }
            return Ok(result);
        }
    };
    if request.input.is_none() {
        observer.on_input_ready();
    }
    if let Err(mut error) = observer.on_started(&handle.tree) {
        let cleanup = close_tree(process, &handle.tree, "", "dispatch_acceptance_unconfirmed");
        error
            .details
            .insert("send_state".into(), JsonValue::String("unknown".into()));
        if cleanup != wefton_execution_ports::bounded_run::BoundedCleanup::VerifiedDead {
            error
                .details
                .insert("cleanup_unconfirmed".into(), JsonValue::Bool(true));
        }
        return Err(error);
    }
    let run_started = clock();
    let ChildHandle {
        tree,
        stdin,
        stdout,
        stderr,
    } = handle;
    let (tx, rx) = sync_channel::<Msg>(CHANNEL_SLOTS);
    // The readers park their pipe here when they finish. Some supervisors
    // (Windows jobs) keep a tree observable only while its pipes are held, so
    // the pipes must outlive the exit wait and the tree close below.
    let kept: KeptPipes = Arc::default();
    let out_reader = spawn_reader(stdout, Stream::Out, tx.clone(), kept.clone());
    let err_reader = spawn_reader(stderr, Stream::Err, tx.clone(), kept.clone());
    let cancelled = cancel.is_cancelled();
    let feeder = if out_reader && err_reader && !cancelled {
        feed_stdin(stdin, request.input.clone(), tx)
    } else {
        drop(tx);
        false
    };
    let cap = usize::try_from(
        request
            .max_output_bytes
            .unwrap_or(default_max_output_bytes()),
    )
    .unwrap_or(usize::MAX);
    let mut run = Run {
        process,
        tree: &tree,
        request,
        cancel,
        observer,
        rx: &rx,
        cap,
        col: {
            let mut col = Collected::with_capacity(cap.min(READ_CHUNK * CHANNEL_SLOTS));
            col.stdin_done = request.input.is_none();
            col
        },
    };
    let stop = if cancelled {
        Stopped::killed(CaptureOutcome::Cancelled)
    } else if out_reader && err_reader && feeder {
        run.supervise(run_started, &clock)
    } else {
        Stopped::killed(CaptureOutcome::SpawnError)
    };
    let cancel_ref = if stop.kill {
        cancel.cancellation().map(|c| c.turn_id).unwrap_or_default()
    } else {
        String::new()
    };
    let reason = if stop.kill {
        reason_text(&stop.outcome)
    } else {
        "exited"
    };
    let terminal = run.observer.before_cleanup(process, &tree, stop.exit_code);
    let cleanup = close_tree(process, &tree, &cancel_ref, reason);
    if !(run.col.out_eof && run.col.err_eof) {
        drain_pipes(&rx);
    }
    drop(kept);
    if let Err(mut error) = terminal {
        if cleanup != wefton_execution_ports::bounded_run::BoundedCleanup::VerifiedDead {
            error
                .details
                .insert("cleanup_unconfirmed".into(), JsonValue::Bool(true));
        }
        return Err(error);
    }
    let mut result = settled(&stop, &run.col, started);
    result.cleanup = cleanup;
    Ok(result)
}

type KeptPipes = Arc<Mutex<Vec<Box<dyn Read + Send>>>>;

const PIPE_DRAIN_MS: u64 = 1_000;
const CLOSE_BUDGET_MS: u64 = 5_000;
const EXIT_POLL_MS: u64 = 25;
const TICK_MS: u64 = 10;
const READ_CHUNK: usize = 64 * 1024;
const CHANNEL_SLOTS: usize = 64;
const BATCH: usize = 64;
const STDERR_WINDOW: usize = 40_000;
const MAX_WAIT_MS: u64 = 31_536_000_000;

#[derive(Clone, Copy)]
enum Stream {
    Out,
    Err,
}

enum Msg {
    Data(Stream, Vec<u8>),
    Eof(Stream),
    Failed,
    StdinDone,
}

struct Stopped {
    outcome: CaptureOutcome,
    exit_code: Option<i32>,
    grace_expired: bool,
    kill: bool,
}

impl Stopped {
    fn plain(outcome: CaptureOutcome) -> Self {
        Stopped {
            outcome,
            exit_code: None,
            grace_expired: false,
            kill: false,
        }
    }

    fn killed(outcome: CaptureOutcome) -> Self {
        Stopped {
            kill: true,
            ..Stopped::plain(outcome)
        }
    }
}

struct Collected {
    stdin_done: bool,
    stdout: Vec<u8>,
    line_start: usize,
    stdout_seen: bool,
    stderr: Vec<u8>,
    out_eof: bool,
    err_eof: bool,
    result_at: Option<Instant>,
}

impl Collected {
    fn new() -> Self {
        Collected {
            stdin_done: false,
            stdout: Vec::new(),
            line_start: 0,
            stdout_seen: false,
            stderr: Vec::new(),
            out_eof: false,
            err_eof: false,
            result_at: None,
        }
    }
    fn with_capacity(stdout_cap: usize) -> Self {
        Collected {
            stdin_done: false,
            stdout: Vec::with_capacity(stdout_cap),
            line_start: 0,
            stdout_seen: false,
            stderr: Vec::new(),
            out_eof: false,
            err_eof: false,
            result_at: None,
        }
    }
}

struct Run<'a> {
    process: &'a dyn ProcessPort,
    tree: &'a ProcessTreeIdentity,
    request: &'a CaptureRequest,
    cancel: &'a dyn wefton_contracts::turn_contract::CancellationState,
    observer: &'a mut dyn CaptureObserver,
    rx: &'a Receiver<Msg>,
    cap: usize,
    col: Collected,
}

impl Run<'_> {
    fn supervise(&mut self, started: Instant, clock: &impl Fn() -> Instant) -> Stopped {
        let timeout_at = after(started, self.request.timeout_ms);
        loop {
            if self.cancel.is_cancelled() {
                return Stopped::killed(CaptureOutcome::Cancelled);
            }
            let now = clock();
            match self.col.result_at {
                Some(at) if now >= at && self.col.stdin_done => {
                    return Stopped {
                        outcome: CaptureOutcome::Exited,
                        exit_code: Some(0),
                        grace_expired: true,
                        kill: true,
                    };
                }
                _ if now >= timeout_at
                    && (self.col.result_at.is_none() || !self.col.stdin_done) =>
                {
                    if let Some(stop) = self.drain_pending() {
                        return stop;
                    }
                    return Stopped::killed(CaptureOutcome::TimedOut);
                }
                _ => {}
            }
            if self.col.out_eof && self.col.err_eof && self.col.stdin_done {
                let wait = deadline("wait_exit", EXIT_POLL_MS);
                if let Ok(Some(exit)) = self.process.wait_exit(self.tree, &wait) {
                    let outcome = exit
                        .signal
                        .map_or(CaptureOutcome::Exited, CaptureOutcome::Signalled);
                    return Stopped {
                        exit_code: exit.exit_code,
                        ..Stopped::plain(outcome)
                    };
                }
                std::thread::sleep(Duration::from_millis(TICK_MS / 2));
                continue;
            }
            match self.rx.recv_timeout(Duration::from_millis(TICK_MS)) {
                Ok(msg) => {
                    if let Some(stop) = self.handle(msg) {
                        return stop;
                    }
                    for _ in 1..BATCH {
                        match self.rx.try_recv() {
                            Ok(more) => {
                                if let Some(stop) = self.handle(more) {
                                    return stop;
                                }
                            }
                            Err(TryRecvError::Empty) => break,
                            Err(TryRecvError::Disconnected) => {
                                self.col.out_eof = true;
                                self.col.err_eof = true;
                                break;
                            }
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.col.out_eof = true;
                    self.col.err_eof = true;
                }
            }
        }
    }

    fn drain_pending(&mut self) -> Option<Stopped> {
        loop {
            match self.rx.try_recv() {
                Ok(msg) => {
                    if let Some(stop) = self.handle(msg) {
                        return Some(stop);
                    }
                }
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => {
                    self.col.out_eof = true;
                    self.col.err_eof = true;
                    return None;
                }
            }
        }
    }

    fn handle(&mut self, msg: Msg) -> Option<Stopped> {
        match msg {
            Msg::StdinDone => {
                self.col.stdin_done = true;
                self.observer.on_input_ready();
                None
            }
            Msg::Data(Stream::Out, bytes) => {
                if self.col.result_at.is_some() {
                    return None;
                }
                self.observer.on_activity();
                self.on_stdout(&bytes)
            }
            Msg::Data(Stream::Err, bytes) => {
                self.observer.on_activity();
                self.observer.on_stderr_chunk(&bytes);
                self.col.stderr.extend_from_slice(&bytes);
                if self.col.stderr.len() > 2 * STDERR_WINDOW {
                    let cut = self.col.stderr.len() - STDERR_WINDOW;
                    self.col.stderr.drain(..cut);
                }
                let tail = tail_text(&self.col.stderr);
                let missing = self.observer.on_stderr(&tail);
                if missing && !self.col.stdout_seen {
                    return Some(Stopped::killed(CaptureOutcome::ResumeMissing));
                }
                None
            }
            Msg::Eof(Stream::Out) => {
                self.col.out_eof = true;
                let pending = self.col.line_start < self.col.stdout.len();
                if pending && self.col.result_at.is_none() && self.line_is_final() {
                    self.start_result();
                }
                None
            }
            Msg::Eof(Stream::Err) => {
                self.col.err_eof = true;
                None
            }
            Msg::Failed => Some(Stopped::killed(CaptureOutcome::SpawnError)),
        }
    }

    fn on_stdout(&mut self, chunk: &[u8]) -> Option<Stopped> {
        if !chunk.is_empty() {
            self.col.stdout_seen = true;
        }
        for segment in chunk.split_inclusive(|byte| *byte == b'\n') {
            if self.col.result_at.is_some() {
                break;
            }
            let room = self.cap.saturating_sub(self.col.stdout.len());
            if segment.len() > room {
                self.col.stdout.extend_from_slice(&segment[..room]);
                return Some(Stopped::killed(CaptureOutcome::OutputLimit));
            }
            self.col.stdout.extend_from_slice(segment);
            if segment.last() == Some(&b'\n') && self.line_is_final() {
                self.start_result();
            }
        }
        None
    }

    fn line_is_final(&mut self) -> bool {
        let text = String::from_utf8_lossy(&self.col.stdout[self.col.line_start..])
            .trim()
            .to_string();
        self.col.line_start = self.col.stdout.len();
        if text.is_empty() {
            return false;
        }
        let mut is_final = false;
        if let Some(value) = parse_event(&text) {
            self.observer.on_event(&to_json_value(&value));
            if let Some(kind) = event_type(self.request, &value) {
                let hit = self.request.result_event.as_deref() == Some(kind.as_str());
                let mark = TransportEventMark {
                    event_type: kind,
                    timestamp: SystemTime::now(),
                };
                self.observer.on_transport_event(&mark);
                is_final = self.request.stop_on_result && hit;
            }
        }
        if !is_final && self.request.stop_on_result {
            is_final = self.observer.is_final_result(&text);
        }
        is_final
    }

    fn start_result(&mut self) {
        let grace = self.request.result_grace_ms;
        self.col.result_at = Some(after(Instant::now(), grace));
        let _ = self.observer.on_result();
    }
}

fn parse_event(text: &str) -> Option<serde_json::Value> {
    if !text.starts_with('{') {
        return None;
    }
    let value = serde_json::from_str::<serde_json::Value>(text).ok()?;
    value.is_object().then_some(value)
}

fn event_type(request: &CaptureRequest, value: &serde_json::Value) -> Option<String> {
    let pick = |key: &str| value.get(key)?.as_str().map(str::to_string);
    let primary = request.event_type_field.as_deref().unwrap_or("type");
    pick(primary).or_else(|| request.fallback_type_field.as_deref().and_then(pick))
}

fn to_number(number: &serde_json::Number) -> JsonNumber {
    if let Some(n) = number.as_u64() {
        JsonNumber::from_u64(n)
    } else if let Some(n) = number.as_i64() {
        JsonNumber::from_i64(n)
    } else {
        JsonNumber::Float(number.as_f64().unwrap_or_default())
    }
}

fn to_json_value(value: &serde_json::Value) -> JsonValue {
    match value {
        serde_json::Value::Null => JsonValue::Null,
        serde_json::Value::Bool(flag) => JsonValue::Bool(*flag),
        serde_json::Value::Number(number) => JsonValue::Number(to_number(number)),
        serde_json::Value::String(text) => JsonValue::String(text.clone()),
        serde_json::Value::Array(items) => {
            JsonValue::Array(items.iter().map(to_json_value).collect())
        }
        serde_json::Value::Object(map) => {
            let items = map
                .iter()
                .map(|(key, item)| (key.clone(), to_json_value(item)));
            JsonValue::Object(items.collect())
        }
    }
}

fn invalid(message: &str) -> WeftonError {
    let held = wefton_foundation::redact::held_value_registry();
    wefton_error(ErrorCode::InvalidInput, message, &Default::default(), &held)
}

fn validate_request(request: &CaptureRequest) -> Result<(), WeftonError> {
    if request.command.is_empty() {
        return Err(invalid("command must be a non-empty string"));
    }
    if request.timeout_ms == 0 {
        return Err(invalid("timeout_ms must be a positive number"));
    }
    if request.max_output_bytes == Some(0) {
        return Err(invalid(
            "max_output_bytes must be a positive number when given",
        ));
    }
    Ok(())
}

fn deadline(phase: &str, remaining_ms: u64) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "captured_child".to_string(),
        phase: phase.to_string(),
        remaining_ms,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}

fn after(base: Instant, ms: u64) -> Instant {
    let wait = Duration::from_millis(ms.min(MAX_WAIT_MS));
    base.checked_add(wait).unwrap_or(base)
}

fn reason_text(outcome: &CaptureOutcome) -> &'static str {
    match outcome {
        CaptureOutcome::Exited => "result_grace",
        CaptureOutcome::Signalled(_) => "process_signalled",
        CaptureOutcome::TimedOut => "timed_out",
        CaptureOutcome::Cancelled => "cancelled",
        CaptureOutcome::OutputLimit => "output_limit",
        CaptureOutcome::SpawnError => "spawn_error",
        CaptureOutcome::ResumeMissing => "resume_missing",
    }
}

fn settled(stop: &Stopped, collected: &Collected, started: Instant) -> CaptureResult {
    CaptureResult {
        outcome: stop.outcome.clone(),
        exit_code: stop.exit_code,
        os_error_code: None,
        stdout: String::from_utf8_lossy(&collected.stdout).into_owned(),
        stderr_tail: tail_text(&collected.stderr),
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        result_grace_expired: stop.grace_expired,
        cleanup: wefton_execution_ports::bounded_run::BoundedCleanup::VerifiedDead,
    }
}

fn tail_text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let count = text.chars().count();
    let keep = stderr_tail_chars();
    if count <= keep {
        text.into_owned()
    } else {
        text.chars().skip(count - keep).collect()
    }
}

#[cfg(all(feature = "test-runtime", debug_assertions))]
thread_local! {
    static FAIL_NEXT_READER_START: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(all(feature = "test-runtime", debug_assertions))]
pub fn test_fail_next_reader_start() {
    FAIL_NEXT_READER_START.with(|flag| flag.set(true));
}

fn spawn_reader(
    mut source: Box<dyn Read + Send>,
    stream: Stream,
    tx: SyncSender<Msg>,
    kept: KeptPipes,
) -> bool {
    #[cfg(all(feature = "test-runtime", debug_assertions))]
    if FAIL_NEXT_READER_START.with(|flag| flag.replace(false)) {
        return false;
    }
    let work = move || {
        let mut buffer = vec![0u8; READ_CHUNK];
        let last = loop {
            match source.read(&mut buffer) {
                Ok(0) => break Some(Msg::Eof(stream)),
                Ok(n) => {
                    if tx.send(Msg::Data(stream, buffer[..n].to_vec())).is_err() {
                        break None;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break Some(Msg::Failed),
            }
        };
        kept.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(source);
        if let Some(msg) = last {
            let _ = tx.send(msg);
        }
    };
    std::thread::Builder::new()
        .name("captured-child-reader".to_string())
        .spawn(work)
        .is_ok()
}

fn feed_stdin(
    mut stdin: Box<dyn Write + Send>,
    input: Option<Vec<u8>>,
    tx: SyncSender<Msg>,
) -> bool {
    let Some(bytes) = input else {
        return true;
    };
    let work = move || {
        let result = stdin.write_all(&bytes).and_then(|()| stdin.flush());
        drop(stdin);
        let _ = tx.send(if result.is_ok() {
            Msg::StdinDone
        } else {
            Msg::Failed
        });
    };
    std::thread::Builder::new()
        .name("captured-child-stdin".to_string())
        .spawn(work)
        .is_ok()
}

pub(crate) fn close_tree(
    process: &dyn ProcessPort,
    tree: &ProcessTreeIdentity,
    cancel_ref: &str,
    reason: &str,
) -> wefton_execution_ports::bounded_run::BoundedCleanup {
    let request = TreeCloseRequest {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "captured-child-close".to_string(),
        scope: tree.scope.clone(),
        reason_code: reason.to_string(),
        tree: tree.clone(),
        mode: TreeCloseMode::Cancel,
        reason: reason.to_string(),
        deadline: deadline("close", CLOSE_BUDGET_MS),
        cancel_ref: cancel_ref.to_string(),
    };
    match process.close_tree(&request) {
        Ok(result)
            if matches!(
                result.status,
                wefton_contracts::platform_tree_records::TreeCloseStatus::VerifiedDead
                    | wefton_contracts::platform_tree_records::TreeCloseStatus::AlreadyGone
            ) =>
        {
            wefton_execution_ports::bounded_run::BoundedCleanup::VerifiedDead
        }
        Ok(result) => wefton_execution_ports::bounded_run::BoundedCleanup::Unconfirmed(format!(
            "{:?}",
            result.status
        )),
        Err(error) => {
            wefton_execution_ports::bounded_run::BoundedCleanup::Unconfirmed(error.message)
        }
    }
}

fn drain_pipes(rx: &Receiver<Msg>) {
    let until = after(Instant::now(), PIPE_DRAIN_MS);
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || rx.recv_timeout(left).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests;
