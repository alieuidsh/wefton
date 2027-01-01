mod actor;
mod command_flags;
mod construct;
mod dispatch_apply;
mod dispatch_evidence;
mod flag_syntax;
pub mod fresh_worktree;
pub mod host_admission;
mod host_agent_lock;
mod host_budget;
pub mod host_context;
#[allow(dead_code)]
mod host_launch;
#[allow(dead_code)]
mod host_launch_inputs;
mod host_launch_runtime;
pub(crate) use host_launch_runtime::updated_at;
mod host_message;
mod host_poll;
mod host_resolution;
mod host_retained;
mod host_run_reads;
pub mod host_run_record;
mod host_runtime_holds;
mod host_stop;
mod host_turn;
mod host_turn_fence;
mod kept_answer;
pub mod restart;
pub use host_retained::{
    SessionCancelToken, SessionFenceGuard, SessionPreparedMuse, SessionStartGuards,
};
pub(crate) use host_runtime_holds::with_ledger_details;
pub use host_runtime_holds::{RATE_LIMIT_BACKOFF_MAX_MINUTES_DEFAULT, rate_limit_backoff_minutes};
pub use host_turn_fence::set_lock_lost_retry_interval_for_test;
mod index_notice;
pub mod l1_staging;
#[allow(dead_code)]
pub mod launch_commit;
mod launch_commit_batch;
#[cfg(not(windows))]
mod launch_preflight;
mod model_check;
mod model_retirement;
mod muse_session;
mod pack_lists;
mod prelaunch_replay;
mod prompt_file;
pub mod prompt_prefix;
pub mod research_report;
mod review_settlement;
pub mod review_turn;
mod role_pack;
mod run_authority;
pub mod seat_roster;
mod seat_start;
mod seats_plan;
mod session_skills;
pub use run_authority::session_run_verifier;
mod resource_turn;
pub mod retry_brief;
mod run_context;
mod running_host;
#[doc(hidden)]
pub use running_host::issue_assignment;
mod runtime_binding;
mod stall_dispatch;
pub mod steer;
mod terminal_notice;

/// Whose repository a session git call in `folder` runs for: the seat plus the
/// project record it verifies against, read from the machine-wide projects row.
// gitrepo-reviewed: seat_repo_for
pub(crate) fn seat_repo_for(
    coordinator: &SessionCoordinator,
    project_id: &str,
    folder: &std::path::Path,
) -> wefton_foundation::git_repo::GitRepo {
    let row = coordinator
        ._store
        .store()
        .get("projects", project_id)
        .ok()
        .flatten();
    let repo = row.as_ref().and_then(|row| match row.fields.get("repo") {
        Some(wefton_foundation::core_error::JsonValue::String(repo))
            if std::path::Path::new(repo).is_absolute() =>
        {
            Some(repo.clone())
        }
        _ => None,
    });
    let verified = row
        .as_ref()
        .and_then(|row| wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields));
    match repo {
        Some(repo) => {
            let path = std::path::Path::new(&repo);
            let whose =
                wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(folder, verified, path);
            match row.as_ref() {
                Some(row) => wefton_messages::task_lifecycle::with_project_repair(
                    whose,
                    coordinator._store.store(),
                    row,
                    path,
                ),
                None => whose,
            }
        }
        None => wefton_foundation::git_repo::GitRepo::wefton_made(),
    }
}
pub mod transport_map;
#[allow(dead_code)]
mod turn_context;
#[allow(dead_code)]
mod turn_invocation;
mod turn_limit;
mod turn_signs;
pub(crate) use turn_invocation::admit_without_session;
mod verdict_intake;
pub use verdict_intake::recover_review_rotations;
#[cfg(any(test, all(windows, target_arch = "x86_64")))]
mod windows_standalone;
mod work_origin;
#[cfg(all(windows, target_arch = "x86_64"))]
pub use windows_standalone::windows_terminal;

use command_flags::{parse_run_flags, parse_stop_flags};
use std::collections::BTreeMap;
use std::time::Duration;

use wefton_contracts::proto_vocab::ContextPolicy;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRunOptions {
    pub agent: String,
    pub project: Option<String>,
    pub write: bool,
    pub actor: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub poll_ms: Option<u64>,
    pub max_hops: Option<u64>,
    pub idle_exit_ms: Option<u64>,
    pub instructions: Option<std::path::PathBuf>,
    pub no_instructions: bool,
    pub once: bool,
    pub fresh: bool,
    pub context: Option<wefton_contracts::proto_vocab::ContextPolicy>,
    pub ignore_quota: bool,
    pub run_id: Option<String>,
    pub data_dir: Option<std::path::PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionStopOptions {
    pub agent: String,
    pub actor: String,
    pub project: Option<String>,
    pub grace: Option<std::time::Duration>,
    pub force_unconfirmed: bool,
    pub data_dir: Option<std::path::PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedSessionCommand {
    Run(crate::session_command::SessionRunOptions),
    Stop(crate::session_command::SessionStopOptions),
}

/// Turn-time file guard, injected by the app layer: `protected(root,
/// rel)` is true when the brief-named file `rel` under the worktree
/// `root` must stay out of role packs (the sandbox red list or a
/// secret name). Sessions cannot compile the list itself —
/// orchestration must not depend on the exclusion engine's adapter
/// layer — so the host supplies it.
pub type BriefGuard = std::sync::Arc<dyn Fn(&std::path::Path, &str) -> bool + Send + Sync>;

#[derive(Clone)]
pub struct SessionCoordinator {
    stall_zero: bool,
    resource_ports: wefton_execution_ports::resource_grant::ResourcePorts,
    _store: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _data_dir: std::path::PathBuf,
    _resources: std::sync::Arc<dyn Fn() -> String + Send + Sync>,
    _held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    _platform_scope: wefton_contracts::platform_records::PlatformScope,
    _running_hosts: std::sync::Arc<std::sync::Mutex<running_host::Registry>>,
    intent_started: std::sync::Arc<
        std::sync::Mutex<std::collections::BTreeMap<String, std::collections::BTreeSet<String>>>,
    >,
    pending_read_notices: std::sync::Arc<std::sync::Mutex<std::collections::BTreeSet<String>>>,
    intent_cursor: std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, String>>>,
    _transports: Vec<std::sync::Arc<dyn wefton_execution_ports::transport::TransportPort>>,
    _retained_backend: Option<
        std::sync::Arc<dyn wefton_execution_ports::isolation_backend::RetainedBackendFactory>,
    >,
    _retained_planner: Option<std::sync::Arc<dyn crate::retained_plan::RetainedLaunchPlanner>>,
    _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    _git_run: std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>,
    _child_env: wefton_contracts::child_env::ChildEnvironment,
    _runner_host: std::sync::Arc<dyn wefton_execution_ports::runner_host::RunnerHostPort>,
    _skill_folders: Option<std::sync::Arc<dyn wefton_skills::SkillFolders>>,
    _brief_guard: Option<BriefGuard>,
    _l1_staging: Option<l1_staging::L1StagingHook>,
    _l1_prompt_override: Option<l1_staging::L1PromptResolver>,
    _mod_store: Option<std::sync::Arc<dyn wefton_state_ports::mod_store::ModStorePort>>,
    _lifecycle: std::sync::Arc<dyn wefton_feature_ports::lifecycle::LifecycleService>,
    _lifecycle_clocks: std::sync::Arc<dyn wefton_feature_ports::lifecycle_events::LifecycleClocks>,
    _messages: std::sync::Arc<dyn wefton_feature_ports::messages::MessageRecovery>,
    _services: std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    native_standalone: bool,
}

impl std::fmt::Debug for SessionCoordinator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionCoordinator").finish_non_exhaustive()
    }
}

impl PartialEq for SessionCoordinator {
    fn eq(&self, other: &Self) -> bool {
        self.native_standalone == other.native_standalone
            && std::sync::Arc::ptr_eq(&self._store, &other._store)
            && self._data_dir == other._data_dir
            && std::sync::Arc::ptr_eq(&self._held, &other._held)
            && std::sync::Arc::ptr_eq(&self._clock, &other._clock)
            && self._platform_scope == other._platform_scope
            && std::sync::Arc::ptr_eq(&self._running_hosts, &other._running_hosts)
            && match (&self._retained_backend, &other._retained_backend) {
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && match (&self._retained_planner, &other._retained_planner) {
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && std::sync::Arc::ptr_eq(&self._process, &other._process)
            && self._transports.len() == other._transports.len()
            && self
                ._transports
                .iter()
                .zip(&other._transports)
                .all(|(a, b)| std::sync::Arc::ptr_eq(a, b))
            && std::sync::Arc::ptr_eq(&self._runner_host, &other._runner_host)
            && match (&self._skill_folders, &other._skill_folders) {
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && match (&self._brief_guard, &other._brief_guard) {
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && match (&self._l1_staging, &other._l1_staging) {
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && match (&self._l1_prompt_override, &other._l1_prompt_override) {
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && match (&self._mod_store, &other._mod_store) {
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && std::sync::Arc::ptr_eq(&self._lifecycle, &other._lifecycle)
            && std::sync::Arc::ptr_eq(&self._lifecycle_clocks, &other._lifecycle_clocks)
            && std::sync::Arc::ptr_eq(&self._messages, &other._messages)
            && std::sync::Arc::ptr_eq(&self._services, &other._services)
    }
}

impl Eq for SessionCoordinator {}

fn turn_context_error(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: "Turn context is unavailable / 回合情境無法使用".into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

fn turn_owner_error(mut error: WeftonError, reason: &str) -> WeftonError {
    if !matches!(error.details.get("reason"), Some(JsonValue::String(value)) if !value.is_empty()) {
        error
            .details
            .insert("reason".into(), JsonValue::String(reason.into()));
    }
    error
}

fn validate_agent_turn<'a>(
    agent_id: &str,
    turn_id: &str,
    message_id: &str,
    value: &'a JsonValue,
) -> Result<(&'a str, &'a str), WeftonError> {
    let JsonValue::Object(agent) = value else {
        return Err(turn_context_error(
            ErrorCode::IntegrityFailure,
            "turn_agent_record_invalid",
        ));
    };
    let text = |field: &str| match agent.get(field) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.as_str()),
        _ => None,
    };
    if text("id") != Some(agent_id) {
        return Err(turn_context_error(
            ErrorCode::IntegrityFailure,
            "turn_agent_identity_mismatch",
        ));
    }
    let project = text("projectId")
        .ok_or_else(|| turn_context_error(ErrorCode::IntegrityFailure, "turn_project_missing"))?;
    let runtime = text("runtimePluginId")
        .ok_or_else(|| turn_context_error(ErrorCode::IntegrityFailure, "turn_runtime_missing"))?;
    let Some(JsonValue::Object(current)) = agent.get("currentTurn") else {
        return Err(turn_context_error(
            ErrorCode::Unsupported,
            "turn_agent_current_unavailable",
        ));
    };
    if current.get("turnId") != Some(&JsonValue::String(turn_id.into()))
        || current.get("messageId") != Some(&JsonValue::String(message_id.into()))
    {
        return Err(turn_context_error(
            ErrorCode::IntegrityFailure,
            "turn_agent_current_mismatch",
        ));
    }
    Ok((project, runtime))
}

fn resolve_turn_context(
    coordinator: &SessionCoordinator,
    request: &wefton_contracts::turn_contract::TurnRequest,
    work_session: &str,
    owner: &run_context::RunContext,
) -> Result<(), WeftonError> {
    use wefton_feature_ports::agents::AgentService;
    use wefton_feature_ports::projects::ProjectService;
    if request.turn_id.is_empty() || request.message_id.is_empty() {
        return Err(turn_context_error(
            ErrorCode::InvalidInput,
            "turn_request_identity_missing",
        ));
    }
    let agent_id = owner.agent_id.clone();
    let agent = coordinator
        ._services
        .get_agent(&agent_id)
        .map_err(|error| turn_owner_error(error, "turn_agent_owner_unavailable"))?;
    let (project, runtime) =
        validate_agent_turn(&agent_id, &request.turn_id, &request.message_id, &agent)?;
    if coordinator
        ._services
        .get_project(project)
        .map_err(|error| turn_owner_error(error, "turn_project_owner_unavailable"))?
        .id
        != project
    {
        return Err(turn_context_error(
            ErrorCode::IntegrityFailure,
            "turn_project_identity_mismatch",
        ));
    }
    let bindings = coordinator
        ._services
        .bindings(project)
        .map_err(|error| turn_owner_error(error, "turn_binding_owner_unavailable"))?;
    let mut matches = bindings
        .iter()
        .filter(|binding| binding.agent_id.as_deref() == Some(agent_id.as_str()));
    let binding = matches
        .next()
        .ok_or_else(|| turn_context_error(ErrorCode::Unsupported, "turn_binding_unavailable"))?;
    if matches.next().is_some()
        || binding.project_id != project
        || binding.runtime_or_route_id != runtime
        || !binding.configured
    {
        return Err(turn_context_error(
            ErrorCode::IntegrityFailure,
            "turn_binding_mismatch",
        ));
    }
    if owner.project_id != project || owner.runtime_plugin_id != runtime {
        return Err(turn_context_error(
            ErrorCode::IntegrityFailure,
            "turn_binding_mismatch",
        ));
    }
    let store = coordinator._store.project_store(project)?;
    if runtime_binding::read(store, project, work_session)? != request.runtime_session_id {
        return Err(turn_context_error(
            ErrorCode::Conflict,
            "session_binding_mismatch",
        ));
    }
    let attempt = turn_context::load_attempt(
        store,
        project,
        work_session,
        &request.turn_id,
        &request.message_id,
        &agent_id,
        runtime,
    )?;
    dispatch_evidence::require_not_sent(store, work_session, &request.turn_id, attempt)?;
    Ok(())
}

fn usage_error(message: &str, reason: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_error(
        ErrorCode::InvalidInput,
        message,
        &details,
        &held_value_registry(),
    )
}

fn coordinator_pending() -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("coordinator_state_pending".to_string()),
    );
    wefton_error(
        ErrorCode::Unsupported,
        "session coordinator state is not wired yet (reason: coordinator_state_pending)",
        &details,
        &held_value_registry(),
    )
}

pub fn refund_proven_not_sent(
    turn_id: &str,
    reservation: &wefton_feature_ports::usage::TurnReservationRequest,
    reservation_id: &str,
    error: &WeftonError,
    refund: impl FnOnce(
        &wefton_feature_ports::usage::TurnReservationRequest,
        &str,
    ) -> Result<bool, WeftonError>,
) -> Result<bool, WeftonError> {
    if turn_id.is_empty() || reservation_id.is_empty() {
        return Err(usage_error(
            "turn and reservation identity are required",
            "turn_reservation_identity_invalid",
        ));
    }
    let proof = matches!(error.details.get("send_state"), Some(JsonValue::String(state)) if state == "not_sent")
        && match error.details.get("attempt") {
            None => true,
            Some(JsonValue::String(attempt)) => attempt == turn_id,
            Some(_) => false,
        };
    if !proof {
        return Ok(false);
    }
    refund(reservation, reservation_id)
}

fn validate_host_request(
    request: &wefton_feature_ports::sessions::SessionHostRequest,
) -> Result<(), WeftonError> {
    if request.agent.is_empty() {
        return Err(usage_error(
            "session run needs --agent <agentId>",
            "missing_agent",
        ));
    }
    if request
        .actor
        .as_deref()
        .is_some_and(|actor| !flag_syntax::actor_valid(actor))
    {
        return Err(usage_error(
            "--actor must be human:<name> or agent:<id>",
            "actor_invalid",
        ));
    }
    if request.run_id.as_deref().is_some_and(str::is_empty) {
        return Err(usage_error("run ID must not be empty", "run_id_invalid"));
    }
    if request.instructions.is_some() && request.no_instructions {
        return Err(usage_error(
            "session run takes --instructions or --no-instructions, not both",
            "instructions_flags_conflict",
        ));
    }
    Ok(())
}

fn session_run_scope(
    identity: &host_resolution::HostIdentity,
    run_id: &str,
) -> wefton_feature_ports::intake::EffectScope {
    wefton_feature_ports::intake::EffectScope {
        project_id: Some(identity.project_id.clone()),
        task_id: None,
        workspace_root: None,
        workspace_identity: None,
        resource: Some(identity.agent_id.clone()),
        runtime_id: Some(identity.runtime_plugin_id.clone()),
        plugin_id: None,
        run_id: Some(run_id.to_owned()),
    }
}

fn run_host_until_launch<T, Prepared>(
    request: &wefton_feature_ports::sessions::SessionHostRequest,
    resolve: impl FnOnce() -> Result<host_resolution::HostIdentity, WeftonError>,
    authorize: impl FnOnce(
        &str,
        &str,
        &wefton_feature_ports::intake::EffectScope,
    ) -> Result<wefton_feature_ports::intake::EffectEvidence, WeftonError>,
    prepare: impl FnOnce(&host_resolution::HostIdentity) -> Result<Prepared, WeftonError>,
    continue_host: impl FnOnce(
        Prepared,
        &host_resolution::HostIdentity,
        &wefton_feature_ports::intake::EffectEvidence,
        &wefton_feature_ports::intake::EffectScope,
    ) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    validate_host_request(request)?;
    let identity = resolve()?;
    let action = wefton_policy_rules::rbac::SESSION_RUN_ACTION;
    let run_id = match &request.run_id {
        Some(run_id) => run_id.clone(),
        None => host_admission::new_id("run")?,
    };
    let scope = session_run_scope(&identity, &run_id);
    let caller = request
        .actor
        .as_deref()
        .ok_or_else(|| turn_context_error(ErrorCode::Forbidden, "turn_actor_unavailable"))?;
    let evidence = authorize(caller, action, &scope)?;
    if evidence.principal != caller
        || evidence.operation != action
        || evidence.scope != scope
        || evidence.decision_id.is_empty()
        || evidence.authorization_revision == 0
    {
        return Err(turn_context_error(
            ErrorCode::IntegrityFailure,
            "turn_authorization_evidence_invalid",
        ));
    }
    let model = prepare(&identity)?;
    continue_host(model, &identity, &evidence, &scope)
}

struct HostClockStart<'a> {
    scope: &'a wefton_contracts::platform_records::PlatformScope,
    owner_epoch: u64,
    phase: &'a str,
    budget_ms: u64,
}

fn host_operation_clock(
    clocks: &dyn wefton_feature_ports::lifecycle_events::LifecycleClocks,
    operation_id: &str,
    start: HostClockStart<'_>,
) -> Result<wefton_contracts::platform_policy_records::OperationClock, WeftonError> {
    let project =
        start.scope.project_id.as_deref().ok_or_else(|| {
            turn_context_error(ErrorCode::IntegrityFailure, "turn_project_missing")
        })?;
    let initial = clocks.start_clock(
        operation_id,
        start.scope,
        start.owner_epoch,
        start.phase,
        start.budget_ms,
    )?;
    turn_context::clock_validation::validate_clock(&initial, project)?;
    let current = clocks.clock(operation_id)?;
    turn_context::clock_validation::validate_clock(&current, project)?;
    if initial.operation_id != operation_id
        || current.operation_id != operation_id
        || initial.scope != *start.scope
        || current.scope != *start.scope
        || initial.owner_epoch != start.owner_epoch
        || current.owner_epoch != start.owner_epoch
        || initial.phase != start.phase
        || current.phase != start.phase
        || initial.boot_identity != current.boot_identity
        || initial.request_id != current.request_id
        || initial.started_utc != current.started_utc
        || initial.clock_evidence != current.clock_evidence
        || initial.remaining_ms > start.budget_ms
        || current.remaining_ms > initial.remaining_ms
    {
        return Err(turn_context_error(
            ErrorCode::IntegrityFailure,
            "turn_operation_clock_mismatch",
        ));
    }
    Ok(current)
}

fn verify_context_agent(
    context: &run_context::RunContext,
    agent: &JsonValue,
) -> Result<(), WeftonError> {
    let matches = match agent {
        JsonValue::Object(fields) => {
            let matches_text = |name: &str, expected: &str| matches!(fields.get(name), Some(JsonValue::String(value)) if value == expected);
            matches_text("id", &context.agent_id)
                && matches_text("projectId", &context.project_id)
                && matches_text("runtimePluginId", &context.runtime_plugin_id)
        }
        _ => false,
    };
    if matches {
        return Ok(());
    }
    let details = BTreeMap::from([
        (
            "reason".to_string(),
            JsonValue::String("session_agent_identity_mismatch".to_string()),
        ),
        (
            "agentId".to_string(),
            JsonValue::String(context.agent_id.clone()),
        ),
        (
            "projectId".to_string(),
            JsonValue::String(context.project_id.clone()),
        ),
    ]);
    Err(wefton_error(
        ErrorCode::IntegrityFailure,
        "session agent identity does not match run context",
        &details,
        &held_value_registry(),
    ))
}

fn cancel_authorized(
    state: &dyn wefton_state_ports::store::StatePorts,
    effects: &dyn wefton_feature_ports::intake::EffectAuthorization,
    host: &running_host::RunningHost,
    context: &run_context::RunContext,
    request: &wefton_contracts::turn_contract::CancellationRequest,
    transport: &dyn wefton_execution_ports::transport::TransportPort,
) -> Result<wefton_contracts::turn_contract::CloseResult, WeftonError> {
    let caller = request
        .caller
        .as_deref()
        .ok_or_else(|| turn_context_error(ErrorCode::Forbidden, "turn_cancel_caller_forbidden"))?;
    if context.actor != host.actor {
        return Err(turn_context_error(
            ErrorCode::IntegrityFailure,
            "turn_context_actor_unavailable",
        ));
    }
    let scope = wefton_feature_ports::intake::EffectScope {
        project_id: Some(host.project.clone()),
        task_id: None,
        workspace_root: None,
        workspace_identity: None,
        resource: Some(context.agent_id.clone()),
        runtime_id: Some(context.runtime_plugin_id.clone()),
        plugin_id: None,
        run_id: None,
    };
    let operation = wefton_policy_rules::rbac::SESSION_RUN_ACTION;
    let evidence = effects.authorize_effect(caller, operation, &scope)?;
    if evidence.principal != caller
        || evidence.operation != operation
        || evidence.scope != scope
        || evidence.decision_id.is_empty()
        || evidence.authorization_revision == 0
    {
        return Err(turn_context_error(
            ErrorCode::IntegrityFailure,
            "turn_authorization_evidence_invalid",
        ));
    }
    let mut committed = false;
    let mut interrupted = None;
    let outcome = effects.with_effect(&evidence, caller, operation, &scope, &mut || {
        turn_context::cancel_registered(
            state,
            host,
            &context.agent_id,
            &context.runtime_plugin_id,
            request.revision,
        )?;
        committed = true;
        let result = transport.interrupt(request)?;
        if result.turn_id != host.turn || result.runtime_session_id != host.session {
            return Err(turn_context_error(
                ErrorCode::IntegrityFailure,
                "turn_cancel_result_mismatch",
            ));
        }
        interrupted = Some(result);
        Ok(())
    });
    if let Err(mut error) = outcome {
        if committed {
            error
                .details
                .insert("cancel_revision_committed".into(), JsonValue::Bool(true));
        }
        return Err(error);
    }
    let result = interrupted.ok_or_else(|| {
        turn_context_error(
            ErrorCode::IntegrityFailure,
            "turn_cancel_interrupt_not_invoked",
        )
    })?;
    Ok(wefton_contracts::turn_contract::CloseResult {
        runtime_session_id: host.session.clone(),
        cleanup: result.cleanup,
        reason: result.reason,
    })
}

fn reviewer_write_notice(
    review: bool,
    write: bool,
    out: &mut dyn std::io::Write,
) -> std::io::Result<()> {
    if review && !write {
        writeln!(
            out,
            "Reviewer sessions launch with write access to the review workspace. / 審查員工作階段會以可寫入權限啟動於審查工作區。"
        )?;
    }
    Ok(())
}

#[path = "session_host_service.rs"]
mod host_service;
#[cfg(all(windows, target_arch = "x86_64"))]
pub use construct::construct_windows_standalone;
use construct::construct_with;
pub use construct::{
    construct, construct_with_l1_hooks, construct_with_l1_staging_and_mods, construct_with_planner,
    construct_with_resources,
};
pub use resource_turn::open_bound_resource;
pub use stall_dispatch::{
    construct_with_grant_ports, construct_with_grant_ports_l1_and_mods,
    construct_with_verified_turns,
};

pub fn parse_session_command(
    args: &[String],
) -> Result<crate::session_command::ParsedSessionCommand, wefton_foundation::core_error::WeftonError>
{
    let Some((sub, rest)) = args.split_first() else {
        return Err(flag_syntax::unknown_session_subcommand(None));
    };
    match sub.as_str() {
        "run" => Ok(ParsedSessionCommand::Run(parse_run_flags(rest)?)),
        "stop" => Ok(ParsedSessionCommand::Stop(parse_stop_flags(rest)?)),
        _ => Err(flag_syntax::unknown_session_subcommand(Some(sub))),
    }
}

#[path = "session_command/dispatch_cli.rs"]
mod dispatch_cli;
pub use dispatch_cli::{dispatch_session_command, dispatch_session_command_with_id};
#[cfg(test)]
mod host_input_tests;
#[cfg(test)]
#[path = "session_command/host_stop_tests.rs"]
mod host_stop_tests;
#[cfg(test)]
#[path = "session_command/host_turn_tests.rs"]
mod host_turn_tests;
#[cfg(test)]
mod refund_evidence_tests;
#[cfg(test)]
#[path = "session_command/retry_break_tests.rs"]
mod retry_break_tests;
#[cfg(test)]
mod turn_context_tests;

#[cfg(test)]
mod index_notice_tests {
    use super::research_report::boundary;
    use std::path::Path;
    use wefton_testkit::TempDir;

    #[test]
    fn broken_index_gives_one_line() {
        let dir = TempDir::new("wefton-pack-index");
        let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(&dir).unwrap();
        let root = boundary(&fs, &dir).unwrap();
        root.create_private_directory(Path::new("index")).unwrap();
        root.create_private_directory(Path::new("index/proj_notice"))
            .unwrap();
        root.create_file(
            Path::new("index/proj_notice/LAST_BUILD_STATUS.json"),
            br#"{"ok":false,"reason":"parser_missing"}"#,
            0o600,
        )
        .unwrap();
        let line = super::index_notice::index_status(
            &fs,
            &dir,
            "proj_notice",
            Some("abc1234"),
            super::index_notice::NoticeLang::En,
        )
        .notice
        .unwrap();
        assert!(line.contains("parser_missing"), "{line}");
        assert!(!line.contains(" / "), "single language only: {line}");
        assert_eq!(line.lines().count(), 1);

        let zh = super::index_notice::index_status(
            &fs,
            &dir,
            "proj_notice",
            Some("abc1234"),
            super::index_notice::NoticeLang::ZhTw,
        )
        .notice
        .unwrap();
        assert!(zh.contains("parser_missing"), "{zh}");
        assert!(!zh.contains(" / "), "single language only: {zh}");
        assert!(zh.contains("程式碼索引"), "{zh}");
        assert_eq!(zh.lines().count(), 1);
    }

    #[test]
    fn notice_lang_reads_env_priority() {
        use super::index_notice::{NoticeLang, notice_lang};
        use wefton_contracts::child_env::ChildEnvironment;
        let empty = ChildEnvironment::new();
        assert_eq!(notice_lang(&empty), NoticeLang::En);
        let mut env = ChildEnvironment::new();
        env.insert("LANG".into(), "zh_TW.UTF-8".into());
        assert_eq!(notice_lang(&env), NoticeLang::ZhTw);
        for locale in ["中文", "a界", "z", "en"] {
            env.insert("WEFTON_LANG".into(), locale.into());
            assert_eq!(notice_lang(&env), NoticeLang::En);
        }
    }
}

#[cfg(test)]
#[path = "reviewer_notice_tests.rs"]
mod reviewer_notice_tests;

/// The first thing a started turn does: takes the agent's next queued message.
pub fn take_next_message(
    store: &dyn wefton_state_ports::store::StorePort,
    messages: &dyn wefton_feature_ports::messages::MessageService,
    agent: &str,
    actor: &str,
    now: std::time::SystemTime,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    host_message::select_and_route(
        store,
        messages,
        agent,
        actor,
        None,
        None,
        now,
        &model_retirement::TurnChoice::default(),
    )
}
