use super::super::native_runtime_router::{NativeRpcRouter, TransportMaker};
use super::*;
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};
use wefton_contracts::{
    launch_scope::LaunchScope,
    platform_policy_records::*,
    platform_records::*,
    platform_tree_records::*,
    proto_vocab::ContextPolicy,
    steer::{SteerOutcome, SteerRequest, SteerStatus},
    turn_contract::{
        CancellationReason, CancellationRequest, CleanupStatus, CloseRequest, CloseResult,
        TurnDeadline, TurnEvent, TurnRequest, TurnResult, TurnStatus, TurnTimeouts,
    },
};
use wefton_execution_ports::transport::{
    RetainedRuntimeBinding, RuntimeOpenRequest, RuntimeWriteAccess, TransportPort,
};
use wefton_execution_ports::{
    isolation_backend::{BoundedExecResult, IsolationBackend, NetworkApplyResult},
    process::ChildHandle,
};

#[rustfmt::skip]
fn scope() -> PlatformScope { PlatformScope { os: "linux".to_string(), user_identity: "user-fixture".to_string(), data_dir_identity: "data-fixture".to_string(), project_id: Some("project-fixture".to_string()), } }

#[rustfmt::skip]
fn deadline(operation_id: &str) -> PlatformDeadline { PlatformDeadline { operation_id: operation_id.to_string(), phase: "fixture".to_string(), remaining_ms: 10_000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed, } }

#[rustfmt::skip]
fn work() -> WorkIdentity { WorkIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), project_id: "project-fixture".to_string(), agent_id: "agent-fixture".to_string(), run_id: "run-fixture".to_string(), session_id: "session-fixture".to_string(), turn_id: None, attempt_id: "attempt-spawn-1".to_string(), request_message_ids: Vec::new(), task_ids: Vec::new(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), context_identity_ref: "context-fixture".to_string(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None, } }

#[rustfmt::skip]
fn version() -> LaunchVersionIdentity { LaunchVersionIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), install_id: "install-fixture".to_string(), selected_version: "0.0.0-fixture".to_string(), artifact_identity: "artifact-fixture".to_string(), canonical_executable_identity: "executable-fixture".to_string(), asset_identities: Vec::new(), verification_record_ref: "verification-fixture".to_string(), capability_record_ref: "capability-fixture".to_string(), active_generation: 1, known_good_ref: None, provenance_ref: "provenance-fixture".to_string(), integrity_evidence: IntegrityEvidence::NotPublished, } }

#[rustfmt::skip]
fn lease() -> InstallationLease { InstallationLease { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), lease_id: "lease-fixture".to_string(), runtime_id: "openai.codex".to_string(), install_id: "install-fixture".to_string(), version_identity_ref: "version-ref-fixture".to_string(), purpose: LeasePurpose::RunUse, owner_identity: "owner-fixture".to_string(), owner_epoch: 1, fencing_revision: 1, expires_at_utc: std::time::SystemTime::UNIX_EPOCH, operation_id: "op-lease-fixture".to_string(), } }

#[rustfmt::skip]
fn policy(approved_root_identities: Vec<String>) -> EffectivePolicy { EffectivePolicy { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), actor_ref: "actor-fixture".to_string(), authorization_revision: 1, policy_revision: 1, role: "worker".to_string(), work_access: "ro".to_string(), approved_root_identities, reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity: "state-fixture".to_string(), version_evidence: None, sign_in_store_access_ref: "sign-in-fixture".to_string(), install_identity: "install-fixture".to_string(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode: NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None, }, effective_limits: std::collections::BTreeMap::new(), stop_intent_revision: 0, } }

#[rustfmt::skip]
fn spawn_request(approved_root_identities: Vec<String>) -> BackendSpawnRequest { BackendSpawnRequest { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), work: work(), parent_tree: None, version: version(), lease: lease(), policy: policy(approved_root_identities), profile_ref: "profile-fixture".to_string(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), argv_template_ref: "argv-fixture".to_string(), transient_input_ref: "input-fixture".to_string(), deadline: deadline("op-spawn-1"), cancel_ref: "cancel-fixture".to_string(), account_login_ref: None, model: None, effort: None, session_id: None, compact: false, } }

#[rustfmt::skip]
fn owned_tree() -> ProcessTreeIdentity { ProcessTreeIdentity { interface_revision: "r".into(), schema_version: 1, request_id: "q".into(), scope: scope(), reason_code: "test".into(), tree_id: "tree".into(), work_identity_ref: "w".into(), owner_epoch: 1, boot_identity: "boot".into(), root_pid: 42, root_start_identity: "start".into(), supervision_ref: "scope".into(), supervision_mechanism: SupervisionMechanism::ProcessGroup, assignment_status: AssignmentStatus::NotApplicable, mechanism_evidence_ref: "proof".into(), lifecycle_claim_ref: "claim".into(), backend_invocation_id: "invocation".into(), launch_version_ref: "v".into(), created_at: std::time::UNIX_EPOCH, last_verified_at: std::time::UNIX_EPOCH } }
#[rustfmt::skip]
fn started() -> StartedTree { StartedTree { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: "req-spawn-1".into(), scope: scope(), reason_code: "reason-spawn-1".into(), work: work(), tree: owned_tree(), selected_version: version(), effective_policy_revision: 1, stdio_refs: vec!["a".into(), "b".into(), "c".into()], spawn_control_ref: None, spawn_control_availability: SpawnControlAvailability::Unavailable, started_at: std::time::UNIX_EPOCH } }

fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "fixture".into(),
        details: Default::default(),
    }
}
struct Backend;
#[rustfmt::skip]
impl IsolationBackend for Backend {
    fn engine_command(&self, _: &[String], _: std::time::Duration) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> { Err(unavailable()) }
    fn probe(&self, _: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> { Err(unavailable()) }
    fn spawn(&self, _: &BackendSpawnRequest) -> BackendLaunchResult { unreachable!() }
    fn network_apply(&self, _: &NetworkApplyRequest) -> Result<NetworkApplyResult, WeftonError> { Err(unavailable()) }
    fn exec_bounded(&self, _: &BoundedExecRequest) -> Result<BoundedExecResult, WeftonError> { Err(unavailable()) }
}
#[rustfmt::skip]
impl RetainedBackend for Backend {
    fn stop(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity) -> Result<(), WeftonError> { Ok(()) }
    fn take_stdio(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity, _: &[String]) -> Result<ChildHandle, WeftonError> { Err(unavailable()) }
    fn close(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity) -> Result<(), WeftonError> { Ok(()) }
}

fn launch_scope(agent: &str) -> LaunchScope {
    LaunchScope {
        project_id: "project-fixture".into(),
        agent_id: agent.into(),
        session_id: "session-fixture".into(),
        mode: RuntimeWriteAccess::Read,
    }
}
fn deadline_5s() -> TurnDeadline {
    TurnDeadline {
        expires_at: std::time::Instant::now() + std::time::Duration::from_secs(60),
        cleanup_budget: std::time::Duration::from_secs(1),
    }
}
fn binding(agent: &str) -> RetainedRuntimeBinding {
    let mut request = spawn_request(Vec::new());
    request.work.agent_id = agent.into();
    RetainedRuntimeBinding::new(Arc::new(Backend), request, started())
}
fn open_request(agent: &str, retained: bool) -> RuntimeOpenRequest {
    RuntimeOpenRequest {
        account_login_ref: None,
        retained_backend: retained.then(|| binding(agent)),
        prepared_windows_muse: None,
        scope: launch_scope(agent),
        runtime_id: "openai.codex".into(),
        mode: "app-server".into(),
        plugin_version: "v".into(),
        model: None,
        effort: None,
        write_access: RuntimeWriteAccess::Read,
        cwd: "/host/worktree".into(),
        deadline: deadline_5s(),
        cancellation_ref: "cancel".into(),
        session_id: None,
        compact: false,
    }
}
fn turn_request(session: &str, agent: &str, turn: &str) -> TurnRequest {
    TurnRequest {
        effort: None,
        project_id: "project-fixture".into(),
        agent_id: agent.into(),
        message_id: "m".into(),
        turn_id: turn.into(),
        runtime_session_id: session.into(),
        context_policy: ContextPolicy::Continue,
        text: "t".into(),
        prompt_member_ids: Vec::new(),
        timeouts: TurnTimeouts {
            idle_ms: 1,
            tool_ms: 1,
            total_ms: 1,
            first_event_ms: 1,
        },
        deadline: deadline_5s(),
        cancellation_ref: "cancel".into(),
    }
}
fn result(session: &str, turn: &str) -> TurnResult {
    TurnResult {
        failure_class: None,
        failure_detail: None,
        failure_retry_after_ms: None,
        quota_windows: Vec::new(),
        refusals: Vec::new(),
        ok: true,
        status: TurnStatus::Completed,
        reply: None,
        reason: None,
        turn_id: turn.into(),
        runtime_session_id: session.into(),
        request_message_ids: Vec::new(),
        addressed_message_ids: Vec::new(),
        duration_ms: 0,
        exit_code: None,
        os_error_code: None,
        cleanup: CleanupStatus::VerifiedStopped,
        usage: None,
    }
}
fn cancellation(turn: &str) -> CancellationRequest {
    CancellationRequest {
        caller: None,
        turn_id: turn.into(),
        revision: 1,
        reason: CancellationReason {
            reason: "test".into(),
        },
        deadline: deadline_5s(),
    }
}
fn reason_of(error: &WeftonError) -> Option<&JsonValue> {
    error.details.get("reason")
}

struct Fake {
    id: String,
    stopped: bool,
    opens: Mutex<Vec<RuntimeOpenRequest>>,
    resumes: Mutex<Vec<String>>,
    drains: Mutex<Vec<CloseRequest>>,
    turns: AtomicUsize,
    interrupts: AtomicUsize,
    during: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}
impl Fake {
    fn with(id: &str, stopped: bool) -> Arc<Self> {
        Arc::new(Self {
            id: id.into(),
            stopped,
            opens: Mutex::default(),
            resumes: Mutex::default(),
            drains: Mutex::default(),
            turns: AtomicUsize::new(0),
            interrupts: AtomicUsize::new(0),
            during: Mutex::new(None),
        })
    }
    fn new(id: &str) -> Arc<Self> {
        Self::with(id, true)
    }
    fn unconfirmed(id: &str) -> Arc<Self> {
        Self::with(id, false)
    }
}
#[rustfmt::skip]
impl TransportPort for Fake {
    fn open_runtime(&self, request: &RuntimeOpenRequest) -> Result<String, WeftonError> { self.opens.lock().unwrap().push(request.clone()); Ok(self.id.clone()) }
    fn send_turn(&self, request: &TurnRequest, _: &mut dyn FnMut(TurnEvent)) -> Result<TurnResult, WeftonError> {
        self.turns.fetch_add(1, Ordering::SeqCst);
        let run = self.during.lock().unwrap().take();
        if let Some(run) = run { run(); }
        Ok(result(&request.runtime_session_id, &request.turn_id))
    }
    fn steer(&self, _: &SteerRequest) -> Result<SteerOutcome, WeftonError> { Ok(SteerOutcome { status: SteerStatus::Accepted, turn_id: None }) }
    fn interrupt(&self, request: &CancellationRequest) -> Result<TurnResult, WeftonError> { self.interrupts.fetch_add(1, Ordering::SeqCst); Ok(result(&self.id, &request.turn_id)) }
    fn resume_runtime(&self, id: &str, request: &RuntimeOpenRequest) -> Result<String, WeftonError> { self.resumes.lock().unwrap().push(id.into()); self.opens.lock().unwrap().push(request.clone()); Ok(self.id.clone()) }
    fn drain(&self, request: &CloseRequest) -> CloseResult {
        self.drains.lock().unwrap().push(request.clone());
        let cleanup = if self.stopped { CleanupStatus::VerifiedStopped } else { CleanupStatus::CleanupUnconfirmed };
        CloseResult { runtime_session_id: request.runtime_session_id.clone(), cleanup, reason: None }
    }
}

struct Maker {
    queue: Mutex<Vec<Arc<Fake>>>,
    made: Arc<AtomicUsize>,
}
impl TransportMaker for Maker {
    fn make(&self, _: &RuntimeOpenRequest) -> Result<Arc<dyn TransportPort>, WeftonError> {
        self.made.fetch_add(1, Ordering::SeqCst);
        let next = self.queue.lock().unwrap().remove(0);
        Ok(next)
    }
}
fn router(fakes: &[&Arc<Fake>]) -> (NativeRpcRouter, Arc<AtomicUsize>) {
    let made = Arc::new(AtomicUsize::new(0));
    let queue = fakes.iter().map(|f| (*f).clone()).collect();
    let maker = Maker {
        queue: Mutex::new(queue),
        made: made.clone(),
    };
    (NativeRpcRouter::with_maker(Box::new(maker)), made)
}
#[test]
fn r7_open_and_resume_need_the_retained_launch() {
    let fake = Fake::new("s1");
    let (router, made) = router(&[&fake]);
    for error in [
        router
            .open_runtime(&open_request("agent-fixture", false))
            .unwrap_err(),
        router
            .resume_runtime("s1", &open_request("agent-fixture", false))
            .unwrap_err(),
    ] {
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            reason_of(&error),
            Some(&JsonValue::String("retained_binding_required".into()))
        );
    }
    assert_eq!(made.load(Ordering::SeqCst), 0);
    assert!(fake.opens.lock().unwrap().is_empty());
    assert!(router.route("s1").is_err());
}

#[test]
fn r7_opening_must_match_the_retained_launch() {
    let fake = Fake::new("s1");
    let (router, made) = router(&[&fake]);
    let mut other_agent = open_request("agent-fixture", true);
    other_agent.scope.agent_id = "other-agent".into();
    let error = router.open_runtime(&other_agent).unwrap_err();
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String("retained_binding_mismatch".into()))
    );
    let mut other_runtime = open_request("agent-fixture", true);
    other_runtime.runtime_id = "xai.grok".into();
    assert_eq!(
        router.open_runtime(&other_runtime).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    let mut other_session = open_request("agent-fixture", true);
    other_session.scope.session_id = "other-session".into();
    assert_eq!(
        router
            .resume_runtime("s1", &other_session)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(made.load(Ordering::SeqCst), 0);
}

#[test]
fn r7_thread_start_carries_the_guest_cwd() {
    let (opened, resumed) = (Fake::new("s1"), Fake::new("s2"));
    let (router, _) = router(&[&opened, &resumed]);
    assert_eq!(
        router
            .open_runtime(&open_request("agent-fixture", true))
            .unwrap(),
        "s1"
    );
    assert_eq!(
        router
            .resume_runtime("old", &open_request("agent-fixture", true))
            .unwrap(),
        "s2"
    );
    for fake in [&opened, &resumed] {
        let seen = fake.opens.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].cwd, std::path::Path::new("/work"));
        assert!(seen[0].retained_backend.is_some());
    }
    assert_eq!(
        resumed.resumes.lock().unwrap().as_slice(),
        ["old".to_string()]
    );
}

#[test]
fn r7_routes_belong_to_the_authorized_scope() {
    let fake = Fake::new("s1");
    let (router, _) = router(&[&fake]);
    router
        .open_runtime(&open_request("agent-fixture", true))
        .unwrap();
    let other_agent = router
        .send_turn(&turn_request("s1", "other-agent", "t1"), &mut |_| {})
        .unwrap_err();
    assert_eq!(other_agent.code, ErrorCode::NotFound);
    let mut other_project = turn_request("s1", "agent-fixture", "t1");
    other_project.project_id = "other-project".into();
    assert_eq!(
        router
            .send_turn(&other_project, &mut |_| {})
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    assert_eq!(fake.turns.load(Ordering::SeqCst), 0);
    let unknown = turn_request("nope", "agent-fixture", "t1");
    assert_eq!(
        router.send_turn(&unknown, &mut |_| {}).unwrap_err().code,
        ErrorCode::NotFound
    );
    assert!(
        router
            .send_turn(&turn_request("s1", "agent-fixture", "t1"), &mut |_| {})
            .unwrap()
            .ok
    );
    assert_eq!(fake.turns.load(Ordering::SeqCst), 1);
}

#[test]
fn r7_duplicate_session_id_is_refused_and_its_runtime_closed() {
    let (first, second) = (Fake::new("s1"), Fake::new("s1"));
    let (router, _) = router(&[&first, &second]);
    assert_eq!(
        router
            .open_runtime(&open_request("agent-fixture", true))
            .unwrap(),
        "s1"
    );
    let error = router
        .open_runtime(&open_request("agent-fixture", true))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String("runtime_session_id_duplicate".into()))
    );
    assert!(!error.details.contains_key("cleanup"));
    let drains = second.drains.lock().unwrap();
    assert_eq!(drains.len(), 1);
    assert_eq!(drains[0].runtime_session_id, "s1");
    assert_eq!(drains[0].mode, TreeCloseMode::Cancel);
    assert!(first.drains.lock().unwrap().is_empty());
    router
        .send_turn(&turn_request("s1", "agent-fixture", "t1"), &mut |_| {})
        .unwrap();
    assert_eq!(
        (
            first.turns.load(Ordering::SeqCst),
            second.turns.load(Ordering::SeqCst)
        ),
        (1, 0)
    );
}

#[test]
fn r7_unconfirmed_cleanup_of_a_refused_id_keeps_the_transport() {
    let (first, second) = (Fake::new("s1"), Fake::unconfirmed(""));
    let (router, _) = router(&[&first, &second]);
    router
        .open_runtime(&open_request("agent-fixture", true))
        .unwrap();
    let error = router
        .open_runtime(&open_request("agent-fixture", true))
        .unwrap_err();
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String("runtime_session_id_empty".into()))
    );
    assert_eq!(
        error.details.get("cleanup"),
        Some(&JsonValue::String("cleanup_unconfirmed".into()))
    );
    assert_eq!(router.orphans.lock().unwrap().len(), 1);
    assert!(router.route("").is_err());
}

#[test]
fn r7_interrupt_reaches_only_the_session_running_the_turn() {
    let (a, b) = (Fake::new("sa"), Fake::new("sb"));
    let (router, _) = router(&[&a, &b]);
    let router = Arc::new(router);
    router
        .open_runtime(&open_request("agent-fixture", true))
        .unwrap();
    router
        .open_runtime(&open_request("agent-two", true))
        .unwrap();
    assert_eq!(
        router.interrupt(&cancellation("t1")).unwrap_err().code,
        ErrorCode::NotFound
    );
    let inner = router.clone();
    *a.during.lock().unwrap() = Some(Box::new(move || {
        assert!(inner.interrupt(&cancellation("t1")).unwrap().ok);
        let clash = inner
            .send_turn(&turn_request("sb", "agent-two", "t1"), &mut |_| {})
            .unwrap_err();
        assert_eq!(clash.code, ErrorCode::Conflict);
        assert_eq!(
            inner.interrupt(&cancellation("other")).unwrap_err().code,
            ErrorCode::NotFound
        );
    }));
    router
        .send_turn(&turn_request("sa", "agent-fixture", "t1"), &mut |_| {})
        .unwrap();
    assert_eq!(
        (
            a.interrupts.load(Ordering::SeqCst),
            b.interrupts.load(Ordering::SeqCst)
        ),
        (1, 0)
    );
    assert_eq!(b.turns.load(Ordering::SeqCst), 0);
    assert_eq!(
        router.interrupt(&cancellation("t1")).unwrap_err().code,
        ErrorCode::NotFound
    );
}

#[test]
fn r7_drain_forgets_only_a_verified_stop() {
    let (done, stuck) = (Fake::new("s1"), Fake::unconfirmed("s2"));
    let (router, _) = router(&[&done, &stuck]);
    router
        .open_runtime(&open_request("agent-fixture", true))
        .unwrap();
    router
        .open_runtime(&open_request("agent-fixture", true))
        .unwrap();
    let close = |session: &str| CloseRequest {
        runtime_session_id: session.into(),
        mode: TreeCloseMode::Cancel,
        deadline: deadline_5s(),
    };
    assert_eq!(
        router.drain(&close("s1")).cleanup,
        CleanupStatus::VerifiedStopped
    );
    assert!(router.route("s1").is_err());
    assert_eq!(
        router.drain(&close("s2")).cleanup,
        CleanupStatus::CleanupUnconfirmed
    );
    assert!(router.route("s2").is_ok());
    assert_eq!(
        router.drain(&close("gone")).reason.as_deref(),
        Some("unknown_session")
    );
}

#[test]
fn r7_main_mount_plan_masks_and_network_admissions() {
    let mut request = spawn_request(vec!["/work/project".into()]);
    request.policy.work_access = "rw".into();
    let homes = vec!["/home/worker".into()];
    let logins = vec!["/var/lib/worker/login".into()];
    let inputs = wefton_isolation_rules::mount_plan::HostMaskInputs {
        user_homes: &homes,
        data_dir: "/var/lib/wefton",
        login_dirs: &logins,
        host_login_dir: None,
    };
    let masks = plan_host_masks(&request.policy, &inputs, &[]).unwrap();
    assert!(
        masks
            .iter()
            .any(|mask| mask.directory && mask.path == Path::new("/home/worker/.ssh"))
    );
    assert!(
        masks
            .iter()
            .any(|mask| mask.directory && mask.path == Path::new("/var/lib/worker/login"))
    );
    assert!(
        !masks
            .iter()
            .any(|mask| mask.path == Path::new("/work/project"))
    );
    request.policy.network.mode = NetworkMode::None;
    assert!(matches!(
        admissions(&request).unwrap().network.unwrap().control,
        LinuxNetworkControl::Isolated
    ));
    request.policy.network.mode = NetworkMode::Full;
    assert!(matches!(
        admissions(&request).unwrap().network.unwrap().control,
        LinuxNetworkControl::Full
    ));
    request.policy.network.mode = NetworkMode::Allowlist;
    let error = match admissions(&request) {
        Err(error) => error,
        Ok(_) => panic!("allowlist is refused"),
    };
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            wefton_isolation_backends::network_allowlist::NETWORK_ALLOWLIST_UNSUPPORTED.into()
        ))
    );
    assert!(
        error.message.contains("sandbox.network"),
        "refusal names the policy key: {}",
        error.message
    );
}

#[test]
fn w3_windows_selects_the_mxc_backend_only_on_windows() {
    let root = tempfile::tempdir().unwrap();

    if cfg!(target_os = "windows") {
        assert_eq!(
            select_backend("windows", root.path()),
            Ok(BackendKind::WindowsMxc)
        );
    } else {
        let error = select_backend("windows", root.path()).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "runtime_unsupported".into()
            ))
        );
    }
}

#[test]
fn codex_uses_the_exact_runtime_id_from_the_model_catalog() {
    use wefton_feature_ports::models::{SpawnCatalogEntry, SpawnModelPolicy};
    let mut policy = SpawnModelPolicy {
        catalog: vec![SpawnCatalogEntry {
            model: "gpt 5.6 terra".into(),
            cli_id: Some("gpt-5.6-terra".into()),
            runtime: "codex".into(),
            efforts: vec!["medium".into()],
            tier: None,
        }],
        assignments: Default::default(),
    };
    for selected in ["gpt 5.6 terra", "gpt-5.6-terra"] {
        assert_eq!(
            runtime_model_id(&policy, "openai.codex", "agent_t", selected).unwrap(),
            "gpt-5.6-terra"
        );
    }
    // No list for that runtime is not a "no": the name goes as written.
    assert_eq!(
        runtime_model_id(&policy, "other.runtime", "agent_t", "gpt 5.6 terra").unwrap(),
        "gpt 5.6 terra"
    );
    // A blank name is refused here; padded and control-bearing names
    // travel to the CLI, which refuses them in its own words.
    assert!(runtime_model_id(&policy, "other.runtime", "agent_t", "").is_err());
    policy.catalog[0].cli_id = None;
    // One function: a native CLI takes the spaced label as written;
    // only the ACP wire needs a slug.
    assert_eq!(
        runtime_model_id(&policy, "openai.codex", "agent_t", "gpt 5.6 terra").unwrap(),
        "gpt 5.6 terra"
    );
    policy.catalog[0].cli_id = Some("gpt-5.6-terra".into());
    policy.catalog.push(policy.catalog[0].clone());
    assert!(runtime_model_id(&policy, "openai.codex", "agent_t", "gpt 5.6 terra").is_err());
}

/// One start function: an unconfirmed wire id refuses with the exact
/// command that repairs the agent.
#[test]
fn unconfirmed_wire_id_names_the_repair_command() {
    use wefton_feature_ports::models::{SpawnCatalogEntry, SpawnModelPolicy};
    let policy = SpawnModelPolicy {
        catalog: vec![SpawnCatalogEntry {
            model: "gpt 5.6 terra".into(),
            cli_id: Some("gpt-5.6-terra".into()),
            runtime: "codex".into(),
            efforts: vec!["medium".into()],
            tier: None,
        }],
        assignments: Default::default(),
    };
    let error = runtime_model_id(&policy, "openai.codex", "agent_w", "gpt-9-other").unwrap_err();
    assert!(
        error
            .message
            .contains("wefton agent set-model agent_w --model 'gpt 5.6 terra' --effort medium"),
        "repair command missing: {}",
        error.message
    );
}

#[test]
fn reviewer_launch_host_masks_planned() {
    let mut p = policy(vec!["/review/copy".into()]);
    p.role = "reviewer".into();
    p.work_access = "rw".into();
    p.review_roots = vec!["/review/copy".into(), "/review/scratch".into()];
    let homes = vec!["/home/test".to_string()];
    let host = wefton_isolation_rules::mount_plan::HostMaskInputs {
        user_homes: &homes,
        data_dir: "/data",
        login_dirs: &[],
        host_login_dir: None,
    };
    let masks = plan_host_masks(&p, &host, &[]).unwrap();
    let expected = wefton_isolation_rules::mount_plan::host_masks(&host).unwrap();
    assert!(masks.len() >= expected.len());
    for (actual, expected) in masks.iter().zip(expected) {
        assert_eq!(
            actual.path,
            std::path::Path::new(expected.target.strip_prefix("/host").unwrap())
        );
        assert_eq!(
            actual.directory,
            expected.access == wefton_contracts::isolation_plan::MountAccess::MaskDirectory
        );
    }
}

#[test]
fn host_masks_apply_to_every_role_with_a_host_view() {
    for role in ["worker", "engineer", "reviewer", "researcher"] {
        assert!(host_masks_apply(role), "{role}");
    }
    // The dispatcher has no host view: its file view is its pack folder only.
    assert!(!host_masks_apply("dispatcher"));
}

#[test]
#[cfg(target_os = "linux")]
#[rustfmt::skip]
fn b108_bubblewrap_row_comes_from_catalog_plus_identity() {
    use wefton_execution_ports::isolation_backend::RetainedBackendFactory;
    use crate::app_entry::runtime_test_support as b108;
    let rig = b108::b108_rig("bubblewrap");
    let factory = BubblewrapFactory::new(rig.state.clone(), rig.filesystem.clone(), rig.services.clone());
    b108::take_bound_row();
    factory.bind(&rig.request, rig.owner.clone(), rig.process.clone()).expect("the admitted data dir binds the bubblewrap backend");
    let row = b108::take_bound_row().expect("bind handed a row to its owner");
    b108::assert_b108_row(&row);
}

#[cfg(target_os = "linux")]
#[test]
fn d04_linux_mount_plan_masks_nested_catalogue_paths() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let data = root.path().join("data");
    let dirs: Vec<_> = include_str!("../../../isolation-backends/src/host_red_list.txt")
        .lines()
        .filter_map(|row| row.strip_prefix("D ~/"))
        .collect();
    let files = [".bash_history", "ordinary/deeper/credentials.json"];
    for root in [&home, &data] {
        for dir in &dirs {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in files {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"fixture").unwrap();
        }
    }
    std::fs::write(data.join("credentials.lock"), b"fixture").unwrap();
    std::fs::write(data.join("audit.log"), b"fixture").unwrap();
    std::fs::write(data.join("wefton.db"), b"fixture").unwrap();
    let homes = vec![home.to_str().unwrap().into()];
    let inputs = wefton_isolation_rules::mount_plan::HostMaskInputs {
        user_homes: &homes,
        data_dir: data.to_str().unwrap(),
        login_dirs: &[],
        host_login_dir: None,
    };
    let masks = plan_host_masks(&policy(homes.clone()), &inputs, &[]).unwrap();
    let covered = |path: &Path| {
        masks
            .iter()
            .any(|mask| mask.path == path || (mask.directory && path.starts_with(&mask.path)))
    };
    for root in [&home, &data] {
        for path in dirs.iter().copied().chain(files) {
            assert!(covered(&root.join(path)), "Linux mount plan omitted {path}");
        }
    }
    for path in ["credentials.lock", "audit.log"] {
        assert!(covered(&data.join(path)), "Linux mount plan omitted {path}");
    }
    assert!(covered(&data.join("wefton.db")));
}

#[cfg(target_os = "linux")]
#[test]
fn d04_linux_mount_plan_loads_extension_and_rejects_core_exception() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let data = root.path().join("data");
    std::fs::create_dir_all(home.join("nested")).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    for file in [
        "custom.json",
        "extra.json",
        "public.pem",
        "credentials.json",
        ".env.example",
    ] {
        std::fs::write(home.join("nested").join(file), b"fixture").unwrap();
    }
    std::fs::write(
        home.join("nested/public.pem"),
        b"----\x2dBEGIN PRIVATE KEY-----\nfixture\n",
    )
    .unwrap();
    let extension = data.join("red-list.txt");
    std::fs::write(
        &extension,
        " **/nested/{custom,extra}.json\n!**/public.pem\n",
    )
    .unwrap();
    let homes = vec![home.to_str().unwrap().into()];
    let inputs = wefton_isolation_rules::mount_plan::HostMaskInputs {
        user_homes: &homes,
        data_dir: data.to_str().unwrap(),
        login_dirs: &[],
        host_login_dir: None,
    };
    let policy = policy(homes.clone());
    let masks = plan_host_masks(&policy, &inputs, &[]).unwrap();
    for name in ["custom.json", "extra.json", "credentials.json"] {
        assert!(
            masks
                .iter()
                .any(|mask| mask.path == home.join("nested").join(name))
        );
    }
    for name in ["public.pem", ".env.example"] {
        assert!(
            !masks
                .iter()
                .any(|mask| mask.path == home.join("nested").join(name))
        );
    }
    assert!(masks.iter().any(|mask| mask.path == extension));

    std::fs::write(&extension, "# heading\n!**/credentials.json\n").unwrap();
    let error = plan_host_masks(&policy, &inputs, &[]).unwrap_err();
    // The reason id is in the details only; the sentence is for people.
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("red_list_core_exception".into()))
    );
    assert!(!error.message.contains("red_list_core_exception"));
    assert!(error.message.contains("line 2"));
    assert!(error.message.contains("第 2 行無效"));
    std::fs::write(&extension, "# heading\n**/{unclosed\n").unwrap();
    let error = plan_host_masks(&policy, &inputs, &[]).unwrap_err();
    // The reason id is in the details only; the sentence is for people.
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("red_list_extension_invalid".into()))
    );
    assert!(!error.message.contains("red_list_extension_invalid"));
    assert!(error.message.contains("line 2"));
    assert!(error.message.contains("第 2 行無效"));
}

#[test]
#[cfg(target_os = "linux")]
fn worker_memory_limit_set_by_command_reaches_worker_scope() {
    use crate::app_entry::runtime_test_support as support;
    use crate::n01_commands::imp::{
        agents_of, inputs_of, project as project_command, with_services,
    };
    use std::sync::Arc;
    use wefton_execution_ports::isolation_backend::RetainedBackendFactory;
    use wefton_foundation::core_error::JsonValue;
    use wefton_projects::project_store::{OpenProjectRequest, open_project, project_limits};

    let build_store = |context: &wefton_feature_ports::commands::GlobalContext,
                       project: Option<&str>|
     -> Result<
        wefton_projects::project_store::ProjectStore,
        wefton_foundation::core_error::WeftonError,
    > {
        with_services(context, project, |set, handles| {
            let (state, execution) = inputs_of(set)?;
            Ok(wefton_projects::project_store::project_store(
                state.state.clone(),
                agents_of(handles)?,
                execution.clock.clone(),
                execution.status_exclusion.clone(),
                (handles.clone(), handles.clone()),
                (handles.clone(), execution.backend.clone()),
                (
                    execution.process.clone(),
                    (
                        Arc::new(crate::app_entry::n01_project::FsPathProbe {
                            filesystem: state.filesystem.clone(),
                        }),
                        execution.child_environment.clone(),
                        "linux".to_owned(),
                        execution.git_run.clone(),
                    ),
                ),
            ))
        })
    };
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("scope-probe");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(
        root.join("sandbox.json"),
        r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
    )
    .unwrap();
    let mut context = wefton_feature_ports::commands::GlobalContext {
        data_dir: root,
        data_source: "test".into(),
        actor: Some("human:test".into()),
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let project = build_store(&context, None)
        .and_then(|store| {
            open_project(
                &store,
                &OpenProjectRequest {
                    checks_source: None,
                    name: "scope-probe".into(),
                    repo: None,
                    policy: None,
                    actor: "human:test".into(),
                    now: std::time::SystemTime::now(),
                    main_ref: None,
                    verified_git_folder: None,
                },
            )
        })
        .map(|record| record.id)
        .unwrap();
    context.project = Some(project.clone());
    let argv = ["project", "limits", "set", "memory.worker=4g"]
        .iter()
        .map(|part| part.to_string())
        .collect::<Vec<_>>();
    let mut output = Vec::new();
    let result = project_command(&argv, &context, &mut output);
    assert!(result.is_ok(), "{result:?}");
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("4g"), "{output}");
    let stored = build_store(&context, Some(project.as_str()))
        .and_then(|store| project_limits(&store, &project))
        .unwrap();
    let JsonValue::Object(ref outer) = stored else {
        panic!("stored limits must stay an object: {stored:?}");
    };
    assert_eq!(
        outer.get("memory"),
        Some(&JsonValue::Object(
            [("worker".to_string(), JsonValue::String("4g".to_string()))]
                .into_iter()
                .collect()
        )),
        "{stored:?}"
    );
    let rig = support::b108_rig_with_limits("bubblewrap", Some(stored));
    support::take_scope_memory();
    let factory = BubblewrapFactory::new(
        rig.state.clone(),
        rig.filesystem.clone(),
        rig.services.clone(),
    );
    factory
        .bind(&rig.request, rig.owner.clone(), rig.process.clone())
        .expect("the admitted data dir binds the bubblewrap backend");
    let expected_bytes = 4_u64 * 1024_u64.pow(3);
    assert_eq!(
        support::take_scope_memory(),
        Some(expected_bytes.to_string())
    );
}

#[test]
fn sandbox_memory_applies_when_project_limit_unset() {
    use crate::app_entry::runtime_test_support as support;
    let rig = support::b108_rig_with_limits_and_memory("bubblewrap", None, Some("10g"));
    support::take_scope_memory();
    let factory = BubblewrapFactory::new(
        rig.state.clone(),
        rig.filesystem.clone(),
        rig.services.clone(),
    );
    factory
        .bind(&rig.request, rig.owner.clone(), rig.process.clone())
        .expect("bind with sandbox memory");
    assert_eq!(
        support::take_scope_memory(),
        Some((10_u64 * 1024_u64.pow(3)).to_string())
    );
    // Revert check: the old worker_scope_memory ignored the sandbox file
    // and returned the 6g project default here.
}

#[test]
fn recorded_sandbox_read_rejects_fifo_link_oversize_and_expired_deadline() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(
        data.join("sandbox.json"),
        r#"{"executable":"/usr/bin/bwrap"}"#,
    )
    .unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    assert_eq!(
        super::recorded_bubblewrap_at(&data, end).unwrap(),
        std::path::PathBuf::from("/usr/bin/bwrap")
    );
    std::fs::write(data.join("sandbox.json"), vec![b'x'; 65537]).unwrap();
    assert!(super::recorded_bubblewrap_at(&data, end).is_err());
    std::fs::remove_file(data.join("sandbox.json")).unwrap();
    std::fs::write(data.join("target.json"), "{}").unwrap();
    std::os::unix::fs::symlink(data.join("target.json"), data.join("sandbox.json")).unwrap();
    assert!(super::recorded_bubblewrap_at(&data, end).is_err());
    std::fs::remove_file(data.join("sandbox.json")).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(data.join("sandbox.json"))
            .status()
            .unwrap()
            .success()
    );
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let data_clone = data.clone();
    std::thread::spawn(move || {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let refused = super::recorded_bubblewrap_at(&data_clone, end).is_err();
        let _ = done_tx.send(refused);
    });
    assert!(
        done_rx
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("FIFO sandbox config must not block")
    );
    let expired = std::time::Instant::now() - std::time::Duration::from_secs(1);
    assert!(super::recorded_bubblewrap_at(&data, expired).is_err());
}

#[test]
fn sandbox_mounts_never_bind_the_admission_store_writable() {
    use wefton_contracts::isolation_plan::MountAccess;
    use wefton_isolation_rules::mount_plan::{HostMaskInputs, compute_mounts};
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().to_str().unwrap().to_owned();
    let store = dir.path().join("runtimes").join("local-admissions.json");
    // A writer worktree inside the data dir, beside the store.
    let work = dir
        .path()
        .join("writer-worktrees")
        .join("proj")
        .join("agent");
    std::fs::create_dir_all(&work).unwrap();
    let host = HostMaskInputs {
        user_homes: &[],
        data_dir: &data_dir,
        login_dirs: &[],
        host_login_dir: None,
    };
    for (role, access) in [
        ("worker", "rw"),
        ("reviewer", "ro"),
        ("researcher", "ro"),
        ("dispatcher", "ro"),
    ] {
        let mut upload = policy(vec![work.to_str().unwrap().to_owned()]);
        upload.role = role.to_owned();
        upload.work_access = access.to_owned();
        let mounts = compute_mounts(&upload, role, &host).unwrap();
        for mount in &mounts {
            if mount.access == MountAccess::ReadWrite {
                assert!(
                    !store.starts_with(&mount.source),
                    "{role}: no writable mount may cover the admission store: {mount:?}"
                );
            }
        }
    }
}

// Space limit books around one launch: record after spawn succeeds (with
// the real tree id), reconcile and close after close, nothing on refusal.

#[cfg(target_os = "linux")]
struct BooksInner {
    refused: bool,
    close_ok: bool,
    spawns: AtomicUsize,
    closes: AtomicUsize,
    on_spawn: Option<Box<dyn Fn() + Send + Sync>>,
}

#[cfg(target_os = "linux")]
fn refused_launch(request: &BackendSpawnRequest) -> BackendLaunchResult {
    BackendLaunchResult::Refused(Box::new(PlatformError {
        interface_revision: "test".into(),
        schema_version: 1,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        class: PlatformErrorClass::Unconfirmed,
        reason_code: "sandbox_user_scope_unavailable".into(),
        retryable: false,
        phase: "test".into(),
        deadline_exceeded: false,
        owned_identity: None,
        message_key: "test".into(),
        message_args: Default::default(),
        remedy_key: String::new(),
    }))
}

#[cfg(target_os = "linux")]
#[rustfmt::skip]
impl IsolationBackend for BooksInner {
    fn engine_command(&self, _: &[String], _: std::time::Duration) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> { Err(unavailable()) }
    fn probe(&self, _: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> { Err(unavailable()) }
    fn spawn(&self, request: &BackendSpawnRequest) -> BackendLaunchResult {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        if self.refused {
            return refused_launch(request);
        }
        if let Some(hook) = self.on_spawn.as_ref() {
            hook();
        }
        let mut started = started();
        started.work = request.work.clone();
        BackendLaunchResult::Started(Box::new(started))
    }
    fn network_apply(&self, _: &NetworkApplyRequest) -> Result<NetworkApplyResult, WeftonError> { Err(unavailable()) }
    fn exec_bounded(&self, _: &BoundedExecRequest) -> Result<BoundedExecResult, WeftonError> { Err(unavailable()) }
}

#[cfg(target_os = "linux")]
#[rustfmt::skip]
impl RetainedBackend for BooksInner {
    fn stop(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity) -> Result<(), WeftonError> { Ok(()) }
    fn take_stdio(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity, _: &[String]) -> Result<ChildHandle, WeftonError> { Err(unavailable()) }
    fn close(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity) -> Result<(), WeftonError> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        if self.close_ok { Ok(()) } else { Err(unavailable()) }
    }
}

#[cfg(target_os = "linux")]
fn books_fixture() -> (
    crate::app_entry::runtime_test_support::B108Rig,
    SpaceBooks,
    tempfile::TempDir,
) {
    let rig = crate::app_entry::runtime_test_support::b108_rig("bubblewrap");
    let data = tempfile::tempdir().unwrap();
    let budget = wefton_isolation_rules::space_budget::resolve(
        &JsonValue::Null,
        None,
        "worker",
        &wefton_isolation_rules::space_budget::HostCaps {
            logical_cpus: 8,
            windows: false,
        },
    )
    .unwrap();
    let books = SpaceBooks {
        state: rig.state.clone(),
        project_id: rig.request.work.project_id.clone(),
        space_id: rig.request.work.agent_id.clone(),
        data_dir: data.path().to_path_buf(),
        worktree: None,
        budget,
        cache_settings: Default::default(),
        reviewer: false,
    };
    (rig, books, data)
}

#[cfg(target_os = "linux")]
fn books_inner(refused: bool) -> BooksInner {
    BooksInner {
        refused,
        close_ok: true,
        spawns: AtomicUsize::new(0),
        closes: AtomicUsize::new(0),
        on_spawn: None,
    }
}

#[cfg(target_os = "linux")]
#[test]
fn bind_records_no_launch_row_before_spawn() {
    use wefton_execution_ports::isolation_backend::RetainedBackendFactory;
    let rig = crate::app_entry::runtime_test_support::b108_rig("bubblewrap");
    let factory = BubblewrapFactory::new(
        rig.state.clone(),
        rig.filesystem.clone(),
        rig.services.clone(),
    );
    factory
        .bind(&rig.request, rig.owner.clone(), rig.process.clone())
        .expect("bind succeeds");
    let rows = crate::space_inventory::launch_rows_for_space(
        rig.state.as_ref(),
        &rig.request.work.project_id,
        &rig.request.work.agent_id,
    )
    .unwrap();
    assert!(
        rows.is_empty(),
        "bind must not record a launch row: {rows:?}"
    );
    // Revert check: recording at bind leaves a pending row (plus an applied
    // audit event) for a launch that may still be refused.
}

#[cfg(target_os = "linux")]
#[test]
fn books_spawn_success_records_unknown_with_real_tree_id() {
    let (rig, books, _data) = books_fixture();
    let inner = std::sync::Arc::new(books_inner(false));
    let backend = SpaceBooksBackend::new(inner.clone(), books);
    let result = backend.spawn(&rig.request);
    assert!(
        matches!(result, BackendLaunchResult::Started(_)),
        "spawn forwards the inner result"
    );
    assert_eq!(inner.spawns.load(Ordering::SeqCst), 1);
    let rows = crate::space_inventory::launch_rows_for_space(
        rig.state.as_ref(),
        &rig.request.work.project_id,
        &rig.request.work.agent_id,
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].fields.get("treeId"),
        Some(&JsonValue::String("tree".into())),
        "the row carries the started tree id, not the attempt id"
    );
    assert_ne!(rig.request.work.attempt_id, "tree");
    // Facts only: no status, enforcement word or container reference is stored.
    for key in [
        "status",
        "containerRef",
        "memoryEnforcement",
        "cpuEnforcement",
        "processesEnforcement",
        "diskEnforcement",
    ] {
        assert!(
            !rows[0].fields.contains_key(key),
            "stored {key} must not exist"
        );
    }
    assert!(rows[0].fields.contains_key("atMs"));
    // Revert check: recording the attempt id instead of the started tree
    // id breaks the sampler correlation (and the assertion above), and
    // confirming at spawn flips the row open here.
}

#[cfg(target_os = "linux")]
#[test]
fn books_refused_spawn_records_nothing() {
    let (rig, books, _data) = books_fixture();
    let inner = std::sync::Arc::new(books_inner(true));
    let backend = SpaceBooksBackend::new(inner.clone(), books);
    let result = backend.spawn(&rig.request);
    assert!(matches!(result, BackendLaunchResult::Refused(_)));
    assert_eq!(inner.spawns.load(Ordering::SeqCst), 1);
    let rows = crate::space_inventory::launch_rows_for_space(
        rig.state.as_ref(),
        &rig.request.work.project_id,
        &rig.request.work.agent_id,
    )
    .unwrap();
    assert!(
        rows.is_empty(),
        "a refused launch records nothing: {rows:?}"
    );
    // Revert check: recording before spawn leaves a pending row plus an
    // applied audit event for this refused launch.
}

#[cfg(target_os = "linux")]
#[test]
fn books_archive_a_sampled_kept_stop_after_the_scope_is_gone() {
    use wefton_execution_ports::process::{LimitResource, LimitStop};
    use wefton_process::space_observe::{CgroupSample, write_observation_with_pool};

    let (rig, books, data) = books_fixture();
    let project = books.project_id.clone();
    let space = books.space_id.clone();
    let backend = SpaceBooksBackend::new(Arc::new(books_inner(false)), books);
    let BackendLaunchResult::Started(started) = backend.spawn(&rig.request) else {
        panic!("fixture launch must start");
    };
    let stop = LimitStop::new(LimitResource::KeptBuilds, Some(4 << 20), Some(2 << 20));
    write_observation_with_pool(
        data.path(),
        &space,
        &started.tree.tree_id,
        books_now_ms(),
        &CgroupSample::default(),
        0,
        Some(stop.resource.name()),
        false,
        false,
        &data.path().join("gone.scope"),
        Some(&stop),
    )
    .unwrap();

    backend.stop(&rig.request, &started.tree).unwrap();
    backend.close(&rig.request, &started.tree).unwrap();
    let breaches =
        crate::space_inventory::breach_rows_for_space(rig.state.as_ref(), &project, &space)
            .unwrap();
    assert_eq!(breaches.len(), 1);
    assert_eq!(
        breaches[0].fields["resource"],
        JsonValue::String("kept_builds".into())
    );
    assert_eq!(
        breaches[0].fields["observedValue"],
        JsonValue::String("4.0 MiB".into())
    );
}

#[cfg(target_os = "linux")]
#[test]
fn books_close_reconciles_breach_and_closes_row() {
    let (rig, books, data) = books_fixture();
    let project = rig.request.work.project_id.clone();
    let space = rig.request.work.agent_id.clone();
    crate::space_inventory::record_applied(
        rig.state.as_ref(),
        &project,
        &space,
        "tree",
        "cgroup_scope",
        "whole_space",
        &books.budget,
        &crate::space_inventory::LaunchBaseline::default(),
        "agent:test",
        1,
    )
    .unwrap();
    let cgroup = data.path().join("wefton-bwrap-9-9-00000000000000bb.scope");
    std::fs::create_dir(&cgroup).unwrap();
    std::fs::write(cgroup.join("memory.events"), "oom_kill 1\n").unwrap();
    std::fs::write(cgroup.join("pids.events"), "max 0\n").unwrap();
    std::fs::write(cgroup.join("memory.current"), "100\n").unwrap();
    std::fs::write(cgroup.join("memory.max"), "6442450944\n").unwrap();
    wefton_process::space_observe::write_observation(
        data.path(),
        &space,
        "tree",
        books_now_ms(),
        &wefton_process::space_observe::CgroupSample {
            memory_current: Some(100),
            oom_kill: Some(0),
            ..Default::default()
        },
        0,
        None,
        false,
        &cgroup,
    )
    .unwrap();
    let inner = std::sync::Arc::new(books_inner(false));
    let backend = SpaceBooksBackend::new(inner.clone(), books);
    backend
        .close(&rig.request, &owned_tree())
        .expect("close forwards");
    assert_eq!(inner.closes.load(Ordering::SeqCst), 1);
    let breaches =
        crate::space_inventory::breach_rows_for_space(rig.state.as_ref(), &project, &space)
            .unwrap();
    assert_eq!(breaches.len(), 1);
    assert_eq!(
        breaches[0].fields.get("resource"),
        Some(&JsonValue::String("memory".into()))
    );
    let rows = crate::space_inventory::launch_rows_for_space(rig.state.as_ref(), &project, &space)
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].fields.contains_key("closedAtMs"));
    assert_eq!(
        rows[0].fields.get("closeReason"),
        Some(&JsonValue::String("turn_closed".into()))
    );
    assert_eq!(
        rows[0].fields.get("breachesKnown"),
        Some(&JsonValue::Bool(true))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn books_ignore_a_foreign_request() {
    let (rig, books, _data) = books_fixture();
    let inner = std::sync::Arc::new(books_inner(false));
    let backend = SpaceBooksBackend::new(inner.clone(), books);
    let mut foreign = rig.request.clone();
    foreign.work.agent_id = "agent_someone_else".into();
    let result = backend.spawn(&foreign);
    assert!(matches!(result, BackendLaunchResult::Started(_)));
    for space in [&rig.request.work.agent_id, &foreign.work.agent_id] {
        let rows = crate::space_inventory::launch_rows_for_space(
            rig.state.as_ref(),
            &rig.request.work.project_id,
            space,
        )
        .unwrap();
        assert!(rows.is_empty(), "no books for a foreign request");
    }
    // Revert check: booking without the space check bills this launch to
    // the wrapper's own space.
}

// Reviewer reproductions, kept as regression tests: a live turn on a
// host without the cpu controller must never read `hard_cap`, and a
// breach sampled during spawn or flushed after close must not be lost
// Each failed on the pre-fix code as documented.

#[cfg(target_os = "linux")]
#[test]
fn live_uncapped_cpu_never_reports_hard_cap() {
    use wefton_process::space_observe::CgroupSample;
    let (rig, books, data) = books_fixture();
    let project = rig.request.work.project_id.clone();
    let space = rig.request.work.agent_id.clone();
    let inner = std::sync::Arc::new(books_inner(false));
    let backend = SpaceBooksBackend::new(inner.clone(), books);
    let result = backend.spawn(&rig.request);
    assert!(matches!(result, BackendLaunchResult::Started(_)));
    // The sampler's first observation on a host without the cpu controller:
    // `cpu.stat` usage plus memory and pids counters, but no `cpu.max`.
    let now_ms = books_now_ms();
    wefton_process::space_observe::write_observation(
        data.path(),
        &space,
        "tree",
        now_ms,
        &CgroupSample {
            memory_current: Some(100),
            memory_peak: Some(200),
            cpu_used_usec: Some(11),
            pids_current: Some(2),
            pids_peak: Some(3),
            pids_max: Some(256),
            oom_kill: Some(0),
            pids_max_events: Some(0),
            ..CgroupSample::default()
        },
        0,
        None,
        false,
        std::path::Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    // No reconcile has run: the live view must still answer from evidence.
    let view = crate::space_inventory::space_view(
        rig.state.as_ref(),
        data.path(),
        &project,
        &space,
        "worker",
        None,
        &JsonValue::Null,
        None,
        now_ms,
    )
    .unwrap();
    assert_eq!(
        view.applied.cpu_enforcement.as_deref(),
        Some("sampled"),
        "live turn with missing cpu.max still reports: {:?}",
        view.applied.cpu_enforcement
    );
    // Revert check: deriving the view from the stored record reports the
    // recorded `hard_cap` here.
}

#[cfg(target_os = "linux")]
#[test]
fn sample_written_during_spawn_is_kept_on_close() {
    use wefton_process::space_observe::CgroupSample;
    let (rig, books, data) = books_fixture();
    let project = rig.request.work.project_id.clone();
    let space = rig.request.work.agent_id.clone();
    // The sampler ticks while inner.spawn() still runs (e.g. during outer
    // verification), so its breach predates the books' atMs stamp.
    let data_dir = data.path().to_path_buf();
    let space_id = space.clone();
    let mut fixture = books_inner(false);
    fixture.on_spawn = Some(Box::new(move || {
        let cgroup = data_dir.join("wefton-bwrap-1-2-003.scope");
        std::fs::create_dir_all(&cgroup).unwrap();
        std::fs::write(cgroup.join("memory.events"), "oom_kill 1\n").unwrap();
        std::fs::write(cgroup.join("pids.events"), "max 0\n").unwrap();
        wefton_process::space_observe::write_observation(
            &data_dir,
            &space_id,
            "tree",
            books_now_ms(),
            &CgroupSample {
                memory_current: Some(100),
                memory_peak: Some(200),
                oom_kill: Some(1),
                ..CgroupSample::default()
            },
            0,
            None,
            false,
            &cgroup,
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }));
    let inner = std::sync::Arc::new(fixture);
    let backend = SpaceBooksBackend::new(inner.clone(), books);
    let result = backend.spawn(&rig.request);
    assert!(matches!(result, BackendLaunchResult::Started(_)));
    backend
        .close(&rig.request, &owned_tree())
        .expect("close forwards");
    let breaches =
        crate::space_inventory::breach_rows_for_space(rig.state.as_ref(), &project, &space)
            .unwrap();
    assert_eq!(
        breaches.len(),
        1,
        "breach lost when sample preceded books_on_started atMs"
    );
    assert_eq!(
        breaches[0].fields.get("resource"),
        Some(&JsonValue::String("memory".into()))
    );
    // Revert check: filtering samples older than the row drops this breach.
}

#[cfg(target_os = "linux")]
#[test]
fn late_flush_after_close_is_kept() {
    use wefton_process::space_observe::CgroupSample;
    let (rig, books, data) = books_fixture();
    let project = rig.request.work.project_id.clone();
    let space = rig.request.work.agent_id.clone();
    let cgroup = data.path().join("wefton-bwrap-1-2-003.scope");
    std::fs::create_dir(&cgroup).unwrap();
    std::fs::write(cgroup.join("memory.events"), "oom_kill 1\n").unwrap();
    std::fs::write(cgroup.join("pids.events"), "max 1\n").unwrap();
    let inner = std::sync::Arc::new(books_inner(false));
    let backend = SpaceBooksBackend::new(inner.clone(), books);
    let result = backend.spawn(&rig.request);
    assert!(matches!(result, BackendLaunchResult::Started(_)));
    wefton_process::space_observe::write_observation(
        data.path(),
        &space,
        "tree",
        books_now_ms(),
        &CgroupSample {
            memory_current: Some(100),
            oom_kill: Some(0),
            pids_max_events: Some(0),
            ..CgroupSample::default()
        },
        0,
        None,
        false,
        &cgroup,
    )
    .unwrap();
    backend
        .close(&rig.request, &owned_tree())
        .expect("close forwards");
    // A late sampler flush after close must not double-record.
    wefton_process::space_observe::write_observation(
        data.path(),
        &space,
        "tree",
        books_now_ms(),
        &CgroupSample {
            memory_current: Some(100),
            oom_kill: Some(1),
            pids_max_events: Some(1),
            ..CgroupSample::default()
        },
        0,
        None,
        false,
        &cgroup,
    )
    .unwrap();
    with_reconcile(&rig, data.path(), &space);
    let breaches =
        crate::space_inventory::breach_rows_for_space(rig.state.as_ref(), &project, &space)
            .unwrap();
    assert_eq!(
        breaches.len(),
        2,
        "final read at close holds both breaches once"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn close_reads_final_counters_before_the_scope_is_gone() {
    use wefton_process::space_observe::CgroupSample;
    let (rig, books, data) = books_fixture();
    let project = rig.request.work.project_id.clone();
    let space = rig.request.work.agent_id.clone();
    // A live scope stand-in: the final read (before close) sees the OOM
    // that no sample ever carried.
    let cgroup = data.path().join("wefton-bwrap-9-9-00000000000000aa.scope");
    std::fs::create_dir(&cgroup).unwrap();
    std::fs::write(cgroup.join("memory.events"), "oom_kill 0\n").unwrap();
    std::fs::write(cgroup.join("pids.events"), "max 0\n").unwrap();
    let inner = std::sync::Arc::new(books_inner(false));
    let backend = SpaceBooksBackend::new(inner.clone(), books);
    let result = backend.spawn(&rig.request);
    assert!(matches!(result, BackendLaunchResult::Started(_)));
    // A quiet sample naming the live cgroup...
    wefton_process::space_observe::write_observation(
        data.path(),
        &space,
        "tree",
        books_now_ms(),
        &CgroupSample {
            memory_current: Some(100),
            oom_kill: Some(0),
            pids_max_events: Some(0),
            ..CgroupSample::default()
        },
        0,
        None,
        false,
        &cgroup,
    )
    .unwrap();
    // ...then the OOM lands after the last sample.
    std::fs::write(cgroup.join("memory.events"), "oom_kill 1\n").unwrap();
    backend
        .close(&rig.request, &owned_tree())
        .expect("close forwards");
    let breaches =
        crate::space_inventory::breach_rows_for_space(rig.state.as_ref(), &project, &space)
            .unwrap();
    assert_eq!(
        breaches.len(),
        1,
        "breach between the last sample and the close is lost"
    );
    assert_eq!(
        breaches[0].fields.get("resource"),
        Some(&JsonValue::String("memory".into()))
    );
    // Revert check: reading the counters only after the close (or never)
    // finds the quiet sample alone and records nothing.
}

/// The fix path itself — production `close` with no
/// usage file at all, but a live root pid in a real scope whose kernel
/// pids counter already landed. The fallback read through the pid must
/// keep the breach. Fails with the fallback removed (breach lost).
#[cfg(target_os = "linux")]
#[test]
fn r5_close_without_usage_file_live_pid_keeps_breach() {
    let (rig, books, data) = books_fixture();
    let project = rig.request.work.project_id.clone();
    let space = rig.request.work.agent_id.clone();
    assert!(
        crate::space_inventory::read_usage(data.path(), &space).is_none(),
        "this shape has no usage file: the pid fallback is the only read"
    );
    let limits =
        wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("256m", 2, 1.0).unwrap();
    let Some(mut child) = spawn_scoped(limits, "sleep 3 & sleep 3 & sleep 3 & sleep 3") else {
        eprintln!("SKIP: cannot start a scoped process");
        return; // Host without usable scopes: nothing to pin here.
    };
    let root_pid = child.id();
    assert!(root_pid > 1);
    let inner = std::sync::Arc::new(books_inner(false));
    let backend = SpaceBooksBackend::new(inner.clone(), books);
    assert!(matches!(
        backend.spawn(&rig.request),
        BackendLaunchResult::Started(_)
    ));
    let mut breached = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        if let Some(cgroup) = wefton_process::space_observe::scope_cgroup_for_pid(root_pid)
            && wefton_process::space_observe::sample_cgroup(&cgroup)
                .pids_max_events
                .is_some_and(|n| n > 0)
        {
            breached = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(breached, "the real scope really hit its pids limit");
    let mut tree = owned_tree();
    tree.root_pid = root_pid;
    backend.close(&rig.request, &tree).expect("close forwards");
    assert!(child.id() > 1);
    let _ = child.kill();
    let _ = child.wait();
    let breaches =
        crate::space_inventory::breach_rows_for_space(rig.state.as_ref(), &project, &space)
            .unwrap();
    assert_eq!(
        breaches.len(),
        1,
        "close without a usage file but with a live pid keeps the breach"
    );
    assert_eq!(
        breaches[0].fields.get("resource"),
        Some(&JsonValue::String("processes".into()))
    );
}

#[cfg(target_os = "linux")]
fn with_reconcile(
    rig: &crate::app_entry::runtime_test_support::B108Rig,
    data_dir: &std::path::Path,
    space: &str,
) {
    let budget = wefton_isolation_rules::space_budget::resolve(
        &JsonValue::Null,
        None,
        "worker",
        &wefton_isolation_rules::space_budget::HostCaps {
            logical_cpus: 8,
            windows: false,
        },
    )
    .unwrap();
    let _ = crate::space_inventory::reconcile_space(
        rig.state.as_ref(),
        data_dir,
        &rig.request.work.project_id,
        space,
        &budget,
        None,
        books_now_ms(),
        &format!("agent:{space}"),
    );
}

#[cfg(target_os = "linux")]
#[test]
fn r4_live_turn_view_computed_without_reconcile() {
    use wefton_process::space_observe::CgroupSample;
    let (rig, books, data) = books_fixture();
    let project = rig.request.work.project_id.clone();
    let space = rig.request.work.agent_id.clone();
    let inner = std::sync::Arc::new(books_inner(false));
    let backend = SpaceBooksBackend::new(inner.clone(), books);
    assert!(matches!(
        backend.spawn(&rig.request),
        BackendLaunchResult::Started(_)
    ));
    let now_ms = books_now_ms();
    wefton_process::space_observe::write_observation(
        data.path(),
        &space,
        "tree",
        now_ms,
        &CgroupSample {
            memory_current: Some(100),
            memory_peak: Some(200),
            memory_max: Some(6 * 1024 * 1024 * 1024),
            cpu_used_usec: Some(11),
            pids_current: Some(2),
            pids_peak: Some(3),
            pids_max: Some(256),
            oom_kill: Some(0),
            pids_max_events: Some(0),
            ..CgroupSample::default()
        },
        0,
        None,
        false,
        std::path::Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
    )
    .unwrap();
    // Configured memory differs (12g) from started (6g): pending needs no observation gate.
    let stored = JsonValue::Object(
        [(
            "memory".to_string(),
            JsonValue::Object(
                [("worker".to_string(), JsonValue::String("12g".into()))]
                    .into_iter()
                    .collect(),
            ),
        )]
        .into_iter()
        .collect(),
    );
    let view = crate::space_inventory::space_view(
        rig.state.as_ref(),
        data.path(),
        &project,
        &space,
        "worker",
        None,
        &stored,
        None,
        now_ms,
    )
    .unwrap();
    assert_eq!(view.applied.status, "applied");
    assert_eq!(
        view.applied.container_ref.as_deref(),
        Some("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope")
    );
    assert_eq!(view.applied.cpu_enforcement.as_deref(), Some("sampled"));
    assert!(
        view.pending_next_launch,
        "pending must be true during live turn"
    );
    let text = crate::space_inventory::render_text(&project, std::slice::from_ref(&view), false);
    assert!(!text.contains("hard_cap unknown"), "{text}");
    assert!(text.contains("pendingNextLaunch"), "{text}");
}

#[cfg(target_os = "linux")]
#[test]
fn r4_launch_dies_at_once_breaches_not_known() {
    let (rig, books, _data) = books_fixture();
    let project = rig.request.work.project_id.clone();
    let space = rig.request.work.agent_id.clone();
    let inner = std::sync::Arc::new(books_inner(false));
    let backend = SpaceBooksBackend::new(inner.clone(), books);
    assert!(matches!(
        backend.spawn(&rig.request),
        BackendLaunchResult::Started(_)
    ));
    backend.close(&rig.request, &owned_tree()).expect("close");
    let rows = crate::space_inventory::launch_rows_for_space(rig.state.as_ref(), &project, &space)
        .unwrap();
    assert!(rows[0].fields.contains_key("closedAtMs"));
    // No cgroup could be resolved for the fake tree, so breaches are not known, never none.
    assert_eq!(
        rows[0].fields.get("breachesKnown"),
        Some(&JsonValue::Bool(false))
    );
    assert!(
        crate::space_inventory::breach_rows_for_space(rig.state.as_ref(), &project, &space)
            .unwrap()
            .is_empty()
    );
}

/// Spawn one real systemd scope through the shared builder a turn uses.
/// Returns `None` on a host without usable user scopes.
#[cfg(target_os = "linux")]
fn spawn_scoped(
    limits: wefton_isolation_backends::bwrap_launch::ScopeLimits,
    script: &str,
) -> Option<std::process::Child> {
    use std::process::{Command, Stdio};
    let scope = wefton_isolation_backends::bwrap_launch::Scope::detect(
        limits,
        std::time::Duration::from_secs(10),
    )
    .ok()?;
    let mut command = Command::new("/bin/sh");
    command.arg("-c").arg(script);
    // The scope wrapper rebuilds the command: stdio is set after wrapping.
    let mut wrapped = scope.wrap_command(command);
    wrapped
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    wrapped.spawn().ok()
}

#[cfg(target_os = "linux")]
#[test]
fn a_folder_of_the_home_is_named_to_the_leader_and_not_to_the_agent() {
    use wefton_isolation_backends::launch_record::{NOTICE, left_out_all};
    // record_left_out reads the launching home from the environment, like the
    // launch itself: the fixture runs in a child with HOME set to the home.
    if std::env::var_os("WEFTON_TEST_LEFT_OUT_CHILD").is_none() {
        // Not below /tmp, which no view treats as a home.
        let base = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let root = base.path().canonicalize().unwrap();
        let (home, data) = (root.join("home"), root.join("data"));
        let (tools, project) = (home.join(".asdf"), home.join("project"));
        for folder in [&data, &tools, &project] {
            std::fs::create_dir_all(folder).unwrap();
        }
        // The project uses asdf (rows apply by project use, not always).
        std::fs::write(project.join(".tool-versions"), "nodejs 20.0.0\n").unwrap();
        // The leader's own red list refuses the tool row: the launch names it
        // instead of bringing it in.
        std::fs::write(data.join("red-list.txt"), "~/.asdf\n").unwrap();
        let status = wefton_testkit::command_from(std::env::current_exe().unwrap())
            .args([
                "app_entry::n01_process::tests::a_folder_of_the_home_is_named_to_the_leader_and_not_to_the_agent",
                "--exact",
            ])
            .env("HOME", &home)
            .env("WEFTON_TEST_LEFT_OUT_CHILD", &root)
            .status()
            .unwrap();
        assert!(status.success(), "child failed: {status}");
        return;
    }
    let root = std::path::PathBuf::from(std::env::var_os("WEFTON_TEST_LEFT_OUT_CHILD").unwrap());
    let (home, data) = (root.join("home"), root.join("data"));
    let (tools, project) = (home.join(".asdf"), home.join("project"));
    let homes = [home.to_str().unwrap().to_owned()];
    let policy = policy(vec![project.to_str().unwrap().to_owned()]);
    // Nothing was put back: the launch left out all it wanted.
    record_left_out(&policy, &homes, &data, "agent_a", &[], &[], None);
    let leader: Vec<_> = left_out_all(&data)
        .into_iter()
        .map(|row| row["path"].clone())
        .collect();
    assert!(
        leader.contains(&project.display().to_string()),
        "{leader:?}"
    );
    assert!(
        leader.contains(&tools.display().to_string()),
        "a refused tool row is named to the leader: {leader:?}"
    );
    let agent = std::fs::read_to_string(data.join(NOTICE).join("agent_a")).unwrap();
    assert_eq!(agent, format!("{}\n", project.display()));
}

#[cfg(target_os = "linux")]
#[test]
fn left_out_is_computed_from_every_planner_root() {
    use wefton_isolation_backends::launch_record::left_out_all;
    // Not below /tmp, which no view treats as a home.
    let base = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let root = base.path().canonicalize().unwrap();
    let (home, data) = (root.join("home"), root.join("data"));
    let (reference, extra) = (home.join("reference"), home.join("extra"));
    for folder in [&data, &reference, &extra] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let homes = [home.to_str().unwrap().to_owned()];
    // No approved or git-metadata root at all: with the old approved-only
    // recomputation nothing would be recorded here.
    let mut policy = policy(Vec::new());
    policy.reference_roots = vec![reference.display().to_string()];
    policy.data_mounts = vec![extra.display().to_string()];
    // Nothing was put back: the launch left out all it wanted.
    record_left_out(&policy, &homes, &data, "agent_a", &[], &[], None);
    let leader: Vec<_> = left_out_all(&data)
        .into_iter()
        .map(|row| row["path"].clone())
        .collect();
    assert!(
        leader.contains(&reference.display().to_string()),
        "{leader:?}"
    );
    assert!(leader.contains(&extra.display().to_string()), "{leader:?}");
}

#[cfg(target_os = "linux")]
#[test]
// gitrepo-reviewed: the_factory_hands_git_identity_to_the_launch_owner
fn the_factory_hands_git_identity_to_the_launch_owner() {
    // Through a real bind: the planned project root gets a distinctive git
    // identity, and the environment bind hands its owner must carry exactly
    // those values (not the neutral fallback, not this machine's own git
    // settings). Removing the handover leaves an empty map behind.
    use crate::app_entry::runtime_test_support as support;
    use wefton_execution_ports::isolation_backend::RetainedBackendFactory;
    let rig = support::b108_rig("bubblewrap");
    let root = rig
        .request
        .policy
        .approved_root_identities
        .first()
        .cloned()
        .expect("the plan approves a project root");
    let git = |args: &[&str]| {
        assert!(
            std::process::Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .status()
                .expect("git runs")
                .success(),
            "git {args:?} in {root}"
        );
    };
    git(&["init", "-q"]);
    git(&["config", "user.name", "Owner Env"]);
    git(&["config", "user.email", "owner-env@wefton.invalid"]);
    support::take_owner_environment();
    let factory = BubblewrapFactory::new(
        rig.state.clone(),
        rig.filesystem.clone(),
        rig.services.clone(),
    );
    factory
        .bind(&rig.request, rig.owner.clone(), rig.process.clone())
        .expect("the admitted data dir binds the bubblewrap backend");
    let recorded =
        support::take_owner_environment().expect("bind hands an environment to its owner");
    assert_eq!(
        recorded.get("GIT_AUTHOR_NAME").map(String::as_str),
        Some("Owner Env"),
        "{recorded:?}"
    );
    assert_eq!(
        recorded.get("GIT_COMMITTER_EMAIL").map(String::as_str),
        Some("owner-env@wefton.invalid"),
        "{recorded:?}"
    );
    assert_eq!(
        recorded,
        wefton_execution_ports::git_identity::launch_env(
            &wefton_process::worktree_git::launch_identity(
                &wefton_foundation::git_repo::GitRepo::project_record_or_legacy(
                    None,
                    std::path::Path::new(&root),
                ),
                "agent"
            )
        ),
        "the owner carries the project's git identity"
    );
}

/// A chosen failover account resolves its login
/// from its own folder only: the turn gets empty variables, so nothing
/// of the person's ambient environment is mixed in. The ambient variable
/// is set so the test also fails on a machine without one.
#[test]
#[allow(unsafe_code)]
fn failover_login_vars_are_empty() {
    let _held = FAILOVER_ENV_LOCK.lock().unwrap();
    let previous = std::env::var_os("CURSOR_CONFIG_DIR");
    // SAFETY: FAILOVER_ENV_LOCK is held, and no other test in this
    // binary sets CURSOR_CONFIG_DIR.
    unsafe {
        std::env::set_var(
            "CURSOR_CONFIG_DIR",
            std::env::temp_dir().join("wefton-failover-vars-scan"),
        );
    }
    let got = login_vars_for_failover(&Some(std::path::PathBuf::from("/accounts/a")));
    // SAFETY: same lock, same variable this test set itself.
    unsafe {
        if let Some(value) = previous {
            std::env::set_var("CURSOR_CONFIG_DIR", value);
        } else {
            std::env::remove_var("CURSOR_CONFIG_DIR");
        }
    }
    assert_eq!(
        got,
        wefton_execution_ports::person_login::PersonVars::none(),
    );
}

static FAILOVER_ENV_LOCK: Mutex<()> = Mutex::new(());

/// Without a failover account the turn resolves with the launching
/// process's own variables, as the person's own commands see them.
#[test]
#[allow(unsafe_code)]
fn no_failover_keeps_the_process_variables() {
    let _held = FAILOVER_ENV_LOCK.lock().unwrap();
    let sentinel = std::env::temp_dir().join("wefton-failover-vars-scan");
    let previous = std::env::var_os("CURSOR_CONFIG_DIR");
    // SAFETY: FAILOVER_ENV_LOCK is held, and no other test in this
    // binary sets CURSOR_CONFIG_DIR; only that field is asserted, so a
    // concurrent write to another variable cannot flake this test.
    unsafe {
        std::env::set_var("CURSOR_CONFIG_DIR", &sentinel);
    }
    let got = login_vars_for_failover(&None);
    // SAFETY: same lock, same variable this test set itself.
    unsafe {
        if let Some(value) = previous {
            std::env::set_var("CURSOR_CONFIG_DIR", value);
        } else {
            std::env::remove_var("CURSOR_CONFIG_DIR");
        }
    }
    assert_eq!(got.cursor_config_dir, Some(sentinel));
}

/// Finding 1, worker shape: the planner grants the state identity, so the
/// scan walks the own state below the `agent-state` top and masks inside.
/// Without the grant the skip hides the decoy (red before).
#[test]
fn masktwo_planner_worker_state_identity_inner_listed() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let home = root.path().join("home");
    let work = data.join("worktrees/own");
    let state = data.join("agent-state/own");
    for dir in [&home, &work, &state] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(work.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::create_dir_all(state.join("nested")).unwrap();
    std::fs::write(state.join("nested/auth.json"), "decoy-sign-in\n").unwrap();
    let data = data.canonicalize().unwrap();
    let home = home.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();
    let state = state.canonicalize().unwrap();
    let mut request = spawn_request(vec![work.display().to_string()]);
    request.policy.state_identity = state.display().to_string();
    let homes = vec![home.display().to_string()];
    let inputs = wefton_isolation_rules::mount_plan::HostMaskInputs {
        user_homes: &homes,
        data_dir: data.to_str().unwrap(),
        login_dirs: &[],
        host_login_dir: None,
    };
    let masks = plan_host_masks(&request.policy, &inputs, &[]).unwrap();
    assert!(
        masks
            .iter()
            .any(|mask| mask.path == state.join("nested/auth.json")),
        "worker state decoy not listed: {}",
        masks.len()
    );
}

/// Finding 1, reviewer shape: review roots and the state identity are
/// both granted, so both are walked and masked inside.
#[test]
fn masktwo_planner_reviewer_roots_and_state_inner_listed() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let home = root.path().join("home");
    let work = data.join("worktrees/own");
    let state = data.join("agent-state/own");
    let scratch = data.join("review-copies/rev1/scratch");
    for dir in [&home, &work, &state, &scratch] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(work.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::create_dir_all(state.join("nested")).unwrap();
    std::fs::write(state.join("nested/auth.json"), "decoy-sign-in\n").unwrap();
    std::fs::create_dir_all(scratch.join("nested")).unwrap();
    std::fs::write(scratch.join("nested/auth.json"), "SCRATCH-AUTH-SECRET\n").unwrap();
    let data = data.canonicalize().unwrap();
    let home = home.canonicalize().unwrap();
    let work = work.canonicalize().unwrap();
    let state = state.canonicalize().unwrap();
    let scratch = scratch.canonicalize().unwrap();
    let mut request = spawn_request(vec![work.display().to_string()]);
    request.policy.state_identity = state.display().to_string();
    request.policy.review_roots = vec![scratch.display().to_string()];
    let homes = vec![home.display().to_string()];
    let inputs = wefton_isolation_rules::mount_plan::HostMaskInputs {
        user_homes: &homes,
        data_dir: data.to_str().unwrap(),
        login_dirs: &[],
        host_login_dir: None,
    };
    let masks = plan_host_masks(&request.policy, &inputs, &[]).unwrap();
    assert!(
        masks
            .iter()
            .any(|mask| mask.path == state.join("nested/auth.json")),
        "reviewer state decoy not listed: {}",
        masks.len()
    );
    assert!(
        masks
            .iter()
            .any(|mask| mask.path == scratch.join("nested/auth.json")),
        "reviewer scratch secret not listed: {}",
        masks.len()
    );
}
