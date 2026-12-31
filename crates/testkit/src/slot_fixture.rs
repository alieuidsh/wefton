use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_contracts::{
    platform_policy_records as ppr, platform_records as pf, platform_recovery_records as prr,
    platform_tree_records as ptr, proto_envelope as pe, turn_contract as tc,
    usage_check_records as uc, usage_outcome_records as uo, usage_records as ur,
};
use wefton_feature_ports::compose::{BoundService, ServiceSlot, bind_service};
use wefton_feature_ports::{
    agents as ag, batch_check as bc, images as im, intake as it, isolation as iso, lifecycle as lc,
    maintenance as mt, messages as me, model_choice as mc, model_tuning as mtn, models as mo,
    plugins as pl, policy as po, projects as pr, recovery as rc, review as rv, sessions as se,
    setup as st, signin as si, skills as sk, updates as up, usage as us,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

type R<T> = Result<T, WeftonError>;

pub struct Mock {
    pub seen: Mutex<Vec<String>>,
    pub drops: Arc<std::sync::atomic::AtomicUsize>,
}

fn mock_err(tr: &str, method: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("mock {tr}::{method}"),
        details: BTreeMap::new(),
    }
}

pub fn new_mock() -> Arc<Mock> {
    Arc::new(Mock {
        seen: Mutex::new(Vec::new()),
        drops: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    })
}

impl Drop for Mock {
    fn drop(&mut self) {
        self.drops.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Mock {
    fn note(&self, line: String) {
        if let Ok(mut seen) = self.seen.lock() {
            seen.push(line);
        }
    }
}

macro_rules! mock_impl {
    ($ty:ty, $tr:path, $name:literal, $s:ident; $( fn $m:ident($($a:ident : $t:ty),*) -> $r:ty $(=> $body:block)?; )*) => {
        impl $tr for $ty {
            $( fn $m(&$s $(, $a: $t)*) -> $r { $s.note(format!("{}::{}", $name, stringify!($m))); mock_impl!(@record $s, $m $(, $a)*); mock_impl!(@body $name, $m $(, $body)?) } )*
        }
    };
    (@record $s:ident, send, $r:ident) => { $s.note(format!("{:?}", vec![format!("{:?}", &$r.project_id), format!("{:?}", &$r.from), format!("{:?}", &$r.to), format!("{:?}", &$r.message_type), format!("{:?}", &$r.body), format!("{:?}", &$r.idempotency_key), format!("{:?}", &$r.task_id), format!("{:?}", &$r.thread_id), format!("{:?}", &$r.correlation_id), format!("{:?}", &$r.priority), format!("{:?}", &$r.response_required), format!("{:?}", &$r.message_id), format!("{:?}", &$r.context_policy)])); };
    (@record $s:ident, cancel_turn, $r:ident) => { $s.note(format!("{:?}", vec![format!("{:?}", &$r.turn_id), format!("{:?}", &$r.revision), format!("{:?}", &$r.reason.reason), format!("{:?}", &$r.deadline)])); };
    (@record $s:ident, close_session, $r:ident) => { $s.note(format!("{:?}", vec![format!("{:?}", &$r.runtime_session_id), format!("{:?}", &$r.mode), format!("{:?}", &$r.deadline)])); };
    (@record $s:ident, collect_for_verification, $ids:ident, $r:ident) => { $s.note(format!("{:?}:{}", $ids, format!("{:?}", vec![format!("{:?}", &$r.effective_os_identity), format!("{:?}", &$r.launch_context_ref), format!("{:?}", &$r.credential_reference), format!("{:?}", &$r.access_requirements)]))); };
    (@record $s:ident, spawn_agent, $r:ident) => { $s.note(format!("{:?}", vec![format!("{:?}", &$r.project_id), format!("{:?}", &$r.role), format!("{:?}", &$r.actor), format!("{:?}", &$r.runtime), format!("{:?}", &$r.parent), format!("{:?}", &$r.model), format!("{:?}", &$r.effort), format!("{:?}", &$r.worktree), format!("{:?}", &$r.worktree_of), format!("{:?}", &$r.refs), format!("{:?}", &$r.options), format!("{:?}", &$r.no_create_worktree), format!("{:?}", &$r.purpose), format!("{:?}", &$r.name), format!("{:?}", &$r.task_class)])); };
    (@record $s:ident, retire_agent, $r:ident) => { $s.note(format!("{:?}", vec![format!("{:?}", &$r.agent), format!("{:?}", &$r.actor), format!("{:?}", &$r.project_id), format!("{:?}", &$r.keep_refs), format!("{:?}", &$r.remove_worktree), format!("{:?}", &$r.remove_state), format!("{:?}", &$r.force), format!("{:?}", &$r.all), format!("{:?}", &$r.keep_state)])); };
    (@record $s:ident, say_agent, $r:ident) => { $s.note(format!("{:?}", vec![format!("{:?}", &$r.agent), format!("{:?}", &$r.text), format!("{:?}", &$r.actor), format!("{:?}", &$r.project_id), format!("{:?}", &$r.from), format!("{:?}", &$r.message_type), format!("{:?}", &$r.request_id), format!("{:?}", &$r.context)])); };
    (@record $s:ident, ask_agent, $r:ident) => { $s.note(format!("{:?}", vec![format!("{:?}", &$r.routing), format!("{:?}", &$r.agent), format!("{:?}", &$r.text), format!("{:?}", &$r.actor), format!("{:?}", &$r.project_id), format!("{:?}", &$r.from), format!("{:?}", &$r.request_id), format!("{:?}", &$r.task), format!("{:?}", &$r.task_assign), format!("{:?}", &$r.task_tier), format!("{:?}", &$r.write), format!("{:?}", &$r.model), format!("{:?}", &$r.effort), format!("{:?}", &$r.named_choice), format!("{:?}", &$r.timeout_min), format!("{:?}", &$r.context), format!("{:?}", &$r.ignore_quota), format!("{:?}", &$r.kind), format!("{:?}", &$r.files)])); };
    (@record $s:ident, begin_ask, $r:ident) => { $s.note(format!("{:?}", vec![format!("{:?}", &$r.routing), format!("{:?}", &$r.agent), format!("{:?}", &$r.text), format!("{:?}", &$r.actor), format!("{:?}", &$r.project_id), format!("{:?}", &$r.from), format!("{:?}", &$r.request_id), format!("{:?}", &$r.task), format!("{:?}", &$r.task_assign), format!("{:?}", &$r.task_tier), format!("{:?}", &$r.write), format!("{:?}", &$r.model), format!("{:?}", &$r.effort), format!("{:?}", &$r.named_choice), format!("{:?}", &$r.timeout_min), format!("{:?}", &$r.context), format!("{:?}", &$r.ignore_quota), format!("{:?}", &$r.kind), format!("{:?}", &$r.files)])); };
    (@record $s:ident, wait_for_events, $r:ident) => { $s.note(format!("{:?}", vec![format!("{:?}", &$r.project_id), format!("{:?}", &$r.actor_ref), format!("{:?}", &$r.agent), format!("{:?}", &$r.for_kinds), format!("{:?}", &$r.since), format!("{:?}", &$r.timeout_ms), format!("{:?}", &$r.poll_ms)])); };
    (@record $s:ident, set_sandbox, $r:ident, $m:ident) => { $s.note(format!("{:?}:{:?}", $r, $m.as_ref().map(|f| &raw const **f))); };
    (@record $s:ident, start_turn, $r:ident, $e:ident) => { $s.note(format!("{}:{:p}", format!("{:?}", vec![format!("{:?}", &$r.message_id), format!("{:?}", &$r.turn_id), format!("{:?}", &$r.runtime_session_id), format!("{:?}", &$r.context_policy), format!("{:?}", &$r.text), format!("{:?}", &$r.prompt_member_ids), format!("{:?}", &$r.timeouts), format!("{:?}", &$r.deadline), format!("{:?}", &$r.cancellation_ref)]), &raw const *$e)); };
    (@record $s:ident, lease_for_launch, $r:ident, $c:ident) => { $s.note(format!("{:?}:{:p}", $r, &raw const *$c)); };
    (@record $s:ident, with_effect, $e:ident, $p:ident, $o:ident, $scope:ident, $f:ident) => { $s.note(format!("{:?}:{:?}:{:?}:{:?}:{:p}", $e, $p, $o, $scope, &raw const *$f)); };
    (@record $s:ident, with_native_writer, $e:ident, $p:ident, $scope:ident, $r:ident, $f:ident) => { $s.note(format!("{:?}:{:?}:{:?}:{:?}:{:p}", $e, $p, $scope, $r, &raw const *$f)); };
    (@record $s:ident, $m:ident $(, $a:ident)*) => { $s.note(format!("{:?}", ($(&$a,)*))); };
    (@body $name:literal, $m:ident) => { Err(mock_err($name, stringify!($m))) };
    (@body $name:literal, $m:ident, $body:block) => { $body };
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
mock_impl! { Mock, se::SessionService, "SessionService", self;
    fn session_command(_c: &se::SessionCommand) -> R<()>;
    fn start_turn(_r: &tc::TurnRequest, _e: &mut dyn FnMut(tc::TurnEvent)) -> R<tc::TurnResult> => {
        _e(tc::TurnEvent { turn_id: "fixture-turn".into(), runtime_session_id: "fixture-session".into(), request_message_ids: vec!["fixture-message".into()], observed_at: std::time::UNIX_EPOCH, event: tc::TurnEventKind::Started });
        Err(mock_err("SessionService", "start_turn"))
    };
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
    fn reconcile_runs(_r: &prr::RecoveryReconcileRequest) -> R<Vec<prr::RecoveryItem>>;
}
mock_impl! { Mock, me::MessageRecovery, "MessageRecovery", self;
    fn flush_journal(_r: &prr::RecoveryFlushRequest) -> R<prr::RecoveryFlushResult>;
    fn settle_message(_t: &str) -> R<me::SettlementResult>;
    fn reconcile_work(_r: &prr::RecoveryReconcileRequest) -> R<Vec<prr::RecoveryItem>>;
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
    fn resolve_native_owner_refs(_s: &pf::PlatformScope, _r: &str, _i: &[String], _w: &[String], _t: &[String], _c: Option<&ptr::LifecycleClaim>, _d: &pf::PlatformDeadline) -> R<Option<(Vec<ptr::WorkIdentity>, Vec<ptr::ProcessTreeIdentity>)>>;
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
        let _ = _c.commit_run_use("fixture-group", Some(17), &BTreeMap::new());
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
    fn tiers(_p: &str, _a: &str) -> R<mc::TierProjection>;
}
mock_impl! { Mock, mc::ChoiceSource, "ChoiceSource", self;
    fn select(_r: &mc::ChoiceRequest, _t: &mc::TierProjection, _c: &[ur::RuntimeCapabilityRecord], _g: &[mc::Gate], _o: Option<&mc::TaskModelOverride>) -> R<mc::ChoiceSelection>;
    fn admitted_choices(_p: &str, _s: &mc::ChoiceSelector, _a: &str) -> R<Vec<mc::AdmittedChoice>>;
}
mock_impl! { Mock, bc::BatchCheckSource, "BatchCheckSource", self;
    fn evaluate(_p: &mc::BatchPlan, _f: &bc::FrozenBatchInputs) -> R<bc::BatchCheck>;
}
mock_impl! { Mock, wefton_feature_ports::usage_reading::TokenSource, "TokenSource", self;
    fn snapshot(p: &str) -> R<wefton_contracts::usage_records::TokenSnapshot> => {
        self.note(format!("snapshot:{p:?}"));
        Err(mock_err("TokenSource", "snapshot"))
    };
}
mock_impl! { Mock, iso::LaunchAuthorization, "LaunchAuthorization", self;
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
    fn with_effect(_e: &it::EffectEvidence, _p: &str, _o: &str, _s: &it::EffectScope, _f: &mut dyn FnMut() -> R<()>) -> R<()> => { _f()?; Err(mock_err("EffectAuthorization", "with_effect")) };
    fn with_native_writer(_e: &it::EffectEvidence, _p: &str, _s: &it::EffectScope, _r: &[it::EffectScope], _f: &mut dyn FnMut() -> R<ptr::ProcessTreeIdentity>) -> R<ptr::ProcessTreeIdentity> => { let _ = _f(); Err(mock_err("EffectAuthorization", "with_native_writer")) };
}
fn services() -> Vec<(ServiceSlot, BoundService)> {
    vec![
        (ServiceSlot::Agents, BoundService::Agents(new_mock())),
        (ServiceSlot::Sessions, BoundService::Sessions(new_mock())),
        (ServiceSlot::Messages, BoundService::Messages(new_mock())),
        (ServiceSlot::Review, BoundService::Review(new_mock())),
        (ServiceSlot::Projects, BoundService::Projects(new_mock())),
        (ServiceSlot::Usage, BoundService::Usage(new_mock())),
        (ServiceSlot::Skills, BoundService::Skills(new_mock())),
        (ServiceSlot::Models, BoundService::Models(new_mock())),
        (ServiceSlot::Plugins, BoundService::Plugins(new_mock())),
        (ServiceSlot::Images, BoundService::Images(new_mock())),
        (ServiceSlot::Isolation, BoundService::Isolation(new_mock())),
        (ServiceSlot::Signin, BoundService::Signin(new_mock())),
        (ServiceSlot::Lifecycle, BoundService::Lifecycle(new_mock())),
        (ServiceSlot::Recovery, BoundService::Recovery(new_mock())),
        (ServiceSlot::Setup, BoundService::Setup(new_mock())),
        (
            ServiceSlot::Maintenance,
            BoundService::Maintenance(new_mock()),
        ),
        (ServiceSlot::Policy, BoundService::Policy(new_mock())),
        (ServiceSlot::Intake, BoundService::Intake(new_mock())),
        (ServiceSlot::Updates, BoundService::Updates(new_mock())),
        (ServiceSlot::Tiers, BoundService::Tiers(new_mock())),
        (ServiceSlot::Choices, BoundService::Choices(new_mock())),
        (
            ServiceSlot::BatchCheck,
            BoundService::BatchCheck(new_mock()),
        ),
        (ServiceSlot::Tokens, BoundService::Tokens(new_mock())),
        (
            ServiceSlot::Authorization,
            BoundService::Authorization(new_mock()),
        ),
        (ServiceSlot::Encoding, BoundService::Encoding(new_mock())),
        (ServiceSlot::Tuning, BoundService::Tuning(new_mock())),
        (
            ServiceSlot::MessageRecovery,
            BoundService::MessageRecovery(new_mock()),
        ),
        (ServiceSlot::Effects, BoundService::Effects(new_mock())),
    ]
}
pub fn services_of(owner: &Arc<Mock>) -> Vec<(ServiceSlot, BoundService)> {
    vec![
        (ServiceSlot::Agents, BoundService::Agents(owner.clone())),
        (ServiceSlot::Sessions, BoundService::Sessions(owner.clone())),
        (ServiceSlot::Messages, BoundService::Messages(owner.clone())),
        (ServiceSlot::Review, BoundService::Review(owner.clone())),
        (ServiceSlot::Projects, BoundService::Projects(owner.clone())),
        (ServiceSlot::Usage, BoundService::Usage(owner.clone())),
        (ServiceSlot::Skills, BoundService::Skills(owner.clone())),
        (ServiceSlot::Models, BoundService::Models(owner.clone())),
        (ServiceSlot::Plugins, BoundService::Plugins(owner.clone())),
        (ServiceSlot::Images, BoundService::Images(owner.clone())),
        (
            ServiceSlot::Isolation,
            BoundService::Isolation(owner.clone()),
        ),
        (ServiceSlot::Signin, BoundService::Signin(owner.clone())),
        (
            ServiceSlot::Lifecycle,
            BoundService::Lifecycle(owner.clone()),
        ),
        (ServiceSlot::Recovery, BoundService::Recovery(owner.clone())),
        (ServiceSlot::Setup, BoundService::Setup(owner.clone())),
        (
            ServiceSlot::Maintenance,
            BoundService::Maintenance(owner.clone()),
        ),
        (ServiceSlot::Policy, BoundService::Policy(owner.clone())),
        (ServiceSlot::Intake, BoundService::Intake(owner.clone())),
        (ServiceSlot::Updates, BoundService::Updates(owner.clone())),
        (ServiceSlot::Tiers, BoundService::Tiers(owner.clone())),
        (ServiceSlot::Choices, BoundService::Choices(owner.clone())),
        (
            ServiceSlot::BatchCheck,
            BoundService::BatchCheck(owner.clone()),
        ),
        (ServiceSlot::Tokens, BoundService::Tokens(owner.clone())),
        (
            ServiceSlot::Authorization,
            BoundService::Authorization(owner.clone()),
        ),
        (ServiceSlot::Encoding, BoundService::Encoding(owner.clone())),
        (ServiceSlot::Tuning, BoundService::Tuning(owner.clone())),
        (
            ServiceSlot::MessageRecovery,
            BoundService::MessageRecovery(owner.clone()),
        ),
        (ServiceSlot::Effects, BoundService::Effects(owner.clone())),
    ]
}

pub fn fill(handles: &wefton_feature_ports::compose::ServiceHandles, omit: Option<ServiceSlot>) {
    for (slot, service) in services() {
        if Some(slot) != omit {
            bind_service(handles, service).unwrap();
        }
    }
}

#[test]
fn fixture_binds_all_slots_and_preserves_replacement() {
    assert_eq!(services_of(&new_mock()).len(), 28);
    use wefton_feature_ports::usage_reading::TokenSource;
    struct Replacement;
    impl TokenSource for Replacement {
        fn snapshot(&self, _: &str) -> R<wefton_contracts::usage_records::TokenSnapshot> {
            Err(mock_err("replacement", "snapshot"))
        }
    }
    let mut graph = wefton_feature_ports::compose::service_graph(1).unwrap();
    let handles = wefton_feature_ports::compose::service_handles(&graph);
    bind_service(&handles, BoundService::Tokens(Arc::new(Replacement))).unwrap();
    fill(&handles, Some(ServiceSlot::Tokens));
    for (slot, _) in services() {
        assert!(wefton_feature_ports::compose::bound_service(&handles, slot).is_ok());
    }
    let BoundService::Tokens(proxy) =
        wefton_feature_ports::compose::bound_service(&handles, ServiceSlot::Tokens).unwrap()
    else {
        panic!("wrong slot")
    };
    assert_eq!(
        proxy.snapshot("fixture").unwrap_err().message,
        "service graph recovery is incomplete"
    );
    let hook: wefton_feature_ports::compose::ServiceOpenRecoveryAction = Arc::new(|_| Ok(()));
    wefton_feature_ports::compose::register_service_open_recovery(&handles, &hook).unwrap();
    let deadline = pf::PlatformDeadline {
        operation_id: "fixture".into(),
        phase: "open".into(),
        remaining_ms: 1,
        absolute_not_after_utc: None,
        clock_evidence: pf::ClockEvidence::Unconfirmed,
    };
    wefton_feature_ports::compose::open_service_graph(&mut graph, &deadline).unwrap();
    assert_eq!(
        proxy.snapshot("fixture").unwrap_err(),
        mock_err("replacement", "snapshot")
    );
}
