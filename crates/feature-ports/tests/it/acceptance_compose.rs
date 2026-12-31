use crate::admission_token;
use crate::compose_c5;
use compose_c5::{R, assert_named, err_of, mock_err};

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_contracts::{
    platform_policy_records as ppr, platform_records as pf, platform_recovery_records as prr,
    platform_tree_records as ptr, proto_envelope as pe, turn_contract as tc,
    usage_check_records as uc, usage_outcome_records as uo, usage_records as ur,
};
use wefton_feature_ports::agents::AgentService as _;
use wefton_feature_ports::compose::{
    BoundService, ServiceHandles, ServiceSlot, bind_service, bound_service, service_handles,
};
use wefton_feature_ports::images::ImageService as _;
use wefton_feature_ports::isolation::IsolationService as _;
use wefton_feature_ports::lifecycle::LifecycleService as _;
use wefton_feature_ports::messages::{MessageRecovery as _, MessageService as _};
use wefton_feature_ports::models::ModelService as _;
use wefton_feature_ports::plugins::PluginService as _;
use wefton_feature_ports::policy::PolicyService as _;
use wefton_feature_ports::projects::ProjectService as _;
use wefton_feature_ports::recovery::RecoveryService as _;
use wefton_feature_ports::sessions::SessionService as _;
use wefton_feature_ports::setup::SetupService as _;
use wefton_feature_ports::signin::SigninService as _;
use wefton_feature_ports::skills::EncodingService as _;
use wefton_feature_ports::updates::UpdateService as _;
use wefton_feature_ports::usage::UsageService as _;
use wefton_feature_ports::{
    agents as ag, batch_check as bc, images as im, intake as it, isolation as iso, lifecycle as lc,
    maintenance as mt, messages as me, model_choice as mc, model_tuning as mtn, models as mo,
    plugins as pl, policy as po, projects as pr, recovery as rc, review as rv, sessions as se,
    setup as st, signin as si, skills as sk, updates as up, usage as us,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

struct Mock {
    seen: Mutex<Vec<String>>,
}
#[derive(Default)]
struct LeaderMock {
    calls: Mutex<Vec<String>>,
}
impl LeaderMock {
    fn note(&self, call: String) {
        self.calls.lock().unwrap().push(call);
    }
}

fn new_mock() -> Arc<Mock> {
    Arc::new(Mock {
        seen: Mutex::new(Vec::new()),
    })
}

impl Mock {
    fn note(&self, line: String) {
        if let Ok(mut seen) = self.seen.lock() {
            seen.push(line);
        }
    }
    fn log(&self) -> Vec<String> {
        self.seen.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

macro_rules! mock_impl {
    ($ty:ty, $tr:path, $name:literal, $s:ident; $( fn $m:ident($($a:ident : $t:ty),*) -> $r:ty $(=> $body:block)?; )*) => {
        impl $tr for $ty {
            $( fn $m(&$s $(, $a: $t)*) -> $r { mock_impl!(@body $s, $name, $m $(, $body)?) } )*
        }
    };
    (@body $s:ident, $name:literal, $m:ident) => {{ $s.note(format!("{}::{}", $name, stringify!($m))); Err(mock_err($name, stringify!($m))) }};
    (@body $s:ident, $name:literal, $m:ident, $body:block) => { $body };
}

mock_impl! { Mock, ag::AgentService, "AgentService", self;
    fn roster(_p: &str) -> R<Vec<ag::AgentRosterEntry>>; fn current_leader(_p: &str) -> R<Option<String>>;
    fn admitted_work(_p: &str) -> R<Vec<ag::AdmittedWorkSummary>>; fn bindings(_p: &str) -> R<Vec<ur::UsageBinding>>;
    fn capabilities(_r: &str) -> R<Vec<ur::RuntimeCapabilityRecord>>;
    fn wait_agent_lock(_r: &ag::AgentLockRequest, _w: std::time::Duration) -> R<Box<dyn ag::AgentLockHandle>>;
    fn get_agent(_a: &str) -> R<JsonValue>; fn resolve_agent_id(_r: &str, _p: Option<&str>) -> R<String>;
    fn list_agent_rows(_p: &str, _s: Option<&str>, _ro: Option<&str>, _all: bool) -> R<Vec<JsonValue>>;
    fn spawn_agent(_r: &ag::SpawnRequest) -> R<JsonValue>; fn retire_agent(_r: &ag::RetireRequest) -> R<Vec<JsonValue>>;
    fn get_agent_refs(_a: &str) -> R<Vec<JsonValue>>; fn inspect_agent(_a: &str, _l: u32) -> R<JsonValue>;
    fn leader_status(_p: &str) -> R<JsonValue>;
    fn transfer_leadership(_p: &str, _a: &str, _t: &str, _e: u64) -> R<JsonValue>;
    fn insights_for(_p: &str, _a: &str, _s: Option<&str>, _g: &[String], _m: u64) -> R<JsonValue>;
    fn say_agent(_r: &me::SayRequest) -> R<JsonValue>; fn ask_agent(_r: &se::AskRequest) -> R<JsonValue>;
    fn begin_ask(_r: &se::AskRequest) -> R<JsonValue>;
    fn wait_run(_r: &str, _w: std::time::Duration) -> R<JsonValue>;
    fn agent_runs(_a: Option<&str>, _p: Option<&str>, _f: Option<&str>, _ac: Option<&str>, _fo: bool, _re: Option<&str>) -> R<Vec<JsonValue>>;
    fn request_status(_p: &str, _m: &str) -> R<JsonValue>; fn runner_status(_p: &str, _a: &str) -> R<JsonValue>;
    fn active_worktree_count(_p: &str) -> R<usize>;
}
mock_impl! { LeaderMock, ag::AgentService, "AgentService", self;
    fn roster(_p: &str) -> R<Vec<ag::AgentRosterEntry>>;
    fn current_leader(p: &str) -> R<Option<String>> => { Ok(Some(format!("leader-of-{p}"))) };
    fn admitted_work(_p: &str) -> R<Vec<ag::AdmittedWorkSummary>>;
    fn bindings(_p: &str) -> R<Vec<ur::UsageBinding>>;
    fn capabilities(_r: &str) -> R<Vec<ur::RuntimeCapabilityRecord>>;
    fn wait_agent_lock(_r: &ag::AgentLockRequest, _w: std::time::Duration) -> R<Box<dyn ag::AgentLockHandle>>;
    fn get_agent(_a: &str) -> R<JsonValue>; fn resolve_agent_id(_r: &str, _p: Option<&str>) -> R<String>;
    fn list_agent_rows(_p: &str, _s: Option<&str>, _ro: Option<&str>, _all: bool) -> R<Vec<JsonValue>>;
    fn spawn_agent(_r: &ag::SpawnRequest) -> R<JsonValue>; fn retire_agent(_r: &ag::RetireRequest) -> R<Vec<JsonValue>>;
    fn get_agent_refs(_a: &str) -> R<Vec<JsonValue>>; fn inspect_agent(_a: &str, _l: u32) -> R<JsonValue>;
    fn leader_status(_p: &str) -> R<JsonValue>;
    fn transfer_leadership(_p: &str, _a: &str, _t: &str, _e: u64) -> R<JsonValue>;
    fn insights_for(_p: &str, _a: &str, _s: Option<&str>, _g: &[String], _m: u64) -> R<JsonValue>;
    fn say_agent(_r: &me::SayRequest) -> R<JsonValue>; fn ask_agent(_r: &se::AskRequest) -> R<JsonValue>;
    fn begin_ask(_r: &se::AskRequest) -> R<JsonValue>;
    fn wait_run(_r: &str, _w: std::time::Duration) -> R<JsonValue>;
    fn agent_runs(_a: Option<&str>, _p: Option<&str>, _f: Option<&str>, _ac: Option<&str>, _fo: bool, _re: Option<&str>) -> R<Vec<JsonValue>>;
    fn request_status(_p: &str, _m: &str) -> R<JsonValue>; fn runner_status(_p: &str, _a: &str) -> R<JsonValue>;
    fn active_worktree_count(_p: &str) -> R<usize>;
}
mock_impl! { Mock, se::SessionService, "SessionService", self;
    fn session_command(_c: &se::SessionCommand) -> R<()>;
    fn start_turn(_r: &tc::TurnRequest, _e: &mut dyn FnMut(tc::TurnEvent)) -> R<tc::TurnResult>;
    fn cancel_turn(_r: &tc::CancellationRequest) -> R<tc::CloseResult>;
    fn close_session(_r: &tc::CloseRequest) -> R<tc::CloseResult>;
    fn assemble_prompt(_s: &str) -> R<se::PromptAssembly>;
    fn claim_work(_i: &ptr::WorkIdentity) -> R<ptr::WorkClaimResult>;
    fn latest_event(_p: &str) -> R<uo::UsageLifecycleEvent>;
    fn run_durations(p: &str, ids: &[String]) -> R<Vec<se::RunDuration>> => {
        self.note(format!("run_durations:{p}:{}", ids.join(",")));
        Ok(vec![se::RunDuration { run_id: ids[0].clone(), turn_ids: Vec::new(), started_at: None, ended_at: None, duration_ms: Some(1500), reason: None }])
    };
    fn ask_agent(_r: &se::AskRequest) -> R<se::AskHandle>; fn begin_ask(_r: &se::AskRequest) -> R<se::AskHandle>;
    fn run_status(_r: &str) -> R<se::RunRecord>; fn wait_run(_r: &str, _w: std::time::Duration) -> R<se::RunRecord>;
    fn agent_runs(_a: Option<&str>, _p: Option<&str>, _f: Option<&str>, _ac: Option<&str>, _fo: bool, _re: Option<&str>) -> R<Vec<se::RunListRow>>;
    fn request_status(_p: &str, _m: &str) -> R<JsonValue>;
    fn stop_session(_a: &str, _ac: &str, _p: Option<&str>, _g: Option<std::time::Duration>, _fu: bool) -> R<JsonValue>;
    fn runner_status(_p: &str, _a: &str) -> R<JsonValue>;
}
struct RecordingSession {
    requests: Mutex<Vec<prr::RecoveryReconcileRequest>>,
    calls: Mutex<Vec<String>>,
}
impl RecordingSession {
    fn note(&self, call: String) {
        self.calls.lock().unwrap().push(call);
    }
}
mock_impl! { RecordingSession, se::SessionService, "SessionService", self;
    fn session_command(_c: &se::SessionCommand) -> R<()>;
    fn start_turn(_r: &tc::TurnRequest, _e: &mut dyn FnMut(tc::TurnEvent)) -> R<tc::TurnResult>;
    fn cancel_turn(_r: &tc::CancellationRequest) -> R<tc::CloseResult>;
    fn close_session(_r: &tc::CloseRequest) -> R<tc::CloseResult>;
    fn assemble_prompt(_s: &str) -> R<se::PromptAssembly>;
    fn claim_work(_i: &ptr::WorkIdentity) -> R<ptr::WorkClaimResult>;
    fn latest_event(_p: &str) -> R<uo::UsageLifecycleEvent>;
    fn run_durations(_p: &str, _ids: &[String]) -> R<Vec<se::RunDuration>>;
    fn ask_agent(_r: &se::AskRequest) -> R<se::AskHandle>; fn begin_ask(_r: &se::AskRequest) -> R<se::AskHandle>;
    fn run_status(_r: &str) -> R<se::RunRecord>; fn wait_run(_r: &str, _w: std::time::Duration) -> R<se::RunRecord>;
    fn agent_runs(_a: Option<&str>, _p: Option<&str>, _f: Option<&str>, _ac: Option<&str>, _fo: bool, _re: Option<&str>) -> R<Vec<se::RunListRow>>;
    fn request_status(_p: &str, _m: &str) -> R<JsonValue>;
    fn stop_session(_a: &str, _ac: &str, _p: Option<&str>, _g: Option<std::time::Duration>, _fu: bool) -> R<JsonValue>;
    fn runner_status(_p: &str, _a: &str) -> R<JsonValue>;
    fn reconcile_runs(r: &prr::RecoveryReconcileRequest) -> R<Vec<prr::RecoveryItem>> => {
        self.requests.lock().unwrap().push(r.clone());
        Ok(recovery_items())
    };
}
mock_impl! { Mock, me::MessageRecovery, "MessageRecovery", self;
    fn flush_journal(_r: &prr::RecoveryFlushRequest) -> R<prr::RecoveryFlushResult>;
    fn settle_message(_t: &str) -> R<me::SettlementResult>;
}
mock_impl! { Mock, me::MessageService, "MessageService", self;
    fn tasks(_p: &str) -> R<Vec<me::TaskSummary>>; fn queued_tasks(_p: &str) -> R<Vec<me::TaskSummary>>;
    fn eligibility(_p: &str, _b: &[String], _e: &str) -> R<ur::EligibilitySnapshot>;
    fn accept_notice(_c: &uo::UsageNoticeCandidate) -> R<uo::UsageDeliveryReceipt>;
    fn receipt(_k: &uo::UsageNoticeKey) -> R<uo::UsageDeliveryReceipt>;
    fn escalate_wake(_i: &uo::WakeEscalationIntent) -> R<uo::UsageDeliveryReceipt>;     fn settle(_t: &str) -> R<me::SettlementResult>;
    fn send(_i: &pe::EnvelopeInput) -> R<pe::Envelope>;
    fn get_task(_t: &str) -> R<JsonValue>;
    fn create_task(_p: &str, _a: &str, _d: &str, _c: &[String], _dep: &[String], _asgn: Option<&str>) -> R<JsonValue>;
    fn delegate_task(_t: &str, _a: &str, _ag: &str) -> R<JsonValue>;
    fn report_task(_t: &str, _a: &str, _ar: &[JsonValue], _ch: &[JsonValue], _s: Option<&str>) -> R<JsonValue>;
    fn cancel_task(_t: &str, _a: &str) -> R<JsonValue>; fn list_tasks(_p: &str) -> R<Vec<JsonValue>>;
    fn inbox(_a: &str, _c: u64, _l: u32) -> R<JsonValue>;
    fn queue(_a: &str, _ac: &str, _c: u64, _l: u32) -> R<JsonValue>;
    fn advance_delivery(_m: &str, _a: &str, _t: wefton_contracts::proto_vocab::DeliveryState, _o: Option<&str>) -> R<JsonValue>;
    fn withdraw_message(_m: &str, _a: &str, _r: &str) -> R<JsonValue>;
    fn say_agent(_r: &me::SayRequest) -> R<JsonValue>; fn wait_for_events(_r: &me::WaitRequest) -> R<JsonValue>;
}
mock_impl! { Mock, rv::ReviewService, "ReviewService", self;
    fn cross_vendor(_t: &str, _r: &str) -> R<bool>;
    fn assign(_t: &str) -> R<rv::ReviewAssignment>; fn evidence(_r: &str) -> R<Vec<rv::EvidenceRef>>; fn packet(_r: &str) -> R<rv::ReviewPacket>;
    fn verdict(_r: &str) -> R<rv::Verdict>;
    fn assign_review(_t: &str, _a: &str, _rv: &str, _f: Option<&str>, _o: bool, _au: Option<&str>) -> R<JsonValue>;
    fn record_review(_t: &str, _a: &str, _rv: &str, _v: &str, _s: Option<&str>, _m: Option<&str>) -> R<JsonValue>;
    fn run_task_checks(_t: &str, _r: Option<u64>, _ld: &std::path::Path, _c: &[String], _w: &std::path::Path) -> R<JsonValue>;
}
mock_impl! { Mock, pr::ProjectService, "ProjectService", self;
    fn projects() -> R<Vec<pr::ProjectRecord>>; fn worktrees(_p: &str) -> R<Vec<pr::WorktreeRecord>>;
    fn select_environment(_p: &str) -> R<pr::EnvironmentSelection>;
    fn set_sandbox(_r: &pr::SandboxSetRequest, _m: Option<&mut pr::SandboxMutation>) -> R<pr::ProjectSandbox>;
    fn active_worktree_count(_p: &str) -> R<usize>;
    fn open_project(_n: &str, _r: Option<&str>, _po: Option<JsonValue>, _a: &str) -> R<pr::ProjectRecord>;
    fn get_project(_p: &str) -> R<pr::ProjectRecord>;
    fn effective_project_limits(_p: &str) -> R<JsonValue>;
    fn prepare_worker_git_copy(_r: &pr::WorkerGitCopyRequest) -> R<pr::WorkerGitCopy>;
    fn hand_back_worker_git(_r: &pr::WorkerGitHandbackRequest)
        -> R<wefton_contracts::platform_policy_records::GitMetadataAuthority>;
    fn release_worker_git_copy(_r: &pr::WorkerGitCopyReleaseRequest) -> R<pr::WorkerGitCopyRelease>;
    fn sync_worker_git(_r: &pr::WorkerGitSyncRequest) -> R<pr::WorkerGitSyncResult>;
}
mock_impl! { Mock, us::UsageService, "UsageService", self;
    fn notice_body(_c: &uo::UsageNoticeCandidate) -> R<us::NoticeBody>;
    fn check(_r: &uc::CheckRequest, _n: std::time::SystemTime) -> R<uc::UsageCheckResult>;
    fn collect_for_verification(_r: &[String], _c: &ur::UsageLaunchContext) -> R<us::VerificationUsageResult>;
    fn quota_before_turn(p: &str, a: &str, _pool: &wefton_contracts::model_ids::SeatPool, i: bool, _now: std::time::SystemTime) -> R<Option<us::QuotaHold>> => {
        let (r, m) = (_pool.runtime(), _pool.model());
        self.note(format!("quota:{p}:{a}:{r}:{m:?}:{i}"));
        Ok(Some(us::QuotaHold { limits: Vec::new(), runtime: r.to_string(), pool: "p".to_string(), quota_group: wefton_contracts::usage_records::QuotaGroup { pool: "p".into(), model_scope: None }, window: "w".to_string(), exhausted: true, resets_at: None, hint: "h".to_string(), source: us::QuotaHoldSource::Refusal }))
    };
    fn budget_status(_p: &str, _a: &str) -> R<JsonValue>; fn usage_status(_p: &str, _a: &str) -> R<JsonValue>;
    fn admit_turn(_r: &us::TurnReservationRequest, _a: &str, _pool: &wefton_contracts::model_ids::SeatPool, _i: bool, _token: &us::AdmissionToken, _lock: &wefton_state_ports::store::project_lock::ProjectLock) -> R<us::PreTurnAdmission> => { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "Turn admission is unavailable".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("turn_admission_unavailable".to_string()))]) }) };
    fn refund_start_failure(_r: &us::TurnReservationRequest, _id: &str) -> R<bool> => { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "Turn admission is unavailable".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("turn_admission_unavailable".to_string()))]) }) };

}
mock_impl! { Mock, sk::SkillService, "SkillService", self;
    fn approved_versions(_c: &sk::SkillCallContext) -> R<Vec<sk::ApprovedContentVersion>>; fn route(_r: &sk::RouteRequest) -> R<sk::RouteResult>;
    fn read(_r: &sk::ReadRequest) -> R<sk::SkillPage>; fn datasets(_c: &sk::SkillCallContext) -> R<Vec<sk::SkillDataset>>;
    fn package(_c: &sk::SkillCallContext, _s: &str) -> R<sk::SkillPackage>;
}
mock_impl! { Mock, mo::ModelService, "ModelService", self;
    fn catalog() -> R<Vec<mo::CatalogEntry>>; fn provider_identity(_p: &str) -> R<mo::CatalogEntry>; fn route(_m: &str) -> R<mo::RoutePolicy>;
    fn cost_policy() -> R<mo::CostPolicy>; fn sync(_r: &mo::SyncRequest) -> R<mo::ModelSyncSummary>;
    fn model_policy(_p: Option<&str>) -> R<JsonValue>;
}
mock_impl! { Mock, pl::PluginService, "PluginService", self;
    fn manifest_inventory() -> R<Vec<pl::ManifestEntry>>; fn approve(_p: &str) -> R<pl::ManifestEntry>; fn probe(_p: &str) -> R<pl::ProbeReport>;
}
mock_impl! { Mock, im::ImageService, "ImageService", self;
    fn verify_candidate(_c: &str) -> R<im::CandidateVerification>; fn project_environment(_p: &str) -> R<im::ProjectEnvironment>;
}
mock_impl! { Mock, iso::IsolationService, "IsolationService", self;
    fn authorize_launch_retained(r: &pf::BackendSpawnRequest, o: &dyn iso::RetainedLaunchOwner) -> R<iso::AuthorizedLaunch> => { assert_eq!(r.request_id, "spawn"); assert_eq!(o.lease_id(), "retained"); self.note("retained-launch".into()); Err(mock_err("IsolationService", "authorize_launch_retained")) };
    fn authorize_launch(_r: &pf::BackendSpawnRequest) -> R<iso::AuthorizedLaunch>; fn prepare_mount(_p: &iso::MountPlan) -> R<iso::MountPlan>;
    fn credential_context(_p: &str) -> R<ur::UsageLaunchContext>; fn egress_plan(_p: &str) -> R<iso::EgressPlan>;
    fn launch_context(_p: &str) -> R<ur::UsageLaunchContext>;
}
mock_impl! { Mock, si::SigninService, "SigninService", self;
    fn plan_login(_r: &str) -> R<si::LoginPlan>; fn login_status(_r: &str) -> R<si::LoginStatus>;
    fn credential_reference(_r: &str) -> R<si::CredentialReference>;
    fn earlier_login_store(_r: &str) -> R<Option<si::LoginStoreRecord>>;
}
mock_impl! { Mock, lc::LifecycleService, "LifecycleService", self;
    fn register_tree(_t: &ptr::ProcessTreeIdentity) -> R<ptr::TreeRegistrationResult>;
    fn acquire_claim(_r: &lc::LifecycleClaimAcquireRequest) -> R<ptr::LifecycleClaimResult>;
    fn release_claim(_r: &lc::LifecycleClaimReleaseRequest) -> R<ptr::LifecycleClaimResult>;
    fn liveness(_r: &ptr::TreeLivenessRequest) -> R<ptr::TreeLivenessResult>; fn close(_r: &ptr::TreeCloseRequest) -> R<ptr::TreeCloseResult>;
}
mock_impl! { Mock, wefton_feature_ports::lifecycle_events::LifecycleClocks, "LifecycleClocks", self;
    fn start_clock(_id: &str, _scope: &wefton_contracts::platform_records::PlatformScope, _epoch: u64, _phase: &str, _budget: u64) -> R<wefton_contracts::platform_policy_records::OperationClock>;
    fn clock(_id: &str) -> R<wefton_contracts::platform_policy_records::OperationClock>;
    fn reconcile_clock(_clock: &wefton_contracts::platform_policy_records::OperationClock) -> R<wefton_contracts::platform_policy_records::ClockReconcileResult>;
}
mock_impl! { Mock, rc::RecoveryService, "RecoveryService", self;
    fn flush(_r: &prr::RecoveryFlushRequest) -> R<prr::RecoveryFlushResult>;
    fn reconcile(_r: &prr::RecoveryReconcileRequest) -> R<prr::RecoveryReconcileResult>;
}
mock_impl! { Mock, st::SetupService, "SetupService", self;
    fn confirmed_setup() -> R<st::SetupChoice>; fn startup_choices() -> R<Vec<st::SetupChoice>>;
    fn installation_records() -> R<Vec<st::InstallationRecord>>; fn registration_inventory() -> R<Vec<prr::RegistrationInventoryRecord>>;
    fn plan(_r: &st::RegistrationPlanRequest) -> R<prr::RegistrationResult>;
    fn apply(_r: &st::RegistrationApplyRequest, _c: &ptr::LifecycleClaim) -> R<prr::RegistrationResult>;
    fn disable(_r: &st::RegistrationDisableRequest, _c: &ptr::LifecycleClaim) -> R<prr::RegistrationResult>;
    fn remove(_r: &st::RegistrationRemoveRequest, _c: &ptr::LifecycleClaim) -> R<prr::RegistrationResult>;
    fn read_setup_sandbox(_d: Option<&std::path::Path>, _c: &std::path::Path, _e: Option<&str>) -> R<Option<JsonValue>>;
}
mock_impl! { Mock, mt::MaintenanceService, "MaintenanceService", self;
    fn diagnostics(_p: &str) -> R<mt::DiagnosticReport>; fn cleanup(_r: &mt::CleanupRequest) -> R<mt::DiagnosticReport>;
    fn schedule_maintenance(_p: &str) -> R<mt::ScheduledMaintenance>;
    fn read_setup_sandbox(_d: Option<&std::path::Path>, _c: &std::path::Path, _e: Option<&str>) -> R<Option<JsonValue>>;
}
mock_impl! { Mock, po::PolicyService, "PolicyService", self;
    fn approval(_a: &str) -> R<po::ApprovalDecision>; fn guard(_a: &str) -> R<po::GuardDecision>; fn presets() -> R<Vec<po::PolicyPreset>>;
    fn call_policy(_p: &str) -> R<po::PolicyPreset>;
    fn request_approval(_p: &str, _a: &str, _ac: &str, _s: Option<&str>, _r: &str, _e: u64) -> R<JsonValue>;
    fn list_approvals(_p: &str) -> R<Vec<JsonValue>>;
    fn decide_approval(_id: &str, _pr: &str, _d: &str) -> R<JsonValue>;
    fn effective_project_limits(_p: &str) -> R<JsonValue>;
}
mock_impl! { Mock, it::IntakeService, "IntakeService", self;
    fn intake_decision(_c: &str) -> R<it::IntakeDecision>; fn server_catalog(_p: &str) -> R<Vec<it::ServerCatalogEntry>>;
    fn open_authorized_service(_d: &it::IntakeDecision) -> R<it::AuthorizedService>;
    fn propose(_p: &str, _a: &str, _x: &it::IntakeProposal) -> R<JsonValue>;
    fn decide(_k: it::IntakeKind, _i: &str, _p: &str, _d: it::IntakeState, _r: Option<&str>) -> R<JsonValue>;
    fn revoke(_k: it::IntakeKind, _i: &str, _p: &str, _r: Option<&str>) -> R<JsonValue>;
    fn replay(_k: it::IntakeKind, _p: &str, _a: &str) -> R<JsonValue>; fn list(_k: it::IntakeKind, _p: &str) -> R<JsonValue>;
    fn issue_agent_token(_p: &str, _a: &str, _t: u64) -> R<String>;
}
mock_impl! { Mock, up::UpdateService, "UpdateService", self;
    fn select_version(_r: &str) -> R<ppr::VersionSelectionResult>; fn stage(_v: &ppr::LaunchVersionIdentity) -> R<up::StagedVersion>;
    fn lease(_r: &ppr::LeaseRequest) -> R<ppr::LeaseResult>;
    fn lease_for_launch(_r: &ppr::LeaseRequest, _c: &mut dyn up::NativeLaunchCommit) -> R<ppr::LeaseResult> => {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "launch audit fence is unavailable".to_string(),
            details: std::collections::BTreeMap::from([
                ("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audit_fence_unavailable".to_string())),
                ("committed".to_string(), wefton_foundation::core_error::JsonValue::Bool(false)),
                ("keys".to_string(), wefton_foundation::core_error::JsonValue::Array(vec![])),
            ]),
        })
    };
}
mock_impl! { Mock, mc::TierSource, "TierSource", self;
    fn tiers(p: &str, a: &str) -> R<mc::TierProjection> => { self.note(format!("tiers:{p}:{a}")); Err(mock_err("TierSource", "tiers")) };
}
mock_impl! { Mock, mc::ChoiceSource, "ChoiceSource", self;
    fn select(_r: &mc::ChoiceRequest, _t: &mc::TierProjection, _c: &[ur::RuntimeCapabilityRecord], _g: &[mc::Gate], _o: Option<&mc::TaskModelOverride>) -> R<mc::ChoiceSelection>;
    fn admitted_choices(_p: &str, _s: &mc::ChoiceSelector, _a: &str) -> R<Vec<mc::AdmittedChoice>>;
}
mock_impl! { Mock, bc::BatchCheckSource, "BatchCheckSource", self;
    fn evaluate(_p: &mc::BatchPlan, _f: &bc::FrozenBatchInputs) -> R<bc::BatchCheck>;
}
mock_impl! { Mock, wefton_feature_ports::usage_reading::TokenSource, "TokenSource", self;
    fn snapshot(_p: &str) -> R<wefton_contracts::usage_records::TokenSnapshot>;
}
mock_impl! { Mock, iso::LaunchAuthorization, "LaunchAuthorization", self;
    fn authorize_scoped(p: &ppr::EffectivePolicy, s: &wefton_contracts::launch_scope::LaunchScope) -> R<ppr::PolicyDecisionResult> => { assert_eq!(p.request_id, "test-request"); assert_eq!(s.session_id, "session"); self.note("scoped".into()); Err(mock_err("LaunchAuthorization", "authorize_scoped")) };
    fn authorize_retained(p: &ppr::EffectivePolicy, s: &wefton_contracts::launch_scope::LaunchScope, o: &dyn iso::RetainedLaunchOwner, d: &pf::PlatformDeadline) -> R<ppr::PolicyDecisionResult> => { assert_eq!(p.request_id, "test-request"); assert_eq!(s.session_id, "session"); assert_eq!(o.lease_id(), "retained"); assert_eq!(d.operation_id, "op-1"); self.note("retained".into()); Err(mock_err("LaunchAuthorization", "authorize_retained")) };
    fn authorize(_p: &ppr::EffectivePolicy) -> R<ppr::PolicyDecisionResult>;
    fn authorize_recovery(_r: &ppr::RecoveryPolicyRequest) -> R<ppr::PolicyDecisionResult>;
}
mock_impl! { Mock, sk::EncodingService, "EncodingService", self;
    fn encode(i: &sk::EphemeralText, _r: &sk::ModelRecipe, c: &sk::SkillCallContext) -> R<sk::EncodedVector> => {
        self.note(format!("encode:{i}:{}", c.principal));
        Err(mock_err("EncodingService", "encode"))
    };
}
mock_impl! { Mock, mtn::TuningSource, "TuningSource", self;
    fn view(_p: &str, _r: Option<mtn::TuningRole>, _t: Option<mc::Tier>, _a: &str) -> R<mtn::TuningView>;
    fn pick(_r: &mtn::PickRequest) -> R<mtn::TuningDecision>; fn pin(_r: &mtn::PinRequest) -> R<mtn::TuningMutationResult>;
    fn cap(_r: &mtn::CapRequest) -> R<mtn::TuningMutationResult>;
}

mock_impl! { Mock, it::EffectAuthorization, "EffectAuthorization", self;
    fn authorize_effect(_p: &str, _o: &str, _s: &it::EffectScope) -> R<it::EffectEvidence>;
    fn with_effect(_e: &it::EffectEvidence, _p: &str, _o: &str, _s: &it::EffectScope, _f: &mut dyn FnMut() -> R<()>) -> R<()>;
    fn with_native_writer(_e: &it::EffectEvidence, _p: &str, _s: &it::EffectScope, _r: &[it::EffectScope], _f: &mut dyn FnMut() -> R<ptr::ProcessTreeIdentity>) -> R<ptr::ProcessTreeIdentity>;
}

macro_rules! per_variant {
    ($($i:literal $v:ident),* $(,)?) => {
        const NAMES: [&str; 29] = [ $( stringify!($v), )* ];
        fn bound_at(i: usize, m: &Arc<Mock>) -> BoundService {
            match i { $( $i => BoundService::$v(m.clone()), )* _ => panic!("no variant {i}") }
        }
        fn slot_at(i: usize) -> ServiceSlot {
            match i { $( $i => ServiceSlot::$v, )* _ => panic!("no slot {i}") }
        }
        fn ident(b: &BoundService) -> (usize, *const ()) {
            match b { $( BoundService::$v(a) => ($i, Arc::as_ptr(a) as *const ()), )* }
        }
    };
}
per_variant! {
    0 Agents, 1 Sessions, 2 Messages, 3 Review, 4 Projects, 5 Usage, 6 Skills, 7 Models, 8 Plugins,
    9 Images, 10 Isolation, 11 Signin, 12 Lifecycle, 13 Recovery, 14 Setup,
    15 Maintenance, 16 Policy, 17 Intake, 18 Updates, 19 Tiers, 20 Choices, 21 BatchCheck,
    22 Tokens, 23 Authorization, 24 Encoding, 25 Tuning, 26 MessageRecovery, 27 Effects,
    28 LifecycleClocks,
}
fn want(tr: &str, methods: &str) -> Vec<WeftonError> {
    methods.split(' ').map(|m| mock_err(tr, m)).collect()
}
fn bind_ok(h: &ServiceHandles, b: BoundService) {
    assert!(matches!(bind_service(h, b), Ok(())));
}
fn handles_with(b: BoundService) -> (wefton_feature_ports::compose::ServiceGraph, ServiceHandles) {
    let mut graph_for_handles =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let h = service_handles(&graph_for_handles);
    bind_ok(&h, b);
    finish_open(&mut graph_for_handles, &h);
    (graph_for_handles, h)
}

fn finish_open(graph: &mut wefton_feature_ports::compose::ServiceGraph, h: &ServiceHandles) {
    for i in 0..NAMES.len() {
        if let Err(error) = bound_service(h, slot_at(i)) {
            assert_eq!(error.code, ErrorCode::NotFound);
            bind_service(h, bound_at(i, &new_mock())).expect("fill slot");
        }
    }
    wefton_feature_ports::compose::open_service_graph(graph, &deadline()).expect("open graph");
}

fn probe_policy() -> ppr::EffectivePolicy {
    ppr::EffectivePolicy {
        interface_revision: "test-v1".to_string(),
        schema_version: 1,
        request_id: "test-request".to_string(),
        scope: scope(),
        reason_code: "test-policy".to_string(),
        actor_ref: "human:test".to_string(),
        authorization_revision: 1,
        policy_revision: 1,
        role: "test-role".to_string(),
        work_access: "test-access".to_string(),
        approved_root_identities: Vec::new(),
        reference_roots: Vec::new(),
        review_roots: Vec::new(),
        data_mounts: Vec::new(),
        git_metadata_roots: Vec::new(),
        git_metadata_authority: None,
        state_identity: "test-state".to_string(),
        version_evidence: None,
        sign_in_store_access_ref: "test-store-ref".to_string(),
        install_identity: "test-install".to_string(),
        env_name_allowlist: Vec::new(),
        secret_ref_names: Vec::new(),
        network: ppr::NetworkPolicy {
            mode: ppr::NetworkMode::None,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: BTreeMap::new(),
        stop_intent_revision: 1,
    }
}
fn probe_batch() -> (mc::BatchPlan, bc::FrozenBatchInputs) {
    let plan = mc::BatchPlan {
        version: 1,
        plan_id: "test-plan".to_string(),
        revision: 1,
        project_id: "test-project".to_string(),
        policy_revision: 1,
        registry_revision: "test-registry".to_string(),
        created_at: std::time::UNIX_EPOCH,
        content_hash: "test-hash".to_string(),
        tasks: Vec::new(),
        outside_work_assumption: "test".to_string(),
        assumptions: Vec::new(),
    };
    let frozen = bc::FrozenBatchInputs {
        evaluation_id: "test-evaluation".to_string(),
        readings: Vec::new(),
        health: Vec::new(),
        forecasts: Vec::new(),
        digests: Vec::new(),
        pacing: Vec::new(),
        unused: Vec::new(),
        eligibility: ur::EligibilitySnapshot {
            project_id: "test-project".to_string(),
            evaluated_bindings: Vec::new(),
            readiness: Vec::new(),
            eligible_agents: None,
            eligible_queued_task_ids: None,
            eligible_queued_task_count: None,
            evaluation_id: "test-evaluation".to_string(),
            observed_at_utc: std::time::UNIX_EPOCH,
            unknown: true,
            reasons: Vec::new(),
        },
    };
    (plan, frozen)
}
fn probe(service: &BoundService) -> WeftonError {
    match service {
        BoundService::Agents(s) => err_of(s.roster("test-project")),
        BoundService::Sessions(s) => err_of(s.assemble_prompt("test-session")),
        BoundService::Messages(s) => err_of(s.tasks("test-project")),
        BoundService::Review(s) => err_of(s.packet("test-review")),
        BoundService::Projects(s) => err_of(s.projects()),
        BoundService::Usage(s) => err_of(s.budget_status("test-project", "human:test")),
        BoundService::Skills(s) => err_of(s.approved_versions(&call_context())),
        BoundService::Models(s) => err_of(s.catalog()),
        BoundService::Plugins(s) => err_of(s.manifest_inventory()),
        BoundService::Images(s) => err_of(s.verify_candidate("test-candidate")),
        BoundService::Isolation(s) => err_of(s.credential_context("test-project")),
        BoundService::Signin(s) => err_of(s.plan_login("test-runtime")),
        BoundService::Lifecycle(s) => err_of(s.acquire_claim(&acquire_req())),
        BoundService::LifecycleClocks(s) => err_of(s.clock("test-operation")),
        BoundService::Recovery(s) => err_of(s.flush(&flush_req())),
        BoundService::Setup(s) => err_of(s.confirmed_setup()),
        BoundService::Maintenance(s) => err_of(s.diagnostics("test-project")),
        BoundService::Policy(s) => err_of(s.presets()),
        BoundService::Intake(s) => err_of(s.server_catalog("test-project")),
        BoundService::Updates(s) => err_of(s.select_version("test-runtime")),
        BoundService::Tiers(s) => err_of(s.tiers("test-project", "human:test")),
        BoundService::Choices(s) => err_of(s.admitted_choices(
            "test-project",
            &mc::ChoiceSelector::Task("test-task".to_string()),
            "human:test",
        )),
        BoundService::BatchCheck(s) => {
            let (plan, frozen) = probe_batch();
            err_of(s.evaluate(&plan, &frozen))
        }
        BoundService::Tokens(s) => err_of(s.snapshot("test-project")),
        BoundService::Authorization(s) => err_of(s.authorize(&probe_policy())),
        BoundService::Encoding(s) => err_of(s.encode(
            &"test-text".to_string(),
            &sk::ModelRecipe {
                model_id: "test-model".to_string(),
                dimensions: 8,
            },
            &call_context(),
        )),
        BoundService::Tuning(s) => err_of(s.view("test-project", None, None, "human:test")),
        BoundService::MessageRecovery(s) => err_of(s.settle_message("test-task")),
        BoundService::Effects(s) => err_of(s.authorize_effect(
            "human:test",
            "test-operation",
            &it::EffectScope {
                project_id: Some("test-project".to_string()),
                task_id: None,
                workspace_root: None,
                workspace_identity: None,
                resource: None,
                runtime_id: None,
                plugin_id: None,
                run_id: None,
            },
        )),
    }
}

fn scope() -> pf::PlatformScope {
    pf::PlatformScope {
        os: "linux".to_string(),
        user_identity: "u-1".to_string(),
        data_dir_identity: "d-1".to_string(),
        project_id: Some("p-1".to_string()),
    }
}

fn deadline() -> pf::PlatformDeadline {
    pf::PlatformDeadline {
        operation_id: "op-1".to_string(),
        phase: "run".to_string(),
        remaining_ms: 1000,
        absolute_not_after_utc: None,
        clock_evidence: pf::ClockEvidence::Verified,
    }
}

fn acquire_req() -> lc::LifecycleClaimAcquireRequest {
    lc::LifecycleClaimAcquireRequest {
        interface_revision: "r1".to_string(),
        schema_version: 1,
        request_id: "req-1".to_string(),
        scope: scope(),
        reason_code: "start".to_string(),
        operation_id: "op-1".to_string(),
        requester_identity: "human:a".to_string(),
        deadline: deadline(),
        data_dir_identity: "d-1".to_string(),
        owner_identity: "o-1".to_string(),
        owner_epoch: 1,
        expected_fencing_revision: 0,
        resource_identity: "res-1".to_string(),
    }
}

fn release_req() -> lc::LifecycleClaimReleaseRequest {
    lc::LifecycleClaimReleaseRequest {
        interface_revision: "r1".to_string(),
        schema_version: 1,
        request_id: "req-2".to_string(),
        scope: scope(),
        reason_code: "stop".to_string(),
        operation_id: "op-2".to_string(),
        requester_identity: "human:a".to_string(),
        deadline: deadline(),
        data_dir_identity: "d-1".to_string(),
        owner_identity: "o-1".to_string(),
        owner_epoch: 1,
        fencing_revision: 1,
        resource_identity: "res-1".to_string(),
        claim_ref: "claim-1".to_string(),
    }
}

fn flush_req() -> prr::RecoveryFlushRequest {
    prr::RecoveryFlushRequest {
        interface_revision: "r1".to_string(),
        schema_version: 1,
        request_id: "req-3".to_string(),
        scope: scope(),
        reason_code: "suspend".to_string(),
        event_id: "ev-1".to_string(),
        owner_epoch: 1,
        work_ids: vec!["w-1".to_string()],
        stop_intent_revision: 1,
        notice_deadline: None,
        deadline: deadline(),
        cancel_ref: "c-1".to_string(),
    }
}

fn reconcile_req() -> prr::RecoveryReconcileRequest {
    prr::RecoveryReconcileRequest {
        interface_revision: "r1".to_string(),
        schema_version: 1,
        request_id: "req-4".to_string(),
        scope: scope(),
        reason_code: "resume".to_string(),
        recovery_id: "rec-1".to_string(),
        event_id: "ev-2".to_string(),
        owner_epoch: 1,
        work_ids: vec!["w-1".to_string()],
        checkpoint_revision: 1,
        stop_intent_revision: 1,
        deadline: deadline(),
        cancel_ref: "c-2".to_string(),
    }
}

fn model_recipe() -> sk::ModelRecipe {
    sk::ModelRecipe {
        model_id: "mock-model".to_string(),
        dimensions: 768,
    }
}

fn call_context() -> sk::SkillCallContext {
    sk::SkillCallContext {
        principal: "human:a".to_string(),
        scope: sk::SkillScope::Project("p-1".to_string()),
        deadline: std::time::UNIX_EPOCH,
        cancel_ref: "c-1".to_string(),
    }
}

fn lock_request() -> ag::AgentLockRequest {
    ag::AgentLockRequest {
        project_id: "p-1".to_string(),
        agent_id: "a-1".to_string(),
        kind: "ask".to_string(),
        pid: 1,
        heartbeat_ms: 5000,
        stale_ms: 120_000,
    }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

macro_rules! errs {
    ($h:ident; $($m:ident($($a:expr),*)),* $(,)?) => {
        vec![$(err_of($h.$m($($a),*))),*]
    };
}

fn nf<T>(r: R<T>, slot: &str) {
    assert_named(&err_of(r), ErrorCode::NotFound, slot);
}

fn variant_at(h: &ServiceHandles, i: usize) -> (usize, *const ()) {
    ident(&bound_service(h, slot_at(i)).unwrap_or_else(|e| panic!("{e:?}")))
}
#[test]
fn m1_compose_bound_service_returns_same_instance() {
    let mut graph_for_handles =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let h = service_handles(&graph_for_handles);
    let a = new_mock();
    let tiers: Arc<dyn mc::TierSource> = a.clone();
    assert_eq!(Arc::strong_count(&a), 2);
    bind_ok(&h, BoundService::Tiers(tiers));
    assert_eq!(Arc::strong_count(&a), 2, "the slot holds the one moved Arc");
    finish_open(&mut graph_for_handles, &h);
    match bound_service(&h, ServiceSlot::Tiers) {
        Ok(BoundService::Tiers(b)) => {
            assert!(
                b.tiers("test-project", "human:test") == Err(mock_err("TierSource", "tiers"))
                    && a.log() == vec!["tiers:test-project:human:test"]
            );
            assert_eq!(
                Arc::strong_count(&a),
                2,
                "the proxy does not retain the owner"
            );
        }
        _ => panic!("expected Ok(Tiers)"),
    }
}
#[test]
fn m1_compose_each_variant_binds_only_its_slot() {
    for (i, own) in NAMES.iter().enumerate() {
        let mut graph_for_handles =
            wefton_feature_ports::compose::service_graph(1).expect("test graph");
        let h = service_handles(&graph_for_handles);
        let m = new_mock();
        let mut saved = None;
        bind_ok(&h, bound_at(i, &m));
        for (j, name) in NAMES.iter().enumerate() {
            if j == i {
                let proxy = bound_service(&h, slot_at(j)).expect("bound");
                assert_eq!(variant_at(&h, j).0, i);
                assert_eq!(ident(&proxy).0, i, "slot {own}");
                saved = Some(proxy);
            } else {
                nf(bound_service(&h, slot_at(j)), name);
            }
        }
        finish_open(&mut graph_for_handles, &h);
        let expected = probe(&bound_at(i, &m));
        let before = m.log().len();
        assert_eq!(probe(&saved.expect("saved proxy")), expected);
        assert_eq!(m.log().len(), before + 1);
    }
}
#[test]
fn m1_compose_second_bind_refused_keeps_first() {
    let mut graph_for_handles =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let h = service_handles(&graph_for_handles);
    let (first, second) = (new_mock(), new_mock());
    bind_ok(&h, BoundService::Models(first.clone()));
    let e = err_of(bind_service(&h, BoundService::Models(second.clone())));
    assert_named(&e, ErrorCode::Conflict, "Models");
    finish_open(&mut graph_for_handles, &h);
    assert!({
        let proxy = bound_service(&h, slot_at(7)).expect("bound");
        let expected = probe(&bound_at(7, &first));
        let before = first.log().len();
        ident(&proxy).0 == 7 && probe(&proxy) == expected && first.log().len() == before + 1
    });
    assert_ne!(
        Arc::as_ptr(&first) as *const (),
        Arc::as_ptr(&second) as *const ()
    );
}
#[test]
fn m1_compose_distinct_slots_bind_independently() {
    let mut graph_for_handles =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let h = service_handles(&graph_for_handles);
    let (models, plugins) = (new_mock(), new_mock());
    bind_ok(&h, BoundService::Models(models.clone()));
    bind_ok(&h, BoundService::Plugins(plugins.clone()));
    finish_open(&mut graph_for_handles, &h);
    assert!({
        let proxy = bound_service(&h, slot_at(7)).expect("bound");
        let expected = probe(&bound_at(7, &models));
        let before = models.log().len();
        ident(&proxy).0 == 7 && probe(&proxy) == expected && models.log().len() == before + 1
    });
    assert!({
        let proxy = bound_service(&h, slot_at(8)).expect("bound");
        let expected = probe(&bound_at(8, &plugins));
        let before = plugins.log().len();
        ident(&proxy).0 == 8 && probe(&proxy) == expected && plugins.log().len() == before + 1
    });
}
#[test]
fn m1_compose_failed_read_leaves_slot_open() {
    let mut graph_for_handles =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let h = service_handles(&graph_for_handles);
    nf(bound_service(&h, ServiceSlot::Tuning), "tuning");
    let a = new_mock();
    bind_ok(&h, BoundService::Tuning(a.clone()));
    finish_open(&mut graph_for_handles, &h);
    assert!({
        let proxy = bound_service(&h, slot_at(25)).expect("bound");
        let expected = probe(&bound_at(25, &a));
        let before = a.log().len();
        ident(&proxy).0 == 25 && probe(&proxy) == expected && a.log().len() == before + 1
    });
}
#[test]
fn m1_compose_handles_are_independent() {
    let graph_for_handles_8 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let graph_for_handles_8_1 =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let (h1, h2) = (
        service_handles(&graph_for_handles_8),
        service_handles(&graph_for_handles_8_1),
    );
    bind_ok(&h1, BoundService::Agents(new_mock()));
    let read = bound_service(&h1, ServiceSlot::Agents);
    assert!(matches!(read, Ok(BoundService::Agents(_))));
    nf(bound_service(&h2, ServiceSlot::Agents), "agents");
}
#[test]
fn m1_compose_late_binding_through_sibling_handle() {
    let mut graph_for_handles_9 =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let h = Arc::new(service_handles(&graph_for_handles_9));
    let sibling: Arc<dyn ag::AgentService> = h.clone();
    nf(sibling.current_leader("p-1"), "agents");
    let owner = Arc::new(LeaderMock::default());
    bind_ok(h.as_ref(), BoundService::Agents(owner.clone()));
    finish_open(&mut graph_for_handles_9, h.as_ref());
    assert!(matches!(
        sibling.current_leader("p-1"),
        Ok(Some(ref leader)) if leader == "leader-of-p-1"
    ));
    assert_eq!(
        err_of(sibling.roster("p-1")).message,
        "mock AgentService::roster"
    );
    assert_eq!(*owner.calls.lock().unwrap(), vec!["AgentService::roster"]);
}
#[test]
fn m1_compose_forward_unbound_fails_not_found() {
    let graph_for_handles = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let h = service_handles(&graph_for_handles);
    let recipe = model_recipe();
    let calls = vec![
        (err_of(h.roster("p-1")), "agents"),
        (err_of(h.assemble_prompt("s-1")), "sessions"),
        (err_of(h.tasks("p-1")), "messages"),
        (err_of(h.projects()), "projects"),
        (
            err_of(h.quota_before_turn(
                "p-1",
                "human:a",
                &wefton_contracts::model_ids::SeatPool::new("rt-a", None, None, None),
                true,
                std::time::UNIX_EPOCH,
            )),
            "usage",
        ),
        (err_of(h.catalog()), "models"),
        (err_of(h.manifest_inventory()), "plugins"),
        (err_of(h.verify_candidate("c-1")), "images"),
        (err_of(h.credential_context("p-1")), "isolation"),
        (err_of(h.plan_login("rt-a")), "signin"),
        (err_of(h.acquire_claim(&acquire_req())), "lifecycle"),
        (err_of(h.flush(&flush_req())), "recovery"),
        (err_of(h.confirmed_setup()), "setup"),
        (err_of(h.approval("act-1")), "policy"),
        (err_of(h.select_version("rt-a")), "updates"),
        (
            err_of(h.encode(&"text-1".to_string(), &recipe, &call_context())),
            "encoding",
        ),
    ];
    assert_eq!(calls.len(), 16);
    for (e, slot) in &calls {
        assert_named(e, ErrorCode::NotFound, slot);
    }
}
#[test]
fn m1_forward_agents_six_methods() {
    let (_graph_for_h, h) = handles_with(BoundService::Agents(new_mock()));
    let wait = std::time::Duration::from_secs(30);
    let got = errs!(h; roster("p-1"), current_leader("p-1"), admitted_work("p-1"), bindings("p-1"), capabilities("rt-a"), wait_agent_lock(&lock_request(), wait));
    assert_eq!(
        got,
        want(
            "AgentService",
            "roster current_leader admitted_work bindings capabilities wait_agent_lock"
        )
    );
}
#[test]
fn m1_forward_sessions_prompt_and_event() {
    let (_graph_for_h, h) = handles_with(BoundService::Sessions(new_mock()));
    let got = errs!(h; assemble_prompt("s-1"), latest_event("p-1"));
    assert_eq!(got, want("SessionService", "assemble_prompt latest_event"));
}
#[test]
fn m1_forward_messages_task_queries() {
    let (_graph_for_h, h) = handles_with(BoundService::Messages(new_mock()));
    let got = errs!(h; tasks("p-1"), queued_tasks("p-1"), eligibility("p-1", &strings(&["b-1"]), "e-1"), settle("t-1"));
    assert_eq!(
        got,
        want("MessageService", "tasks queued_tasks eligibility settle")
    );
}
#[test]
fn m1_forward_projects_queries() {
    let (_graph_for_h, h) = handles_with(BoundService::Projects(new_mock()));
    let got = errs!(h; projects(), worktrees("p-1"), select_environment("p-1"));
    assert_eq!(
        got,
        want("ProjectService", "projects worktrees select_environment")
    );
}
#[test]
fn m1_forward_models_queries() {
    let (_graph_for_h, h) = handles_with(BoundService::Models(new_mock()));
    let got = errs!(h; catalog(), provider_identity("prov-1"), route("m-1"), cost_policy());
    assert_eq!(
        got,
        want(
            "ModelService",
            "catalog provider_identity route cost_policy"
        )
    );
}
#[test]
fn m1_forward_plugins_inventory_approve_probe() {
    let (_graph_for_h, h) = handles_with(BoundService::Plugins(new_mock()));
    let got = errs!(h; manifest_inventory(), approve("pl-1"), probe("pl-1"));
    assert_eq!(
        got,
        want("PluginService", "manifest_inventory approve probe")
    );
}
#[test]
fn m1_forward_images_verify_and_environment() {
    let (_graph_for_h, h) = handles_with(BoundService::Images(new_mock()));
    let got = errs!(h; verify_candidate("c-1"), project_environment("p-1"));
    assert_eq!(
        got,
        want("ImageService", "verify_candidate project_environment")
    );
}
#[test]
fn m1_forward_isolation_launch_and_credential() {
    let (_graph_for_h, h) = handles_with(BoundService::Isolation(new_mock()));
    let got = errs!(h; prepare_mount(&iso::MountPlan), credential_context("p-1"), egress_plan("p-1"), launch_context("p-1"));
    assert_eq!(
        got,
        want(
            "IsolationService",
            "prepare_mount credential_context egress_plan launch_context"
        )
    );
}

#[test]
fn m1_forward_signin_plan_status_reference() {
    let (_graph_for_h, h) = handles_with(BoundService::Signin(new_mock()));
    let got = errs!(h; plan_login("rt-a"), login_status("rt-a"), credential_reference("rt-a"));
    assert_eq!(
        got,
        want(
            "SigninService",
            "plan_login login_status credential_reference"
        )
    );
}

#[test]
fn m1_forward_lifecycle_claim_acquire_release() {
    let (_graph_for_h, h) = handles_with(BoundService::Lifecycle(new_mock()));
    let got = errs!(h; acquire_claim(&acquire_req()), release_claim(&release_req()));
    assert_eq!(got, want("LifecycleService", "acquire_claim release_claim"));
}

#[test]
fn m1_forward_recovery_flush_reconcile() {
    let (_graph_for_h, h) = handles_with(BoundService::Recovery(new_mock()));
    let got = errs!(h; flush(&flush_req()), reconcile(&reconcile_req()));
    assert_eq!(got, want("RecoveryService", "flush reconcile"));
}

#[test]
fn m1_forward_setup_no_argument_queries() {
    let (_graph_for_h, h) = handles_with(BoundService::Setup(new_mock()));
    let got = errs!(h; confirmed_setup(), startup_choices(), installation_records(), registration_inventory());
    assert_eq!(
        got,
        want(
            "SetupService",
            "confirmed_setup startup_choices installation_records registration_inventory"
        )
    );
}

#[test]
fn m1_forward_policy_decisions_and_presets() {
    let (_graph_for_h, h) = handles_with(BoundService::Policy(new_mock()));
    let got = errs!(h; approval("act-1"), guard("act-1"), presets(), call_policy("preset-1"));
    assert_eq!(
        got,
        want("PolicyService", "approval guard presets call_policy")
    );
}

#[test]
fn m1_forward_updates_select_version() {
    let (_graph_for_h, h) = handles_with(BoundService::Updates(new_mock()));
    let got = errs!(h; select_version("rt-a"));
    assert_eq!(got, want("UpdateService", "select_version"));
}

#[test]
fn e21_forward_sessions_run_durations() {
    let m = new_mock();
    let (_graph_for_h, h) = handles_with(BoundService::Sessions(m.clone()));
    match h.run_durations("p-1", &strings(&["r-1"])) {
        Ok(v) => {
            assert_eq!(v.len(), 1);
            assert_eq!(v[0].run_id, "r-1");
            assert!(v[0].turn_ids.is_empty());
            assert!(v[0].started_at.is_none() && v[0].ended_at.is_none());
            assert_eq!(v[0].duration_ms, Some(1500));
            assert!(v[0].reason.is_none());
        }
        Err(e) => panic!("expected Ok, got {e:?}"),
    }
    assert_eq!(m.log(), vec!["run_durations:p-1:r-1".to_string()]);
}

#[test]
fn e123_forward_usage_quota_before_turn() {
    let m = new_mock();
    let (_graph_for_h, h) = handles_with(BoundService::Usage(m.clone()));
    match h.quota_before_turn(
        "p-1",
        "human:a",
        &wefton_contracts::model_ids::SeatPool::new("rt-a", None, None, None),
        true,
        std::time::UNIX_EPOCH,
    ) {
        Ok(Some(hold)) => {
            assert_eq!(hold.runtime, "rt-a");
            assert_eq!((hold.pool.as_str(), hold.window.as_str()), ("p", "w"));
            assert!(hold.resets_at.is_none());
            assert_eq!(hold.hint, "h");
        }
        _ => panic!("expected Ok(Some(hold))"),
    }
    assert_eq!(
        m.log(),
        vec!["quota:p-1:human:a:rt-a:None:true".to_string()]
    );
}

#[test]
fn e25_tuning_slot_service_is_callable() {
    let graph_for_h = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let h = service_handles(&graph_for_h);
    bind_ok(&h, BoundService::Tuning(new_mock()));
    let (_positive_graph, positive_h) = handles_with(BoundService::Tuning(new_mock()));
    match bound_service(&positive_h, ServiceSlot::Tuning) {
        Ok(BoundService::Tuning(source)) => {
            let e = err_of(source.view("p-1", None, None, "human:a"));
            assert_eq!(e, mock_err("TuningSource", "view"));
        }
        _ => panic!("expected Ok(Tuning)"),
    }
    for other in [
        ServiceSlot::Models,
        ServiceSlot::Tiers,
        ServiceSlot::Choices,
    ] {
        assert_eq!(err_of(bound_service(&h, other)).code, ErrorCode::NotFound);
    }
}

#[test]
fn m1_forward_encoding_encode() {
    let m = new_mock();
    let (_graph_for_h, h) = handles_with(BoundService::Encoding(m.clone()));
    let e = err_of(h.encode(&"text-1".to_string(), &model_recipe(), &call_context()));
    assert_eq!(e, mock_err("EncodingService", "encode"));
    assert_eq!(m.log(), vec!["encode:text-1:human:a".to_string()]);
}

#[test]
fn x_bound_service_reads_bound_agents() {
    let a = new_mock();
    let (_graph_for_h, h) = handles_with(BoundService::Agents(a.clone()));
    assert!({
        let proxy = bound_service(&h, ServiceSlot::Agents).expect("bound");
        let expected = probe(&bound_at(0, &a));
        let before = a.log().len();
        ident(&proxy).0 == 0 && probe(&proxy) == expected && a.log().len() == before + 1
    });
}

#[test]
fn x_bind_service_into_fresh_handles_is_ok() {
    let graph_for_handles = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let h = service_handles(&graph_for_handles);
    assert!(matches!(
        bind_service(&h, BoundService::Review(new_mock())),
        Ok(())
    ));
    nf(bound_service(&h, ServiceSlot::Skills), "skills");
}

#[test]
fn x_forward_after_failed_bind_keeps_first_service() {
    let (_graph_for_h, h) = handles_with(BoundService::Policy(new_mock()));
    let e = err_of(bind_service(&h, BoundService::Policy(new_mock())));
    assert_named(&e, ErrorCode::Conflict, "policy");
    assert_eq!(err_of(h.guard("act-1")), mock_err("PolicyService", "guard"));
}

fn recovery_items() -> Vec<prr::RecoveryItem> {
    vec![prr::RecoveryItem {
        work_identity_ref: "w-1".to_string(),
        disposition: None,
        lifecycle_state_ref: "state-1".to_string(),
        reason_code: "pending".to_string(),
        checkpoint_ref: None,
        attempt_ref: None,
        effect_evidence: prr::EffectEvidence::Unknown,
        idempotency_evidence_ref: None,
        safe_retry_after: None,
        human_action_key: None,
    }]
}

#[derive(Default)]
struct RecordingRecovery {
    requests: Mutex<Vec<prr::RecoveryReconcileRequest>>,
    calls: Mutex<Vec<String>>,
}

impl me::MessageRecovery for RecordingRecovery {
    fn flush_journal(&self, _request: &prr::RecoveryFlushRequest) -> R<prr::RecoveryFlushResult> {
        self.calls.lock().unwrap().push("flush".to_string());
        Err(mock_err("MessageRecovery", "flush_journal"))
    }
    fn settle_message(&self, task_id: &str) -> R<me::SettlementResult> {
        self.calls.lock().unwrap().push(task_id.to_string());
        Err(mock_err("MessageRecovery", "settle_message"))
    }
    fn reconcile_work(&self, request: &prr::RecoveryReconcileRequest) -> R<Vec<prr::RecoveryItem>> {
        self.requests.lock().unwrap().push(request.clone());
        Ok(recovery_items())
    }
}

fn assert_refusal(error: WeftonError, message: &str, reason: &str) {
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, message);
    assert_eq!(
        error.details,
        BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))])
    );
}

#[test]
fn reconcile_work_default_refuses_unsupported() {
    let (_graph_for_h, h) = handles_with(BoundService::MessageRecovery(new_mock()));
    assert_refusal(
        err_of(h.reconcile_work(&reconcile_req())),
        "Work recovery is unavailable",
        "message_recovery_unavailable",
    );
}

#[test]
fn reconcile_runs_default_refuses_unsupported() {
    let (_graph_for_h, h) = handles_with(BoundService::Sessions(new_mock()));
    assert_refusal(
        err_of(h.reconcile_runs(&reconcile_req())),
        "Session recovery is unavailable",
        "session_recovery_unavailable",
    );
}

#[test]
fn message_recovery_forwarded_to_bound_owner() {
    let owner = Arc::new(RecordingRecovery::default());
    let (_graph_for_h, h) = handles_with(BoundService::MessageRecovery(owner.clone()));
    let request = reconcile_req();
    assert_eq!(h.reconcile_work(&request).unwrap(), recovery_items());
    assert_eq!(*owner.requests.lock().unwrap(), vec![request]);
    assert_eq!(
        err_of(h.flush_journal(&flush_req())).message,
        "mock MessageRecovery::flush_journal"
    );
    assert_eq!(
        err_of(h.settle_message("task-1")).message,
        "mock MessageRecovery::settle_message"
    );
    assert_eq!(*owner.calls.lock().unwrap(), vec!["flush", "task-1"]);
}

#[test]
fn reconcile_runs_forwarded_to_bound_sessions() {
    let owner = Arc::new(RecordingSession {
        requests: Mutex::new(Vec::new()),
        calls: Mutex::new(Vec::new()),
    });
    let (_graph_for_h, h) = handles_with(BoundService::Sessions(owner.clone()));
    let request = reconcile_req();
    assert_eq!(h.reconcile_runs(&request).unwrap(), recovery_items());
    assert_eq!(*owner.requests.lock().unwrap(), vec![request]);
    assert_eq!(
        err_of(h.assemble_prompt("s-1")).message,
        "mock SessionService::assemble_prompt"
    );
    assert_eq!(
        *owner.calls.lock().unwrap(),
        vec!["SessionService::assemble_prompt"]
    );
}

#[test]
fn message_recovery_second_bind_is_conflict() {
    let graph_for_handles = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let h = service_handles(&graph_for_handles);
    bind_ok(&h, BoundService::MessageRecovery(new_mock()));
    let error = err_of(bind_service(&h, BoundService::MessageRecovery(new_mock())));
    assert_named(&error, ErrorCode::Conflict, "MessageRecovery");
}

#[path = "acceptance_compose/usage.rs"]
mod usage_forwarding;

#[test]
fn composition_probe_fixtures_are_consistent() {
    let policy = probe_policy();
    let (plan, frozen) = probe_batch();
    assert_eq!(policy.scope, scope());
    assert_eq!(plan.project_id, frozen.eligibility.project_id);
    let owner = new_mock();
    assert_eq!(
        probe(&BoundService::Authorization(owner.clone())).message,
        "mock LaunchAuthorization::authorize"
    );
    assert_eq!(
        probe(&BoundService::BatchCheck(owner.clone())).message,
        "mock BatchCheckSource::evaluate"
    );
    assert_eq!(owner.log().len(), 2);
}

#[rustfmt::skip]
fn sample_spawn_request(policy: ppr::EffectivePolicy) -> pf::BackendSpawnRequest {
    pf::BackendSpawnRequest {
        interface_revision: "i18".to_string(),
        schema_version: 1,
        request_id: "spawn".to_string(),
        scope: scope(),
        reason_code: "launch".to_string(),
        work: wefton_contracts::platform_tree_records::WorkIdentity {
            interface_revision: "i03".to_string(),
            schema_version: 1,
            request_id: "w".to_string(),
            scope: scope(),
            reason_code: "work".to_string(),
            project_id: "p".to_string(),
            agent_id: "a".to_string(),
            run_id: "r".to_string(),
            session_id: "s".to_string(),
            turn_id: None,
            attempt_id: "at".to_string(),
            request_message_ids: Vec::new(),
            task_ids: Vec::new(),
            runtime_id: "rt".to_string(),
            mode: "run".to_string(),
            context_identity_ref: "c".to_string(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        },
        parent_tree: None,
        version: wefton_contracts::platform_policy_records::LaunchVersionIdentity {
            interface_revision: "i06".to_string(),
            schema_version: 1,
            request_id: "v".to_string(),
            scope: scope(),
            reason_code: "version".to_string(),
            runtime_id: "rt".to_string(),
            mode: "run".to_string(),
            install_id: "i".to_string(),
            selected_version: "1".to_string(),
            artifact_identity: "art".to_string(),
            canonical_executable_identity: "exe".to_string(),
            asset_identities: Vec::new(),
            verification_record_ref: "vr".to_string(),
            capability_record_ref: "cr".to_string(),
            active_generation: 1,
            known_good_ref: None,
            provenance_ref: "pr".to_string(),
            integrity_evidence:
                wefton_contracts::platform_policy_records::IntegrityEvidence::NotPublished,
        },
        lease: ppr::InstallationLease { interface_revision: "i07".into(), schema_version: 1, request_id: "rid".into(), scope: scope(), reason_code: "lease".into(), lease_id: "lease-1".into(), runtime_id: "rt".into(), install_id: "inst".into(), version_identity_ref: "v".into(), purpose: ppr::LeasePurpose::RunUse, owner_identity: "owner".into(), owner_epoch: 1, fencing_revision: 7, expires_at_utc: std::time::UNIX_EPOCH, operation_id: "op".into() },
        policy,
        profile_ref: "p".to_string(),
        runtime_id: "rt".to_string(),
        mode: "run".to_string(),
        argv_template_ref: "argv".to_string(),
        transient_input_ref: "in".to_string(),
        deadline: deadline(),
        cancel_ref: String::new(),
        account_login_ref: None,
        model: None,
        effort: None,
        session_id: None,
        compact: false,
    }
}

struct RetainedOwner(wefton_contracts::platform_tree_records::WorkIdentity);
#[rustfmt::skip]
impl iso::RetainedLaunchOwner for RetainedOwner {
    fn work(&self) -> &wefton_contracts::platform_tree_records::WorkIdentity { &self.0 }
    fn lease_id(&self) -> &str { "retained" }
    fn verify(&self, _: &pf::PlatformScope, _: &wefton_contracts::launch_scope::LaunchScope, _: &ppr::InstallationLease) -> R<()> { Ok(()) }
}

#[test]
#[rustfmt::skip]
fn launch_authorization_forwarders_delegate_and_fail_closed() {
    use iso::LaunchAuthorization as _;
    let policy = probe_policy();
    let request = sample_spawn_request(policy.clone());
    let owner = RetainedOwner(request.work.clone());
    let launch = wefton_contracts::launch_scope::LaunchScope { project_id: "project".into(), agent_id: "agent".into(), session_id: "session".into(), mode: wefton_contracts::launch_scope::RuntimeWriteAccess::Write };
    let mut graph = wefton_feature_ports::compose::service_graph(1).unwrap();
    let handles = service_handles(&graph);
    let check_closed = |h: &ServiceHandles| {
        assert!(h.authorize_launch_retained(&request, &owner).is_err());
        assert!(h.authorize_scoped(&policy, &launch).is_err());
        assert!(h.authorize_retained(&policy, &launch, &owner, &deadline()).is_err());
    };
    check_closed(&handles);
    let mock = new_mock();
    bind_ok(&handles, BoundService::Isolation(mock.clone()));
    bind_ok(&handles, BoundService::Authorization(mock.clone()));
    finish_open(&mut graph, &handles);
    assert_eq!(err_of(handles.authorize_launch_retained(&request, &owner)), mock_err("IsolationService", "authorize_launch_retained"));
    assert_eq!(err_of(handles.authorize_scoped(&policy, &launch)), mock_err("LaunchAuthorization", "authorize_scoped"));
    assert_eq!(err_of(handles.authorize_retained(&policy, &launch, &owner, &deadline())), mock_err("LaunchAuthorization", "authorize_retained"));
    assert_eq!(mock.log(), vec!["retained-launch", "scoped", "retained"]);
    wefton_feature_ports::compose::close_service_graph(&mut graph, &deadline()).unwrap();
    check_closed(&handles);
    assert_eq!(mock.log(), vec!["retained-launch", "scoped", "retained"]);
}
