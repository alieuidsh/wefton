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
    agents as ag, batch_check as bc, images as im, intake as it, isolation as iso, lifecycle as lc,
    maintenance as mt, messages as me, model_choice as mc, model_tuning as mtn, models as mo,
    plugins as pl, policy as po, projects as pr, recovery as rc, review as rv, sessions as se,
    setup as st, signin as si, skills as sk, updates as up, usage as us, usage_reading as ur,
};
pub use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError as E};
pub type R<T> = Result<T, E>;
pub struct Owner(pub AtomicUsize, pub Mutex<Vec<String>>);
pub fn owner() -> Arc<Owner> {
    Arc::new(Owner(AtomicUsize::new(0), Mutex::new(Vec::new())))
}

pub fn trace_spawn(r: &ag::SpawnRequest) -> String {
    format!(
        "{:?}",
        (
            &r.project_id,
            &r.role,
            &r.actor,
            &r.runtime,
            &r.parent,
            &r.model,
            &r.effort,
            &r.worktree,
            &r.worktree_of,
            &r.refs,
        )
    ) + &format!(
        "{:?}",
        (
            &r.options,
            &r.no_create_worktree,
            &r.purpose,
            &r.name,
            &r.task_class,
        )
    )
}
pub fn trace_retire(r: &ag::RetireRequest) -> String {
    format!(
        "{:?}",
        (
            &r.agent,
            &r.actor,
            &r.project_id,
            &r.keep_refs,
            &r.remove_worktree,
            &r.remove_state,
            &r.force,
            &r.all,
            &r.keep_state,
        )
    )
}
pub fn trace_say(r: &me::SayRequest) -> String {
    format!(
        "{:?}",
        (
            &r.agent,
            &r.text,
            &r.actor,
            &r.project_id,
            &r.from,
            &r.message_type,
            &r.request_id,
            &r.context,
        )
    )
}
pub fn trace_ask(r: &se::AskRequest) -> String {
    format!(
        "{:?}",
        (
            &r.agent,
            &r.text,
            &r.actor,
            &r.project_id,
            &r.from,
            &r.request_id,
            &r.task,
            &r.task_assign,
            &r.write,
            &r.model,
        )
    ) + &format!(
        "{:?}",
        (
            &r.effort,
            &r.timeout_min,
            &r.context,
            &r.ignore_quota,
            &r.kind,
            &r.files,
        )
    )
}

pub fn trace_turn(r: &tc::TurnRequest) -> String {
    format!(
        "{:?}",
        (
            &r.message_id,
            &r.turn_id,
            &r.runtime_session_id,
            &r.context_policy,
            &r.text,
            &r.prompt_member_ids,
            &r.timeouts,
            &r.deadline,
            &r.cancellation_ref
        )
    )
}
pub fn trace_cancel(r: &tc::CancellationRequest) -> String {
    format!(
        "{:?}",
        (&r.turn_id, &r.revision, &r.reason.reason, &r.deadline)
    )
}
pub fn trace_close(r: &tc::CloseRequest) -> String {
    format!("{:?}", (&r.runtime_session_id, &r.mode, &r.deadline))
}
pub fn trace_envelope(r: &pe::EnvelopeInput) -> String {
    format!(
        "{:?}",
        (
            &r.project_id,
            &r.from,
            &r.to,
            &r.message_type,
            &r.body,
            &r.idempotency_key,
            &r.task_id,
            &r.thread_id,
            &r.correlation_id,
            &r.priority
        )
    ) + &format!(
        "{:?}",
        (&r.response_required, &r.message_id, &r.context_policy)
    )
}
macro_rules! owner_impl {
    ($tr:path; $(fn $m:ident($($a:ident: $t:ty),* $(,)?) -> $r:ty $(=> $trace:ident)?;)* $(custom { $($extra:item)* })?) => {
        impl $tr for Owner {
            $(fn $m(&self, $($a: $t),*) -> $r {
                owner_impl!(@record self, $tr, $m, ($($a),*) $(, $trace)?);
                let _ = ($($a,)*);
                self.0.fetch_add(1, Ordering::SeqCst);
                Err(sentinel())
            })*
            $($($extra)*)?
        }
    };
    (@record $s:ident, $tr:path, $m:ident, ($($a:ident),*)) => {};
    (@record $s:ident, $tr:path, $m:ident, ($a:ident), trace_spawn) => {
        $s.1.lock().expect("record calls").push(format!("{}::{}:{}", stringify!($tr), stringify!($m), trace_spawn($a)))
    };
    (@record $s:ident, $tr:path, $m:ident, ($a:ident), trace_retire) => {
        $s.1.lock().expect("record calls").push(format!("{}::{}:{}", stringify!($tr), stringify!($m), trace_retire($a)))
    };
    (@record $s:ident, $tr:path, $m:ident, ($a:ident), trace_say) => {
        $s.1.lock().expect("record calls").push(format!("{}::{}:{}", stringify!($tr), stringify!($m), trace_say($a)))
    };
    (@record $s:ident, $tr:path, $m:ident, ($a:ident), trace_ask) => {
        $s.1.lock().expect("record calls").push(format!("{}::{}:{}", stringify!($tr), stringify!($m), trace_ask($a)))
    };
    (@record $s:ident, $tr:path, $m:ident, ($a:ident), trace_cancel) => { $s.1.lock().expect("record calls").push(format!("{}::{}:{}", stringify!($tr), stringify!($m), trace_cancel($a))) };
    (@record $s:ident, $tr:path, $m:ident, ($a:ident), trace_close) => { $s.1.lock().expect("record calls").push(format!("{}::{}:{}", stringify!($tr), stringify!($m), trace_close($a))) };
    (@record $s:ident, $tr:path, $m:ident, ($r:ident, $f:ident), trace_sandbox) => { $s.1.lock().expect("record calls").push(format!("sandbox:{:?}:{:?}", $r, $f.as_ref().map(|v| format!("{:p}", std::ptr::from_ref(&**v))))) };
    (@record $s:ident, $tr:path, $m:ident, ($r:ident, $f:ident), trace_turn) => { $s.1.lock().expect("record calls").push(format!("turn:{}:{:p}", trace_turn($r), std::ptr::from_ref(&*$f))) };
    (@record $s:ident, $tr:path, $m:ident, ($a:ident), trace_envelope) => { $s.1.lock().expect("record calls").push(format!("{}::{}:{}", stringify!($tr), stringify!($m), trace_envelope($a))) };
    (@record $s:ident, $tr:path, $m:ident, ($r:ident, $c:ident), trace_usage) => { $s.1.lock().expect("record calls").push(format!("usage:{:?}:{:?}", $r, (&$c.effective_os_identity, &$c.launch_context_ref, &$c.credential_reference, &$c.access_requirements))) };
    (@record $s:ident, $tr:path, $m:ident, ($a:ident), trace_wait) => {
        $s.1.lock().expect("record calls").push(format!("{}::{}:{:?}", stringify!($tr), stringify!($m), (&$a.project_id, &$a.actor_ref, &$a.agent, &$a.for_kinds, &$a.since, $a.timeout_ms, $a.poll_ms)))
    };
    (@record $s:ident, $tr:path, $m:ident, ($($a:ident),*), trace) => {
        $s.1.lock().expect("record calls").push(format!("{}::{}:{:?}", stringify!($tr), stringify!($m), ($(&$a,)*)))
    };
}

owner_impl! { pr::ProjectService;
    fn projects() -> Result<Vec<pr::ProjectRecord>, E> => trace;
    fn worktrees(project_id: &str) -> Result<Vec<pr::WorktreeRecord>, E> => trace;
    fn select_environment(project_id: &str) -> Result<pr::EnvironmentSelection, E> => trace;
    fn set_sandbox(request: &pr::SandboxSetRequest, mutate: Option<&mut pr::SandboxMutation>)
        -> Result<pr::ProjectSandbox, E> => trace_sandbox;
    fn active_worktree_count(project_id: &str) -> Result<usize, E> => trace;
    fn open_project(name: &str, repo: Option<&str>, policy: Option<JsonValue>, actor: &str)
        -> Result<pr::ProjectRecord, E> => trace;
    fn get_project(project_id: &str) -> Result<pr::ProjectRecord, E> => trace;
    fn effective_project_limits(project_id: &str) -> Result<JsonValue, E> => trace;
    custom {
        fn prepare_worker_git_copy(&self, request: &pr::WorkerGitCopyRequest) -> R<pr::WorkerGitCopy> {
            self.1.lock().expect("record calls").push(format!("prepare:{request:?}"));
            self.0.fetch_add(1, Ordering::SeqCst); Err(sentinel())
        }
        fn hand_back_worker_git(&self, request: &pr::WorkerGitHandbackRequest) -> R<ppr::GitMetadataAuthority> {
            self.1.lock().expect("record calls").push(format!("handback:{request:?}"));
            self.0.fetch_add(1, Ordering::SeqCst); Err(sentinel())
        }
        fn release_worker_git_copy(&self, request: &pr::WorkerGitCopyReleaseRequest) -> R<pr::WorkerGitCopyRelease> {
            self.1.lock().expect("record calls").push(format!("release:{request:?}"));
            self.0.fetch_add(1, Ordering::SeqCst); Err(sentinel())
        }
        fn sync_worker_git(&self, request: &pr::WorkerGitSyncRequest) -> R<pr::WorkerGitSyncResult> {
            self.1.lock().expect("record calls").push(format!("sync:{request:?}"));
            self.0.fetch_add(1, Ordering::SeqCst); Err(sentinel())
        }
    }
}
owner_impl! { us::UsageService;
    fn notice_body(candidate: &uo::UsageNoticeCandidate) -> Result<us::NoticeBody, E> => trace;
    fn check(request: &uc::CheckRequest, now: std::time::SystemTime) -> Result<
        uc::UsageCheckResult, E> => trace;
    fn collect_for_verification(runtimes: &[String], context: &ucr::UsageLaunchContext) ->
        Result<us::VerificationUsageResult, E> => trace_usage;
    fn quota_before_turn(project_id: &str, actor: &str, _pool: &wefton_contracts::model_ids::SeatPool,
        ignore_quota: bool, now: std::time::SystemTime) -> Result<Option<us::QuotaHold>, E> => trace;
    fn budget_status(_project_id: &str, _actor: &str) -> Result<JsonValue, E> => trace;
    fn usage_status(_project_id: &str, _actor: &str) -> Result<JsonValue, E> => trace;
    fn admit_turn(request: &us::TurnReservationRequest, actor: &str, _pool: &wefton_contracts::model_ids::SeatPool,
        ignore_quota: bool, token: &us::AdmissionToken, _lock: &wefton_state_ports::store::project_lock::ProjectLock) -> Result<us::PreTurnAdmission, E> => trace;
    fn refund_start_failure(request: &us::TurnReservationRequest, reservation_id: &str) ->
        Result<bool, E> => trace;
}
owner_impl! { mo::ModelService;
    fn catalog() -> Result<Vec<mo::CatalogEntry>, E> => trace;
    fn provider_identity(provider_id: &str) -> Result<mo::CatalogEntry, E> => trace;
    fn route(model_id: &str) -> Result<mo::RoutePolicy, E> => trace;
    fn cost_policy() -> Result<mo::CostPolicy, E> => trace;
    fn sync(request: &mo::SyncRequest) -> Result<mo::ModelSyncSummary, E> => trace;
    fn model_policy(_project_id: Option<&str>) -> Result<JsonValue, E> => trace;
}
owner_impl! { pl::PluginService;
    fn manifest_inventory() -> Result<Vec<pl::ManifestEntry>, E> => trace;
    fn approve(plugin_id: &str) -> Result<pl::ManifestEntry, E> => trace;
    fn probe(plugin_id: &str) -> Result<pl::ProbeReport, E> => trace;
}
owner_impl! { im::ImageService;
    fn verify_candidate(candidate_id: &str) -> Result<im::CandidateVerification, E> => trace;
    fn project_environment(project_id: &str) -> Result<im::ProjectEnvironment, E> => trace;
}
owner_impl! { iso::IsolationService;
    fn authorize_launch(request: &pf::BackendSpawnRequest) -> Result<iso::AuthorizedLaunch, E> => trace;
    fn prepare_mount(plan: &iso::MountPlan) -> Result<iso::MountPlan, E> => trace;
    fn credential_context(project_id: &str) -> Result<ucr::UsageLaunchContext, E> => trace;
    fn egress_plan(project_id: &str) -> Result<iso::EgressPlan, E> => trace;
    fn launch_context(project_id: &str) -> Result<ucr::UsageLaunchContext, E> => trace;
}
owner_impl! { si::SigninService;
    fn plan_login(runtime_id: &str) -> Result<si::LoginPlan, E> => trace;
    fn login_status(runtime_id: &str) -> Result<si::LoginStatus, E> => trace;
    fn credential_reference(runtime_id: &str) -> Result<si::CredentialReference, E> => trace;
    fn earlier_login_store(_runtime_id: &str) -> Result<Option<si::LoginStoreRecord>, E> => trace;
}
owner_impl! { lc::LifecycleService;
    fn register_tree(tree: &ptr::ProcessTreeIdentity) -> Result<ptr::TreeRegistrationResult, E> => trace;
    fn acquire_claim(request: &lc::LifecycleClaimAcquireRequest) -> Result<
        ptr::LifecycleClaimResult, E> => trace;
    fn release_claim(request: &lc::LifecycleClaimReleaseRequest) -> Result<
        ptr::LifecycleClaimResult, E> => trace;
    fn liveness(request: &ptr::TreeLivenessRequest) -> Result<ptr::TreeLivenessResult, E> => trace;
    fn close(request: &ptr::TreeCloseRequest) -> Result<ptr::TreeCloseResult, E> => trace;
    custom {
        fn resolve_native_owner_refs(&self, scope: &pf::PlatformScope, runtime: &str, installs: &[String], work: &[String], trees: &[String], claim: Option<&ptr::LifecycleClaim>, deadline: &pf::PlatformDeadline) -> R<Option<(Vec<ptr::WorkIdentity>, Vec<ptr::ProcessTreeIdentity>)>> {
            self.1.lock().expect("record calls").push(format!("refs:{scope:?}:{runtime:?}:{installs:?}:{work:?}:{trees:?}:{claim:?}:{deadline:?}"));
            self.0.fetch_add(1, Ordering::SeqCst); Err(sentinel())
        }
    }
}
owner_impl! { me::MessageRecovery;
    fn flush_journal(request: &prr::RecoveryFlushRequest) -> Result<
        prr::RecoveryFlushResult, E> => trace;
    fn settle_message(task_id: &str) -> Result<me::SettlementResult, E> => trace;
    fn reconcile_work(request: &prr::RecoveryReconcileRequest) -> Result<
        Vec<prr::RecoveryItem>, E> => trace;
}
owner_impl! { rc::RecoveryService;
    fn flush(request: &prr::RecoveryFlushRequest) -> Result<prr::RecoveryFlushResult, E> => trace;
    fn reconcile(request: &prr::RecoveryReconcileRequest) -> Result<
        prr::RecoveryReconcileResult, E> => trace;
}
owner_impl! { st::SetupService;
    fn confirmed_setup() -> Result<st::SetupChoice, E> => trace;
    fn startup_choices() -> Result<Vec<st::SetupChoice>, E> => trace;
    fn installation_records() -> Result<Vec<st::InstallationRecord>, E> => trace;
    fn registration_inventory() -> Result<Vec<prr::RegistrationInventoryRecord>, E> => trace;
    fn plan(request: &st::RegistrationPlanRequest) -> Result<prr::RegistrationResult, E> => trace;
    fn apply(request: &st::RegistrationApplyRequest, claim: &ptr::LifecycleClaim) -> Result<
        prr::RegistrationResult, E> => trace;
    fn disable(request: &st::RegistrationDisableRequest, claim: &ptr::LifecycleClaim) ->
        Result<prr::RegistrationResult, E> => trace;
    fn remove(request: &st::RegistrationRemoveRequest, claim: &ptr::LifecycleClaim) ->
        Result<prr::RegistrationResult, E> => trace;
    fn read_setup_sandbox(_data_dir: Option<&std::path::Path>, _cwd: &std::path::Path,
        _explicit: Option<&str>) -> Result<Option<JsonValue>, E> => trace;
}
owner_impl! { po::PolicyService;
    fn approval(action: &str) -> Result<po::ApprovalDecision, E> => trace;
    fn guard(action: &str) -> Result<po::GuardDecision, E> => trace;
    fn presets() -> Result<Vec<po::PolicyPreset>, E> => trace;
    fn call_policy(preset_id: &str) -> Result<po::PolicyPreset, E> => trace;
    fn request_approval(_project_id: &str, _actor: &str, _action: &str, _scope: Option<&str>,
        _rationale: &str, _expires_in_ms: u64) -> Result<JsonValue, E> => trace;
    fn list_approvals(_project_id: &str) -> Result<Vec<JsonValue>, E> => trace;
    fn decide_approval(_approval_id: &str, _principal: &str, _decision: &str) ->
        Result<JsonValue, E> => trace;
    fn effective_project_limits(project_id: &str) -> Result<JsonValue, E> => trace;
}
owner_impl! { up::UpdateService;
    fn select_version(runtime_id: &str) -> Result<ppr::VersionSelectionResult, E> => trace;
    fn stage(version: &ppr::LaunchVersionIdentity) -> Result<up::StagedVersion, E> => trace;
    fn lease(request: &ppr::LeaseRequest) -> Result<ppr::LeaseResult, E> => trace;
    custom {
        fn lease_for_launch(&self, request: &ppr::LeaseRequest, commit: &mut dyn up::NativeLaunchCommit) -> R<ppr::LeaseResult> {
            let address = std::ptr::from_mut(commit) as *mut ();
            self.1.lock().expect("record calls").push(format!("launch:{request:?}:{address:p}"));
            self.0.fetch_add(1, Ordering::SeqCst); Err(sentinel())
        }
    }
}
owner_impl! { iso::LaunchAuthorization;
    fn authorize(policy: &ppr::EffectivePolicy) -> Result<ppr::PolicyDecisionResult, E> => trace;
    fn authorize_recovery(request: &ppr::RecoveryPolicyRequest) -> Result<
        ppr::PolicyDecisionResult, E> => trace;
}
owner_impl! { sk::EncodingService;
    fn encode(input: &sk::EphemeralText, recipe: &sk::ModelRecipe, context:
        &sk::SkillCallContext) -> Result<sk::EncodedVector, E> => trace;
}
owner_impl! { ur::TokenSource;
    fn snapshot(_project_id: &str) -> Result<ucr::TokenSnapshot, E> => trace;
}
owner_impl! { ag::AgentService;
    fn roster(project_id: &str) -> Result<Vec<ag::AgentRosterEntry>, E> => trace;
    fn current_leader(project_id: &str) -> Result<Option<String>, E> => trace;
    fn admitted_work(project_id: &str) -> Result<Vec<ag::AdmittedWorkSummary>, E> => trace;
    fn bindings(project_id: &str) -> Result<Vec<ucr::UsageBinding>, E> => trace;
    fn capabilities(runtime_id: &str) -> Result<Vec<ucr::RuntimeCapabilityRecord>, E> => trace;
    fn wait_agent_lock(request: &ag::AgentLockRequest, wait: std::time::Duration) ->
        Result<Box<dyn ag::AgentLockHandle>, E> => trace;
    fn get_agent(_agent_id: &str) -> Result<JsonValue, E> => trace;
    fn resolve_agent_id(_reference: &str, _project_id: Option<&str>) -> Result<String, E> => trace;
    fn list_agent_rows(_project_id: &str, _status: Option<&str>, _role: Option<&str>, _all:
        bool) -> Result<Vec<JsonValue>, E> => trace;
    fn spawn_agent(_request: &ag::SpawnRequest) -> Result<JsonValue, E> => trace_spawn;
    fn retire_agent(_request: &ag::RetireRequest) -> Result<Vec<JsonValue>, E> => trace_retire;
    fn get_agent_refs(_agent_id: &str) -> Result<Vec<JsonValue>, E> => trace;
    fn inspect_agent(_agent_id: &str, _limit: u32) -> Result<JsonValue, E> => trace;
    fn leader_status(_project_id: &str) -> Result<JsonValue, E> => trace;
    fn transfer_leadership(_project_id: &str, _actor: &str, _target_agent_id: &str,
        _expected_epoch: u64) -> Result<JsonValue, E> => trace;
    fn insights_for(_project_id: &str, _actor: &str, _since: Option<&str>, _group_by:
        &[String], _min_sample: u64) -> Result<JsonValue, E> => trace;
    fn say_agent(_request: &me::SayRequest) -> Result<JsonValue, E> => trace_say;
    fn ask_agent(_request: &se::AskRequest) -> Result<JsonValue, E> => trace_ask;
    fn begin_ask(_request: &se::AskRequest) -> Result<JsonValue, E> => trace_ask;
    fn wait_run(_run_id: &str, _timeout: std::time::Duration) -> Result<JsonValue, E> => trace;
    fn agent_runs(_agent: Option<&str>, _project_id: Option<&str>, _finalize: Option<&str>,
        _actor: Option<&str>, _force: bool, _reason: Option<&str>) -> Result<Vec<JsonValue>,
        E> => trace;
    fn request_status(_project_id: &str, _request_message_id: &str) -> Result<JsonValue, E> => trace;
    fn runner_status(_project_id: &str, _actor: &str) -> Result<JsonValue, E> => trace;
    fn active_worktree_count(project_id: &str) -> Result<usize, E> => trace;
}
owner_impl! { bc::BatchCheckSource;
    fn evaluate(_plan: &mc::BatchPlan, _frozen_inputs: &bc::FrozenBatchInputs) ->
        Result<bc::BatchCheck, E> => trace;
}
owner_impl! { mc::ChoiceSource;
    fn select(_request: &mc::ChoiceRequest, _tiers: &mc::TierProjection, _capability:
        &[ucr::RuntimeCapabilityRecord], _gates: &[mc::Gate], _override:
        Option<&mc::TaskModelOverride>) -> Result<mc::ChoiceSelection, E> => trace;
    fn admitted_choices(_project_id: &str, _selector: &mc::ChoiceSelector, _actor: &str) ->
        Result<Vec<mc::AdmittedChoice>, E> => trace;
}
owner_impl! { it::EffectAuthorization;
    fn authorize_effect(principal: &str, operation: &str, scope: &it::EffectScope) ->
        Result<it::EffectEvidence, E> => trace;
    fn with_effect(evidence: &it::EffectEvidence, principal: &str, operation: &str, scope:
        &it::EffectScope, effect: &mut dyn FnMut() -> Result<(), E>) -> Result<(), E>;
    fn with_native_writer(evidence: &it::EffectEvidence, principal: &str, scope:
        &it::EffectScope, read_scopes: &[it::EffectScope], spawn: &mut dyn FnMut() -> Result<
        ptr::ProcessTreeIdentity, E>) -> Result<ptr::ProcessTreeIdentity, E>;
}
owner_impl! { it::IntakeService;
    fn intake_decision(_candidate_id: &str) -> Result<it::IntakeDecision, E> => trace;
    fn server_catalog(_project_id: &str) -> Result<Vec<it::ServerCatalogEntry>, E> => trace;
    fn open_authorized_service(_decision: &it::IntakeDecision) ->
        Result<it::AuthorizedService, E> => trace;
    fn propose(_project_id: &str, _actor: &str, _proposal: &it::IntakeProposal) ->
        Result<JsonValue, E> => trace;
    fn decide(_kind: it::IntakeKind, _id: &str, _principal: &str, _decision: it::IntakeState,
        _rationale: Option<&str>) -> Result<JsonValue, E> => trace;
    fn revoke(_kind: it::IntakeKind, _id: &str, _principal: &str, _rationale: Option<&str>)
        -> Result<JsonValue, E> => trace;
    fn replay(_kind: it::IntakeKind, _project_id: &str, _actor: &str) -> Result<JsonValue, E> => trace;
    fn list(_kind: it::IntakeKind, _project_id: &str) -> Result<JsonValue, E> => trace;
    fn issue_agent_token(_project_id: &str, _agent_id: &str, _ttl_seconds: u64) ->
        Result<String, E> => trace;
}
owner_impl! { mt::MaintenanceService;
    fn diagnostics(_project_id: &str) -> Result<mt::DiagnosticReport, E> => trace;
    fn cleanup(_request: &mt::CleanupRequest) -> Result<mt::DiagnosticReport, E> => trace;
    fn schedule_maintenance(_project_id: &str) -> Result<mt::ScheduledMaintenance, E> => trace;
    fn read_setup_sandbox(_data_dir: Option<&std::path::Path>, _cwd: &std::path::Path,
        _explicit: Option<&str>) -> Result<Option<JsonValue>, E> => trace;
    fn retention_sweep(_project_id: &str) -> Result<mt::DiagnosticReport, E> => trace;
}
owner_impl! { me::MessageService;
    fn tasks(project_id: &str) -> Result<Vec<me::TaskSummary>, E> => trace;
    fn queued_tasks(project_id: &str) -> Result<Vec<me::TaskSummary>, E> => trace;
    fn eligibility(project_id: &str, evaluated_bindings: &[String], evaluation_id: &str) ->
        Result<ucr::EligibilitySnapshot, E> => trace;
    fn accept_notice(candidate: &uo::UsageNoticeCandidate) -> Result<
        uo::UsageDeliveryReceipt, E> => trace;
    fn receipt(key: &uo::UsageNoticeKey) -> Result<uo::UsageDeliveryReceipt, E> => trace;
    fn escalate_wake(intent: &uo::WakeEscalationIntent) -> Result<uo::UsageDeliveryReceipt, E> => trace;
    fn settle(task_id: &str) -> Result<me::SettlementResult, E> => trace;
    fn send(input: &pe::EnvelopeInput) -> Result<pe::Envelope, E> => trace_envelope;
    fn get_task(_task_id: &str) -> Result<JsonValue, E> => trace;
    fn create_task(_project_id: &str, _actor: &str, _description: &str, _acceptance_criteria:
        &[String], _dependencies: &[String], _assignee_agent_id: Option<&str>) ->
        Result<JsonValue, E> => trace;
    fn delegate_task(_task_id: &str, _actor: &str, _agent_id: &str) -> Result<JsonValue, E> => trace;
    fn report_task(_task_id: &str, _actor: &str, _artifacts: &[JsonValue], _checks:
        &[JsonValue], _summary: Option<&str>) -> Result<JsonValue, E> => trace;
    fn cancel_task(_task_id: &str, _actor: &str) -> Result<JsonValue, E> => trace;
    fn list_tasks(_project_id: &str) -> Result<Vec<JsonValue>, E> => trace;
    fn inbox(_agent_id: &str, _cursor: u64, _limit: u32) -> Result<JsonValue, E> => trace;
    fn queue(_agent_id: &str, _actor: &str, _cursor: u64, _limit: u32) -> Result<JsonValue, E> => trace;
    fn advance_delivery(_message_id: &str, _actor: &str, _to:
        wefton_contracts::proto_vocab::DeliveryState, _outcome: Option<&str>) ->
        Result<JsonValue, E> => trace;
    fn withdraw_message(_message_id: &str, _actor: &str, _reason: &str) -> Result<JsonValue, E> => trace;
    fn say_agent(_request: &me::SayRequest) -> Result<JsonValue, E> => trace_say;
    fn wait_for_events(_request: &me::WaitRequest) -> Result<JsonValue, E> => trace_wait;
}
owner_impl! { rv::ReviewService;
    fn cross_vendor(task_id: &str, reviewer_agent_id: &str) -> Result<bool, E> => trace;
    fn assign(target_ref: &str) -> Result<rv::ReviewAssignment, E> => trace;
    fn evidence(review_id: &str) -> Result<Vec<rv::EvidenceRef>, E> => trace;
    fn packet(review_id: &str) -> Result<rv::ReviewPacket, E> => trace;
    fn verdict(review_id: &str) -> Result<rv::Verdict, E> => trace;
    fn assign_review(task_id: &str, actor: &str, reviewer_agent_id: &str, focus: Option<&str>,
        override_diversity: bool, audit_of: Option<&str>) -> Result<JsonValue, E> => trace;
    fn record_review(task_id: &str, actor: &str, reviewer_agent_id: &str, verdict: &str,
        summary: Option<&str>, request_message_id: Option<&str>) -> Result<JsonValue, E> => trace;
    fn run_task_checks(task_id: &str, report_revision: Option<u64>, log_dir: &std::path::Path,
        check_names: &[String], worktree_path: &std::path::Path) -> Result<JsonValue, E> => trace;
    fn returned_patch(task_id: &str, actor: &str, artifact_ref: &str) -> Result<JsonValue, E> => trace;
    fn decide_returned_patch(task_id: &str, actor: &str, artifact_ref: &str, diff_sha256: &str,
        decisions: &[JsonValue]) -> Result<JsonValue, E> => trace;
    fn returned_patch_for_submission(task_id: &str, actor: &str) -> Result<Option<String>, E> => trace;
}
owner_impl! { se::SessionService;
    fn run_host(request: &se::SessionHostRequest) -> Result<se::SessionHostOutcome, E> => trace;
    fn session_command(command: &se::SessionCommand) -> Result<(), E> => trace;
    fn start_turn(request: &tc::TurnRequest, on_event: &mut dyn FnMut(tc::TurnEvent)) ->
        Result<tc::TurnResult, E> => trace_turn;
    fn cancel_turn(request: &tc::CancellationRequest) -> Result<tc::CloseResult, E> => trace_cancel;
    fn close_session(request: &tc::CloseRequest) -> Result<tc::CloseResult, E> => trace_close;
    fn assemble_prompt(session_id: &str) -> Result<se::PromptAssembly, E> => trace;
    fn claim_work(identity: &ptr::WorkIdentity) -> Result<ptr::WorkClaimResult, E> => trace;
    fn latest_event(project_id: &str) -> Result<uo::UsageLifecycleEvent, E> => trace;
    fn run_durations(project_id: &str, run_ids: &[String]) -> Result<Vec<se::RunDuration>, E> => trace;
    fn ask_agent(request: &se::AskRequest) -> Result<se::AskHandle, E> => trace_ask;
    fn begin_ask(request: &se::AskRequest) -> Result<se::AskHandle, E> => trace_ask;
    fn run_status(run_id: &str) -> Result<se::RunRecord, E> => trace;
    fn wait_run(run_id: &str, timeout: std::time::Duration) -> Result<se::RunRecord, E> => trace;
    fn agent_runs(agent: Option<&str>, project_id: Option<&str>, finalize: Option<&str>, actor:
        Option<&str>, force: bool, reason: Option<&str>) -> Result<Vec<se::RunListRow>, E> => trace;
    fn request_status(_project_id: &str, _request_message_id: &str) -> Result<JsonValue, E> => trace;
    fn stop_session(_agent: &str, _actor: &str, _project: Option<&str>, _grace:
        Option<std::time::Duration>, _force_unconfirmed: bool) -> Result<JsonValue, E> => trace;
    fn runner_status(_project_id: &str, _actor: &str) -> Result<JsonValue, E> => trace;
    fn reconcile_runs(request: &prr::RecoveryReconcileRequest) -> Result<
        Vec<prr::RecoveryItem>, E> => trace;
}
owner_impl! { sk::SkillService;
    fn approved_versions(_context: &sk::SkillCallContext) -> Result<
        Vec<sk::ApprovedContentVersion>, E> => trace;
    fn route(_request: &sk::RouteRequest) -> Result<sk::RouteResult, E> => trace;
    fn read(_request: &sk::ReadRequest) -> Result<sk::SkillPage, E> => trace;
    fn datasets(_context: &sk::SkillCallContext) -> Result<Vec<sk::SkillDataset>, E> => trace;
    fn package(_context: &sk::SkillCallContext, _skill_id: &str) -> Result<sk::SkillPackage, E> => trace;
}
owner_impl! { mc::TierSource;
    fn tiers(_project_id: &str, _actor: &str) -> Result<mc::TierProjection, E> => trace;
}
owner_impl! { mtn::TuningSource;
    fn view(_project_id: &str, _role: Option<mtn::TuningRole>, _tier: Option<mc::Tier>, _actor:
        &str) -> Result<mtn::TuningView, E> => trace;
    fn pick(_request: &mtn::PickRequest) -> Result<mtn::TuningDecision, E> => trace;
    fn pin(_request: &mtn::PinRequest) -> Result<mtn::TuningMutationResult, E> => trace;
    fn cap(_request: &mtn::CapRequest) -> Result<mtn::TuningMutationResult, E> => trace;
}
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
pub fn ok<T>(result: R<T>) -> T {
    match result {
        Ok(value) => value,
        Err(_) => panic!("test control must succeed"),
    }
}
pub fn error<T>(result: R<T>) -> E {
    match result {
        Err(error) => error,
        Ok(_) => panic!("test refusal must fail"),
    }
}
pub fn graph() -> (ServiceGraph, ServiceHandles) {
    let graph = ok(service_graph(1));
    let handles = service_handles(&graph);
    (graph, handles)
}
pub fn same_variant(service: &BoundService, slot: &ServiceSlot) -> bool {
    matches!(
        (service, slot),
        (BoundService::Agents(_), ServiceSlot::Agents)
            | (BoundService::Sessions(_), ServiceSlot::Sessions)
            | (BoundService::Messages(_), ServiceSlot::Messages)
            | (BoundService::Review(_), ServiceSlot::Review)
            | (BoundService::Projects(_), ServiceSlot::Projects)
            | (BoundService::Usage(_), ServiceSlot::Usage)
            | (BoundService::Skills(_), ServiceSlot::Skills)
            | (BoundService::Models(_), ServiceSlot::Models)
            | (BoundService::Plugins(_), ServiceSlot::Plugins)
            | (BoundService::Images(_), ServiceSlot::Images)
            | (BoundService::Isolation(_), ServiceSlot::Isolation)
            | (BoundService::Signin(_), ServiceSlot::Signin)
            | (BoundService::Lifecycle(_), ServiceSlot::Lifecycle)
            | (
                BoundService::LifecycleClocks(_),
                ServiceSlot::LifecycleClocks
            )
            | (BoundService::Recovery(_), ServiceSlot::Recovery)
            | (BoundService::Setup(_), ServiceSlot::Setup)
            | (BoundService::Maintenance(_), ServiceSlot::Maintenance)
            | (BoundService::Policy(_), ServiceSlot::Policy)
            | (BoundService::Intake(_), ServiceSlot::Intake)
            | (BoundService::Updates(_), ServiceSlot::Updates)
            | (BoundService::Tiers(_), ServiceSlot::Tiers)
            | (BoundService::Choices(_), ServiceSlot::Choices)
            | (BoundService::BatchCheck(_), ServiceSlot::BatchCheck)
            | (BoundService::Tokens(_), ServiceSlot::Tokens)
            | (BoundService::Authorization(_), ServiceSlot::Authorization)
            | (BoundService::Encoding(_), ServiceSlot::Encoding)
            | (BoundService::Tuning(_), ServiceSlot::Tuning)
            | (
                BoundService::MessageRecovery(_),
                ServiceSlot::MessageRecovery
            )
            | (BoundService::Effects(_), ServiceSlot::Effects)
    )
}
pub fn proxy(handles: &ServiceHandles, slot: &ServiceSlot) -> BoundService {
    let proxy = Arc::new(handles.clone());
    match slot {
        ServiceSlot::Agents => BoundService::Agents(proxy),
        ServiceSlot::Sessions => BoundService::Sessions(proxy),
        ServiceSlot::Messages => BoundService::Messages(proxy),
        ServiceSlot::Review => BoundService::Review(proxy),
        ServiceSlot::Projects => BoundService::Projects(proxy),
        ServiceSlot::Usage => BoundService::Usage(proxy),
        ServiceSlot::Skills => BoundService::Skills(proxy),
        ServiceSlot::Models => BoundService::Models(proxy),
        ServiceSlot::Plugins => BoundService::Plugins(proxy),
        ServiceSlot::Images => BoundService::Images(proxy),
        ServiceSlot::Isolation => BoundService::Isolation(proxy),
        ServiceSlot::Signin => BoundService::Signin(proxy),
        ServiceSlot::Lifecycle => BoundService::Lifecycle(proxy),
        ServiceSlot::LifecycleClocks => BoundService::LifecycleClocks(proxy),
        ServiceSlot::Recovery => BoundService::Recovery(proxy),
        ServiceSlot::Setup => BoundService::Setup(proxy),
        ServiceSlot::Maintenance => BoundService::Maintenance(proxy),
        ServiceSlot::Policy => BoundService::Policy(proxy),
        ServiceSlot::Intake => BoundService::Intake(proxy),
        ServiceSlot::Updates => BoundService::Updates(proxy),
        ServiceSlot::Tiers => BoundService::Tiers(proxy),
        ServiceSlot::Choices => BoundService::Choices(proxy),
        ServiceSlot::BatchCheck => BoundService::BatchCheck(proxy),
        ServiceSlot::Tokens => BoundService::Tokens(proxy),
        ServiceSlot::Authorization => BoundService::Authorization(proxy),
        ServiceSlot::Encoding => BoundService::Encoding(proxy),
        ServiceSlot::Tuning => BoundService::Tuning(proxy),
        ServiceSlot::MessageRecovery => BoundService::MessageRecovery(proxy),
        ServiceSlot::Effects => BoundService::Effects(proxy),
    }
}
pub fn scope() -> pf::PlatformScope {
    pf::PlatformScope {
        os: "linux".to_string(),
        user_identity: "test-user".to_string(),
        data_dir_identity: "test-root".to_string(),
        project_id: Some("test-project".to_string()),
    }
}
pub fn deadline() -> pf::PlatformDeadline {
    pf::PlatformDeadline {
        operation_id: "test-op".to_string(),
        phase: "test".to_string(),
        remaining_ms: 1000,
        absolute_not_after_utc: None,
        clock_evidence: pf::ClockEvidence::Verified,
    }
}
pub fn context() -> sk::SkillCallContext {
    sk::SkillCallContext {
        principal: "human:test".to_string(),
        scope: sk::SkillScope::Project("test-project".to_string()),
        deadline: std::time::UNIX_EPOCH,
        cancel_ref: "test-cancel".to_string(),
    }
}
pub fn acquire() -> lc::LifecycleClaimAcquireRequest {
    lc::LifecycleClaimAcquireRequest {
        interface_revision: "test-v1".to_string(),
        schema_version: 1,
        request_id: "test-request".to_string(),
        scope: scope(),
        reason_code: "test-start".to_string(),
        operation_id: "test-op".to_string(),
        requester_identity: "human:test".to_string(),
        deadline: deadline(),
        data_dir_identity: "test-root".to_string(),
        owner_identity: "test-owner".to_string(),
        owner_epoch: 1,
        expected_fencing_revision: 0,
        resource_identity: "test-resource".to_string(),
    }
}
pub fn flush() -> prr::RecoveryFlushRequest {
    prr::RecoveryFlushRequest {
        interface_revision: "test-v1".to_string(),
        schema_version: 1,
        request_id: "test-request".to_string(),
        scope: scope(),
        reason_code: "test-suspend".to_string(),
        event_id: "test-event".to_string(),
        owner_epoch: 1,
        work_ids: vec!["test-work".to_string()],
        stop_intent_revision: 1,
        notice_deadline: None,
        deadline: deadline(),
        cancel_ref: "test-cancel".to_string(),
    }
}
pub fn policy() -> ppr::EffectivePolicy {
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
pub fn batch() -> (mc::BatchPlan, bc::FrozenBatchInputs) {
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
        eligibility: ucr::EligibilitySnapshot {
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
pub fn probe(service: &BoundService) -> E {
    match service {
        BoundService::Agents(s) => error(s.roster("test-project")),
        BoundService::Sessions(s) => error(s.assemble_prompt("test-session")),
        BoundService::Messages(s) => error(s.tasks("test-project")),
        BoundService::Review(s) => error(s.packet("test-review")),
        BoundService::Projects(s) => error(s.projects()),
        BoundService::Usage(s) => error(s.budget_status("test-project", "human:test")),
        BoundService::Skills(s) => error(s.approved_versions(&context())),
        BoundService::Models(s) => error(s.catalog()),
        BoundService::Plugins(s) => error(s.probe("test-plugin")),
        BoundService::Images(s) => error(s.verify_candidate("test-candidate")),
        BoundService::Isolation(s) => error(s.credential_context("test-project")),
        BoundService::Signin(s) => error(s.plan_login("test-runtime")),
        BoundService::Lifecycle(s) => error(s.acquire_claim(&acquire())),
        BoundService::LifecycleClocks(s) => error(s.clock("test-operation")),
        BoundService::Recovery(s) => error(s.flush(&flush())),
        BoundService::Setup(s) => error(s.confirmed_setup()),
        BoundService::Maintenance(s) => error(s.diagnostics("test-project")),
        BoundService::Policy(s) => error(s.presets()),
        BoundService::Intake(s) => error(s.server_catalog("test-project")),
        BoundService::Updates(s) => error(s.select_version("test-runtime")),
        BoundService::Tiers(s) => error(s.tiers("test-project", "human:test")),
        BoundService::Choices(s) => error(s.admitted_choices(
            "test-project",
            &mc::ChoiceSelector::Task("test-task".to_string()),
            "human:test",
        )),
        BoundService::BatchCheck(s) => {
            let (plan, frozen) = batch();
            error(s.evaluate(&plan, &frozen))
        }
        BoundService::Tokens(s) => error(s.snapshot("test-project")),
        BoundService::Authorization(s) => error(s.authorize(&policy())),
        BoundService::Encoding(s) => error(s.encode(
            &"test-text".to_string(),
            &sk::ModelRecipe {
                model_id: "test-model".to_string(),
                dimensions: 8,
            },
            &context(),
        )),
        BoundService::Tuning(s) => error(s.view("test-project", None, None, "human:test")),
        BoundService::MessageRecovery(s) => error(s.settle_message("test-task")),
        BoundService::Effects(s) => error(s.authorize_effect(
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
pub fn assert_reason(error: &E, code: ErrorCode, message: &str, reason: &str) {
    assert!(error.code == code, "exact graph error code");
    assert!(error.message == message, "exact graph error message");
    let want = BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]);
    assert!(error.details == want, "exact graph error details");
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
pub fn bound_graph(capacity: usize) -> (ServiceGraph, ServiceHandles, Arc<Owner>) {
    let graph = ok(service_graph(capacity));
    let handles = service_handles(&graph);
    let owner = owner();
    let cases = bindings(&owner);
    assert!(cases.len() == 28, "all graph bindings");
    for (_, service) in cases {
        ok(bind_service(&handles, service));
    }
    (graph, handles, owner)
}
pub fn ready() -> (ServiceGraph, ServiceHandles, Arc<Owner>) {
    let (mut graph, handles, owner) = bound_graph(16);
    ok(open_service_graph(&mut graph, &deadline()));
    (graph, handles, owner)
}
pub fn reconcile() -> prr::RecoveryReconcileRequest {
    prr::RecoveryReconcileRequest {
        interface_revision: "test-v1".to_string(),
        schema_version: 1,
        request_id: "test-request".to_string(),
        scope: scope(),
        reason_code: "test-resume".to_string(),
        recovery_id: "test-recovery".to_string(),
        event_id: "test-event".to_string(),
        owner_epoch: 1,
        work_ids: vec!["test-work".to_string()],
        checkpoint_revision: 1,
        stop_intent_revision: 1,
        deadline: deadline(),
        cancel_ref: "test-cancel".to_string(),
    }
}
pub fn cleanup(
    phase: ServiceCleanupPhase,
    action: impl Fn(&pf::PlatformDeadline) -> R<()> + Send + Sync + 'static,
) -> ServiceCleanup {
    ServiceCleanup {
        phase,
        close: Arc::new(action),
    }
}
pub fn closed(error: &E) {
    assert_reason(
        error,
        ErrorCode::Forbidden,
        "service graph is closed",
        "service_graph_closed",
    );
}
pub fn unavailable_recovery(error: &E) {
    assert!(
        error.code == ErrorCode::Unsupported,
        "recovery lifetime refusal"
    );
    let reason = JsonValue::String("recovery_services_unavailable".to_string());
    assert!(
        error.details.get("reason") == Some(&reason),
        "published recovery reason"
    );
}
pub type TierAction = dyn Fn(&str, &str) -> R<mc::TierProjection> + Send + Sync;
pub struct TierFn(pub Box<TierAction>);

impl mc::TierSource for TierFn {
    fn tiers(&self, project: &str, actor: &str) -> R<mc::TierProjection> {
        (self.0)(project, actor)
    }
}
pub fn tier_graph(
    action: impl Fn(&str, &str) -> R<mc::TierProjection> + Send + Sync + 'static,
) -> (ServiceGraph, ServiceHandles, Arc<Owner>) {
    let (mut graph, h) = graph();
    let owner = owner();
    let bindings = bindings(&owner);
    assert!(bindings.len() == 28, "all slots with custom tier owner");
    for (slot, service) in bindings {
        if slot != ServiceSlot::Tiers {
            ok(bind_service(&h, service));
        }
    }
    ok(bind_service(
        &h,
        BoundService::Tiers(Arc::new(TierFn(Box::new(action)))),
    ));
    ok(open_service_graph(&mut graph, &deadline()));
    (graph, h, owner)
}
pub fn tier_value() -> mc::TierProjection {
    mc::TierProjection {
        version: 17,
        policy_revision: 23,
        registry_revision: "test-registry".to_string(),
        rows: Vec::new(),
    }
}
pub struct EffectOwner(pub Arc<AtomicUsize>);

impl it::EffectAuthorization for EffectOwner {
    fn authorize_effect(
        &self,
        principal: &str,
        operation: &str,
        scope: &it::EffectScope,
    ) -> R<it::EffectEvidence> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(it::EffectEvidence {
            decision_id: "test-decision".to_string(),
            principal: principal.to_string(),
            operation: operation.to_string(),
            scope: scope.clone(),
            authorization_revision: 17,
        })
    }

    fn with_effect(
        &self,
        evidence: &it::EffectEvidence,
        principal: &str,
        operation: &str,
        scope: &it::EffectScope,
        effect: &mut dyn FnMut() -> R<()>,
    ) -> R<()> {
        assert!(evidence.principal == principal, "principal unchanged");
        assert!(evidence.operation == operation, "operation unchanged");
        assert!(evidence.scope == *scope, "scope unchanged");
        assert!(
            evidence.decision_id == "test-decision",
            "decision unchanged"
        );
        assert!(evidence.authorization_revision == 17, "revision unchanged");
        assert!(principal == "human:test", "exact principal");
        assert!(operation == "test-operation", "exact operation");
        self.0.fetch_add(1, Ordering::SeqCst);
        effect()
    }

    fn with_native_writer(
        &self,
        evidence: &it::EffectEvidence,
        principal: &str,
        scope: &it::EffectScope,
        read_scopes: &[it::EffectScope],
        spawn: &mut dyn FnMut() -> R<ptr::ProcessTreeIdentity>,
    ) -> R<ptr::ProcessTreeIdentity> {
        assert!(
            evidence.principal == principal,
            "native principal unchanged"
        );
        assert!(evidence.scope == *scope, "native scope unchanged");
        assert!(
            evidence.decision_id == "test-decision",
            "native decision unchanged"
        );
        assert!(
            evidence.authorization_revision == 17,
            "native revision unchanged"
        );
        assert!(
            evidence.operation == "test-operation",
            "native operation unchanged"
        );
        assert!(principal == "human:test", "exact native principal");
        assert!(
            read_scopes == std::slice::from_ref(scope),
            "read scopes unchanged"
        );
        self.0.fetch_add(1, Ordering::SeqCst);
        spawn()
    }
}
