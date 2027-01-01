#[path = "ops_retention_apply.rs"]
mod apply;
#[path = "ops_retention_batch.rs"]
mod batch;
#[path = "ops_retention_dispatch.rs"]
mod dispatch;
#[path = "ops_retention_prune.rs"]
mod prune;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetentionSkip {
    FilesystemBoundaryUnavailable,
    MaintenanceRunning,
    ProjectStoreUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetentionCount {
    pub records: u64,
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub expired: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HomeRemovalReason {
    OtherProject,
    Retired,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentHomeCount {
    pub runtime: String,
    pub records: u64,
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub reason: Option<crate::ops_retention_data::HomeRemovalReason>,
    pub cache_bytes_before: Option<u64>,
    pub cache_bytes_removed: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeHomeCount {
    pub agents: u64,
    pub records: u64,
    pub bytes_before: u64,
    pub bytes_after: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginStateCount {
    pub records: u64,
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub by_runtime: std::collections::BTreeMap<String, crate::ops_retention_data::RuntimeHomeCount>,
    pub by_agent: std::collections::BTreeMap<String, crate::ops_retention_data::AgentHomeCount>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataRetentionResult {
    pub dry_run: bool,
    pub skipped: Option<crate::ops_retention_data::RetentionSkip>,
    pub reason: Option<String>,
    pub counts: std::collections::BTreeMap<String, crate::ops_retention_data::RetentionCount>,
    pub plugin_state: Option<crate::ops_retention_data::PluginStateCount>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DataRetentionRequest {
    pub data_dir: std::path::PathBuf,
    pub project: wefton_feature_ports::projects::ProjectRecord,
    pub actor: String,
    pub dry_run: bool,
    pub now: std::time::SystemTime,
}

pub(crate) fn retention_busy(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    agent: &str,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::Bounded;
    if store
        .get("runner-running", &format!("{project}:{agent}"))?
        .is_some()
    {
        return Ok(true);
    }
    // Same running/starting witnesses as seat_activity. Maintenance needs
    // to distinguish a positive witness from an incomplete scan.
    let running = store.list_bounded(
        "runs",
        &|row| {
            let field = |key: &str| match row.fields.get(key) {
                Some(JsonValue::String(value)) => Some(value.as_str()),
                _ => None,
            };
            field("projectId") == Some(project)
                && field("agentId") == Some(agent)
                && matches!(field("status"), Some("running" | "starting") | None)
        },
        1,
        100_000,
    )?;
    match running {
        Bounded::Complete(rows) if rows.is_empty() => Ok(false),
        Bounded::Complete(rows)
            if rows
                .iter()
                .any(|row| !matches!(row.fields.get("status"), Some(JsonValue::String(_)))) =>
        {
            Err(unavailable("retention_run_invalid"))
        }
        Bounded::Exceeded {
            matches_seen: 0, ..
        } => Err(unavailable("retention_activity_incomplete")),
        _ => Ok(true),
    }
}

pub fn busy_agent_ids(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
) -> Result<std::collections::BTreeSet<String>, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::Bounded;

    let store = state.project_store(project_id)?;
    let Bounded::Complete(agents) = store.list_bounded(
        "agents",
        &|row| matches!(row.fields.get("projectId"), Some(JsonValue::String(id)) if id == project_id),
        1024,
        100_000,
    )?
    else {
        return Err(unavailable("agent_scan_limit"));
    };
    let mut busy = std::collections::BTreeSet::new();
    for agent in agents {
        if retention_busy(store, project_id, &agent.id)? {
            busy.insert(agent.id);
        }
    }
    Ok(busy)
}

pub(crate) fn unavailable(reason: &str) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "Data retention cannot safely determine eligibility".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(reason.into()),
        )]),
    }
}

#[path = "ops_retention_reply.rs"]
mod reply_evidence;

/// Projects whose last complete reply inventory could not meet the size cap
/// because the remaining replies were protected.
pub fn reply_retention_protected_projects(
    store: &dyn wefton_state_ports::store::StorePort,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::Bounded;
    const MAX_PROJECTS: usize = 32_768;
    let Bounded::Complete(rows) = store.list_bounded(
        reply_evidence::STATE,
        &|row| {
            wefton_feature_ports::messages::reply_evidence::valid_id(&row.id)
                && row.fields.get(reply_evidence::CAP_PROTECTED) == Some(&JsonValue::Bool(true))
        },
        MAX_PROJECTS,
        MAX_PROJECTS,
    )?
    else {
        return Err(unavailable("retention_reply_report_limit"));
    };
    let mut projects: Vec<_> = rows.into_iter().map(|row| row.id).collect();
    projects.sort_unstable();
    Ok(projects)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PruneScope {
    Manual,
    Scheduled,
}

pub fn prune_data_dir(
    state: &dyn wefton_state_ports::store::StatePorts,
    agents: &dyn wefton_feature_ports::agents::AgentService,
    request: &crate::ops_retention_data::DataRetentionRequest,
) -> Result<
    crate::ops_retention_data::DataRetentionResult,
    wefton_foundation::core_error::WeftonError,
> {
    prune_with_boundary(state, agents, request, false, PruneScope::Manual)
}

pub(crate) fn prune_scheduled_data_dir(
    state: &dyn wefton_state_ports::store::StatePorts,
    agents: &dyn wefton_feature_ports::agents::AgentService,
    request: &DataRetentionRequest,
) -> Result<DataRetentionResult, wefton_foundation::core_error::WeftonError> {
    prune_with_boundary(state, agents, request, false, PruneScope::Scheduled)
}

pub(crate) fn prune_scheduled_host_data_dir(
    state: &dyn wefton_state_ports::store::StatePorts,
    agents: &dyn wefton_feature_ports::agents::AgentService,
    request: &DataRetentionRequest,
) -> Result<DataRetentionResult, wefton_foundation::core_error::WeftonError> {
    prune_with_boundary(
        state,
        agents,
        request,
        !request.dry_run,
        PruneScope::Scheduled,
    )
}

fn prune_with_boundary(
    state: &dyn wefton_state_ports::store::StatePorts,
    agents: &dyn wefton_feature_ports::agents::AgentService,
    request: &DataRetentionRequest,
    lock_maintenance: bool,
    scope: PruneScope,
) -> Result<DataRetentionResult, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::ErrorCode;
    use wefton_state_ports::filesystem::AcquisitionRequest;

    let acquire = || {
        let pin = state.filesystem().checked_path(&request.data_dir, false)?;
        let identity = pin
            .identity()
            .ok_or_else(|| unavailable("retention_root_identity_unavailable"))?;
        pin.check_parents()?;
        pin.check()?;
        let boundary = state.filesystem().acquire(&AcquisitionRequest {
            registered_source: request.data_dir.clone(),
            authorized_identity: identity,
        })?;
        if let Err(error) = pin.check().and_then(|()| pin.check_parents()) {
            let _ = boundary.close();
            return Err(error);
        }
        Ok::<_, wefton_foundation::core_error::WeftonError>(boundary)
    };
    let boundary = match acquire() {
        Ok(boundary) => boundary,
        Err(error) if error.code == ErrorCode::Unsupported => {
            return Ok(DataRetentionResult {
                dry_run: request.dry_run,
                skipped: Some(RetentionSkip::FilesystemBoundaryUnavailable),
                reason: Some(error.message),
                counts: std::collections::BTreeMap::new(),
                plugin_state: None,
            });
        }
        Err(error) => return Err(error),
    };
    let lock = if lock_maintenance {
        let mut options = wefton_state_ports::store::default_lock_options();
        options.timeout = std::time::Duration::ZERO;
        match state
            .store()
            .acquire_file_lock(&request.data_dir.join("maintenance.lock"), &options)
        {
            Ok(lock) => Some(lock),
            Err(error) if is_lock_timeout(&error) => {
                boundary.close()?;
                return Ok(DataRetentionResult {
                    dry_run: request.dry_run,
                    skipped: Some(RetentionSkip::MaintenanceRunning),
                    reason: Some("maintenance_running".into()),
                    counts: std::collections::BTreeMap::new(),
                    plugin_state: None,
                });
            }
            Err(error) => {
                let _ = boundary.close();
                return Err(error);
            }
        }
    } else {
        None
    };
    let work = || {
        let mut inventory = prune::Inventory::new(scope);
        let (candidates, kept) =
            prune::candidates(state, boundary.as_ref(), request, &mut inventory)?;
        let (report_files, report_kept, unknown_owner) = if scope == PruneScope::Manual {
            prune::report_candidates(state, boundary.as_ref(), request)?
        } else {
            (Vec::new(), prune::Tally::new(), 0)
        };
        let mut protected = batch::protected(state, request)?;
        let store = state.project_store(&request.project.id)?;
        if !protected && !request.dry_run && scope == PruneScope::Manual {
            crate::ops_retention_removal::recover_manual(store, boundary.as_ref())?;
        }
        let mut split = if protected {
            apply::Split {
                removed: prune::Tally::new(),
                kept: prune::tally_candidates(&candidates)?,
            }
        } else {
            let mut split = apply::apply(
                state,
                agents,
                boundary.as_ref(),
                request,
                &candidates,
                scope,
            )?;
            let reports = |pending| {
                if pending {
                    protected = true;
                    Ok(apply::Split::default())
                } else {
                    apply::apply_reports(state, boundary.as_ref(), request, &report_files)
                }
            };
            if !report_files.is_empty() {
                let mut reports = reports;
                split.merge(if request.dry_run {
                    reports(false)?
                } else {
                    batch::guarded(state, request, reports)?
                })?;
            }
            split
        };
        if scope == PruneScope::Manual {
            split.merge(reply_evidence::prune(
                state,
                boundary.as_ref(),
                request,
                protected,
            )?)?;
            split.merge(dispatch::prune_dispatch_packs(
                state,
                boundary.as_ref(),
                agents,
                request,
                protected,
            )?)?;
        } else if !protected && !request.dry_run {
            inventory.checkpoint(store)?;
        }
        // Certain removals above stand; the pass itself is not done
        // while one file could not be verified.
        if !request.dry_run
            && let Some(fault) = inventory.take_fault()
        {
            return Err(fault);
        }
        let mut kept = kept;
        for (category, count) in report_kept {
            prune::bump(&mut kept, &category, count)?;
        }
        if protected {
            for file in &report_files {
                prune::bump(&mut kept, file.class, 1)?;
            }
        }
        Ok::<_, wefton_foundation::core_error::WeftonError>((split, kept, protected, unknown_owner))
    };
    let (mut split, kept, protected, unknown_owner) = match work() {
        Ok(done) => done,
        Err(error) => {
            if let Some(lock) = lock {
                let _ = lock.release();
            }
            let _ = boundary.close();
            return Err(error);
        }
    };
    if let Some(lock) = lock
        && let Err(error) = lock.release()
    {
        let _ = boundary.close();
        return Err(error);
    }
    boundary.close()?;
    for (category, count) in kept {
        prune::bump(&mut split.kept, &category, count)?;
    }
    let mut counts = category_counts(&split)?;
    counts.insert("reports.unknown_owner".into(), record_count(unknown_owner));
    Ok(DataRetentionResult {
        dry_run: request.dry_run,
        skipped: None,
        reason: protected.then(|| "audit_pending".into()),
        counts,
        plugin_state: None,
    })
}

fn is_lock_timeout(error: &wefton_foundation::core_error::WeftonError) -> bool {
    use wefton_foundation::core_error::JsonValue;
    matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "lock_timeout")
}

fn record_count(records: u64) -> RetentionCount {
    RetentionCount {
        records,
        bytes_before: 0,
        bytes_after: 0,
        expired: None,
    }
}

fn category_counts(
    split: &apply::Split,
) -> Result<
    std::collections::BTreeMap<String, RetentionCount>,
    wefton_foundation::core_error::WeftonError,
> {
    let mut counts = std::collections::BTreeMap::new();
    let (mut pruned, mut kept) = (0_u64, 0_u64);
    for (category, _) in prune::CATEGORY_RULES {
        let category_pruned = split.removed.get(category).copied().unwrap_or(0);
        let category_kept = split.kept.get(category).copied().unwrap_or(0);
        counts.insert(format!("{category}.pruned"), record_count(category_pruned));
        counts.insert(format!("{category}.kept"), record_count(category_kept));
        pruned = pruned
            .checked_add(category_pruned)
            .ok_or_else(|| unavailable("retention_count_out_of_range"))?;
        kept = kept
            .checked_add(category_kept)
            .ok_or_else(|| unavailable("retention_count_out_of_range"))?;
    }
    let replies = reply_evidence::RULE;
    let has_replies = split.kept.contains_key(replies.0) || split.removed.contains_key(replies.0);
    for (category, _, _) in prune::REPORT_CLASS_RULES
        .into_iter()
        .chain(has_replies.then_some(replies))
        .chain([("dispatch_packs", "", "")])
    {
        let category_pruned = split.removed.get(category).copied().unwrap_or(0);
        let category_kept = split.kept.get(category).copied().unwrap_or(0);
        counts.insert(format!("{category}.pruned"), record_count(category_pruned));
        counts.insert(format!("{category}.kept"), record_count(category_kept));
        pruned = pruned
            .checked_add(category_pruned)
            .ok_or_else(|| unavailable("retention_count_out_of_range"))?;
        kept = kept
            .checked_add(category_kept)
            .ok_or_else(|| unavailable("retention_count_out_of_range"))?;
    }
    counts.insert("pruned".into(), record_count(pruned));
    counts.insert("kept".into(), record_count(kept));
    Ok(counts)
}

pub fn run_retention_prune(
    state: &dyn wefton_state_ports::store::StatePorts,
    agents: &dyn wefton_feature_ports::agents::AgentService,
    request: &crate::ops_retention_data::DataRetentionRequest,
) -> Result<
    crate::ops_retention_data::DataRetentionResult,
    wefton_foundation::core_error::WeftonError,
> {
    let scope = if matches!(
        request.actor.as_str(),
        "system:runner" | "system:maintenance"
    ) {
        PruneScope::Scheduled
    } else {
        PruneScope::Manual
    };
    prune_with_boundary(state, agents, request, !request.dry_run, scope)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectPruneRequest {
    pub data_dir: std::path::PathBuf,
    pub project_id: String,
    pub actor: String,
    pub now: std::time::SystemTime,
}

fn translate_retention_error(
    error: wefton_foundation::core_error::WeftonError,
) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::JsonValue;
    if !matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "retention_invalid")
    {
        return error;
    }
    let mut translated = unavailable("retention_policy_invalid");
    if let Some(key) = error.details.get("key") {
        translated.details.insert("key".into(), key.clone());
    }
    translated
}

/// The build cache sizes this project's limits ask for.
#[cfg(target_os = "linux")]
pub(crate) fn cargo_cache_settings(
    projects: &dyn wefton_feature_ports::projects::ProjectService,
    project_id: &str,
) -> Result<
    wefton_state_ports::filesystem::CargoCacheSettings,
    wefton_foundation::core_error::WeftonError,
> {
    let limits = projects.effective_project_limits(project_id)?;
    let retention = wefton_policy_rules::policy_limits::retention_limits_of(&limits)?;
    let (project_bytes, total_bytes, project_entries) =
        wefton_policy_rules::policy_limits::cargo_cache_settings(&retention);
    Ok(wefton_state_ports::filesystem::CargoCacheSettings {
        project_bytes,
        total_bytes,
        project_entries,
    })
}

pub fn project_with_effective_limits(
    projects: &dyn wefton_feature_ports::projects::ProjectService,
    project_id: &str,
) -> Result<wefton_feature_ports::projects::ProjectRecord, wefton_foundation::core_error::WeftonError>
{
    use wefton_foundation::core_error::JsonValue;
    let mut project = projects.get_project(project_id)?;
    let limits = projects
        .effective_project_limits(project_id)
        .map_err(translate_retention_error)?;
    let supplied = |key: &str| match &limits {
        JsonValue::Object(map) => match map.get("retention") {
            Some(JsonValue::Object(retention)) => retention.contains_key(key),
            _ => false,
        },
        _ => false,
    };
    if !(supplied("run_log_days")
        && supplied("temp_days")
        && supplied("reports_days")
        && supplied("reports_max_mb")
        && supplied("review_copies_retained_days")
        && supplied("review_copies_retained_max_mb"))
    {
        return Err(unavailable("retention_policy_invalid"));
    }

    let probe = DataRetentionRequest {
        data_dir: std::path::PathBuf::new(),
        project: wefton_feature_ports::projects::ProjectRecord {
            id: project.id.clone(),
            name: project.name.clone(),
            repo: project.repo.clone(),
            policy: JsonValue::Object(std::collections::BTreeMap::from([(
                "limits".into(),
                limits.clone(),
            )])),
            created_at: project.created_at,
        },
        actor: String::new(),
        dry_run: true,
        now: std::time::UNIX_EPOCH,
    };
    for key in [
        "run_log_days",
        "temp_days",
        "reports_days",
        "reports_max_mb",
        "review_copies_retained_days",
        "review_copies_retained_max_mb",
    ] {
        prune::limit_for_key(&probe, key)?;
    }
    let mut policy = match std::mem::replace(&mut project.policy, JsonValue::Null) {
        JsonValue::Object(policy) => policy,
        JsonValue::Null => std::collections::BTreeMap::new(),
        _ => return Err(unavailable("retention_policy_invalid")),
    };
    policy.insert("limits".into(), limits);
    project.policy = JsonValue::Object(policy);
    Ok(project)
}

/// Pruning and cleanup wait for the leader like a maintenance pass does;
/// see `authorize_scope_leader` for the contract (no role fallback: an
/// expired holder renews, a released or taken seat is refused).
pub(crate) use crate::ops_maintenance::authorize_scope_leader as authorize_scoped_leader;

pub fn prune_project_data(
    state: &dyn wefton_state_ports::store::StatePorts,
    agents: &dyn wefton_feature_ports::agents::AgentService,
    projects: &dyn wefton_feature_ports::projects::ProjectService,
    request: &ProjectPruneRequest,
) -> Result<DataRetentionResult, wefton_foundation::core_error::WeftonError> {
    authorize_scoped_leader(
        state,
        agents,
        Some(&request.project_id),
        &request.actor,
        request.now,
        "prune",
    )?;
    let project = project_with_effective_limits(projects, &request.project_id)?;
    let request = DataRetentionRequest {
        data_dir: request.data_dir.clone(),
        project,
        actor: request.actor.clone(),
        dry_run: false,
        now: request.now,
    };
    let result = run_retention_prune(state, agents, &request)?;
    if result.skipped.is_none() {
        record_prune_summary(state, &request, &result, "prune")?;
    }
    Ok(result)
}

pub(crate) fn record_prune_summary(
    state: &dyn wefton_state_ports::store::StatePorts,
    request: &DataRetentionRequest,
    result: &DataRetentionResult,
    trigger: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let number = |value| JsonValue::Number(JsonNumber::Unsigned(value));
    let mut categories = std::collections::BTreeMap::new();
    for (category, rule) in prune::CATEGORY_RULES
        .into_iter()
        .chain(prune::REPORT_CLASS_RULES.map(|(category, rule, _)| (category, rule)))
        .chain([("dispatch_packs", "run_log_days")])
    {
        let count = |suffix| {
            result
                .counts
                .get(&format!("{category}.{suffix}"))
                .map(|entry| entry.records)
                .ok_or_else(|| unavailable("retention_counts_missing"))
        };
        let pruned = count("pruned")?;
        let kept = count("kept")?;
        let before = pruned
            .checked_add(kept)
            .ok_or_else(|| unavailable("retention_count_out_of_range"))?;
        categories.insert(
            category.into(),
            JsonValue::Object(
                [
                    ("rule".into(), JsonValue::String(rule.into())),
                    ("days".into(), number(prune::limit_for_key(request, rule)?)),
                    ("countBefore".into(), number(before)),
                    ("countAfter".into(), number(kept)),
                    ("pruned".into(), number(pruned)),
                ]
                .into(),
            ),
        );
    }

    let unknown_owner = result
        .counts
        .get("reports.unknown_owner")
        .map(|entry| entry.records)
        .unwrap_or(0);
    let mut data: std::collections::BTreeMap<String, JsonValue> = [
        ("categories".into(), JsonValue::Object(categories)),
        ("trigger".into(), JsonValue::String(trigger.into())),
        (
            "reason".into(),
            result
                .reason
                .clone()
                .map_or(JsonValue::Null, JsonValue::String),
        ),
        ("unknownOwnerReports".into(), number(unknown_owner)),
    ]
    .into();
    if trigger == "prune" {
        data.insert("gate".into(), JsonValue::String("B17".into()));
    }
    let event = wefton_state_ports::audit::sanitize_audit_event(
        &request.actor,
        "retention.summary",
        &JsonValue::String(request.project.id.clone()),
        &JsonValue::Null,
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    state.audit().append(&event, &mut |_| {})?;
    Ok(())
}
