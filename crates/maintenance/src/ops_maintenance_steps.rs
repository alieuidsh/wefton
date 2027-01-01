use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepScope {
    Global,
    Project,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceRunRequest {
    pub data_dir: std::path::PathBuf,
    pub project_id: Option<String>,
    pub actor: String,
    pub apply_models: bool,

    pub dry_run: bool,
    pub kinds: Vec<crate::ops_cleanup::LeftoverKind>,
    pub agent_ids: Option<Vec<String>>,
    pub force: bool,
    pub only: Vec<String>,
    pub now: std::time::SystemTime,
}

pub struct StepContext<'a> {
    pub coordinator: &'a crate::ops_maintenance::MaintenanceCoordinator,
    pub engine: Option<&'a dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    pub request: &'a MaintenanceRunRequest,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StepOutcome {
    pub ok: bool,
    pub fails_run: bool,
    pub fields: BTreeMap<String, JsonValue>,
}

impl StepOutcome {
    pub fn success(fields: BTreeMap<String, JsonValue>) -> Self {
        Self {
            ok: true,
            fails_run: true,
            fields,
        }
    }

    pub fn failure(error: &WeftonError) -> Self {
        let reason = error.details.get("reason").cloned().unwrap_or_else(|| {
            JsonValue::String(wefton_foundation::core_error::error_code_text(error.code))
        });
        Self {
            ok: false,
            fails_run: true,
            fields: BTreeMap::from([
                (
                    "code".into(),
                    JsonValue::String(wefton_foundation::core_error::error_code_text(error.code)),
                ),
                ("reason".into(), reason),
                ("message".into(), JsonValue::String(error.message.clone())),
            ]),
        }
    }
}

pub trait MaintenanceStep {
    fn name(&self) -> &'static str;
    fn scope(&self) -> StepScope;

    fn skip_notice(&self) -> Option<&'static str> {
        None
    }
    fn run(&self, ctx: &StepContext<'_>) -> StepOutcome;
}

pub fn default_steps() -> Vec<Box<dyn MaintenanceStep>> {
    vec![
        Box::new(PruneStep),
        Box::new(CleanupRetryStep),
        Box::new(ModelsSyncStep),
        Box::new(crate::ops_worktrees_step::WorktreesStep),
        Box::new(RuntimeUpdatesStep),
        Box::new(RuntimeInstallStep),
    ]
}

#[derive(Debug, Clone, PartialEq)]
pub struct PartReport {
    pub part: String,
    pub skipped: Option<String>,
    pub outcome: StepOutcome,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MaintenanceRunResult {
    pub parts: Vec<PartReport>,
    pub warnings: Vec<crate::ops_maintenance::MaintenanceWarning>,
    pub dry_run: bool,
}

impl MaintenanceRunResult {
    pub fn ok(&self) -> bool {
        self.parts
            .iter()
            .all(|part| part.outcome.ok || !part.outcome.fails_run)
    }
}

pub fn unknown_part(name: &str, steps: &[Box<dyn MaintenanceStep>]) -> WeftonError {
    let names = steps
        .iter()
        .map(|step| step.name())
        .collect::<Vec<_>>()
        .join(", ");
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!(
            "unknown part for --only: {name} (valid: {names}) / --only 的部分名稱不明：{name}（可用：{names}）"
        ),
        details: [("reason".into(), JsonValue::String("usage_error".into()))].into(),
    }
}

pub fn run_steps(steps: &[Box<dyn MaintenanceStep>], ctx: &StepContext<'_>) -> Vec<PartReport> {
    let only = &ctx.request.only;
    steps
        .iter()
        .filter(|step| {
            !matches!(
                ctx.request.actor.as_str(),
                "system:runner" | "system:maintenance"
            ) || step.name() == "prune"
        })
        .filter(|step| only.is_empty() || only.iter().any(|name| name == step.name()))
        .map(|step| {
            if step.scope() == StepScope::Project && ctx.request.project_id.is_none() {
                let mut fields = BTreeMap::new();
                if let Some(notice) = step.skip_notice() {
                    fields.insert("notice".into(), JsonValue::String(notice.into()));
                }
                PartReport {
                    part: step.name().into(),
                    skipped: Some("no_project".into()),
                    outcome: StepOutcome::success(fields),
                }
            } else {
                PartReport {
                    part: step.name().into(),
                    skipped: None,
                    outcome: step.run(ctx),
                }
            }
        })
        .collect()
}

pub fn run_maintenance(
    coordinator: &crate::ops_maintenance::MaintenanceCoordinator,
    engine: Option<&dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    request: &MaintenanceRunRequest,
    steps: &[Box<dyn MaintenanceStep>],
) -> Result<MaintenanceRunResult, WeftonError> {
    if let Some(name) = request
        .only
        .iter()
        .find(|name| !steps.iter().any(|step| step.name() == name.as_str()))
    {
        return Err(unknown_part(name, steps));
    }
    crate::ops_maintenance::authorize_maintenance_actor(
        coordinator._state.as_ref(),
        coordinator._agents.as_ref(),
        request.project_id.as_deref(),
        &request.actor,
        request.now,
    )?;
    if request.dry_run {
        let mut effective = request.clone();
        effective.apply_models = false;
        let mut read_only_coordinator = coordinator.clone();
        read_only_coordinator._state = std::sync::Arc::new(
            crate::ops_read_only::ReadOnlyStatePorts::new(coordinator._state.clone()),
        );
        let ctx = StepContext {
            coordinator: &read_only_coordinator,
            engine,
            request: &effective,
        };
        return Ok(MaintenanceRunResult {
            parts: run_steps(steps, &ctx),
            warnings: Vec::new(),
            dry_run: true,
        });
    }
    let ctx = StepContext {
        coordinator,
        engine,
        request,
    };
    let warnings = match coordinator.list_refresh.as_ref() {
        Some(refresh) => {
            let mut options = wefton_state_ports::store::default_lock_options();
            options.timeout = std::time::Duration::ZERO;
            match coordinator._state.store().acquire_file_lock(
                &request
                    .data_dir
                    .join(crate::ops_maintenance::maintenance_lock_name()),
                &options,
            ) {
                Ok(lock) => {
                    let mut warnings: Vec<_> =
                        refresh.refresh(&request.data_dir).into_iter().collect();
                    if let Err(error) = lock.release() {
                        warnings.push(refresh_warning(&error.message));
                    }
                    warnings
                }
                Err(error) => vec![refresh_warning(&error.message)],
            }
        }
        None => Vec::new(),
    };
    let result = MaintenanceRunResult {
        parts: run_steps(steps, &ctx),
        warnings,
        dry_run: false,
    };
    if result.ok()
        && let Some(project) = request.project_id.as_deref()
    {
        // Index every completed project pass BEFORE the audit append (every
        // pass kind writes this record; the due-check reads the latest pass
        // of any kind from it). A run without a project records no
        // per-project pass, matching its unscanned audit scope.
        crate::ops_schedule::record_completed_pass(
            coordinator._state.store(),
            project,
            request.now,
        )?;
    }
    let event = run_audit_event(request, &result)?;
    coordinator._state.audit().append(&event, &mut |_| {})?;
    Ok(result)
}

fn refresh_warning(detail: &str) -> crate::ops_maintenance::MaintenanceWarning {
    crate::ops_maintenance::MaintenanceWarning {
        step: "runtime_list".into(),
        code: "runtime_list_offline".into(),
        reason: Some("runtime_list_offline".into()),
        message: format!("maintenance: runtime_list_offline ({detail})"),
    }
}

pub fn run_audit_event(
    request: &MaintenanceRunRequest,
    result: &MaintenanceRunResult,
) -> Result<wefton_state_ports::audit::SanitizedAuditEvent, WeftonError> {
    let parts = result
        .parts
        .iter()
        .map(|part| {
            let mut fields = BTreeMap::from([
                ("part".into(), JsonValue::String(part.part.clone())),
                ("ok".into(), JsonValue::Bool(part.outcome.ok)),
                (
                    "skipped".into(),
                    part.skipped
                        .clone()
                        .map_or(JsonValue::Null, JsonValue::String),
                ),
            ]);
            if !part.outcome.ok
                && let Some(reason) = part.outcome.fields.get("reason")
            {
                fields.insert("reason".into(), reason.clone());
            }
            JsonValue::Object(fields)
        })
        .collect();
    wefton_state_ports::audit::sanitize_audit_event(
        &request.actor,
        "maintenance.pass",
        &request
            .project_id
            .clone()
            .map_or(JsonValue::Null, JsonValue::String),
        &JsonValue::Null,
        &JsonValue::Object(BTreeMap::from([
            (
                "gate".into(),
                JsonValue::String(crate::ops_maintenance::MAINTENANCE_GATE.into()),
            ),
            ("actor".into(), JsonValue::String(request.actor.clone())),
            ("ok".into(), JsonValue::Bool(result.ok())),
            ("parts".into(), JsonValue::Array(parts)),
        ])),
        &wefton_foundation::redact::held_value_registry(),
    )
}

fn count(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

pub struct PruneStep;

impl MaintenanceStep for PruneStep {
    fn name(&self) -> &'static str {
        "prune"
    }
    fn scope(&self) -> StepScope {
        StepScope::Project
    }
    fn run(&self, ctx: &StepContext<'_>) -> StepOutcome {
        use crate::ops_retention_data as retention;
        let services = ctx.coordinator;
        let project_id = ctx.request.project_id.clone().unwrap_or_default();
        let result = (|| {
            let project =
                retention::project_with_effective_limits(services._projects.as_ref(), &project_id)?;
            let request = retention::DataRetentionRequest {
                data_dir: ctx.request.data_dir.clone(),
                project,
                actor: ctx.request.actor.clone(),
                dry_run: ctx.request.dry_run,
                now: ctx.request.now,
            };
            let data = retention::run_retention_prune(
                services._state.as_ref(),
                services._agents.as_ref(),
                &request,
            )?;
            if data.skipped.is_some()
                && matches!(
                    ctx.request.actor.as_str(),
                    "system:runner" | "system:maintenance"
                )
            {
                return Err(retention::unavailable("scheduled_prune_incomplete"));
            }
            if !ctx.request.dry_run && data.skipped.is_none() {
                retention::record_prune_summary(
                    services._state.as_ref(),
                    &request,
                    &data,
                    "maintenance",
                )?;
            }
            Ok::<_, WeftonError>(data)
        })();
        match result {
            Ok(data) => {
                let total = |name: &str| data.counts.get(name).map_or(0, |entry| entry.records);
                StepOutcome::success(BTreeMap::from([
                    ("dryRun".into(), JsonValue::Bool(data.dry_run)),
                    (
                        "skipped".into(),
                        data.skipped.as_ref().map_or(JsonValue::Null, |skip| {
                            JsonValue::String(format!("{skip:?}"))
                        }),
                    ),
                    ("pruned".into(), count(total("pruned"))),
                    ("kept".into(), count(total("kept"))),
                ]))
            }
            Err(error) => StepOutcome::failure(&error),
        }
    }
}

struct CleanupRetryStep;

impl MaintenanceStep for CleanupRetryStep {
    fn name(&self) -> &'static str {
        "cleanup"
    }
    fn scope(&self) -> StepScope {
        StepScope::Global
    }
    fn run(&self, ctx: &StepContext<'_>) -> StepOutcome {
        let services = ctx.coordinator;
        let request = crate::ops_cleanup::RemovalRequest {
            data_dir: ctx.request.data_dir.clone(),
            project_id: ctx.request.project_id.clone(),
            actor: ctx.request.actor.clone(),
            force: ctx.request.force,
            agent_ids: ctx.request.agent_ids.clone(),
            kinds: ctx.request.kinds.clone(),
            now: ctx.request.now,
        };
        if ctx.request.dry_run {
            let query = crate::ops_cleanup::LeftoverQuery {
                data_dir: ctx.request.data_dir.clone(),
                project_id: ctx.request.project_id.clone(),
                agent_ids: ctx.request.agent_ids.clone(),
                kinds: ctx.request.kinds.clone(),
            };
            return match crate::ops_cleanup::list_retired_leftovers(
                services._state.as_ref(),
                services._process.as_ref(),
                ctx.engine,
                &query,
            ) {
                Ok(listing) => {
                    // Preview the same Git protections as apply, without taking
                    // locks, recording removal intents or changing the checkout.
                    let mut removed = 0;
                    let mut skipped = listing.skipped.len() as u64;
                    for item in &listing.leftovers {
                        match crate::ops_cleanup::worktree_protection(
                            services._state.as_ref(),
                            services._process.as_ref(),
                            &request,
                            item,
                        ) {
                            Ok(None) => removed += 1,
                            Ok(Some(_)) => skipped += 1,
                            Err(error) => return StepOutcome::failure(&error),
                        }
                    }
                    StepOutcome::success(BTreeMap::from([
                        ("removed".into(), count(removed)),
                        ("skipped".into(), count(skipped)),
                        ("failed".into(), count(0)),
                        ("dryRun".into(), JsonValue::Bool(true)),
                    ]))
                }
                Err(error) => StepOutcome::failure(&error),
            };
        }
        match crate::n01_obligations::cleanup_retry(
            services._state.as_ref(),
            services._process.as_ref(),
            ctx.engine,
            services._agents.as_ref(),
            &request,
        ) {
            Ok(result) => {
                let mut fields = BTreeMap::from([
                    ("removed".into(), count(result.removed.len() as u64)),
                    ("skipped".into(), count(result.skipped.len() as u64)),
                    ("failed".into(), count(result.failed)),
                ]);
                // Where force-removed uncommitted work survives, so the
                // report names it beside the counts.
                let kept: Vec<JsonValue> = result
                    .removed
                    .iter()
                    .flat_map(|removed| removed.kept.iter())
                    .chain(&result.failed_kept)
                    .cloned()
                    .map(JsonValue::String)
                    .collect();
                if !kept.is_empty() {
                    fields.insert("keptRefs".into(), JsonValue::Array(kept));
                }
                StepOutcome {
                    ok: result.failed == 0,
                    fails_run: true,
                    fields,
                }
            }
            Err(error) => StepOutcome::failure(&error),
        }
    }
}

struct ModelsSyncStep;

impl MaintenanceStep for ModelsSyncStep {
    fn name(&self) -> &'static str {
        "models"
    }
    fn scope(&self) -> StepScope {
        StepScope::Global
    }
    fn run(&self, ctx: &StepContext<'_>) -> StepOutcome {
        let services = ctx.coordinator;
        let mut preview = None;
        let synced = if ctx.request.apply_models && !ctx.request.dry_run {
            services
                ._models
                .sync(&wefton_feature_ports::models::SyncRequest {
                    project_id: ctx.request.project_id.clone().unwrap_or_default(),
                    actor: ctx.request.actor.clone(),
                    apply: true,
                    dry_run: false,
                    now: ctx.request.now,
                    mark_reminded: ctx.request.project_id.is_some(),
                    verbose: false,
                    automatic_trigger: None,
                    per_runtime_discovery: false,
                })
        } else {
            services
                ._models
                .preview_sync(
                    ctx.request.project_id.as_deref(),
                    &ctx.request.actor,
                    ctx.request.dry_run,
                )
                .map(|report| {
                    preview = Some((report.revision, pending_rows(report.added, report.updated)));
                    report.summary
                })
        };
        let (summary, warnings) = crate::n01_obligations::model_sync_outcome(synced);
        let mut outcome = match summary {
            Some(summary) => models_fields(services, &summary),
            None => {
                let mut fields = BTreeMap::new();
                if let Some(warning) = warnings.first() {
                    fields.insert("code".into(), JsonValue::String(warning.code.clone()));
                    fields.insert(
                        "reason".into(),
                        warning
                            .reason
                            .clone()
                            .map_or(JsonValue::Null, JsonValue::String),
                    );
                    // Discovery failures can carry the child's stderr tail.
                    let message = match warning.reason.as_deref() {
                        Some("exec_failed") => "model discovery failed",
                        Some("parse_failed") => "model discovery returned no usable catalog",
                        _ => &warning.message,
                    };
                    fields.insert("message".into(), JsonValue::String(message.into()));
                }
                StepOutcome {
                    ok: false,
                    fails_run: true,
                    fields,
                }
            }
        };
        if outcome.ok
            && let Some((revision, pending)) = preview
        {
            outcome.fields.insert("revision".into(), count(revision));
            outcome.fields.insert("pending".into(), pending);
        }
        let only_models = ctx.request.only.len() == 1 && ctx.request.only[0] == "models";
        outcome.fails_run = only_models && !outcome.ok;
        outcome
    }
}

fn pending_rows(
    added: Vec<wefton_feature_ports::models::SpawnCatalogEntry>,
    updated: Vec<wefton_feature_ports::models::SpawnCatalogEntry>,
) -> JsonValue {
    let rows = [("added", added), ("updated", updated)]
        .into_iter()
        .flat_map(|(change, rows)| {
            rows.into_iter().map(move |row| {
                JsonValue::Object(BTreeMap::from([
                    ("change".into(), JsonValue::String(change.into())),
                    ("runtime".into(), JsonValue::String(row.runtime)),
                    ("model".into(), JsonValue::String(row.model)),
                    (
                        "cli_id".into(),
                        row.cli_id.map_or(JsonValue::Null, JsonValue::String),
                    ),
                    (
                        "efforts".into(),
                        JsonValue::Array(row.efforts.into_iter().map(JsonValue::String).collect()),
                    ),
                ]))
            })
        });
    JsonValue::Array(rows.collect())
}

fn models_fields(
    services: &crate::ops_maintenance::MaintenanceCoordinator,
    summary: &wefton_feature_ports::models::ModelSyncSummary,
) -> StepOutcome {
    let counts = &summary.counts;
    let mut fields = BTreeMap::from([
        ("applied".into(), JsonValue::Bool(summary.applied)),
        ("added".into(), count(counts.added)),
        ("updated".into(), count(counts.updated)),
        ("unchanged".into(), count(counts.unchanged)),
        ("notSupported".into(), count(counts.not_supported)),
        ("failed".into(), count(counts.failed)),
        (
            "runtimes".into(),
            JsonValue::Array(
                summary
                    .runtimes
                    .iter()
                    .map(|row| {
                        let mut map = BTreeMap::from([
                            ("runtime".into(), JsonValue::String(row.runtime.clone())),
                            ("status".into(), JsonValue::String(row.status.clone())),
                            ("models".into(), count(row.models)),
                        ]);
                        if let Some(reason) = &row.reason {
                            map.insert("reason".into(), JsonValue::String(reason.clone()));
                        }
                        if let Some(detail) = &row.detail {
                            map.insert("detail".into(), JsonValue::String(detail.clone()));
                        }
                        JsonValue::Object(map)
                    })
                    .collect(),
            ),
        ),
    ]);
    let failed = counts.failed > 0 || summary.error.is_some();
    if let Some(error) = &summary.error {
        fields.insert("error".into(), JsonValue::String(error.clone()));
    }
    if !summary.applied {
        return StepOutcome {
            ok: !failed,
            fails_run: false,
            fields,
        };
    }
    let catalog = (|| {
        let policy = services._models.spawn_model_policy()?;
        let revision = services
            ._state
            .store()
            .get("model-policy", "policy")?
            .map_or(0, |row| row.version);
        Ok::<_, WeftonError>((policy, revision))
    })();
    match catalog {
        Ok((policy, revision)) => {
            let runtime = policy
                .catalog
                .first()
                .map_or("", |row| row.runtime.as_str());
            fields.insert("runtime".into(), JsonValue::String(runtime.into()));
            fields.insert(
                "catalog".into(),
                JsonValue::Array(
                    policy
                        .catalog
                        .iter()
                        .map(|row| {
                            JsonValue::Object(BTreeMap::from([
                                ("runtime".into(), JsonValue::String(row.runtime.clone())),
                                ("model".into(), JsonValue::String(row.model.clone())),
                                (
                                    "cli_id".into(),
                                    row.cli_id
                                        .clone()
                                        .map_or(JsonValue::Null, JsonValue::String),
                                ),
                            ]))
                        })
                        .collect(),
                ),
            );
            fields.insert("revision".into(), count(revision));
            StepOutcome {
                ok: !failed,
                fails_run: false,
                fields,
            }
        }
        Err(error) => {
            let mut outcome = StepOutcome::failure(&error);
            outcome.fields.extend(fields);
            outcome
        }
    }
}

struct RuntimeUpdatesStep;

impl MaintenanceStep for RuntimeUpdatesStep {
    fn name(&self) -> &'static str {
        "runtime-updates"
    }
    fn scope(&self) -> StepScope {
        StepScope::Global
    }
    fn run(&self, ctx: &StepContext<'_>) -> StepOutcome {
        let Some(checker) = ctx.coordinator.runtime_updates.as_ref() else {
            return StepOutcome {
                ok: true,
                fails_run: false,
                fields: BTreeMap::from([
                    ("rows".into(), JsonValue::Array(Vec::new())),
                    ("updatesAvailable".into(), count(0)),
                    ("skipped".into(), JsonValue::String("not_configured".into())),
                ]),
            };
        };
        match checker.check_updates(ctx.coordinator._plugins.as_ref()) {
            Ok(rows) => {
                let updates_available = rows
                    .iter()
                    .filter(|row| {
                        matches!(
                            row,
                            JsonValue::Object(fields)
                                if matches!(fields.get("status"), Some(JsonValue::String(s)) if s == "update_available")
                        )
                    })
                    .count() as u64;
                StepOutcome::success(BTreeMap::from([
                    ("rows".into(), JsonValue::Array(rows)),
                    ("updatesAvailable".into(), count(updates_available)),
                ]))
            }
            Err(error) => StepOutcome {
                fails_run: false,
                ..StepOutcome::failure(&error)
            },
        }
    }
}

pub(crate) struct RuntimeInstallStep;

impl RuntimeInstallStep {
    /// `runtimes.auto_update`, default on. Only an explicit false in the
    /// maintenance project's policy switches installation off.
    pub(crate) fn auto_update(
        projects: &dyn wefton_feature_ports::projects::ProjectService,
        project: Option<&str>,
    ) -> bool {
        let Some(project) = project else {
            return true;
        };
        let limits = projects.effective_project_limits(project);
        let Ok(JsonValue::Object(map)) = limits else {
            return true;
        };
        let Some(JsonValue::Object(runtimes)) = map.get("runtimes") else {
            return true;
        };
        !matches!(runtimes.get("auto_update"), Some(JsonValue::Bool(false)))
    }
}

impl MaintenanceStep for RuntimeInstallStep {
    fn name(&self) -> &'static str {
        "runtime-install"
    }
    fn scope(&self) -> StepScope {
        StepScope::Global
    }
    fn run(&self, ctx: &StepContext<'_>) -> StepOutcome {
        let Some(checker) = ctx.coordinator.runtime_updates.as_ref() else {
            return StepOutcome {
                ok: true,
                fails_run: false,
                fields: BTreeMap::from([
                    ("rows".into(), JsonValue::Array(Vec::new())),
                    ("installed".into(), count(0)),
                    ("skipped".into(), JsonValue::String("not_configured".into())),
                ]),
            };
        };
        let project = ctx.request.project_id.as_deref();
        let dry_run = ctx.request.dry_run;
        let auto_update = Self::auto_update(ctx.coordinator.projects().as_ref(), project);
        if !auto_update {
            return StepOutcome::success(BTreeMap::from([
                ("rows".into(), JsonValue::Array(Vec::new())),
                ("installed".into(), count(0)),
                (
                    "skipped".into(),
                    JsonValue::String("auto_update_off".into()),
                ),
            ]));
        }
        match checker.install_updates(ctx.coordinator._plugins.as_ref(), project, dry_run) {
            Ok(rows) => {
                let installed = rows
                    .iter()
                    .filter(|row| {
                        matches!(
                            row,
                            JsonValue::Object(fields)
                                if matches!(fields.get("installed"), Some(JsonValue::Bool(true)))
                        )
                    })
                    .count() as u64;
                // A new CLI version brings new models: read the model list
                // again once something actually installed.
                let resynced = if installed > 0 && !dry_run {
                    // A host-only install also changes the global catalog.
                    match ctx
                        .coordinator
                        ._models
                        .sync_scheduled(project.unwrap_or_default())
                    {
                        Ok(summary) => JsonValue::String(format!(
                            "models resynced: {} added, {} updated / 已重新讀取模型：新增 {} 個、更新 {} 個",
                            summary.counts.added,
                            summary.counts.updated,
                            summary.counts.added,
                            summary.counts.updated
                        )),
                        Err(error) => JsonValue::String(format!(
                            "model resync failed: {} / 模型重新讀取失敗：{}",
                            error.message, error.message
                        )),
                    }
                } else {
                    JsonValue::Null
                };
                StepOutcome::success(BTreeMap::from([
                    ("rows".into(), JsonValue::Array(rows)),
                    ("installed".into(), count(installed)),
                    ("resynced".into(), resynced),
                ]))
            }
            Err(error) => StepOutcome {
                fails_run: false,
                ..StepOutcome::failure(&error)
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAST: &str = "2000-01-01T00:00:00.000Z";
    const LIVE: &str = "3000-01-01T00:00:00.000Z";

    fn rig(
        holder: Option<(&str, &str, &str)>,
    ) -> (
        wefton_testkit::FakeStatePorts,
        wefton_testkit::agents::FakeAgentService,
    ) {
        use wefton_state_ports::store::StoredRecord;
        let state = wefton_testkit::FakeStatePorts::new();
        for project in ["p", "q"] {
            state.store.seed(
                "projects",
                StoredRecord {
                    id: project.into(),
                    version: 1,
                    fields: BTreeMap::new(),
                },
            );
        }
        // (project, leader, expires): the lease row the gate reads.
        if let Some((project, leader, expires)) = holder {
            let mut fields = BTreeMap::new();
            fields.insert("leaderId".into(), JsonValue::String(leader.into()));
            fields.insert("expiresAt".into(), JsonValue::String(expires.into()));
            state.store.seed(
                "leases",
                StoredRecord {
                    id: project.into(),
                    version: 1,
                    fields,
                },
            );
        }
        let agents = wefton_testkit::agents::FakeAgentService::new();
        let live = holder
            .filter(|(_, _, expires)| *expires == LIVE)
            .map(|(project, leader, _)| (project.to_string(), leader.to_string()));
        agents.on_current_leader(move |project| {
            // Live holders only: an expired row names nobody live.
            Ok(match (&live, project) {
                (Some((owner, leader)), here) if owner == here => Some(leader.clone()),
                _ => None,
            })
        });
        (state, agents)
    }

    fn gate(
        state: &wefton_testkit::FakeStatePorts,
        agents: &wefton_testkit::agents::FakeAgentService,
        actor: &str,
        project: Option<&str>,
    ) -> Result<(), WeftonError> {
        crate::ops_maintenance::authorize_maintenance_actor(
            state,
            agents,
            project,
            actor,
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
        )
    }

    #[test]
    fn maint_gate_passes_person_system_and_live_holder() {
        let (state, agents) = rig(Some(("p", "a1", LIVE)));
        let agents = &agents;
        assert!(gate(&state, agents, "human:owner", Some("p")).is_ok());
        assert!(gate(&state, agents, "system:runner", Some("p")).is_ok());
        assert!(gate(&state, agents, "agent:a1", Some("p")).is_ok());
        // A global call passes for a holder of any in-scope project.
        assert!(gate(&state, agents, "agent:a1", None).is_ok());
    }

    #[test]
    fn maint_gate_refuses_strangers_as_strangers() {
        // No live lease anywhere: roles pass nothing, not even leader.
        let (state, agents) = rig(None);
        for actor in [
            "agent:a1",
            "agent:worker",
            "human:",
            "",
            "system",
            "agent:ghost",
        ] {
            let error = gate(&state, &agents, actor, Some("p")).unwrap_err();
            assert_eq!(error.code, ErrorCode::Forbidden, "{actor}");
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("leader_required".into())),
                "{actor}"
            );
        }
        // A live lease for someone else: leader_required naming the holder.
        let (state, agents) = rig(Some(("p", "other", LIVE)));
        let stale = gate(&state, &agents, "agent:a1", Some("p")).unwrap_err();
        assert_eq!(
            stale.details.get("reason"),
            Some(&JsonValue::String("leader_required".into()))
        );
    }

    #[test]
    fn maint_gate_expired_holder_renews_taken_seat_refuses() {
        // The lease ran out: leader_lease_expired with the renew command.
        let (state, agents) = rig(Some(("p", "a1", PAST)));
        let error = gate(&state, &agents, "agent:a1", Some("p")).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("leader_lease_expired".into()))
        );
        assert!(
            error.message.contains("wefton leader renew"),
            "names the renew command: {}",
            error.message
        );
    }

    #[test]
    fn maint_audit_event_carries_gate_actor_and_parts() {
        let request = MaintenanceRunRequest {
            data_dir: "data".into(),
            project_id: None,
            actor: "agent:a1".into(),
            apply_models: true,
            dry_run: false,
            kinds: Vec::new(),
            agent_ids: None,
            force: false,
            only: Vec::new(),
            now: std::time::UNIX_EPOCH,
        };
        let result = MaintenanceRunResult {
            warnings: vec![],
            dry_run: false,
            parts: vec![
                PartReport {
                    part: "prune".into(),
                    skipped: Some("no_project".into()),
                    outcome: StepOutcome::success(BTreeMap::new()),
                },
                PartReport {
                    part: "models".into(),
                    skipped: None,
                    outcome: StepOutcome {
                        ok: false,
                        fails_run: false,
                        fields: BTreeMap::new(),
                    },
                },
            ],
        };
        assert!(result.ok());
        let event = run_audit_event(&request, &result).unwrap();
        let JsonValue::Object(event) =
            wefton_state_ports::audit::sanitized_audit_event_value(&event)
        else {
            panic!("event is an object");
        };
        assert_eq!(event["actor"], JsonValue::String("agent:a1".into()));
        assert_eq!(
            event["action"],
            JsonValue::String("maintenance.pass".into())
        );
        let JsonValue::Object(data) = &event["data"] else {
            panic!("data is an object");
        };
        assert_eq!(data["gate"], JsonValue::String("MAINT".into()));
        assert_eq!(data["actor"], JsonValue::String("agent:a1".into()));
        let JsonValue::Array(parts) = &data["parts"] else {
            panic!("parts is an array");
        };
        assert_eq!(parts.len(), 2);
    }

    #[test]
    fn default_steps_includes_runtime_updates_step() {
        let steps = default_steps();
        let step = steps
            .iter()
            .find(|s| s.name() == "runtime-updates")
            .expect("runtime-updates step in default_steps");
        assert_eq!(step.scope(), StepScope::Global);
    }

    #[test]
    fn maintenance_refuses_a_model_claim() {
        let state = wefton_testkit::FakeStatePorts::new();
        let agents = wefton_testkit::agents::FakeAgentService::new();
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        crate::ops_maintenance::authorize_maintenance_actor(
            &state,
            &agents,
            None,
            "human:owner",
            now,
        )
        .expect("person maintains");
        for actor in ["model:atlas", "model:"] {
            let error = crate::ops_maintenance::authorize_maintenance_actor(
                &state, &agents, None, actor, now,
            )
            .unwrap_err();
            assert_eq!(
                error.code,
                wefton_foundation::core_error::ErrorCode::Forbidden,
                "a bare model claim maintains nothing"
            );
        }
    }
}
