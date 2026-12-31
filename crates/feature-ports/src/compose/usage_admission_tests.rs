use super::*;
#[allow(dead_code, unused_imports)]
#[rustfmt::skip]
mod graph_owner_support {
use crate as wefton_feature_ports;
pub use std::collections::BTreeMap;
pub use std::sync::atomic::{AtomicUsize, Ordering};
pub use std::sync::{Arc, Mutex};
pub use wefton_contracts::{
    platform_policy_records as ppr, platform_records as pf, platform_recovery_records as prr,
    platform_tree_records as ptr, proto_envelope as pe, turn_contract as tc,
    usage_check_records as uc, usage_outcome_records as uo, usage_records as ucr,
};
pub use wefton_feature_ports::compose::{
    BoundService, ServiceCleanup, ServiceCleanupPhase, ServiceGraph, ServiceHandles, ServiceSlot,
    bind_service, open_service_graph, service_graph, service_handles,
};
pub use wefton_feature_ports::{
    agents as ag, batch_check as bc, images as im, intake as it, isolation as iso,
    lifecycle as lc, maintenance as mt, messages as me, model_choice as mc, model_tuning as mtn,
    models as mo, plugins as pl, policy as po, projects as pr, recovery as rc,
    review as rv, sessions as se, setup as st, signin as si, skills as sk, updates as up,
    usage as us, usage_reading as ur,
};
pub use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError as E};
pub type R<T> = Result<T, E>;
pub struct Owner(pub AtomicUsize, pub Mutex<Vec<String>>);
pub fn owner() -> Arc<Owner> {
    Arc::new(Owner(AtomicUsize::new(0), Mutex::new(Vec::new())))
}

macro_rules! owner_impl {
    ($tr:path; $(fn $m:ident($($a:ident: $t:ty),* $(,)?) -> $r:ty $(=> $trace:ident)?;)* $(custom { $($extra:item)* })?) => {
        impl $tr for Owner {
            $(fn $m(&self, $($a: $t),*) -> $r { let _ = ($($a,)*); Err(sentinel()) })*
            $($($extra)*)?
        }
    };
}
owner_impl! { pr::ProjectService; fn projects() -> Result<Vec<pr::ProjectRecord>, E> => trace; fn worktrees(project_id: &str) -> Result<Vec<pr::WorktreeRecord>, E> => trace; fn select_environment(project_id: &str) -> Result<pr::EnvironmentSelection, E> => trace; fn set_sandbox(request: &pr::SandboxSetRequest, mutate: Option<&mut pr::SandboxMutation>) -> Result<pr::ProjectSandbox, E> => trace_sandbox; fn active_worktree_count(project_id: &str) -> Result<usize, E> => trace; fn open_project(name: &str, repo: Option<&str>, policy: Option<JsonValue>, actor: &str) -> Result<pr::ProjectRecord, E> => trace; fn get_project(project_id: &str) -> Result<pr::ProjectRecord, E> => trace; fn effective_project_limits(project_id: &str) -> Result<JsonValue, E> => trace; custom { fn prepare_worker_git_copy(&self, request: &pr::WorkerGitCopyRequest) -> R<pr::WorkerGitCopy> { self.1.lock().expect("record calls").push(format!("prepare:{request:?}")); self.0.fetch_add(1, Ordering::SeqCst); Err(sentinel()) } fn hand_back_worker_git(&self, request: &pr::WorkerGitHandbackRequest) -> R<ppr::GitMetadataAuthority> { self.1.lock().expect("record calls").push(format!("handback:{request:?}")); self.0.fetch_add(1, Ordering::SeqCst); Err(sentinel()) } fn release_worker_git_copy(&self, request: &pr::WorkerGitCopyReleaseRequest) -> R<pr::WorkerGitCopyRelease> { self.1.lock().expect("record calls").push(format!("release:{request:?}")); self.0.fetch_add(1, Ordering::SeqCst); Err(sentinel()) } fn sync_worker_git(&self, request: &pr::WorkerGitSyncRequest) -> R<pr::WorkerGitSyncResult> { self.1.lock().expect("record calls").push(format!("sync:{request:?}")); self.0.fetch_add(1, Ordering::SeqCst); Err(sentinel()) } } }
owner_impl! { us::UsageService; fn notice_body(candidate: &uo::UsageNoticeCandidate) -> Result<us::NoticeBody, E> => trace; fn check(request: &uc::CheckRequest, now: std::time::SystemTime) -> Result< uc::UsageCheckResult, E> => trace; fn collect_for_verification(runtimes: &[String], context: &ucr::UsageLaunchContext) -> Result<us::VerificationUsageResult, E> => trace_usage; fn quota_before_turn(project_id: &str, actor: &str, _pool: &wefton_contracts::model_ids::SeatPool, ignore_quota: bool, now: std::time::SystemTime) -> Result<Option<us::QuotaHold>, E> => trace; fn budget_status(_project_id: &str, _actor: &str) -> Result<JsonValue, E> => trace; fn usage_status(_project_id: &str, _actor: &str) -> Result<JsonValue, E> => trace; fn admit_turn(request: &us::TurnReservationRequest, actor: &str, _pool: &wefton_contracts::model_ids::SeatPool, ignore_quota: bool, token: &us::AdmissionToken, _lock: &wefton_state_ports::store::project_lock::ProjectLock) -> Result<us::PreTurnAdmission, E> => trace; fn refund_start_failure(request: &us::TurnReservationRequest, reservation_id: &str) -> Result<bool, E> => trace; }
owner_impl! { mo::ModelService; fn catalog() -> Result<Vec<mo::CatalogEntry>, E> => trace; fn provider_identity(provider_id: &str) -> Result<mo::CatalogEntry, E> => trace; fn route(model_id: &str) -> Result<mo::RoutePolicy, E> => trace; fn cost_policy() -> Result<mo::CostPolicy, E> => trace; fn sync(request: &mo::SyncRequest) -> Result<mo::ModelSyncSummary, E> => trace; fn model_policy(_project_id: Option<&str>) -> Result<JsonValue, E> => trace; }
owner_impl! { pl::PluginService; fn manifest_inventory() -> Result<Vec<pl::ManifestEntry>, E> => trace; fn approve(plugin_id: &str) -> Result<pl::ManifestEntry, E> => trace; fn probe(plugin_id: &str) -> Result<pl::ProbeReport, E> => trace; }
owner_impl! { im::ImageService; fn verify_candidate(candidate_id: &str) -> Result<im::CandidateVerification, E> => trace; fn project_environment(project_id: &str) -> Result<im::ProjectEnvironment, E> => trace; }
owner_impl! { iso::IsolationService; fn authorize_launch(request: &pf::BackendSpawnRequest) -> Result<iso::AuthorizedLaunch, E> => trace; fn prepare_mount(plan: &iso::MountPlan) -> Result<iso::MountPlan, E> => trace; fn credential_context(project_id: &str) -> Result<ucr::UsageLaunchContext, E> => trace; fn egress_plan(project_id: &str) -> Result<iso::EgressPlan, E> => trace; fn launch_context(project_id: &str) -> Result<ucr::UsageLaunchContext, E> => trace; }
owner_impl! { si::SigninService; fn plan_login(runtime_id: &str) -> Result<si::LoginPlan, E> => trace; fn login_status(runtime_id: &str) -> Result<si::LoginStatus, E> => trace; fn credential_reference(runtime_id: &str) -> Result<si::CredentialReference, E> => trace; fn earlier_login_store(_runtime_id: &str) -> Result<Option<si::LoginStoreRecord>, E> => trace; }
owner_impl! { lc::LifecycleService; fn register_tree(tree: &ptr::ProcessTreeIdentity) -> Result<ptr::TreeRegistrationResult, E> => trace; fn acquire_claim(request: &lc::LifecycleClaimAcquireRequest) -> Result< ptr::LifecycleClaimResult, E> => trace; fn release_claim(request: &lc::LifecycleClaimReleaseRequest) -> Result< ptr::LifecycleClaimResult, E> => trace; fn liveness(request: &ptr::TreeLivenessRequest) -> Result<ptr::TreeLivenessResult, E> => trace; fn close(request: &ptr::TreeCloseRequest) -> Result<ptr::TreeCloseResult, E> => trace; custom { fn resolve_native_owner_refs(&self, scope: &pf::PlatformScope, runtime: &str, installs: &[String], work: &[String], trees: &[String], claim: Option<&ptr::LifecycleClaim>, deadline: &pf::PlatformDeadline) -> R<Option<(Vec<ptr::WorkIdentity>, Vec<ptr::ProcessTreeIdentity>)>> { self.1.lock().expect("record calls").push(format!("refs:{scope:?}:{runtime:?}:{installs:?}:{work:?}:{trees:?}:{claim:?}:{deadline:?}")); self.0.fetch_add(1, Ordering::SeqCst); Err(sentinel()) } } }
owner_impl! { me::MessageRecovery; fn flush_journal(request: &prr::RecoveryFlushRequest) -> Result< prr::RecoveryFlushResult, E> => trace; fn settle_message(task_id: &str) -> Result<me::SettlementResult, E> => trace; fn reconcile_work(request: &prr::RecoveryReconcileRequest) -> Result< Vec<prr::RecoveryItem>, E> => trace; }
owner_impl! { rc::RecoveryService; fn flush(request: &prr::RecoveryFlushRequest) -> Result<prr::RecoveryFlushResult, E> => trace; fn reconcile(request: &prr::RecoveryReconcileRequest) -> Result< prr::RecoveryReconcileResult, E> => trace; }
owner_impl! { st::SetupService; fn confirmed_setup() -> Result<st::SetupChoice, E> => trace; fn startup_choices() -> Result<Vec<st::SetupChoice>, E> => trace; fn installation_records() -> Result<Vec<st::InstallationRecord>, E> => trace; fn registration_inventory() -> Result<Vec<prr::RegistrationInventoryRecord>, E> => trace; fn plan(request: &st::RegistrationPlanRequest) -> Result<prr::RegistrationResult, E> => trace; fn apply(request: &st::RegistrationApplyRequest, claim: &ptr::LifecycleClaim) -> Result< prr::RegistrationResult, E> => trace; fn disable(request: &st::RegistrationDisableRequest, claim: &ptr::LifecycleClaim) -> Result<prr::RegistrationResult, E> => trace; fn remove(request: &st::RegistrationRemoveRequest, claim: &ptr::LifecycleClaim) -> Result<prr::RegistrationResult, E> => trace; fn read_setup_sandbox(_data_dir: Option<&std::path::Path>, _cwd: &std::path::Path, _explicit: Option<&str>) -> Result<Option<JsonValue>, E> => trace; }
owner_impl! { po::PolicyService; fn approval(action: &str) -> Result<po::ApprovalDecision, E> => trace; fn guard(action: &str) -> Result<po::GuardDecision, E> => trace; fn presets() -> Result<Vec<po::PolicyPreset>, E> => trace; fn call_policy(preset_id: &str) -> Result<po::PolicyPreset, E> => trace; fn request_approval(_project_id: &str, _actor: &str, _action: &str, _scope: Option<&str>, _rationale: &str, _expires_in_ms: u64) -> Result<JsonValue, E> => trace; fn list_approvals(_project_id: &str) -> Result<Vec<JsonValue>, E> => trace; fn decide_approval(_approval_id: &str, _principal: &str, _decision: &str) -> Result<JsonValue, E> => trace; fn effective_project_limits(project_id: &str) -> Result<JsonValue, E> => trace; }
owner_impl! { up::UpdateService; fn select_version(runtime_id: &str) -> Result<ppr::VersionSelectionResult, E> => trace; fn stage(version: &ppr::LaunchVersionIdentity) -> Result<up::StagedVersion, E> => trace; fn lease(request: &ppr::LeaseRequest) -> Result<ppr::LeaseResult, E> => trace; custom { fn lease_for_launch(&self, request: &ppr::LeaseRequest, commit: &mut dyn up::NativeLaunchCommit) -> R<ppr::LeaseResult> { let address = std::ptr::from_mut(commit) as *mut (); self.1.lock().expect("record calls").push(format!("launch:{request:?}:{address:p}")); self.0.fetch_add(1, Ordering::SeqCst); Err(sentinel()) } } }
owner_impl! { iso::LaunchAuthorization; fn authorize(policy: &ppr::EffectivePolicy) -> Result<ppr::PolicyDecisionResult, E> => trace; fn authorize_recovery(request: &ppr::RecoveryPolicyRequest) -> Result< ppr::PolicyDecisionResult, E> => trace; }
owner_impl! { sk::EncodingService; fn encode(input: &sk::EphemeralText, recipe: &sk::ModelRecipe, context: &sk::SkillCallContext) -> Result<sk::EncodedVector, E> => trace; }
owner_impl! { ur::TokenSource; fn snapshot(_project_id: &str) -> Result<ucr::TokenSnapshot, E> => trace; }
owner_impl! { ag::AgentService; fn roster(project_id: &str) -> Result<Vec<ag::AgentRosterEntry>, E> => trace; fn current_leader(project_id: &str) -> Result<Option<String>, E> => trace; fn admitted_work(project_id: &str) -> Result<Vec<ag::AdmittedWorkSummary>, E> => trace; fn bindings(project_id: &str) -> Result<Vec<ucr::UsageBinding>, E> => trace; fn capabilities(runtime_id: &str) -> Result<Vec<ucr::RuntimeCapabilityRecord>, E> => trace; fn wait_agent_lock(request: &ag::AgentLockRequest, wait: std::time::Duration) -> Result<Box<dyn ag::AgentLockHandle>, E> => trace; fn get_agent(_agent_id: &str) -> Result<JsonValue, E> => trace; fn resolve_agent_id(_reference: &str, _project_id: Option<&str>) -> Result<String, E> => trace; fn list_agent_rows(_project_id: &str, _status: Option<&str>, _role: Option<&str>, _all: bool) -> Result<Vec<JsonValue>, E> => trace; fn spawn_agent(_request: &ag::SpawnRequest) -> Result<JsonValue, E> => trace_spawn; fn retire_agent(_request: &ag::RetireRequest) -> Result<Vec<JsonValue>, E> => trace_retire; fn get_agent_refs(_agent_id: &str) -> Result<Vec<JsonValue>, E> => trace; fn inspect_agent(_agent_id: &str, _limit: u32) -> Result<JsonValue, E> => trace; fn leader_status(_project_id: &str) -> Result<JsonValue, E> => trace; fn transfer_leadership(_project_id: &str, _actor: &str, _target_agent_id: &str, _expected_epoch: u64) -> Result<JsonValue, E> => trace; fn insights_for(_project_id: &str, _actor: &str, _since: Option<&str>, _group_by: &[String], _min_sample: u64) -> Result<JsonValue, E> => trace; fn say_agent(_request: &me::SayRequest) -> Result<JsonValue, E> => trace_say; fn ask_agent(_request: &se::AskRequest) -> Result<JsonValue, E> => trace_ask; fn begin_ask(_request: &se::AskRequest) -> Result<JsonValue, E> => trace_ask; fn wait_run(_run_id: &str, _timeout: std::time::Duration) -> Result<JsonValue, E> => trace; fn agent_runs(_agent: Option<&str>, _project_id: Option<&str>, _finalize: Option<&str>, _actor: Option<&str>, _force: bool, _reason: Option<&str>) -> Result<Vec<JsonValue>, E> => trace; fn request_status(_project_id: &str, _request_message_id: &str) -> Result<JsonValue, E> => trace; fn runner_status(_project_id: &str, _actor: &str) -> Result<JsonValue, E> => trace; fn active_worktree_count(project_id: &str) -> Result<usize, E> => trace; }
owner_impl! { bc::BatchCheckSource; fn evaluate(_plan: &mc::BatchPlan, _frozen_inputs: &bc::FrozenBatchInputs) -> Result<bc::BatchCheck, E> => trace; }
owner_impl! { mc::ChoiceSource; fn select(_request: &mc::ChoiceRequest, _tiers: &mc::TierProjection, _capability: &[ucr::RuntimeCapabilityRecord], _gates: &[mc::Gate], _override: Option<&mc::TaskModelOverride>) -> Result<mc::ChoiceSelection, E> => trace; fn admitted_choices(_project_id: &str, _selector: &mc::ChoiceSelector, _actor: &str) -> Result<Vec<mc::AdmittedChoice>, E> => trace; }
owner_impl! { it::EffectAuthorization; fn authorize_effect(principal: &str, operation: &str, scope: &it::EffectScope) -> Result<it::EffectEvidence, E> => trace; fn with_effect(evidence: &it::EffectEvidence, principal: &str, operation: &str, scope: &it::EffectScope, effect: &mut dyn FnMut() -> Result<(), E>) -> Result<(), E>; fn with_native_writer(evidence: &it::EffectEvidence, principal: &str, scope: &it::EffectScope, read_scopes: &[it::EffectScope], spawn: &mut dyn FnMut() -> Result< ptr::ProcessTreeIdentity, E>) -> Result<ptr::ProcessTreeIdentity, E>; }
owner_impl! { it::IntakeService; fn intake_decision(_candidate_id: &str) -> Result<it::IntakeDecision, E> => trace; fn server_catalog(_project_id: &str) -> Result<Vec<it::ServerCatalogEntry>, E> => trace; fn open_authorized_service(_decision: &it::IntakeDecision) -> Result<it::AuthorizedService, E> => trace; fn propose(_project_id: &str, _actor: &str, _proposal: &it::IntakeProposal) -> Result<JsonValue, E> => trace; fn decide(_kind: it::IntakeKind, _id: &str, _principal: &str, _decision: it::IntakeState, _rationale: Option<&str>) -> Result<JsonValue, E> => trace; fn revoke(_kind: it::IntakeKind, _id: &str, _principal: &str, _rationale: Option<&str>) -> Result<JsonValue, E> => trace; fn replay(_kind: it::IntakeKind, _project_id: &str, _actor: &str) -> Result<JsonValue, E> => trace; fn list(_kind: it::IntakeKind, _project_id: &str) -> Result<JsonValue, E> => trace; fn issue_agent_token(_project_id: &str, _agent_id: &str, _ttl_seconds: u64) -> Result<String, E> => trace; }
owner_impl! { mt::MaintenanceService; fn diagnostics(_project_id: &str) -> Result<mt::DiagnosticReport, E> => trace; fn cleanup(_request: &mt::CleanupRequest) -> Result<mt::DiagnosticReport, E> => trace; fn schedule_maintenance(_project_id: &str) -> Result<mt::ScheduledMaintenance, E> => trace; fn read_setup_sandbox(_data_dir: Option<&std::path::Path>, _cwd: &std::path::Path, _explicit: Option<&str>) -> Result<Option<JsonValue>, E> => trace; fn retention_sweep(_project_id: &str) -> Result<mt::DiagnosticReport, E> => trace; }
owner_impl! { me::MessageService; fn tasks(project_id: &str) -> Result<Vec<me::TaskSummary>, E> => trace; fn queued_tasks(project_id: &str) -> Result<Vec<me::TaskSummary>, E> => trace; fn eligibility(project_id: &str, evaluated_bindings: &[String], evaluation_id: &str) -> Result<ucr::EligibilitySnapshot, E> => trace; fn accept_notice(candidate: &uo::UsageNoticeCandidate) -> Result< uo::UsageDeliveryReceipt, E> => trace; fn receipt(key: &uo::UsageNoticeKey) -> Result<uo::UsageDeliveryReceipt, E> => trace; fn escalate_wake(intent: &uo::WakeEscalationIntent) -> Result<uo::UsageDeliveryReceipt, E> => trace; fn settle(task_id: &str) -> Result<me::SettlementResult, E> => trace; fn send(input: &pe::EnvelopeInput) -> Result<pe::Envelope, E> => trace_envelope; fn get_task(_task_id: &str) -> Result<JsonValue, E> => trace; fn create_task(_project_id: &str, _actor: &str, _description: &str, _acceptance_criteria: &[String], _dependencies: &[String], _assignee_agent_id: Option<&str>) -> Result<JsonValue, E> => trace; fn delegate_task(_task_id: &str, _actor: &str, _agent_id: &str) -> Result<JsonValue, E> => trace; fn report_task(_task_id: &str, _actor: &str, _artifacts: &[JsonValue], _checks: &[JsonValue], _summary: Option<&str>) -> Result<JsonValue, E> => trace; fn cancel_task(_task_id: &str, _actor: &str) -> Result<JsonValue, E> => trace; fn list_tasks(_project_id: &str) -> Result<Vec<JsonValue>, E> => trace; fn inbox(_agent_id: &str, _cursor: u64, _limit: u32) -> Result<JsonValue, E> => trace; fn queue(_agent_id: &str, _actor: &str, _cursor: u64, _limit: u32) -> Result<JsonValue, E> => trace; fn advance_delivery(_message_id: &str, _actor: &str, _to: wefton_contracts::proto_vocab::DeliveryState, _outcome: Option<&str>) -> Result<JsonValue, E> => trace; fn withdraw_message(_message_id: &str, _actor: &str, _reason: &str) -> Result<JsonValue, E> => trace; fn say_agent(_request: &me::SayRequest) -> Result<JsonValue, E> => trace_say; fn wait_for_events(_request: &me::WaitRequest) -> Result<JsonValue, E> => trace_wait; }
owner_impl! { rv::ReviewService; fn cross_vendor(task_id: &str, reviewer_agent_id: &str) -> Result<bool, E> => trace; fn assign(target_ref: &str) -> Result<rv::ReviewAssignment, E> => trace; fn evidence(review_id: &str) -> Result<Vec<rv::EvidenceRef>, E> => trace; fn packet(review_id: &str) -> Result<rv::ReviewPacket, E> => trace; fn verdict(review_id: &str) -> Result<rv::Verdict, E> => trace; fn assign_review(task_id: &str, actor: &str, reviewer_agent_id: &str, focus: Option<&str>, override_diversity: bool, audit_of: Option<&str>) -> Result<JsonValue, E> => trace; fn record_review(task_id: &str, actor: &str, reviewer_agent_id: &str, verdict: &str, summary: Option<&str>, request_message_id: Option<&str>) -> Result<JsonValue, E> => trace; fn run_task_checks(task_id: &str, report_revision: Option<u64>, log_dir: &std::path::Path, check_names: &[String], worktree_path: &std::path::Path) -> Result<JsonValue, E> => trace; fn returned_patch(task_id: &str, actor: &str, artifact_ref: &str) -> Result<JsonValue, E> => trace; fn decide_returned_patch(task_id: &str, actor: &str, artifact_ref: &str, diff_sha256: &str, decisions: &[JsonValue]) -> Result<JsonValue, E> => trace; fn returned_patch_for_submission(task_id: &str, actor: &str) -> Result<Option<String>, E> => trace; }
owner_impl! { se::SessionService; fn run_host(request: &se::SessionHostRequest) -> Result<se::SessionHostOutcome, E> => trace; fn session_command(command: &se::SessionCommand) -> Result<(), E> => trace; fn start_turn(request: &tc::TurnRequest, on_event: &mut dyn FnMut(tc::TurnEvent)) -> Result<tc::TurnResult, E> => trace_turn; fn cancel_turn(request: &tc::CancellationRequest) -> Result<tc::CloseResult, E> => trace_cancel; fn close_session(request: &tc::CloseRequest) -> Result<tc::CloseResult, E> => trace_close; fn assemble_prompt(session_id: &str) -> Result<se::PromptAssembly, E> => trace; fn claim_work(identity: &ptr::WorkIdentity) -> Result<ptr::WorkClaimResult, E> => trace; fn latest_event(project_id: &str) -> Result<uo::UsageLifecycleEvent, E> => trace; fn run_durations(project_id: &str, run_ids: &[String]) -> Result<Vec<se::RunDuration>, E> => trace; fn ask_agent(request: &se::AskRequest) -> Result<se::AskHandle, E> => trace_ask; fn begin_ask(request: &se::AskRequest) -> Result<se::AskHandle, E> => trace_ask; fn run_status(run_id: &str) -> Result<se::RunRecord, E> => trace; fn wait_run(run_id: &str, timeout: std::time::Duration) -> Result<se::RunRecord, E> => trace; fn agent_runs(agent: Option<&str>, project_id: Option<&str>, finalize: Option<&str>, actor: Option<&str>, force: bool, reason: Option<&str>) -> Result<Vec<se::RunListRow>, E> => trace; fn request_status(_project_id: &str, _request_message_id: &str) -> Result<JsonValue, E> => trace; fn stop_session(_agent: &str, _actor: &str, _project: Option<&str>, _grace: Option<std::time::Duration>, _force_unconfirmed: bool) -> Result<JsonValue, E> => trace; fn runner_status(_project_id: &str, _actor: &str) -> Result<JsonValue, E> => trace; fn reconcile_runs(request: &prr::RecoveryReconcileRequest) -> Result< Vec<prr::RecoveryItem>, E> => trace; }
owner_impl! { sk::SkillService; fn approved_versions(_context: &sk::SkillCallContext) -> Result< Vec<sk::ApprovedContentVersion>, E> => trace; fn route(_request: &sk::RouteRequest) -> Result<sk::RouteResult, E> => trace; fn read(_request: &sk::ReadRequest) -> Result<sk::SkillPage, E> => trace; fn datasets(_context: &sk::SkillCallContext) -> Result<Vec<sk::SkillDataset>, E> => trace; fn package(_context: &sk::SkillCallContext, _skill_id: &str) -> Result<sk::SkillPackage, E> => trace; }
owner_impl! { mc::TierSource; fn tiers(_project_id: &str, _actor: &str) -> Result<mc::TierProjection, E> => trace; }
owner_impl! { mtn::TuningSource; fn view(_project_id: &str, _role: Option<mtn::TuningRole>, _tier: Option<mc::Tier>, _actor: &str) -> Result<mtn::TuningView, E> => trace; fn pick(_request: &mtn::PickRequest) -> Result<mtn::TuningDecision, E> => trace; fn pin(_request: &mtn::PinRequest) -> Result<mtn::TuningMutationResult, E> => trace; fn cap(_request: &mtn::CapRequest) -> Result<mtn::TuningMutationResult, E> => trace; }
pub fn bindings(owner: &Arc<Owner>) -> Vec<(ServiceSlot, BoundService)> {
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
pub fn sentinel() -> E {
    E {
        code: ErrorCode::IoError,
        message: "test owner failure".to_string(),
        details: BTreeMap::from([
            (
                "reason".to_string(),
                JsonValue::String("test_owner_failure".to_string()),
            ),
            (
                "marker".to_string(),
                JsonValue::String("test-1".to_string()),
            ),
        ]),
    }
}
}

use crate::usage::{
    BudgetScope, PreTurnAdmission, QuotaHold, QuotaHoldSource, TurnReservation,
    TurnReservationRequest, UsageService, VerificationUsageFailure, VerificationUsageResult,
};
use std::sync::{
    Arc, Barrier, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::{
    platform_records::{ClockEvidence, PlatformDeadline},
    usage_check_records::{CheckRequest, Language, UsageCheckResult},
    usage_outcome_records::{
        CandidateEvidence, NoticeDestinationRole, UsageNoticeCandidate, UsageNoticeKey,
        UsageNoticeKind,
    },
    usage_records::UsageLaunchContext,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

type Answer<T> = Result<T, WeftonError>;
#[derive(Debug, Clone, PartialEq)]
enum Call {
    Admit(TurnReservationRequest, String, Option<String>, bool),
    Refund(TurnReservationRequest, String),
    Notice(Box<UsageNoticeCandidate>),
    Check(CheckRequest, SystemTime),
    Collect(Vec<String>, UsageLaunchContext),
    Quota(String, String, String, Option<String>, bool, SystemTime),
    Budget(String, String),
    Status(String, String),
}
struct Script {
    calls: Vec<Call>,
    admission: Answer<PreTurnAdmission>,
    refund: Answer<bool>,
    quota: Answer<Option<QuotaHold>>,
    json: Answer<JsonValue>,
    verification: Answer<VerificationUsageResult>,
    notice: Answer<String>,
    check: Answer<UsageCheckResult>,
    panic: bool,
    pause: Option<(Arc<Barrier>, Arc<Barrier>)>,
}
struct Owner {
    script: Mutex<Script>,
    drops: Arc<AtomicUsize>,
    graph: Mutex<Option<std::sync::Weak<ServiceGraphState>>>,
    effect: Mutex<Option<(ServiceHandles, Arc<AtomicUsize>)>>,
}
impl Drop for Owner {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}
impl Owner {
    fn record(&self, call: Call) {
        let graph = self
            .graph
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .upgrade()
            .unwrap();
        assert_eq!(graph._active_calls.load(Ordering::SeqCst), 1);
        assert!(graph._registry.try_lock().is_ok());
        let (pause, panic) = {
            let mut s = self.script.lock().unwrap();
            s.calls.push(call);
            (s.pause.clone(), s.panic)
        };
        if let Some((entered, release)) = pause {
            entered.wait();
            release.wait();
        }
        assert!(!panic, "scripted owner panic");
    }
}
impl UsageService for Owner {
    fn notice_body(&self, c: &UsageNoticeCandidate) -> Answer<String> {
        self.record(Call::Notice(Box::new(c.clone())));
        self.script.lock().unwrap().notice.clone()
    }
    fn check(&self, r: &CheckRequest, t: SystemTime) -> Answer<UsageCheckResult> {
        self.record(Call::Check(r.clone(), t));
        self.script.lock().unwrap().check.clone()
    }
    fn collect_for_verification(
        &self,
        r: &[String],
        c: &UsageLaunchContext,
    ) -> Answer<VerificationUsageResult> {
        self.record(Call::Collect(r.to_vec(), c.clone()));
        self.script.lock().unwrap().verification.clone()
    }
    fn quota_before_turn(
        &self,
        p: &str,
        a: &str,
        _pool: &wefton_contracts::model_ids::SeatPool,
        i: bool,
        now: std::time::SystemTime,
    ) -> Answer<Option<QuotaHold>> {
        self.record(Call::Quota(
            p.into(),
            a.into(),
            _pool.runtime().into(),
            _pool.model().map(str::to_owned),
            i,
            now,
        ));
        self.script.lock().unwrap().quota.clone()
    }
    fn budget_status(&self, p: &str, a: &str) -> Answer<JsonValue> {
        self.record(Call::Budget(p.into(), a.into()));
        self.script.lock().unwrap().json.clone()
    }
    fn usage_status(&self, p: &str, a: &str) -> Answer<JsonValue> {
        self.record(Call::Status(p.into(), a.into()));
        self.script.lock().unwrap().json.clone()
    }
    fn admit_turn(
        &self,
        r: &TurnReservationRequest,
        a: &str,
        _pool: &wefton_contracts::model_ids::SeatPool,
        i: bool,
        _token: &crate::usage::AdmissionToken,
        _lock: &wefton_state_ports::store::project_lock::ProjectLock,
    ) -> Answer<PreTurnAdmission> {
        self.record(Call::Admit(
            r.clone(),
            a.into(),
            _pool.model().map(str::to_owned),
            i,
        ));
        if let Some((h, count)) = &*self.effect.lock().unwrap() {
            service_effect(h, &mut || {
                count.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })?;
        }
        self.script.lock().unwrap().admission.clone()
    }
    fn refund_start_failure(&self, r: &TurnReservationRequest, id: &str) -> Answer<bool> {
        self.record(Call::Refund(r.clone(), id.into()));
        self.script.lock().unwrap().refund.clone()
    }
}
fn t0() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_794_614_400)
}
fn key() -> TurnReservationRequest {
    TurnReservationRequest {
        project_id: "p1".into(),
        runtime_plugin_id: "runtime.r".into(),
        agent_id: "a1".into(),
        message_id: "m1".into(),
        attempt: 0,
        now: t0(),
    }
}
fn budget() -> PreTurnAdmission {
    PreTurnAdmission::Budget(TurnReservation {
        ok: true,
        reservation_id: Some("R0".into()),
        used: 1,
        max: Some(2),
        window_start: Some(t0() - Duration::from_secs(3600)),
        window_ends: None,
        scope: None,
    })
}
fn hold() -> QuotaHold {
    QuotaHold {
        limits: Vec::new(),
        runtime: "runtime.r".into(),
        pool: "subscription".into(),
        quota_group: wefton_contracts::usage_records::QuotaGroup {
            pool: "subscription".into(),
            model_scope: None,
        },
        window: "weekly".into(),
        exhausted: true,
        resets_at: Some(t0() + Duration::from_secs(3600)),
        hint: "sentinel quota hold".into(),
        source: QuotaHoldSource::Refusal,
    }
}
fn error(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    graph_error(code, message, reason)
}
fn unavailable() -> WeftonError {
    error(
        ErrorCode::Unsupported,
        "Turn admission is unavailable",
        "turn_admission_unavailable",
    )
}
fn integrity() -> WeftonError {
    error(
        ErrorCode::IntegrityFailure,
        "injected integrity failure",
        "marker",
    )
}
fn closed() -> WeftonError {
    closed_graph()
}
fn busy() -> WeftonError {
    error(
        ErrorCode::Conflict,
        "service graph registry is busy",
        "service_graph_busy",
    )
}
fn not_ready() -> WeftonError {
    error(
        ErrorCode::Forbidden,
        "service graph recovery is incomplete",
        "service_graph_not_ready",
    )
}
fn inflight() -> WeftonError {
    error(
        ErrorCode::Conflict,
        "service graph has active calls",
        "service_graph_calls_in_flight",
    )
}
fn missing() -> WeftonError {
    slot_error(ErrorCode::NotFound, "Usage", "is not bound")
}
fn deadline() -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "test".into(),
        phase: "test".into(),
        remaining_ms: 10,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}
fn check_result() -> UsageCheckResult {
    UsageCheckResult {
        skipped: None,
        rows: vec![],
        alerts: vec![],
        pending: vec![],
        resets: vec![],
        failures: vec![],
        lines: vec!["sentinel".into()],
        runtimes: vec![],
    }
}
fn json() -> JsonValue {
    JsonValue::Object(std::collections::BTreeMap::from([(
        "nested".into(),
        JsonValue::Array(vec![JsonValue::Bool(true), JsonValue::String("v".into())]),
    )]))
}
fn verification() -> VerificationUsageResult {
    VerificationUsageResult {
        rows: 3,
        failures: vec![
            VerificationUsageFailure {
                runtime: "x".into(),
                reason: "one".into(),
            },
            VerificationUsageFailure {
                runtime: "y".into(),
                reason: "two".into(),
            },
        ],
    }
}
fn owner() -> Arc<Owner> {
    Arc::new(Owner {
        script: Mutex::new(Script {
            calls: vec![],
            admission: Ok(budget()),
            refund: Ok(true),
            quota: Ok(Some(hold())),
            json: Ok(json()),
            verification: Ok(verification()),
            notice: Ok("body".into()),
            check: Ok(check_result()),
            panic: false,
            pause: None,
        }),
        drops: Arc::new(AtomicUsize::new(0)),
        graph: Mutex::new(None),
        effect: Mutex::new(None),
    })
}
fn fixture(open: bool) -> (ServiceGraph, ServiceHandles, Arc<Owner>) {
    let mut graph = service_graph(4).unwrap();
    let handles = service_handles(&graph);
    let owner = owner();
    *owner.graph.lock().unwrap() = Some(Arc::downgrade(&graph._state));
    let other = graph_owner_support::owner();
    for (slot, service) in graph_owner_support::bindings(&other) {
        if slot != ServiceSlot::Usage {
            bind_service(&handles, service).unwrap();
        }
    }
    bind_service(&handles, BoundService::Usage(owner.clone())).unwrap();
    if open {
        open_service_graph(&mut graph, &deadline()).unwrap();
    }
    (graph, handles, owner)
}
fn admit(h: &dyn UsageService) -> Answer<PreTurnAdmission> {
    h.admit_turn(
        &key(),
        "agent:a1",
        &wefton_contracts::model_ids::SeatPool::new(
            &key().runtime_plugin_id,
            None,
            Some("model.m"),
            None,
        ),
        false,
        &crate::test_admission::token("p1", "agent:a1"),
        &crate::test_admission::lock("p1"),
    )
}
fn calls(o: &Owner) -> Vec<Call> {
    o.script.lock().unwrap().calls.clone()
}
fn reset(o: &Owner) {
    o.script.lock().unwrap().calls.clear();
}
fn admitted_call() -> Call {
    Call::Admit(key(), "agent:a1".into(), Some("model.m".into()), false)
}
fn proxy(h: &ServiceHandles) -> Arc<dyn UsageService> {
    match bound_service(h, ServiceSlot::Usage).unwrap() {
        BoundService::Usage(p) => p,
        _ => panic!("wrong slot"),
    }
}

#[test]
fn ua_admit_exact_forward() {
    let (_g, h, o) = fixture(true);
    assert_eq!(admit(&h), Ok(budget()));
    assert_eq!(calls(&o), vec![admitted_call()]);
    reset(&o);
    let p = proxy(&h);
    assert_eq!(admit(&*p), Ok(budget()));
    assert_eq!(calls(&o), vec![admitted_call()]);
}
#[rustfmt::skip]
#[test] fn ua_argument_dimensions() {
    let (_g,h,o)=fixture(true); let base=key(); let mut variants=Vec::new();
    for n in 0..6 { let mut k=base.clone(); match n { 0=>k.project_id="p2".into(), 1=>k.runtime_plugin_id="other".into(), 2=>k.agent_id="a2".into(), 3=>k.message_id="m2".into(), 4=>k.attempt=u32::MAX, _=>k.now+=Duration::from_secs(1) }; variants.push((k,"agent:a1",Some("model.m"),false)); }
    variants.extend([(base.clone(),"other",Some("model.m"),false),(base.clone(),"agent:a1",None,false),(base,"agent:a1",Some("model.m"),true)]);
    for (k,a,m,i) in variants { reset(&o); assert_eq!(h.admit_turn(&k,a,&wefton_contracts::model_ids::SeatPool::new(&k.runtime_plugin_id, None, m, None),i,&crate::test_admission::token(&k.project_id,a),&crate::test_admission::lock(&k.project_id)),Ok(budget())); assert_eq!(calls(&o),vec![Call::Admit(k,a.into(),m.map(str::to_owned),i)]); }
}
#[rustfmt::skip]
#[test] fn ua_admission_alternatives() {
    let (_g,h,o)=fixture(true); let mut u=budget(); if let PreTurnAdmission::Budget(b)=&mut u { b.max=None; b.window_start=None; }
    let mut d=budget(); if let PreTurnAdmission::Budget(b)=&mut d { b.ok=false; b.reservation_id=None; b.used=2; b.window_ends=Some(t0()+Duration::from_secs(3600)); b.scope=Some(BudgetScope::Runtime); }
    let mut da=d.clone(); if let PreTurnAdmission::Budget(b)=&mut da { b.used=1; b.max=Some(1); b.scope=Some(BudgetScope::Agent); }
    for value in [u,d,da,PreTurnAdmission::QuotaHeld(hold())] { reset(&o); o.script.lock().unwrap().admission=Ok(value.clone()); assert_eq!(admit(&h),Ok(value)); assert_eq!(calls(&o),vec![admitted_call()]); }
}
#[test]
fn ua_owner_errors() {
    let (g, h, o) = fixture(true);
    for e in [unavailable(), integrity()] {
        reset(&o);
        o.script.lock().unwrap().admission = Err(e.clone());
        assert_eq!(admit(&h), Err(e));
        assert_eq!(calls(&o), vec![admitted_call()]);
        assert_eq!(g._state._active_calls.load(Ordering::SeqCst), 0);
    }
}
#[test]
fn ua_refund_exact_forward() {
    let (_g, h, o) = fixture(true);
    let mut k = key();
    k.now += Duration::from_secs(1);
    for r in [Ok(true), Ok(false), Err(unavailable())] {
        reset(&o);
        o.script.lock().unwrap().refund = r.clone();
        assert_eq!(h.refund_start_failure(&k, "R0"), r);
        assert_eq!(calls(&o), vec![Call::Refund(k.clone(), "R0".into())]);
    }
}
#[test]
fn ua_missing_usage() {
    let (g, h, o) = fixture(true);
    assert_eq!(admit(&h), Ok(budget()));
    assert_eq!(h.refund_start_failure(&key(), "R0"), Ok(true));
    reset(&o);
    g._state._registry.lock().unwrap()._services.clear();
    assert_eq!(admit(&h), Err(missing()));
    assert_eq!(h.refund_start_failure(&key(), "R0"), Err(missing()));
    assert!(calls(&o).is_empty());
    let (g, h, o) = fixture(false);
    assert_eq!(admit(&h), Err(not_ready()));
    g._state._registry.lock().unwrap()._services.clear();
    assert_eq!(admit(&h), Err(missing()));
    assert!(calls(&o).is_empty());
}
#[test]
fn ua_expired_graph() {
    let (g, h, o) = fixture(true);
    let p = proxy(&h);
    assert_eq!(admit(&h), Ok(budget()));
    let drops = o.drops.clone();
    drop(o);
    drop(g);
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    assert_eq!(admit(&h), Err(closed()));
    assert_eq!(admit(&*p), Err(closed()));
}
#[test]
fn ua_close_fence() {
    let (mut g, h, o) = fixture(true);
    assert_eq!(admit(&h), Ok(budget()));
    reset(&o);
    close_service_graph(&mut g, &deadline()).unwrap();
    {
        let mut r = g._state._registry.lock().unwrap();
        r._services.clear();
        r._open_ready = false;
    }
    assert_eq!(admit(&h), Err(closed()));
    assert!(calls(&o).is_empty());
}
#[test]
fn ua_not_ready() {
    let (mut g, h, o) = fixture(false);
    let hooks = Arc::new(AtomicUsize::new(0));
    let n = hooks.clone();
    let action: ServiceOpenRecoveryAction = Arc::new(move |_| {
        n.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    register_service_open_recovery(&h, &action).unwrap();
    assert_eq!(admit(&h), Err(not_ready()));
    assert!(calls(&o).is_empty());
    open_service_graph(&mut g, &deadline()).unwrap();
    assert_eq!(hooks.load(Ordering::SeqCst), 1);
    assert_eq!(admit(&h), Ok(budget()));
    assert_eq!(calls(&o), vec![admitted_call()]);
}
#[test]
fn ua_registry_busy() {
    let (g, h, o) = fixture(true);
    assert_eq!(admit(&h), Ok(budget()));
    reset(&o);
    let lock = g._state._registry.lock().unwrap();
    assert_eq!(admit(&h), Err(busy()));
    assert!(calls(&o).is_empty());
    drop(lock);
    assert_eq!(admit(&h), Ok(budget()));
}
#[test]
fn ua_registry_poison() {
    let (g, h, o) = fixture(true);
    assert_eq!(admit(&h), Ok(budget()));
    reset(&o);
    let state = g._state.clone();
    let _ = std::thread::spawn(move || {
        let _guard = state._registry.lock().unwrap();
        panic!("poison registry");
    })
    .join();
    assert_eq!(
        admit(&h),
        Err(error(
            ErrorCode::IntegrityFailure,
            "service graph registry is unavailable",
            "service_graph_registry_unavailable"
        ))
    );
    assert!(calls(&o).is_empty());
}
#[test]
fn ua_full_call_guard() {
    for result in [Ok(budget()), Err(unavailable())] {
        let (mut g, h, o) = fixture(true);
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        {
            let mut s = o.script.lock().unwrap();
            s.admission = result.clone();
            s.pause = Some((entered.clone(), release.clone()));
        }
        let worker = std::thread::spawn(move || admit(&h));
        entered.wait();
        assert_eq!(g._state._active_calls.load(Ordering::SeqCst), 1);
        assert!(g._state._registry.try_lock().is_ok());
        assert_eq!(close_service_graph(&mut g, &deadline()), Err(inflight()));
        assert!(g._state._closing.load(Ordering::SeqCst));
        assert_eq!(g._state._active_calls.load(Ordering::SeqCst), 1);
        release.wait();
        assert_eq!(worker.join().unwrap(), result);
        assert_eq!(g._state._active_calls.load(Ordering::SeqCst), 0);
    }
}
#[rustfmt::skip]
#[test] fn ua_once_only_proxy() { let (_g,h,a)=fixture(true); let b=owner(); assert_eq!(bind_service(&h,BoundService::Usage(b.clone())),Err(slot_error(ErrorCode::Conflict,"Usage","is already bound"))); assert_eq!(admit(&*proxy(&h)),Ok(budget())); assert_eq!(calls(&a),vec![admitted_call()]); assert!(calls(&b).is_empty()); }
fn candidate() -> UsageNoticeCandidate {
    UsageNoticeCandidate {
        key: UsageNoticeKey::Legacy {
            identity: "id".into(),
        },
        kind: UsageNoticeKind::LegacyIdle,
        body: "candidate".into(),
        evidence_snapshot: CandidateEvidence {
            evaluation_id: "eval".into(),
            observed_at_utc: t0(),
            readings: vec![],
            binding_health: None,
            forecast: None,
            eligibility: None,
            unused_annotations: None,
            evidence_refs: vec!["ref".into()],
        },
        created_at_utc: t0(),
        destination_role: NoticeDestinationRole::CurrentLeader,
        initial_wake_request: true,
        reset_at: None,
        latest_presentation_at: Some(t0()),
    }
}
fn check_request() -> CheckRequest {
    CheckRequest {
        runtime: Some("r".into()),
        lang: Language::ZhTw,
        step: Some(17),
        if_stale: true,
        sandbox: Some("/tmp/sentinel".into()),
        project: Some("p".into()),
        actor: "a".into(),
    }
}
fn context() -> UsageLaunchContext {
    UsageLaunchContext {
        effective_os_identity: "identity".into(),
        launch_context_ref: "ref".into(),
        credential_reference: Some("synthetic-ref".into()),
        access_requirements: vec!["one".into(), "two".into()],
    }
}
#[rustfmt::skip]
#[test] fn ua_retained_methods() {
    let (_g,h,o)=fixture(true); let c=candidate(); let r=check_request(); let ctx=context(); let runtimes=vec!["r1".into(),"r2".into()];
    assert_eq!(h.notice_body(&c),Ok("body".into())); assert_eq!(h.check(&r,t0()),Ok(check_result())); assert_eq!(h.collect_for_verification(&runtimes,&ctx),Ok(verification()));
    assert_eq!(h.quota_before_turn("p","a",&wefton_contracts::model_ids::SeatPool::new("r", None, Some("m"), None),true, std::time::UNIX_EPOCH),Ok(Some(hold()))); assert_eq!(h.budget_status("p","a"),Ok(json())); assert_eq!(h.usage_status("p2","a2"),Ok(json()));
    assert_eq!(calls(&o),vec![Call::Notice(Box::new(c)),Call::Check(r,t0()),Call::Collect(runtimes,ctx),Call::Quota("p".into(),"a".into(),"r".into(),Some("m".into()),true,std::time::UNIX_EPOCH),Call::Budget("p".into(),"a".into()),Call::Status("p2".into(),"a2".into())]);
    reset(&o); { let mut s=o.script.lock().unwrap(); s.notice=Err(integrity()); s.check=Err(integrity()); s.verification=Err(integrity()); s.quota=Err(integrity()); s.json=Err(integrity()); }
    assert_eq!(h.notice_body(&candidate()),Err(integrity())); assert_eq!(h.check(&check_request(),t0()),Err(integrity())); assert_eq!(h.collect_for_verification(&[],&context()),Err(integrity())); assert_eq!(h.quota_before_turn("p","a",&wefton_contracts::model_ids::SeatPool::new("r", None, None, None),false, std::time::UNIX_EPOCH),Err(integrity())); assert_eq!(h.budget_status("p","a"),Err(integrity())); assert_eq!(h.usage_status("p","a"),Err(integrity())); assert_eq!(calls(&o).len(),6);
}
#[test]
fn ua_malformed_success_preserved() {
    let (_g, h, o) = fixture(true);
    let mut value = budget();
    if let PreTurnAdmission::Budget(b) = &mut value {
        b.reservation_id = None;
    }
    o.script.lock().unwrap().admission = Ok(value.clone());
    assert_eq!(admit(&h), Ok(value));
    assert_eq!(calls(&o), vec![admitted_call()]);
}
#[rustfmt::skip]
#[test] fn ua_leaf_fence_contract() {
    let (mut g,h,o)=fixture(true); assert_eq!(admit(&h),Ok(budget())); let mut count=0; assert_eq!(service_effect(&h,&mut || { count+=1; Ok(()) }),Ok(())); assert_eq!(count,1);
    let entered=Arc::new(Barrier::new(2)); let release=Arc::new(Barrier::new(2)); let e=entered.clone(); let r=release.clone(); let hc=h.clone();
    let thread=std::thread::spawn(move || service_effect(&hc,&mut || { e.wait(); r.wait(); Ok(()) })); entered.wait(); assert_eq!(close_service_graph(&mut g,&deadline()),Err(inflight())); assert!(!g._state._closing.load(Ordering::SeqCst)); release.wait(); assert_eq!(thread.join().unwrap(),Ok(()));
    close_service_graph(&mut g,&deadline()).unwrap(); assert!(g._state._closing.load(Ordering::SeqCst)); let mut called=false; assert_eq!(service_effect(&h,&mut || { called=true; Ok(()) }),Err(closed())); assert!(!called); assert_eq!(calls(&o),vec![admitted_call()]);
    for fence in [false, true] {
        let (mut g,h,o)=fixture(true); let entered=Arc::new(Barrier::new(2)); let release=Arc::new(Barrier::new(2)); let count=Arc::new(AtomicUsize::new(0));
        o.script.lock().unwrap().pause=Some((entered.clone(),release.clone())); *o.effect.lock().unwrap()=Some((h.clone(),count.clone()));
        let worker=std::thread::spawn(move || admit(&h)); entered.wait();
        if fence { assert_eq!(close_service_graph(&mut g,&deadline()),Err(inflight())); assert!(g._state._closing.load(Ordering::SeqCst)); } release.wait();
        assert_eq!(worker.join().unwrap(),if fence { Err(closed()) } else { Ok(budget()) }); assert_eq!(count.load(Ordering::SeqCst),if fence { 0 } else { 1 }); assert_eq!(calls(&o),vec![admitted_call()]);
    }
}
#[test]
fn ua_closed_priority() {
    let (g, h, o) = fixture(true);
    assert_eq!(admit(&h), Ok(budget()));
    reset(&o);
    let _lock = g._state._registry.lock().unwrap();
    g._state._closing.store(true, Ordering::SeqCst);
    assert_eq!(admit(&h), Err(closed()));
    assert!(calls(&o).is_empty());
}
#[test]
fn ua_refund_key_and_time() {
    let (_g, h, o) = fixture(true);
    let mut k = key();
    k.now += Duration::from_secs(1);
    assert_eq!(h.refund_start_failure(&k, "R0"), Ok(true));
    reset(&o);
    assert_eq!(h.refund_start_failure(&k, "R1"), Ok(true));
    assert_eq!(calls(&o), vec![Call::Refund(k, "R1".into())]);
}
#[test]
fn ua_unwind_releases_guard() {
    let (g, h, o) = fixture(true);
    let p = proxy(&h);
    assert_eq!(admit(&h), Ok(budget()));
    o.script.lock().unwrap().panic = true;
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| admit(&*p))).is_err());
    assert_eq!(g._state._active_calls.load(Ordering::SeqCst), 0);
    assert!(g._state._registry.try_lock().is_ok());
    let drops = o.drops.clone();
    drop(o);
    drop(g);
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    assert_eq!(admit(&*p), Err(closed()));
}
#[rustfmt::skip]
#[test] fn ua_retained_value_shapes() { let (_g,h,o)=fixture(true); assert_eq!(h.budget_status("p","a"),Ok(json())); assert_eq!(h.usage_status("p","a"),Ok(json())); assert_eq!(h.quota_before_turn("p","a",&wefton_contracts::model_ids::SeatPool::new("r", None, None, None),false, std::time::UNIX_EPOCH),Ok(Some(hold()))); o.script.lock().unwrap().quota=Ok(None); assert_eq!(h.quota_before_turn("p","a",&wefton_contracts::model_ids::SeatPool::new("r", None, None, None),false, std::time::UNIX_EPOCH),Ok(None)); assert_eq!(h.collect_for_verification(&["x".into()],&context()),Ok(verification())); o.script.lock().unwrap().verification=Err(integrity()); assert_eq!(h.collect_for_verification(&["x".into()],&context()),Err(integrity())); assert_eq!(calls(&o).len(),6); }

#[test]
fn ua_proxy_construction_before_open() {
    let (mut g, h, o) = fixture(false);
    let p = proxy(&h);
    assert_eq!(g._state._active_calls.load(Ordering::SeqCst), 0);
    assert_eq!(admit(&*p), Err(not_ready()));
    assert!(calls(&o).is_empty());
    open_service_graph(&mut g, &deadline()).unwrap();
    assert_eq!(admit(&*p), Ok(budget()));
    assert_eq!(calls(&o), vec![admitted_call()]);
}

#[rustfmt::skip]
#[test] fn ua_effect_gate_busy_and_poison() {
    let (g,h,_o)=fixture(true);
    assert_eq!(service_effect(&h,&mut || Ok(7)),Ok(7));
    let gate=g._state._effect_gate.lock().unwrap();
    let (tx,rx)=std::sync::mpsc::channel(); let hc=h.clone();
    let worker=std::thread::spawn(move || { let mut called=false; let result=service_effect(&hc,&mut || { called=true; Ok(()) }); tx.send((result,called)).unwrap(); });
    let observed=rx.recv_timeout(Duration::from_secs(60)); drop(gate); worker.join().unwrap();
    assert_eq!(observed.unwrap(),(Err(error(ErrorCode::Conflict,"service graph effect boundary is busy","service_graph_effect_busy")),false));
    assert_eq!(service_effect(&h,&mut || Ok(7)),Ok(7));
    let state=g._state.clone(); let _=std::thread::spawn(move || { let _guard=state._effect_gate.lock().unwrap(); panic!("poison effect gate"); }).join();
    let mut called=false;
    assert_eq!(service_effect(&h,&mut || { called=true; Ok(()) }),Err(error(ErrorCode::IntegrityFailure,"service graph effect boundary is unavailable","service_graph_effect_unavailable")));
    assert!(!called);
    g._state._closing.store(true,Ordering::SeqCst);
    assert_eq!(service_effect(&h,&mut || { called=true; Ok(()) }),Err(closed()));
    assert!(!called);
}
