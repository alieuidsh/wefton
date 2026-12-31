#![allow(dead_code)]
use std::{
    io::{self, Read},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use wefton_contracts::{
    launch_scope::LaunchScope, platform_policy_records::*, platform_records::*,
    platform_tree_records::*, turn_contract::*,
};
use wefton_execution_ports::{process::*, transport::*};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
pub const SUCCESS: &str = "{\"type\":\"text\",\"data\":\"Hello, \"}\n{\"type\":\"text\",\"data\":\"world!\"}\n{\"type\":\"end\"}\n";
pub fn context() -> (
    tempfile::TempDir,
    wefton_feature_ports::commands::GlobalContext,
) {
    let dir = tempfile::Builder::new()
        .prefix("grok data 測試 ")
        .tempdir()
        .unwrap();
    std::fs::write(dir.path().join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    println!(
        "Grok data directory / Grok 資料目錄: {}",
        dir.path().display()
    );
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: dir.path().into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    (dir, context)
}
pub fn future(ms: u64) -> TurnDeadline {
    TurnDeadline {
        expires_at: Instant::now() + Duration::from_millis(ms),
        cleanup_budget: Duration::from_secs(5),
    }
}
#[rustfmt::skip]
fn scope() -> PlatformScope { PlatformScope { os: "linux".to_string(), user_identity: "user-fixture".to_string(), data_dir_identity: "data-fixture".to_string(), project_id: Some("project-fixture".to_string()), } }

#[rustfmt::skip]
fn deadline(operation_id: &str) -> PlatformDeadline { PlatformDeadline { operation_id: operation_id.to_string(), phase: "fixture".to_string(), remaining_ms: 10_000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed, } }

#[rustfmt::skip]
fn work() -> WorkIdentity { WorkIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), project_id: "project-fixture".to_string(), agent_id: "agent-fixture".to_string(), run_id: "run-fixture".to_string(), session_id: "session-fixture".to_string(), turn_id: None, attempt_id: "attempt-spawn-1".to_string(), request_message_ids: Vec::new(), task_ids: Vec::new(), runtime_id: "xai.grok".to_string(), mode: "one-shot".to_string(), context_identity_ref: "context-fixture".to_string(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None, } }

#[rustfmt::skip]
fn version() -> LaunchVersionIdentity { LaunchVersionIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), runtime_id: "xai.grok".to_string(), mode: "one-shot".to_string(), install_id: "install-fixture".to_string(), selected_version: "0.0.0-fixture".to_string(), artifact_identity: "artifact-fixture".to_string(), canonical_executable_identity: "executable-fixture".to_string(), asset_identities: Vec::new(), verification_record_ref: "verification-fixture".to_string(), capability_record_ref: "capability-fixture".to_string(), active_generation: 1, known_good_ref: None, provenance_ref: "provenance-fixture".to_string(), integrity_evidence: IntegrityEvidence::NotPublished, } }

#[rustfmt::skip]
fn lease() -> InstallationLease { InstallationLease { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), lease_id: "lease-fixture".to_string(), runtime_id: "xai.grok".to_string(), install_id: "install-fixture".to_string(), version_identity_ref: "version-ref-fixture".to_string(), purpose: LeasePurpose::RunUse, owner_identity: "owner-fixture".to_string(), owner_epoch: 1, fencing_revision: 1, expires_at_utc: std::time::SystemTime::UNIX_EPOCH, operation_id: "op-lease-fixture".to_string(), } }

#[rustfmt::skip]
fn policy(approved_root_identities: Vec<String>) -> EffectivePolicy { EffectivePolicy { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), actor_ref: "actor-fixture".to_string(), authorization_revision: 1, policy_revision: 1, role: "worker".to_string(), work_access: "ro".to_string(), approved_root_identities, reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity: "state-fixture".to_string(), version_evidence: None, sign_in_store_access_ref: "sign-in-fixture".to_string(), install_identity: "install-fixture".to_string(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode: NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None, }, effective_limits: std::collections::BTreeMap::new(), stop_intent_revision: 0, } }

#[rustfmt::skip]
fn spawn_request(approved_root_identities: Vec<String>) -> BackendSpawnRequest { BackendSpawnRequest { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), work: work(), parent_tree: None, version: version(), lease: lease(), policy: policy(approved_root_identities), profile_ref: "profile-fixture".to_string(), runtime_id: "xai.grok".to_string(), mode: "one-shot".to_string(), argv_template_ref: "argv-fixture".to_string(), transient_input_ref: "input-fixture".to_string(), deadline: deadline("op-spawn-1"), cancel_ref: "cancel-fixture".to_string(), account_login_ref: None, model: None, effort: None, session_id: None, compact: false, } }

#[rustfmt::skip]
fn owned_tree() -> ProcessTreeIdentity { ProcessTreeIdentity { interface_revision: "r".into(), schema_version: 1, request_id: "q".into(), scope: scope(), reason_code: "test".into(), tree_id: "tree".into(), work_identity_ref: "w".into(), owner_epoch: 1, boot_identity: "boot".into(), root_pid: 42, root_start_identity: "start".into(), supervision_ref: "scope".into(), supervision_mechanism: SupervisionMechanism::ProcessGroup, assignment_status: AssignmentStatus::NotApplicable, mechanism_evidence_ref: "proof".into(), lifecycle_claim_ref: "claim".into(), backend_invocation_id: "invocation".into(), launch_version_ref: "v".into(), created_at: std::time::UNIX_EPOCH, last_verified_at: std::time::UNIX_EPOCH } }
#[rustfmt::skip]
fn started() -> StartedTree { StartedTree { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req-spawn-1".into(), scope: scope(), reason_code: "reason-spawn-1".into(), work: work(), tree: owned_tree(), selected_version: version(), effective_policy_revision: 1, stdio_refs: vec!["a".into(), "b".into(), "c".into()], spawn_control_ref: None, spawn_control_availability: SpawnControlAvailability::Unavailable, started_at: std::time::UNIX_EPOCH } }

pub fn opening(process: Option<Arc<dyn ProcessPort>>, write: bool) -> RuntimeOpenRequest {
    let mode = if write {
        RuntimeWriteAccess::Write
    } else {
        RuntimeWriteAccess::Read
    };
    let mut record = spawn_request(vec![]);
    record.policy.work_access = if write { "rw" } else { "ro" }.into();
    let backend = Arc::new(wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend);
    let binding = match process {
        Some(process) => RetainedRuntimeBinding::new_scoped(backend, record, started(), process),
        None => RetainedRuntimeBinding::new(backend, record, started()),
    };
    RuntimeOpenRequest {
        account_login_ref: None,
        retained_backend: Some(binding),
        prepared_windows_muse: None,
        scope: LaunchScope {
            project_id: "project-fixture".into(),
            agent_id: "agent-fixture".into(),
            session_id: "session-fixture".into(),
            mode: mode.clone(),
        },
        runtime_id: "xai.grok".into(),
        mode: "one-shot".into(),
        plugin_version: "fixture".into(),
        model: None,
        effort: None,
        write_access: mode,
        cwd: "/host/work".into(),
        deadline: future(10000),
        cancellation_ref: "cancel".into(),
        session_id: None,
        compact: false,
    }
}
pub fn turn(id: &str) -> TurnRequest {
    TurnRequest {
        effort: None,
        project_id: "project-fixture".into(),
        agent_id: "agent-fixture".into(),
        message_id: "message".into(),
        turn_id: "turn".into(),
        runtime_session_id: id.into(),
        context_policy: wefton_contracts::proto_vocab::ContextPolicy::Fresh,
        text: "hello".into(),
        prompt_member_ids: vec!["message".into()],
        timeouts: default_turn_timeouts(),
        deadline: future(3000),
        cancellation_ref: "cancel".into(),
    }
}
pub fn close(id: &str) -> CloseRequest {
    CloseRequest {
        runtime_session_id: id.into(),
        mode: TreeCloseMode::Drain,
        deadline: future(5000),
    }
}
pub fn cancel() -> CancellationRequest {
    CancellationRequest {
        caller: None,
        turn_id: "turn".into(),
        revision: 1,
        reason: CancellationReason {
            reason: "interrupt".into(),
        },
        deadline: future(5000),
    }
}
pub fn boundary_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "boundary error / 程序邊界錯誤".into(),
        details: [("code".into(), JsonValue::String("E2BIG".into()))].into(),
    }
}

#[derive(Default)]
pub struct Gate {
    state: Mutex<(bool, bool)>,
    changed: Condvar,
}
impl Gate {
    pub fn enter(&self) {
        let mut state = self.state.lock().unwrap();
        state.0 = true;
        self.changed.notify_all();
        while !state.1 {
            let (next, timeout) = self
                .changed
                .wait_timeout(state, Duration::from_secs(5))
                .unwrap();
            state = next;
            if timeout.timed_out() {
                break;
            }
        }
    }
    pub fn observe(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        state.0 = true;
        self.changed.notify_all();
        state.1
    }
    pub fn wait(&self) {
        let state = self.state.lock().unwrap();
        let (state, _) = self
            .changed
            .wait_timeout_while(state, Duration::from_secs(5), |s| !s.0)
            .unwrap();
        assert!(state.0, "boundary reached / 已到程序邊界");
    }
    pub fn release(&self) {
        self.state.lock().unwrap().1 = true;
        self.changed.notify_all();
    }
}
#[derive(Clone, Copy)]
pub enum Launch {
    Started,
    Refused,
    Uncertain(Option<u32>),
}
#[derive(Clone, Copy)]
pub enum Exit {
    Code(i32),
    Crash,
    Pending,
    Error,
}
#[derive(Clone, Copy)]
pub enum Close {
    Dead,
    Gone,
    Unknown,
    Error,
    Expired,
}
#[derive(Clone, Copy)]
pub enum Stream {
    Text,
    Blocked,
    Error,
    Oversized,
}
pub struct Boundary {
    pub requests: Mutex<Vec<ProcessSpawnRequest>>,
    pub closes: Mutex<Vec<TreeCloseRequest>>,
    pub waits: AtomicUsize,
    pub cancelled: AtomicBool,
    pub closed: Arc<AtomicBool>,
    pub launch: Launch,
    pub exit: Exit,
    pub close: Close,
    pub stdout: String,
    pub stderr: String,
    pub out_stream: Stream,
    pub err_stream: Stream,
    pub launch_gate: Option<Arc<Gate>>,
    pub exit_gate: Option<Arc<Gate>>,
    pub close_gate: Option<Arc<Gate>>,
    pub delegate: Option<Arc<dyn ProcessPort>>,
    pub read_gate: Option<Arc<Gate>>,
}
impl Default for Boundary {
    fn default() -> Self {
        Self {
            requests: Mutex::new(vec![]),
            closes: Mutex::new(vec![]),
            waits: AtomicUsize::new(0),
            cancelled: AtomicBool::new(false),
            closed: Arc::new(AtomicBool::new(false)),
            launch: Launch::Started,
            exit: Exit::Code(0),
            close: Close::Dead,
            stdout: SUCCESS.into(),
            stderr: String::new(),
            out_stream: Stream::Text,
            err_stream: Stream::Text,
            launch_gate: None,
            exit_gate: None,
            close_gate: None,
            delegate: None,
            read_gate: None,
        }
    }
}
impl Boundary {
    pub fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
    pub fn reader(&self, mode: Stream, text: &str) -> Box<dyn Read + Send> {
        match mode {
            Stream::Text => Box::new(io::Cursor::new(text.as_bytes().to_vec())),
            _ => Box::new(InjectedRead {
                mode,
                closed: self.closed.clone(),
                remaining: 17 * 1024 * 1024,
                gate: self.read_gate.clone(),
            }),
        }
    }
}
struct InjectedRead {
    mode: Stream,
    closed: Arc<AtomicBool>,
    remaining: usize,
    gate: Option<Arc<Gate>>,
}
impl Read for InjectedRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(gate) = self.gate.take() {
            gate.enter();
        }
        match self.mode {
            Stream::Error => Err(io::Error::other("injected read failure / 注入讀取失敗")),
            Stream::Blocked => {
                while !self.closed.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok(0)
            }
            Stream::Oversized => {
                let n = buf.len().min(self.remaining);
                buf[..n].fill(b'x');
                self.remaining -= n;
                Ok(n)
            }
            Stream::Text => Ok(0),
        }
    }
}
impl ProcessPort for Boundary {
    fn spawn(&self, r: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.spawn_owned(r).into_result()
    }
    fn spawn_owned(&self, r: &ProcessSpawnRequest) -> SpawnOutcome {
        self.requests.lock().unwrap().push(r.clone());
        if let Some(gate) = &self.launch_gate {
            gate.enter();
        }
        if let Some(inner) = &self.delegate {
            return inner.spawn_owned(r);
        }
        match self.launch {
            Launch::Refused => SpawnOutcome::Refused(boundary_error()),
            Launch::Uncertain(root_pid) => SpawnOutcome::Uncertain {
                token: SpawnReconcileToken("grok-spawn-token".into()),
                root_pid,
            },
            Launch::Started => SpawnOutcome::Started(ChildHandle {
                tree: owned_tree(),
                stdin: Box::new(io::sink()),
                stdout: self.reader(self.out_stream, &self.stdout),
                stderr: self.reader(self.err_stream, &self.stderr),
            }),
        }
    }
    fn wait_exit(
        &self,
        t: &ProcessTreeIdentity,
        d: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        self.waits.fetch_add(1, Ordering::SeqCst);
        if let Some(gate) = &self.exit_gate
            && !gate.observe()
        {
            std::thread::sleep(Duration::from_millis(d.remaining_ms.min(5)));
            return Ok(None);
        }
        if let Some(inner) = &self.delegate {
            return inner.wait_exit(t, d);
        }
        match self.exit {
            Exit::Code(code) => Ok(Some(ChildExit {
                exit_code: Some(code),
                signal: None,
            })),
            Exit::Crash => Ok(Some(ChildExit {
                exit_code: None,
                signal: Some("SIGKILL".into()),
            })),
            Exit::Pending => Ok(None),
            Exit::Error => Err(boundary_error()),
        }
    }
    fn close_tree(&self, r: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        self.closes.lock().unwrap().push(r.clone());
        if let Some(gate) = &self.close_gate {
            gate.enter();
        }
        self.closed.store(true, Ordering::SeqCst);
        if let Some(inner) = &self.delegate {
            return inner.close_tree(r);
        }
        if matches!(self.close, Close::Expired) {
            let mut error = boundary_error();
            error.details.insert(
                "reason".into(),
                JsonValue::String("close_deadline_expired".into()),
            );
            return Err(error);
        }
        if matches!(self.close, Close::Error) {
            return Err(boundary_error());
        }
        Ok(TreeCloseResult {
            interface_revision: r.interface_revision.clone(),
            schema_version: r.schema_version,
            request_id: r.request_id.clone(),
            scope: r.scope.clone(),
            reason_code: r.reason_code.clone(),
            status: match self.close {
                Close::Dead => TreeCloseStatus::VerifiedDead,
                Close::Gone => TreeCloseStatus::AlreadyGone,
                _ => TreeCloseStatus::CleanupUnconfirmed,
            },
            tree_id: r.tree.tree_id.clone(),
            verified_scopes: vec![],
            unconfirmed_scopes: vec![],
            exit_code: None,
            signal: None,
            pending_operation_id: None,
        })
    }
    fn cancellation_requested(&self, _: &str) -> Result<bool, WeftonError> {
        Ok(self.cancelled.load(Ordering::SeqCst))
    }
    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(boundary_error())
    }
    fn check_fresh_identity(
        &self,
        _: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(boundary_error())
    }
    fn sample_activity(
        &self,
        _: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(boundary_error())
    }
}
