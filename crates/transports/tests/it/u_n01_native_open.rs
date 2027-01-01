use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime};
use wefton_contracts::usage_records::RuntimeProbeContextInput;
use wefton_contracts::{platform_records as pr, platform_tree_records as tree};
use wefton_execution_ports::process::{self, ProcessPort};
use wefton_execution_ports::transport::{RuntimeOpenRequest, RuntimeWriteAccess, TransportPort};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_transports::session_rpc::{
    NativeRpcAdmissionInputs, NativeRpcEvidenceContext, NativeRpcProtocolProfile,
    NativeRpcSessionConfig, ThreadSandbox, open_native_rpc_transport,
};
use wefton_transports::xport_native_rpc::default_native_methods;

const BINARY: &str = "046cfe6da4cb02263537141873d63f8a7b457062aabc4a47d99a08c37ccec51b";
const SCHEMA: &str = "sha256:7fc7cd4b53cf2f9cb01e3d6898eccf8d0ee2f1fa18c7111b452795373599d3f3";

#[derive(Clone, Copy)]
#[rustfmt::skip]
enum Script { #[cfg_attr(not(feature = "test-runtime"), allow(dead_code))] AcpLimitExit, #[cfg_attr(not(feature = "test-runtime"), allow(dead_code))] AcpSuccess, OpenModelRefused, OpenExit, Recorded, Success, Malformed, RawMalformed, Error, InitError, SpawnFailure, TurnSuccess, TurnMessages, TurnNoRef, TurnTimeout, TrialUnauthorized, TrialUnsupportedModel, TurnFailed, TurnMalformed, TurnError, TurnExit, TurnExitAfter, TurnUnknown, TurnHold, TurnIgnore, TurnInterruptError, TurnToolActivity, TurnToolProgress, TurnToolExit }

#[rustfmt::skip]
struct Reader { rx: mpsc::Receiver<Vec<u8>>, current: std::io::Cursor<Vec<u8>> }
#[rustfmt::skip]
impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let count = self.current.read(buf)?;
            if count > 0 { return Ok(count); }
            match self.rx.recv() {
                Ok(next) if !next.is_empty() => self.current = std::io::Cursor::new(next),
                _ => return Ok(0),
            }
        }
    }
}

fn recorded_frames() -> &'static serde_json::Value {
    static FRAMES: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
    FRAMES
        .get_or_init(|| serde_json::from_str(include_str!("fixtures/codex-0.170.0.json")).unwrap())
}

fn replay_request(tx: &mpsc::Sender<Vec<u8>>, mut frame: serde_json::Value) -> io::Result<()> {
    let recorded = &recorded_frames()[frame["method"].as_str().unwrap()];
    let mut expected = recorded["request"].as_object().unwrap().clone();
    if frame["method"] == "initialize" {
        // The recording identifies the client that made it. Expect this build on replay.
        expected.get_mut("params").unwrap()["clientInfo"]["version"] =
            env!("CARGO_PKG_VERSION").into();
    }
    let id = frame.as_object_mut().unwrap().remove("id");
    assert_eq!(expected.remove("id").is_some(), id.is_some());
    assert_eq!(frame, serde_json::Value::Object(expected));
    for recorded in recorded["responses"].as_array().unwrap() {
        let mut response = recorded.clone();
        if let Some(response_id) = response.get_mut("id") {
            *response_id = id.clone().unwrap();
        }
        let mut bytes = serde_json::to_vec(&response).unwrap();
        bytes.push(b'\n');
        tx.send(bytes)
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
    }
    Ok(())
}

#[rustfmt::skip]
struct Writer { tx: mpsc::Sender<Vec<u8>>, pending: Vec<u8>, seen: Arc<Mutex<Vec<serde_json::Value>>>, script: Script, exited: Arc<AtomicBool> }
#[rustfmt::skip]
impl Write for Writer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(data);
        while let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            let frame: serde_json::Value = serde_json::from_slice(&line).unwrap();
            self.seen.lock().unwrap().push(frame.clone());
            if matches!(self.script, Script::Recorded) {
                replay_request(&self.tx, frame)?;
                continue;
            }
            let Some(id) = frame.get("id") else { continue };
            let method = frame["method"].as_str().unwrap();
            if method == "thread/start" && matches!(self.script, Script::OpenExit) {
                self.exited.store(true, Ordering::SeqCst);
                self.tx.send(Vec::new()).map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
                continue;
            }
            if matches!(self.script, Script::RawMalformed) && method == "thread/start" {
                self.tx.send(b"not-json\n".to_vec()).unwrap();
                continue;
            }
            if method == "turn/start" && matches!(self.script, Script::TurnTimeout) { continue; }
            if method == "turn/start" && matches!(self.script, Script::TurnExit) {
                self.exited.store(true, Ordering::SeqCst);
                continue;
            }
            if method == "session/prompt" && matches!(self.script, Script::AcpLimitExit) {
                self.exited.store(true, Ordering::SeqCst);
                self.tx.send(Vec::new()).map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
                continue;
            }
            if method == "session/prompt" && matches!(self.script, Script::AcpSuccess) {
                let chunk = serde_json::json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"acp-session","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"hello"}}}});
                let mut bytes = serde_json::to_vec(&chunk).unwrap(); bytes.push(b'\n');
                self.tx.send(bytes).map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
            }
            let response = match method {
                "initialize" if matches!(self.script, Script::AcpLimitExit | Script::AcpSuccess) => serde_json::json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":1,"agentCapabilities":{}}}),
                "session/new" if matches!(self.script, Script::AcpLimitExit | Script::AcpSuccess) => serde_json::json!({"jsonrpc":"2.0","id":id,"result":{"sessionId":"acp-session"}}),
                "session/prompt" if matches!(self.script, Script::AcpSuccess) => serde_json::json!({"jsonrpc":"2.0","id":id,"result":{"stopReason":"end_turn"}}),
                "initialize" => if matches!(self.script, Script::InitError) { serde_json::json!({"jsonrpc":"2.0","id":id,"error":{"code":-32001,"message":"fixture error"}}) } else { serde_json::json!({"jsonrpc":"2.0","id":id,"result":{"codexHome":"/fixture","platformFamily":"unix","platformOs":"linux","userAgent":"fixture"}}) },
                "thread/start" | "thread/resume" => match self.script {
                    Script::Success | Script::TurnSuccess | Script::TurnMessages | Script::TurnNoRef | Script::TurnTimeout | Script::TrialUnauthorized | Script::TrialUnsupportedModel | Script::TurnFailed | Script::TurnMalformed | Script::TurnError | Script::TurnExit | Script::TurnExitAfter | Script::TurnUnknown | Script::TurnHold | Script::TurnIgnore | Script::TurnInterruptError | Script::TurnToolActivity | Script::TurnToolProgress | Script::TurnToolExit => serde_json::json!({"jsonrpc":"2.0","id":id,"result":{"thread":{"id":"runtime-thread"}}}),
                    Script::OpenModelRefused => serde_json::json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"model fixture not found"}}),
                    Script::Malformed => serde_json::json!({"jsonrpc":"2.0","id":id,"result":{"thread":{}}}),
                    Script::Error => serde_json::json!({"jsonrpc":"2.0","id":id,"error":{"code":-32001,"message":"fixture error"}}),
                    Script::AcpLimitExit | Script::AcpSuccess | Script::OpenExit | Script::Recorded | Script::RawMalformed | Script::InitError | Script::SpawnFailure => unreachable!(),
                },
                "turn/start" if matches!(self.script, Script::TurnNoRef) => serde_json::json!({"jsonrpc":"2.0","id":id,"result":{"turn":{}}}),
                "turn/start" if matches!(self.script, Script::TurnError) => {
                    let mut response = recorded_frames()["turn/start-missing-input"]["responses"][0].clone();
                    response["id"] = id.clone();
                    response
                }
                "turn/interrupt" if matches!(self.script, Script::TurnInterruptError) => serde_json::json!({"jsonrpc":"2.0","id":id,"error":{"code":-32001,"message":"fixture error"}}),
                "turn/interrupt" => serde_json::json!({"jsonrpc":"2.0","id":id,"result":{}}),
                "turn/steer" if matches!(self.script, Script::TurnInterruptError) => serde_json::json!({"jsonrpc":"2.0","id":id,"error":{"code":-32600,"message":"cannot steer a review turn","data":{"activeTurnNotSteerable":{"turnKind":"review"}}}}),
                "turn/steer" => serde_json::json!({"jsonrpc":"2.0","id":id,"result":{"turnId":"runtime-turn"}}),
                "turn/start" => serde_json::json!({"jsonrpc":"2.0","id":id,"result":{"turn":{"id":"runtime-turn"}}}),
                _ => panic!("unexpected method"),
            };
            let mut bytes = serde_json::to_vec(&response).unwrap();
            bytes.push(b'\n');
            if method == "turn/start" && !matches!(self.script, Script::TurnError | Script::TurnExitAfter) {
                let id = if matches!(self.script, Script::TurnUnknown) { "wrong" } else { "runtime-turn" };
                let frames = if matches!(self.script, Script::TurnMessages) {
                    serde_json::from_str(include_str!("fixtures/n01-two-assistant-messages.json")).unwrap()
                } else if matches!(self.script, Script::TrialUnauthorized) {
                    serde_json::from_str(include_str!("fixtures/n01-r5-failed-turn.json")).unwrap()
                } else if matches!(self.script, Script::TrialUnsupportedModel) {
                    serde_json::from_str(include_str!("fixtures/n01-r6-failed-turn.json")).unwrap()
                } else if matches!(self.script, Script::TurnMalformed) {
                    vec![serde_json::json!({"jsonrpc":"2.0","method":"turn/started","params":{}})]
                } else if matches!(self.script, Script::TurnToolActivity) {
                    let item = |method: &str, turn: &str, item_id: &str| serde_json::json!({"jsonrpc":"2.0","method":method,"params":{"threadId":"runtime-thread","turnId":turn,"item":{"type":"commandExecution","id":item_id}}});
                    vec![
                        serde_json::json!({"jsonrpc":"2.0","method":"turn/started","params":{"threadId":"runtime-thread","turn":{"id":id,"status":"inProgress","items":[]}}}),
                        item("item/started", "wrong", "stale"),
                        item("item/completed", id, "unmatched"),
                        item("item/started", id, "build"),
                        item("item/started", id, "build"),
                        item("item/completed", id, "build"),
                        item("item/completed", id, "build"),
                        item("item/started", id, "build"),
                        serde_json::json!({"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"runtime-thread","turn":{"id":id,"status":"failed","items":[],"error":{"code":"model_not_found","message":"catalog model intentionally rejected"}}}}),
                    ]
                } else if matches!(self.script, Script::TurnToolExit) {
                    vec![
                        serde_json::json!({"jsonrpc":"2.0","method":"turn/started","params":{"threadId":"runtime-thread","turn":{"id":id,"status":"inProgress","items":[]}}}),
                        serde_json::json!({"jsonrpc":"2.0","method":"item/started","params":{"threadId":"runtime-thread","turnId":id,"item":{"type":"commandExecution","id":"verify","command":"cargo test --workspace"}}}),
                    ]
                } else if matches!(self.script, Script::TurnToolProgress) {
                    // Schema-constructed (not a live recording: no codex binary on
                    // this seat) 0.163.0 app-server sequence: tool items with
                    // per-item deltas, one reasoning delta, trailing text.
                    // Item types (commandExecution/fileChange) and the
                    // {threadId, turnId, item} / {threadId, turnId, itemId} param
                    // shapes mirror fixtures/codex-schema/0.163.0/v2
                    // ItemCompletedNotification and AgentMessageDeltaNotification.
                    let tool = |method: &str, item_type: &str, item_id: &str| serde_json::json!({"jsonrpc":"2.0","method":method,"params":{"threadId":"runtime-thread","turnId":id,"item":{"type":item_type,"id":item_id}}});
                    let ended = |item_id: &str, status: &str| {
                        let mut row = tool("item/completed", "commandExecution", item_id);
                        row["params"]["item"]["status"] = serde_json::json!(status);
                        row
                    };
                    let delta = |method: &str, item_id: &str| serde_json::json!({"jsonrpc":"2.0","method":method,"params":{"threadId":"runtime-thread","turnId":id,"itemId":item_id}});
                    vec![
                        serde_json::json!({"jsonrpc":"2.0","method":"turn/started","params":{"threadId":"runtime-thread","turn":{"id":id,"status":"inProgress","items":[]}}}),
                        tool("item/started", "commandExecution", "build-1"),
                        delta("item/commandExecution/outputDelta", "build-1"),
                        delta("item/commandExecution/outputDelta", "build-1"),
                        tool("item/completed", "commandExecution", "build-1"),
                        tool("item/started", "fileChange", "patch-1"),
                        delta("item/fileChange/outputDelta", "patch-1"),
                        delta("item/fileChange/patchUpdated", "patch-1"),
                        tool("item/completed", "fileChange", "patch-1"),
                        tool("item/started", "commandExecution", "failed-1"),
                        ended("failed-1", "failed"),
                        tool("item/started", "commandExecution", "declined-1"),
                        ended("declined-1", "declined"),
                        // Even an unfamiliar status on item/completed closes the tool.
                        tool("item/started", "commandExecution", "cancelled-1"),
                        ended("cancelled-1", "cancelled"),
                        delta("item/reasoning/textDelta", "reason-1"),
                        serde_json::json!({"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"threadId":"runtime-thread","turnId":id,"itemId":"item","delta":"do"}}),
                        serde_json::json!({"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"threadId":"runtime-thread","turnId":id,"itemId":"item","delta":"ne"}}),
                        serde_json::json!({"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"runtime-thread","turn":{"id":id,"status":"completed","items":[]}}}),
                    ]
                } else if matches!(self.script, Script::TurnSuccess) {
                    vec![serde_json::json!({"jsonrpc":"2.0","method":"turn/started","params":{"threadId":"runtime-thread","turn":{"id":id,"status":"inProgress","items":[]}}}),
                         serde_json::json!({"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"threadId":"runtime-thread","turnId":id,"itemId":"item","delta":"hel"}}),
                         serde_json::json!({"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"threadId":"runtime-thread","turnId":id,"itemId":"item","delta":"lo"}}),
                         serde_json::json!({"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"runtime-thread","turn":{"id":id,"status":"completed","items":[]}}})]
                } else {
                    vec![serde_json::json!({"jsonrpc":"2.0","method":"turn/started","params":{"threadId":"runtime-thread","turn":{"id":id,"status":"inProgress","items":[]}}}),
                         serde_json::json!({"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"threadId":"runtime-thread","turnId":id,"itemId":"item","delta":"hello"}}),
                         serde_json::json!({"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"runtime-thread","turn":{"id":id,"status":if matches!(self.script, Script::TurnFailed) { "failed" } else { "completed" },"items":[]}}})]
                };
                let frames = if matches!(self.script, Script::TurnHold | Script::TurnIgnore | Script::TurnInterruptError) { frames.into_iter().take(2).collect() } else { frames };
                for frame in frames {
                    let mut bytes = serde_json::to_vec(&frame).unwrap(); bytes.push(b'\n');
                    self.tx.send(bytes).map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
                }
            }
            self.tx.send(bytes).map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
            if method == "turn/start" && matches!(self.script, Script::TurnExitAfter) { self.exited.store(true, Ordering::SeqCst); }
            if method == "turn/interrupt" && !matches!(self.script, Script::TurnIgnore | Script::TurnInterruptError) {
                let frame = serde_json::json!({"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"runtime-thread","turn":{"id":"runtime-turn","status":"interrupted","items":[]}}});
                let mut bytes = serde_json::to_vec(&frame).unwrap(); bytes.push(b'\n');
                self.tx.send(bytes).map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
                let late = serde_json::json!({"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"threadId":"runtime-thread","turnId":"runtime-turn","itemId":"item","delta":"late"}});
                let mut bytes = serde_json::to_vec(&late).unwrap(); bytes.push(b'\n');
                let _ = self.tx.send(bytes);
            }
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.exited.store(true, Ordering::SeqCst);
    }
}

struct FakeClock;
#[rustfmt::skip]
impl wefton_execution_ports::clock::ClockPort for FakeClock {
    fn now(&self) -> SystemTime { SystemTime::UNIX_EPOCH + Duration::from_secs(10) }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(&self, _: &wefton_contracts::platform_policy_records::OperationClock) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> { Err(unavailable()) }
}

struct RealOomTree {
    supervisor: wefton_process::tree_supervision::NativeTreeSupervisor,
    tree: tree::ProcessTreeIdentity,
}

#[rustfmt::skip]
struct FakeProcess { script: Script, seen: Arc<Mutex<Vec<serde_json::Value>>>, closes: Arc<AtomicUsize>, tx: Mutex<Option<mpsc::Sender<Vec<u8>>>>, exited: Arc<AtomicBool>, spawned: Arc<Mutex<Vec<BTreeMap<String, String>>>>, oom: Mutex<Option<RealOomTree>>, limit: Mutex<Option<process::LimitStop>>, limit_alive: AtomicBool, death_code: Mutex<Option<i32>>, death_signal: Mutex<Option<String>>, process_limit: Mutex<Option<process::ProcessLimitEvidence>>, scope_outcome_unreadable: AtomicBool }

struct StderrAfterClose {
    closes: Arc<AtomicUsize>,
    bytes: std::io::Cursor<Vec<u8>>,
}

impl Read for StderrAfterClose {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.closes.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        if self.closes.load(Ordering::SeqCst) == 0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "runtime was not closed",
            ));
        }
        self.bytes.read(buf)
    }
}
#[rustfmt::skip]
fn unavailable() -> WeftonError { WeftonError { code: ErrorCode::Unsupported, message: "unused".into(), details: BTreeMap::new() } }
#[rustfmt::skip]
fn identity() -> tree::ProcessTreeIdentity {
    tree::ProcessTreeIdentity {
        interface_revision: pr::interface_revision(), schema_version: pr::schema_version(), request_id: "fixture".into(),
        scope: pr::PlatformScope { os: "fixture".into(), user_identity: "fixture".into(), data_dir_identity: "fixture".into(), project_id: None },
        reason_code: "fixture".into(), tree_id: "fixture-tree".into(), work_identity_ref: "work".into(), owner_epoch: 1,
        boot_identity: "boot".into(), root_pid: 42, root_start_identity: "start".into(), supervision_ref: "supervision".into(),
        supervision_mechanism: tree::SupervisionMechanism::ProcessGroup, assignment_status: tree::AssignmentStatus::Verified,
        mechanism_evidence_ref: "evidence".into(), lifecycle_claim_ref: "claim".into(), backend_invocation_id: "backend".into(),
        launch_version_ref: "version".into(), created_at: SystemTime::UNIX_EPOCH, last_verified_at: SystemTime::UNIX_EPOCH,
    }
}
#[rustfmt::skip]
impl ProcessPort for FakeProcess {
    fn spawn(&self, request: &process::ProcessSpawnRequest) -> Result<process::ChildHandle, WeftonError> {
        if matches!(self.script, Script::SpawnFailure) { return Err(unavailable()); }
        self.spawned.lock().unwrap().push(request.environment.clone());
        let (tx, rx) = mpsc::channel();
        *self.tx.lock().unwrap() = Some(tx.clone());
        let stderr: Box<dyn Read + Send> = if matches!(self.script, Script::TurnToolExit) {
            let mut stderr = (1..=23).map(|line| format!("diagnostic line {line}\n")).collect::<String>();
            stderr.push_str("password=fixture_private_value\n");
            Box::new(std::io::Cursor::new(stderr.into_bytes()))
        } else if matches!(self.script, Script::OpenExit) {
            Box::new(StderrAfterClose { closes: self.closes.clone(), bytes: std::io::Cursor::new(b"late startup diagnostic\x07\npassword=fixture_private_value\n".to_vec()) })
        } else {
            Box::new(io::empty())
        };
        Ok(process::ChildHandle { tree: identity(), stdin: Box::new(Writer { tx, pending: Vec::new(), seen: self.seen.clone(), script: self.script, exited: self.exited.clone() }), stdout: Box::new(Reader { rx, current: std::io::Cursor::new(Vec::new()) }), stderr })
    }
    fn wait_exit(&self, _: &tree::ProcessTreeIdentity, _: &pr::PlatformDeadline) -> Result<Option<process::ChildExit>, WeftonError> {
        std::thread::sleep(Duration::from_millis(1));
        if self.exited.load(Ordering::SeqCst) { Ok(Some(process::ChildExit { exit_code: *self.death_code.lock().unwrap(), signal: self.death_signal.lock().unwrap().clone() })) } else { Ok(None) }
    }
    fn oom_killed(&self, _: &tree::ProcessTreeIdentity) -> bool { self.oom.lock().unwrap().as_ref().is_some_and(|real| real.supervisor.oom_killed(&real.tree)) }
    fn limit_stop_reason(&self, tree: &tree::ProcessTreeIdentity) -> Option<process::LimitStop> {
        if self.exited.load(Ordering::SeqCst) || self.limit_alive.load(Ordering::SeqCst) {
            self.limit.lock().unwrap().clone().or_else(|| self.oom_killed(tree).then(||
                process::LimitStop::new(process::LimitResource::Memory, None, None)
            ))
        } else {
            None
        }
    }
    fn end_reason_unreadable(&self, tree: &tree::ProcessTreeIdentity) -> bool { tree == &identity() && self.scope_outcome_unreadable.load(Ordering::SeqCst) }
    fn process_limit(&self, tree: &tree::ProcessTreeIdentity) -> Option<process::ProcessLimitEvidence> { if tree != &identity() { return None; } *self.process_limit.lock().unwrap() }
    fn spawn_detached(&self, _: &process::ProcessSpawnRequest) -> Result<tree::ProcessTreeIdentity, WeftonError> { Err(unavailable()) }
    fn check_fresh_identity(&self, _: &tree::TreeLivenessRequest) -> Result<tree::TreeLivenessResult, WeftonError> { Err(unavailable()) }
    fn sample_activity(&self, _: &tree::ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> { Err(unavailable()) }
    fn cancellation_requested(&self, _: &str) -> Result<bool, WeftonError> { Ok(false) }
    fn close_tree(&self, request: &tree::TreeCloseRequest) -> Result<tree::TreeCloseResult, WeftonError> {
        *self.limit.lock().unwrap() = None;
        self.closes.fetch_add(1, Ordering::SeqCst);
        if let Some(tx) = self.tx.lock().unwrap().take() { let _ = tx.send(Vec::new()); }
        Ok(tree::TreeCloseResult { interface_revision: pr::interface_revision(), schema_version: pr::schema_version(), request_id: request.request_id.clone(), scope: request.scope.clone(), reason_code: "closed".into(), status: tree::TreeCloseStatus::VerifiedDead, tree_id: request.tree.tree_id.clone(), verified_scopes: Vec::new(), unconfirmed_scopes: Vec::new(), exit_code: None, signal: None, pending_operation_id: None })
    }
}

#[rustfmt::skip]
fn fixture(script: Script) -> (wefton_transports::session_rpc::NativeRpcTransport, Arc<FakeProcess>, RuntimeOpenRequest) {
    fixture_for(script, "mode", "/fixture")
}

#[rustfmt::skip]
fn fixture_for(script: Script, mode: &str, cwd: &str) -> (wefton_transports::session_rpc::NativeRpcTransport, Arc<FakeProcess>, RuntimeOpenRequest) {
    let recorded = matches!(script, Script::Recorded);
    let model = recorded.then(|| "gpt 5.6 terra".to_owned());
    let effort = recorded.then(|| "medium".to_owned());
    let access = if recorded { RuntimeWriteAccess::Write } else { RuntimeWriteAccess::Read };
    let scope = wefton_execution_ports::transport::LaunchScope { project_id: "project".into(), agent_id: "agent".into(), session_id: "session".into(), mode: access.clone() };
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(10);
    let expires = now + Duration::from_secs(10);
    let context = if recorded {
        NativeRpcEvidenceContext::Scoped(wefton_execution_ports::transport::ScopedRuntimeProbeContext {
            scope: scope.clone(), runtime_id: "openai.codex".into(), version: "0.180.0".into(), binary_path: "codex".into(), binary_hash: BINARY.into(), schema_hash: SCHEMA.into(), os: "fixture".into(), evidence_ref: "evidence".into(), observed_at: now, expires_at: expires, mode: access.clone(), model: model.clone(), effort: effort.clone(),
        })
    } else {
        NativeRpcEvidenceContext::Full(RuntimeProbeContextInput { runtime: "openai.codex".into(), version_hash: BINARY.into(), manifest_revision: "revision".into(), mode: mode.into(), protocol_version: None, os: "fixture".into(), arch: "fixture".into(), isolation_profile: "fixture".into(), auth_principal: "fixture".into(), model: None, effort: None })
    };
    let profile = NativeRpcProtocolProfile { runtime_id: "openai.codex".into(), candidate_id: "fixture".into(), protocol_id: "openai.codex.app-server.v2".into(), runtime_version: "0.180.0".into(), binary_hash: BINARY.into(), schema_hash: SCHEMA.into(), manifest_revision: if recorded { String::new() } else { "revision".into() }, evidence_context: context.clone(), evidence_ref: "evidence".into(), evidence_expires_at: expires, required_capabilities: Vec::new() };
    let mut methods = default_native_methods(); methods.initialized = Some("initialized".into()); methods.interrupt = Some("turn/interrupt".into()); methods.steer = Some("turn/steer".into());
    let config = NativeRpcSessionConfig { profile, command: "codex".into(), argv: vec!["app-server".into()], cwd: cwd.into(), env: BTreeMap::new(), methods, model: model.clone(), sandbox: if recorded { ThreadSandbox::WorkspaceWrite } else { ThreadSandbox::ReadOnly }, approval_policy: "never".into(), ephemeral: false, effort: effort.clone(), instructions: None, thread_overrides: None, resume_session_id: None, admitted: wefton_transports::session_rpc::reviewed_codex_identity() };
    let admission = NativeRpcAdmissionInputs { now, caller_context: context, binary_hash: BINARY.into(), schema_hash: SCHEMA.into() };
    let process = Arc::new(FakeProcess { script, seen: Arc::new(Mutex::new(Vec::new())), closes: Arc::new(AtomicUsize::new(0)), tx: Mutex::new(None), exited: Arc::new(AtomicBool::new(false)), spawned: Arc::new(Mutex::new(Vec::new())), oom: Mutex::new(None), limit: Mutex::new(None), limit_alive: AtomicBool::new(false), death_code: Mutex::new(Some(1)), death_signal: Mutex::new(None), process_limit: Mutex::new(None), scope_outcome_unreadable: AtomicBool::new(false) });
    let transport = open_native_rpc_transport(process.clone(), BTreeMap::new(), Arc::new(wefton_foundation::redact::held_value_registry()), config, &admission, Arc::new(FakeClock)).unwrap_or_else(|e| panic!("constructor: {e:?}"));
    let transport = transport.with_runtime_model_id(recorded.then(|| "gpt-5.6-terra".into()));
    let request = RuntimeOpenRequest { account_login_ref: None, retained_backend: None, prepared_windows_muse: None, scope, runtime_id: "openai.codex".into(), mode: mode.into(), plugin_version: "version".into(), model: wefton_contracts::wire_model::WireModelId::resolve("openai.codex", &[], model.as_deref()), effort, write_access: access, cwd: cwd.into(), deadline: wefton_contracts::turn_contract::TurnDeadline { expires_at: Instant::now() + Duration::from_secs(60), cleanup_budget: Duration::from_secs(1) }, cancellation_ref: "cancel".into(), session_id: None, compact: false, };
    (transport, process, request)
}

#[allow(dead_code)]
pub(crate) fn host_transport() -> std::sync::Arc<dyn TransportPort> {
    std::sync::Arc::new(fixture_for(Script::TurnMessages, "app-server", "/fixture/work").0)
}

#[test]
fn runtime_open_reports_late_stderr_in_structured_error() {
    use wefton_foundation::core_error::JsonValue;
    let (transport, process, request) = fixture(Script::OpenExit);
    let error = transport
        .open_runtime(&request)
        .expect_err("the runtime exited");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("process_exited".into()))
    );
    assert!(
        error.message.contains("late startup diagnostic"),
        "{error:?}"
    );
    let Some(JsonValue::String(tail)) = error.details.get("stderrTail") else {
        panic!("startup error omitted structured stderr: {error:?}");
    };
    assert!(tail.contains("late startup diagnostic"), "{tail}");
    assert!(!tail.contains("fixture_private_value"), "{tail}");
    assert!(!tail.contains('\u{7}'), "{tail:?}");
    assert!(process.closes.load(Ordering::SeqCst) > 0);
}

#[test]
#[rustfmt::skip]
fn open_and_resume_use_pinned_handshake() {
    let (transport, process, request) = fixture(Script::Success);
    assert_eq!(transport.runtime_id(), Some("openai.codex"));
    assert!(process.seen.lock().unwrap().is_empty());
    assert_eq!(transport.open_runtime(&request).unwrap(), "runtime-thread");
    let seen = process.seen.lock().unwrap();
    assert_eq!(seen.iter().map(|v| v["method"].as_str().unwrap()).collect::<Vec<_>>(), ["initialize", "initialized", "thread/start"]);
    drop(seen);
    let (transport, process, request) = fixture(Script::Success);
    assert_eq!(transport.resume_runtime("requested-thread", &request).unwrap(), "runtime-thread");
    let seen = process.seen.lock().unwrap();
    assert_eq!(seen[2]["method"], "thread/resume");
    assert_eq!(seen[2]["params"]["threadId"], "requested-thread");
}

#[test]
fn open_refusal_reaches_native_open_and_resume() {
    for resume in [false, true] {
        let (transport, process, request) = fixture(Script::OpenModelRefused);
        let error = if resume {
            transport
                .resume_runtime("requested-thread", &request)
                .unwrap_err()
        } else {
            transport.open_runtime(&request).unwrap_err()
        };
        assert_eq!(
            error.details.get("failure_class"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "model_not_found".into()
            ))
        );
        assert_eq!(
            process.seen.lock().unwrap()[2]["method"],
            if resume {
                "thread/resume"
            } else {
                "thread/start"
            }
        );
    }
}

#[test]
fn scoped_open_and_turn_replay_codex_0170_frames() {
    use wefton_contracts::turn_contract::{TurnRequest, TurnStatus, default_turn_timeouts};
    use wefton_foundation::core_error::JsonValue;

    let (transport, process, open) = fixture_for(Script::Recorded, "app-server", "/work");
    let mut unselected = open.clone();
    unselected.model = None;
    unselected.effort = None;
    for field in ["model", "effort"] {
        let error = transport.open_runtime(&unselected).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.details["reason"],
            JsonValue::String("runtime_open_binding_mismatch".into())
        );
        assert_eq!(
            error.details["method"],
            JsonValue::String("thread/start".into())
        );
        assert_eq!(error.details["field"], JsonValue::String(field.into()));
        unselected.model = open.model.clone();
    }
    assert!(process.seen.lock().unwrap().is_empty());
    let id = transport.open_runtime(&open).unwrap();
    assert_eq!(id, "runtime-thread");
    let turn = TurnRequest {
        effort: None,
        project_id: "project".into(),
        agent_id: "agent".into(),
        message_id: "message".into(),
        turn_id: "local-turn".into(),
        runtime_session_id: id,
        context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue,
        text: "prompt".into(),
        prompt_member_ids: vec!["message".into()],
        timeouts: default_turn_timeouts(),
        deadline: open.deadline.clone(),
        cancellation_ref: open.cancellation_ref.clone(),
    };
    let mut accepted = Vec::new();
    let result = transport
        .send_turn_with_acceptance(
            &turn,
            &mut |id| {
                accepted.push(id.to_owned());
                Ok(())
            },
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(accepted, ["runtime-turn"]);
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(result.reply.as_deref(), Some("hello"));
    assert_eq!(process.seen.lock().unwrap().len(), 4);

    let (transport, process, open) = fixture_for(Script::Recorded, "app-server", "/work");
    assert_eq!(
        transport.resume_runtime("runtime-thread", &open).unwrap(),
        "runtime-thread"
    );
    assert_eq!(process.seen.lock().unwrap().len(), 3);
}

#[test]
#[rustfmt::skip]
fn malformed_and_error_responses_are_typed_and_cleaned() {
    for script in [Script::Malformed, Script::Error, Script::InitError] {
        let (transport, process, request) = fixture(script);
        let error = transport.open_runtime(&request).unwrap_err();
        match script {
            Script::Malformed => assert_eq!(error.code, ErrorCode::IoError),
            Script::Error | Script::InitError => {
                assert_eq!(error.code, ErrorCode::Unsupported);
                assert_eq!(error.details.get("code"), Some(&wefton_foundation::core_error::JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(-32001))));
            }
            _ => unreachable!(),
        }
        assert_eq!(process.closes.load(Ordering::SeqCst), 1);
    }
}

#[test]
#[rustfmt::skip]
fn spawn_failure_is_typed_and_no_child_needs_cleanup() {
    let (transport, process, request) = fixture(Script::SpawnFailure);
    assert_eq!(transport.open_runtime(&request).unwrap_err().code, ErrorCode::IoError);
    assert_eq!(process.closes.load(Ordering::SeqCst), 0);
}

#[test]
#[rustfmt::skip]
fn malformed_json_returns_protocol_error_and_cleans_child() {
    let (transport, process, mut request) = fixture(Script::RawMalformed);
    request.deadline.expires_at = Instant::now() + Duration::from_millis(150);
    let error = transport.open_runtime(&request).unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(error.details.get("reason"), Some(&wefton_foundation::core_error::JsonValue::String("malformed_line".into())));
    assert_eq!(process.closes.load(Ordering::SeqCst), 1);
}

#[test]
#[rustfmt::skip]
fn start_reply_is_the_acceptance_receipt() {
    use wefton_contracts::turn_contract::{TurnRequest, TurnDeadline, default_turn_timeouts};
    for script in [Script::TurnSuccess, Script::TurnNoRef, Script::TurnError, Script::TurnTimeout] {
        let (transport, _, open) = fixture(script);
        let runtime_session_id = transport.open_runtime(&open).unwrap();
        let budget = if matches!(script, Script::TurnTimeout) { Duration::from_millis(150) } else { open.deadline.expires_at.saturating_duration_since(Instant::now()) };
        let request = TurnRequest { effort: None, project_id: "project".into(), agent_id: "agent".into(), message_id: "message".into(), turn_id: "local-turn".into(), runtime_session_id, context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue, text: "prompt".into(), prompt_member_ids: vec!["message".into()], timeouts: default_turn_timeouts(), deadline: TurnDeadline { expires_at: Instant::now() + budget, cleanup_budget: Duration::from_secs(1) }, cancellation_ref: "cancel".into() };
        let mut accepted = Vec::new();
        let result = transport.send_turn_with_acceptance(&request, &mut |id| { accepted.push(id.to_owned()); Ok(()) }, &mut |_| {});
        if matches!(script, Script::TurnSuccess) { assert!(result.is_ok()); assert_eq!(accepted, ["runtime-turn"]); }
        else { let error = result.unwrap_err(); assert!(accepted.is_empty()); if matches!(script, Script::TurnNoRef) { assert_eq!(error.details.get("reason"), Some(&wefton_foundation::core_error::JsonValue::String("transport_accept_unconfirmed".into()))); } }
    }
}

#[test]
fn trial_failed_turns_keep_terminal_rpc_diagnostics() {
    use wefton_contracts::turn_contract::{
        TurnEventKind, TurnRequest, TurnStatus, default_turn_timeouts,
    };
    for (script, code, expected_text) in [
        (
            Script::TrialUnauthorized,
            "runtime_authentication_required",
            "401 Unauthorized",
        ),
        // An unknown typed value is no class, kept for display in the
        // reason; the message stays for the one table to read.
        (Script::TrialUnsupportedModel, "other", "model_not_found"),
    ] {
        let (transport, process, open) = fixture(script);
        let runtime_session_id = transport.open_runtime(&open).unwrap();
        let request = TurnRequest {
            effort: None,
            project_id: "project".into(),
            agent_id: "agent".into(),
            message_id: "message".into(),
            turn_id: "local-turn".into(),
            runtime_session_id,
            context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue,
            text: "prompt".into(),
            prompt_member_ids: vec!["message".into()],
            timeouts: default_turn_timeouts(),
            deadline: open.deadline.clone(),
            cancellation_ref: "cancel".into(),
        };
        let mut events = Vec::new();
        let result = transport
            .send_turn(&request, &mut |event| events.push(event.event))
            .unwrap();
        assert_eq!(result.status, TurnStatus::Failed);
        assert_eq!(result.reason.as_deref(), Some(code));
        assert!(!result.ok && result.addressed_message_ids.is_empty());
        let [
            TurnEventKind::Started,
            TurnEventKind::Progress { detail },
            TurnEventKind::Failed { reason },
        ] = events.as_slice()
        else {
            panic!("expected the correlated failed terminal event");
        };
        let wefton_foundation::core_error::JsonValue::Object(diagnostic) = detail else {
            panic!("expected diagnostic object");
        };
        assert_eq!(
            diagnostic["method"],
            wefton_foundation::core_error::JsonValue::String("turn/completed".into())
        );
        assert_eq!(
            reason,
            if matches!(script, Script::TrialUnauthorized) {
                code
            } else {
                "runtime_failed"
            }
        );
        let Some(wefton_foundation::core_error::JsonValue::String(message)) =
            diagnostic.get("error_message")
        else {
            panic!("expected upstream message");
        };
        assert!(message.contains(expected_text));
        assert_eq!(process.closes.load(Ordering::SeqCst), 1);
    }
}

#[test]
#[rustfmt::skip]
fn first_turn_stream_and_failures() {
    use wefton_contracts::turn_contract::{TurnRequest, TurnEventKind, TurnStatus, default_turn_timeouts};
    use wefton_foundation::core_error::JsonValue;
    for script in [Script::TurnSuccess, Script::TurnFailed, Script::TurnMalformed, Script::TurnError, Script::TurnExit, Script::TurnExitAfter, Script::TurnUnknown] {
        let (transport, process, open) = fixture(script);
        let runtime_session_id = transport.open_runtime(&open).unwrap();
        let request = TurnRequest { effort: None, project_id: "project".into(), agent_id: "agent".into(), message_id: "message".into(), turn_id: "local-turn".into(), runtime_session_id, context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue, text: "prompt".into(), prompt_member_ids: vec!["message".into()], timeouts: default_turn_timeouts(), deadline: open.deadline.clone(), cancellation_ref: "cancel".into() };
        let mut events = Vec::new();
        let result = transport.send_turn(&request, &mut |e| events.push(e.event));
        if matches!(script, Script::TurnSuccess) {
            let result = result.unwrap();
            assert_eq!(result.status, TurnStatus::Completed);
            assert_eq!(result.reply.as_deref(), Some("hello"));
            assert!(matches!(&events[..], [
                TurnEventKind::Started, TurnEventKind::Text { text: first }, TurnEventKind::Text { text: last }, TurnEventKind::Completed { reply }
            ] if first == "hel" && last == "lo" && reply == "hello"));
            assert_eq!(process.closes.load(Ordering::SeqCst), 0);
            let seen = process.seen.lock().unwrap();
            assert_eq!(seen[3]["method"], "turn/start");
            assert_eq!(seen[3]["params"]["threadId"], "runtime-thread");
            assert_eq!(seen[3]["params"]["input"][0]["text"], "prompt");
        } else if matches!(script, Script::TurnFailed) {
            assert_eq!(result.unwrap().status, TurnStatus::Failed);
            assert_eq!(process.closes.load(Ordering::SeqCst), 1);
        } else {
            let error = result.unwrap_err();
            if matches!(script, Script::TurnError) {
                assert_eq!(error.code, ErrorCode::Unsupported);
                assert_eq!(error.details.get("method"), Some(&JsonValue::String("turn/start".into())));
                assert_eq!(error.details.get("field"), Some(&JsonValue::String("input".into())));
                assert_eq!(error.details.get("code"), Some(&JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(-32600))));
                assert_eq!(error.details.get("message"), Some(&JsonValue::String("Invalid request: missing field `input`".into())));
            }
            else {
                assert_eq!(error.code, ErrorCode::IoError);
                let reason = match script { Script::TurnMalformed => "malformed_notification", Script::TurnExit | Script::TurnExitAfter => "process_exited", Script::TurnUnknown => "unknown_turn_id", _ => unreachable!() };
                assert_eq!(error.details.get("reason"), Some(&JsonValue::String(reason.into())));
            }
            assert_eq!(process.closes.load(Ordering::SeqCst), 1);
        }
    }
}

type HeldTurn = (
    Arc<wefton_transports::session_rpc::NativeRpcTransport>,
    Arc<FakeProcess>,
    std::thread::JoinHandle<Result<wefton_contracts::turn_contract::TurnResult, WeftonError>>,
    Arc<AtomicUsize>,
);

#[rustfmt::skip]
fn held_turn() -> HeldTurn {
    held_turn_script(Script::TurnHold)
}
#[rustfmt::skip]
fn held_turn_script(script: Script) -> HeldTurn {
    use wefton_contracts::turn_contract::{TurnRequest, default_turn_timeouts};
    let (transport, process, open) = fixture(script);
    let id = transport.open_runtime(&open).unwrap();
    let request = TurnRequest { effort: None, project_id: "project".into(), agent_id: "agent".into(), message_id: "message".into(), turn_id: "local-turn".into(), runtime_session_id: id, context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue, text: "prompt".into(), prompt_member_ids: vec!["message".into()], timeouts: default_turn_timeouts(), deadline: open.deadline.clone(), cancellation_ref: "cancel".into() };
    let transport = Arc::new(transport);
    let copy = transport.clone();
    let count = Arc::new(AtomicUsize::new(0));
    let events = count.clone();
    let (tx, rx) = mpsc::channel();
    let handle = std::thread::spawn(move || copy.send_turn(&request, &mut |event| {
        events.fetch_add(1, Ordering::SeqCst);
        if matches!(event.event, wefton_contracts::turn_contract::TurnEventKind::Text { .. }) { let _ = tx.send(()); }
    }));
    rx.recv_timeout(Duration::from_secs(60)).unwrap();
    (transport, process, handle, count)
}

#[rustfmt::skip]
fn cancellation() -> wefton_contracts::turn_contract::CancellationRequest {
    use wefton_contracts::turn_contract::{CancellationRequest, CancellationReason, TurnDeadline};
    CancellationRequest { caller: None, turn_id: "local-turn".into(), revision: 1, reason: CancellationReason { reason: "test".into() }, deadline: TurnDeadline { expires_at: Instant::now() + Duration::from_secs(60), cleanup_budget: Duration::from_secs(1) } }
}
#[rustfmt::skip]
fn close_request(wait: Duration) -> wefton_contracts::turn_contract::CloseRequest {
    wefton_contracts::turn_contract::CloseRequest { runtime_session_id: "runtime-thread".into(), mode: tree::TreeCloseMode::Drain, deadline: wefton_contracts::turn_contract::TurnDeadline { expires_at: Instant::now() + wait, cleanup_budget: Duration::from_secs(2) } }
}
#[rustfmt::skip]
fn emit_completion(process: &FakeProcess) {
    let frame = serde_json::json!({"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"runtime-thread","turn":{"id":"runtime-turn","status":"completed","items":[]}}});
    let mut bytes = serde_json::to_vec(&frame).unwrap(); bytes.push(b'\n');
    process.tx.lock().unwrap().as_ref().unwrap().send(bytes).unwrap();
}

#[test]
#[rustfmt::skip]
fn interrupt_mid_stream_waits_for_terminal_event() {
    let (transport, process, worker, events) = held_turn();
    let result = transport.interrupt(&cancellation()).unwrap();
    assert_eq!(result.status, wefton_contracts::turn_contract::TurnStatus::Cancelled);
    let count = events.load(Ordering::SeqCst);
    assert_eq!(count, 3);
    assert_eq!(worker.join().unwrap().unwrap().status, wefton_contracts::turn_contract::TurnStatus::Cancelled);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(events.load(Ordering::SeqCst), count);
    let seen = process.seen.lock().unwrap();
    let frame = seen.iter().find(|v| v["method"] == "turn/interrupt").unwrap();
    assert_eq!(frame["params"]["threadId"], "runtime-thread");
    assert_eq!(frame["params"]["turnId"], "runtime-turn");
    assert_eq!(process.closes.load(Ordering::SeqCst), 1);
}

#[test]
#[rustfmt::skip]
fn drain_waits_for_inflight_completion() {
    let (transport, process, worker, _) = held_turn();
    let other = transport.clone();
    let drain = std::thread::spawn(move || other.drain(&close_request(Duration::from_secs(2))));
    std::thread::sleep(Duration::from_millis(30));
    emit_completion(&process);
    assert_eq!(worker.join().unwrap().unwrap().status, wefton_contracts::turn_contract::TurnStatus::Completed);
    assert_eq!(drain.join().unwrap().cleanup, wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped);
    assert_eq!(process.closes.load(Ordering::SeqCst), 1);
    assert!(!process.seen.lock().unwrap().iter().any(|v| v["method"] == "turn/interrupt"));
}

#[test]
#[rustfmt::skip]
fn drain_deadline_interrupts_and_reaps() {
    let (transport, process, worker, _) = held_turn();
    let closed = transport.drain(&close_request(Duration::from_millis(80)));
    assert_eq!(closed.cleanup, wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped);
    assert_eq!(worker.join().unwrap().unwrap().status, wefton_contracts::turn_contract::TurnStatus::Cancelled);
    assert_eq!(process.closes.load(Ordering::SeqCst), 1);
    assert!(process.seen.lock().unwrap().iter().any(|v| v["method"] == "turn/interrupt" && v["params"]["turnId"] == "runtime-turn"));
}

#[test]
#[rustfmt::skip]
fn drain_reaps_when_interrupt_does_not_complete() {
    let (transport, process, worker, _) = held_turn_script(Script::TurnIgnore);
    let mut request = close_request(Duration::from_millis(50));
    request.deadline.cleanup_budget = Duration::from_millis(150);
    let closed = transport.drain(&request);
    assert_eq!(closed.cleanup, wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped);
    let turn = worker.join().unwrap().expect("the streamed reply survives the failed turn");
    assert_eq!(turn.status, wefton_contracts::turn_contract::TurnStatus::Failed);
    assert_eq!(turn.reply.as_deref(), Some("hello"));
    assert_eq!(process.closes.load(Ordering::SeqCst), 1);
}

#[test]
#[rustfmt::skip]
fn failed_interrupt_is_not_replayed_and_reaps() {
    let (transport, process, worker, _) = held_turn_script(Script::TurnInterruptError);
    assert_eq!(transport.interrupt(&cancellation()).unwrap_err().code, ErrorCode::Unsupported);
    let turn = worker.join().unwrap().expect("the streamed reply survives the failed turn");
    assert_eq!(turn.status, wefton_contracts::turn_contract::TurnStatus::Failed);
    assert_eq!(turn.reply.as_deref(), Some("hello"));
    assert_eq!(process.closes.load(Ordering::SeqCst), 1);
    assert_eq!(process.seen.lock().unwrap().iter().filter(|v| v["method"] == "turn/interrupt").count(), 1);
}

#[test]
fn stall_zero_rpc_reports_matched_tool_lifecycle_and_structured_model_refusal() {
    use wefton_contracts::turn_contract::{TurnEventKind, TurnRequest, default_turn_timeouts};
    for enabled in [true, false] {
        let (transport, _, open) = fixture(Script::TurnToolActivity);
        let transport = transport.with_item_observation_for_tests(enabled);
        let request = TurnRequest {
            effort: None,
            project_id: "project".into(),
            agent_id: "agent".into(),
            message_id: "message".into(),
            turn_id: "local-turn".into(),
            runtime_session_id: transport.open_runtime(&open).unwrap(),
            context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue,
            text: "prompt".into(),
            prompt_member_ids: vec!["message".into()],
            timeouts: default_turn_timeouts(),
            deadline: open.deadline.clone(),
            cancellation_ref: "cancel".into(),
        };
        let mut activity = Vec::new();
        let result = transport
            .send_turn(&request, &mut |event| match event.event {
                TurnEventKind::ToolStart { activity_id } => activity.push((true, activity_id)),
                TurnEventKind::ToolEnd { activity_id } => activity.push((false, activity_id)),
                _ => {}
            })
            .unwrap();
        if enabled {
            assert_eq!(activity, [(true, "build".into()), (false, "build".into())]);
            assert_eq!(result.reason.as_deref(), Some("model_not_found"));
        } else {
            assert!(activity.is_empty());
            assert_eq!(result.reason.as_deref(), Some("failed"));
        }
    }
}

#[test]
fn production_default_reports_tool_progress_and_lifecycle() {
    use wefton_contracts::turn_contract::{TurnEventKind, TurnRequest, default_turn_timeouts};
    // No item-observation override: this exercises the production
    // default of open_native_rpc_transport, the constructor the codex
    // app-server launch path uses. D32's tests always set the flag
    // explicitly, so they never saw the production value (false without
    // the stall-zero-a feature, which release builds do not enable).
    let (transport, _, open) = fixture(Script::TurnToolProgress);
    let request = TurnRequest {
        effort: None,
        project_id: "project".into(),
        agent_id: "agent".into(),
        message_id: "message".into(),
        turn_id: "local-turn".into(),
        runtime_session_id: transport.open_runtime(&open).unwrap(),
        context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue,
        text: "prompt".into(),
        prompt_member_ids: vec!["message".into()],
        timeouts: default_turn_timeouts(),
        deadline: open.deadline.clone(),
        cancellation_ref: "cancel".into(),
    };
    let mut progress = 0u64;
    let mut tool_starts = Vec::new();
    let mut tool_ends = Vec::new();
    let mut text = String::new();
    let result = transport
        .send_turn(&request, &mut |event| match event.event {
            TurnEventKind::Progress { .. } => progress += 1,
            TurnEventKind::ToolStart { activity_id } => tool_starts.push(activity_id),
            TurnEventKind::ToolEnd { activity_id } => tool_ends.push(activity_id),
            TurnEventKind::Text { text: delta } => text.push_str(&delta),
            _ => {}
        })
        .unwrap();
    assert_eq!(
        result.status,
        wefton_contracts::turn_contract::TurnStatus::Completed
    );
    assert_eq!(
        progress, 5,
        "per-item deltas must surface as progress events"
    );
    let expected = [
        "build-1",
        "patch-1",
        "failed-1",
        "declined-1",
        "cancelled-1",
    ];
    assert_eq!(tool_starts, expected);
    assert_eq!(tool_ends, expected);
    assert_eq!(text, "done");
}

fn failover_login_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "wefton-failover-login-{}-{name}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("fixture login dir");
    dir
}

/// An unknown selected-account login refuses the native open with a
/// stable reason instead of silently using the ambient login.
#[test]
fn sr_wf_failover_unknown_account_login_refused() {
    let (transport, process, mut request) = fixture(Script::Success);
    let missing = std::env::temp_dir().join(format!(
        "wefton-failover-login-{}-missing",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&missing);
    request.account_login_ref = Some(missing.to_string_lossy().into_owned());
    let error = transport.open_runtime(&request).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "runtime_account_login_unknown".into()
        )),
        "stable refusal reason"
    );
    assert!(
        error.message.contains("Unknown runtime account login"),
        "EN text: {}",
        error.message
    );
    assert!(
        error.message.contains("未知的執行環境帳號登入"),
        "zh-TW text: {}",
        error.message
    );
    assert!(
        process.spawned.lock().unwrap().is_empty(),
        "refused before any spawn"
    );
}

/// A known selected-account login runs the native turn with that login:
/// the spawned environment points the runtime login variables at it, and a
/// different selection points them elsewhere.
#[test]
fn sr_wf_failover_selected_account_login_used() {
    let dir1 = failover_login_dir("acct1");
    let dir2 = failover_login_dir("acct2");
    let (transport, process, mut request) = fixture(Script::Success);
    request.account_login_ref = Some(dir1.to_string_lossy().into_owned());
    assert_eq!(transport.open_runtime(&request).unwrap(), "runtime-thread");
    // A second open selects the other login.
    let (transport2, process2, mut request2) = fixture(Script::Success);
    request2.account_login_ref = Some(dir2.to_string_lossy().into_owned());
    assert_eq!(
        transport2.open_runtime(&request2).unwrap(),
        "runtime-thread"
    );
    let spawned1 = process.spawned.lock().unwrap();
    let spawned2 = process2.spawned.lock().unwrap();
    assert_eq!(spawned1.len(), 1, "one spawn per open");
    assert_eq!(spawned2.len(), 1, "one spawn per open");
    for (spawned, dir) in [(&spawned1[0], &dir1), (&spawned2[0], &dir2)] {
        assert_eq!(
            spawned.get("HOME"),
            Some(&dir.to_string_lossy().into_owned()),
            "turn runs with the selected login home"
        );
        assert_eq!(
            spawned.get("CODEX_HOME"),
            Some(&dir.join(".codex").to_string_lossy().into_owned()),
            "turn runs with the selected codex login"
        );
    }
    std::fs::remove_dir_all(&dir1).unwrap();
    std::fs::remove_dir_all(&dir2).unwrap();
}

fn oom_turn_request(
    runtime_session_id: String,
    open: &RuntimeOpenRequest,
) -> wefton_contracts::turn_contract::TurnRequest {
    wefton_contracts::turn_contract::TurnRequest {
        effort: None,
        project_id: "project".into(),
        agent_id: "agent".into(),
        message_id: "message".into(),
        turn_id: "local-turn".into(),
        runtime_session_id,
        context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue,
        text: "prompt".into(),
        prompt_member_ids: vec!["message".into()],
        timeouts: wefton_contracts::turn_contract::default_turn_timeouts(),
        deadline: open.deadline.clone(),
        cancellation_ref: "cancel".into(),
    }
}

#[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
fn oom_test_deadline(ms: u64) -> pr::PlatformDeadline {
    pr::PlatformDeadline {
        operation_id: "oom-evidence".into(),
        phase: "test".into(),
        remaining_ms: ms,
        absolute_not_after_utc: None,
        clock_evidence: pr::ClockEvidence::Unconfirmed,
    }
}

#[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
fn oom_spawn_request(command: &str, argv: Vec<String>) -> process::ProcessSpawnRequest {
    process::ProcessSpawnRequest {
        command: command.into(),
        argv,
        cwd: std::env::temp_dir(),
        environment: Default::default(),
        controls: process::SpawnControls::none(),
        deadline: oom_test_deadline(30_000),
    }
}

#[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
fn oom_close_request(tree: &tree::ProcessTreeIdentity) -> tree::TreeCloseRequest {
    tree::TreeCloseRequest {
        interface_revision: tree.interface_revision.clone(),
        schema_version: tree.schema_version,
        request_id: "oom-evidence-close".into(),
        scope: tree.scope.clone(),
        reason_code: "test-done".into(),
        tree: tree.clone(),
        mode: tree::TreeCloseMode::Cancel,
        reason: "test done".into(),
        deadline: oom_test_deadline(10_000),
        cancel_ref: String::new(),
    }
}

#[cfg(windows)]
fn windows_child_env() -> wefton_contracts::child_env::ChildEnvironment {
    const NAMES: [&str; 17] = [
        "SystemRoot",
        "windir",
        "ComSpec",
        "PATH",
        "PATHEXT",
        "OS",
        "TEMP",
        "TMP",
        "COMPUTERNAME",
        "USERNAME",
        "USERPROFILE",
        "HOMEDRIVE",
        "HOMEPATH",
        "APPDATA",
        "LOCALAPPDATA",
        "ALLUSERSPROFILE",
        "ProgramData",
    ];
    let mut environment = wefton_contracts::child_env::ChildEnvironment::new();
    for name in NAMES {
        if let Ok(value) = std::env::var(name) {
            environment.insert(name.to_string(), value);
        }
    }
    environment
}

#[cfg(windows)]
fn windows_powershell() -> String {
    let root = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
    root.join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe")
        .to_string_lossy()
        .into_owned()
}

struct OomEvidence {
    real: Option<RealOomTree>,
    cleanup: Box<dyn FnOnce()>,
}

#[cfg(not(any(target_os = "linux", windows)))]
impl OomEvidence {
    fn none() -> Self {
        Self {
            real: None,
            cleanup: Box::new(|| {}),
        }
    }
}

#[cfg(windows)]
static OOM_EVIDENCE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

static OOM_EVIDENCE_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
fn spawn_quiet_tree() -> OomEvidence {
    #[cfg(target_os = "linux")]
    {
        use wefton_execution_ports::process::SpawnOutcome;
        let supervisor = wefton_process::tree_supervision::native_tree_supervisor(false);
        let dir = wefton_testkit::TempDir::new("wefton-oom-boundary");
        std::fs::write(dir.join("cgroup.procs"), "").unwrap();
        std::fs::write(dir.join("memory.events"), "oom_kill 0\n").unwrap();
        let mut request = oom_spawn_request("/bin/sleep", vec!["30".into()]);
        request.controls.cgroup = Some(process::CgroupPlacement {
            path: dir.to_path_buf(),
        });
        let handle = match supervisor.spawn_owned(&request) {
            SpawnOutcome::Started(handle) => handle,
            _ => panic!("quiet tree did not start"),
        };
        let tree = handle.tree.clone();
        OomEvidence {
            real: Some(RealOomTree { supervisor, tree }),
            cleanup: Box::new(move || {
                let supervisor = wefton_process::tree_supervision::native_tree_supervisor(false);
                let _ = supervisor.close_tree(&oom_close_request(&handle.tree));
                drop(dir);
            }),
        }
    }
    #[cfg(windows)]
    {
        let supervisor = wefton_process::tree_supervision::native_tree_supervisor(false);
        let mut request = oom_spawn_request(
            &windows_powershell(),
            vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-Command".into(),
                "Start-Sleep -Seconds 30".into(),
            ],
        );
        request.environment = windows_child_env();
        let handle = match supervisor.spawn(&request) {
            Ok(handle) => handle,
            Err(error) => panic!("quiet tree did not start: {error:?}"),
        };
        let close = oom_close_request(&handle.tree);
        let tree = handle.tree.clone();
        drop(handle);
        OomEvidence {
            real: Some(RealOomTree { supervisor, tree }),
            cleanup: Box::new(move || {
                let supervisor = wefton_process::tree_supervision::native_tree_supervisor(false);
                let _ = supervisor.close_tree(&close);
            }),
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        OomEvidence::none()
    }
}

#[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
fn spawn_oom_tree() -> OomEvidence {
    #[cfg(target_os = "linux")]
    {
        use wefton_execution_ports::process::SpawnOutcome;
        let supervisor = wefton_process::tree_supervision::native_tree_supervisor(false);
        let dir = wefton_testkit::TempDir::new("wefton-oom-boundary");
        std::fs::write(dir.join("cgroup.procs"), "").unwrap();
        std::fs::write(dir.join("memory.events"), "oom_kill 0\n").unwrap();
        let mut request = oom_spawn_request("/bin/sleep", vec!["30".into()]);
        request.controls.cgroup = Some(process::CgroupPlacement {
            path: dir.to_path_buf(),
        });
        let handle = match supervisor.spawn_owned(&request) {
            SpawnOutcome::Started(handle) => handle,
            _ => panic!("OOM tree did not start"),
        };
        std::fs::write(dir.join("memory.events"), "low 0\noom_kill 2\n").unwrap();
        assert!(
            supervisor.oom_killed(&handle.tree),
            "the flipped counter must read as an OOM before the turn runs"
        );
        let tree = handle.tree.clone();
        OomEvidence {
            real: Some(RealOomTree { supervisor, tree }),
            cleanup: Box::new(move || {
                let supervisor = wefton_process::tree_supervision::native_tree_supervisor(false);
                let _ = supervisor.close_tree(&oom_close_request(&handle.tree));
                drop(dir);
            }),
        }
    }
    #[cfg(windows)]
    {
        use wefton_process::tree_supervision::{native_tree_supervisor, track_external_tree};
        use wefton_process::win_process::{
            JobLimits, create_job_with_limits, owned_process_id, spawn_in_job,
        };
        let supervisor = native_tree_supervisor(false);
        let limits = JobLimits {
            max_active_processes: 32,
            job_memory_bytes: 256 * 1024 * 1024,
            cpu_rate_basis_points: 1250,
        };
        let job = create_job_with_limits(&limits).expect("job with a memory limit must be created");
        let mut request = oom_spawn_request(
            &windows_powershell(),
            vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-Command".into(),
                "$list = @(); try { while ($true) { $list += New-Object byte[] 10485760 } } catch { Start-Sleep -Seconds 30 }".into(),
            ],
        );
        request.environment = windows_child_env();
        let owned = spawn_in_job(&job, &request).expect("hog must start inside the job");
        let mut tree = identity();
        tree.tree_id = format!(
            "oom-evidence-{}-{}",
            std::process::id(),
            OOM_EVIDENCE_SEQ.fetch_add(1, Ordering::SeqCst)
        );
        tree.root_pid = owned_process_id(&owned);
        let track = track_external_tree(&tree, Arc::new(owned), &job, &oom_test_deadline(10_000))
            .expect("hog tree must be tracked");
        let pressured = Instant::now() + Duration::from_secs(60);
        while !supervisor.oom_killed(&tree) {
            assert!(
                Instant::now() < pressured,
                "the job peak must cross the job limit"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        let close = oom_close_request(&tree);
        OomEvidence {
            real: Some(RealOomTree { supervisor, tree }),
            cleanup: Box::new(move || {
                let supervisor = native_tree_supervisor(false);
                let _ = supervisor.close_tree(&close);
                drop((track, job));
            }),
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        OomEvidence::none()
    }
}

#[test]
fn native_rpc_review_exit_during_tool_keeps_diagnostics_and_close() {
    use wefton_contracts::turn_contract::{CleanupStatus, TurnEventKind};
    use wefton_foundation::core_error::{JsonNumber, JsonValue};

    let (transport, process, open) = fixture(Script::TurnToolExit);
    *process.death_code.lock().unwrap() = Some(42);
    process
        .scope_outcome_unreadable
        .store(true, Ordering::SeqCst);
    let runtime_session_id = transport.open_runtime(&open).unwrap();
    let request = oom_turn_request(runtime_session_id, &open);
    let mut events = Vec::new();
    let error = transport
        .send_turn(&request, &mut |event| {
            if matches!(event.event, TurnEventKind::ToolStart { .. }) {
                // Hold the tool for several monitor polls, under the test's
                // short turn deadline, and exit before a ToolEnd or verdict.
                std::thread::sleep(Duration::from_millis(80));
                process.exited.store(true, Ordering::SeqCst);
            }
            events.push(event.event);
        })
        .expect_err("the app-server exited during the review");
    assert_eq!(
        error.details.get("exitCode"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(42))),
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("process_exited".into()))
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEventKind::Progress {
        detail: JsonValue::Object(fields)
    } if fields.get("label") == Some(&JsonValue::String("cargo test --workspace".into()))))
    );
    assert!(!events.iter().any(|event| matches!(
        event,
        TurnEventKind::ToolEnd { .. } | TurnEventKind::Completed { .. }
    )));
    let Some(JsonValue::String(tail)) = error.details.get("stderrTail") else {
        panic!("stderr evidence is missing");
    };
    assert_eq!(tail.lines().count(), 20);
    assert!(tail.starts_with("diagnostic line 5\n"));
    assert!(!tail.contains("fixture_private_value"));
    assert_eq!(
        transport
            .drain(&close_request(Duration::from_secs(1)))
            .cleanup,
        CleanupStatus::VerifiedStopped,
    );
    assert_eq!(process.closes.load(Ordering::SeqCst), 1);
}

#[test]
fn native_rpc_process_cap_is_attributed_to_the_owned_scope() {
    use wefton_foundation::core_error::JsonValue;

    for stopped_by_host in [true, false] {
        let (transport, process, open) = fixture(Script::TurnToolExit);
        *process.death_code.lock().unwrap() = None;
        *process.death_signal.lock().unwrap() = Some("SIGKILL".into());
        *process.process_limit.lock().unwrap() = Some(process::ProcessLimitEvidence {
            tasks: 128,
            stopped_by_host,
        });
        let runtime_session_id = transport.open_runtime(&open).unwrap();
        let error = transport
            .send_turn(&oom_turn_request(runtime_session_id, &open), &mut |event| {
                if matches!(
                    event.event,
                    wefton_contracts::turn_contract::TurnEventKind::ToolStart { .. }
                ) {
                    process.exited.store(true, Ordering::SeqCst);
                }
            })
            .unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(
                if stopped_by_host {
                    "worker_process_limit"
                } else {
                    "process_exited"
                }
                .into()
            ))
        );
        assert_eq!(
            error.details.get("signal"),
            Some(&JsonValue::String("SIGKILL".into()))
        );
        assert_eq!(error.message.contains("128-task limit"), stopped_by_host);
        assert_eq!(error.message.contains("Wefton stopped"), stopped_by_host);
    }
}

#[test]
fn oom_sigkill_without_platform_evidence_keeps_process_exited() {
    use wefton_foundation::core_error::JsonValue;
    let _serial = OOM_EVIDENCE_SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let evidence = spawn_quiet_tree();
    let (transport, process, open) = fixture(Script::TurnExitAfter);
    *process.oom.lock().unwrap() = evidence.real;
    *process.death_code.lock().unwrap() = Some(137);
    *process.death_signal.lock().unwrap() = Some("SIGKILL".into());
    let runtime_session_id = transport.open_runtime(&open).unwrap();
    let error = transport
        .send_turn(&oom_turn_request(runtime_session_id, &open), &mut |_| {})
        .expect_err("killed turn must fail");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("process_exited".into())),
        "{error:?}"
    );
    (evidence.cleanup)();
}

pub(crate) fn limit_stop_cases() -> [process::LimitStop; 10] {
    use process::{LimitResource as R, LimitStop};
    [
        R::Memory,
        R::Processes,
        R::Disk,
        R::Entries,
        R::KeptBuilds,
        R::KeptBuildEntries,
        R::KeptBuildDepth,
        R::KeptBuildUnreadable,
        R::DiskFloor,
        R::DiskFloorUnseen,
    ]
    .map(|resource| LimitStop {
        space_id: "agent".into(),
        reviewer: true,
        ..LimitStop::new(resource, Some(123), Some(456))
    })
}

#[test]
fn rpc_turn_reports_each_limit_stop_before_cleanup() {
    for stop in limit_stop_cases() {
        let (transport, process, open) = fixture(Script::TurnExitAfter);
        let id = transport.open_runtime(&open).unwrap();
        *process.limit.lock().unwrap() = Some(stop.clone());
        let error = transport
            .send_turn(&oom_turn_request(id, &open), &mut |_| {})
            .unwrap_err();
        assert_eq!(error.message, stop.failure().message);
        assert_eq!(
            error.details.get("limitResource"),
            stop.failure().details.get("limitResource")
        );
    }
}

#[test]
fn rpc_turn_with_live_root_notes_a_memory_kill_and_completes() {
    use wefton_contracts::turn_contract::{TurnEventKind, TurnStatus};
    use wefton_foundation::core_error::JsonValue;
    let (transport, process, open) = fixture(Script::TurnSuccess);
    let id = transport.open_runtime(&open).unwrap();
    // The kernel killed a child for memory, but the root lives on: the
    // completed turn stands, and the leader reads the kill once.
    *process.limit.lock().unwrap() = Some(process::LimitStop::new(
        process::LimitResource::Memory,
        Some(123),
        Some(456),
    ));
    process.limit_alive.store(true, Ordering::SeqCst);
    let mut events = Vec::new();
    let result = transport
        .send_turn(&oom_turn_request(id, &open), &mut |event| {
            events.push(event.event)
        })
        .unwrap();
    assert_eq!(result.status, TurnStatus::Completed);
    let noted = events
        .iter()
        .filter(|event| {
            matches!(event, TurnEventKind::Progress { detail: JsonValue::Object(detail) } if detail.get("kind") == Some(&JsonValue::String("scope_memory_kill".to_string())))
        })
        .count();
    assert_eq!(noted, 1, "the kill is noted once: {events:?}");
}

#[cfg(feature = "test-runtime")]
#[test]
fn acp_turn_reports_each_limit_stop_before_cleanup() {
    use wefton_transports::acp_driver::{AcpSessionConfig, ModelVia, open_acp_transport};
    for stop in limit_stop_cases() {
        let (_, process, mut open) = fixture(Script::AcpLimitExit);
        open.runtime_id = "github.copilot".into();
        let config = AcpSessionConfig {
            command: "fixture-acp".into(),
            argv: Vec::new(),
            cwd: open.cwd.clone(),
            env_from: BTreeMap::new(),
            env_literals: BTreeMap::new(),
            model: None,
            model_via: ModelVia::SetModel,
            write: false,
            permission_mode: None,
            resume_session_id: None,
            steer_via: None,
            steer_acceptance_ms: 250,
            read_roots: Vec::new(),
            allow_all_permissions: false,
            mcp_servers: Vec::new(),
            usage_sources: Vec::new(),
            resume_supported: None,
        };
        let graph = wefton_feature_ports::compose::service_graph(1).unwrap();
        let policy = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
        let transport = open_acp_transport(
            process.clone(),
            BTreeMap::new(),
            policy,
            Arc::new(wefton_foundation::redact::held_value_registry()),
            config,
            Box::new(|_| {}),
        )
        .unwrap();
        let id = transport.open_runtime(&open).unwrap();
        *process.limit.lock().unwrap() = Some(stop.clone());
        let error = transport
            .send_turn(&oom_turn_request(id, &open), &mut |_| {})
            .unwrap_err();
        assert_eq!(error.message, stop.failure().message);
        assert_eq!(
            error.details.get("limitResource"),
            stop.failure().details.get("limitResource")
        );
    }
}

#[cfg(feature = "test-runtime")]
#[test]
fn acp_turn_with_live_root_notes_a_memory_kill_and_completes() {
    use wefton_contracts::turn_contract::{TurnEventKind, TurnStatus};
    use wefton_foundation::core_error::JsonValue;
    use wefton_transports::acp_driver::{AcpSessionConfig, ModelVia, open_acp_transport};
    let (_, process, mut open) = fixture(Script::AcpSuccess);
    open.runtime_id = "github.copilot".into();
    let config = AcpSessionConfig {
        command: "fixture-acp".into(),
        argv: Vec::new(),
        cwd: open.cwd.clone(),
        env_from: BTreeMap::new(),
        env_literals: BTreeMap::new(),
        model: None,
        model_via: ModelVia::SetModel,
        write: false,
        permission_mode: None,
        resume_session_id: None,
        steer_via: None,
        steer_acceptance_ms: 250,
        read_roots: Vec::new(),
        allow_all_permissions: false,
        mcp_servers: Vec::new(),
        usage_sources: Vec::new(),
        resume_supported: None,
    };
    let graph = wefton_feature_ports::compose::service_graph(1).unwrap();
    let policy = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let transport = open_acp_transport(
        process.clone(),
        BTreeMap::new(),
        policy,
        Arc::new(wefton_foundation::redact::held_value_registry()),
        config,
        Box::new(|_| {}),
    )
    .unwrap();
    let id = transport.open_runtime(&open).unwrap();
    // The kernel killed a child for memory, but the root lives on: the
    // turn's work stands, and the leader reads the kill once.
    *process.limit.lock().unwrap() = Some(process::LimitStop::new(
        process::LimitResource::Memory,
        Some(123),
        Some(456),
    ));
    process.limit_alive.store(true, Ordering::SeqCst);
    let mut events = Vec::new();
    let result = transport
        .send_turn(&oom_turn_request(id, &open), &mut |event| {
            events.push(event.event)
        })
        .unwrap();
    assert_eq!(result.status, TurnStatus::Completed);
    let noted = events
        .iter()
        .filter(|event| {
            matches!(event, TurnEventKind::Progress { detail: JsonValue::Object(detail) } if detail.get("kind") == Some(&JsonValue::String("scope_memory_kill".to_string())))
        })
        .count();
    assert_eq!(noted, 1, "the kill is noted once: {events:?}");
}

#[test]
fn oom_platform_evidence_reports_worker_memory_exceeded() {
    use wefton_foundation::core_error::JsonValue;
    let _serial = OOM_EVIDENCE_SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let evidence = spawn_oom_tree();
    let (transport, process, open) = fixture(Script::TurnExitAfter);
    *process.oom.lock().unwrap() = evidence.real;
    let runtime_session_id = transport.open_runtime(&open).unwrap();
    let error = transport
        .send_turn(&oom_turn_request(runtime_session_id, &open), &mut |_| {})
        .expect_err("oom death must fail");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("worker_memory_exceeded".into())),
        "{error:?}"
    );
    assert!(
        error.message.contains("policy.limits.memory.worker"),
        "{error:?}"
    );
    assert!(
        error.message.contains("project limits set 'memory.worker="),
        "{error:?}"
    );
    assert!(error.message.contains("工作者"), "{error:?}");
    (evidence.cleanup)();
}

#[test]
#[rustfmt::skip]
fn a_sentence_goes_into_the_running_turn_and_not_into_a_finished_one() {
    use wefton_contracts::steer::{SteerRequest, SteerStatus};
    let (transport, process, worker, _) = held_turn();
    let sentence = SteerRequest { runtime_session_id: "runtime-thread".into(), text: "use the other parser".into(), expected_turn_id: Some("local-turn".into()) };
    assert_eq!(transport.steer(&sentence).unwrap().status, SteerStatus::Accepted);
    {
        let seen = process.seen.lock().unwrap();
        let frame = seen.iter().find(|v| v["method"] == "turn/steer").unwrap();
        assert_eq!(frame["params"]["threadId"], "runtime-thread");
        assert_eq!(frame["params"]["expectedTurnId"], "runtime-turn");
        assert_eq!(frame["params"]["input"][0]["text"], "use the other parser");
    }
    emit_completion(&process);
    worker.join().unwrap().unwrap();
    assert_eq!(transport.steer(&sentence).unwrap().status, SteerStatus::NotActive);
}

#[test]
#[rustfmt::skip]
fn a_turn_that_takes_no_input_answers_with_an_error_so_the_sentence_is_queued() {
    use wefton_contracts::steer::SteerRequest;
    let (transport, process, worker, _) = held_turn_script(Script::TurnInterruptError);
    let sentence = SteerRequest { runtime_session_id: "runtime-thread".into(), text: "x".into(), expected_turn_id: Some("local-turn".into()) };
    assert!(transport.steer(&sentence).is_err());
    emit_completion(&process);
    worker.join().unwrap().unwrap();
}
