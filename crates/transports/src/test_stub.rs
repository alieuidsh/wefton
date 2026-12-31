use std::path::{Path, PathBuf};

use wefton_contracts::turn_contract as tc;
use wefton_execution_ports::transport::{RuntimeOpenRequest, TransportPort};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub use wefton_contracts::runtime_roles::TEST_STUB_RUNTIME_ID;
pub const TEST_STUB_VERSION: &str = "0.0.0-test";

pub const TEST_STUB_MARKER: &str = "wefton-test-stub-v1-4d8f2a61c3e5";
pub const TEST_STUB_BINARY_ENV: &str = "WEFTON_TEST_STUB_BIN";
pub const TEST_STUB_SCRIPT_ENV: &str = "WEFTON_TEST_STUB_SCRIPT";

pub const TEST_STUB_TURN_TIMEOUT_MS: u64 = 10_000;

const TEST_STUB_POLL_MS: u64 = 10;

const TEST_STUB_DRAIN_SLACK_MS: u64 = 500;

fn refused(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}

fn drain_pipe<P: std::io::Read + Send + 'static>(
    pipe: Option<P>,
) -> Option<std::thread::JoinHandle<Vec<u8>>> {
    pipe.map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    })
}

fn join_drain_bounded(
    handle: Option<std::thread::JoinHandle<Vec<u8>>>,
    bound: std::time::Duration,
) -> Vec<u8> {
    match handle {
        None => Vec::new(),
        Some(handle) => {
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = done_tx.send(handle.join().unwrap_or_default());
            });
            done_rx.recv_timeout(bound).unwrap_or_default()
        }
    }
}

fn kill_scripted_group(child: &mut wefton_process::reap::Waited) {
    #[cfg(target_os = "linux")]
    if child.kill_group() {
        return;
    }
    let _ = child.kill();
}

#[cfg(windows)]
struct KillOnCloseJob {
    handle: windows::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl KillOnCloseJob {
    #[allow(unsafe_code)]
    fn create() -> Result<Self, WeftonError> {
        use windows::Win32::System::JobObjects::{
            CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOBOBJECTINFOCLASS, SetInformationJobObject,
        };
        use windows::core::PCWSTR;
        // SAFETY: null attributes and name; the returned handle is owned below

        let handle = unsafe { CreateJobObjectW(None, PCWSTR::null()) }.map_err(|_| {
            refused(
                ErrorCode::PluginNotReady,
                "selected launch is unverified",
                "test_stub_unverified",
            )
        })?;
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set = unsafe {
            SetInformationJobObject(
                handle,
                JOBOBJECTINFOCLASS(9),
                std::ptr::addr_of!(limits).cast::<std::ffi::c_void>(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if set.is_err() {
            use windows::Win32::Foundation::CloseHandle;
            // SAFETY: owned job handle, closed exactly once here.
            let _ = unsafe { CloseHandle(handle) };
            return Err(refused(
                ErrorCode::PluginNotReady,
                "selected launch is unverified",
                "test_stub_unverified",
            ));
        }
        Ok(Self { handle })
    }

    #[allow(unsafe_code)]
    fn assign(&self, pid: u32) -> Result<(), WeftonError> {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::JobObjects::AssignProcessToJobObject;
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
        };
        let refused_assignment = || {
            refused(
                ErrorCode::PluginNotReady,
                "selected launch is unverified",
                "test_stub_unverified",
            )
        };
        // SAFETY: `pid` is our live just-spawned child; the opened handle is
        let process = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid) }
            .map_err(|_| refused_assignment())?;
        let assigned = unsafe { AssignProcessToJobObject(self.handle, process) };
        // SAFETY: handle opened above, closed exactly once here.
        let _ = unsafe { CloseHandle(process) };
        assigned.map_err(|_| refused_assignment())
    }
}

#[cfg(windows)]
impl Drop for KillOnCloseJob {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;
        // SAFETY: owned job handle, closed exactly once here; the close kills
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

pub fn is_test_stub_binary(path: &Path) -> bool {
    let marker = TEST_STUB_MARKER.as_bytes();
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(_) => return false,
    };
    bytes.len() >= marker.len() && bytes.windows(marker.len()).any(|window| window == marker)
}

pub fn test_stub_identity() -> crate::session_rpc::ReviewedCodexIdentity {
    crate::session_rpc::ReviewedCodexIdentity {
        runtime_id: TEST_STUB_RUNTIME_ID,
        runtime_version: TEST_STUB_VERSION,
        binary_hash: TEST_STUB_MARKER,
        linux_code_mode_host_hash: "",
        linux_bwrap_hash: "",
        linux_rg_hash: "",
        nested_gate_helpers: Vec::new(),
        schema_hash: crate::session_rpc::CODEC_SCHEMA_HASH,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveTurn {
    turn_id: String,
    session_id: String,
    cancelled: bool,
}

enum ScriptOutcome {
    Exited(std::process::Output),
    TimedOut,
    Cancelled,
}

pub struct TestStubTransport {
    binary: Option<PathBuf>,
    script: Option<PathBuf>,
    active: std::sync::Mutex<Option<ActiveTurn>>,
}

impl TestStubTransport {
    pub fn new(binary: PathBuf, script: PathBuf) -> Self {
        Self {
            binary: Some(binary),
            script: Some(script),
            active: std::sync::Mutex::new(None),
        }
    }

    pub fn from_env() -> Self {
        Self {
            binary: std::env::var(TEST_STUB_BINARY_ENV).ok().map(PathBuf::from),
            script: std::env::var(TEST_STUB_SCRIPT_ENV).ok().map(PathBuf::from),
            active: std::sync::Mutex::new(None),
        }
    }

    fn clear_active(&self, turn_id: &str) {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if active.as_ref().is_some_and(|turn| turn.turn_id == turn_id) {
            *active = None;
        }
    }

    fn is_cancelled(&self, turn_id: &str) -> bool {
        self.active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .is_some_and(|turn| turn.turn_id == turn_id && turn.cancelled)
    }

    fn verified_paths(&self) -> Result<(PathBuf, PathBuf), WeftonError> {
        let (binary, script) = match (&self.binary, &self.script) {
            (Some(binary), Some(script)) => (binary.clone(), script.clone()),
            _ => {
                return Err(refused(
                    ErrorCode::PluginNotReady,
                    "selected launch is unverified",
                    "test_stub_unconfigured",
                ));
            }
        };
        if !is_test_stub_binary(&binary) {
            return Err(refused(
                ErrorCode::PluginNotReady,
                "selected launch is unverified",
                "test_stub_unverified",
            ));
        }
        Ok((binary, script))
    }

    fn wait_for_scripted_child(
        &self,
        binary: &Path,
        script: &Path,
        deadline_at: std::time::Instant,
        turn_id: &str,
    ) -> Result<ScriptOutcome, WeftonError> {
        let mut command = std::process::Command::new(binary);
        command
            .arg("--script")
            .arg(script)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            command.process_group(0);
        }
        #[cfg(windows)]
        let job = KillOnCloseJob::create()?;

        let mut child = wefton_foundation::spawn_gate::exclusive(|| {
            wefton_process::reap::Waited::spawn(&mut command)
        })
        .map_err(|_| {
            refused(
                ErrorCode::PluginNotReady,
                "selected launch is unverified",
                "test_stub_unverified",
            )
        })?;
        #[cfg(windows)]
        if let Err(error) = job.assign(child.id_for_words()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }

        let stdout = drain_pipe(child.take_stdout());
        let stderr = drain_pipe(child.take_stderr());
        let tick = std::time::Duration::from_millis(TEST_STUB_POLL_MS);
        enum Ending {
            Exited(std::process::ExitStatus),
            Timeout,
            Cancelled,
        }
        let ending = loop {
            if self.is_cancelled(turn_id) {
                break Ending::Cancelled;
            }
            match wefton_process::reap::try_wait_group(
                &mut child,
                wefton_process::reap::GROUP_END_LIMIT,
            ) {
                Ok(Some(reaped)) => break Ending::Exited(reaped.status),
                Ok(None) => {
                    if std::time::Instant::now() >= deadline_at {
                        break Ending::Timeout;
                    }
                    std::thread::sleep(tick);
                }

                Err(_) => break Ending::Timeout,
            }
        };
        if !matches!(ending, Ending::Exited(_)) {
            kill_scripted_group(&mut child);
            #[cfg(windows)]
            drop(job);
            let _ =
                wefton_process::reap::wait_group(&mut child, wefton_process::reap::GROUP_END_LIMIT);
        }

        let drain_bound = deadline_at.saturating_duration_since(std::time::Instant::now())
            + std::time::Duration::from_millis(TEST_STUB_DRAIN_SLACK_MS);
        let stdout_bytes = join_drain_bounded(stdout, drain_bound);
        let stderr_bytes = join_drain_bounded(stderr, drain_bound);
        Ok(match ending {
            Ending::Exited(status) => ScriptOutcome::Exited(std::process::Output {
                status,
                stdout: stdout_bytes,
                stderr: stderr_bytes,
            }),
            Ending::Timeout => ScriptOutcome::TimedOut,
            Ending::Cancelled => ScriptOutcome::Cancelled,
        })
    }

    fn run_scripted_turn(&self, request: &tc::TurnRequest) -> Result<tc::TurnResult, WeftonError> {
        let (binary, script) = self.verified_paths()?;
        let start = std::time::Instant::now();
        let cap_at = start + std::time::Duration::from_millis(TEST_STUB_TURN_TIMEOUT_MS);
        let deadline_at = request.deadline.expires_at.min(cap_at);
        if deadline_at <= start {
            return Err(refused(
                ErrorCode::PluginNotReady,
                "the test runtime did not answer in time",
                "test_stub_timeout",
            ));
        }
        {
            let mut active = self
                .active
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if active.is_some() {
                return Err(refused(
                    ErrorCode::Conflict,
                    "a test runtime turn is already in progress",
                    "test_stub_turn_in_progress",
                ));
            }
            *active = Some(ActiveTurn {
                turn_id: request.turn_id.clone(),
                session_id: request.runtime_session_id.clone(),
                cancelled: false,
            });
        }
        let outcome = self.wait_for_scripted_child(&binary, &script, deadline_at, &request.turn_id);
        self.clear_active(&request.turn_id);
        let output = match outcome? {
            ScriptOutcome::Exited(output) => output,
            ScriptOutcome::TimedOut => {
                return Err(refused(
                    ErrorCode::PluginNotReady,
                    "the test runtime did not answer in time",
                    "test_stub_timeout",
                ));
            }
            ScriptOutcome::Cancelled => {
                return Err(refused(
                    ErrorCode::PluginNotReady,
                    "the test runtime turn was cancelled",
                    "test_stub_cancelled",
                ));
            }
        };
        if !output.status.success() {
            return Err(refused(
                ErrorCode::PluginNotReady,
                "the test runtime stopped without a verdict",
                "test_stub_no_verdict",
            ));
        }
        let reply = String::from_utf8_lossy(&output.stdout).into_owned();
        Ok(tc::TurnResult {
            failure_class: None,
            failure_detail: None,
            failure_retry_after_ms: None,
            quota_windows: Vec::new(),
            refusals: Vec::new(),
            ok: true,
            status: tc::TurnStatus::Completed,
            reply: Some(reply.clone()),
            reason: None,
            turn_id: request.turn_id.clone(),
            runtime_session_id: request.runtime_session_id.clone(),
            request_message_ids: vec![request.message_id.clone()],
            addressed_message_ids: vec![request.message_id.clone()],
            duration_ms: 0,
            exit_code: Some(0),
            os_error_code: None,
            cleanup: tc::CleanupStatus::VerifiedStopped,
            usage: None,
        })
    }
}

impl TransportPort for TestStubTransport {
    fn runtime_id(&self) -> Option<&str> {
        Some(TEST_STUB_RUNTIME_ID)
    }

    fn open_runtime(&self, request: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        if request.runtime_id != TEST_STUB_RUNTIME_ID {
            return Err(refused(
                ErrorCode::NotFound,
                "runtime transport cannot be selected",
                "runtime_transport_missing",
            ));
        }
        let _ = self.verified_paths()?;
        // Unique per work session: the binding store maps work sessions to
        // runtime sessions 1:1, so retries and parallel seats must not
        // share one id.
        if request.scope.session_id.is_empty() {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            Ok(format!(
                "test-stub-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ))
        } else {
            Ok(format!("test-stub-{}", request.scope.session_id))
        }
    }

    fn send_turn(
        &self,
        request: &tc::TurnRequest,
        on_event: &mut dyn FnMut(tc::TurnEvent),
    ) -> Result<tc::TurnResult, WeftonError> {
        let result = self.run_scripted_turn(request)?;
        on_event(tc::TurnEvent {
            turn_id: request.turn_id.clone(),
            runtime_session_id: request.runtime_session_id.clone(),
            request_message_ids: vec![request.message_id.clone()],
            observed_at: std::time::UNIX_EPOCH,
            event: tc::TurnEventKind::Completed {
                reply: result.reply.clone().unwrap_or_default(),
            },
        });
        Ok(result)
    }

    fn send_turn_with_acceptance(
        &self,
        request: &tc::TurnRequest,
        on_accept: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
        on_event: &mut dyn FnMut(tc::TurnEvent),
    ) -> Result<tc::TurnResult, WeftonError> {
        on_accept(&request.runtime_session_id)?;
        self.send_turn(request, on_event)
    }

    fn steer(
        &self,
        _: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, WeftonError> {
        Err(refused(
            ErrorCode::Unsupported,
            "the test runtime does not steer",
            "test_stub_unsupported",
        ))
    }

    fn interrupt(&self, request: &tc::CancellationRequest) -> Result<tc::TurnResult, WeftonError> {
        let active = {
            let mut guard = self
                .active
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match guard.as_mut() {
                Some(turn) if turn.turn_id == request.turn_id => {
                    turn.cancelled = true;
                    turn.clone()
                }
                _ => {
                    return Err(refused(
                        ErrorCode::NotFound,
                        "unknown active turn",
                        "test_stub_unknown_turn",
                    ));
                }
            }
        };

        let now = std::time::Instant::now();
        let end = request
            .deadline
            .expires_at
            .min(now + request.deadline.cleanup_budget);
        let tick = std::time::Duration::from_millis(TEST_STUB_POLL_MS);
        let cancelled = |cleanup: tc::CleanupStatus, reason: &str| tc::TurnResult {
            failure_class: None,
            failure_detail: None,
            failure_retry_after_ms: None,
            quota_windows: Vec::new(),
            refusals: Vec::new(),
            ok: false,
            status: tc::TurnStatus::Cancelled,
            reply: None,
            reason: Some(reason.into()),
            turn_id: request.turn_id.clone(),
            runtime_session_id: active.session_id.clone(),
            request_message_ids: vec![],
            addressed_message_ids: vec![],
            duration_ms: 0,
            exit_code: None,
            os_error_code: None,
            cleanup,
            usage: None,
        };
        loop {
            let cleared = self
                .active
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .as_ref()
                .is_none_or(|turn| turn.turn_id != request.turn_id);
            if cleared {
                return Ok(cancelled(
                    tc::CleanupStatus::VerifiedStopped,
                    "test_stub_cancelled",
                ));
            }
            if std::time::Instant::now() >= end {
                return Ok(cancelled(
                    tc::CleanupStatus::CleanupUnconfirmed,
                    "cleanup_unconfirmed",
                ));
            }
            std::thread::sleep(tick);
        }
    }

    fn resume_runtime(
        &self,
        _runtime_session_id: &str,
        request: &RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        self.open_runtime(request)
    }

    fn drain(&self, request: &tc::CloseRequest) -> tc::CloseResult {
        tc::CloseResult {
            runtime_session_id: request.runtime_session_id.clone(),
            cleanup: tc::CleanupStatus::VerifiedStopped,
            reason: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_rpc::{
        NativeRpcAdmissionInputs, NativeRpcEvidenceContext, NativeRpcProtocolProfile,
        NativeRpcSessionConfig, ThreadSandbox, reviewed_codex_identity, reviewed_codex_registry,
        validate_native_rpc_config,
    };

    fn codex_config_with_hash(hash: &str) -> (NativeRpcSessionConfig, NativeRpcAdmissionInputs) {
        let reviewed = reviewed_codex_identity();
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_secs(10);
        let expires = now + std::time::Duration::from_secs(10);
        let context = NativeRpcEvidenceContext::Full(
            wefton_contracts::usage_records::RuntimeProbeContextInput {
                runtime: "openai.codex".into(),
                version_hash: reviewed.binary_hash.into(),
                manifest_revision: "revision".into(),
                mode: "app-server".into(),
                protocol_version: None,
                os: "fixture".into(),
                arch: "fixture".into(),
                isolation_profile: "fixture".into(),
                auth_principal: "fixture".into(),
                model: None,
                effort: None,
            },
        );
        let mut methods = crate::xport_native_rpc::default_native_methods();
        methods.initialized = Some("initialized".into());
        methods.interrupt = Some("turn/interrupt".into());
        let profile = NativeRpcProtocolProfile {
            runtime_id: "openai.codex".into(),
            candidate_id: "fixture".into(),
            protocol_id: "openai.codex.app-server.v2".into(),
            runtime_version: "0.180.0".into(),
            binary_hash: hash.into(),
            schema_hash: crate::session_rpc::CODEC_SCHEMA_HASH.into(),
            manifest_revision: "revision".into(),
            evidence_context: context.clone(),
            evidence_ref: "evidence".into(),
            evidence_expires_at: expires,
            required_capabilities: Vec::new(),
        };
        let config = NativeRpcSessionConfig {
            profile,
            command: "codex".into(),
            argv: vec!["app-server".into()],
            cwd: std::path::PathBuf::from("/fixture"),
            env: std::collections::BTreeMap::new(),
            methods: methods.clone(),
            model: None,
            sandbox: ThreadSandbox::ReadOnly,
            approval_policy: "never".into(),
            ephemeral: false,
            effort: None,
            instructions: None,
            thread_overrides: None,
            resume_session_id: None,
            admitted: reviewed,
        };
        let admission = NativeRpcAdmissionInputs {
            now,
            caller_context: context,
            binary_hash: reviewed_codex_identity().binary_hash.into(),
            schema_hash: crate::session_rpc::CODEC_SCHEMA_HASH.into(),
        };
        (config, admission)
    }

    #[test]
    fn unknown_hash_is_refused_with_the_reviewed_identity_mismatch() {
        let (config, admission) = codex_config_with_hash(&"ab".repeat(32));
        let registry = reviewed_codex_registry(&config.methods, &config.admitted);
        let error = validate_native_rpc_config(&config, &admission, &registry).unwrap_err();
        assert_eq!(error.code, ErrorCode::Incompatible);
        assert_eq!(error.message, "Native RPC protocol identity mismatch");
    }

    struct RemoveOnDrop(std::path::PathBuf);

    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn marker_gate_rejects_files_without_the_marker() {
        let dir = std::env::temp_dir().join("wefton-test-stub-unit");
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = RemoveOnDrop(dir.clone());
        let plain = dir.join("plain");
        std::fs::write(&plain, b"#!/bin/sh\necho hi\n").unwrap();
        assert!(!is_test_stub_binary(&plain));
        let marked = dir.join("marked");
        let mut bytes = b"#!/bin/sh\n".to_vec();
        bytes.extend_from_slice(TEST_STUB_MARKER.as_bytes());
        bytes.extend_from_slice(b"\n");
        std::fs::write(&marked, &bytes).unwrap();
        assert!(is_test_stub_binary(&marked));
        assert!(!is_test_stub_binary(&dir.join("missing")));
    }

    #[cfg(unix)]
    fn write_marker_script(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n# {TEST_STUB_MARKER}\n{body}")).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    fn turn_request_with_deadline(turn_id: &str, deadline: tc::TurnDeadline) -> tc::TurnRequest {
        tc::TurnRequest {
            effort: None,
            project_id: "p".into(),
            agent_id: "a".into(),
            message_id: "m".into(),
            turn_id: turn_id.into(),
            runtime_session_id: "s".into(),
            context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue,
            text: "hello".into(),
            prompt_member_ids: vec!["m".into()],
            timeouts: tc::default_turn_timeouts(),
            deadline,
            cancellation_ref: "test-cancel-ref".into(),
        }
    }

    #[cfg(unix)]
    #[test]
    fn stalled_scripted_child_times_out_and_is_reaped() {
        let dir =
            std::env::temp_dir().join(format!("wefton-test-stub-timeout-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pid_file = dir.join("child.pid");
        std::fs::remove_file(&pid_file).ok();

        let binary = write_marker_script(
            &dir,
            "stall.sh",
            &format!("echo $$ > '{}'\nexec sleep 3600\n", pid_file.display()),
        );
        let script = dir.join("script.json");
        std::fs::write(&script, r#"{"text":"never","exit_code":0,"delay_ms":0}"#).unwrap();
        let transport = TestStubTransport::new(binary, script);
        let deadline_secs = 2u64;
        let wait = std::time::Duration::from_secs(deadline_secs);
        let request = turn_request_with_deadline(
            "timeout-turn",
            tc::TurnDeadline {
                expires_at: std::time::Instant::now() + wait,
                cleanup_budget: std::time::Duration::from_secs(1),
            },
        );
        let start = std::time::Instant::now();
        let mut events = Vec::new();
        let error = transport
            .send_turn(&request, &mut |event| events.push(event))
            .expect_err("a stalled child must time out");
        let elapsed = start.elapsed();
        assert_eq!(error.code, ErrorCode::PluginNotReady);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("test_stub_timeout".into()))
        );
        assert!(
            elapsed < std::time::Duration::from_secs(60),
            "timed out after {elapsed:?}, past the generous bound"
        );
        assert!(events.is_empty(), "a timed-out turn emits no event");
        let pid_text = std::fs::read_to_string(&pid_file).expect("the child records its pid");
        let pid: i32 = pid_text.trim().parse().expect("pid parses");
        assert!(pid > 1);
        let gone = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("kill -0 {pid}"))
            .output()
            .expect("sh runs kill");
        assert!(
            !gone.status.success(),
            "child pid {pid} still alive after reap"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn group_timeout_kills_descendants_holding_pipes() {
        wefton_process::test_guard::init_marker();
        struct SetsidReap;
        impl Drop for SetsidReap {
            fn drop(&mut self) {
                wefton_process::test_guard::kill_marked_with_env("WEFTON_P0_TAG=group-sleep");
            }
        }
        let _setsid_reap = SetsidReap;
        let dir =
            std::env::temp_dir().join(format!("wefton-test-stub-group-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pid_file = dir.join("child.pid");
        std::fs::remove_file(&pid_file).ok();
        let binary = write_marker_script(
            &dir,
            "group.sh",
            &format!(
                "echo $$ > '{}'\nsleep 3600 & setsid env WEFTON_P0_TAG=group-sleep sleep 3600 & wait\n",
                pid_file.display()
            ),
        );
        let script = dir.join("script.json");
        std::fs::write(&script, r#"{"text":"never","exit_code":0,"delay_ms":0}"#).unwrap();
        let transport = TestStubTransport::new(binary, script);
        let deadline_secs = 2u64;
        let wait = std::time::Duration::from_secs(deadline_secs);
        let request = turn_request_with_deadline(
            "group-timeout-turn",
            tc::TurnDeadline {
                expires_at: std::time::Instant::now() + wait,
                cleanup_budget: std::time::Duration::from_secs(1),
            },
        );
        let start = std::time::Instant::now();
        let mut events = Vec::new();
        let error = transport
            .send_turn(&request, &mut |event| events.push(event))
            .expect_err("a group holding its pipes must time out");
        let elapsed = start.elapsed();
        assert_eq!(error.code, ErrorCode::PluginNotReady);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("test_stub_timeout".into()))
        );
        assert!(
            elapsed < std::time::Duration::from_secs(60),
            "timed out after {elapsed:?}, past the generous bound"
        );
        assert!(events.is_empty(), "a timed-out turn emits no event");

        let pid_text = std::fs::read_to_string(&pid_file).expect("the child records its pid");
        let pgid: i32 = pid_text.trim().parse().expect("pgid parses");
        assert!(pgid > 1);
        let gone = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("kill -0 -{pgid}"))
            .output()
            .expect("sh runs kill");
        assert!(
            !gone.status.success(),
            "group {pgid} still has members after reap"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn answering_scripted_child_settles_reply() {
        let dir =
            std::env::temp_dir().join(format!("wefton-test-stub-reply-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let binary = write_marker_script(&dir, "reply.sh", "printf 'stub reply ok'\n");
        let script = dir.join("script.json");
        std::fs::write(
            &script,
            r#"{"text":"stub reply ok","exit_code":0,"delay_ms":0}"#,
        )
        .unwrap();
        let transport = TestStubTransport::new(binary, script);
        let request = turn_request_with_deadline(
            "reply-turn",
            tc::TurnDeadline {
                expires_at: std::time::Instant::now() + std::time::Duration::from_secs(30),
                cleanup_budget: std::time::Duration::from_secs(1),
            },
        );
        let mut events = Vec::new();
        let result = transport
            .send_turn(&request, &mut |event| events.push(event))
            .expect("an answering child must settle");
        assert_eq!(result.reply.as_deref(), Some("stub reply ok"));
        assert_eq!(result.turn_id, "reply-turn");
        assert_eq!(events.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn zzz_p0_zero_children() {
        wefton_process::test_guard::assert_no_leftover_children();
    }
}
