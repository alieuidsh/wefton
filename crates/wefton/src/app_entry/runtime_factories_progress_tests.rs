//! The Codex session built by the production maker (`codex_maker`,
//! the code `CodexFactory` hands to the router) must report tool and activity
//! progress with no build feature enabled. The frames follow the 0.163.0
//! app-server schema (constructed, not a live recording).
use super::*;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, SystemTime};
use wefton_contracts::turn_contract::{TurnEventKind, TurnStatus, default_turn_timeouts};
use wefton_execution_ports::transport::{RuntimeProbeInputPort, ScopedRuntimeProbeContext};

struct VerifiedBackend {
    exited: Arc<AtomicBool>,
}
#[rustfmt::skip]
impl IsolationBackend for VerifiedBackend {
    fn engine_command(&self, _: &[String], _: Duration) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> { Err(unavailable()) }
    fn probe(&self, _: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> { Err(unavailable()) }
    fn spawn(&self, _: &BackendSpawnRequest) -> BackendLaunchResult { unreachable!() }
    fn network_apply(&self, _: &NetworkApplyRequest) -> Result<NetworkApplyResult, WeftonError> { Err(unavailable()) }
    fn exec_bounded(&self, _: &BoundedExecRequest) -> Result<BoundedExecResult, WeftonError> { Err(unavailable()) }
}
#[rustfmt::skip]
impl RetainedBackend for VerifiedBackend {
    fn stop(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity) -> Result<(), WeftonError> { Ok(()) }
    fn take_stdio(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity, _: &[String]) -> Result<ChildHandle, WeftonError> { Ok(child(&self.exited)) }
    fn close(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity) -> Result<(), WeftonError> { Ok(()) }
    fn outer_bubblewrap_verified(&self, _: &StartedTree) -> bool { true }
}

struct Probe;
impl RuntimeProbeInputPort for Probe {
    fn context(
        &self,
        _: &str,
    ) -> Result<wefton_contracts::usage_records::RuntimeProbeContextInput, WeftonError> {
        Err(unavailable())
    }
    fn scoped_context(
        &self,
        scope: &wefton_execution_ports::transport::LaunchScope,
        runtime_id: &str,
    ) -> Result<ScopedRuntimeProbeContext, WeftonError> {
        let reviewed = wefton_transports::session_rpc::reviewed_codex_identity();
        Ok(ScopedRuntimeProbeContext {
            scope: scope.clone(),
            runtime_id: runtime_id.into(),
            version: reviewed.runtime_version.into(),
            binary_path: "codex".into(),
            binary_hash: reviewed.binary_hash.into(),
            schema_hash: reviewed.schema_hash.into(),
            os: "fixture".into(),
            evidence_ref: "evidence".into(),
            observed_at: SystemTime::UNIX_EPOCH,
            expires_at: SystemTime::UNIX_EPOCH + Duration::from_secs(20),
            mode: RuntimeWriteAccess::Read,
            model: Some("gpt-6.3-astra".into()),
            effort: Some("high".into()),
        })
    }
}

struct Clock;
impl ClockPort for Clock {
    fn now(&self) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(10)
    }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(&self, _: &OperationClock) -> Result<ClockReconcileResult, WeftonError> {
        Err(unavailable())
    }
}

struct Reader {
    rx: mpsc::Receiver<Vec<u8>>,
    current: io::Cursor<Vec<u8>>,
}
impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let count = self.current.read(buf)?;
            if count > 0 {
                return Ok(count);
            }
            match self.rx.recv() {
                Ok(next) if !next.is_empty() => self.current = io::Cursor::new(next),
                _ => return Ok(0),
            }
        }
    }
}

struct Writer {
    tx: mpsc::Sender<Vec<u8>>,
    pending: Vec<u8>,
    exited: Arc<AtomicBool>,
}
impl Write for Writer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(data);
        while let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            let frame: serde_json::Value = serde_json::from_slice(&line).unwrap();
            let Some(id) = frame.get("id") else { continue };
            let reply = |result: serde_json::Value| serde_json::json!({"jsonrpc":"2.0","id":id,"result":result});
            let mut out = Vec::new();
            match frame["method"].as_str().unwrap() {
                "initialize" => out.push(reply(serde_json::json!({"codexHome":"/fixture","platformFamily":"unix","platformOs":"linux","userAgent":"fixture"}))),
                "thread/start" | "thread/resume" => {
                    assert_eq!(frame["params"]["model"], "gpt-6.3-astra");
                    out.push(reply(serde_json::json!({"thread":{"id":"runtime-thread"}})));
                }
                "turn/start" => {
                    out.push(reply(serde_json::json!({"turn":{"id":"runtime-turn"}})));
                    out.extend(turn_frames());
                }
                other => panic!("unexpected method {other}"),
            }
            for value in out {
                let mut bytes = serde_json::to_vec(&value).unwrap();
                bytes.push(b'\n');
                self.tx
                    .send(bytes)
                    .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
            }
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Drop for Writer {
    fn drop(&mut self) {
        self.exited.store(true, Ordering::SeqCst);
    }
}

/// Tool and reasoning notifications only, then the final text.
fn turn_frames() -> Vec<serde_json::Value> {
    let tool = |method: &str, kind: &str, item: &str| serde_json::json!({"jsonrpc":"2.0","method":method,"params":{"threadId":"runtime-thread","turnId":"runtime-turn","item":{"type":kind,"id":item}}});
    let delta = |method: &str, item: &str| serde_json::json!({"jsonrpc":"2.0","method":method,"params":{"threadId":"runtime-thread","turnId":"runtime-turn","itemId":item}});
    vec![
        serde_json::json!({"jsonrpc":"2.0","method":"turn/started","params":{"threadId":"runtime-thread","turn":{"id":"runtime-turn","status":"inProgress","items":[]}}}),
        tool("item/started", "commandExecution", "build-1"),
        delta("item/commandExecution/outputDelta", "build-1"),
        tool("item/completed", "commandExecution", "build-1"),
        tool("item/started", "fileChange", "patch-1"),
        delta("item/fileChange/outputDelta", "patch-1"),
        tool("item/completed", "fileChange", "patch-1"),
        delta("item/reasoning/textDelta", "reason-1"),
        serde_json::json!({"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"threadId":"runtime-thread","turnId":"runtime-turn","itemId":"item","delta":"done"}}),
        serde_json::json!({"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"runtime-thread","turn":{"id":"runtime-turn","status":"completed","items":[]}}}),
    ]
}

fn child(exited: &Arc<AtomicBool>) -> ChildHandle {
    let (tx, rx) = mpsc::channel();
    ChildHandle {
        tree: owned_tree(),
        stdin: Box::new(Writer {
            tx,
            pending: Vec::new(),
            exited: exited.clone(),
        }),
        stdout: Box::new(Reader {
            rx,
            current: io::Cursor::new(Vec::new()),
        }),
        stderr: Box::new(io::empty()),
    }
}

struct Process {
    exited: Arc<AtomicBool>,
}
impl ProcessPort for Process {
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        Ok(child(&self.exited))
    }
    fn wait_exit(
        &self,
        _: &ProcessTreeIdentity,
        _: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        std::thread::sleep(Duration::from_millis(1));
        Ok(self.exited.load(Ordering::SeqCst).then_some(ChildExit {
            exit_code: Some(0),
            signal: None,
        }))
    }
    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(unavailable())
    }
    fn check_fresh_identity(
        &self,
        _: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(unavailable())
    }
    fn sample_activity(
        &self,
        _: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(unavailable())
    }
    fn cancellation_requested(&self, _: &str) -> Result<bool, WeftonError> {
        Ok(false)
    }
    fn close_tree(&self, request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Ok(TreeCloseResult {
            interface_revision: interface_revision(),
            schema_version: schema_version(),
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: "closed".into(),
            status: TreeCloseStatus::VerifiedDead,
            tree_id: request.tree.tree_id.clone(),
            verified_scopes: Vec::new(),
            unconfirmed_scopes: Vec::new(),
            exit_code: None,
            signal: None,
            pending_operation_id: None,
        })
    }
}

#[test]
fn production_codex_maker_reports_tool_progress_without_build_features() {
    let exited = Arc::new(AtomicBool::new(false));
    let maker = codex_maker(
        Arc::new(Process {
            exited: exited.clone(),
        }),
        wefton_contracts::child_env::ChildEnvironment::new(),
        Arc::new(Clock),
        Arc::new(Probe),
        wefton_transports::session_rpc::reviewed_codex_identity(),
    );
    let mut open = open_request("agent-fixture", false);
    open.model = wefton_contracts::wire_model::WireModelId::resolve(
        "openai.codex",
        &[],
        Some("gpt-6.3-astra"),
    );
    open.effort = Some("high".into());
    // The retained launch must agree with the open request (the product's
    // RetainedProcess check), so every side carries the reviewed version.
    let reviewed = wefton_transports::session_rpc::reviewed_codex_identity().runtime_version;
    let mut spawn = spawn_request(Vec::new());
    spawn.version.selected_version = reviewed.into();
    let mut tree = started();
    tree.selected_version = spawn.version.clone();
    open.plugin_version = reviewed.into();
    open.cancellation_ref = spawn.cancel_ref.clone();
    open.retained_backend = Some(RetainedRuntimeBinding::new(
        Arc::new(VerifiedBackend { exited }),
        spawn,
        tree,
    ));
    let transport = maker.make(&open).unwrap();
    let mut request = turn_request(
        &transport.open_runtime(&open).unwrap(),
        "agent-fixture",
        "turn",
    );
    request.timeouts = default_turn_timeouts();
    let (mut progress, mut starts, mut ends) = (0u32, Vec::new(), Vec::new());
    let result = transport
        .send_turn(&request, &mut |event| match event.event {
            TurnEventKind::Progress { .. } => progress += 1,
            TurnEventKind::ToolStart { activity_id } => starts.push(activity_id),
            TurnEventKind::ToolEnd { activity_id } => ends.push(activity_id),
            _ => {}
        })
        .unwrap();
    assert_eq!(result.status, TurnStatus::Completed);
    assert_eq!(progress, 3, "delta notifications must surface as progress");
    assert_eq!(starts, ["build-1", "patch-1"]);
    assert_eq!(ends, ["build-1", "patch-1"]);
}
