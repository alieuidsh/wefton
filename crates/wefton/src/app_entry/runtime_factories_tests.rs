use super::super::native_runtime_router::{NativeRpcRouter, TransportMaker};
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(target_os = "linux")]
use wefton_contracts::turn_contract::TurnEventKind;
use wefton_contracts::{
    launch_scope::LaunchScope,
    steer::{SteerOutcome, SteerRequest},
    turn_contract::{
        CancellationRequest, CleanupStatus, CloseRequest, CloseResult, TurnEvent, TurnRequest,
        TurnResult,
    },
};
use wefton_contracts::{
    platform_policy_records::*,
    platform_records::*,
    platform_tree_records::*,
    proto_vocab::ContextPolicy,
    steer::SteerStatus,
    turn_contract::{CancellationReason, TurnDeadline, TurnStatus, TurnTimeouts},
};
#[cfg(target_os = "linux")]
use wefton_execution_ports::process::SpawnOutcome;
use wefton_execution_ports::transport::RetainedRuntimeBinding;
use wefton_execution_ports::{
    isolation_backend::RetainedBackend,
    transport::{RuntimeOpenRequest, RuntimeWriteAccess, TransportPort},
};
use wefton_execution_ports::{
    isolation_backend::{BoundedExecResult, IsolationBackend, NetworkApplyResult},
    process::{ChildHandle, ProcessPort, ProcessSpawnRequest},
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[path = "runtime_factories_progress_tests.rs"]
mod progress;

#[path = "runtime_factories_oneshot_progress_tests.rs"]
mod oneshot_progress;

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
#[derive(Default)]
struct Backend(Mutex<Option<ChildHandle>>);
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
    fn outer_bubblewrap_verified(&self, started: &StartedTree) -> bool {
        self.0.lock().unwrap().as_ref().is_some_and(|child| child.tree == started.tree)
    }
    fn take_stdio(&self, _: &BackendSpawnRequest, tree: &ProcessTreeIdentity, _: &[String]) -> Result<ChildHandle, WeftonError> {
        self.0.lock().unwrap().take().filter(|c| c.tree == *tree).ok_or_else(unavailable)
    }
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
    RetainedRuntimeBinding::new(Arc::new(Backend::default()), request, started())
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
    steers: AtomicUsize,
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
            steers: AtomicUsize::new(0),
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
    fn steer(&self, _: &SteerRequest) -> Result<SteerOutcome, WeftonError> { self.steers.fetch_add(1, Ordering::SeqCst); Ok(SteerOutcome { status: SteerStatus::Accepted, turn_id: None }) }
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
    (
        NativeRpcRouter::with_runtime_maker("openai.codex".into(), Box::new(maker)),
        made,
    )
}

struct Factory {
    id: &'static str,
    fake: Arc<Fake>,
    made: Arc<AtomicUsize>,
}
impl RuntimeTransportFactory for Factory {
    fn runtime_id(&self) -> &str {
        self.id
    }
    fn maker(&self) -> Box<dyn TransportMaker> {
        Box::new(Maker {
            queue: Mutex::new(vec![self.fake.clone()]),
            made: self.made.clone(),
        })
    }
}
fn factory(
    id: &'static str,
) -> (
    Box<dyn RuntimeTransportFactory>,
    Arc<Fake>,
    Arc<AtomicUsize>,
) {
    let fake = Fake::new("same");
    let made = Arc::new(AtomicUsize::new(0));
    (
        Box::new(Factory {
            id,
            fake: fake.clone(),
            made: made.clone(),
        }),
        fake,
        made,
    )
}
fn request(id: &str) -> RuntimeOpenRequest {
    let mut req = open_request("agent-fixture", false);
    req.runtime_id = id.into();
    let mut spawn = spawn_request(Vec::new());
    spawn.work.runtime_id = id.into();
    req.retained_backend = Some(RetainedRuntimeBinding::new(
        Arc::new(Backend::default()),
        spawn,
        started(),
    ));
    req
}
fn two() -> (
    RuntimeFactoryRegistry,
    Arc<Fake>,
    Arc<Fake>,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
) {
    let mut r = RuntimeFactoryRegistry::default();
    let (a, af, am) = factory("rt.a");
    let (b, bf, bm) = factory("rt.b");
    r.register(a).unwrap();
    r.register(b).unwrap();
    (r, af, bf, am, bm)
}
fn select<'a>(r: &'a [Arc<dyn TransportPort>], id: &str) -> &'a dyn TransportPort {
    wefton_sessions::session_command::transport_map::select(r, id).unwrap()
}
#[test]
fn rt4_open_routes_by_runtime_id() {
    let (r, _, b, am, bm) = two();
    let routers = r.routers();
    let target = select(&routers, "rt.b");
    assert_eq!(target.open_runtime(&request("rt.b")).unwrap(), "same");
    target
        .send_turn(&turn_request("same", "agent-fixture", "turn"), &mut |_| {})
        .unwrap();
    assert_eq!(am.load(Ordering::SeqCst), 0);
    assert_eq!(bm.load(Ordering::SeqCst), 1);
    assert_eq!(b.turns.load(Ordering::SeqCst), 1);
}
#[test]
fn rt4_unknown_runtime_not_found() {
    let (r, _, _, _, _) = two();
    let routers = r.routers();
    let e = wefton_sessions::session_command::transport_map::select(&routers, "rt.c")
        .err()
        .unwrap();
    assert_eq!(e.code, ErrorCode::NotFound);
    assert_eq!(
        reason_of(&e),
        Some(&JsonValue::String("runtime_transport_missing".into()))
    );
}
#[test]
fn rt4_duplicate_or_empty_id_refused() {
    let (mut r, _, _, _, _) = two();
    assert!(r.register(factory("rt.a").0).is_err());
    assert!(r.register(factory("").0).is_err());
    assert_eq!(
        r.routers()
            .iter()
            .map(|x| x.runtime_id().unwrap())
            .collect::<Vec<_>>(),
        vec!["rt.a", "rt.b"]
    );
}
#[test]
fn rt4_router_refuses_foreign_runtime() {
    let (r, _, _, am, _) = two();
    let routers = r.routers();
    let target = select(&routers, "rt.a");
    for e in [
        target.open_runtime(&request("rt.b")).unwrap_err(),
        target.resume_runtime("same", &request("rt.b")).unwrap_err(),
    ] {
        assert_eq!(e.code, ErrorCode::NotFound);
        assert_eq!(
            reason_of(&e),
            Some(&JsonValue::String("runtime_mismatch".into()))
        );
    }
    assert_eq!(am.load(Ordering::SeqCst), 0);
}
#[test]
fn rt4_same_session_id_two_runtimes_isolated() {
    let (r, a, b, _, _) = two();
    let routers = r.routers();
    for id in ["rt.a", "rt.b"] {
        select(&routers, id).open_runtime(&request(id)).unwrap();
    }
    select(&routers, "rt.a")
        .steer(&SteerRequest {
            runtime_session_id: "same".into(),
            text: "x".into(),
            expected_turn_id: None,
        })
        .unwrap();
    assert_eq!(a.steers.load(Ordering::SeqCst), 1);
    assert_eq!(b.steers.load(Ordering::SeqCst), 0);
}
#[test]
fn rt4_error_text_names_reason_only() {
    let (r, _, _, _, _) = two();
    let routers = r.routers();
    let missing = wefton_sessions::session_command::transport_map::select(&routers, "rt.c")
        .err()
        .unwrap();
    let mismatch = select(&routers, "rt.a")
        .open_runtime(&request("rt.b"))
        .unwrap_err();
    for (error, reason) in [
        (missing, "runtime_transport_missing"),
        (mismatch, "runtime_mismatch"),
    ] {
        let details: std::collections::BTreeMap<_, _> = error
            .details
            .iter()
            .map(|(k, v)| {
                let JsonValue::String(v) = v else {
                    panic!("expected string detail")
                };
                (k, v)
            })
            .collect();
        let text = format!(
            "{} {}",
            error.message,
            serde_json::to_string(&details).unwrap()
        );
        assert!(text.contains(reason), "{text}");
        assert!(!text.contains("/host/worktree"));
        assert!(!text.contains("project-fixture"));
        assert!(!text.contains("agent-fixture"));
        assert!(!text.contains("session-fixture"));
    }
}

fn production_inputs(root: &std::path::Path) -> wefton_execution_ports::compose::ExecutionInputs {
    use wefton_feature_ports::{
        commands::GlobalContext,
        compose::{ServiceGraphProfile, service_graph_with_profile, service_handles},
    };
    if !root.join("sandbox.json").exists() {
        std::fs::write(root.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    }
    let context = GlobalContext {
        data_dir: root.into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
    let handles = Arc::new(service_handles(&graph));
    let (state, _) = super::super::state_inputs::state_inputs(&context, &handles).unwrap();
    super::super::execution_inputs::create(&handles, &context, &state, None)
        .unwrap()
        .0
}
#[cfg(not(feature = "test-runtime"))]
#[test]
fn rt4_production_registers_codex_and_muse() {
    let root = tempfile::tempdir().unwrap();
    let inputs = production_inputs(root.path());
    assert_eq!(
        inputs
            .transports
            .iter()
            .map(|transport| transport.runtime_id().unwrap())
            .collect::<Vec<_>>(),
        vec![
            "openai.codex",
            "meta.muse",
            "xai.grok",
            "pi.pi",
            "github.copilot"
        ]
    );
}

fn muse_manifest() -> JsonValue {
    wefton_transports::session_oneshot::manifest_transport("meta.muse").unwrap()
}

#[derive(Default)]
struct RefusedProcess(AtomicUsize);
impl wefton_execution_ports::process::ProcessPort for RefusedProcess {
    fn wait_exit(
        &self,
        _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        Err(unavailable())
    }
    fn spawn_detached(
        &self,
        _: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        Err(unavailable())
    }
    fn spawn(
        &self,
        _: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(unavailable())
    }
    fn check_fresh_identity(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        Err(unavailable())
    }
    fn sample_activity(
        &self,
        _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(unavailable())
    }
    fn close_tree(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Err(unavailable())
    }
}

struct MuseOneShotFactory {
    manifest: JsonValue,
}
struct MuseOneShotMaker {
    manifest: JsonValue,
}
impl TransportMaker for MuseOneShotMaker {
    fn make(&self, request: &RuntimeOpenRequest) -> Result<Arc<dyn TransportPort>, WeftonError> {
        use wefton_transports::session_oneshot::{OneShotSessionOptions, open_one_shot_transport};
        let options = OneShotSessionOptions {
            cwd: request.cwd.clone(),
            model: request.model.as_ref().map(|id| id.as_str().to_owned()),
            effort: request.effort.clone(),
            options: std::collections::BTreeMap::new(),
            placeholders: std::collections::BTreeMap::new(),
            instructions: None,
            recap: None,
            write: matches!(request.write_access, RuntimeWriteAccess::Write),
            conversation: false,
            resume: None,
        };
        Ok(Arc::new(open_one_shot_transport(
            Arc::new(RefusedProcess::default()),
            Default::default(),
            self.manifest.clone(),
            options,
        )?))
    }
}
impl RuntimeTransportFactory for MuseOneShotFactory {
    fn runtime_id(&self) -> &str {
        "meta.muse"
    }
    fn maker(&self) -> Box<dyn TransportMaker> {
        Box::new(MuseOneShotMaker {
            manifest: self.manifest.clone(),
        })
    }
}

#[cfg(not(feature = "test-runtime"))]
#[test]
fn rt24_production_registry_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let inputs = production_inputs(root.path());
    assert_eq!(inputs.transports.len(), 5);
    assert_eq!(inputs.transports[0].runtime_id(), Some("openai.codex"));
    assert_eq!(inputs.transports[1].runtime_id(), Some("meta.muse"));
    assert_eq!(inputs.transports[2].runtime_id(), Some("xai.grok"));
    assert_eq!(inputs.transports[3].runtime_id(), Some("pi.pi"));
    // The generic ACP factory is appended; existing order unchanged.
    assert_eq!(inputs.transports[4].runtime_id(), Some("github.copilot"));
    let mut registry = RuntimeFactoryRegistry::default();
    registry
        .register(Box::new(MuseOneShotFactory {
            manifest: muse_manifest(),
        }))
        .unwrap();
    assert!(
        registry
            .register(Box::new(MuseOneShotFactory {
                manifest: muse_manifest(),
            }))
            .is_err()
    );
    let routers = registry.routers();
    assert_eq!(
        routers
            .iter()
            .map(|transport| transport.runtime_id().unwrap())
            .collect::<Vec<_>>(),
        vec!["meta.muse"]
    );
    let target =
        wefton_sessions::session_command::transport_map::select(&routers, "meta.muse").unwrap();
    assert!(
        !target
            .open_runtime(&request("meta.muse"))
            .unwrap()
            .is_empty()
    );
}
#[test]
fn rt4_registration_order_codex_first() {
    let root = tempfile::tempdir().unwrap();
    let inputs = production_inputs(root.path());
    let mut registry = RuntimeFactoryRegistry::default();
    registry
        .register(Box::new(CodexFactory {
            process: inputs.process,
            parent: inputs.child_environment,
            clock: inputs.clock,
            probe: inputs.runtime_probe_inputs,
            admitted: wefton_transports::session_rpc::reviewed_codex_identity(),
        }))
        .unwrap();
    registry.register(factory("rt.a").0).unwrap();
    registry.register(factory("rt.b").0).unwrap();
    assert!(registry.register(factory("openai.codex").0).is_err());
    let routers = registry.routers();
    assert_eq!(
        routers
            .iter()
            .map(|t| t.runtime_id().unwrap())
            .collect::<Vec<_>>(),
        vec!["openai.codex", "rt.a", "rt.b"]
    );
}

use wefton_execution_ports::process::ChildExit;
struct RefusingPort;
impl ProcessPort for RefusingPort {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        Err(unavailable())
    }
    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        Err(unavailable())
    }
    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        Err(unavailable())
    }
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        Err(unavailable())
    }
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(unavailable())
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Err(unavailable())
    }
}
include!("runtime_factory_catalog_tests.rs");
include!("generic_acp_factory_tests.rs");
