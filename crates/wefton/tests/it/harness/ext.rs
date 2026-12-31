#![allow(dead_code)]

pub mod native_release;
mod usage;

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, SystemTime};

const TURN_FRAMES: &str =
    include_str!("../../../../transports/tests/it/fixtures/n01-two-assistant-messages.json");

struct ScriptedProcess {
    stall_rpc: bool,
    thread_id: String,
}

struct Shared {
    queue: Mutex<VecDeque<Vec<u8>>>,
}

struct StdinWriter {
    buf: Vec<u8>,
    shared: Arc<Shared>,
    stall_rpc: bool,
    thread_id: String,
    hang: bool,
}

struct StdoutReader {
    rx: Mutex<mpsc::Receiver<Vec<u8>>>,
    current: std::io::Cursor<Vec<u8>>,
}

fn response_line(value: serde_json::Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(&value).expect("harness stub response serializes");
    bytes.push(b'\n');
    bytes
}

fn reply(id: &serde_json::Value, result: serde_json::Value) -> Vec<u8> {
    response_line(serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn turn_input_contains(request: &serde_json::Value, marker: &str) -> bool {
    request
        .get("params")
        .and_then(|params| params.get("input"))
        .and_then(|input| input.as_array())
        .is_some_and(|items| {
            items.iter().any(|item| {
                item.get("text")
                    .and_then(|text| text.as_str())
                    .is_some_and(|text| text.contains(marker))
            })
        })
}

impl StdinWriter {
    fn on_line(&mut self, line: &[u8]) {
        let value: serde_json::Value = match serde_json::from_slice(line) {
            Ok(value) => value,
            Err(_) => return,
        };
        let method = value.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let id = value.get("id").cloned().unwrap_or(serde_json::Value::Null);
        let has_id = value.get("id").is_some();
        let mut out = self.shared.queue.lock().unwrap();
        match method {
            "initialize" => out.push_back(reply(
                &id,
                serde_json::json!({"codexHome": "/harness", "platformFamily": "unix", "platformOs": "linux", "userAgent": "harness"}),
            )),
            "thread/start" | "thread/resume" => out.push_back(reply(
                &id,
                serde_json::json!({"thread": {"id": self.thread_id}}),
            )),
            "turn/start" => {
                out.push_back(reply(&id, serde_json::json!({"turn": {"id": "runtime-turn"}})));
                self.hang = self.stall_rpc && turn_input_contains(&value, "harness-stall:open-tool");
                let refuse = turn_input_contains(&value, "harness-stall:model-refusal");
                if self.hang || refuse {
                    out.push_back(response_line(serde_json::json!({
                        "jsonrpc": "2.0", "method": "turn/started", "params": {
                            "threadId": self.thread_id,
                            "turn": {"id": "runtime-turn", "status": "inProgress", "items": []}
                        }
                    })));
                }
                if self.hang {
                    let started = response_line(serde_json::json!({
                        "jsonrpc": "2.0", "method": "item/started", "params": {
                            "threadId": self.thread_id, "turnId": "runtime-turn",
                            "item": {"type": "commandExecution", "id": "build"}
                        }
                    }));
                    out.extend([started.clone(), started]);
                    return;
                }
                if refuse {
                    out.push_back(response_line(serde_json::json!({
                        "jsonrpc": "2.0", "method": "turn/completed", "params": {
                            "threadId": self.thread_id, "turn": {
                                "id": "runtime-turn", "status": "failed", "items": [],
                                "error": {"code": "model_not_found", "message": "fixture refused"}
                            }
                        }
                    })));
                    return;
                }
                if usage::fail_turn(&value) {
                    let error = usage::failure(&value);
                    out.push_back(response_line(serde_json::json!({"method": "turn/started", "params": {"threadId": self.thread_id, "turn": {"id": "runtime-turn", "status": "inProgress", "items": []}}})));
                    out.push_back(response_line(serde_json::json!({"method": "turn/completed", "params": {"threadId": self.thread_id, "turn": {"id": "runtime-turn", "status": "failed", "items": [], "error": error}}})));
                    return;
                }

                let frames: Vec<serde_json::Value> =
                    serde_json::from_str(TURN_FRAMES).expect("harness frames parse");
                let scripted = next_reply(&value);
                for mut frame in frames {
                    if let Some(reply) = &scripted {
                        // One answer in place of the two of the fixture.
                        if frame["method"] != "turn/started" && frame["method"] != "turn/completed" {
                            if frame["params"]["item"]["id"] != "second" || frame["method"] != "item/completed" {
                                continue;
                            }
                            frame["params"]["item"]["text"] = reply.clone().into();
                        } else if frame["method"] == "turn/completed" {
                            frame["params"]["turn"]["items"][0]["text"] = reply.clone().into();
                        }
                    }
                    if frame["method"]=="turn/completed" && turn_input_contains(&value,"harness-usage:weekly") {
                        out.push_back(response_line(usage::weekly_event()));
                    }
                    frame["params"]["threadId"] = self.thread_id.clone().into();
                    out.push_back(response_line(frame));
                }
            }
            "turn/interrupt" if self.hang => {
                out.push_back(response_line(serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "error": {"code": -32001, "message": "fixture interrupt refused"}
                })));
            }
            "turn/interrupt" => {
                out.push_back(reply(&id, serde_json::json!({})));
                out.push_back(response_line(serde_json::json!({"method": "turn/completed", "params": {"threadId": self.thread_id, "turn": {"id": "runtime-turn", "status": "interrupted", "items": []}}})));
            }
            _ if has_id => out.push_back(reply(&id, serde_json::json!({}))),
            _ => {}
        }
    }
}

impl Write for StdinWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(bytes);
        while let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=pos).collect();
            self.on_line(&line);
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Read for StdoutReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            let count = self.current.read(buf)?;
            if count > 0 {
                return Ok(count);
            }
            let next = self
                .rx
                .lock()
                .unwrap()
                .recv()
                .map_err(|_| std::io::Error::from(std::io::ErrorKind::BrokenPipe))?;
            if next.is_empty() {
                return Ok(0);
            }
            self.current = std::io::Cursor::new(next);
        }
    }
}

impl wefton_execution_ports::process::ProcessPort for ScriptedProcess {
    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_execution_ports::process::ChildHandle,
        wefton_foundation::core_error::WeftonError,
    > {
        use wefton_contracts::platform_records as pr;
        use wefton_contracts::platform_tree_records as tree;
        let shared = Arc::new(Shared {
            queue: Mutex::new(VecDeque::new()),
        });

        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let writer = QueueWriter {
            inner: StdinWriter {
                buf: Vec::new(),
                shared: shared.clone(),
                stall_rpc: self.stall_rpc,
                thread_id: self.thread_id.clone(),
                hang: false,
            },
            queue: shared.clone(),
            tx,
        };
        Ok(wefton_execution_ports::process::ChildHandle {
            tree: tree::ProcessTreeIdentity {
                interface_revision: pr::interface_revision(),
                schema_version: pr::schema_version(),
                request_id: "harness".into(),
                scope: pr::PlatformScope {
                    os: "linux".into(),
                    user_identity: "harness".into(),
                    data_dir_identity: "harness".into(),
                    project_id: None,
                },
                reason_code: "harness".into(),
                tree_id: "harness-tree".into(),
                work_identity_ref: "work".into(),
                owner_epoch: 1,
                boot_identity: "boot".into(),
                root_pid: std::process::id(),
                root_start_identity: "harness-start".into(),
                supervision_ref: "harness".into(),
                supervision_mechanism: tree::SupervisionMechanism::ProcessGroup,
                assignment_status: tree::AssignmentStatus::Verified,
                mechanism_evidence_ref: "harness".into(),
                lifecycle_claim_ref: "harness".into(),
                backend_invocation_id: "harness".into(),
                launch_version_ref: "harness".into(),
                created_at: SystemTime::UNIX_EPOCH,
                last_verified_at: SystemTime::UNIX_EPOCH,
            },
            stdin: Box::new(writer),
            stdout: Box::new(StdoutReader {
                rx: Mutex::new(rx),
                current: std::io::Cursor::new(Vec::new()),
            }),
            stderr: Box::new(std::io::empty()),
        })
    }

    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<
        Option<wefton_execution_ports::process::ChildExit>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(None)
    }

    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "harness stub never spawns detached".into(),
            details: Default::default(),
        })
    }

    fn close_tree(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(wefton_contracts::platform_tree_records::TreeCloseResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: "harness-stub".into(),
            status: wefton_contracts::platform_tree_records::TreeCloseStatus::AlreadyGone,
            tree_id: request.tree.tree_id.clone(),
            verified_scopes: Vec::new(),
            unconfirmed_scopes: Vec::new(),
            exit_code: None,
            signal: None,
            pending_operation_id: None,
        })
    }

    fn cancellation_requested(
        &self,
        _cancel_ref: &str,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Ok(false)
    }

    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeLivenessResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "harness stub has no live tree".into(),
            details: Default::default(),
        })
    }

    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<
        wefton_contracts::activity_event::ProcessActivitySample,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "harness stub has no live tree".into(),
            details: Default::default(),
        })
    }
}

struct QueueWriter {
    inner: StdinWriter,
    queue: Arc<Shared>,
    tx: mpsc::Sender<Vec<u8>>,
}

impl Write for QueueWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let len = self.inner.write(bytes)?;
        let mut queue = self.queue.queue.lock().unwrap();
        while let Some(chunk) = queue.pop_front() {
            let _ = self.tx.send(chunk);
        }
        Ok(len)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) fn harness_transport(
    request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    stall_rpc: bool,
) -> Arc<dyn wefton_execution_ports::transport::TransportPort> {
    scripted_transport(request, stall_rpc, "runtime-thread")
}

fn scripted_transport(
    request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    stall_rpc: bool,
    thread_id: &str,
) -> Arc<dyn wefton_execution_ports::transport::TransportPort> {
    use wefton_contracts::usage_records::RuntimeProbeContextInput;
    use wefton_transports::session_rpc::{
        NativeRpcAdmissionInputs, NativeRpcEvidenceContext, NativeRpcProtocolProfile,
        NativeRpcSessionConfig, ThreadSandbox, open_native_rpc_transport, reviewed_codex_identity,
    };
    use wefton_transports::xport_native_rpc::default_native_methods;

    use wefton_execution_ports::transport::RuntimeWriteAccess;
    let model = request.model.as_ref().map(|id| id.as_str().to_owned());
    let effort = request.effort.clone();
    let now = SystemTime::now();
    let expires = now + Duration::from_secs(3600);

    let admitted = reviewed_codex_identity();
    let context = RuntimeProbeContextInput {
        runtime: "openai.codex".into(),
        version_hash: admitted.binary_hash.into(),
        manifest_revision: "revision".into(),
        mode: "app-server".into(),
        protocol_version: None,
        os: "linux".into(),
        arch: "x86_64".into(),
        isolation_profile: "harness".into(),
        auth_principal: "harness".into(),
        model: model.clone(),
        effort: effort.clone(),
    };
    let evidence = NativeRpcEvidenceContext::Full(context.clone());
    let profile = NativeRpcProtocolProfile {
        runtime_id: "openai.codex".into(),
        candidate_id: "harness".into(),
        protocol_id: "openai.codex.app-server.v2".into(),
        runtime_version: admitted.runtime_version.into(),
        binary_hash: admitted.binary_hash.into(),
        schema_hash: admitted.schema_hash.into(),
        manifest_revision: "revision".into(),
        evidence_context: evidence.clone(),
        evidence_ref: "evidence".into(),
        evidence_expires_at: expires,
        required_capabilities: Vec::new(),
    };
    let mut methods = default_native_methods();
    methods.initialized = Some("initialized".into());
    methods.interrupt = Some("turn/interrupt".into());
    let config = NativeRpcSessionConfig {
        profile,
        command: "codex".into(),
        argv: vec!["app-server".into()],
        cwd: request.cwd.clone(),
        env: Default::default(),
        methods,
        model,
        sandbox: if stall_rpc && request.write_access == RuntimeWriteAccess::Write {
            ThreadSandbox::WorkspaceWrite
        } else {
            ThreadSandbox::ReadOnly
        },
        approval_policy: "never".into(),
        ephemeral: false,
        effort,
        instructions: None,
        thread_overrides: None,
        resume_session_id: None,
        admitted: admitted.clone(),
    };
    let admission = NativeRpcAdmissionInputs {
        now,
        caller_context: evidence,
        binary_hash: admitted.binary_hash.into(),
        schema_hash: admitted.schema_hash.into(),
    };
    let transport = open_native_rpc_transport(
        Arc::new(ScriptedProcess {
            stall_rpc,
            thread_id: thread_id.into(),
        }),
        Default::default(),
        Arc::new(wefton_foundation::redact::held_value_registry()),
        config.clone(),
        &admission,
        Arc::new(wefton_process::clock::NativeClock),
    )
    .expect("harness scripted transport opens")
    .with_item_observation_for_tests(stall_rpc);
    Arc::new(transport)
}

pub fn scripted_transports(
    _context: &wefton_feature_ports::commands::GlobalContext,
) -> Vec<std::sync::Arc<dyn wefton_execution_ports::transport::TransportPort>> {
    vec![std::sync::Arc::new(ScriptedRouter::default())]
}

#[cfg(all(target_os = "linux", feature = "stall-zero-a"))]
pub fn stall_transports(
    _: &wefton_feature_ports::commands::GlobalContext,
) -> Vec<Arc<dyn wefton_execution_ports::transport::TransportPort>> {
    vec![Arc::new(ScriptedRouter {
        stall_rpc: true,
        ..Default::default()
    })]
}

type LaunchObserver = dyn Fn() + Send + Sync;

#[derive(Default)]
pub struct ScriptedRouter {
    stall_rpc: bool,
    runtime: Option<&'static str>,
    on_launch: Option<Box<LaunchObserver>>,
    sessions: std::sync::Mutex<
        std::collections::HashMap<
            String,
            std::sync::Arc<dyn wefton_execution_ports::transport::TransportPort>,
        >,
    >,
    latest: std::sync::Mutex<
        Option<std::sync::Arc<dyn wefton_execution_ports::transport::TransportPort>>,
    >,
}

impl ScriptedRouter {
    pub(crate) fn observe_launches(
        runtime: &'static str,
        observe: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            runtime: Some(runtime),
            on_launch: Some(Box::new(observe)),
            ..Self::default()
        }
    }

    fn open_scripted(
        &self,
        request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> std::sync::Arc<dyn wefton_execution_ports::transport::TransportPort> {
        if let Some(observe) = self.on_launch.as_ref() {
            observe();
            return scripted_transport(request, self.stall_rpc, &request.scope.session_id);
        }
        harness_transport(request, self.stall_rpc)
    }

    fn remember(
        &self,
        id: &str,
        transport: std::sync::Arc<dyn wefton_execution_ports::transport::TransportPort>,
    ) {
        self.sessions
            .lock()
            .expect("scripted sessions lock")
            .insert(id.to_owned(), transport.clone());
        *self.latest.lock().expect("scripted latest lock") = Some(transport);
    }

    fn session(
        &self,
        id: &str,
    ) -> Result<
        std::sync::Arc<dyn wefton_execution_ports::transport::TransportPort>,
        wefton_foundation::core_error::WeftonError,
    > {
        if let Some(found) = self
            .sessions
            .lock()
            .expect("scripted sessions lock")
            .get(id)
            .cloned()
        {
            return Ok(found);
        }
        if let Some(latest) = self.latest.lock().expect("scripted latest lock").clone() {
            return Ok(latest);
        }
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::NotFound,
            message: "no scripted runtime session".into(),
            details: Default::default(),
        })
    }
}

impl wefton_execution_ports::transport::TransportPort for ScriptedRouter {
    fn runtime_id(&self) -> Option<&str> {
        Some(
            self.runtime
                .unwrap_or(wefton_transports::session_rpc::reviewed_codex_identity().runtime_id),
        )
    }

    fn open_runtime(
        &self,
        request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        let transport = self.open_scripted(request);
        let id = transport.open_runtime(request)?;
        self.remember(&id, transport);
        Ok(id)
    }

    fn send_turn(
        &self,
        request: &wefton_contracts::turn_contract::TurnRequest,
        on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.session(&request.runtime_session_id)?
            .send_turn(request, on_event)
    }

    fn send_turn_with_acceptance(
        &self,
        request: &wefton_contracts::turn_contract::TurnRequest,
        on_accept: &mut dyn FnMut(&str) -> Result<(), wefton_foundation::core_error::WeftonError>,
        on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.session(&request.runtime_session_id)?
            .send_turn_with_acceptance(request, on_accept, on_event)
    }

    fn interrupt(
        &self,
        request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        let latest = self
            .latest
            .lock()
            .expect("scripted latest lock")
            .clone()
            .ok_or_else(|| wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::NotFound,
                message: "no scripted runtime session".into(),
                details: Default::default(),
            })?;
        latest.interrupt(request)
    }

    fn resume_runtime(
        &self,
        runtime_session_id: &str,
        request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        let transport = self.open_scripted(request);
        let id = transport.resume_runtime(runtime_session_id, request)?;
        self.remember(&id, transport);
        Ok(id)
    }

    fn drain(
        &self,
        request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> wefton_contracts::turn_contract::CloseResult {
        match self.session(&request.runtime_session_id) {
            Ok(transport) => transport.drain(request),
            Err(_) => wefton_contracts::turn_contract::CloseResult {
                runtime_session_id: request.runtime_session_id.clone(),
                cleanup: wefton_contracts::turn_contract::CleanupStatus::CleanupUnconfirmed,
                reason: None,
            },
        }
    }

    fn steer(
        &self,
        request: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, wefton_foundation::core_error::WeftonError>
    {
        self.session(&request.runtime_session_id)?.steer(request)
    }
}

pub const OUTPUT_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

const ESCALATION: std::time::Duration = std::time::Duration::from_millis(200);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildTimeout {
    pub command: String,
    pub timeout: std::time::Duration,
    /// Last bytes of the child's stderr, so a timeout names where the child
    /// was stuck (for example an unfinished `setup-phase-start` line).
    pub stderr_tail: Vec<u8>,
}

impl std::fmt::Display for ChildTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "harness: `{}` timed out after {:?}; child killed and reaped; child stderr (last 4 KB):\n{}",
            self.command,
            self.timeout,
            String::from_utf8_lossy(&self.stderr_tail)
        )
    }
}

impl std::error::Error for ChildTimeout {}

fn program_name(command: &std::process::Command) -> String {
    let raw = command.get_program();
    std::path::Path::new(&raw)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| raw.to_string_lossy().into_owned())
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn signal_process_group(child: &wefton_process::reap::Waited, signal: i32) {
    let pid = child.id_for_words() as i32;
    if pid > 1 {
        // SAFETY: kill(2) with a negative pid signals that process group;

        unsafe {
            libc::kill(-pid, signal);
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn signal_process_group(_child: &wefton_process::reap::Waited, _signal: i32) {}

/// Bytes of stderr kept for the timeout message.
const STDERR_TAIL_KEEP: usize = 4096;

#[allow(clippy::too_many_arguments)]
fn terminate_tree_bounded(
    child: &mut wefton_process::reap::Waited,
    hard_deadline: std::time::Instant,
    stdout: &mut Option<Vec<u8>>,
    stdout_rx: &mpsc::Receiver<Vec<u8>>,
    stderr_done: &mpsc::Receiver<()>,
) -> Option<std::process::ExitStatus> {
    let remaining = || hard_deadline.saturating_duration_since(std::time::Instant::now());
    #[cfg(target_os = "linux")]
    const TERM: i32 = libc::SIGTERM;
    #[cfg(not(target_os = "linux"))]
    const TERM: i32 = 0;
    #[cfg(target_os = "linux")]
    const KILL: i32 = libc::SIGKILL;
    #[cfg(not(target_os = "linux"))]
    const KILL: i32 = 0;
    signal_process_group(child, TERM);
    let mut status = reap_within(child, ESCALATION.min(remaining()));
    let (out_done, err_eof) =
        drain_state(stdout, stdout_rx, stderr_done, ESCALATION.min(remaining()));
    if status.is_none() || !out_done || !err_eof {
        signal_process_group(child, KILL);
        let _ = child.kill();
        if status.is_none() {
            status = reap_within(child, remaining());
        }
        drain_state(stdout, stdout_rx, stderr_done, remaining());
    }
    status
}

fn spawn_pipe_reader<R: Read + Send + 'static>(mut pipe: R) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    rx
}

/// Stderr reader that keeps only the tail as bytes arrive: the shared
/// buffer is truncated on every chunk, so a timeout still reports what the
/// child already wrote even when a descendant holds the pipe open and EOF
/// never comes. The completion channel fires at EOF like the stdout reader.
fn spawn_tail_reader<R: Read + Send + 'static>(
    mut pipe: R,
) -> (Arc<Mutex<Vec<u8>>>, mpsc::Receiver<()>) {
    let tail = Arc::new(Mutex::new(Vec::new()));
    let (done, wait) = mpsc::channel();
    let kept = tail.clone();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => {
                    let mut tail = kept.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    tail.extend_from_slice(&chunk[..count]);
                    let overflow = tail.len().saturating_sub(STDERR_TAIL_KEEP);
                    tail.drain(..overflow);
                }
                Err(_) => break,
            }
        }
        let _ = done.send(());
    });
    (tail, wait)
}

fn drain_state(
    stdout: &mut Option<Vec<u8>>,
    stdout_rx: &mpsc::Receiver<Vec<u8>>,
    stderr_done: &mpsc::Receiver<()>,
    wait: std::time::Duration,
) -> (bool, bool) {
    let deadline = std::time::Instant::now() + wait;
    let mut stderr_eof = false;
    while (stdout.is_none() || !stderr_eof) && std::time::Instant::now() < deadline {
        let remaining = deadline - std::time::Instant::now();
        if stdout.is_none() {
            match stdout_rx.recv_timeout(remaining.min(std::time::Duration::from_millis(20))) {
                Ok(bytes) => *stdout = Some(bytes),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => *stdout = Some(Vec::new()),
            }
        }
        if !stderr_eof {
            match stderr_done.try_recv() {
                Ok(()) | Err(mpsc::TryRecvError::Disconnected) => stderr_eof = true,
                Err(mpsc::TryRecvError::Empty) => {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
        }
    }
    (stdout.is_some(), stderr_eof)
}

fn reap_within(
    child: &mut wefton_process::reap::Waited,
    wait: std::time::Duration,
) -> Option<std::process::ExitStatus> {
    let deadline = std::time::Instant::now() + wait;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            _ => return None,
        }
    }
}

pub fn run_command_timeout(
    command: &mut std::process::Command,
    timeout: std::time::Duration,
) -> Result<std::process::Output, ChildTimeout> {
    // Every child starts in the fixed test environment (language,
    // locale, time zone, home, XDG folders, umask, WEFTON_* pins)
    // unless the caller already chose otherwise per variable, so
    // assertions hold on every host.
    wefton_testkit::test_lang::pin_child_lang(command);
    run_command_timeout_inner(command, timeout)
}

/// [`run_command_timeout`] without any pin: only for children whose test
/// compares the exact environment names they arrive with. The child's own
/// start-up pin then records what it added itself (see
/// `wefton_testkit::test_lang::startup_added_names`), so a variable the
/// launch sequence passed on purpose still fails the check.
pub fn run_command_timeout_without_pins(
    command: &mut std::process::Command,
    timeout: std::time::Duration,
) -> Result<std::process::Output, ChildTimeout> {
    run_command_timeout_inner(command, timeout)
}

/// Wait for the exit event without reaping. The caller still owns the
/// unreaped child, so its pid cannot be recycled. The usual try_wait loop
/// handles old kernels, interruptions and the actual exit status.
#[cfg(target_os = "linux")]
fn await_child_exit(pid: u32, timeout: Duration) {
    assert!(pid > 1);
    let pid = rustix::process::Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
    if let Some(fd) = wefton_process::proc_ref::open_poll_pidfd(pid)
        && let Ok(limit) = rustix::event::Timespec::try_from(timeout)
    {
        let mut event = [rustix::event::PollFd::new(
            &fd,
            rustix::event::PollFlags::IN,
        )];
        let _ = rustix::event::poll(&mut event, Some(&limit));
    }
}

/// A command whose output goes to files can leave a runner behind.
/// Wait for the command itself and report whether we hit its deadline.
/// The caller passes a freshly spawned, unreaped child.
pub fn wait_for_command(
    mut child: std::process::Child,
    timeout: Duration,
) -> (std::process::ExitStatus, bool) {
    assert!(child.id() > 1);
    let _noted = wefton_testkit::testproc::NotedSpawn::note(&child);
    let start = std::time::Instant::now();
    #[cfg(target_os = "linux")]
    await_child_exit(child.id(), timeout);
    loop {
        if let Some(status) = child.try_wait().expect("wait for command") {
            return (status, false);
        }
        let left = timeout.saturating_sub(start.elapsed());
        if left.is_zero() {
            break;
        }
        std::thread::sleep(left.min(Duration::from_millis(20)));
    }
    let _ = child.kill();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait().expect("reap command") {
            return (status, true);
        }
        assert!(std::time::Instant::now() < deadline, "command did not exit");
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub fn command_output(mut file: std::fs::File, limit: u64) -> Vec<u8> {
    use std::io::Seek;
    file.rewind().unwrap();
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).unwrap();
    assert!(
        bytes.len() as u64 <= limit,
        "command output exceeded {limit} bytes"
    );
    bytes
}

fn run_command_timeout_inner(
    command: &mut std::process::Command,
    timeout: std::time::Duration,
) -> Result<std::process::Output, ChildTimeout> {
    let program = program_name(command);
    let fail = || ChildTimeout {
        command: program.clone(),
        timeout,
        stderr_tail: Vec::new(),
    };
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = wefton_process::test_guard::ChildGuard::spawn(command).map_err(|_| fail())?;
    let _noted = wefton_testkit::testproc::NotedSpawn::note_pid(child.id());
    let stdout_rx = spawn_pipe_reader(child.take_stdout().expect("piped stdout"));
    let (stderr_tail, stderr_done) = spawn_tail_reader(child.take_stderr().expect("piped stderr"));
    let start = std::time::Instant::now();
    #[cfg(target_os = "linux")]
    await_child_exit(child.id(), timeout.saturating_sub(start.elapsed()));
    let status = loop {
        match child.try_wait().map_err(|_| fail())? {
            Some(status) => break Some(status),
            None if start.elapsed() >= timeout => break None,
            None => std::thread::sleep(std::time::Duration::from_millis(5)),
        }
    };
    let mut stdout = None;

    let hard_deadline = std::time::Instant::now() + OUTPUT_GRACE;
    let remaining = || hard_deadline.saturating_duration_since(std::time::Instant::now());
    let tail_now = || {
        stderr_tail
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    };
    match status {
        Some(status) => {
            let (out_done, err_eof) = drain_state(
                &mut stdout,
                &stdout_rx,
                &stderr_done,
                ESCALATION.min(remaining()),
            );
            if !out_done || !err_eof {
                terminate_tree_bounded(
                    &mut child,
                    hard_deadline,
                    &mut stdout,
                    &stdout_rx,
                    &stderr_done,
                );
            }
            Ok(Output {
                status,
                stdout: stdout.unwrap_or_default(),
                // The tail holds the whole stderr when it fits in 4 KB.
                stderr: tail_now(),
            })
        }
        None => {
            terminate_tree_bounded(
                &mut child,
                hard_deadline,
                &mut stdout,
                &stdout_rx,
                &stderr_done,
            );
            let mut timed_out = fail();
            timed_out.stderr_tail = tail_now();
            Err(timed_out)
        }
    }
}

pub struct CliOutput {
    pub status: std::process::ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl CliOutput {
    pub fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_str(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// The product's explicit auto-start switch, re-exported from the test
/// kit: every integration-test CLI spawn that does not test auto-start
/// itself forces it off (see [`wefton_command`]).
pub use wefton_testkit::RUNNER_AUTO_START_ENV;
/// Same as [`wefton_command`] for tests that locate the binary at run time
/// instead of using `CARGO_BIN_EXE_wefton`.
pub use wefton_testkit::wefton_command_from;

/// Build a wefton CLI command for integration tests with runner auto-start
/// forced off. Use this for every spawn except the auto-start acceptance
/// tests, which build their command by hand and set the override to `1`
/// (or remove it to cover the default path).
pub fn wefton_command() -> Command {
    wefton_testkit::wefton_command_from(env!("CARGO_BIN_EXE_wefton"))
}

pub fn run_wefton(data_dir: &std::path::Path, args: &[&str]) -> CliOutput {
    run_wefton_timeout(data_dir, args, std::time::Duration::from_secs(120))
        .unwrap_or_else(|timed_out| panic!("{timed_out}"))
}

pub fn run_wefton_timeout(
    data_dir: &std::path::Path,
    args: &[&str],
    timeout: std::time::Duration,
) -> Result<CliOutput, ChildTimeout> {
    let mut command = wefton_command();
    command.args(args).arg("--data-dir").arg(data_dir);
    let output: Output = run_command_timeout(&mut command, timeout)?;
    Ok(CliOutput {
        status: output.status,
        stdout: output.stdout,
        stderr: output.stderr,
    })
}

/// Like [`run_wefton`], but the child sees `home` as its home folder, so
/// the host tools it discovers are the fixture's, never the lane's.
pub fn run_wefton_with_home(
    data_dir: &std::path::Path,
    args: &[&str],
    home: &std::path::Path,
) -> CliOutput {
    let mut command = wefton_command();
    command
        .args(args)
        .arg("--data-dir")
        .arg(data_dir)
        .env("HOME", home);
    let output: Output = run_command_timeout(&mut command, std::time::Duration::from_secs(120))
        .unwrap_or_else(|timed_out| panic!("{timed_out}"));
    CliOutput {
        status: output.status,
        stdout: output.stdout,
        stderr: output.stderr,
    }
}

type Scripts = std::sync::Mutex<Vec<(String, std::collections::VecDeque<String>)>>;

static SCRIPTS: Scripts = std::sync::Mutex::new(Vec::new());

/// The answers, in order, of the turns whose input holds `marker`.
pub fn script_replies(marker: &str, replies: Vec<String>) {
    SCRIPTS
        .lock()
        .unwrap()
        .push((marker.into(), replies.into()));
}

fn next_reply(request: &serde_json::Value) -> Option<String> {
    SCRIPTS
        .lock()
        .unwrap()
        .iter_mut()
        .find(|(marker, _)| turn_input_contains(request, marker))
        .and_then(|(_, replies)| replies.pop_front())
}

/// A virtual-wait clock for the stop-drain tests: every read answers from
/// the real clock, but `sleep` only records its milliseconds and returns
/// at once. The work drain polls the full 30 s budget back-to-back (two
/// thousand fifteen-millisecond polls) instead of waiting it out, so a
/// stop with held work answers in about a second of real time while
/// `slept_ms` still proves the whole budget was polled and the pending
/// reason still proves the budget ran out (it returns no other way).
/// Boot evidence, wall time, and elapsed origins all stay real, so every
/// other wait keeps its real-time bounds and only polls more tightly.
pub struct NoSleepClock {
    real: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    slept_ms: std::sync::Mutex<u64>,
}

impl NoSleepClock {
    pub fn new(real: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>) -> Self {
        Self {
            real,
            slept_ms: std::sync::Mutex::new(0),
        }
    }

    /// Milliseconds waited virtually so far, across all threads.
    pub fn slept_ms(&self) -> u64 {
        *self.slept_ms.lock().unwrap()
    }

    /// Forget the waits so far (around one stop).
    pub fn reset_slept_ms(&self) {
        *self.slept_ms.lock().unwrap() = 0;
    }
}

impl wefton_execution_ports::clock::ClockPort for NoSleepClock {
    fn boot_identity(&self) -> Result<String, wefton_foundation::core_error::WeftonError> {
        self.real.boot_identity()
    }

    fn paired_sample(
        &self,
    ) -> Result<
        wefton_execution_ports::clock::PairedSample,
        wefton_foundation::core_error::WeftonError,
    > {
        self.real.paired_sample()
    }

    fn awake_beat(&self) -> Option<(String, u64)> {
        self.real.awake_beat()
    }

    fn now(&self) -> std::time::SystemTime {
        self.real.now()
    }

    fn local_offset_secs(&self, at: std::time::SystemTime) -> i64 {
        self.real.local_offset_secs(at)
    }

    fn sleep(&self, ms: u64) {
        *self.slept_ms.lock().unwrap() += ms;
    }

    fn reconcile_clock(
        &self,
        clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.real.reconcile_clock(clock)
    }

    fn elapsed_origin(&self) -> Box<dyn Fn() -> std::time::Duration + Send + Sync> {
        self.real.elapsed_origin()
    }

    fn deadline_after(&self, remaining: std::time::Duration) -> Option<std::time::Instant> {
        self.real.deadline_after(remaining)
    }

    fn boot_clock_evidence(
        &self,
        operation_id: &str,
    ) -> Result<
        (
            String,
            std::time::SystemTime,
            u64,
            u64,
            wefton_contracts::platform_records::ClockEvidence,
        ),
        wefton_foundation::core_error::WeftonError,
    > {
        self.real.boot_clock_evidence(operation_id)
    }
}
