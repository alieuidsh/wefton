macro_rules! slot_get {
    ($handles:expr, $variant:ident) => {{
        let (bound, guard) = crate::compose::compose_admission::admit(
            $handles,
            crate::compose::ServiceSlot::$variant,
        )?;
        match bound {
            crate::compose::BoundService::$variant(service) => {
                Ok::<_, wefton_foundation::core_error::WeftonError>(
                    crate::compose::compose_admission::Guarded {
                        service,
                        _guard: guard,
                    },
                )
            }
            _ => Err(crate::compose::compose_admission::unavailable()),
        }
    }};
}

macro_rules! forward {
    ($(via $slot:ident { $(fn $name:ident(&$this:ident $(, $arg:ident : $ty:ty)* $(,)?) -> $ret:ty;)* });* $(;)?) => {
        $($(fn $name(&$this $(, $arg : $ty)*) -> $ret {
            slot_get!($this, $slot)?.$name($($arg),*)
        })*)*
    };
}

mod compose_admission;
mod compose_agents;
mod compose_batch_check;
mod compose_choices;
pub mod compose_dispatch;
mod compose_effects;
mod compose_graph;
mod compose_intake;
mod compose_lifecycle;
mod compose_maintenance;
mod compose_messages;
mod compose_queue;
mod compose_review;
mod compose_sessions;
mod compose_skills;
mod compose_tiers;
mod compose_tuning;
mod compose_updates;
#[cfg(test)]
mod graph_contract_tests;
#[cfg(test)]
mod usage_admission_tests;

#[derive(Clone)]
pub struct ServiceHandles {
    _graph: std::sync::Weak<crate::compose::ServiceGraphState>,
}

pub struct ServiceGraph {
    _state: std::sync::Arc<crate::compose::ServiceGraphState>,
}

pub struct ServiceGraphState {
    _closing: std::sync::atomic::AtomicBool,
    _active_calls: std::sync::atomic::AtomicUsize,
    _effect_gate: std::sync::Mutex<()>,
    _registry: std::sync::Mutex<crate::compose::ServiceRegistry>,
    _queue: std::sync::Arc<crate::compose::compose_queue::QueueRecorder>,
}

pub use compose_queue::QueueRecorder;
pub use compose_queue::{queue_recorder, take_queued_projects};

pub struct ServiceRegistry {
    _services: Vec<crate::compose::BoundService>,
    _profile: ServiceGraphProfile,
    _cleanups: Vec<crate::compose::ServiceCleanupRecord>,
    _open_recovery: Vec<crate::compose::ServiceCleanupRecord>,
    _cleanup_capacity: usize,
    _open_ready: bool,
    _closed: bool,
}

pub enum ServiceCleanupPhase {
    Quiesce,
    Trees,
    Watchers,
    Stores,
}

pub type ServiceCleanupAction = std::sync::Arc<
    dyn Fn(
            &wefton_contracts::platform_records::PlatformDeadline,
        ) -> Result<(), wefton_foundation::core_error::WeftonError>
        + Send
        + Sync,
>;

pub struct ServiceCleanup {
    pub phase: crate::compose::ServiceCleanupPhase,
    pub close: crate::compose::ServiceCleanupAction,
}

pub fn service_graph(
    _cleanup_capacity: usize,
) -> Result<crate::compose::ServiceGraph, wefton_foundation::core_error::WeftonError> {
    service_graph_with_profile(_cleanup_capacity, ServiceGraphProfile::Full)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceGraphProfile {
    Full,
    N01,
}

pub fn service_graph_with_profile(
    cleanup_capacity: usize,
    profile: ServiceGraphProfile,
) -> Result<ServiceGraph, wefton_foundation::core_error::WeftonError> {
    if cleanup_capacity == 0 {
        return Err(graph_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "service graph cleanup budget is invalid",
            "service_graph_cleanup_budget_invalid",
        ));
    }
    Ok(ServiceGraph {
        _state: std::sync::Arc::new(ServiceGraphState {
            _closing: std::sync::atomic::AtomicBool::new(false),
            _active_calls: std::sync::atomic::AtomicUsize::new(0),
            _effect_gate: std::sync::Mutex::new(()),
            _registry: std::sync::Mutex::new(ServiceRegistry {
                _services: Vec::new(),
                _profile: profile,
                _cleanups: Vec::new(),
                _open_recovery: Vec::new(),
                _cleanup_capacity: cleanup_capacity,
                _open_ready: false,
                _closed: false,
            }),
            _queue: std::sync::Arc::new(crate::compose::compose_queue::QueueRecorder::default()),
        }),
    })
}

pub fn register_service_cleanup(
    _handles: &crate::compose::ServiceHandles,
    _cleanup: &crate::compose::ServiceCleanup,
) -> Result<crate::compose::ServiceCleanupRegistration, wefton_foundation::core_error::WeftonError>
{
    compose_graph::register(_handles, _cleanup)
}

pub fn close_service_graph(
    _graph: &mut crate::compose::ServiceGraph,
    _deadline: &wefton_contracts::platform_records::PlatformDeadline,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    compose_graph::close(_graph, _deadline)
}

pub struct ServiceCleanupRegistration {
    _graph: std::sync::Weak<crate::compose::ServiceGraphState>,
    _token: std::sync::Weak<()>,
}

pub enum ServiceCleanupStatus {
    Registered,
    Running,
    Failed(wefton_foundation::core_error::WeftonError),
}

pub struct ServiceCleanupRecord {
    _cleanup: crate::compose::ServiceCleanup,
    _token: std::sync::Arc<()>,
    _status: crate::compose::ServiceCleanupStatus,
    _completion:
        std::sync::Arc<std::sync::OnceLock<Result<(), wefton_foundation::core_error::WeftonError>>>,
}
pub fn service_effect<T>(
    _handles: &crate::compose::ServiceHandles,
    _start: &mut dyn FnMut() -> Result<T, wefton_foundation::core_error::WeftonError>,
) -> Result<T, wefton_foundation::core_error::WeftonError> {
    compose_graph::effect(_handles, _start)
}
pub fn close_service_cleanup(
    _registration: &crate::compose::ServiceCleanupRegistration,
    _deadline: &wefton_contracts::platform_records::PlatformDeadline,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    compose_graph::release(_registration, _deadline)
}

pub type ServiceOpenRecoveryAction = std::sync::Arc<
    dyn Fn(
            &wefton_contracts::platform_records::PlatformDeadline,
        ) -> Result<(), wefton_foundation::core_error::WeftonError>
        + Send
        + Sync,
>;
pub fn register_service_open_recovery(
    _handles: &crate::compose::ServiceHandles,
    _action: &crate::compose::ServiceOpenRecoveryAction,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    compose_graph::register_open(_handles, _action)
}
pub fn open_service_graph(
    _graph: &mut crate::compose::ServiceGraph,
    _deadline: &wefton_contracts::platform_records::PlatformDeadline,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    compose_graph::open(_graph, _deadline)
}
pub fn with_recovery_call<T>(
    _handles: &crate::compose::ServiceHandles,
    _call: &mut dyn FnMut() -> Result<T, wefton_foundation::core_error::WeftonError>,
) -> Result<T, wefton_foundation::core_error::WeftonError> {
    let _admission = compose_admission::admit(_handles, ServiceSlot::Recovery)?;
    _call()
}

pub fn service_handles(_graph: &crate::compose::ServiceGraph) -> crate::compose::ServiceHandles {
    ServiceHandles {
        _graph: std::sync::Arc::downgrade(&_graph._state),
    }
}
#[derive(Clone)]
pub enum BoundService {
    Agents(std::sync::Arc<dyn crate::agents::AgentService>),
    Sessions(std::sync::Arc<dyn crate::sessions::SessionService>),
    Messages(std::sync::Arc<dyn crate::messages::MessageService>),
    Review(std::sync::Arc<dyn crate::review::ReviewService>),
    Projects(std::sync::Arc<dyn crate::projects::ProjectService>),
    Usage(std::sync::Arc<dyn crate::usage::UsageService>),
    Skills(std::sync::Arc<dyn crate::skills::SkillService>),
    Models(std::sync::Arc<dyn crate::models::ModelService>),
    Plugins(std::sync::Arc<dyn crate::plugins::PluginService>),
    Images(std::sync::Arc<dyn crate::images::ImageService>),
    Isolation(std::sync::Arc<dyn crate::isolation::IsolationService>),
    Signin(std::sync::Arc<dyn crate::signin::SigninService>),
    Lifecycle(std::sync::Arc<dyn crate::lifecycle::LifecycleService>),
    LifecycleClocks(std::sync::Arc<dyn crate::lifecycle_events::LifecycleClocks>),
    Recovery(std::sync::Arc<dyn crate::recovery::RecoveryService>),
    Setup(std::sync::Arc<dyn crate::setup::SetupService>),
    Maintenance(std::sync::Arc<dyn crate::maintenance::MaintenanceService>),
    Policy(std::sync::Arc<dyn crate::policy::PolicyService>),
    Intake(std::sync::Arc<dyn crate::intake::IntakeService>),
    Updates(std::sync::Arc<dyn crate::updates::UpdateService>),
    Tiers(std::sync::Arc<dyn crate::model_choice::TierSource>),
    Choices(std::sync::Arc<dyn crate::model_choice::ChoiceSource>),
    BatchCheck(std::sync::Arc<dyn crate::batch_check::BatchCheckSource>),
    Tokens(std::sync::Arc<dyn crate::usage_reading::TokenSource>),
    Authorization(std::sync::Arc<dyn crate::isolation::LaunchAuthorization>),
    Encoding(std::sync::Arc<dyn crate::skills::EncodingService>),
    Tuning(std::sync::Arc<dyn crate::model_tuning::TuningSource>),
    MessageRecovery(std::sync::Arc<dyn crate::messages::MessageRecovery>),
    Effects(std::sync::Arc<dyn crate::intake::EffectAuthorization>),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceSlot {
    Agents,
    Sessions,
    Messages,
    Review,
    Projects,
    Usage,
    Skills,
    Models,
    Plugins,
    Images,
    Isolation,
    Signin,
    Lifecycle,
    LifecycleClocks,
    Recovery,
    Setup,
    Maintenance,
    Policy,
    Intake,
    Updates,
    Tiers,
    Choices,
    BatchCheck,
    Tokens,
    Authorization,
    Encoding,
    Tuning,
    MessageRecovery,
    Effects,
}
pub fn bind_service(
    _handles: &crate::compose::ServiceHandles,
    _service: crate::compose::BoundService,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    compose_graph::bind(_handles, _service)
}
pub fn bind_service_pair(
    handles: &crate::compose::ServiceHandles,
    first: crate::compose::BoundService,
    second: crate::compose::BoundService,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    compose_graph::bind_pair(handles, first, second)
}
pub fn bound_service(
    _handles: &crate::compose::ServiceHandles,
    _slot: crate::compose::ServiceSlot,
) -> Result<crate::compose::BoundService, wefton_foundation::core_error::WeftonError> {
    compose_graph::bound(_handles, _slot)
}
fn graph_error(
    code: wefton_foundation::core_error::ErrorCode,
    message: &str,
    reason: &str,
) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code,
        message: message.to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(reason.to_string()),
        )]),
    }
}
fn closed_graph() -> wefton_foundation::core_error::WeftonError {
    graph_error(
        wefton_foundation::core_error::ErrorCode::Forbidden,
        "service graph is closed",
        "service_graph_closed",
    )
}
fn slot_error(
    code: wefton_foundation::core_error::ErrorCode,
    slot: &str,
    state: &str,
) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::wefton_error(
        code,
        &format!("service slot {slot} {state}"),
        &std::collections::BTreeMap::new(),
        &wefton_foundation::redact::held_value_registry(),
    )
}
fn service_slot(service: &BoundService) -> ServiceSlot {
    match service {
        BoundService::Agents(_) => ServiceSlot::Agents,
        BoundService::Sessions(_) => ServiceSlot::Sessions,
        BoundService::Messages(_) => ServiceSlot::Messages,
        BoundService::Review(_) => ServiceSlot::Review,
        BoundService::Projects(_) => ServiceSlot::Projects,
        BoundService::Usage(_) => ServiceSlot::Usage,
        BoundService::Skills(_) => ServiceSlot::Skills,
        BoundService::Models(_) => ServiceSlot::Models,
        BoundService::Plugins(_) => ServiceSlot::Plugins,
        BoundService::Images(_) => ServiceSlot::Images,
        BoundService::Isolation(_) => ServiceSlot::Isolation,
        BoundService::Signin(_) => ServiceSlot::Signin,
        BoundService::Lifecycle(_) => ServiceSlot::Lifecycle,
        BoundService::LifecycleClocks(_) => ServiceSlot::LifecycleClocks,
        BoundService::Recovery(_) => ServiceSlot::Recovery,
        BoundService::Setup(_) => ServiceSlot::Setup,
        BoundService::Maintenance(_) => ServiceSlot::Maintenance,
        BoundService::Policy(_) => ServiceSlot::Policy,
        BoundService::Intake(_) => ServiceSlot::Intake,
        BoundService::Updates(_) => ServiceSlot::Updates,
        BoundService::Tiers(_) => ServiceSlot::Tiers,
        BoundService::Choices(_) => ServiceSlot::Choices,
        BoundService::BatchCheck(_) => ServiceSlot::BatchCheck,
        BoundService::Tokens(_) => ServiceSlot::Tokens,
        BoundService::Authorization(_) => ServiceSlot::Authorization,
        BoundService::Encoding(_) => ServiceSlot::Encoding,
        BoundService::Tuning(_) => ServiceSlot::Tuning,
        BoundService::MessageRecovery(_) => ServiceSlot::MessageRecovery,
        BoundService::Effects(_) => ServiceSlot::Effects,
    }
}
impl crate::projects::ProjectService for ServiceHandles {
    fn project_owner(
        &self,
        project_id: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Projects)?.project_owner(project_id)
    }
    fn project_main_ref(
        &self,
        project_id: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Projects)?.project_main_ref(project_id)
    }
    fn projects(
        &self,
    ) -> Result<Vec<crate::projects::ProjectRecord>, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Projects)?.projects()
    }
    fn allocate_writer_worktree(
        &self,
        project_id: &str,
        path: &str,
        name: Option<&str>,
    ) -> Result<crate::projects::WorktreeRecord, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Projects)?.allocate_writer_worktree(project_id, path, name)
    }
    fn allocate_worker_worktree(
        &self,
        project_id: &str,
        path: &str,
        name: Option<&str>,
    ) -> Result<crate::projects::WorktreeRecord, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Projects)?.allocate_worker_worktree(project_id, path, name)
    }
    fn lock_worker_worktree(
        &self,
        path: &str,
    ) -> Result<
        Option<Box<dyn wefton_state_ports::store::AdvisoryLock>>,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Projects)?.lock_worker_worktree(path)
    }
    fn finish_worker_worktree(
        &self,
        record: &crate::projects::WorktreeRecord,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Projects)?.finish_worker_worktree(record)
    }
    fn undo_writer_worktree(
        &self,
        record: &crate::projects::WorktreeRecord,
    ) -> Result<crate::projects::WriterWorktreeUndo, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Projects)?.undo_writer_worktree(record)
    }
    fn worktrees(
        &self,
        project_id: &str,
    ) -> Result<Vec<crate::projects::WorktreeRecord>, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Projects)?.worktrees(project_id)
    }
    fn select_environment(
        &self,
        project_id: &str,
    ) -> Result<crate::projects::EnvironmentSelection, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Projects)?.select_environment(project_id)
    }
    fn set_sandbox(
        &self,
        request: &crate::projects::SandboxSetRequest,
        mutate: Option<&mut crate::projects::SandboxMutation>,
    ) -> Result<crate::projects::ProjectSandbox, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Projects)?.set_sandbox(request, mutate)
    }
    fn active_worktree_count(
        &self,
        project_id: &str,
    ) -> Result<usize, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Projects)?.active_worktree_count(project_id)
    }
    fn open_project(
        &self,
        name: &str,
        repo: Option<&str>,
        policy: Option<wefton_foundation::core_error::JsonValue>,
        actor: &str,
    ) -> Result<crate::projects::ProjectRecord, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Projects)?.open_project(name, repo, policy, actor)
    }
    fn get_project(
        &self,
        project_id: &str,
    ) -> Result<crate::projects::ProjectRecord, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Projects)?.get_project(project_id)
    }
    fn verified_git_folder(
        &self,
        project_id: &str,
    ) -> Option<wefton_foundation::git_repo::VerifiedGitFolder> {
        let (bound, _guard) = compose_admission::admit(self, ServiceSlot::Projects).ok()?;
        let BoundService::Projects(projects) = bound else {
            return None;
        };
        projects.verified_git_folder(project_id)
    }
    fn effective_project_limits(
        &self,
        project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Projects)?.effective_project_limits(project_id)
    }
    fn prepare_worker_git_copy(
        &self,
        request: &crate::projects::WorkerGitCopyRequest,
    ) -> Result<crate::projects::WorkerGitCopy, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Projects)?.prepare_worker_git_copy(request)
    }
    fn hand_back_worker_git(
        &self,
        request: &crate::projects::WorkerGitHandbackRequest,
    ) -> Result<
        wefton_contracts::platform_policy_records::GitMetadataAuthority,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Projects)?.hand_back_worker_git(request)
    }
    fn release_worker_git_copy(
        &self,
        request: &crate::projects::WorkerGitCopyReleaseRequest,
    ) -> Result<crate::projects::WorkerGitCopyRelease, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Projects)?.release_worker_git_copy(request)
    }
    fn sync_worker_git(
        &self,
        request: &crate::projects::WorkerGitSyncRequest,
    ) -> Result<crate::projects::WorkerGitSyncResult, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Projects)?.sync_worker_git(request)
    }
}
impl crate::usage::UsageService for ServiceHandles {
    fn notice_body(
        &self,
        candidate: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate,
    ) -> Result<crate::usage::NoticeBody, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Usage)?.notice_body(candidate)
    }
    fn check(
        &self,
        request: &wefton_contracts::usage_check_records::CheckRequest,
        now: std::time::SystemTime,
    ) -> Result<
        wefton_contracts::usage_check_records::UsageCheckResult,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Usage)?.check(request, now)
    }
    fn collect_for_verification(
        &self,
        runtimes: &[String],
        context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<crate::usage::VerificationUsageResult, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Usage)?.collect_for_verification(runtimes, context)
    }
    fn quota_before_turn(
        &self,
        project_id: &str,
        actor: &str,
        pool: &wefton_contracts::model_ids::SeatPool,
        ignore_quota: bool,
        now: std::time::SystemTime,
    ) -> Result<Option<crate::usage::QuotaHold>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Usage)?.quota_before_turn(project_id, actor, pool, ignore_quota, now)
    }
    fn quota_peek(
        &self,
        project_id: &str,
        agent_id: Option<&str>,
        pool: &wefton_contracts::model_ids::SeatPool,
        now: std::time::SystemTime,
    ) -> Result<Option<crate::usage::QuotaHold>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Usage)?.quota_peek(project_id, agent_id, pool, now)
    }
    fn fresh_quota_exhausted(
        &self,
        project_id: &str,
        agent_id: Option<&str>,
        pool: &wefton_contracts::model_ids::SeatPool,
        ended_turn: Option<&str>,
        now: std::time::SystemTime,
    ) -> Result<Option<crate::usage::QuotaHold>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Usage)?.fresh_quota_exhausted(project_id, agent_id, pool, ended_turn, now)
    }
    fn extra_plan_headroom(
        &self,
        project_id: &str,
        agent_id: Option<&str>,
        pool: &wefton_contracts::model_ids::SeatPool,
        refresh: bool,
        now: std::time::SystemTime,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Usage)?.extra_plan_headroom(project_id, agent_id, pool, refresh, now)
    }
    forward! {
    via Usage {
    fn budget_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn usage_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    }
    }

    fn admit_turn(
        &self,
        request: &crate::usage::TurnReservationRequest,
        actor: &str,
        pool: &wefton_contracts::model_ids::SeatPool,
        ignore_quota: bool,
        token: &crate::usage::AdmissionToken,
        lock: &wefton_state_ports::store::project_lock::ProjectLock,
    ) -> Result<crate::usage::PreTurnAdmission, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Usage)?.admit_turn(request, actor, pool, ignore_quota, token, lock)
    }
    #[allow(clippy::too_many_arguments)]
    fn prepare_turn_usage(
        &self,
        project_id: &str,
        turn: Option<&wefton_contracts::usage_records::UsageTurn>,
        pool: &wefton_contracts::model_ids::SeatPool,
        ignore_quota: bool,
        timeout_ms: Option<u64>,
        now: std::time::SystemTime,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Usage)?.prepare_turn_usage(
            project_id,
            turn,
            pool,
            ignore_quota,
            timeout_ms,
            now,
        )
    }
    fn refund_start_failure(
        &self,
        request: &crate::usage::TurnReservationRequest,
        reservation_id: &str,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Usage)?.refund_start_failure(request, reservation_id)
    }
}
impl crate::models::ModelService for ServiceHandles {
    fn fresh_runtime_catalog(&self, runtime: &str) -> Option<crate::models::FreshRuntimeCatalog> {
        let owner = || -> Result<_, wefton_foundation::core_error::WeftonError> {
            Ok(slot_get!(self, Models)?.fresh_runtime_catalog(runtime))
        };
        owner().ok().flatten()
    }
    fn catalog(
        &self,
    ) -> Result<Vec<crate::models::CatalogEntry>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Models)?.catalog()
    }
    fn seat_model_catalog(
        &self,
        runtime: &str,
    ) -> Result<crate::models::SeatModelCatalog, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Models)?.seat_model_catalog(runtime)
    }
    fn catalog_is_old(&self) -> bool {
        let old = || -> Result<bool, wefton_foundation::core_error::WeftonError> {
            Ok(slot_get!(self, Models)?.catalog_is_old())
        };
        old().unwrap_or(false)
    }
    fn stored_spawn_catalog(
        &self,
    ) -> Result<Vec<crate::models::SpawnCatalogEntry>, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Models)?.stored_spawn_catalog()
    }
    fn spawn_model_policy(
        &self,
    ) -> Result<crate::models::SpawnModelPolicy, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Models)?.spawn_model_policy()
    }
    fn provider_identity(
        &self,
        provider_id: &str,
    ) -> Result<crate::models::CatalogEntry, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Models)?.provider_identity(provider_id)
    }
    fn route(
        &self,
        model_id: &str,
    ) -> Result<crate::models::RoutePolicy, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Models)?.route(model_id)
    }
    fn cost_policy(
        &self,
    ) -> Result<crate::models::CostPolicy, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Models)?.cost_policy()
    }
    fn sync(
        &self,
        request: &crate::models::SyncRequest,
    ) -> Result<crate::models::ModelSyncSummary, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Models)?.sync(request)
    }
    fn sync_scheduled(
        &self,
        project_id: &str,
    ) -> Result<crate::models::ModelSyncSummary, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Models)?.sync_scheduled(project_id)
    }
    fn sync_updated_runtime(
        &self,
        runtime: &crate::plugins::ManifestEntry,
    ) -> Result<crate::models::ModelSyncSummary, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Models)?.sync_updated_runtime(runtime)
    }
    fn preview_sync(
        &self,
        project_id: Option<&str>,
        actor: &str,
        dry_run: bool,
    ) -> Result<crate::models::ModelSyncReport, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Models)?.preview_sync(project_id, actor, dry_run)
    }
    fn model_policy(
        &self,
        _project_id: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Models)?.model_policy(_project_id)
    }
}
impl crate::plugins::PluginService for ServiceHandles {
    fn manifest_inventory(
        &self,
    ) -> Result<Vec<crate::plugins::ManifestEntry>, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Plugins)?.manifest_inventory()
    }
    fn approve(
        &self,
        plugin_id: &str,
    ) -> Result<crate::plugins::ManifestEntry, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Plugins)?.approve(plugin_id)
    }
    fn probe(
        &self,
        plugin_id: &str,
    ) -> Result<crate::plugins::ProbeReport, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Plugins)?.probe(plugin_id)
    }
}
impl crate::images::ImageService for ServiceHandles {
    fn verify_candidate(
        &self,
        candidate_id: &str,
    ) -> Result<crate::images::CandidateVerification, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Images)?.verify_candidate(candidate_id)
    }
    fn project_environment(
        &self,
        project_id: &str,
    ) -> Result<crate::images::ProjectEnvironment, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Images)?.project_environment(project_id)
    }
}
impl crate::isolation::IsolationService for ServiceHandles {
    fn authorize_launch(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> Result<crate::isolation::AuthorizedLaunch, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Isolation)?.authorize_launch(request)
    }
    fn authorize_launch_retained(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
        owner: &dyn crate::isolation::RetainedLaunchOwner,
    ) -> Result<crate::isolation::AuthorizedLaunch, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Isolation)?.authorize_launch_retained(request, owner)
    }
    fn prepare_mount(
        &self,
        plan: &crate::isolation::MountPlan,
    ) -> Result<crate::isolation::MountPlan, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Isolation)?.prepare_mount(plan)
    }
    forward! {
    via Isolation {
    fn credential_context(
        &self,
        project_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::UsageLaunchContext,
        wefton_foundation::core_error::WeftonError,
    >;
    fn launch_context(
        &self,
        project_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::UsageLaunchContext,
        wefton_foundation::core_error::WeftonError,
    >;
    }
    }
    fn egress_plan(
        &self,
        project_id: &str,
    ) -> Result<crate::isolation::EgressPlan, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Isolation)?.egress_plan(project_id)
    }
}
impl crate::signin::SigninService for ServiceHandles {
    fn plan_login(
        &self,
        runtime_id: &str,
    ) -> Result<crate::signin::LoginPlan, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Signin)?.plan_login(runtime_id)
    }
    fn login_status(
        &self,
        runtime_id: &str,
    ) -> Result<crate::signin::LoginStatus, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Signin)?.login_status(runtime_id)
    }
    fn credential_reference(
        &self,
        runtime_id: &str,
    ) -> Result<crate::signin::CredentialReference, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Signin)?.credential_reference(runtime_id)
    }
    fn earlier_login_store(
        &self,
        _runtime_id: &str,
    ) -> Result<Option<crate::signin::LoginStoreRecord>, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Signin)?.earlier_login_store(_runtime_id)
    }
}
impl crate::lifecycle::LifecycleService for ServiceHandles {
    fn stop_intent_revision(
        &self,
        scope: &wefton_contracts::platform_records::PlatformScope,
    ) -> Result<u64, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Lifecycle)?.stop_intent_revision(scope)
    }
    fn deregister_tree(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Lifecycle)?.deregister_tree(tree)
    }
    fn list_registered_trees(
        &self,
        scope: &wefton_contracts::platform_records::PlatformScope,
    ) -> Result<
        Vec<wefton_contracts::platform_tree_records::ProcessTreeIdentity>,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Lifecycle)?.list_registered_trees(scope)
    }
    fn current_claim_epoch(
        &self,
        scope: &wefton_contracts::platform_records::PlatformScope,
        resource_identity: &str,
    ) -> Result<u64, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Lifecycle)?.current_claim_epoch(scope, resource_identity)
    }
    fn persist_stop_intent(
        &self,
        scope: &wefton_contracts::platform_records::PlatformScope,
        reason: &str,
    ) -> Result<u64, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Lifecycle)?.persist_stop_intent(scope, reason)
    }
    fn resume_intent(
        &self,
        scope: &wefton_contracts::platform_records::PlatformScope,
    ) -> Result<u64, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Lifecycle)?.resume_intent(scope)
    }
    fn quiesce(
        &self,
        event: &wefton_contracts::platform_recovery_records::LifecycleEvent,
    ) -> Result<
        (
            wefton_contracts::platform_recovery_records::RecoveryFlushResult,
            Vec<wefton_contracts::platform_tree_records::TreeCloseResult>,
        ),
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Lifecycle)?.quiesce(event)
    }
    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    fn resolve_native_owner_refs(
        &self,
        scope: &wefton_contracts::platform_records::PlatformScope,
        runtime_id: &str,
        install_ids: &[String],
        work_identity_refs: &[String],
        tree_identity_refs: &[String],
        claim: Option<&wefton_contracts::platform_tree_records::LifecycleClaim>,
        deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<
        Option<(
            Vec<wefton_contracts::platform_tree_records::WorkIdentity>,
            Vec<wefton_contracts::platform_tree_records::ProcessTreeIdentity>,
        )>,
        wefton_foundation::core_error::WeftonError,
    > {
        compose_lifecycle::resolve_native_owner_refs(
            self,
            scope,
            runtime_id,
            install_ids,
            work_identity_refs,
            tree_identity_refs,
            claim,
            deadline,
        )
    }
    forward! {
    via Lifecycle {
    fn register_tree(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeRegistrationResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn liveness(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeLivenessResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn close(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    >;
    }
    }
    fn acquire_claim(
        &self,
        request: &crate::lifecycle::LifecycleClaimAcquireRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::LifecycleClaimResult,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Lifecycle)?.acquire_claim(request)
    }
    fn release_claim(
        &self,
        request: &crate::lifecycle::LifecycleClaimReleaseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::LifecycleClaimResult,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Lifecycle)?.release_claim(request)
    }
}
impl crate::messages::MessageRecovery for ServiceHandles {
    forward! {
    via MessageRecovery {
    fn flush_journal(
        &self,
        request: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RecoveryFlushResult,
        wefton_foundation::core_error::WeftonError,
    >;
    }
    }
    fn settle_message(
        &self,
        task_id: &str,
    ) -> Result<crate::messages::SettlementResult, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, MessageRecovery)?.settle_message(task_id)
    }
    fn stage_reply(
        &self,
        reply: &crate::messages::ReplySettlement,
    ) -> Result<crate::messages::SettlementResult, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, MessageRecovery)?.stage_reply(reply)
    }
    fn stage_reply_read_failures(
        &self,
        reply: &crate::messages::ReplySettlement,
        failures: &[&str],
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        slot_get!(self, MessageRecovery)?.stage_reply_read_failures(reply, failures)
    }
    fn stage_reply_with_text(
        &self,
        reply: &crate::messages::ReplySettlement,
        whole_reply: &str,
    ) -> Result<crate::messages::SettlementResult, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, MessageRecovery)?.stage_reply_with_text(reply, whole_reply)
    }
    fn settle_reply(
        &self,
        reply: &crate::messages::ReplySettlement,
    ) -> Result<crate::messages::SettlementResult, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, MessageRecovery)?.settle_reply(reply)
    }
    fn reconcile_work(
        &self,
        request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
    ) -> Result<
        Vec<wefton_contracts::platform_recovery_records::RecoveryItem>,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, MessageRecovery)?.reconcile_work(request)
    }
}
impl crate::recovery::RecoveryService for ServiceHandles {
    forward! {
    via Recovery {
    fn flush(
        &self,
        request: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RecoveryFlushResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn reconcile(
        &self,
        request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RecoveryReconcileResult,
        wefton_foundation::core_error::WeftonError,
    >;
    }
    }
}
impl crate::setup::SetupService for ServiceHandles {
    fn confirmed_setup(
        &self,
    ) -> Result<crate::setup::SetupChoice, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Setup)?.confirmed_setup()
    }
    fn startup_choices(
        &self,
    ) -> Result<Vec<crate::setup::SetupChoice>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Setup)?.startup_choices()
    }
    fn installation_records(
        &self,
    ) -> Result<Vec<crate::setup::InstallationRecord>, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Setup)?.installation_records()
    }
    fn registration_inventory(
        &self,
    ) -> Result<
        Vec<wefton_contracts::platform_recovery_records::RegistrationInventoryRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Setup)?.registration_inventory()
    }
    fn plan(
        &self,
        request: &crate::setup::RegistrationPlanRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Setup)?.plan(request)
    }
    fn apply(
        &self,
        request: &crate::setup::RegistrationApplyRequest,
        claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Setup)?.apply(request, claim)
    }
    fn disable(
        &self,
        request: &crate::setup::RegistrationDisableRequest,
        claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Setup)?.disable(request, claim)
    }
    fn remove(
        &self,
        request: &crate::setup::RegistrationRemoveRequest,
        claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Setup)?.remove(request, claim)
    }
    fn read_setup_sandbox(
        &self,
        _data_dir: Option<&std::path::Path>,
        _cwd: &std::path::Path,
        _explicit: Option<&str>,
    ) -> Result<
        Option<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Setup)?.read_setup_sandbox(_data_dir, _cwd, _explicit)
    }
}
impl crate::policy::PolicyService for ServiceHandles {
    fn approval(
        &self,
        action: &str,
    ) -> Result<crate::policy::ApprovalDecision, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Policy)?.approval(action)
    }
    fn guard(
        &self,
        action: &str,
    ) -> Result<crate::policy::GuardDecision, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Policy)?.guard(action)
    }
    fn presets(
        &self,
    ) -> Result<Vec<crate::policy::PolicyPreset>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Policy)?.presets()
    }
    fn call_policy(
        &self,
        preset_id: &str,
    ) -> Result<crate::policy::PolicyPreset, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Policy)?.call_policy(preset_id)
    }
    fn request_approval(
        &self,
        _project_id: &str,
        _actor: &str,
        _action: &str,
        _scope: Option<&str>,
        _rationale: &str,
        _expires_in_ms: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Policy)?.request_approval(
            _project_id,
            _actor,
            _action,
            _scope,
            _rationale,
            _expires_in_ms,
        )
    }
    fn list_approvals(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Policy)?.list_approvals(_project_id)
    }
    fn decide_approval(
        &self,
        _approval_id: &str,
        _principal: &str,
        _decision: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Policy)?.decide_approval(_approval_id, _principal, _decision)
    }
    fn effective_project_limits(
        &self,
        project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Policy)?.effective_project_limits(project_id)
    }
}
impl crate::updates::UpdateService for ServiceHandles {
    forward! {
    via Updates {
    fn select_version(
        &self,
        runtime_id: &str,
    ) -> Result<
        wefton_contracts::platform_policy_records::VersionSelectionResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn lease(
        &self,
        request: &wefton_contracts::platform_policy_records::LeaseRequest,
    ) -> Result<
        wefton_contracts::platform_policy_records::LeaseResult,
        wefton_foundation::core_error::WeftonError,
    >;
    }
    }
    fn stage(
        &self,
        version: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
    ) -> Result<crate::updates::StagedVersion, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Updates)?.stage(version)
    }

    fn lease_for_launch(
        &self,
        request: &wefton_contracts::platform_policy_records::LeaseRequest,
        commit: &mut dyn crate::updates::NativeLaunchCommit,
    ) -> Result<
        wefton_contracts::platform_policy_records::LeaseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        compose_updates::lease_for_launch(self, request, commit)
    }
}
impl crate::isolation::LaunchAuthorization for ServiceHandles {
    forward! {
    via Authorization {
    fn authorize(
        &self,
        policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
    ) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn authorize_recovery(
        &self,
        request: &wefton_contracts::platform_policy_records::RecoveryPolicyRequest,
    ) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        wefton_foundation::core_error::WeftonError,
    >;
    }
    }
    fn authorize_scoped(
        &self,
        policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
        scope: &wefton_contracts::launch_scope::LaunchScope,
    ) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Authorization)?.authorize_scoped(policy, scope)
    }
    fn authorize_retained(
        &self,
        policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
        scope: &wefton_contracts::launch_scope::LaunchScope,
        owner: &dyn crate::isolation::RetainedLaunchOwner,
        deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Authorization)?.authorize_retained(policy, scope, owner, deadline)
    }
}
impl crate::skills::EncodingService for ServiceHandles {
    fn encode(
        &self,
        input: &crate::skills::EphemeralText,
        recipe: &crate::skills::ModelRecipe,
        context: &crate::skills::SkillCallContext,
    ) -> Result<crate::skills::EncodedVector, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Encoding)?.encode(input, recipe, context)
    }
}
impl crate::usage_reading::TokenSource for ServiceHandles {
    forward! {
    via Tokens {
    fn snapshot(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::TokenSnapshot,
        wefton_foundation::core_error::WeftonError,
    >;
    }
    }
}
impl crate::lifecycle_events::LifecycleClocks for ServiceHandles {
    fn start_clock(
        &self,
        operation_id: &str,
        scope: &wefton_contracts::platform_records::PlatformScope,
        owner_epoch: u64,
        phase: &str,
        budget_ms: u64,
    ) -> Result<
        wefton_contracts::platform_policy_records::OperationClock,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, LifecycleClocks)?.start_clock(
            operation_id,
            scope,
            owner_epoch,
            phase,
            budget_ms,
        )
    }
    forward! {
    via LifecycleClocks {
    fn clock(
        &self,
        operation_id: &str,
    ) -> Result<
        wefton_contracts::platform_policy_records::OperationClock,
        wefton_foundation::core_error::WeftonError,
    >;
    fn reconcile_clock(
        &self,
        clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    >;
    }
    }
}

#[cfg(test)]
mod graph_completion_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    #[test]
    fn g_completion_busy() {
        let cases = [false, true];
        assert!(cases.len() == 2, "success and failure publication");
        for fail in cases {
            let mut graph = service_graph(1).expect("test graph");
            let h = service_handles(&graph);
            let deadline = wefton_contracts::platform_records::PlatformDeadline {
                operation_id: "test-op".to_string(),
                phase: "test".to_string(),
                remaining_ms: 17,
                absolute_not_after_utc: None,
                clock_evidence: wefton_contracts::platform_records::ClockEvidence::Verified,
            };
            let (start_tx, start_rx) = mpsc::channel();
            let (held_tx, held_rx) = mpsc::channel();
            let (leave_tx, leave_rx) = mpsc::channel();
            let held_rx = Mutex::new(held_rx);
            let calls = Arc::new(AtomicUsize::new(0));
            let count = calls.clone();
            let expected = graph_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                "test cleanup failure",
                "test_cleanup_failure",
            );
            let injected = expected.clone();
            let weak_state = Arc::downgrade(&graph._state);
            let action = ServiceCleanup {
                phase: ServiceCleanupPhase::Trees,
                close: Arc::new(move |_| {
                    let state = weak_state.upgrade().expect("retained test root");
                    let gate = state._effect_gate.try_lock();
                    assert!(gate.is_ok(), "cleanup runs outside effect gate");
                    drop(gate);
                    let registry = state._registry.try_lock();
                    assert!(registry.is_ok(), "cleanup runs outside registry");
                    drop(registry);
                    if count.fetch_add(1, Ordering::SeqCst) == 0 {
                        start_tx.send(()).expect("start registry holder");
                        held_rx
                            .lock()
                            .expect("test receiver")
                            .recv()
                            .expect("holder ready");
                        if fail {
                            return Err(injected.clone());
                        }
                    }
                    Ok(())
                }),
            };
            let receipt = register_service_cleanup(&h, &action).expect("test reservation");
            let state = graph._state.clone();
            let holder = std::thread::spawn(move || {
                start_rx.recv().expect("callback entered");
                let _lock = state
                    ._registry
                    .try_lock()
                    .expect("callback released registry");
                held_tx.send(()).expect("registry held");
                leave_rx.recv().expect("release registry");
            });
            let result = close_service_cleanup(&receipt, &deadline);
            if fail {
                assert!(
                    result.err() == Some(expected.clone()),
                    "original failure beats contention"
                );
            } else {
                let busy = graph_error(
                    wefton_foundation::core_error::ErrorCode::Conflict,
                    "service graph registry is busy",
                    "service_graph_busy",
                );
                assert!(
                    result.err() == Some(busy),
                    "completion retained across busy collection"
                );
            }
            leave_tx.send(()).expect("release holder");
            holder.join().expect("registry holder thread");
            if fail {
                assert!(
                    close_service_graph(&mut graph, &deadline).err() == Some(expected),
                    "initial fence sees the published local failure"
                );
                assert!(
                    calls.load(Ordering::SeqCst) == 1,
                    "no invisible local retry"
                );
            }
            let retried = if fail {
                close_service_graph(&mut graph, &deadline)
            } else {
                close_service_cleanup(&receipt, &deadline)
            };
            assert!(retried.is_ok(), "collect or retry");
            let wanted = if fail { 2 } else { 1 };
            assert!(
                calls.load(Ordering::SeqCst) == wanted,
                "completed success is never rerun"
            );
            assert!(
                Arc::strong_count(&action.close) == 1,
                "controller released after collection"
            );
            assert!(
                close_service_graph(&mut graph, &deadline).is_ok(),
                "close completes"
            );
        }
    }
}
