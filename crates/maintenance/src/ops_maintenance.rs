pub fn maintenance_lock_name() -> String {
    "maintenance.lock".into()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaintenanceSkip {
    MaintenanceRunning,
    /// The schedule entry re-read the durable last-pass time under the lock
    /// and a pass completed after the pre-lock read: nothing ran.
    NotDue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReprobeEntry {
    pub plugin_id: String,
    pub reprobed: bool,
    pub age_hours: Option<u64>,
    pub status: Option<String>,
    pub state: Option<String>,
    pub failed: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionCheckSkip {
    Serve,
    NoCommand,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionCheckEntry {
    pub plugin_id: String,
    pub checked: bool,
    pub reason: Option<crate::ops_maintenance::VersionCheckSkip>,
    pub observed: Option<String>,
    pub last_seen: Option<String>,
    pub image_tag: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceCounts {
    pub models_added: u64,
    pub models_updated: u64,
    pub models_unchanged: u64,
    pub models_not_supported: u64,
    pub models_failed: u64,
    pub reprobed: u64,
    pub reprobe_failed: u64,
    pub versions_checked: u64,
    pub drift: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MaintenanceRetention {
    pub data: crate::ops_retention_data::DataRetentionResult,
    pub host: Option<crate::ops_retention_host::HostRetentionResult>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceWarning {
    pub step: String,
    pub code: String,
    pub reason: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MaintenancePassResult {
    pub skipped: Option<crate::ops_maintenance::MaintenanceSkip>,
    pub models: Option<wefton_feature_ports::models::ModelSyncSummary>,
    pub warnings: Vec<crate::ops_maintenance::MaintenanceWarning>,
    pub reprobe: Vec<crate::ops_maintenance::ReprobeEntry>,
    pub versions: Vec<crate::ops_maintenance::VersionCheckEntry>,
    pub installed: Vec<wefton_foundation::core_error::JsonValue>,
    pub retention: Option<crate::ops_maintenance::MaintenanceRetention>,
    pub accounting: Option<wefton_foundation::core_error::JsonValue>,
    pub accounting_retention: Option<wefton_foundation::core_error::JsonValue>,
    pub counts: Option<crate::ops_maintenance::MaintenanceCounts>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenancePassRequest {
    pub data_dir: std::path::PathBuf,
    pub project_id: String,
    pub actor: String,
    pub apply_models: bool,
    pub now: std::time::SystemTime,
}

pub const MAINTENANCE_GATE: &str = "MAINT";

/// In-scope project ids: the named project, or every project for a call
/// without one.
fn scope_projects(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: Option<&str>,
) -> Vec<String> {
    state
        .store()
        .list("projects", &|row| project_id.is_none_or(|id| row.id == id))
        .map(|rows| rows.iter().map(|row| row.id.clone()).collect())
        .unwrap_or_default()
}

/// The in-scope project whose lease the actor holds but that has run out at
/// `now`: renew it instead of acting. A released or taken seat (no row, or a
/// row naming someone else) answers None: that is `leader_required`.
fn expired_project(
    state: &dyn wefton_state_ports::store::StatePorts,
    projects: &[String],
    agent_id: &str,
    now: std::time::SystemTime,
) -> Option<String> {
    use wefton_foundation::core_error::JsonValue;
    let now_text = wefton_agents::lease_store::lease_time_text(now);
    projects.iter().find_map(|project| {
        let row = state
            .project_store(project)
            .ok()?
            .get("leases", project)
            .ok()??;
        let holder = match row.fields.get("leaderId") {
            Some(JsonValue::String(holder)) => holder,
            _ => return None,
        };
        let expires = match row.fields.get("expiresAt") {
            Some(JsonValue::String(expires)) => expires,
            _ => return None,
        };
        (holder == agent_id && expires.as_str() <= now_text.as_str()).then(|| project.clone())
    })
}

pub fn authorize_maintenance_actor(
    state: &dyn wefton_state_ports::store::StatePorts,
    agents: &dyn wefton_feature_ports::agents::AgentService,
    project_id: Option<&str>,
    actor: &str,
    now: std::time::SystemTime,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    // A maintenance pass waits for the leader: the runner's own system
    // actor, a person, or the agent that holds the live lease of an
    // in-scope project.
    if actor == "system:runner" {
        return Ok(());
    }
    authorize_scope_leader(state, agents, project_id, actor, now, "maintenance")
}

/// A maintenance-class act over the in-scope projects: a person, or the
/// agent that holds the live lease of an in-scope project. No role fallback:
/// a holder whose lease ran out renews it (`leader_lease_expired`); a former
/// holder whose seat was released or taken is refused as a stranger
/// (`leader_required`).
pub fn authorize_scope_leader(
    state: &dyn wefton_state_ports::store::StatePorts,
    agents: &dyn wefton_feature_ports::agents::AgentService,
    project_id: Option<&str>,
    actor: &str,
    now: std::time::SystemTime,
    action: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_policy_rules::lead;
    if lead::may_lead(&lead::LeadProof {
        actor,
        leader_id: None,
    }) {
        return Ok(());
    }
    // Malformed actors are refused before any store read.
    let Some(agent_id) = wefton_policy_rules::rbac::agent_id_of(actor) else {
        let holder = project_id.and_then(|project| agents.current_leader(project).ok().flatten());
        return Err(lead::leader_required(action, project_id, holder.as_deref()));
    };
    let projects = scope_projects(state, project_id);
    if projects.iter().any(|project| {
        agents.current_leader(project).ok().flatten().as_deref() == Some(agent_id.as_str())
    }) {
        return Ok(());
    }
    if let Some(expired) = expired_project(state, &projects, &agent_id, now) {
        return Err(lead::lease_expired(action, Some(&expired), actor));
    }
    let holder = project_id.and_then(|project| agents.current_leader(project).ok().flatten());
    Err(lead::leader_required(action, project_id, holder.as_deref()))
}

pub fn run_maintenance_pass(
    coordinator: &MaintenanceCoordinator,
    request: &MaintenancePassRequest,
) -> Result<MaintenancePassResult, wefton_foundation::core_error::WeftonError> {
    run_pass_with_actor(coordinator, request, false, None)
}

pub fn run_scheduled_maintenance_pass(
    coordinator: &MaintenanceCoordinator,
    request: &MaintenancePassRequest,
) -> Result<MaintenancePassResult, wefton_foundation::core_error::WeftonError> {
    run_pass_with_actor(coordinator, request, true, None)
}

/// Pre-lock due state re-checked under the maintenance lock by the schedule
/// entry: a pass that completed after the pre-lock read turns this caller
/// NotDue instead of running a second pass.
struct DueRecheck {
    hours: u64,
    interval: std::time::Duration,
}

/// One due formula for the pre-lock check and the under-lock recheck: a
/// clock that went back reads as no time passed. A found pass is due only
/// when its interval expired (an interval of 0 disables the throttle so an
/// explicit check runs); a complete history with no pass is due; an unknown
/// (truncated) history is never due, even with an interval of 0.
fn maintenance_due(
    hours: u64,
    interval: std::time::Duration,
    last: crate::ops_schedule::LastPass,
    now: std::time::SystemTime,
) -> bool {
    match last {
        crate::ops_schedule::LastPass::Unknown => false,
        crate::ops_schedule::LastPass::NoneInCompleteHistory => true,
        crate::ops_schedule::LastPass::Found(passed) => {
            // A backward wall-clock jump reads as due: otherwise maintenance
            // wedges until wall time catches up with the recorded pass.
            hours == 0
                || match now.duration_since(passed) {
                    Ok(elapsed) => elapsed >= interval,
                    Err(skew) => crate::ops_schedule::clock_jumped(skew),
                }
        }
    }
}

fn run_pass_with_actor(
    coordinator: &MaintenanceCoordinator,
    request: &MaintenancePassRequest,
    scheduled: bool,
    due_recheck: Option<DueRecheck>,
) -> Result<MaintenancePassResult, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    if scheduled {
        if request.actor != "system:maintenance" {
            return Err(WeftonError {
                code: ErrorCode::Forbidden,
                message:
                    "scheduled maintenance pass needs its system actor / 排程維護需要其系統身分"
                        .into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("scheduled_actor_required".into()),
                )]
                .into(),
            });
        }
    } else {
        authorize_maintenance_actor(
            coordinator._state.as_ref(),
            coordinator._agents.as_ref(),
            Some(&request.project_id),
            &request.actor,
            request.now,
        )?;
    }
    let mut result = run_locked(
        &request.data_dir,
        coordinator.clock.elapsed_origin(),
        |path, options| coordinator._state.store().acquire_file_lock(path, options),
        || {
            let Some(due) = due_recheck.as_ref() else {
                // Human and direct scheduled passes run once the lock is
                // held; only the schedule entry re-checks due state.
                return Ok(true);
            };
            let last = crate::ops_schedule::last_completed_pass_at(
                coordinator._state.store(),
                coordinator._state.audit(),
                &request.project_id,
            )?;
            Ok(maintenance_due(due.hours, due.interval, last, request.now))
        },
        false,
        || {
            if scheduled {
                return coordinator._models.sync_scheduled(&request.project_id);
            }
            coordinator
                ._models
                .sync(&wefton_feature_ports::models::SyncRequest {
                    project_id: request.project_id.clone(),
                    actor: request.actor.clone(),
                    apply: !scheduled && request.apply_models,
                    dry_run: false,
                    now: request.now,
                    mark_reminded: true,
                    verbose: false,
                    automatic_trigger: None,
                    per_runtime_discovery: false,
                })
        },
        || {
            coordinator
                .list_refresh
                .as_ref()
                .and_then(|refresh| refresh.refresh(&request.data_dir))
        },
        || install_scheduled_runtime_updates(coordinator, request),
        || {
            let project = crate::ops_retention_data::project_with_effective_limits(
                coordinator._projects.as_ref(),
                &request.project_id,
            )?;
            let retention = crate::ops_retention_data::DataRetentionRequest {
                data_dir: request.data_dir.clone(),
                project,
                actor: request.actor.clone(),
                dry_run: false,
                now: request.now,
            };
            let prune = if scheduled {
                crate::ops_retention_data::prune_scheduled_data_dir
            } else {
                crate::ops_retention_data::prune_data_dir
            };
            let data = prune(
                coordinator._state.as_ref(),
                coordinator._agents.as_ref(),
                &retention,
            )?;
            #[cfg(target_os = "linux")]
            if !scheduled {
                coordinator._state.filesystem().prune_cargo_targets(
                    &retention.data_dir,
                    &retention.project.id,
                    crate::ops_retention_data::cargo_cache_settings(
                        coordinator._projects.as_ref(),
                        &retention.project.id,
                    )?,
                )?;
            }
            if scheduled && data.skipped.is_some() {
                return Err(crate::ops_retention_data::unavailable(
                    "scheduled_prune_incomplete",
                ));
            }
            if data.skipped.is_none() {
                crate::ops_retention_data::record_prune_summary(
                    coordinator._state.as_ref(),
                    &retention,
                    &data,
                    "maintenance",
                )?;
            }
            // The durable pass timestamp is written here, while the
            // maintenance lock is still held (run_locked releases it only
            // after this step returns): a second due caller that acquires
            // the lock after the release must already read the new
            // timestamp, or it would start a second pass in the
            // release-to-index gap.
            crate::ops_schedule::record_pass_at_completion(
                coordinator._state.store(),
                &request.project_id,
                request.now,
                due_recheck.as_ref().map(|_| coordinator.clock.now()),
            )?;
            Ok(MaintenanceRetention { data, host: None })
        },
    )?;
    if result.skipped.is_none() {
        if scheduled {
            // The scheduled models stage ran above (sync_scheduled),
            // so only the reprobe is skipped: the project leader or a
            // person must run it.
            result.warnings.push(MaintenanceWarning {
                step: "runtime_reprobe".into(),
                code: "skipped".into(),
                reason: Some("leader_required".into()),
                message: "runtime_reprobe skipped: the project leader or a person must run it"
                    .into(),
            });
        }
        record_pass(coordinator, request, &result)?;
    }
    Ok(result)
}

/// The pass twin of the `runtime-install` step: install eligible CLI
/// updates on the scheduled path too, then resync models when anything
/// installed. An install failure is a warning, never a failed pass.
fn install_scheduled_runtime_updates(
    coordinator: &MaintenanceCoordinator,
    request: &MaintenancePassRequest,
) -> (
    Vec<wefton_foundation::core_error::JsonValue>,
    Vec<MaintenanceWarning>,
) {
    use wefton_foundation::core_error::JsonValue;
    let warn = |code: &str, reason: &str, message: String| MaintenanceWarning {
        step: "runtime-install".into(),
        code: code.into(),
        reason: Some(reason.into()),
        message,
    };
    let Some(checker) = coordinator.runtime_updates.as_ref() else {
        return (Vec::new(), Vec::new());
    };
    if !crate::ops_maintenance_steps::RuntimeInstallStep::auto_update(
        coordinator.projects().as_ref(),
        Some(&request.project_id),
    ) {
        return (Vec::new(), Vec::new());
    }
    let rows = match checker.install_updates(
        coordinator._plugins.as_ref(),
        Some(&request.project_id),
        false,
    ) {
        Ok(rows) => rows,
        Err(error) => {
            return (
                Vec::new(),
                vec![warn(
                    "install_failed",
                    "install_failed",
                    format!("runtime installs failed: {}", error.message),
                )],
            );
        }
    };
    let installed = rows
        .iter()
        .filter(|row| {
            matches!(
                row,
                JsonValue::Object(fields)
                    if matches!(fields.get("installed"), Some(JsonValue::Bool(true)))
            )
        })
        .count();
    if installed == 0 {
        return (rows, Vec::new());
    }
    match coordinator._models.sync_scheduled(&request.project_id) {
        Ok(_) => (rows, Vec::new()),
        Err(error) => (
            rows,
            vec![warn(
                "model_resync_failed",
                "model_resync_failed",
                format!("model resync failed: {}", error.message),
            )],
        ),
    }
}

fn record_pass(
    coordinator: &MaintenanceCoordinator,
    request: &MaintenancePassRequest,
    result: &MaintenancePassResult,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let retention = result.retention.as_ref().map(|retention| &retention.data);
    let count = |value| JsonValue::Number(JsonNumber::Unsigned(value));
    let warning = |warning: &MaintenanceWarning| {
        let mut data = std::collections::BTreeMap::from([
            ("step".into(), JsonValue::String(warning.step.clone())),
            ("code".into(), JsonValue::String(warning.code.clone())),
        ]);
        if let Some(reason) = &warning.reason {
            data.insert("reason".into(), JsonValue::String(reason.clone()));
        }
        JsonValue::Object(data)
    };
    let event = wefton_state_ports::audit::sanitize_audit_event(
        &request.actor,
        "maintenance.pass",
        &JsonValue::String(request.project_id.clone()),
        &JsonValue::Null,
        &JsonValue::Object(
            [
                ("durationMs".into(), count(result.duration_ms)),
                ("gate".into(), JsonValue::String(MAINTENANCE_GATE.into())),
                ("actor".into(), JsonValue::String(request.actor.clone())),
                (
                    "modelsSynced".into(),
                    JsonValue::Bool(result.models.is_some()),
                ),
                (
                    "warnings".into(),
                    JsonValue::Array(result.warnings.iter().map(warning).collect()),
                ),
                (
                    "pruned".into(),
                    retention
                        .and_then(|data| data.counts.get("pruned"))
                        .map_or(JsonValue::Null, |entry| count(entry.records)),
                ),
                (
                    "retentionReason".into(),
                    retention
                        .and_then(|data| data.reason.clone())
                        .map_or(JsonValue::Null, JsonValue::String),
                ),
            ]
            .into(),
        ),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    // The store index for this pass was already written under the
    // maintenance lock inside run_locked (a second due caller that takes
    // the lock after the release reads the new timestamp); only the audit
    // event is appended here, after the release, carrying the measured
    // duration. A crash between the two writes still leaves the index
    // behind, so the due-check stays correct.
    coordinator._state.audit().append(&event, &mut |_| {})?;
    Ok(())
}

/// Answer "is maintenance due for this project?" from the recorded
/// last-pass time, and when due run exactly one scheduled pass.
/// A complete history with no recorded pass is due; an unknown (truncated)
/// history is never due and reports `HistoryIncomplete`; an interval of 0
/// disables the throttle so an explicit due-check always runs except on
/// unknown history. The pre-lock due read is
/// repeated under the maintenance lock: a caller whose read said due but a
/// pass completed before it acquired the lock answers `NotDue` and runs
/// nothing. A second concurrent caller sees `AlreadyRunning` and runs
/// nothing: the single pass holds the project's maintenance lock
/// (nonwaiting, stale after the lock timeout, so a crashed holder never
/// blocks a later pass forever). A not-due answer writes nothing.
pub fn schedule_maintenance_if_due(
    coordinator: &MaintenanceCoordinator,
    project_id: &str,
    now: std::time::SystemTime,
) -> Result<
    wefton_feature_ports::maintenance::ScheduledMaintenance,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_feature_ports::maintenance::{ScheduleOutcome, ScheduledMaintenance};
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let data_dir = coordinator.data_dir.clone().ok_or_else(|| WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "maintenance coordinator has no data directory".into(),
        details: [(
            "reason".into(),
            JsonValue::String("maintenance_data_dir_unset".into()),
        )]
        .into(),
    })?;
    let hours = crate::ops_schedule::interval_hours(coordinator._projects.as_ref(), project_id)?;
    let last = crate::ops_schedule::last_completed_pass_at(
        coordinator._state.store(),
        coordinator._state.audit(),
        project_id,
    )?;
    if last == crate::ops_schedule::LastPass::Unknown {
        return Ok(ScheduledMaintenance {
            outcome: ScheduleOutcome::HistoryIncomplete,
            last_pass_at: None,
            next_due_at: None,
            pass: None,
        });
    }
    let interval = std::time::Duration::from_secs(hours.saturating_mul(3_600));
    let due = maintenance_due(hours, interval, last.clone(), now);
    if !due {
        return Ok(ScheduledMaintenance {
            outcome: ScheduleOutcome::NotDue,
            last_pass_at: last.as_option(),
            next_due_at: last.as_option().map(|passed| passed + interval),
            pass: None,
        });
    }
    let result = run_pass_with_actor(
        coordinator,
        &MaintenancePassRequest {
            data_dir,
            project_id: project_id.to_string(),
            actor: "system:maintenance".into(),
            apply_models: false,
            now,
        },
        true,
        Some(DueRecheck { hours, interval }),
    )?;
    if result.skipped == Some(MaintenanceSkip::MaintenanceRunning) {
        return Ok(ScheduledMaintenance {
            outcome: ScheduleOutcome::AlreadyRunning,
            last_pass_at: last.as_option(),
            next_due_at: last.as_option().map(|passed| passed + interval),
            pass: None,
        });
    }
    if result.skipped == Some(MaintenanceSkip::NotDue) {
        // The under-lock recheck saw a pass that completed after the
        // pre-lock read; re-read only to report the fresh timestamps (the
        // record keeps the newest time, so this read can only be newer).
        // An unknown history after the recheck stays fail-closed.
        let last = crate::ops_schedule::last_completed_pass_at(
            coordinator._state.store(),
            coordinator._state.audit(),
            project_id,
        )?;
        if last == crate::ops_schedule::LastPass::Unknown {
            return Ok(ScheduledMaintenance {
                outcome: ScheduleOutcome::HistoryIncomplete,
                last_pass_at: None,
                next_due_at: None,
                pass: None,
            });
        }
        return Ok(ScheduledMaintenance {
            outcome: ScheduleOutcome::NotDue,
            last_pass_at: last.as_option(),
            next_due_at: last.as_option().map(|passed| passed + interval),
            pass: None,
        });
    }
    // The pass ran: it recorded its audit event and its store index time
    // (every completed pass indexes, so the due-check reads the latest
    // pass of any kind from the store).
    Ok(ScheduledMaintenance {
        outcome: ScheduleOutcome::Ran,
        last_pass_at: Some(now),
        next_due_at: Some(now + interval),
        pass: Some(wefton_feature_ports::maintenance::ScheduledPassSummary {
            duration_ms: result.duration_ms,
            models_synced: result.models.is_some(),
            warnings: result.warnings.len() as u64,
        }),
    })
}

#[allow(clippy::too_many_arguments)]
fn run_locked(
    data_dir: &std::path::Path,
    elapsed: impl FnOnce() -> std::time::Duration,
    acquire: impl FnOnce(
        &std::path::Path,
        &wefton_state_ports::store::LockOptions,
    ) -> Result<
        Box<dyn wefton_state_ports::store::AdvisoryLock>,
        wefton_foundation::core_error::WeftonError,
    >,
    recheck: impl FnOnce() -> Result<bool, wefton_foundation::core_error::WeftonError>,
    skip_models: bool,
    models: impl FnOnce() -> Result<
        wefton_feature_ports::models::ModelSyncSummary,
        wefton_foundation::core_error::WeftonError,
    >,
    list: impl FnOnce() -> Option<MaintenanceWarning>,
    install: impl FnOnce() -> (
        Vec<wefton_foundation::core_error::JsonValue>,
        Vec<MaintenanceWarning>,
    ),
    retention: impl FnOnce() -> Result<MaintenanceRetention, wefton_foundation::core_error::WeftonError>,
) -> Result<MaintenancePassResult, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    let mut options = wefton_state_ports::store::default_lock_options();
    options.timeout = std::time::Duration::ZERO;
    let mut result = MaintenancePassResult {
        skipped: None,
        models: None,
        warnings: Vec::new(),
        reprobe: Vec::new(),
        versions: Vec::new(),
        installed: Vec::new(),
        retention: None,
        accounting: None,
        accounting_retention: None,
        counts: None,
        duration_ms: 0,
    };
    let lock = match acquire(&data_dir.join(maintenance_lock_name()), &options) {
        Ok(lock) => lock,
        Err(error) if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "lock_timeout") =>
        {
            result.skipped = Some(MaintenanceSkip::MaintenanceRunning);
            return Ok(result);
        }
        Err(error) => return Err(error),
    };
    // The schedule entry decided due before the lock; a pass that completed
    // after that read turns this caller NotDue instead of running twice. A
    // re-read failure fails closed: the lock is released and the error is
    // returned, so no pass runs on unknown due state.
    let still_due = match recheck() {
        Ok(still_due) => still_due,
        Err(error) => {
            let _ = lock.release();
            return Err(error);
        }
    };
    if !still_due {
        lock.release()?;
        result.skipped = Some(MaintenanceSkip::NotDue);
        return Ok(result);
    }
    let (models, mut warnings) = if skip_models {
        (None, Vec::new())
    } else {
        crate::n01_obligations::model_sync_outcome(models())
    };
    warnings.extend(list());
    // Installs run after the list refresh so they see the fresh list,
    // and before retention; an install failure is a warning, never a
    // failed pass.
    let (installed, install_warnings) = install();
    warnings.extend(install_warnings);
    result.installed = installed;
    let retention = retention();
    let released = lock.release();
    result.models = models;
    result.warnings = warnings;
    match retention {
        Ok(retention) => result.retention = Some(retention),
        Err(error) => return Err(with_warnings(error, &result.warnings)),
    }
    if let Err(error) = released {
        return Err(with_warnings(error, &result.warnings));
    }
    result.duration_ms = u64::try_from(elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(result)
}

fn with_warnings(
    mut error: wefton_foundation::core_error::WeftonError,
    warnings: &[MaintenanceWarning],
) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::JsonValue;
    if warnings.is_empty() {
        return error;
    }
    let text = |value: &str| JsonValue::String(value.to_string());
    let rows = warnings
        .iter()
        .map(|warning| {
            let mut row = std::collections::BTreeMap::from([
                ("step".to_string(), text(&warning.step)),
                ("code".to_string(), text(&warning.code)),
                ("message".to_string(), text(&warning.message)),
            ]);
            if let Some(reason) = &warning.reason {
                row.insert("reason".to_string(), text(reason));
            }
            JsonValue::Object(row)
        })
        .collect();
    error
        .details
        .insert("warnings".to_string(), JsonValue::Array(rows));
    error
}

#[cfg(test)]
mod pass_test {
    use super::*;
    use std::sync::{Arc, Mutex};
    use wefton_foundation::core_error::WeftonError;
    use wefton_state_ports::store::AdvisoryLock;

    struct Lock(Arc<Mutex<Vec<&'static str>>>);
    impl AdvisoryLock for Lock {
        fn touch(&self) -> Result<(), WeftonError> {
            Ok(())
        }
        fn release(self: Box<Self>) -> Result<(), WeftonError> {
            self.0.lock().unwrap().push("release");
            Ok(())
        }
    }

    #[test]
    fn r15_pass_skips_when_locked() {
        use wefton_foundation::core_error::{ErrorCode, JsonValue};
        let result = run_locked(
            std::path::Path::new("fixture"),
            || panic!("clock must not be called"),
            |_, _| {
                Err(WeftonError {
                    code: ErrorCode::Conflict,
                    message: "locked".into(),
                    details: [("reason".into(), JsonValue::String("lock_timeout".into()))].into(),
                })
            },
            || panic!("recheck must not run when the lock is held"),
            false,
            || panic!("models must not run"),
            || panic!("the list refresh must not run"),
            || panic!("installs must not run"),
            || panic!("retention must not run"),
        )
        .unwrap();
        assert_eq!(result.skipped, Some(MaintenanceSkip::MaintenanceRunning));
        assert_eq!(result.retention, None);
        assert_eq!(result.models, None);
    }

    #[test]
    fn model_sync_runs_once_under_nonwaiting_maintenance_lock() {
        use wefton_feature_ports::models::{ModelSyncSummary, SyncCounts};
        let directory = std::path::Path::new("fixture");
        let calls = Arc::new(Mutex::new(Vec::new()));
        let summary = ModelSyncSummary {
            counts: SyncCounts {
                added: 1,
                updated: 0,
                unchanged: 0,
                not_supported: 0,
                failed: 0,
            },
            applied: true,
            error: None,
            missing: Vec::new(),
            runtimes: Vec::new(),
        };
        let result = run_locked(
            directory,
            || std::time::Duration::from_millis(5),
            |path, options| {
                assert_eq!(path, directory.join("maintenance.lock"));
                assert!(options.timeout.is_zero());
                calls.lock().unwrap().push("lock");
                Ok(Box::new(Lock(calls.clone())))
            },
            || Ok(true),
            false,
            || {
                calls.lock().unwrap().push("models");
                Ok(summary.clone())
            },
            || {
                calls.lock().unwrap().push("list");
                None
            },
            || {
                calls.lock().unwrap().push("install");
                (Vec::new(), Vec::new())
            },
            || {
                calls.lock().unwrap().push("retention");
                Ok(MaintenanceRetention {
                    data: crate::ops_retention_data::DataRetentionResult {
                        dry_run: false,
                        skipped: None,
                        reason: None,
                        counts: Default::default(),
                        plugin_state: None,
                    },
                    host: None,
                })
            },
        )
        .unwrap();
        assert_eq!(result.models, Some(summary));
        assert_eq!(result.duration_ms, 5);
        assert_eq!(
            *calls.lock().unwrap(),
            ["lock", "models", "list", "install", "retention", "release"]
        );
    }

    #[test]
    fn due_checks_read_a_backward_clock_jump_as_due() {
        use std::time::{Duration, UNIX_EPOCH};
        let base = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let ahead = base + Duration::from_secs(86_400);
        let interval = Duration::from_secs(6 * 3600);
        assert!(
            maintenance_due(
                6,
                interval,
                crate::ops_schedule::LastPass::Found(ahead),
                base
            ),
            "if-due reads a backward jump as due"
        );
        assert!(
            !maintenance_due(
                6,
                interval,
                crate::ops_schedule::LastPass::Found(base),
                base + Duration::from_secs(60)
            ),
            "a fresh pass reads not due"
        );
    }
}

pub fn run_usage_step(
    _usage: &dyn wefton_feature_ports::usage::UsageService,
    _project_id: &str,
    _actor: &str,
    _now: std::time::SystemTime,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    todo!("S10:spec-doctor-maintenance.md:66")
}

pub trait RuntimeListRefresh: Send + Sync {
    fn refresh(&self, data_dir: &std::path::Path) -> Option<MaintenanceWarning>;
}

/// Read-only check comparing admitted vendor CLIs against the reviewed release
/// table, producing one JSON row per runtime.
pub trait RuntimeUpdatesPort: Send + Sync {
    fn check_updates(
        &self,
        plugins: &dyn wefton_feature_ports::plugins::PluginService,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    >;
    /// Install eligible updates of wefton-owned runtime copies. One row
    /// per runtime considered; rows carry their own bilingual outcome.
    /// The default installs nothing.
    fn install_updates(
        &self,
        _plugins: &dyn wefton_feature_ports::plugins::PluginService,
        _project: Option<&str>,
        _dry_run: bool,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(Vec::new())
    }
}

pub type MaintenanceRuntimeOwners = (
    std::sync::Arc<dyn wefton_feature_ports::plugins::PluginService>,
    std::sync::Arc<dyn wefton_feature_ports::models::ModelService>,
    std::sync::Arc<dyn wefton_execution_ports::process::LocalProbePort>,
    std::sync::Arc<dyn wefton_feature_ports::messages::MessageService>,
);

#[derive(Clone)]
pub struct MaintenanceCoordinator {
    pub(crate) clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    pub(crate) data_dir: Option<std::path::PathBuf>,
    pub(crate) _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    pub(crate) _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    pub(crate) _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    pub(crate) _messages: std::sync::Arc<dyn wefton_feature_ports::messages::MessageService>,
    pub(crate) _plugins: std::sync::Arc<dyn wefton_feature_ports::plugins::PluginService>,
    pub(crate) _projects: std::sync::Arc<dyn wefton_feature_ports::projects::ProjectService>,
    pub(crate) _images: std::sync::Arc<dyn wefton_feature_ports::images::ImageService>,
    pub(crate) _usage: std::sync::Arc<dyn wefton_feature_ports::usage::UsageService>,
    pub(crate) _models: std::sync::Arc<dyn wefton_feature_ports::models::ModelService>,
    pub(crate) _probe: std::sync::Arc<dyn wefton_execution_ports::process::LocalProbePort>,
    pub(crate) list_refresh: Option<std::sync::Arc<dyn RuntimeListRefresh>>,
    pub(crate) runtime_updates: Option<std::sync::Arc<dyn RuntimeUpdatesPort>>,
    pub(crate) _leases:
        Option<std::sync::Arc<dyn wefton_state_ports::store::object_lease::ObjectLeasePort>>,
}

impl MaintenanceCoordinator {
    pub fn busy_agent_ids(
        &self,
        project: &str,
    ) -> Result<std::collections::BTreeSet<String>, wefton_foundation::core_error::WeftonError>
    {
        crate::ops_retention_data::busy_agent_ids(self._state.as_ref(), project)
    }

    pub fn agents(&self) -> &std::sync::Arc<dyn wefton_feature_ports::agents::AgentService> {
        &self._agents
    }
    pub fn projects(&self) -> &std::sync::Arc<dyn wefton_feature_ports::projects::ProjectService> {
        &self._projects
    }
    pub fn with_runtime_list_refresh(
        mut self,
        refresh: std::sync::Arc<dyn RuntimeListRefresh>,
    ) -> Self {
        self.list_refresh = Some(refresh);
        self
    }
    pub fn with_runtime_updates(mut self, checker: std::sync::Arc<dyn RuntimeUpdatesPort>) -> Self {
        self.runtime_updates = Some(checker);
        self
    }
    /// Whether the installer is attached: a scheduled pass installs only
    /// then. Production entries share one wired constructor; tests prove
    /// the wiring through this instead of injecting a fake port.
    pub fn runtime_updates_attached(&self) -> bool {
        self.runtime_updates.is_some()
    }
    /// Whether the list refresh is attached: installs see the fresh list
    /// only then.
    pub fn list_refresh_attached(&self) -> bool {
        self.list_refresh.is_some()
    }
    pub fn with_object_lease(
        mut self,
        leases: std::sync::Arc<dyn wefton_state_ports::store::object_lease::ObjectLeasePort>,
    ) -> Self {
        self._leases = Some(leases);
        self
    }
    pub fn with_data_dir(mut self, data_dir: std::path::PathBuf) -> Self {
        self.data_dir = Some(data_dir);
        self
    }
}

#[allow(clippy::too_many_arguments)]
pub fn maintenance_coordinator(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _runtime_owners: crate::ops_maintenance::MaintenanceRuntimeOwners,
    _projects: std::sync::Arc<dyn wefton_feature_ports::projects::ProjectService>,
    _images: std::sync::Arc<dyn wefton_feature_ports::images::ImageService>,
    _usage: std::sync::Arc<dyn wefton_feature_ports::usage::UsageService>,
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> crate::ops_maintenance::MaintenanceCoordinator {
    let (_plugins, _models, _probe, _messages) = _runtime_owners;
    MaintenanceCoordinator {
        clock,
        data_dir: None,
        _state,
        _process,
        _agents,
        _messages,
        _plugins,
        _projects,
        _images,
        _usage,
        _models,
        _probe,
        list_refresh: None,
        runtime_updates: None,
        _leases: None,
    }
}

impl wefton_feature_ports::maintenance::MaintenanceService for MaintenanceCoordinator {
    fn diagnostics(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_feature_ports::maintenance::DiagnosticReport,
        wefton_foundation::core_error::WeftonError,
    > {
        todo!("S10:spec-doctor-maintenance.md:66")
    }
    fn cleanup(
        &self,
        _request: &wefton_feature_ports::maintenance::CleanupRequest,
    ) -> Result<
        wefton_feature_ports::maintenance::DiagnosticReport,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "use n01_obligations::cleanup_retry".into(),
            details: Default::default(),
        })
    }
    fn schedule_maintenance(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_feature_ports::maintenance::ScheduledMaintenance,
        wefton_foundation::core_error::WeftonError,
    > {
        schedule_maintenance_if_due(self, _project_id, self.clock.now())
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
        todo!("B2-E-ports-1")
    }
}

pub fn construct(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_feature_ports::compose::{BoundService, ServiceSlot, bind_service, bound_service};
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    let missing = |name: &str| WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: format!("{name} service is not bound"),
        details: Default::default(),
    };
    let agents = match bound_service(services, ServiceSlot::Agents)? {
        BoundService::Agents(value) => value,
        _ => return Err(missing("agents")),
    };
    let messages = match bound_service(services, ServiceSlot::Messages)? {
        BoundService::Messages(value) => value,
        _ => return Err(missing("messages")),
    };
    let coordinator = maintenance_coordinator(
        state.state.clone(),
        execution.process.clone(),
        agents,
        (
            services.clone(),
            services.clone(),
            execution.probe.clone(),
            messages,
        ),
        services.clone(),
        services.clone(),
        services.clone(),
        execution.clock.clone(),
    )
    .with_data_dir(state.data_dir.clone());
    bind_service(
        services,
        BoundService::Maintenance(std::sync::Arc::new(coordinator)),
    )
}
