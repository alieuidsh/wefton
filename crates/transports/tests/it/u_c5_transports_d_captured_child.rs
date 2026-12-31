use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use wefton_contracts::child_env::ChildEnvironment;
use wefton_contracts::platform_records::{PlatformDeadline, PlatformScope};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseMode, TreeCloseRequest,
    TreeCloseResult, TreeCloseStatus, TreeLivenessRequest, TreeLivenessResult,
};
use wefton_contracts::turn_contract::{CancellationRequest, CancellationState};
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_transports::captured_child::{
    CaptureObserver, CaptureOutcome, CaptureRequest, CaptureResult, TransportEventMark,
    abort_ack_bound_ms, default_max_output_bytes, default_result_grace_ms, run_captured,
    stderr_tail_chars,
};

enum Step {
    Bytes(Vec<u8>),
    WaitFor(Arc<AtomicUsize>, usize),
    Error,
    Eof,
    Hold,
    Fill(usize),
    Lines,
    Echo(Arc<StdinLog>),
}

struct Reader {
    steps: VecDeque<Step>,
    pending: Vec<u8>,
    filled: usize,
    seq: usize,
    closed: Arc<AtomicBool>,
    returned: Arc<AtomicBool>,
}

impl Reader {
    fn wait_for(&self, flag: &AtomicBool) {
        let until = Instant::now() + Duration::from_secs(60);
        while !flag.load(Ordering::SeqCst) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn line(&mut self) -> Vec<u8> {
        self.seq += 1;
        let head = format!("{{\"seq\":{},\"pad\":\"", self.seq);
        let pad = 1024 - head.len() - 3;
        let mut text = head;
        text.push_str(&"p".repeat(pad));
        text.push_str("\"}\n");
        text.into_bytes()
    }
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if !self.pending.is_empty() {
                let n = buf.len().min(self.pending.len());
                buf[..n].copy_from_slice(&self.pending[..n]);
                self.pending.drain(..n);
                return Ok(n);
            }
            let closed = self.closed.load(Ordering::SeqCst);
            let Some(step) = self.steps.front_mut() else {
                return Ok(0);
            };
            match step {
                Step::Bytes(bytes) => {
                    self.pending = std::mem::take(bytes);
                    self.steps.pop_front();
                }
                Step::WaitFor(flag, count) => {
                    while flag.load(Ordering::SeqCst) < *count
                        && !self.closed.load(Ordering::SeqCst)
                    {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    self.steps.pop_front();
                }
                Step::Error => return Err(std::io::Error::other("EIO")),
                Step::Eof => return Ok(0),
                Step::Hold => {
                    let flag = Arc::clone(&self.closed);
                    self.wait_for(&flag);
                    self.returned.store(true, Ordering::SeqCst);
                    return Ok(0);
                }
                Step::Fill(total) => {
                    let left = *total - self.filled;
                    if closed || left == 0 {
                        if left == 0 {
                            self.steps.pop_front();
                            continue;
                        }
                        return Ok(0);
                    }
                    let n = left.min(buf.len());
                    buf[..n].fill(b'x');
                    self.filled += n;
                    return Ok(n);
                }
                Step::Lines => {
                    if closed {
                        return Ok(0);
                    }
                    std::thread::sleep(Duration::from_millis(60));
                    let mut chunk = Vec::new();
                    for _ in 0..64 {
                        chunk.extend(self.line());
                    }
                    self.pending = chunk;
                }
                Step::Echo(log) => {
                    let log = Arc::clone(log);
                    self.wait_for(&log.closed);
                    self.pending = log.bytes.lock().map(|b| b.clone()).unwrap_or_default();
                    self.steps.pop_front();
                }
            }
        }
    }
}

#[derive(Default)]
struct StdinLog {
    bytes: Mutex<Vec<u8>>,
    writes: AtomicUsize,
    closed: AtomicBool,
}

struct FakeStdin(Arc<StdinLog>);

impl Write for FakeStdin {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Ok(mut bytes) = self.0.bytes.lock() {
            bytes.extend_from_slice(buf);
        }
        self.0.writes.fetch_add(1, Ordering::SeqCst);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for FakeStdin {
    fn drop(&mut self) {
        self.0.closed.store(true, Ordering::SeqCst);
    }
}

fn scope() -> PlatformScope {
    PlatformScope {
        os: "linux".to_string(),
        user_identity: "user".to_string(),
        data_dir_identity: "data".to_string(),
        project_id: None,
    }
}

fn tree() -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-1".to_string(),
        scope: scope(),
        reason_code: "spawned".to_string(),
        tree_id: "tree-1".to_string(),
        work_identity_ref: "work-1".to_string(),
        owner_epoch: 1,
        boot_identity: "boot-1".to_string(),
        root_pid: 4242,
        root_start_identity: "start-1".to_string(),
        supervision_ref: "sup-1".to_string(),
        supervision_mechanism: SupervisionMechanism::ProcessGroup,
        assignment_status: AssignmentStatus::Verified,
        mechanism_evidence_ref: "evidence-1".to_string(),
        lifecycle_claim_ref: "claim-1".to_string(),
        backend_invocation_id: "invocation-1".to_string(),
        launch_version_ref: "launch-1".to_string(),
        created_at: SystemTime::UNIX_EPOCH,
        last_verified_at: SystemTime::UNIX_EPOCH,
    }
}

fn fake_error(code: ErrorCode, message: &str, os_code: Option<&str>) -> WeftonError {
    let mut details = BTreeMap::new();
    if let Some(os_code) = os_code {
        details.insert("code".to_string(), JsonValue::String(os_code.to_string()));
    }
    WeftonError {
        code,
        message: message.to_string(),
        details,
    }
}

struct FakeProcess {
    spawn_error: Option<String>,
    spawn_delay: Duration,
    handle: Mutex<Option<ChildHandle>>,
    spawns: Mutex<Vec<ProcessSpawnRequest>>,
    spawn_calls: AtomicUsize,
    closes: Mutex<Vec<(Instant, TreeCloseRequest)>>,
    closed: Arc<AtomicBool>,
    returned: Arc<AtomicBool>,
    exit_code: Option<i32>,
    lost: bool,
    close_unconfirmed: bool,
    stdin: Arc<StdinLog>,
}

impl FakeProcess {
    fn new(stdout: Vec<Step>, stderr: Vec<Step>, exit_code: Option<i32>) -> Self {
        Self::with_log(Arc::new(StdinLog::default()), stdout, stderr, exit_code)
    }

    fn with_log(
        log: Arc<StdinLog>,
        stdout: Vec<Step>,
        stderr: Vec<Step>,
        exit_code: Option<i32>,
    ) -> Self {
        let closed = Arc::new(AtomicBool::new(false));
        let returned = Arc::new(AtomicBool::new(false));
        let reader = |steps: Vec<Step>| Reader {
            steps: steps.into(),
            pending: Vec::new(),
            filled: 0,
            seq: 0,
            closed: Arc::clone(&closed),
            returned: Arc::clone(&returned),
        };
        let handle = ChildHandle {
            tree: tree(),
            stdin: Box::new(FakeStdin(Arc::clone(&log))),
            stdout: Box::new(reader(stdout)),
            stderr: Box::new(reader(stderr)),
        };
        FakeProcess {
            spawn_error: None,
            spawn_delay: Duration::ZERO,
            handle: Mutex::new(Some(handle)),
            spawns: Mutex::new(Vec::new()),
            spawn_calls: AtomicUsize::new(0),
            closes: Mutex::new(Vec::new()),
            closed,
            returned,
            exit_code,
            lost: false,
            close_unconfirmed: false,
            stdin: log,
        }
    }

    fn failing(code: &str) -> Self {
        let mut process = FakeProcess::new(vec![], vec![], None);
        process.spawn_error = Some(code.to_string());
        process
    }

    fn spawn_count(&self) -> usize {
        self.spawn_calls.load(Ordering::SeqCst)
    }

    fn close_requests(&self) -> Vec<TreeCloseRequest> {
        match self.closes.lock() {
            Ok(closes) => closes.iter().map(|(_, request)| request.clone()).collect(),
            Err(_) => Vec::new(),
        }
    }

    fn spawned(&self) -> Vec<ProcessSpawnRequest> {
        self.spawns.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

impl ProcessPort for FakeProcess {
    fn spawn_owned(
        &self,
        request: &ProcessSpawnRequest,
    ) -> wefton_execution_ports::process::SpawnOutcome {
        std::thread::sleep(self.spawn_delay);
        if self.spawn_delay >= Duration::from_millis(request.deadline.remaining_ms) {
            return wefton_execution_ports::process::SpawnOutcome::Uncertain {
                token: wefton_execution_ports::process::SpawnReconcileToken("test-delay".into()),
                root_pid: None,
            };
        }
        match self.spawn(request) {
            Ok(handle) => wefton_execution_ports::process::SpawnOutcome::Started(handle),
            Err(error) => wefton_execution_ports::process::SpawnOutcome::Refused(error),
        }
    }

    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        if self.lost {
            return Err(fake_error(ErrorCode::IoError, "child lost", None));
        }
        Ok(self.exit_code.map(|code| ChildExit {
            exit_code: Some(code),
            signal: None,
        }))
    }

    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "not scripted", None))
    }

    fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.spawn_calls.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut spawns) = self.spawns.lock() {
            spawns.push(request.clone());
        }
        if let Some(code) = &self.spawn_error {
            return Err(fake_error(
                ErrorCode::Unsupported,
                "spawn failed",
                Some(code.as_str()),
            ));
        }
        match self.handle.lock().ok().and_then(|mut handle| handle.take()) {
            Some(handle) => Ok(handle),
            None => Err(fake_error(
                ErrorCode::Unsupported,
                "child already spawned",
                None,
            )),
        }
    }

    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "not scripted", None))
    }

    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(fake_error(ErrorCode::Unsupported, "not scripted", None))
    }

    fn close_tree(&self, request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        if let Ok(mut closes) = self.closes.lock() {
            closes.push((Instant::now(), request.clone()));
        }
        self.closed.store(true, Ordering::SeqCst);
        Ok(TreeCloseResult {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: request.request_id.clone(),
            scope: scope(),
            reason_code: "closed".to_string(),
            status: if self.close_unconfirmed {
                TreeCloseStatus::CleanupUnconfirmed
            } else {
                TreeCloseStatus::VerifiedDead
            },
            tree_id: request.tree.tree_id.clone(),
            verified_scopes: Vec::new(),
            unconfirmed_scopes: Vec::new(),
            exit_code: None,
            signal: None,
            pending_operation_id: None,
        })
    }
}

struct FakeCancel {
    at: Option<Instant>,
}

impl FakeCancel {
    fn never() -> Self {
        FakeCancel { at: None }
    }
}

impl CancellationState for FakeCancel {
    fn is_cancelled(&self) -> bool {
        self.at.is_some_and(|at| Instant::now() >= at)
    }

    fn cancellation(&self) -> Option<CancellationRequest> {
        None
    }
}

struct SpawnCancel<'a>(&'a AtomicUsize);

impl CancellationState for SpawnCancel<'_> {
    fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst) > 0
    }

    fn cancellation(&self) -> Option<CancellationRequest> {
        None
    }
}

#[derive(Default)]
struct RecObs {
    activity: usize,
    stderr_calls: Vec<String>,
    events: Vec<JsonValue>,
    marks: Vec<TransportEventMark>,
    final_lines: Vec<String>,
    results: usize,
    stderr_answer: bool,
    final_answer: bool,
    event_barrier: Option<Arc<AtomicUsize>>,
    stderr_barrier: Option<Arc<AtomicUsize>>,
}

impl CaptureObserver for RecObs {
    fn on_activity(&mut self) {
        self.activity += 1;
    }

    fn on_stderr(&mut self, tail: &str) -> bool {
        self.stderr_calls.push(tail.to_string());
        if let Some(barrier) = &self.stderr_barrier {
            barrier.fetch_add(1, Ordering::SeqCst);
        }
        self.stderr_answer
    }

    fn on_event(&mut self, event: &JsonValue) {
        self.events.push(event.clone());
        if let Some(barrier) = &self.event_barrier {
            barrier.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn on_transport_event(&mut self, mark: &TransportEventMark) {
        self.marks.push(mark.clone());
    }

    fn is_final_result(&mut self, stdout: &str) -> bool {
        self.final_lines.push(stdout.to_string());
        self.final_answer
    }

    fn on_result(&mut self) -> bool {
        self.results += 1;
        true
    }
}

fn request(timeout_ms: u64) -> CaptureRequest {
    CaptureRequest {
        command: "child".to_string(),
        argv: Vec::new(),
        cwd: PathBuf::from("/work"),
        env: ChildEnvironment::new(),
        exact_env: false,
        input: None,
        timeout_ms,
        spawn_timeout_ms: None,
        max_output_bytes: None,
        result_grace_ms: 300,
        stop_on_result: false,
        result_is_json: true,
        result_event: None,
        event_type_field: None,
        fallback_type_field: None,
    }
}

fn result_request(timeout_ms: u64, grace_ms: u64) -> CaptureRequest {
    CaptureRequest {
        stop_on_result: true,
        result_event: Some("result".to_string()),
        result_grace_ms: grace_ms,
        ..request(timeout_ms)
    }
}

const RESULT_LINE: &str = "{\"type\":\"result\",\"text\":\"done\"}\n";

fn bytes(text: &str) -> Step {
    Step::Bytes(text.as_bytes().to_vec())
}

fn run_with(
    process: &FakeProcess,
    parent: &ChildEnvironment,
    req: &CaptureRequest,
    cancel: &dyn CancellationState,
    obs: &mut RecObs,
) -> Result<CaptureResult, WeftonError> {
    run_captured(process, parent, req, cancel, obs)
}

fn run(process: &FakeProcess, req: &CaptureRequest, obs: &mut RecObs) -> CaptureResult {
    let parent = ChildEnvironment::new();
    match run_with(process, &parent, req, &FakeCancel::never(), obs) {
        Ok(result) => result,
        Err(_) => panic!("run_captured returned an error"),
    }
}

fn run_parent(
    process: &FakeProcess,
    parent: &ChildEnvironment,
    req: &CaptureRequest,
) -> CaptureResult {
    let cancel = FakeCancel::never();
    match run_with(process, parent, req, &cancel, &mut RecObs::default()) {
        Ok(result) => result,
        Err(_) => panic!("run_captured returned an error"),
    }
}

fn run_err(process: &FakeProcess, req: &CaptureRequest) -> WeftonError {
    let parent = ChildEnvironment::new();
    let mut obs = RecObs::default();
    match run_with(process, &parent, req, &FakeCancel::never(), &mut obs) {
        Ok(_) => panic!("run_captured returned a result, an error was expected"),
        Err(error) => error,
    }
}

fn hold() -> FakeProcess {
    FakeProcess::new(vec![Step::Hold], vec![Step::Hold], None)
}

fn held_after(text: &str) -> FakeProcess {
    FakeProcess::new(vec![bytes(text), Step::Hold], vec![Step::Hold], None)
}

fn exits(stdout: Vec<Step>) -> FakeProcess {
    FakeProcess::new(stdout, vec![Step::Eof], Some(0))
}

fn env(pairs: &[(&str, &str)]) -> ChildEnvironment {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn spawned_env(process: &FakeProcess) -> ChildEnvironment {
    process
        .spawned()
        .first()
        .map(|s| s.environment.clone())
        .unwrap_or_default()
}

fn received(log: &StdinLog) -> Vec<u8> {
    log.bytes
        .lock()
        .map(|bytes| bytes.clone())
        .unwrap_or_default()
}

fn wait_until(flag: &AtomicBool) -> bool {
    let until = Instant::now() + Duration::from_secs(60);
    while !flag.load(Ordering::SeqCst) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(2));
    }
    flag.load(Ordering::SeqCst)
}

fn seq_of(event: &JsonValue) -> Option<i64> {
    let JsonValue::Object(map) = event else {
        return None;
    };
    match map.get("seq") {
        Some(JsonValue::Number(n)) => n.as_i64(),
        _ => None,
    }
}

fn event(pairs: &[(&str, &str)]) -> JsonValue {
    JsonValue::Object(
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), JsonValue::String(v.to_string())))
            .collect(),
    )
}

#[test]
fn t12_captured_child_output_cap_16_mib() {
    assert_eq!(default_max_output_bytes(), 16_777_216);
}

#[test]
fn t12_captured_child_stderr_tail_8192() {
    assert_eq!(stderr_tail_chars(), 8192);
}

#[test]
fn t12_captured_child_result_grace_30s() {
    assert_eq!(default_result_grace_ms(), 30_000);
}

#[test]
fn t12_captured_child_abort_ack_500ms() {
    assert_eq!(abort_ack_bound_ms(), 500);
}

#[test]
fn t12_captured_child_zero_timeout_invalid_input() {
    let process = hold();
    let error = run_err(&process, &request(0));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "timeout_ms must be a positive number");
    assert_eq!(process.spawn_count(), 0);
}

#[test]
fn t12_captured_child_empty_command_invalid_input() {
    let process = hold();
    let req = CaptureRequest {
        command: String::new(),
        ..request(500)
    };
    let error = run_err(&process, &req);
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "command must be a non-empty string");
    assert_eq!(process.spawn_count(), 0);
}

#[test]
fn extra_zero_timeout_with_result_settings() {
    let process = held_after(RESULT_LINE);
    let error = run_err(&process, &result_request(0, 300));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "timeout_ms must be a positive number");
    assert_eq!(process.spawn_count(), 0);
}

#[test]
fn extra_max_output_zero_invalid() {
    let process = hold();
    let req = CaptureRequest {
        max_output_bytes: Some(0),
        ..request(500)
    };
    let error = run_err(&process, &req);
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "max_output_bytes must be a positive number when given"
    );
    assert_eq!(process.spawn_count(), 0);
}

#[test]
fn extra_wefton_key_in_request_env_invalid() {
    let message = "child environment must not contain keys starting with WEFTON_ (any case)";
    for exact_env in [false, true] {
        let process = hold();
        let req = CaptureRequest {
            env: env(&[("wefton_Key", "secret-value")]),
            exact_env,
            ..request(500)
        };
        let error = run_err(&process, &req);
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(error.message == message, "unexpected validation message");
        assert!(!error.message.contains("secret-value"));
        assert_eq!(process.spawn_count(), 0);
    }
}

#[test]
fn extra_valid_env_control() {
    for exact_env in [false, true] {
        let process = hold();
        let req = CaptureRequest {
            exact_env,
            ..request(500)
        };
        let result = run(&process, &req, &mut RecObs::default());
        assert_eq!(result.outcome, CaptureOutcome::TimedOut);
        assert_eq!(process.spawn_count(), 1);
    }
}

#[test]
fn t12_captured_child_timeout_kills_and_reports() {
    let process = hold();
    let mut obs = RecObs::default();
    let result = run(&process, &request(500), &mut obs);
    assert_eq!(result.outcome, CaptureOutcome::TimedOut);
    assert_eq!(result.exit_code, None);
    assert!(result.duration_ms >= 400, "duration {}", result.duration_ms);
    let closes = process.close_requests();
    assert_eq!(closes.len(), 1);
    assert_eq!(closes[0].mode, TreeCloseMode::Cancel);
}

#[test]
fn extra_timeout_one_ms_times_out() {
    let process = hold();
    let result = run(&process, &request(1), &mut RecObs::default());
    assert_eq!(result.outcome, CaptureOutcome::TimedOut);
    assert_eq!(process.close_requests().len(), 1);
}

#[test]
fn extra_timeout_two_ms_times_out() {
    let process = hold();
    let result = run(&process, &request(2), &mut RecObs::default());
    assert_eq!(result.outcome, CaptureOutcome::TimedOut);
    assert_eq!(process.close_requests().len(), 1);
}

#[test]
fn extra_max_output_one_byte() {
    let process = held_after("ab");
    let req = CaptureRequest {
        max_output_bytes: Some(1),
        ..request(10_000)
    };
    let result = run(&process, &req, &mut RecObs::default());
    assert_eq!(result.outcome, CaptureOutcome::OutputLimit);
    assert!(
        result.stdout == "a",
        "stdout differs from the one kept byte"
    );
    assert_eq!(process.close_requests().len(), 1);
}

#[test]
fn extra_max_output_two_bytes() {
    let process = exits(vec![bytes("ab")]);
    let req = CaptureRequest {
        max_output_bytes: Some(2),
        ..request(10_000)
    };
    let result = run(&process, &req, &mut RecObs::default());
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert!(
        result.stdout == "ab",
        "stdout differs from the two kept bytes"
    );
    let closes = process.close_requests();
    assert_eq!(closes.len(), 1);
    assert_eq!(closes[0].mode, TreeCloseMode::Cancel);
}

#[test]
fn t12_captured_child_giant_line_hits_default_cap() {
    let hundred_mib = 100 * 1024 * 1024;
    let out = vec![Step::Fill(hundred_mib)];
    let process = FakeProcess::new(out, vec![Step::Hold], None);
    let result = run(&process, &request(60_000), &mut RecObs::default());
    assert_eq!(result.outcome, CaptureOutcome::OutputLimit);
    assert!(result.stdout.len() <= 16_777_216);
    assert_eq!(result.stdout.len(), 16_777_216);
    let closes = process.close_requests();
    assert_eq!(closes.len(), 1);
    assert_eq!(closes[0].tree.tree_id, "tree-1");
}

#[test]
fn t12_captured_child_two_mib_below_cap() {
    let two_mib = 2_097_152;
    let process = exits(vec![Step::Fill(two_mib)]);
    let result = run(&process, &request(60_000), &mut RecObs::default());
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert!(result.stdout.len() >= two_mib);
    assert_eq!(result.exit_code, Some(0));
    let closes = process.close_requests();
    assert_eq!(closes.len(), 1);
    assert_eq!(closes[0].mode, TreeCloseMode::Cancel);
}

#[test]
fn t12_captured_child_cancel_mid_run() {
    let process = hold();
    let parent = ChildEnvironment::new();
    let cancel = SpawnCancel(&process.spawn_calls);
    let mut obs = RecObs::default();
    let result = run_with(&process, &parent, &request(30_000), &cancel, &mut obs);
    assert_eq!(
        result.map(|r| r.outcome).ok(),
        Some(CaptureOutcome::Cancelled)
    );
    let closes = process.close_requests();
    assert_eq!(closes.len(), 1);
    assert_eq!(closes[0].mode, TreeCloseMode::Cancel);
}

#[test]
fn t12_captured_child_abort_ack_within_500ms() {
    let process = hold();
    let parent = ChildEnvironment::new();
    let cancel = SpawnCancel(&process.spawn_calls);
    let mut obs = RecObs::default();
    let outcome = run_with(&process, &parent, &request(30_000), &cancel, &mut obs)
        .map(|r| r.outcome)
        .ok();
    assert_eq!(outcome, Some(CaptureOutcome::Cancelled));
    assert_eq!(abort_ack_bound_ms(), 500);
    assert_eq!(process.spawn_count(), 1);
    assert_eq!(process.close_requests().len(), 1);
}

#[test]
fn b7_captured_child_cancel_with_held_pipe() {
    let process = hold();
    let parent = ChildEnvironment::new();
    let cancel = SpawnCancel(&process.spawn_calls);
    let mut obs = RecObs::default();
    let outcome = run_with(&process, &parent, &request(30_000), &cancel, &mut obs)
        .map(|r| r.outcome)
        .ok();
    assert_eq!(outcome, Some(CaptureOutcome::Cancelled));
    assert_eq!(process.close_requests().len(), 1);
    assert!(process.returned.load(Ordering::SeqCst));
}

#[test]
fn t12_captured_child_enoent_eacces_spawn_error() {
    for code in ["ENOENT", "EACCES"] {
        let process = FakeProcess::failing(code);
        let result = run(&process, &request(5_000), &mut RecObs::default());
        assert_eq!(result.outcome, CaptureOutcome::SpawnError);
        assert_eq!(result.exit_code, None);
        assert_eq!(result.os_error_code, Some(code.to_string()));
        assert!(result.stdout.is_empty(), "stdout should be empty");
        assert_eq!(process.spawn_count(), 1);
    }
}

#[test]
fn b1_captured_child_enametoolong_code_kept() {
    let long = "a".repeat(40_000);
    let process = FakeProcess::failing("ENAMETOOLONG");
    let req = CaptureRequest {
        argv: vec![long.clone()],
        ..request(5_000)
    };
    let result = run(&process, &req, &mut RecObs::default());
    assert_eq!(result.outcome, CaptureOutcome::SpawnError);
    assert_eq!(result.os_error_code, Some("ENAMETOOLONG".to_string()));
    assert_eq!(process.spawn_count(), 1);
    assert!(!result.stdout.contains(&long));
    assert!(!result.stderr_tail.contains(&long));
    assert!(!result.os_error_code.unwrap_or_default().contains(&long));
}

#[test]
fn b6_captured_child_missing_cwd_keeps_enoent() {
    let process = FakeProcess::failing("ENOENT");
    let req = CaptureRequest {
        cwd: PathBuf::from("/work/does-not-exist-cwd"),
        ..request(2_000)
    };
    let result = run(&process, &req, &mut RecObs::default());
    assert_eq!(result.outcome, CaptureOutcome::SpawnError);
    assert_eq!(result.os_error_code, Some("ENOENT".to_string()));
    assert_ne!(result.os_error_code, Some("EPIPE".to_string()));
    assert_eq!(
        process.spawned()[0].cwd,
        PathBuf::from("/work/does-not-exist-cwd")
    );
}

#[test]
fn t12_captured_child_stdin_written_once_then_closed() {
    let text = "hello 中文 🚀";
    let log = Arc::new(StdinLog::default());
    let process = FakeProcess::with_log(
        Arc::clone(&log),
        vec![Step::Echo(Arc::clone(&log))],
        vec![Step::Eof],
        Some(0),
    );
    let req = CaptureRequest {
        input: Some(text.as_bytes().to_vec()),
        ..request(10_000)
    };
    let result = run(&process, &req, &mut RecObs::default());
    assert!(
        result.stdout == text,
        "echoed stdout differs from the input"
    );
    assert!(wait_until(&log.closed));
    assert!(
        received(&log) == text.as_bytes(),
        "stdin bytes differ from the input"
    );
    assert_eq!(log.writes.load(Ordering::SeqCst), 1);
}

#[test]
fn t12_captured_child_no_input_closes_stdin() {
    let process = exits(vec![Step::Eof]);
    let result = run(&process, &request(5_000), &mut RecObs::default());
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert!(wait_until(&process.stdin.closed));
    assert_eq!(process.stdin.writes.load(Ordering::SeqCst), 0);
    assert!(received(&process.stdin).is_empty());
}

#[test]
fn extra_stdin_empty_binary_and_cjk_input() {
    let cases: [Vec<u8>; 4] = [
        Vec::new(),
        vec![0xff, 0xfe, 0x00, 0x0a],
        "中文".as_bytes().to_vec(),
        b"  ".to_vec(),
    ];
    for input in cases {
        let process = exits(vec![Step::Eof]);
        let req = CaptureRequest {
            input: Some(input.clone()),
            ..request(5_000)
        };
        let result = run(&process, &req, &mut RecObs::default());
        assert_eq!(result.outcome, CaptureOutcome::Exited);
        assert!(wait_until(&process.stdin.closed));
        assert!(
            received(&process.stdin) == input,
            "stdin bytes differ from the input"
        );
    }
}

#[test]
fn t12_captured_child_no_shell_argv_verbatim() {
    let argv: Vec<String> = ["-- not an option: {literal}", "a b", "中", "C:\\dir\\x"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let process = exits(vec![Step::Eof]);
    let req = CaptureRequest {
        command: "tool".to_string(),
        argv: argv.clone(),
        cwd: PathBuf::from("/work/sub dir"),
        ..request(5_000)
    };
    run(&process, &req, &mut RecObs::default());
    let spawned = process.spawned();
    assert_eq!(spawned.len(), 1);
    assert_eq!(spawned[0].command, "tool");
    assert!(
        spawned[0].argv == argv,
        "spawn argv differs from the request argv"
    );
    assert_eq!(spawned[0].cwd, PathBuf::from("/work/sub dir"));
}

#[test]
fn extra_text_fields_pass_verbatim() {
    let cases: [(&str, Vec<&str>, &str); 4] = [
        ("   ", vec!["", "  ", "中"], ""),
        ("命令", vec![], "/work/目錄"),
        ("tool", vec![], "   "),
        ("tool", vec!["a", "a"], "/work/sub"),
    ];
    for (command, argv, cwd) in cases {
        let process = exits(vec![Step::Eof]);
        let req = CaptureRequest {
            command: command.to_string(),
            argv: argv.iter().map(|s| s.to_string()).collect(),
            cwd: PathBuf::from(cwd),
            ..request(5_000)
        };
        let result = run(&process, &req, &mut RecObs::default());
        assert_eq!(result.outcome, CaptureOutcome::Exited);
        let spawned = process.spawned();
        assert!(spawned[0].command == command, "command differs");
        assert!(
            spawned[0].argv == req.argv,
            "spawn argv differs from the request argv"
        );
        assert!(spawned[0].cwd == *cwd, "working directory differs");
    }
}

#[test]
fn b6_captured_child_wefton_env_withheld() {
    let parent = env(&[
        ("WEFTON_TOKEN", "parent-secret-value"),
        ("wefton_Token", "x"),
        ("Wefton_X", "y"),
        ("PATH", "/bin"),
    ]);
    let process = exits(vec![Step::Eof]);
    let req = CaptureRequest {
        env: env(&[("MOCK", "ok")]),
        exact_env: false,
        ..request(5_000)
    };
    let result = run_parent(&process, &parent, &req);
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    let spawned = spawned_env(&process);
    assert!(
        spawned
            .keys()
            .all(|k| !k.to_lowercase().starts_with("wefton_"))
    );
    assert!(
        spawned.get("PATH") == Some(&"/bin".to_string()),
        "PATH differs in the child environment"
    );
    assert!(
        spawned.get("MOCK") == Some(&"ok".to_string()),
        "MOCK differs in the child environment"
    );
    assert_eq!(spawned.len(), 2);
}

#[test]
fn t12_captured_child_exact_env_not_merged() {
    let parent = env(&[("PATH", "/bin")]);
    let process = exits(vec![Step::Eof]);
    let req = CaptureRequest {
        env: env(&[("ONLY", "1")]),
        exact_env: true,
        ..request(5_000)
    };
    let result = run_parent(&process, &parent, &req);
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert!(
        spawned_env(&process) == env(&[("ONLY", "1")]),
        "child environment differs from the request env"
    );
}

#[test]
fn extra_parent_env_edges() {
    let odd = env(&[("", "x"), ("EMPTY", ""), ("SPACE", "  ")]);
    let cases: [(ChildEnvironment, ChildEnvironment); 3] = [
        (ChildEnvironment::new(), ChildEnvironment::new()),
        (odd.clone(), odd),
        (
            env(&[
                ("名前", "値"),
                ("wefton_名", "z"),
                ("WEFTON_A", "1"),
                ("wefton_a", "2"),
            ]),
            env(&[("名前", "値")]),
        ),
    ];
    for (parent, expected) in cases {
        let process = exits(vec![Step::Eof]);
        let result = run_parent(&process, &parent, &request(5_000));
        assert_eq!(result.outcome, CaptureOutcome::Exited);
        assert!(
            spawned_env(&process) == expected,
            "child environment differs"
        );
    }
}

#[test]
fn extra_request_env_edges() {
    let extra = env(&[("A", ""), ("B", " "), ("名", "值")]);
    let process = exits(vec![Step::Eof]);
    let req = CaptureRequest {
        env: extra.clone(),
        ..request(5_000)
    };
    let parent = env(&[("A", "parent")]);
    let result = run_parent(&process, &parent, &req);
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert!(spawned_env(&process) == extra, "child environment differs");
}

#[test]
fn t12_captured_child_final_result_grace_fastpath() {
    let process = held_after(RESULT_LINE);
    let mut obs = RecObs::default();
    let result = run(&process, &result_request(4_000, 300), &mut obs);
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert_eq!(result.exit_code, Some(0));
    assert!(result.result_grace_expired);
    assert_eq!(process.close_requests().len(), 1);
    assert_eq!(obs.results, 1);
}

#[test]
fn extra_result_grace_zero_fast_path() {
    let process = held_after(RESULT_LINE);
    let result = run(&process, &result_request(4_000, 0), &mut RecObs::default());
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert_eq!(result.exit_code, Some(0));
    assert!(result.result_grace_expired);
    assert_eq!(process.close_requests().len(), 1);
}

#[test]
fn t12_captured_child_final_answer_beats_timer() {
    let process = held_after("answer\n");
    let req = CaptureRequest {
        stop_on_result: true,
        result_event: None,
        result_grace_ms: 300,
        ..request(100)
    };
    let mut obs = RecObs {
        final_answer: true,
        ..RecObs::default()
    };
    let result = run(&process, &req, &mut obs);
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert_eq!(result.exit_code, Some(0));
    assert!(result.result_grace_expired);
    assert_eq!(process.close_requests().len(), 1);
    assert!(
        obs.final_lines == vec!["answer".to_string()],
        "final-result lines differ from the one answer line"
    );
}

#[test]
fn t12_captured_child_output_after_result_ignored() {
    let mut text = RESULT_LINE.to_string();
    text.push_str(&"x".repeat(200));
    let process = held_after(&text);
    let req = CaptureRequest {
        max_output_bytes: Some(100),
        ..result_request(4_000, 50)
    };
    let result = run(&process, &req, &mut RecObs::default());
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert!(result.result_grace_expired);
    assert!(result.stdout.starts_with(RESULT_LINE));
    assert!(
        result.stdout == RESULT_LINE,
        "stdout differs from the result line"
    );
}

#[test]
fn t12_captured_child_fallback_type_field() {
    let lines = "{\"kind\":\"text\",\"text\":\"answer\"}\n{\"kind\":\"end\"}\n";
    let process = held_after(lines);
    let req = CaptureRequest {
        event_type_field: Some("type".to_string()),
        fallback_type_field: Some("kind".to_string()),
        result_event: Some("end".to_string()),
        ..result_request(4_000, 300)
    };
    let mut obs = RecObs::default();
    let result = run(&process, &req, &mut obs);
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert!(result.result_grace_expired);
    assert!(result.duration_ms >= 250, "duration {}", result.duration_ms);
    assert_eq!(process.close_requests().len(), 1);
    let kinds: Vec<&str> = obs.marks.iter().map(|m| m.event_type.as_str()).collect();
    assert_eq!(kinds, vec!["text", "end"]);
    assert_eq!(obs.events.len(), 2);
}

#[test]
fn extra_result_event_matching_rules() {
    let never: [Option<&str>; 3] = [Some(""), Some("  "), None];
    for result_event in never {
        let process = held_after(RESULT_LINE);
        let req = CaptureRequest {
            result_event: result_event.map(str::to_string),
            ..result_request(300, 50)
        };
        let result = run(&process, &req, &mut RecObs::default());
        assert_eq!(result.outcome, CaptureOutcome::TimedOut);
        assert!(!result.result_grace_expired);
    }
    let process = held_after("{\"type\":\"結果\"}\n");
    let req = CaptureRequest {
        result_event: Some("結果".to_string()),
        ..result_request(4_000, 50)
    };
    let result = run(&process, &req, &mut RecObs::default());
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert!(result.result_grace_expired);
}

#[test]
fn extra_event_field_names() {
    let cases: [(Option<&str>, Option<&str>); 4] = [
        (Some(""), None),
        (None, Some("")),
        (Some("  "), None),
        (None, Some("  ")),
    ];
    for (primary, fallback) in cases {
        let process = held_after("{\"kind\":\"result\"}\n");
        let req = CaptureRequest {
            event_type_field: primary.map(str::to_string),
            fallback_type_field: fallback.map(str::to_string),
            ..result_request(300, 50)
        };
        let result = run(&process, &req, &mut RecObs::default());
        assert_eq!(result.outcome, CaptureOutcome::TimedOut);
    }
    let process = held_after("{\"類型\":\"result\"}\n");
    let req = CaptureRequest {
        event_type_field: Some("類型".to_string()),
        ..result_request(4_000, 50)
    };
    let result = run(&process, &req, &mut RecObs::default());
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert!(result.result_grace_expired);
    let process = held_after("{\"類型\":\"result\"}\n");
    let req = CaptureRequest {
        fallback_type_field: Some("類型".to_string()),
        ..result_request(4_000, 50)
    };
    let result = run(&process, &req, &mut RecObs::default());
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert!(result.result_grace_expired);
}

#[test]
fn extra_fallback_field_names_event_when_primary_absent() {
    let process = held_after("{\"kind\":\"result\"}\n");
    let req = CaptureRequest {
        fallback_type_field: Some("kind".to_string()),
        ..result_request(4_000, 50)
    };
    let mut obs = RecObs::default();
    let result = run(&process, &req, &mut obs);
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert!(result.result_grace_expired);
    assert_eq!(obs.marks.len(), 1);
    assert_eq!(obs.marks[0].event_type, "result");
}

#[test]
fn extra_result_is_json_false_still_detects_result() {
    let process = held_after(RESULT_LINE);
    let req = CaptureRequest {
        result_is_json: false,
        ..result_request(4_000, 50)
    };
    let result = run(&process, &req, &mut RecObs::default());
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert!(result.result_grace_expired);
}

#[test]
fn t12_captured_child_pipe_read_error_no_panic() {
    let process = FakeProcess::new(vec![Step::Error], vec![Step::Error], None);
    let parent = ChildEnvironment::new();
    let mut obs = RecObs::default();
    let result = run_captured(
        &process,
        &parent,
        &request(5_000),
        &FakeCancel::never(),
        &mut obs,
    )
    .expect("pipe read error settles as a spawn error");
    assert_eq!(result.outcome, CaptureOutcome::SpawnError);
    assert_eq!(process.close_requests().len(), 1);
}

#[test]
fn t12_captured_child_stdout_closed_child_alive() {
    let still_open = FakeProcess::new(vec![Step::Eof], vec![Step::Hold], None);
    let result = run(&still_open, &request(100), &mut RecObs::default());
    assert_eq!(result.outcome, CaptureOutcome::TimedOut);
    let closes = still_open.close_requests();
    assert_eq!(closes.len(), 1);
    assert_eq!(closes[0].tree.tree_id, "tree-1");
    let both_closed = FakeProcess::new(vec![Step::Eof], vec![Step::Eof], None);
    let result = run(&both_closed, &request(100), &mut RecObs::default());
    assert_eq!(result.outcome, CaptureOutcome::TimedOut);
    assert_eq!(both_closed.close_requests().len(), 1);
}

#[test]
fn t12_captured_child_stderr_tail_keeps_last_chars() {
    let text = format!("{}{}", "a".repeat(1_808), "z".repeat(8_192));
    assert_eq!(text.chars().count(), 10_000);
    let err = vec![bytes(&text), Step::Eof];
    let process = FakeProcess::new(vec![Step::Eof], err, Some(0));
    let result = run(&process, &request(5_000), &mut RecObs::default());
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert_eq!(result.stderr_tail.chars().count(), stderr_tail_chars());
    assert!(
        result.stderr_tail == "z".repeat(8_192),
        "stderr tail is not the last 8192 z characters"
    );
}

#[test]
fn t12_captured_child_resume_missing_before_stdout() {
    let process = FakeProcess::new(
        vec![Step::Hold],
        vec![bytes("session not found\n"), Step::Hold],
        None,
    );
    let mut obs = RecObs {
        stderr_answer: true,
        ..RecObs::default()
    };
    let result = run(&process, &request(30_000), &mut obs);
    assert_eq!(result.outcome, CaptureOutcome::ResumeMissing);
    assert_eq!(process.close_requests().len(), 1);
    assert!(
        obs.stderr_calls == vec!["session not found\n".to_string()],
        "stderr tails seen by the observer differ"
    );
}

#[test]
fn t12_captured_child_resume_missing_ignored_after_output() {
    let observed = Arc::new(AtomicUsize::new(0));
    let process = FakeProcess::new(
        vec![bytes("{\"type\":\"started\"}\n"), Step::Hold],
        vec![
            Step::WaitFor(Arc::clone(&observed), 1),
            bytes("session not found\n"),
            Step::Hold,
        ],
        None,
    );
    let mut obs = RecObs {
        stderr_answer: true,
        event_barrier: Some(observed),
        ..RecObs::default()
    };
    let result = run(&process, &request(300), &mut obs);
    assert_ne!(result.outcome, CaptureOutcome::ResumeMissing);
    assert_eq!(result.outcome, CaptureOutcome::TimedOut);
    assert_eq!(obs.stderr_calls.len(), 1);
    assert_eq!(process.close_requests().len(), 1);
}

#[test]
fn t12_captured_child_stdout_events_are_activity() {
    let observed = Arc::new(AtomicUsize::new(0));
    let mut steps = Vec::new();
    for n in 0..5 {
        steps.push(bytes(&format!("{{\"type\":\"tick\",\"n\":{n}}}\n")));
        steps.push(Step::WaitFor(Arc::clone(&observed), n + 1));
    }
    steps.push(Step::Eof);
    let process = exits(steps);
    let mut obs = RecObs {
        event_barrier: Some(observed),
        ..RecObs::default()
    };
    let result = run(&process, &request(10_000), &mut obs);
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert!(obs.activity >= 5, "activity {}", obs.activity);
    assert!(obs.stderr_calls.is_empty());
}

#[test]
fn t12_captured_child_stderr_is_activity() {
    let observed = Arc::new(AtomicUsize::new(0));
    let process = FakeProcess::new(
        vec![Step::WaitFor(Arc::clone(&observed), 3), Step::Eof],
        vec![
            bytes("a"),
            Step::WaitFor(Arc::clone(&observed), 1),
            bytes("b"),
            Step::WaitFor(Arc::clone(&observed), 2),
            bytes("c"),
            Step::Eof,
        ],
        Some(0),
    );
    let mut obs = RecObs {
        stderr_barrier: Some(observed),
        ..RecObs::default()
    };
    let result = run(&process, &request(10_000), &mut obs);
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert!(result.stdout.is_empty(), "stdout should be empty");
    assert_eq!(obs.stderr_calls.len(), 3);
    assert!(obs.activity >= obs.stderr_calls.len());
}

#[test]
fn t12_captured_child_event_and_transport_marks() {
    let process = exits(vec![bytes("{\"type\":\"started\"}\nnot json\n"), Step::Eof]);
    let mut obs = RecObs::default();

    const FS_TIME_TRUNCATION: Duration = Duration::from_secs(1);
    let folder = std::env::temp_dir().join(format!("wefton-marks-{}", std::process::id()));
    std::fs::create_dir(&folder).expect("create fresh timestamp directory");
    let before_path = folder.join("before");
    std::fs::write(&before_path, []).expect("create before timestamp");
    let before = std::fs::metadata(&before_path).unwrap().modified().unwrap();
    let result = run(&process, &request(5_000), &mut obs);
    let after_path = folder.join("after");
    std::fs::write(&after_path, []).expect("create after timestamp");
    let after = std::fs::metadata(&after_path).unwrap().modified().unwrap();
    std::fs::remove_dir_all(&folder).expect("remove timestamp directory");
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert!(
        obs.events == vec![event(&[("type", "started")])],
        "events seen by the observer differ"
    );
    assert_eq!(obs.marks.len(), 1);
    assert_eq!(obs.marks[0].event_type, "started");
    assert!((before..=(after + FS_TIME_TRUNCATION)).contains(&obs.marks[0].timestamp));
}

#[path = "captured_deadline_tests/mod.rs"]
mod captured_deadline_tests;

#[cfg(not(windows))]
#[test]
fn captured_child_gets_no_paid_key_from_the_host() {
    let parent = env(&[
        ("META_API_KEY", "made-up"),
        ("OPENAI_API_KEY", "made-up"),
        ("PATH", "/bin"),
    ]);
    let process = exits(vec![Step::Eof]);
    let req = CaptureRequest {
        exact_env: false,
        ..request(5_000)
    };
    let result = run_parent(&process, &parent, &req);
    assert_eq!(result.outcome, CaptureOutcome::Exited);
    assert_eq!(spawned_env(&process), env(&[("PATH", "/bin")]));
}
