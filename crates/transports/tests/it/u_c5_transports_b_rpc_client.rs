use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use wefton_contracts::activity_event::ProcessActivitySample;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseMode, TreeCloseRequest,
    TreeCloseResult, TreeCloseStatus, TreeLivenessRequest, TreeLivenessResult, TreeLivenessStatus,
};
use wefton_contracts::turn_contract::TurnDeadline;
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_transports::rpc_client::{
    NotificationHandler, RequestBound, RequestHandler, RpcChannel, RpcClientOptions, RpcExit,
    default_drain_timeout_ms, default_request_timeout_ms, exit_flush_grace_ms, kill_grace_ms,
    spawn_rpc_client, tree_kill_bound_ms,
};

const DEFAULT_BOUND: RequestBound = RequestBound::Default;

type ExitSlot = Arc<Mutex<Option<(Option<i32>, Option<String>)>>>;
type Answer = Result<JsonValue, WeftonError>;
type PipeReceivers = (Receiver<Vec<u8>>, Receiver<Vec<u8>>);

struct Pipe {
    rx: Receiver<Vec<u8>>,
    chunk: Vec<u8>,
    at: usize,
    returned: Arc<AtomicBool>,
}

impl Read for Pipe {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.at >= self.chunk.len() {
            match self.rx.recv() {
                Ok(next) => {
                    self.chunk = next;
                    self.at = 0;
                }
                Err(_) => {
                    self.returned.store(true, Ordering::SeqCst);
                    return Ok(0);
                }
            }
        }
        let count = out.len().min(self.chunk.len() - self.at);
        out[..count].copy_from_slice(&self.chunk[self.at..self.at + count]);
        self.at += count;
        Ok(count)
    }
}

struct Sink {
    partial_write: Arc<AtomicUsize>,
    bytes: Arc<Mutex<Vec<u8>>>,
    broken: Arc<AtomicBool>,
    write_blocked: Arc<AtomicBool>,
    exits_on_eof: Arc<AtomicBool>,
    exit: ExitSlot,
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        while self.write_blocked.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2));
        }
        match self.partial_write.load(Ordering::SeqCst) {
            1 => {
                let count = buf.len().min(4);
                self.bytes.lock().unwrap().extend_from_slice(&buf[..count]);
                self.partial_write.store(2, Ordering::SeqCst);
                return Ok(count);
            }
            2 => {
                self.partial_write.store(3, Ordering::SeqCst);
                return Err(io::Error::from(io::ErrorKind::BrokenPipe));
            }
            _ => {}
        }
        if self.broken.load(Ordering::SeqCst) {
            return Err(io::Error::from(io::ErrorKind::BrokenPipe));
        }
        self.bytes.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        if self.exits_on_eof.load(Ordering::SeqCst) {
            *self.exit.lock().unwrap() = Some((Some(0), None));
        }
    }
}

fn scope() -> PlatformScope {
    PlatformScope {
        os: "linux".to_string(),
        user_identity: "u".to_string(),
        data_dir_identity: "d".to_string(),
        project_id: None,
    }
}

fn tree() -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-1".to_string(),
        scope: scope(),
        reason_code: "spawn".to_string(),
        tree_id: "tree-1".to_string(),
        work_identity_ref: "work-1".to_string(),
        owner_epoch: 1,
        boot_identity: "boot".to_string(),
        root_pid: 4242,
        root_start_identity: "start".to_string(),
        supervision_ref: "sup".to_string(),
        supervision_mechanism: SupervisionMechanism::ProcessGroup,
        assignment_status: AssignmentStatus::Verified,
        mechanism_evidence_ref: "ev".to_string(),
        lifecycle_claim_ref: "claim".to_string(),
        backend_invocation_id: "inv".to_string(),
        launch_version_ref: "ver".to_string(),
        created_at: SystemTime::UNIX_EPOCH,
        last_verified_at: SystemTime::UNIX_EPOCH,
    }
}

fn close_result(status: TreeCloseStatus) -> TreeCloseResult {
    TreeCloseResult {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-1-close".to_string(),
        scope: scope(),
        reason_code: "closed".to_string(),
        status,
        tree_id: "tree-1".to_string(),
        verified_scopes: Vec::new(),
        unconfirmed_scopes: Vec::new(),
        exit_code: None,
        signal: Some("SIGTERM".to_string()),
        pending_operation_id: None,
    }
}

fn unsupported() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "not scripted".to_string(),
        details: BTreeMap::new(),
    }
}

struct Fake {
    partial_write: Arc<AtomicUsize>,
    spawn_error: Mutex<Option<WeftonError>>,
    spawns: Mutex<Vec<ProcessSpawnRequest>>,
    stdin_bytes: Arc<Mutex<Vec<u8>>>,
    broken: Arc<AtomicBool>,
    write_blocked: Arc<AtomicBool>,
    exits_on_eof: Arc<AtomicBool>,
    exit: ExitSlot,
    out_tx: Mutex<Option<Sender<Vec<u8>>>>,
    err_tx: Mutex<Option<Sender<Vec<u8>>>>,
    pipes: Mutex<Option<PipeReceivers>>,
    out_returned: Arc<AtomicBool>,
    closes: Mutex<Vec<TreeCloseRequest>>,
    close_delay: Mutex<Duration>,
    close_result: Mutex<TreeCloseResult>,
    ends_child: AtomicBool,
    dead_on_check: AtomicBool,
    two_phase: AtomicBool,
    fail_stop: AtomicBool,
    stuck_reader: AtomicBool,
    stops: AtomicUsize,
}

impl Fake {
    fn new() -> Arc<Fake> {
        let (out_tx, out_rx) = mpsc::channel();
        let (err_tx, err_rx) = mpsc::channel();
        Arc::new(Fake {
            partial_write: Arc::new(AtomicUsize::new(0)),
            spawn_error: Mutex::new(None),
            spawns: Mutex::new(Vec::new()),
            stdin_bytes: Arc::new(Mutex::new(Vec::new())),
            broken: Arc::new(AtomicBool::new(false)),
            write_blocked: Arc::new(AtomicBool::new(false)),
            exits_on_eof: Arc::new(AtomicBool::new(false)),
            exit: Arc::new(Mutex::new(None)),
            out_tx: Mutex::new(Some(out_tx)),
            err_tx: Mutex::new(Some(err_tx)),
            pipes: Mutex::new(Some((out_rx, err_rx))),
            out_returned: Arc::new(AtomicBool::new(false)),
            closes: Mutex::new(Vec::new()),
            close_delay: Mutex::new(Duration::ZERO),
            close_result: Mutex::new(close_result(TreeCloseStatus::VerifiedDead)),
            ends_child: AtomicBool::new(true),
            dead_on_check: AtomicBool::new(false),
            two_phase: AtomicBool::new(false),
            fail_stop: AtomicBool::new(false),
            stuck_reader: AtomicBool::new(false),
            stops: AtomicUsize::new(0),
        })
    }

    fn send_out(&self, bytes: &[u8]) {
        if let Some(tx) = self.out_tx.lock().unwrap().as_ref() {
            let _ = tx.send(bytes.to_vec());
        }
    }

    fn send_err(&self, bytes: &[u8]) {
        if let Some(tx) = self.err_tx.lock().unwrap().as_ref() {
            let _ = tx.send(bytes.to_vec());
        }
    }

    fn end_pipes(&self) {
        self.out_tx.lock().unwrap().take();
        self.err_tx.lock().unwrap().take();
    }

    fn set_exit(&self, code: Option<i32>, signal: Option<&str>) {
        *self.exit.lock().unwrap() = Some((code, signal.map(str::to_string)));
    }

    fn written(&self) -> Vec<serde_json::Value> {
        let bytes = self.stdin_bytes.lock().unwrap().clone();
        let text = String::from_utf8_lossy(&bytes).to_string();
        let complete = text.rsplit_once('\n').map_or("", |(head, _)| head);
        complete
            .split('\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_str(line).expect("client wrote valid JSON"))
            .collect()
    }

    fn close_count(&self) -> usize {
        self.closes.lock().unwrap().len()
    }
}

impl ProcessPort for Fake {
    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        deadline: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        let end = Instant::now() + Duration::from_millis(deadline.remaining_ms);
        loop {
            let exit = self.exit.lock().unwrap().clone();
            if let Some((exit_code, signal)) = exit {
                return Ok(Some(ChildExit { exit_code, signal }));
            }
            if Instant::now() >= end {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(unsupported())
    }

    fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.spawns.lock().unwrap().push(request.clone());
        if let Some(error) = self.spawn_error.lock().unwrap().take() {
            return Err(error);
        }
        let (out_rx, err_rx) = self.pipes.lock().unwrap().take().ok_or_else(unsupported)?;
        let pipe = |rx, returned| Pipe {
            rx,
            chunk: Vec::new(),
            at: 0,
            returned,
        };
        Ok(ChildHandle {
            tree: tree(),
            stdin: Box::new(Sink {
                partial_write: Arc::clone(&self.partial_write),
                bytes: Arc::clone(&self.stdin_bytes),
                broken: Arc::clone(&self.broken),
                write_blocked: Arc::clone(&self.write_blocked),
                exits_on_eof: Arc::clone(&self.exits_on_eof),
                exit: Arc::clone(&self.exit),
            }),
            stdout: Box::new(pipe(out_rx, Arc::clone(&self.out_returned))),
            stderr: Box::new(pipe(err_rx, Arc::new(AtomicBool::new(false)))),
        })
    }

    fn check_fresh_identity(
        &self,
        request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        if !self.dead_on_check.load(Ordering::SeqCst) {
            return Err(unsupported());
        }
        Ok(TreeLivenessResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: TreeLivenessStatus::Dead,
            evidence: Vec::new(),
            cause: None,
        })
    }

    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<ProcessActivitySample, WeftonError> {
        Err(unsupported())
    }

    fn stop_for_stream_drain(&self, _: &TreeCloseRequest) -> Result<bool, WeftonError> {
        if !self.two_phase.load(Ordering::SeqCst) {
            return Ok(false);
        }
        self.stops.fetch_add(1, Ordering::SeqCst);
        if self.fail_stop.load(Ordering::SeqCst) {
            return Err(unsupported());
        }
        self.out_tx.lock().unwrap().take();
        if !self.stuck_reader.load(Ordering::SeqCst) {
            self.err_tx.lock().unwrap().take();
        }
        Ok(true)
    }

    fn close_tree(&self, request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        self.closes.lock().unwrap().push(request.clone());
        self.write_blocked.store(false, Ordering::SeqCst);
        let delay = *self.close_delay.lock().unwrap();
        std::thread::sleep(delay);
        let result = self.close_result.lock().unwrap().clone();
        if self.ends_child.load(Ordering::SeqCst) {
            self.set_exit(result.exit_code, result.signal.as_deref());
            self.end_pipes();
        }
        Ok(result)
    }
}

struct Sinks {
    errors: Arc<Mutex<Vec<WeftonError>>>,
    stderr: Arc<Mutex<Vec<String>>>,
}

struct Rig {
    fake: Arc<Fake>,
    chan: Arc<dyn RpcChannel>,
    errors: Arc<Mutex<Vec<WeftonError>>>,
    stderr: Arc<Mutex<Vec<String>>>,
}

fn opts(request_timeout_ms: u64, drain_timeout_ms: u64) -> RpcClientOptions {
    RpcClientOptions {
        request_timeout_ms,
        drain_timeout_ms,
    }
}

fn spawn_request(command: &str) -> ProcessSpawnRequest {
    ProcessSpawnRequest {
        controls: wefton_execution_ports::process::SpawnControls::none(),
        command: command.to_string(),
        argv: Vec::new(),
        cwd: PathBuf::from("/work"),
        environment: BTreeMap::new(),
        deadline: PlatformDeadline {
            operation_id: "op-1".to_string(),
            phase: "spawn".to_string(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Verified,
        },
    }
}

fn try_spawn(
    fake: &Arc<Fake>,
    request: &ProcessSpawnRequest,
    options: &RpcClientOptions,
) -> (Result<Box<dyn RpcChannel>, WeftonError>, Sinks) {
    let errors = Arc::new(Mutex::new(Vec::new()));
    let stderr = Arc::new(Mutex::new(Vec::new()));
    let (sink_errors, sink_stderr) = (Arc::clone(&errors), Arc::clone(&stderr));
    let port: Arc<dyn ProcessPort> = fake.clone();
    let spawned = spawn_rpc_client(
        port,
        request,
        options,
        Box::new(move |error| sink_errors.lock().unwrap().push(error)),
        Box::new(move |text| sink_stderr.lock().unwrap().push(text)),
    );
    (spawned, Sinks { errors, stderr })
}

fn rig_with(fake: Arc<Fake>, options: &RpcClientOptions) -> Rig {
    let (spawned, sinks) = try_spawn(&fake, &spawn_request("agent-binary"), options);
    let boxed = spawned.expect("spawn succeeds");
    Rig {
        fake,
        chan: Arc::from(boxed),
        errors: sinks.errors,
        stderr: sinks.stderr,
    }
}

fn rig() -> Rig {
    rig_with(Fake::new(), &opts(30_000, 5_000))
}

fn conv(value: serde_json::Value) -> JsonValue {
    match value {
        serde_json::Value::Null => JsonValue::Null,
        serde_json::Value::Bool(flag) => JsonValue::Bool(flag),
        serde_json::Value::Number(n) => JsonValue::Number(match n.as_i64() {
            Some(signed) => JsonNumber::Signed(signed),
            None => JsonNumber::Unsigned(n.as_u64().unwrap_or(0)),
        }),
        serde_json::Value::String(text) => JsonValue::String(text),
        serde_json::Value::Array(items) => JsonValue::Array(items.into_iter().map(conv).collect()),
        serde_json::Value::Object(map) => {
            JsonValue::Object(map.into_iter().map(|(k, v)| (k, conv(v))).collect())
        }
    }
}

fn jv(text: &str) -> JsonValue {
    conv(serde_json::from_str(text).expect("fixture json"))
}

fn reason(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(text)) => text.clone(),
        _ => String::new(),
    }
}

fn turn(ms: u64) -> TurnDeadline {
    TurnDeadline {
        expires_at: Instant::now() + Duration::from_millis(ms),
        cleanup_budget: Duration::from_secs(5),
    }
}

fn wait_for(what: &str, ready: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !ready() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait_lines(rig: &Rig, count: usize) -> Vec<serde_json::Value> {
    wait_for("client lines", || rig.fake.written().len() >= count);
    rig.fake.written()
}

fn ask(rig: &Rig, method: &str, params: JsonValue, bound: RequestBound) -> JoinHandle<Answer> {
    let chan = Arc::clone(&rig.chan);
    let method = method.to_string();
    std::thread::spawn(move || chan.request(&method, &params, &bound))
}

fn reply(id: &str, result: &str) -> Vec<u8> {
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{result}}}\n").into_bytes()
}

fn error_reasons(rig: &Rig) -> Vec<String> {
    rig.errors.lock().unwrap().iter().map(reason).collect()
}

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}
#[test]
fn t9_rpc_client_default_request_timeout_30s() {
    assert_eq!(default_request_timeout_ms(), 30_000);
}
#[test]
fn t9_rpc_client_default_drain_timeout_5s() {
    assert_eq!(default_drain_timeout_ms(), 5_000);
}
#[test]
fn t10_rpc_client_kill_grace_2s() {
    assert_eq!(kill_grace_ms(), 2_000);
}
#[test]
fn t10_rpc_client_exit_flush_grace_1s() {
    assert_eq!(exit_flush_grace_ms(), 1_000);
}
#[test]
fn t9_rpc_client_tree_kill_bound_30s() {
    assert_eq!(tree_kill_bound_ms(), 30_000);
}
#[test]
fn t9_rpc_client_empty_command_invalid_input() {
    let fake = Fake::new();
    let (spawned, _sinks) = try_spawn(&fake, &spawn_request(""), &opts(30_000, 5_000));
    let error = spawned
        .err()
        .unwrap_or_else(|| panic!("empty command is refused"));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(fake.spawns.lock().unwrap().len(), 0);
}
#[test]
fn t9_rpc_client_spawn_failure_is_io_error_with_os_code() {
    let fake = Fake::new();
    let mut details = BTreeMap::new();
    details.insert("code".to_string(), JsonValue::String("ENOENT".to_string()));
    *fake.spawn_error.lock().unwrap() = Some(WeftonError {
        code: ErrorCode::IoError,
        message: "spawn failed".to_string(),
        details,
    });
    let request = spawn_request("missing-binary");
    let (spawned, _sinks) = try_spawn(&fake, &request, &opts(30_000, 5_000));
    let error = spawned
        .err()
        .unwrap_or_else(|| panic!("spawn failure is returned"));
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(reason(&error), "spawn_failed");
    assert!(
        error.details.get("code") == Some(&JsonValue::String("ENOENT".to_string())),
        "code detail differs"
    );
    assert_eq!(fake.spawns.lock().unwrap().len(), 1);
}
#[test]
fn t9_rpc_client_spawn_passes_argv_verbatim_no_shell() {
    let fake = Fake::new();
    let mut request = spawn_request("agent-binary");
    request.argv = vec![
        "--serve".to_string(),
        "-- not an option: {literal}".to_string(),
        "中 文".to_string(),
    ];
    request.cwd = PathBuf::from("D:/work");
    let (spawned, _sinks) = try_spawn(&fake, &request, &opts(30_000, 5_000));
    assert!(spawned.is_ok());
    let seen = fake.spawns.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].command, "agent-binary");
    assert!(seen[0].argv == request.argv, "argv changed");
    assert_eq!(seen[0].cwd, PathBuf::from("D:/work"));
}
#[test]
fn t9_rpc_client_matches_responses_by_numeric_id() {
    let rig = rig();
    let first = ask(&rig, "initialize", jv("{\"a\":1}"), RequestBound::Default);
    wait_lines(&rig, 1);
    let second = ask(
        &rig,
        "session/new",
        jv("{\"cwd\":\"/work\"}"),
        RequestBound::Default,
    );
    let lines = wait_lines(&rig, 2);
    assert_eq!(lines[0]["id"], 1);
    assert_eq!(lines[0]["jsonrpc"], "2.0");
    assert_eq!(lines[0]["method"], "initialize");
    assert!(
        lines[0]["params"] == serde_json::json!({"a": 1}),
        "request params mismatch"
    );
    assert_eq!(lines[1]["id"], 2);
    assert_eq!(lines[1]["method"], "session/new");
    assert!(
        lines[1]["params"] == serde_json::json!({"cwd": "/work"}),
        "request params mismatch"
    );
    rig.fake.send_out(&reply("2", "{\"sessionId\":\"s\"}"));
    rig.fake.send_out(&reply("1", "{\"ok\":true}"));
    assert!(
        second.join().unwrap() == Ok(jv("{\"sessionId\":\"s\"}")),
        "second request result mismatch"
    );
    assert!(
        first.join().unwrap() == Ok(jv("{\"ok\":true}")),
        "first request result mismatch"
    );
}
#[test]
fn t9_rpc_client_ignores_unmatched_ids() {
    let rig = rig();
    let first = ask(&rig, "one", JsonValue::Null, RequestBound::Default);
    wait_lines(&rig, 1);
    let second = ask(&rig, "two", JsonValue::Null, RequestBound::Default);
    wait_lines(&rig, 2);
    for line in [
        reply("2", "\"second answer\""),
        reply("2", "\"second answer\""),
        reply("99", "\"x\""),
        reply("\"1\"", "\"x\""),
        reply("1", "\"first answer\""),
    ] {
        rig.fake.send_out(&line);
    }
    assert!(
        second.join().unwrap() == Ok(JsonValue::String("second answer".to_string())),
        "second request answer mismatch"
    );
    assert!(
        first.join().unwrap() == Ok(JsonValue::String("first answer".to_string())),
        "first request answer mismatch"
    );
    assert_eq!(error_reasons(&rig), vec!["unmatched_response"; 3]);
}
#[test]
fn t9_rpc_client_json_rpc_error_is_unsupported() {
    let rig = rig();
    let pending = ask(&rig, "boom/method", JsonValue::Null, RequestBound::Default);
    wait_lines(&rig, 1);
    let failure = "{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32000,\"message\":\"model is unknown\",\"data\":{\"reason\":\"serverShuttingDown\"}}}\n";
    rig.fake.send_out(failure.as_bytes());
    let error = pending
        .join()
        .unwrap()
        .err()
        .unwrap_or_else(|| panic!("error response fails the request"));
    assert!(
        error.message.contains("model is unknown"),
        "vendor refusal must be visible"
    );
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(reason(&error), "json_rpc_error");
    assert_eq!(
        error.details.get("data"),
        Some(&jv("{\"reason\":\"serverShuttingDown\"}"))
    );
    assert!(
        error.details.get("code") == Some(&JsonValue::Number(JsonNumber::Signed(-32000))),
        "code detail differs"
    );
    assert!(
        error.details.get("message") == Some(&JsonValue::String("model is unknown".to_string())),
        "message detail differs"
    );
}
#[test]
fn t9_rpc_client_finite_timeout() {
    let rig = rig();
    let error = rig
        .chan
        .request("slow", &JsonValue::Null, &RequestBound::Finite(500))
        .err()
        .unwrap_or_else(|| panic!("no response times out"));
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(reason(&error), "timeout");
    assert_eq!(rig.fake.written()[0]["method"], "slow");
    assert!(
        error.details.get("method") == Some(&JsonValue::String("slow".to_string())),
        "method detail differs"
    );
}
#[test]
fn t9_rpc_client_blocked_write_cut_by_deadline_is_write_failed() {
    let rig = rig();
    rig.fake.write_blocked.store(true, Ordering::SeqCst);
    let result = rig
        .chan
        .request("slow", &JsonValue::Null, &RequestBound::Finite(500));
    rig.fake.write_blocked.store(false, Ordering::SeqCst);
    let error = result
        .err()
        .unwrap_or_else(|| panic!("blocked write must fail"));
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(reason(&error), "write_failed");
}
#[test]
fn t9_rpc_client_default_bound_uses_client_option() {
    let rig = rig_with(Fake::new(), &opts(500, 5_000));
    let start = Instant::now();
    let error = rig
        .chan
        .request("slow", &JsonValue::Null, &RequestBound::Default)
        .err()
        .unwrap_or_else(|| panic!("no response times out"));
    let elapsed = start.elapsed();
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(reason(&error), "timeout");
    assert_eq!(rig.fake.written()[0]["method"], "slow");
    assert!(elapsed >= ms(40));
}
#[test]
fn b5_rpc_client_outer_deadline_bounds_request() {
    let rig = rig_with(Fake::new(), &opts(30_000, 5_000));
    let start = Instant::now();
    let outer = TurnDeadline {
        expires_at: start + ms(500),
        cleanup_budget: Duration::from_secs(5),
    };
    let error = rig
        .chan
        .request("slow", &JsonValue::Null, &RequestBound::Outer(outer))
        .err()
        .unwrap_or_else(|| panic!("the outer deadline expires"));
    let elapsed = start.elapsed();
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(reason(&error), "timeout");
    assert_eq!(rig.fake.written()[0]["method"], "slow");
    assert!(elapsed >= ms(60));
}
#[test]
fn s3_rpc_client_exit_status_none_while_alive() {
    let rig = rig();
    assert_eq!(rig.chan.exit_status(), None);
    let waited = rig.chan.wait_exit(&turn(50));
    assert!(waited.is_err());
    assert_eq!(rig.chan.exit_status(), None);
}
#[test]
fn t10_rpc_client_flush_grace_late_response_resolves() {
    let rig = rig();
    let pending = ask(&rig, "late", JsonValue::Null, RequestBound::Default);
    wait_lines(&rig, 1);
    rig.fake.set_exit(Some(0), None);
    wait_for("observed exit", || rig.chan.exit_status().is_some());
    rig.fake.send_out(&reply("1", "{\"late\":true}"));
    assert!(
        pending.join().unwrap() == Ok(jv("{\"late\":true}")),
        "late response mismatch"
    );
}
#[test]
fn t10_rpc_client_flush_grace_expiry_fails_pending() {
    let rig = rig();
    let pending = ask(&rig, "never", JsonValue::Null, RequestBound::Default);
    wait_lines(&rig, 1);
    let exited_at = Instant::now();
    rig.fake.set_exit(Some(3), None);
    let error = pending
        .join()
        .unwrap()
        .err()
        .unwrap_or_else(|| panic!("pending fails after the flush grace"));
    let elapsed = exited_at.elapsed();
    assert_eq!(reason(&error), "process_exited");
    assert!(
        error.details.get("exitCode") == Some(&JsonValue::Number(JsonNumber::Signed(3))),
        "exitCode detail differs"
    );
    assert!(elapsed >= ms(900));
}

type Seen = Arc<Mutex<Vec<(String, JsonValue)>>>;

fn recorder(
    seen: &Seen,
    order: &Arc<Mutex<Vec<String>>>,
    tag: &'static str,
) -> NotificationHandler {
    let (seen, order) = (Arc::clone(seen), Arc::clone(order));
    Box::new(move |params: &JsonValue, method: &str| {
        seen.lock()
            .unwrap()
            .push((method.to_string(), params.clone()));
        order.lock().unwrap().push(format!("{tag}:{method}"));
    })
}

fn notification(method: &str, params: &str) -> Vec<u8> {
    format!("{{\"jsonrpc\":\"2.0\",\"method\":\"{method}\",\"params\":{params}}}\n").into_bytes()
}
#[test]
fn t9_rpc_client_notifications_exact_then_wildcard() {
    let rig = rig();
    let (exact, wild): (Seen, Seen) = (Arc::default(), Arc::default());
    let order = Arc::new(Mutex::new(Vec::new()));
    let _keep_exact = rig
        .chan
        .on_notification("session/update", recorder(&exact, &order, "exact"));
    let _keep_wild = rig
        .chan
        .on_notification("*", recorder(&wild, &order, "wild"));
    let params = "{\"sessionId\":\"s1\",\"update\":{\"x\":1}}";
    rig.fake.send_out(&notification("session/update", params));
    rig.fake.send_out(&notification("other", "{}"));
    wait_for("three deliveries", || order.lock().unwrap().len() >= 3);
    let exact = exact.lock().unwrap().clone();
    assert!(
        exact == vec![("session/update".to_string(), jv(params))],
        "exact handler params mismatch"
    );
    let wild: Vec<String> = wild
        .lock()
        .unwrap()
        .iter()
        .map(|(m, _)| m.clone())
        .collect();
    assert_eq!(wild, vec!["session/update", "other"]);
    let order = order.lock().unwrap().clone();
    assert_eq!(
        order,
        vec!["exact:session/update", "wild:session/update", "wild:other"]
    );
}
#[test]
fn t9_rpc_client_unsubscribe_stops_delivery() {
    let rig = rig();
    let (gone, kept): (Seen, Seen) = (Arc::default(), Arc::default());
    let order = Arc::new(Mutex::new(Vec::new()));
    let unsubscribe = rig
        .chan
        .on_notification("ev", recorder(&gone, &order, "gone"));
    let _keep = rig
        .chan
        .on_notification("ev", recorder(&kept, &order, "kept"));
    rig.fake.send_out(&notification("ev", "{\"n\":1}"));
    wait_for("first delivery", || order.lock().unwrap().len() >= 2);
    unsubscribe();
    rig.fake.send_out(&notification("ev", "{\"n\":2}"));
    wait_for("second delivery", || kept.lock().unwrap().len() >= 2);
    assert_eq!(gone.lock().unwrap().len(), 1);
    assert_eq!(kept.lock().unwrap().len(), 2);
}

const CANCELLED: &str = "{\"outcome\":{\"outcome\":\"cancelled\"}}";

fn server_request(id: &str, method: &str) -> Vec<u8> {
    format!("{{\"jsonrpc\":\"2.0\",\"id\":\"{id}\",\"method\":\"{method}\",\"params\":{{}}}}\n")
        .into_bytes()
}
#[test]
fn t9_rpc_client_server_request_result_and_32601() {
    let rig = rig();
    let _keep = rig.chan.on_request(
        "session/request_permission",
        Box::new(|_params: &JsonValue, _method: &str| Ok(jv(CANCELLED))),
    );
    rig.fake
        .send_out(&server_request("srv-1", "session/request_permission"));
    rig.fake.send_out(&server_request("srv-2", "fs/unknown"));
    let lines = wait_lines(&rig, 2);
    let by_id = |id: &str| lines.iter().find(|line| line["id"] == id).cloned();
    let granted = by_id("srv-1").expect("srv-1 answered");
    let refused = by_id("srv-2").expect("srv-2 answered");
    let result = serde_json::json!({"outcome": {"outcome": "cancelled"}});
    let expected = serde_json::json!({"jsonrpc": "2.0", "id": "srv-1", "result": result});
    assert!(granted == expected, "server request reply mismatch");
    assert_eq!(refused["error"]["code"], -32601);
}
#[test]
fn t9_rpc_client_notify_has_no_id() {
    let rig = rig();
    let params = jv("{\"sessionId\":\"s1\"}");
    let sent = rig.chan.notify("session/cancel", &params, &DEFAULT_BOUND);
    assert_eq!(sent, Ok(()));
    let lines = wait_lines(&rig, 1);
    assert_eq!(lines[0]["jsonrpc"], "2.0");
    assert_eq!(lines[0]["method"], "session/cancel");
    assert!(
        lines[0]["params"] == serde_json::json!({"sessionId": "s1"}),
        "notify params mismatch"
    );
    assert!(lines[0].get("id").is_none());
}
#[test]
fn t10_rpc_client_malformed_line_reported_and_continues() {
    let rig = rig();
    let pending = ask(
        &rig,
        "after-garbage",
        JsonValue::Null,
        RequestBound::Default,
    );
    wait_lines(&rig, 1);
    rig.fake.send_out(b"this is not json\n");
    rig.fake.send_out(&reply("1", "{\"ok\":true}"));
    assert!(
        pending.join().unwrap() == Ok(jv("{\"ok\":true}")),
        "request result after malformed line mismatch"
    );
    assert_eq!(error_reasons(&rig), vec!["malformed_line"]);
}
#[test]
fn t10_rpc_client_stderr_sanitized() {
    let rig = rig();
    rig.fake.send_err("\u{1b}[31mwarn\u{1b}[0m\n".as_bytes());
    wait_for("stderr text", || !rig.stderr.lock().unwrap().is_empty());
    let text = rig.stderr.lock().unwrap().concat();
    assert!(text == "warn\n", "stderr changed");
    assert!(!text.contains('\u{1b}'));
}

fn feed_unterminated(rig: &Rig, chunks: usize) {
    let chunk = vec![b'a'; 1024 * 1024];
    for _ in 0..chunks {
        rig.fake.send_out(&chunk);
    }
}
#[test]
fn t10_rpc_client_oversize_line_fails_pending_and_kills() {
    let rig = rig();
    let pending = ask(&rig, "big", JsonValue::Null, RequestBound::Default);
    wait_lines(&rig, 1);
    let second = ask(&rig, "big2", JsonValue::Null, RequestBound::Default);
    wait_lines(&rig, 2);
    feed_unterminated(&rig, 17);
    let error = match pending.join().unwrap() {
        Err(error) => error,
        Ok(_) => panic!("oversize must fail pending"),
    };
    assert_eq!(reason(&error), "line_too_large");
    let second_result = second.join().unwrap();
    assert!(matches!(second_result, Err(error) if reason(&error) == "line_too_large"));
    let limit = JsonValue::Number(JsonNumber::Unsigned(16_777_216));
    assert!(
        error.details.get("limit") == Some(&limit),
        "limit detail differs"
    );
    wait_for("kill request", || rig.fake.close_count() >= 1);
    assert_eq!(error_reasons(&rig), vec!["line_too_large"]);
    let closes = rig.fake.closes.lock().unwrap().clone();
    assert_eq!(closes.len(), 1);
    assert_eq!(closes[0].mode, TreeCloseMode::Cancel);
    assert_eq!(closes[0].tree, tree());
}
#[test]
fn t10_rpc_client_oversize_kill_bound_30s() {
    let rig = rig();
    feed_unterminated(&rig, 17);
    wait_for("kill request", || rig.fake.close_count() >= 1);
    let remaining = rig.fake.closes.lock().unwrap()[0].deadline.remaining_ms;
    assert!(remaining > 0 && remaining <= tree_kill_bound_ms());
}
#[test]
fn t10_rpc_client_nine_mib_response_no_kill() {
    let rig = rig();
    let pending = ask(&rig, "big", JsonValue::Null, RequestBound::Default);
    wait_lines(&rig, 1);
    let body = "x".repeat(9 * 1024 * 1024);
    let line = format!("{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":\"{body}\"}}\n").into_bytes();
    for piece in line.chunks(1024 * 1024) {
        rig.fake.send_out(piece);
    }
    let answer = pending.join().unwrap();
    assert!(matches!(&answer, Ok(JsonValue::String(text)) if *text == body));
    assert_eq!(rig.fake.close_count(), 0);
}
#[test]
fn t9_rpc_client_broken_pipe_write_fails_cleanly() {
    let rig = rig();
    rig.fake.broken.store(true, Ordering::SeqCst);
    let error = rig
        .chan
        .request("dead-child", &JsonValue::Null, &RequestBound::Default)
        .err()
        .unwrap_or_else(|| panic!("write fails"));
    assert_eq!(reason(&error), "write_failed");
    let notified = rig.chan.notify("note", &JsonValue::Null, &DEFAULT_BOUND);
    assert_eq!(
        notified.err().map(|e| reason(&e)),
        Some("write_failed".to_string())
    );
    rig.fake.set_exit(Some(1), None);
    rig.fake.end_pipes();
    wait_for("exit", || rig.chan.exit_status().is_some());
    assert!(rig.errors.lock().unwrap().is_empty());
}
#[test]
fn t9_rpc_client_close_cancel_kills_spawned_tree() {
    let rig = rig();
    let result = rig
        .chan
        .close(TreeCloseMode::Cancel, &turn(5_000))
        .expect("port result");
    let closes = rig.fake.closes.lock().unwrap().clone();
    assert_eq!(closes.len(), 1);
    assert_eq!(closes[0].mode, TreeCloseMode::Cancel);
    assert_eq!(closes[0].tree, tree());
    assert_eq!(result, close_result(TreeCloseStatus::VerifiedDead));
    let exit = RpcExit {
        exit_code: None,
        signal: Some("SIGTERM".to_string()),
    };
    assert_eq!(rig.chan.exit_status(), Some(exit));
}
#[test]
fn t9_rpc_client_close_drain_timeout_then_kill() {
    let rig = rig_with(Fake::new(), &opts(30_000, 30));
    let start = Instant::now();
    let result = rig
        .chan
        .close(TreeCloseMode::Drain, &turn(5_000))
        .expect("port result");
    let elapsed = start.elapsed();
    let closes = rig.fake.closes.lock().unwrap().clone();
    assert_eq!(closes.len(), 1);
    assert_eq!(closes[0].mode, TreeCloseMode::Cancel);
    assert_eq!(result, close_result(TreeCloseStatus::VerifiedDead));
    assert!(elapsed >= ms(30));
}
#[test]
fn s3_rpc_client_close_waits_for_cleanup() {
    let rig = rig();
    *rig.fake.close_delay.lock().unwrap() = ms(200);
    let start = Instant::now();
    let result = rig
        .chan
        .close(TreeCloseMode::Cancel, &turn(5_000))
        .expect("port result");
    assert!(start.elapsed() >= ms(200));
    assert_eq!(result.status, TreeCloseStatus::VerifiedDead);
}

fn stalled_result() -> TreeCloseResult {
    let mut result = close_result(TreeCloseStatus::CleanupUnconfirmed);
    result.unconfirmed_scopes = vec!["descendant".to_string()];
    result.pending_operation_id = Some("op_1".to_string());
    result.signal = None;
    result
}
#[test]
fn s3_rpc_client_stalled_cleanup_is_not_success() {
    let rig = rig();
    *rig.fake.close_result.lock().unwrap() = stalled_result();
    rig.fake.ends_child.store(false, Ordering::SeqCst);
    let result = rig
        .chan
        .close(TreeCloseMode::Cancel, &turn(5_000))
        .expect("port result");
    assert_eq!(result.status, TreeCloseStatus::CleanupUnconfirmed);
    assert_eq!(result.pending_operation_id, Some("op_1".to_string()));
    assert_eq!(result.unconfirmed_scopes, vec!["descendant".to_string()]);
}
#[test]
fn s3_rpc_client_no_fabricated_exit_while_close_stalled() {
    let rig = rig();
    *rig.fake.close_result.lock().unwrap() = stalled_result();
    *rig.fake.close_delay.lock().unwrap() = ms(400);
    rig.fake.ends_child.store(false, Ordering::SeqCst);
    let chan = Arc::clone(&rig.chan);
    let closing = std::thread::spawn(move || chan.close(TreeCloseMode::Cancel, &turn(5_000)));
    wait_for("close request", || rig.fake.close_count() >= 1);
    assert_eq!(rig.chan.exit_status(), None);
    assert!(rig.chan.wait_exit(&turn(50)).is_err());
    let result = closing.join().unwrap().expect("port result");
    assert_eq!(result.status, TreeCloseStatus::CleanupUnconfirmed);
    assert_eq!(rig.chan.exit_status(), None);
}
#[test]
fn s5_rpc_client_drain_still_cleans_group() {
    let rig = rig();
    rig.fake.exits_on_eof.store(true, Ordering::SeqCst);
    *rig.fake.close_result.lock().unwrap() = stalled_result();
    rig.fake.ends_child.store(false, Ordering::SeqCst);
    rig.fake.end_pipes();
    let result = rig
        .chan
        .close(TreeCloseMode::Drain, &turn(5_000))
        .expect("port result");
    let closes = rig.fake.closes.lock().unwrap().clone();
    assert_eq!(closes.len(), 1);
    assert_eq!(closes[0].mode, TreeCloseMode::Drain);
    assert_eq!(result.status, TreeCloseStatus::CleanupUnconfirmed);
}
#[test]
fn b5_rpc_client_cancel_settles_never_answering_child() {
    let rig = rig();
    let pending = ask(&rig, "never", JsonValue::Null, RequestBound::Default);
    wait_lines(&rig, 1);
    let result = rig.chan.close(TreeCloseMode::Cancel, &turn(5_000));
    assert_eq!(result.map(|r| r.status), Ok(TreeCloseStatus::VerifiedDead));
    let error = pending
        .join()
        .unwrap()
        .err()
        .unwrap_or_else(|| panic!("pending fails when the child is closed"));
    assert_eq!(reason(&error), "process_exited");
    assert!(rig.fake.out_returned.load(Ordering::SeqCst));
}

#[test]
fn edge_whitespace_command_goes_to_port() {
    let fake = Fake::new();
    let (spawned, _sinks) = try_spawn(&fake, &spawn_request("   "), &opts(30_000, 5_000));
    assert!(spawned.is_ok());
    assert_eq!(fake.spawns.lock().unwrap()[0].command, "   ");
}
#[test]
fn edge_spawn_request_fields_forwarded_verbatim() {
    let mut variants: Vec<ProcessSpawnRequest> = Vec::new();
    let mut base = spawn_request("中文-agent");
    base.argv = vec![
        "".to_string(),
        "  ".to_string(),
        "中 文".to_string(),
        "x".to_string(),
        "x".to_string(),
    ];
    base.cwd = PathBuf::from("目錄/work");
    base.environment.insert("EMPTY".to_string(), String::new());
    base.environment
        .insert("BLANK".to_string(), "  ".to_string());
    base.environment
        .insert("UNI".to_string(), "中 文".to_string());
    base.deadline.remaining_ms = 0;
    variants.push(base);
    variants.push(spawn_request("agent-binary"));
    for cwd in ["", " "] {
        let mut odd_cwd = spawn_request("agent-binary");
        odd_cwd.cwd = PathBuf::from(cwd);
        variants.push(odd_cwd);
    }
    for request in variants {
        let fake = Fake::new();
        let (spawned, _sinks) = try_spawn(&fake, &request, &opts(30_000, 5_000));
        assert!(spawned.is_ok());
        let seen = fake.spawns.lock().unwrap().clone();
        assert!(seen.len() == 1 && seen[0] == request);
    }
}
#[test]
fn edge_empty_method_is_invalid_input() {
    let rig = rig();
    let error = rig
        .chan
        .request("", &JsonValue::Null, &RequestBound::Default)
        .err()
        .unwrap_or_else(|| panic!("empty method is refused"));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(rig.fake.written().is_empty());
}
#[test]
fn edge_notify_empty_method_is_invalid_input() {
    let rig = rig();
    let error = rig
        .chan
        .notify("", &JsonValue::Null, &DEFAULT_BOUND)
        .err()
        .unwrap_or_else(|| panic!("empty method is refused"));
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(rig.fake.written().is_empty());
}
#[test]
fn edge_method_names_forwarded_verbatim() {
    let rig = rig();
    for (index, method) in ["  ", "会话/新"].into_iter().enumerate() {
        let sent = rig.chan.notify(method, &JsonValue::Null, &DEFAULT_BOUND);
        assert_eq!(sent, Ok(()));
        let lines = wait_lines(&rig, index + 1);
        assert_eq!(lines[index]["method"], method);
    }
    let pending = ask(&rig, "  ", JsonValue::Null, RequestBound::Default);
    let lines = wait_lines(&rig, 3);
    assert_eq!(lines[2]["method"], "  ");
    rig.fake.send_out(&reply("1", "true"));
    assert!(
        pending.join().unwrap() == Ok(JsonValue::Bool(true)),
        "response differs"
    );
}
#[test]
fn edge_request_params_forwarded_verbatim() {
    let rig = rig();
    let cases = [
        ("{}", Some(serde_json::json!({}))),
        ("\"\"", Some(serde_json::json!(""))),
        ("\"  \"", Some(serde_json::json!("  "))),
        ("0", Some(serde_json::json!(0))),
        ("-1", Some(serde_json::json!(-1))),
        ("\"中文\"", Some(serde_json::json!("中文"))),
        ("[1,2]", Some(serde_json::json!([1, 2]))),
        ("null", None),
    ];
    for (index, (params, expected)) in cases.iter().enumerate() {
        let pending = ask(&rig, "p", jv(params), RequestBound::Default);
        wait_lines(&rig, 2 * index + 1);
        rig.fake.send_out(&reply(&(index + 1).to_string(), "true"));
        assert!(
            pending.join().unwrap() == Ok(JsonValue::Bool(true)),
            "response differs"
        );
        assert_eq!(rig.chan.notify("n", &jv(params), &DEFAULT_BOUND), Ok(()));
        let lines = wait_lines(&rig, 2 * index + 2);
        assert!(
            lines[2 * index].get("params") == expected.as_ref(),
            "request params mismatch"
        );
        assert!(
            lines[2 * index + 1].get("params") == expected.as_ref(),
            "notify params mismatch"
        );
    }
}
#[test]
fn edge_default_bound_without_override_answers() {
    let rig = rig();
    let pending = ask(&rig, "quick", JsonValue::Null, RequestBound::Default);
    wait_lines(&rig, 1);
    rig.fake.send_out(&reply("1", "true"));
    let answer = pending.join().unwrap();
    assert!(
        answer == Ok(JsonValue::Bool(true)),
        "quick request answer differs"
    );
}
#[test]
fn edge_notify_broken_pipe_write_failed() {
    let rig = rig();
    rig.fake.broken.store(true, Ordering::SeqCst);
    let sent = rig.chan.notify("note", &JsonValue::Null, &DEFAULT_BOUND);
    assert_eq!(
        sent.err().map(|e| reason(&e)),
        Some("write_failed".to_string())
    );
}

fn answer_with(value: &'static str) -> RequestHandler {
    Box::new(move |_params: &JsonValue, _method: &str| Ok(JsonValue::String(value.to_string())))
}
#[test]
fn edge_on_request_unsubscribe_restores_32601() {
    let rig = rig();
    let methods = ["", "  ", "会话", "dup", "gone"];
    let _keep = [
        rig.chan.on_request("", answer_with("empty")),
        rig.chan.on_request("  ", answer_with("blank")),
        rig.chan.on_request("会话", answer_with("unicode")),
        rig.chan.on_request("dup", answer_with("first")),
        rig.chan.on_request("dup", answer_with("second")),
    ];
    let unsubscribe = rig.chan.on_request("gone", answer_with("bye"));
    for (index, method) in methods.iter().enumerate() {
        rig.fake
            .send_out(&server_request(&format!("r{index}"), method));
    }
    let lines = wait_lines(&rig, 5);
    let find = |lines: &[serde_json::Value], id: &str| {
        lines
            .iter()
            .find(|line| line["id"] == id)
            .cloned()
            .expect("answered")
    };
    let expected = ["empty", "blank", "unicode", "second", "bye"];
    for (index, want) in expected.iter().enumerate() {
        assert!(
            find(&lines, &format!("r{index}"))["result"] == *want,
            "server request result mismatch"
        );
    }
    unsubscribe();
    rig.fake.send_out(&server_request("r5", "gone"));
    let lines = wait_lines(&rig, 6);
    assert_eq!(find(&lines, "r5")["error"]["code"], -32601);
}

fn padded_response(total: usize) -> Vec<u8> {
    let (head, tail) = ("{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":\"", "\"}");
    let pad = "p".repeat(total - head.len() - tail.len());
    format!("{head}{pad}{tail}\n").into_bytes()
}

fn feed_in_pieces(rig: &Rig, bytes: &[u8]) {
    for piece in bytes.chunks(1024 * 1024) {
        rig.fake.send_out(piece);
    }
}

#[test]
fn edge_exact_cap_line_accepted() {
    let rig = rig();
    let pending = ask(&rig, "cap", JsonValue::Null, RequestBound::Default);
    wait_lines(&rig, 1);
    feed_in_pieces(&rig, &padded_response(16_777_216));
    let answer = pending.join().unwrap();
    assert!(matches!(&answer, Ok(JsonValue::String(text)) if text.len() == 16_777_216 - 36));
    assert_eq!(rig.fake.close_count(), 0);
}

#[test]
fn edge_one_over_cap_terminated_line_fails() {
    let rig = rig();
    let pending = ask(&rig, "cap", JsonValue::Null, RequestBound::Default);
    wait_lines(&rig, 1);
    feed_in_pieces(&rig, &padded_response(16_777_217));
    let error = pending
        .join()
        .unwrap()
        .err()
        .unwrap_or_else(|| panic!("one byte over the cap fails"));
    assert_eq!(reason(&error), "line_too_large");
    wait_for("kill request", || rig.fake.close_count() >= 1);
    assert_eq!(
        rig.fake.closes.lock().unwrap()[0].mode,
        TreeCloseMode::Cancel
    );
}

#[test]
fn edge_stdout_line_shapes() {
    let rig = rig();
    let pending = ask(&rig, "shapes", JsonValue::Null, RequestBound::Default);
    wait_lines(&rig, 1);
    for line in [
        "\n",
        "   \n",
        "\r\n",
        "[1,2]\n",
        "{\"jsonrpc\":\"2.0\"}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":77,\"result\":1}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"extra\":true,\"result\":\"中\"}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"extra\":true,\"result\":\"中\"}\n",
    ] {
        rig.fake.send_out(line.as_bytes());
    }
    assert!(
        pending.join().unwrap() == Ok(JsonValue::String("中".to_string())),
        "response payload mismatch"
    );
    wait_for("four reports", || rig.errors.lock().unwrap().len() >= 4);
    let expected = [
        "invalid_message",
        "invalid_message",
        "unmatched_response",
        "unmatched_response",
    ];
    assert_eq!(error_reasons(&rig), expected);
}

#[test]
fn edge_zero_bounds_time_out_at_once() {
    let rig = rig_with(Fake::new(), &opts(0, 5_000));
    let by_option = rig
        .chan
        .request("z", &JsonValue::Null, &RequestBound::Default);
    let by_finite = rig
        .chan
        .request("z", &JsonValue::Null, &RequestBound::Finite(0));
    assert_eq!(
        by_option.err().map(|e| reason(&e)),
        Some("timeout".to_string())
    );
    assert_eq!(
        by_finite.err().map(|e| reason(&e)),
        Some("timeout".to_string())
    );
    assert!(rig.fake.written().is_empty());
}

#[test]
#[rustfmt::skip]
fn edge_past_outer_deadline_times_out_at_once() {
    let rig = rig();
    let past = TurnDeadline { expires_at: Instant::now(), cleanup_budget: Duration::ZERO };
    let answer = rig.chan.request("late", &JsonValue::Null, &RequestBound::Outer(past.clone()));
    assert_eq!(answer.err().map(|e| reason(&e)), Some("timeout".into()));
    let sent = rig.chan.notify("initialized", &JsonValue::Null, &RequestBound::Outer(past));
    assert_eq!(sent.err().map(|e| reason(&e)), Some("timeout".into()));
    assert!(rig.fake.written().is_empty());
}

#[test]
fn expired_notification_does_not_write() {
    let rig = rig();
    let past = TurnDeadline {
        expires_at: Instant::now(),
        cleanup_budget: Duration::ZERO,
    };
    let result = rig
        .chan
        .notify("initialized", &JsonValue::Null, &RequestBound::Outer(past));
    assert_eq!(
        result.err().map(|error| reason(&error)),
        Some("timeout".into())
    );
    assert!(rig.fake.written().is_empty());
}

#[test]
fn edge_zero_drain_timeout_cancels_at_once() {
    let rig = rig_with(Fake::new(), &opts(30_000, 0));
    let result = rig.chan.close(TreeCloseMode::Drain, &turn(5_000));
    assert_eq!(result.map(|r| r.status), Ok(TreeCloseStatus::VerifiedDead));
    assert_eq!(
        rig.fake.closes.lock().unwrap()[0].mode,
        TreeCloseMode::Cancel
    );
    assert_eq!(rig.fake.close_count(), 1);
}

#[test]
fn edge_unregistered_notification_ignored() {
    let rig = rig();
    let seen: Seen = Arc::default();
    let order = Arc::new(Mutex::new(Vec::new()));
    let _keep = rig
        .chan
        .on_notification("known", recorder(&seen, &order, "k"));
    rig.fake.send_out(&notification("unknown", "{}"));
    rig.fake.send_out(&notification("known", "{}"));
    wait_for("known delivery", || !order.lock().unwrap().is_empty());
    assert_eq!(order.lock().unwrap().clone(), vec!["k:known"]);
    assert!(rig.errors.lock().unwrap().is_empty());
}

#[test]
fn edge_notification_method_keys_exact_match() {
    let rig = rig();
    let order = Arc::new(Mutex::new(Vec::new()));
    let seen: Seen = Arc::default();
    let names = ["", "  ", "会话/更新", "dup"];
    let mut keep = Vec::new();
    for name in names {
        keep.push(rig.chan.on_notification(name, recorder(&seen, &order, "h")));
    }
    keep.push(
        rig.chan
            .on_notification("dup", recorder(&seen, &order, "second")),
    );
    for name in names {
        rig.fake.send_out(&notification(name, "{}"));
    }
    wait_for("all deliveries", || order.lock().unwrap().len() >= 5);
    let got = order.lock().unwrap().clone();
    assert_eq!(
        got,
        vec!["h:", "h:  ", "h:会话/更新", "h:dup", "second:dup"]
    );
}

#[path = "u_c5_transports_b_rpc_client/close_cases.rs"]
mod close_cases;

#[test]
fn edge_handler_error_response() {
    let rig = rig();
    let _keep = rig
        .chan
        .on_request("fail", Box::new(|_, _| Err(unsupported())));
    rig.fake.send_out(&server_request("err", "fail"));
    let lines = wait_lines(&rig, 1);
    assert_eq!(lines[0]["error"]["code"], -32603);
}

#[path = "u_c5_transports_b_rpc_client/two_phase.rs"]
mod two_phase;

#[test]
fn failed_write_disables_connection() {
    let rig = rig();
    rig.fake.partial_write.store(1, Ordering::SeqCst);
    assert!(
        rig.chan
            .notify("first", &JsonValue::Null, &DEFAULT_BOUND)
            .is_err()
    );
    let prefix = rig.fake.stdin_bytes.lock().unwrap().clone();
    assert_eq!(prefix.len(), 4);
    assert!(
        rig.chan
            .notify("second", &JsonValue::Null, &DEFAULT_BOUND)
            .is_err()
    );
    assert_eq!(*rig.fake.stdin_bytes.lock().unwrap(), prefix);
}

#[test]
fn open_refusal_rpc_client_classifies_only_model_open_errors() {
    let cases = [
        (
            "session/set_model",
            false,
            -32602,
            "model X not found",
            "null",
            Some("model_not_found"),
        ),
        (
            "session/set_model",
            false,
            -32602,
            "bad session id",
            "null",
            None,
        ),
        (
            "session/set_model",
            false,
            -32000,
            "Authentication required",
            "null",
            Some("auth_failed"),
        ),
        (
            "session/set_config_option",
            true,
            -32000,
            "Authentication required",
            "null",
            Some("auth_failed"),
        ),
        (
            "thread/start",
            false,
            -32000,
            "Unknown model X",
            "null",
            Some("model_not_found"),
        ),
        (
            "session/set_model",
            false,
            -32602,
            "",
            "null",
            Some("model_not_found"),
        ),
        (
            "thread/start",
            false,
            -32602,
            "Unknown model X",
            "null",
            Some("model_not_found"),
        ),
        (
            "thread/resume",
            false,
            -32602,
            "effort high is not supported by model X",
            "null",
            None,
        ),
        (
            "thread/start",
            false,
            -32602,
            "reasoning is not supported by model X",
            "null",
            None,
        ),
        (
            "thread/start",
            false,
            -32602,
            "folder not found",
            "null",
            None,
        ),
        (
            "thread/start",
            false,
            -32602,
            "",
            "{\"reason\":\"modelNotFound\"}",
            Some("model_not_found"),
        ),
        (
            "thread/start",
            false,
            -32602,
            "",
            "{\"code\":403}",
            Some("auth_failed"),
        ),
        (
            "thread/start",
            false,
            -32602,
            "",
            "{\"status\":404}",
            Some("model_not_found"),
        ),
        (
            "thread/start",
            false,
            -32602,
            "",
            "{\"codexErrorInfo\":{\"httpConnectionFailed\":{\"httpStatusCode\":404}}}",
            Some("model_not_found"),
        ),
        (
            "session/set_config_option",
            true,
            -32602,
            "model X not available",
            "null",
            Some("model_not_found"),
        ),
        (
            "session/set_config_option",
            false,
            -32602,
            "model X not available",
            "null",
            None,
        ),
        (
            "session/set_config_option",
            false,
            -32602,
            "effort high is not supported by model X",
            "{\"code\":404}",
            None,
        ),
        (
            "turn/start",
            false,
            -32602,
            "model X not found",
            "null",
            None,
        ),
    ];
    for (method, model_option, code, message, data, expected) in cases {
        let rig = rig();
        let chan = Arc::clone(&rig.chan);
        let method_owned = method.to_string();
        let pending = std::thread::spawn(move || {
            if model_option {
                chan.request_model_option(&method_owned, &JsonValue::Null, &RequestBound::Default)
            } else {
                chan.request(&method_owned, &JsonValue::Null, &RequestBound::Default)
            }
        });
        wait_lines(&rig, 1);
        let response = serde_json::json!({"jsonrpc":"2.0", "id":1, "error": {"code":code, "message":message, "data":serde_json::from_str::<serde_json::Value>(data).unwrap()}});
        rig.fake.send_out(format!("{response}\n").as_bytes());
        let error = pending.join().unwrap().unwrap_err();
        let expected = expected.map(|value| JsonValue::String(value.to_string()));
        assert_eq!(
            error.details.get("failure_class"),
            expected.as_ref(),
            "{method}: {message}"
        );
    }
}

#[test]
fn open_refusal_rpc_client_uses_the_requested_model_id() {
    for (method, option, params) in [
        (
            "session/set_model",
            false,
            r#"{"modelId":"grok-4-fast-reasoning"}"#,
        ),
        (
            "session/set_config_option",
            true,
            r#"{"value":"grok-4-fast-reasoning"}"#,
        ),
        (
            "thread/start",
            false,
            r#"{"model":"grok-4-fast-reasoning"}"#,
        ),
        (
            "thread/resume",
            false,
            r#"{"model":"grok-4-fast-reasoning"}"#,
        ),
    ] {
        let rig = rig();
        let chan = Arc::clone(&rig.chan);
        let params = jv(params);
        let pending = std::thread::spawn(move || {
            if option {
                chan.request_model_option(method, &params, &RequestBound::Default)
            } else {
                chan.request(method, &params, &RequestBound::Default)
            }
        });
        wait_lines(&rig, 1);
        rig.fake.send_out(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32603,\"message\":\"model grok-4-fast-reasoning not found\"}}\n");
        let error = pending.join().unwrap().unwrap_err();
        assert_eq!(
            error.details.get("failure_class"),
            Some(&JsonValue::String("model_not_found".into())),
            "{method}"
        );
    }
}

#[test]
fn open_refusal_rpc_client_matches_the_whole_requested_model_id() {
    for (model, message, expected) in [
        ("auto", "automatic is not available", None),
        ("o3", "repo3 was not found", None),
        ("o3", "repo/o3 was not found", None),
        ("o3", "o3/config was not found", None),
        ("o3", "C:\\repo\\o3 was not found", None),
        ("o3", "o3.txt was not found", None),
        ("o3", "unknown `O3`", Some("model_not_found")),
        ("o3", "not found: o3.", Some("model_not_found")),
        (
            "vendor/o3",
            "vendor/o3 not available",
            Some("model_not_found"),
        ),
    ] {
        let rig = rig();
        let chan = Arc::clone(&rig.chan);
        let params = jv(&serde_json::json!({"model": model}).to_string());
        let pending = std::thread::spawn(move || {
            chan.request("thread/resume", &params, &RequestBound::Default)
        });
        wait_lines(&rig, 1);
        let response = serde_json::json!({
            "jsonrpc": "2.0", "id": 1,
            "error": {"code": -32603, "message": message},
        });
        rig.fake.send_out(format!("{response}\n").as_bytes());
        let error = pending.join().unwrap().unwrap_err();
        let expected = expected.map(|class| JsonValue::String(class.into()));
        assert_eq!(
            error.details.get("failure_class"),
            expected.as_ref(),
            "{message}"
        );
    }
}
