#![cfg(target_os = "linux")]

use crate::app_entry;

#[allow(dead_code, unused_imports)]
#[path = "../../../sessions/tests/it/run_host_launch_support/adapters.rs"]
mod adapters;
#[allow(dead_code, unused_imports)]
#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;
#[allow(dead_code, unused_imports)]
#[path = "../../../sessions/tests/it/run_host_launch_support/mod.rs"]
mod run_host_launch_support;
#[allow(dead_code, unused_imports)]
mod host_owners {
    use std::time::UNIX_EPOCH;
    use wefton_contracts::{
        proto_envelope as pe, usage_outcome_records as uo, usage_records as ucr,
    };
    use wefton_feature_ports::{
        agents as ag, messages as me, plugins as pl, projects as pr, sessions as se,
    };
    use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
    type R<T> = Result<T, WeftonError>;
    fn unsupported() -> WeftonError {
        WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "unused fixture operation".into(),
            details: Default::default(),
        }
    }
    macro_rules! stubs {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => { $(fn $name(&self, $($arg:$ty),*) -> $ret { let _ = ($($arg,)*); Err(unsupported()) })* };
}
    struct FixtureLock(std::sync::Arc<std::sync::atomic::AtomicBool>);
    impl ag::AgentLockHandle for FixtureLock {
        fn path(&self) -> std::path::PathBuf {
            "/fixture/locks/p1-a1".into()
        }
        fn token(&self) -> String {
            "fixture-token".into()
        }
        fn lost(&self) -> bool {
            self.0.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn is_held(&self) -> bool {
            true
        }
        fn heartbeat(&self) -> R<()> {
            Ok(())
        }
        fn release(self: Box<Self>) -> R<()> {
            Ok(())
        }
    }
    pub struct Owners {
        pub runtime: String,
        pub lost: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }
    #[rustfmt::skip]
impl pr::ProjectService for Owners {
    stubs! {
    fn worktrees(project_id: &str) -> Result<Vec<pr::WorktreeRecord>, WeftonError>;
    fn select_environment(project_id: &str) -> Result<pr::EnvironmentSelection, WeftonError>;
    fn set_sandbox(request: &pr::SandboxSetRequest, mutate: Option<&mut pr::SandboxMutation>)
        -> Result<pr::ProjectSandbox, WeftonError>;
    fn active_worktree_count(project_id: &str) -> Result<usize, WeftonError>;
    fn open_project(name: &str, repo: Option<&str>, policy: Option<JsonValue>, actor: &str)
        -> Result<pr::ProjectRecord, WeftonError>;
    fn get_project(project_id: &str) -> Result<pr::ProjectRecord, WeftonError>;

    }
    fn projects(&self) -> R<Vec<pr::ProjectRecord>> { Ok(vec![pr::ProjectRecord { id: "project_0123456789abcdef0123456789abcdef".into(), name: "project".into(), repo: None, policy: JsonValue::Null, created_at: UNIX_EPOCH }]) }
    fn effective_project_limits(&self, _: &str) -> R<JsonValue> { Ok(JsonValue::Object(Default::default())) }
}
    #[rustfmt::skip]
impl ag::AgentService for Owners {
    stubs! {
    fn roster(project_id: &str) -> Result<Vec<ag::AgentRosterEntry>, WeftonError>;
    fn current_leader(project_id: &str) -> Result<Option<String>, WeftonError>;
    fn admitted_work(project_id: &str) -> Result<Vec<ag::AdmittedWorkSummary>, WeftonError>;
    fn bindings(project_id: &str) -> Result<Vec<ucr::UsageBinding>, WeftonError>;
    fn capabilities(runtime_id: &str) -> Result<Vec<ucr::RuntimeCapabilityRecord>, WeftonError>;
    fn list_agent_rows(_project_id: &str, _status: Option<&str>, _role: Option<&str>, _all:
        bool) -> Result<Vec<JsonValue>, WeftonError>;
    fn spawn_agent(_request: &ag::SpawnRequest) -> Result<JsonValue, WeftonError>;
    fn retire_agent(_request: &ag::RetireRequest) -> Result<Vec<JsonValue>, WeftonError>;
    fn get_agent_refs(_agent_id: &str) -> Result<Vec<JsonValue>, WeftonError>;
    fn inspect_agent(_agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError>;
    fn leader_status(_project_id: &str) -> Result<JsonValue, WeftonError>;
    fn transfer_leadership(_project_id: &str, _actor: &str, _target_agent_id: &str,
        _expected_epoch: u64) -> Result<JsonValue, WeftonError>;
    fn insights_for(_project_id: &str, _actor: &str, _since: Option<&str>, _group_by:
        &[String], _min_sample: u64) -> Result<JsonValue, WeftonError>;
    fn say_agent(_request: &me::SayRequest) -> Result<JsonValue, WeftonError>;
    fn ask_agent(_request: &se::AskRequest) -> Result<JsonValue, WeftonError>;
    fn begin_ask(_request: &se::AskRequest) -> Result<JsonValue, WeftonError>;
    fn wait_run(_run_id: &str, _timeout: std::time::Duration) -> Result<JsonValue, WeftonError>;
    fn agent_runs(_agent: Option<&str>, _project_id: Option<&str>, _finalize: Option<&str>,
        _actor: Option<&str>, _force: bool, _reason: Option<&str>) -> Result<Vec<JsonValue>,
        WeftonError>;
    fn request_status(_project_id: &str, _request_message_id: &str) -> Result<JsonValue, WeftonError>;
    fn runner_status(_project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError>;
    fn active_worktree_count(project_id: &str) -> Result<usize, WeftonError>;
    }
    fn wait_agent_lock(&self, _: &ag::AgentLockRequest, _: std::time::Duration) -> R<Box<dyn ag::AgentLockHandle>> { Ok(Box::new(FixtureLock(self.lost.clone()))) }
    fn get_agent(&self, _: &str) -> R<JsonValue> { Ok(JsonValue::Object([("id".into(), JsonValue::String("agent_0123456789abcdef0123456789abcdef".into())), ("status".into(), JsonValue::String("IDLE".into())), ("projectId".into(), JsonValue::String("project_0123456789abcdef0123456789abcdef".into())), ("runtimePluginId".into(), JsonValue::String(self.runtime.clone())), ("role".into(), JsonValue::String("worker".into())), ("modelId".into(), JsonValue::String("gpt-5.6-terra".into())), ("effort".into(), JsonValue::String("medium".into())), ("worktree".into(), JsonValue::String("/fixture/work".into()))].into())) }
    fn resolve_agent_id(&self, _: &str, _: Option<&str>) -> R<String> { Ok("agent_0123456789abcdef0123456789abcdef".into()) }
}
    #[rustfmt::skip]
impl me::MessageService for Owners {
    stubs! {
    fn tasks(project_id: &str) -> Result<Vec<me::TaskSummary>, WeftonError>;
    fn queued_tasks(project_id: &str) -> Result<Vec<me::TaskSummary>, WeftonError>;
    fn eligibility(project_id: &str, evaluated_bindings: &[String], evaluation_id: &str) ->
        Result<ucr::EligibilitySnapshot, WeftonError>;
    fn accept_notice(candidate: &uo::UsageNoticeCandidate) -> Result<
        uo::UsageDeliveryReceipt, WeftonError>;
    fn receipt(key: &uo::UsageNoticeKey) -> Result<uo::UsageDeliveryReceipt, WeftonError>;
    fn escalate_wake(intent: &uo::WakeEscalationIntent) -> Result<uo::UsageDeliveryReceipt, WeftonError>;
    fn settle(task_id: &str) -> Result<me::SettlementResult, WeftonError>;
    fn send(input: &pe::EnvelopeInput) -> Result<pe::Envelope, WeftonError>;
    fn get_task(_task_id: &str) -> Result<JsonValue, WeftonError>;
    fn create_task(_project_id: &str, _actor: &str, _description: &str, _acceptance_criteria:
        &[String], _dependencies: &[String], _assignee_agent_id: Option<&str>) ->
        Result<JsonValue, WeftonError>;
    fn delegate_task(_task_id: &str, _actor: &str, _agent_id: &str) -> Result<JsonValue, WeftonError>;
    fn report_task(_task_id: &str, _actor: &str, _artifacts: &[JsonValue], _checks:
        &[JsonValue], _summary: Option<&str>) -> Result<JsonValue, WeftonError>;
    fn cancel_task(_task_id: &str, _actor: &str) -> Result<JsonValue, WeftonError>;
    fn list_tasks(_project_id: &str) -> Result<Vec<JsonValue>, WeftonError>;
    fn inbox(_agent_id: &str, _cursor: u64, _limit: u32) -> Result<JsonValue, WeftonError>;
    fn withdraw_message(_message_id: &str, _actor: &str, _reason: &str) -> Result<JsonValue, WeftonError>;
    fn say_agent(_request: &me::SayRequest) -> Result<JsonValue, WeftonError>;
    fn wait_for_events(_request: &me::WaitRequest) -> Result<JsonValue, WeftonError>;
    }
    fn queue(&self, _: &str, _: &str, _: u64, _: u32) -> R<JsonValue> { Ok(JsonValue::Object([("items".into(), JsonValue::Array(vec![JsonValue::Object([("id".into(), JsonValue::String("m1".into())), ("status".into(), JsonValue::String("QUEUED".into())), ("consuming".into(), JsonValue::Bool(false))].into())])), ("nextCursor".into(), JsonValue::Number(JsonNumber::Unsigned(1)))].into())) }
    fn advance_delivery(&self, _: &str, _: &str, _: wefton_contracts::proto_vocab::DeliveryState, _: Option<&str>) -> R<JsonValue> { Ok(JsonValue::Null) }
}
    #[rustfmt::skip]
impl pl::PluginService for Owners {
    fn manifest_inventory(&self) -> R<Vec<pl::ManifestEntry>> { Ok(vec![pl::ManifestEntry { id: self.runtime.clone(), state: wefton_contracts::proto_vocab::PluginState::Installed, path: None, plugin_version: "1".into(), digest: "fixture".into(), command: None, serve: false, report_tested_at: None, report_status: None, fixture: true, manifest: JsonValue::Object(Default::default()) }]) }
    fn approve(&self, _: &str) -> R<pl::ManifestEntry> { Err(unsupported()) }
    fn probe(&self, _: &str) -> R<pl::ProbeReport> { Err(unsupported()) }
}
}

use run_host_launch_support::{AllowAll, FixedClock};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::platform_policy_records::*;
use wefton_contracts::platform_records::*;
use wefton_contracts::platform_tree_records::*;
use wefton_execution_ports::isolation_backend::{
    BoundedExecResult, IsolationBackend, NetworkApplyResult, RetainedBackend,
    RetainedBackendFactory,
};
use wefton_execution_ports::process::{ChildHandle, ProcessPort};
use wefton_execution_ports::transport::{
    LaunchScope, RuntimeOpenRequest, RuntimeWriteAccess, ScopedRuntimeProbeContext,
    ScopedRuntimeProbeInputPort, TransportPort,
};
use wefton_feature_ports::compose::{
    BoundService, ServiceSlot, bind_service, bound_service, open_service_graph, service_graph,
    service_handles,
};
use wefton_feature_ports::isolation::RetainedLaunchOwner;
use wefton_feature_ports::sessions::SessionHostRequest;
use wefton_feature_ports::updates::UpdateService;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_sessions::retained_plan::{RetainedLaunchNeed, RetainedLaunchPlanner};
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StatePorts, StorePort, StoredRecord, VersionedPatch,
};

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";
const AGENT: &str = "agent_0123456789abcdef0123456789abcdef";
const HASH: &str = "ABCDEF0123456789abcdef0123456789ABCDEF0123456789abcdef0123456789";

fn error(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: "fixture".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

fn reason(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        other => format!("<no reason: {other:?}>"),
    }
}

fn detail(error: &WeftonError, key: &str) -> Option<String> {
    match error.details.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    }
}

#[derive(Clone, Copy, Default)]
enum Spawn {
    #[default]
    Started,
    Refused,
    Pending,
}

#[derive(Clone, Copy, Default)]
enum Close {
    #[default]
    Closed,
    Mismatch,
    Fails,
}

#[derive(Default)]
struct Shared {
    events: Mutex<Vec<String>>,
    requests: Mutex<Vec<RuntimeOpenRequest>>,
    open_fails: AtomicBool,
    slow_runtime_id: AtomicBool,
    bind_fails: AtomicBool,
    lose_lock: AtomicBool,
    outer_verified: AtomicBool,
    spawn: Mutex<Spawn>,
    close: Mutex<Close>,
    /// When set, run the same request again with this spawn outcome.
    retry: Mutex<Option<Spawn>>,
}

impl Shared {
    fn event(&self, name: &str) {
        self.events.lock().unwrap().push(name.into());
    }
    fn events(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
    }
    fn count(&self, name: &str) -> usize {
        self.events().iter().filter(|e| *e == name).count()
    }
}

struct Transport(Arc<Shared>);

impl TransportPort for Transport {
    fn runtime_id(&self) -> Option<&str> {
        if self.0.slow_runtime_id.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(700));
        }
        Some("openai.codex")
    }
    fn open_runtime(&self, request: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        self.0.event("open");
        self.0.requests.lock().unwrap().push(request.clone());
        if self.0.open_fails.load(Ordering::SeqCst) {
            return Err(error(ErrorCode::Unsupported, "fixture_open_failure"));
        }
        Ok("fixture-runtime-session".into())
    }
    fn resume_runtime(
        &self,
        id: &str,
        request: &RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        self.0.requests.lock().unwrap().push(request.clone());
        Ok(id.into())
    }
    fn send_turn(
        &self,
        _: &wefton_contracts::turn_contract::TurnRequest,
        _: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
        Err(error(ErrorCode::Unsupported, "fixture_transport_unused"))
    }
    fn steer(
        &self,
        _: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, WeftonError> {
        Err(error(ErrorCode::Unsupported, "fixture_transport_unused"))
    }
    fn interrupt(
        &self,
        _: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
        Err(error(ErrorCode::Unsupported, "fixture_transport_unused"))
    }
    fn drain(
        &self,
        request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> wefton_contracts::turn_contract::CloseResult {
        wefton_contracts::turn_contract::CloseResult {
            runtime_session_id: request.runtime_session_id.clone(),
            cleanup: wefton_contracts::turn_contract::CleanupStatus::CleanupUnconfirmed,
            reason: Some("fixture_unused".into()),
        }
    }
}

#[rustfmt::skip]
fn version(scope: &PlatformScope, install_id: &str) -> LaunchVersionIdentity { LaunchVersionIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-fixture".to_string(), scope: scope.clone(), reason_code: "reason-fixture".to_string(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), install_id: install_id.to_string(), selected_version: "0.0.0-fixture".to_string(), artifact_identity: "artifact-fixture".to_string(), canonical_executable_identity: "executable-fixture".to_string(), asset_identities: Vec::new(), verification_record_ref: "verification-fixture".to_string(), capability_record_ref: "capability-fixture".to_string(), active_generation: 1, known_good_ref: None, provenance_ref: "provenance-fixture".to_string(), integrity_evidence: IntegrityEvidence::NotPublished, } }

#[rustfmt::skip]
fn policy(scope: &PlatformScope) -> EffectivePolicy { EffectivePolicy { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-fixture".to_string(), scope: scope.clone(), reason_code: "reason-fixture".to_string(), actor_ref: "actor-fixture".to_string(), authorization_revision: 1, policy_revision: 1, role: "worker".to_string(), work_access: "rw".to_string(), approved_root_identities: Vec::new(), reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity: "state-fixture".to_string(), version_evidence: None, sign_in_store_access_ref: "sign-in-fixture".to_string(), install_identity: "install-fixture".to_string(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode: NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None, }, effective_limits: std::collections::BTreeMap::new(), stop_intent_revision: 0, } }

#[rustfmt::skip]
fn tree(request: &BackendSpawnRequest) -> ProcessTreeIdentity { ProcessTreeIdentity { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: request.request_id.clone(), scope: request.scope.clone(), reason_code: "test".into(), tree_id: "tree".into(), work_identity_ref: "w".into(), owner_epoch: request.work.owner_epoch, boot_identity: "boot".into(), root_pid: 42, root_start_identity: "start".into(), supervision_ref: "scope".into(), supervision_mechanism: SupervisionMechanism::ProcessGroup, assignment_status: AssignmentStatus::NotApplicable, mechanism_evidence_ref: "proof".into(), lifecycle_claim_ref: "claim".into(), backend_invocation_id: "invocation".into(), launch_version_ref: "v".into(), created_at: UNIX_EPOCH, last_verified_at: UNIX_EPOCH } }

#[rustfmt::skip]
fn started(request: &BackendSpawnRequest) -> StartedTree { StartedTree { interface_revision: "S15-IF-2".into(), schema_version: 1, request_id: request.request_id.clone(), scope: request.scope.clone(), reason_code: "fixture".into(), work: request.work.clone(), tree: tree(request), selected_version: request.version.clone(), effective_policy_revision: 1, stdio_refs: vec!["a".into(), "b".into(), "c".into()], spawn_control_ref: None, spawn_control_availability: SpawnControlAvailability::Unavailable, started_at: UNIX_EPOCH } }

fn refusal(request: &BackendSpawnRequest) -> PlatformError {
    use wefton_isolation_backends::{login_holder as login, runtime_authorization};
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let runtime = "xai.grok";
    let dir = login::ensure_private_dir(data, runtime).unwrap();
    let _held =
        login::lock_holder(data, runtime, true, Duration::ZERO, login::LockCaller::Turn).unwrap();
    let record = serde_json::json!({
        "id":"fixture","seed_sha256":"","keys":[],"root":data,"home_in_root":"seat",
        "folder":".grok","name":"auth.json","holder":"agent_7","since":123
    });
    std::fs::write(dir.join("auth.json.wefton-pending"), record.to_string()).unwrap();
    let mut seat = request.clone();
    seat.runtime_id = runtime.into();
    let Err(refusal) = runtime_authorization::seed_login(&seat, data, std::path::Path::new("next"))
    else {
        panic!("the other seat holds the lock");
    };
    assert_eq!(refusal.reason_code, login::IN_USE);
    assert_eq!(
        refusal.message_args["holder"],
        JsonValue::String("agent_7".into())
    );
    refusal
}

#[rustfmt::skip]
fn pending(request: &BackendSpawnRequest) -> PendingPlatformOperation { PendingPlatformOperation { interface_revision: request.interface_revision.clone(), schema_version: 1, request_id: request.request_id.clone(), scope: request.scope.clone(), reason_code: "fixture_pending".into(), operation_id: "op-pending".into(), poll_route: "poll".into(), reconcile_route: "reconcile".into(), attempt_id: request.work.attempt_id.clone(), deadline: request.deadline.clone(), last_owned_identity: None } }

struct Backend(Arc<Shared>);

#[rustfmt::skip]
impl IsolationBackend for Backend {
    fn engine_command(&self, _: &[String], _: Duration) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> { Err(error(ErrorCode::Unsupported, "fixture")) }
    fn probe(&self, _: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> { Err(error(ErrorCode::Unsupported, "fixture")) }
    fn spawn(&self, request: &BackendSpawnRequest) -> BackendLaunchResult {
        self.0.event("spawn");
        match *self.0.spawn.lock().unwrap() {
            Spawn::Started => BackendLaunchResult::Started(Box::new(started(request))),
            Spawn::Refused => BackendLaunchResult::Refused(Box::new(refusal(request))),
            Spawn::Pending => BackendLaunchResult::Pending(Box::new(pending(request))),
        }
    }
    fn network_apply(&self, _: &NetworkApplyRequest) -> Result<NetworkApplyResult, WeftonError> { Err(error(ErrorCode::Unsupported, "fixture")) }
    fn exec_bounded(&self, _: &BoundedExecRequest) -> Result<BoundedExecResult, WeftonError> { Err(error(ErrorCode::Unsupported, "fixture")) }
}

impl RetainedBackend for Backend {
    fn outer_bubblewrap_verified(&self, _: &StartedTree) -> bool {
        self.0.outer_verified.load(Ordering::SeqCst)
    }

    fn reconcile(&self, _: &BackendSpawnRequest) -> Result<Option<String>, WeftonError> {
        self.0.event("reconcile");
        Ok(None)
    }
    fn stop(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity) -> Result<(), WeftonError> {
        self.0.event("stop");
        Ok(())
    }
    fn take_stdio(
        &self,
        _: &BackendSpawnRequest,
        _: &ProcessTreeIdentity,
        _: &[String],
    ) -> Result<ChildHandle, WeftonError> {
        Err(error(ErrorCode::Unsupported, "fixture"))
    }
    fn close(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity) -> Result<(), WeftonError> {
        self.0.event("close");
        match *self.0.close.lock().unwrap() {
            Close::Closed => Ok(()),
            Close::Mismatch => Err(error(ErrorCode::Conflict, "bubblewrap_tree_mismatch")),
            Close::Fails => Err(error(ErrorCode::IntegrityFailure, "fixture_close_failure")),
        }
    }
}

struct Factory(Arc<Shared>);

impl RetainedBackendFactory for Factory {
    fn bind(
        &self,
        request: &BackendSpawnRequest,
        owner: Arc<dyn RetainedLaunchOwner>,
        _: Arc<dyn ProcessPort>,
    ) -> Result<Arc<dyn RetainedBackend>, WeftonError> {
        self.0.event("bind");
        if self.0.bind_fails.load(Ordering::SeqCst) {
            return Err(error(ErrorCode::Unsupported, "fixture_bind_failure"));
        }
        assert_eq!(owner.lease_id(), request.lease.lease_id);
        assert_eq!(owner.work(), &request.work);
        Ok(Arc::new(Backend(self.0.clone())))
    }
}

struct Probe;

impl ScopedRuntimeProbeInputPort for Probe {
    fn context(
        &self,
        scope: &LaunchScope,
        runtime_id: &str,
    ) -> Result<ScopedRuntimeProbeContext, WeftonError> {
        Ok(probe_context(scope, runtime_id, HASH))
    }
}

fn probe_context(scope: &LaunchScope, runtime_id: &str, hash: &str) -> ScopedRuntimeProbeContext {
    ScopedRuntimeProbeContext {
        scope: scope.clone(),
        runtime_id: runtime_id.into(),
        version: "0.163.0".into(),
        binary_path: "/fixture/codex".into(),
        binary_hash: format!("sha256:{hash}"),
        schema_hash: "schema".into(),
        os: "linux".into(),
        evidence_ref: "probe-evidence".into(),
        observed_at: UNIX_EPOCH,
        expires_at: UNIX_EPOCH + Duration::from_secs(86_400),
        mode: scope.mode.clone(),
        model: None,
        effort: None,
    }
}

/// The handoff world has no model list: the turn-start model check
/// reads an empty catalog and proceeds unchecked. (The shared owner
/// fixture fails every model call loudly, which is right for graph
/// tests but not for these handoff turns.)
struct EmptyModels;

impl wefton_feature_ports::models::ModelService for EmptyModels {
    fn catalog(&self) -> Result<Vec<wefton_feature_ports::models::CatalogEntry>, WeftonError> {
        Ok(Vec::new())
    }
    fn spawn_model_policy(
        &self,
    ) -> Result<wefton_feature_ports::models::SpawnModelPolicy, WeftonError> {
        Ok(wefton_feature_ports::models::SpawnModelPolicy {
            catalog: Vec::new(),
            assignments: Default::default(),
        })
    }
    fn provider_identity(
        &self,
        _provider_id: &str,
    ) -> Result<wefton_feature_ports::models::CatalogEntry, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused fixture operation".into(),
            details: Default::default(),
        })
    }
    fn route(
        &self,
        _model_id: &str,
    ) -> Result<wefton_feature_ports::models::RoutePolicy, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused fixture operation".into(),
            details: Default::default(),
        })
    }
    fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused fixture operation".into(),
            details: Default::default(),
        })
    }
    fn sync(
        &self,
        _request: &wefton_feature_ports::models::SyncRequest,
    ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused fixture operation".into(),
            details: Default::default(),
        })
    }
    fn model_policy(&self, _project_id: Option<&str>) -> Result<JsonValue, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "unused fixture operation".into(),
            details: Default::default(),
        })
    }
}

struct Planner {
    real: app_entry::retained_plan::HostRetainedPlanner,
    shared: Arc<Shared>,
    lost: Arc<AtomicBool>,
    lease: Mutex<Option<LeaseRequest>>,
}

impl RetainedLaunchPlanner for Planner {
    fn updates(&self, scope: &PlatformScope) -> Arc<dyn UpdateService> {
        self.real.updates(scope)
    }
    fn lease_request(&self, need: &RetainedLaunchNeed<'_>) -> Result<LeaseRequest, WeftonError> {
        self.shared.event("lease_request");
        let request = self.real.lease_request(need)?;
        *self.lease.lock().unwrap() = Some(request.clone());
        Ok(request)
    }
    fn spawn_request(
        &self,
        need: &RetainedLaunchNeed<'_>,
        owner: &dyn RetainedLaunchOwner,
    ) -> Result<BackendSpawnRequest, WeftonError> {
        self.shared.event("spawn_request");
        if self.shared.lose_lock.load(Ordering::SeqCst) {
            self.lost.store(true, Ordering::SeqCst);
        }
        let lease = self
            .lease
            .lock()
            .unwrap()
            .clone()
            .expect("lease requested first")
            .lease;
        assert_eq!(owner.lease_id(), lease.lease_id);
        let work = need.work.clone();
        let scope = work.scope.clone();
        Ok(BackendSpawnRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: format!("spawn:{}", lease.lease_id),
            scope: scope.clone(),
            reason_code: "fixture".into(),
            work,
            parent_tree: None,
            version: version(&scope, &lease.install_id),
            lease,
            policy: policy(&scope),
            profile_ref: "profile-fixture".into(),
            runtime_id: need.open.runtime_id.clone(),
            mode: need.open.mode.clone(),
            argv_template_ref: "argv-fixture".into(),
            transient_input_ref: "input-fixture".into(),
            deadline: need.deadline.clone(),
            cancel_ref: need.open.cancellation_ref.clone(),
            account_login_ref: None,
            model: None,
            effort: None,
            session_id: None,
            compact: false,
        })
    }
}

struct RoutedState(
    Arc<wefton_storage::st_store::StorageStatePorts>,
    RoutedStore,
);

struct RoutedStore(Arc<wefton_storage::st_store::StorageStatePorts>);

impl RoutedStore {
    fn pick(&self, collection: &str) -> Result<&dyn StorePort, WeftonError> {
        if collection == "messages" {
            self.0.project_store(PROJECT)
        } else {
            Ok(self.0.store())
        }
    }
}

impl StatePorts for RoutedState {
    fn store(&self) -> &dyn StorePort {
        &self.1
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.0.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.0.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.0.credentials()
    }
    fn project_store(&self, project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        self.0.project_store(project_id)
    }
}

impl StorePort for RoutedStore {
    fn get(&self, c: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.pick(c)?.get(c, id)
    }
    fn list(
        &self,
        c: &str,
        p: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.pick(c)?.list(c, p)
    }
    fn insert(
        &self,
        c: &str,
        r: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.pick(c)?.insert(c, r)
    }
    fn update(
        &self,
        c: &str,
        id: &str,
        v: Option<u64>,
        m: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.pick(c)?.update(c, id, v, m)
    }
    fn update_many(
        &self,
        c: &str,
        p: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.pick(c)?.update_many(c, p)
    }
    fn delete(
        &self,
        c: &str,
        id: &str,
        v: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.pick(c)?.delete(c, id, v)
    }
    fn prune(
        &self,
        c: &str,
        p: &dyn Fn(&StoredRecord) -> bool,
        dry: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.pick(c)?.prune(c, p, dry)
    }
    fn archive_and_prune(
        &self,
        c: &str,
        a: &str,
        p: &dyn Fn(&StoredRecord) -> bool,
        s: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        self.pick(c)?.archive_and_prune(c, a, p, s)
    }
    fn commit_batch(&self, changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        self.0.store().commit_batch(changes)
    }
    fn commit_audited(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.0.store().commit_audited(changes, obligations)
    }
    fn commit_audited_at_head(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.0.store().commit_audited_at_head(changes, obligations)
    }
    fn acquire_file_lock(
        &self,
        file: &std::path::Path,
        options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        self.0.store().acquire_file_lock(file, options)
    }
    fn visit(
        &self,
        c: &str,
        v: &mut dyn FnMut(&StoredRecord) -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        self.pick(c)?.visit(c, v)
    }
}

struct Run {
    error: Option<WeftonError>,
    second: Option<Option<WeftonError>>,
    shared: Arc<Shared>,
    state: Arc<wefton_storage::st_store::StorageStatePorts>,
    _temp: tempfile::TempDir,
}

impl Run {
    fn lease_rows(&self) -> Vec<wefton_state_ports::store::StoredRecord> {
        self.state
            .project_store(PROJECT)
            .unwrap()
            .list("native-leases", &|_| true)
            .unwrap()
    }
}

struct Setup {
    budget_ms: u64,
    factory: bool,
}

fn run(setup: Setup, configure: impl FnOnce(&Shared)) -> Run {
    use wefton_storage::{
        st_audit_log::{AuditLogOptions, open_audit_log},
        st_store::{FileStoreOptions, open_file_store, storage_state_ports},
    };
    let shared = Arc::new(Shared::default());
    configure(&shared);
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("locks")).unwrap();
    let store = open_file_store(FileStoreOptions {
        dir: root.clone(),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 0,
    });
    let audit = open_audit_log(AuditLogOptions {
        file: root.join("audit.log"),
        lock_timeout: Duration::from_secs(5),
        max_segment_bytes: 5_000_000,
    });
    let state = Arc::new(storage_state_ports(
        store,
        audit,
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap()),
        Box::new(adapters::InputFake::default()),
    ));
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [
                    ("name".into(), JsonValue::String("project".into())),
                    (
                        "repo".into(),
                        JsonValue::String(root.to_str().unwrap().into()),
                    ),
                    (
                        "createdAt".into(),
                        JsonValue::String("2026-01-01T00:00:00.000Z".into()),
                    ),
                    (
                        "policy".into(),
                        JsonValue::Object(
                            [(
                                "sandbox".into(),
                                JsonValue::Object(
                                    [
                                        ("network".into(), JsonValue::String("none".into())),
                                        ("runtime".into(), JsonValue::String("bubblewrap".into())),
                                    ]
                                    .into(),
                                ),
                            )]
                            .into(),
                        ),
                    ),
                    (
                        "policyRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    state
        .project_store(PROJECT)
        .unwrap()
        .insert(
            "agents",
            &InsertRecord {
                id: AGENT.into(),
                fields: [
                    ("projectId".into(), JsonValue::String(PROJECT.into())),
                    (
                        "runtimePluginId".into(),
                        JsonValue::String("openai.codex".into()),
                    ),
                    ("role".into(), JsonValue::String("worker".into())),
                ]
                .into(),
            },
        )
        .unwrap();
    state
        .project_store(PROJECT)
        .unwrap()
        .insert(
            "messages",
            &InsertRecord {
                id: "m1".into(),
                fields: [
                    ("project_id".into(), JsonValue::String(PROJECT.into())),
                    (
                        "body".into(),
                        JsonValue::Object(
                            [("text".into(), JsonValue::String("assembled prompt".into()))].into(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();

    let clock = Arc::new(FixedClock::default());
    let transport: Arc<dyn TransportPort> = Arc::new(Transport(shared.clone()));
    let (mut state_inputs, mut execution, _fake, _fs, _fixture_cleanup) =
        adapters::inputs(clock.clone(), transport);
    state_inputs.state = Arc::new(RoutedState(state.clone(), RoutedStore(state.clone())));
    state_inputs.data_dir = root.clone();
    execution.platform_scope.data_dir_identity = root.to_string_lossy().into_owned();
    if setup.factory {
        execution.retained_backend = Some(Arc::new(Factory(shared.clone())));
    }

    let probes: Arc<dyn ScopedRuntimeProbeInputPort> = Arc::new(Probe);
    let issuer = Arc::new(app_entry::version_issuer::VersionIssuer::new(
        state.clone(),
        clock.clone(),
        probes.clone(),
    ));
    let reviewed = wefton_transports::session_rpc::reviewed_codex_identity();
    let policy = app_entry::current_policy::ScopedCurrentPolicy::new(
        state.clone(),
        execution.platform_scope.clone(),
    )
    .with_admitted_identities(vec![(&reviewed).into()]);
    let real = app_entry::retained_plan::HostRetainedPlanner::new(
        state.clone(),
        clock.clone(),
        probes,
        issuer,
        policy,
        Arc::new(run_host_launch_support::Lifecycle),
        Arc::new(adapters::InputFake::default()),
    );
    let lost = Arc::new(AtomicBool::new(false));
    let planner = Planner {
        real,
        shared: shared.clone(),
        lost: lost.clone(),
        lease: Mutex::new(None),
    };

    let mut graph = service_graph(1).unwrap();
    let services = Arc::new(service_handles(&graph));
    let owner = Arc::new(host_owners::Owners {
        runtime: "openai.codex".into(),
        lost,
    });
    let recovery = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
        state.clone(),
        clock.clone(),
    );
    for service in [
        BoundService::MessageRecovery(Arc::new(recovery)),
        BoundService::Agents(owner.clone()),
        BoundService::Projects(owner.clone()),
        BoundService::Messages(owner.clone()),
        BoundService::Plugins(owner),
        BoundService::Usage(Arc::new(run_host_launch_support::Usage)),
        BoundService::Lifecycle(Arc::new(run_host_launch_support::Lifecycle)),
        BoundService::LifecycleClocks(clock),
        BoundService::Effects(Arc::new(AllowAll)),
        BoundService::Models(Arc::new(EmptyModels)),
    ] {
        bind_service(&services, service).unwrap();
    }
    wefton_sessions::session_command::construct_with_planner(
        &state_inputs,
        &execution,
        &services,
        Arc::new(planner),
    )
    .unwrap();
    let unused = graph_support::owner();
    for (slot, bound) in graph_support::bindings(&unused) {
        if !matches!(
            slot,
            ServiceSlot::Agents
                | ServiceSlot::Projects
                | ServiceSlot::Messages
                | ServiceSlot::MessageRecovery
                | ServiceSlot::Plugins
                | ServiceSlot::Usage
                | ServiceSlot::Lifecycle
                | ServiceSlot::Effects
                | ServiceSlot::Models
                | ServiceSlot::Sessions
                | ServiceSlot::Recovery
        ) {
            bind_service(&services, bound).unwrap();
        }
    }
    open_service_graph(&mut graph, &graph_support::deadline()).unwrap();
    let BoundService::Sessions(session) = bound_service(&services, ServiceSlot::Sessions).unwrap()
    else {
        panic!("missing session service")
    };
    let request = SessionHostRequest {
        agent: AGENT.into(),
        project: Some(PROJECT.into()),
        write: true,
        actor: Some("human:test".into()),
        model: None,
        effort: None,
        poll_ms: None,
        max_hops: None,
        idle_exit_ms: None,
        instructions: None,
        no_instructions: false,
        once: true,
        fresh: false,
        context: None,
        ignore_quota: false,
        operation_budget_ms: Some(setup.budget_ms),
        run_id: Some("run1".into()),
        data_dir: None,
    };
    let result = session.run_host(&request);
    let retry = shared.retry.lock().unwrap().take();
    let second = retry.map(|spawn| {
        *shared.spawn.lock().unwrap() = spawn;
        session.run_host(&request).err()
    });
    Run {
        error: result.err(),
        second,
        shared,
        state,
        _temp: temp,
    }
}

fn normal() -> Setup {
    Setup {
        budget_ms: 60_000,
        factory: true,
    }
}

fn names(events: &[&str]) -> Vec<String> {
    events.iter().map(|e| (*e).to_string()).collect()
}

#[test]
fn handoff_opens_the_runtime_with_the_retained_tree() {
    let run = run(normal(), |_| {});

    let error = run
        .error
        .as_ref()
        .expect("the fixture transport cannot send");
    assert!(!reason(error).starts_with("retained_"), "{error:?}");
    // The turn failed after the open: the sandbox must not stay behind it.
    assert_eq!(
        run.shared.events(),
        names(&[
            "lease_request",
            "spawn_request",
            "bind",
            "spawn",
            "open",
            "stop",
            "close"
        ])
    );
    assert_eq!(detail(error, "retained_cleanup").as_deref(), Some("closed"));
    let requests = run.shared.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].model.as_deref(), Some("gpt-5.6-terra"));
    assert_eq!(requests[0].effort.as_deref(), Some("medium"));
    let binding = requests[0]
        .retained_backend
        .as_ref()
        .expect("retained binding");
    let work = &binding.request().work;
    assert_eq!(work.project_id, requests[0].scope.project_id);
    assert_eq!(work.agent_id, requests[0].scope.agent_id);
    assert_eq!(work.session_id, requests[0].scope.session_id);
    assert_eq!(work.runtime_id, requests[0].runtime_id);
    let leases = run.lease_rows();
    assert_eq!(leases.len(), 1);
    assert_eq!(
        leases[0].id,
        format!("openai.codex--host-{}", HASH.to_ascii_lowercase())
    );
    assert_eq!(
        leases[0].fields.get("high_water_fence"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1)))
    );
}

#[test]
fn a_failed_open_stops_and_closes_the_tree() {
    let run = run(normal(), |s| s.open_fails.store(true, Ordering::SeqCst));
    let error = run.error.as_ref().expect("open fails");
    assert_eq!(
        run.shared.events(),
        names(&[
            "lease_request",
            "spawn_request",
            "bind",
            "spawn",
            "open",
            "stop",
            "close"
        ])
    );
    assert_eq!(
        detail(error, "retained_cleanup").as_deref(),
        Some("closed"),
        "{error:?}"
    );
}

#[test]
fn a_tree_already_closed_is_reported_as_such() {
    let run = run(normal(), |s| {
        s.open_fails.store(true, Ordering::SeqCst);
        *s.close.lock().unwrap() = Close::Mismatch;
    });
    let error = run.error.as_ref().expect("open fails");
    assert_eq!(
        detail(error, "retained_cleanup").as_deref(),
        Some("already_closed"),
        "{error:?}"
    );
}

#[test]
fn a_close_failure_is_reported_as_such() {
    let run = run(normal(), |s| {
        s.open_fails.store(true, Ordering::SeqCst);
        *s.close.lock().unwrap() = Close::Fails;
    });
    let error = run.error.as_ref().expect("open fails");
    assert_eq!(
        detail(error, "retained_cleanup").as_deref(),
        Some("close_failed"),
        "{error:?}"
    );
}

fn refused_spawn_diagnostic() -> String {
    let run = run(normal(), |s| *s.spawn.lock().unwrap() = Spawn::Refused);
    let error = run.error.as_ref().expect("spawn refused");
    assert_eq!(reason(error), "retained_spawn_refused", "{error:?}");
    assert_eq!(
        detail(error, "machine_code").as_deref(),
        Some("linux_login_lock_busy")
    );
    assert_eq!(run.shared.count("open"), 0);
    assert_eq!(run.shared.count("close"), 0);
    assert_eq!(
        wefton_cli::cli_output::refusal_detail_suffix(error),
        " (reason=retained_spawn_refused machine_code=linux_login_lock_busy holder=agent_7 since=123)"
    );
    let events = run.state.audit().read_tail(16, &mut |_| {}).unwrap();
    let refused: Vec<_> = events
        .iter()
        .filter(|event| event.action == "session.start_refused")
        .collect();
    assert_eq!(refused.len(), 1);
    let JsonValue::Object(data) = &refused[0].data else {
        panic!("missing refusal details")
    };
    assert_eq!(data["holder"], JsonValue::String("agent_7".into()));
    assert_eq!(data["since"], JsonValue::String("123".into()));
    assert_eq!(
        data["machine_code"],
        JsonValue::String("linux_login_lock_busy".into())
    );
    format!(
        "error: {}{}\n",
        error.message,
        wefton_cli::cli_output::refusal_detail_suffix(error)
    )
}

#[test]
fn a_refused_spawn_names_the_refusal_and_opens_nothing() {
    assert!(refused_spawn_diagnostic().contains("reason=retained_spawn_refused"));
}

#[test]
fn real_iso_a_refused_spawn_retries_and_acknowledges_after_ten_seconds() {
    // The recovered child runs the production isolated runtime probe.
    let stderr = refused_spawn_diagnostic();
    use super::auto_wake_fixture as wake;
    let install = wake::install_recording_clock();
    let store = install.project_store();
    let msg = "msg_00000000000000000000000000000073";
    wake::insert_agent(store, &install.repo, AGENT, "worker", &[]);
    wake::insert_message(
        store,
        msg,
        "human:test",
        AGENT,
        "TASK_ASSIGN",
        [("text".into(), JsonValue::String("retry".into()))].into(),
        1,
        None,
    );
    wake::live().fail_agent_with(AGENT, stderr);
    let service = wake::runner_service(&install, wake::wake_config(&install, 1, 1), None);
    wake::run_once(&service).unwrap();
    let (_, why) = wake::waiting_reason(store, AGENT).unwrap();
    assert!(
        why.unwrap()
            .contains("machine_code=linux_login_lock_busy holder=agent_7 since=123")
    );
    let clock = install.set.execution_inputs().unwrap().clock.clone();
    wake::live().recover_agent(AGENT);
    let worker_starts = || {
        wake::live()
            .spawn_calls()
            .iter()
            .filter(|call| call.agent == AGENT)
            .count()
    };
    clock.sleep(9_999);
    wake::run_once(&service).unwrap();
    assert_eq!(worker_starts(), 1);
    clock.sleep(1);
    wake::run_once(&service).unwrap();
    assert_eq!(worker_starts(), 2);
    assert_eq!(wake::message_delivery(store, msg), "ACKNOWLEDGED");
}

/// RU3: a refused launch started no process, so it must not keep the run's
/// work claim: the retry on the same run id (a review run keeps its id) is not
/// refused with `retained_claim_refused`.
#[test]
fn a_refused_spawn_releases_the_run_claim_for_the_retry() {
    let run = run(normal(), |s| {
        *s.spawn.lock().unwrap() = Spawn::Refused;
        *s.retry.lock().unwrap() = Some(Spawn::Started);
    });
    let error = run.error.as_ref().expect("spawn refused");
    assert_eq!(reason(error), "retained_spawn_refused", "{error:?}");
    let second = run.second.as_ref().expect("retry ran");
    let again = second.as_ref().expect("the fixture transport cannot send");
    assert_ne!(reason(again), "retained_claim_refused", "{again:?}");
    assert!(!reason(again).starts_with("retained_"), "{again:?}");
    assert_eq!(run.shared.count("spawn"), 2);
}

#[test]
fn a_pending_spawn_is_reconciled_and_nothing_was_sent() {
    let run = run(normal(), |s| *s.spawn.lock().unwrap() = Spawn::Pending);
    let error = run.error.as_ref().expect("spawn pending");
    assert_eq!(reason(error), "retained_spawn_pending", "{error:?}");
    assert_eq!(detail(error, "send_state").as_deref(), Some("not_sent"));
    assert_eq!(run.shared.count("reconcile"), 1);
    assert_eq!(run.shared.count("open"), 0);
}

#[test]
fn a_bind_failure_spawns_and_opens_nothing() {
    let run = run(normal(), |s| s.bind_fails.store(true, Ordering::SeqCst));
    assert!(run.error.is_some());
    assert_eq!(
        run.shared.events(),
        names(&["lease_request", "spawn_request", "bind"])
    );
}

#[test]
fn an_exhausted_deadline_does_nothing() {
    let run = run(
        Setup {
            budget_ms: 300,
            factory: true,
        },
        |s| s.slow_runtime_id.store(true, Ordering::SeqCst),
    );
    let error = run.error.as_ref().expect("deadline exhausted");
    assert_eq!(
        reason(error),
        "runtime_launch_deadline_unavailable",
        "{error:?}"
    );
    assert!(run.shared.events().is_empty());
    assert!(run.lease_rows().is_empty());
}

#[test]
fn a_lock_lost_during_planning_stops_before_the_bind() {
    let run = run(normal(), |s| s.lose_lock.store(true, Ordering::SeqCst));
    let error = run.error.as_ref().expect("lock lost");
    assert_eq!(error.code, ErrorCode::Conflict, "{error:?}");

    assert_eq!(
        run.shared.events(),
        names(&["lease_request", "spawn_request"])
    );
    assert_eq!(run.lease_rows().len(), 1);
}

#[test]
fn without_a_composed_factory_nothing_is_leased_or_spawned() {
    let run = run(
        Setup {
            budget_ms: 60_000,
            factory: false,
        },
        |_| {},
    );
    assert_eq!(run.shared.events(), names(&["open"]));
    assert!(
        run.shared.requests.lock().unwrap()[0]
            .retained_backend
            .is_none()
    );
    assert!(run.lease_rows().is_empty());
}

#[test]
fn the_install_id_is_host_plus_the_lowercase_probe_hash() {
    let scope = LaunchScope {
        project_id: PROJECT.into(),
        agent_id: AGENT.into(),
        session_id: "s".into(),
        mode: RuntimeWriteAccess::Write,
    };
    let id = |hash: &str| {
        app_entry::retained_plan::host_install_id(&probe_context(&scope, "openai.codex", hash))
    };
    assert_eq!(
        id(HASH).unwrap(),
        format!("host-{}", HASH.to_ascii_lowercase())
    );
    assert_eq!(id(HASH).unwrap(), id(&HASH.to_ascii_lowercase()).unwrap());
    assert_ne!(id(HASH).unwrap(), id(&"0".repeat(64)).unwrap());
    assert!(id("").is_err());
    assert!(id("not-hex").is_err());
}

#[test]
fn the_real_router_accepts_exactly_the_binding_the_launch_hands_over() {
    use wefton_contracts::child_env::ChildEnvironment;
    let run = run(normal(), |_| {});
    let handed = run.shared.requests.lock().unwrap()[0].clone();
    let router = || {
        app_entry::native_runtime_router::NativeRpcRouter::new(
            Arc::new(adapters::InputFake::default()),
            ChildEnvironment::default(),
            Arc::new(FixedClock::default()),
            Arc::new(adapters::RefusingRuntimeProbeInput),
            wefton_transports::session_rpc::reviewed_codex_identity(),
        )
    };
    let unverified = router().open_runtime(&handed).unwrap_err();
    assert_eq!(reason(&unverified), "outer_bubblewrap_unverified");
    run.shared.outer_verified.store(true, Ordering::SeqCst);
    let accepted = router().open_runtime(&handed).unwrap_err();
    assert_eq!(
        reason(&accepted),
        "scoped_probe_unavailable",
        "{accepted:?}"
    );
    let mut wrong_agent = handed.clone();
    wrong_agent.scope.agent_id = "other".into();
    assert_eq!(
        reason(&router().open_runtime(&wrong_agent).unwrap_err()),
        "retained_binding_mismatch"
    );
    let mut wrong_session = handed.clone();
    wrong_session.scope.session_id = "other".into();
    assert_eq!(
        reason(&router().open_runtime(&wrong_session).unwrap_err()),
        "retained_binding_mismatch"
    );
    let mut wrong_runtime = handed.clone();
    wrong_runtime.runtime_id = "other.runtime".into();
    assert_eq!(
        reason(&router().open_runtime(&wrong_runtime).unwrap_err()),
        "retained_binding_mismatch"
    );
    let mut bare = handed;
    bare.retained_backend = None;
    assert_eq!(
        reason(&router().open_runtime(&bare).unwrap_err()),
        "retained_binding_required"
    );
}
