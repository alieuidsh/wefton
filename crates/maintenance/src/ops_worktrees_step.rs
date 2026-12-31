use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonNumber, JsonValue};

pub const NO_PROJECT_NOTICE: &str =
    "worktrees: skipped, no project given / 工作樹：未指定專案，已略過";

pub struct WorktreesStep;

fn report_kept_tasks(
    fields: &mut BTreeMap<String, JsonValue>,
    ids: &std::collections::BTreeSet<String>,
) {
    if ids.is_empty() {
        return;
    }
    const MAX_DETAILS: usize = 16;
    const MAX_ID_CHARS: usize = 128;
    let mut truncated = ids.len() > MAX_DETAILS;
    let tasks = ids
        .iter()
        .take(MAX_DETAILS)
        .map(|id| {
            let mut chars = id.chars();
            let name = chars.by_ref().take(MAX_ID_CHARS).collect();
            truncated |= chars.next().is_some();
            JsonValue::Object(BTreeMap::from([
                ("taskId".into(), JsonValue::String(name)),
                (
                    "reason".into(),
                    JsonValue::String("worktree_task_invalid".into()),
                ),
            ]))
        })
        .collect();
    fields.insert(
        "keptTaskCount".into(),
        JsonValue::Number(JsonNumber::Unsigned(ids.len() as u64)),
    );
    fields.insert("keptTasks".into(), JsonValue::Array(tasks));
    if truncated {
        fields.insert("keptTasksTruncated".into(), JsonValue::Bool(true));
    }
}

impl crate::ops_maintenance_steps::MaintenanceStep for WorktreesStep {
    fn name(&self) -> &'static str {
        "worktrees"
    }
    fn scope(&self) -> crate::ops_maintenance_steps::StepScope {
        crate::ops_maintenance_steps::StepScope::Project
    }
    fn skip_notice(&self) -> Option<&'static str> {
        Some(NO_PROJECT_NOTICE)
    }
    fn run(
        &self,
        ctx: &crate::ops_maintenance_steps::StepContext<'_>,
    ) -> crate::ops_maintenance_steps::StepOutcome {
        use crate::ops_maintenance_steps::StepOutcome;
        let services = ctx.coordinator;
        let project_id = ctx.request.project_id.clone().unwrap_or_default();
        if ctx.request.project_id.is_none() {
            return StepOutcome::success(BTreeMap::from([(
                "notice".into(),
                JsonValue::String(NO_PROJECT_NOTICE.into()),
            )]));
        }
        let Some(engine) = ctx.engine else {
            return StepOutcome::failure(&wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Unsupported,
                message: "worktrees step needs the isolation engine".into(),
                details: BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("engine_unavailable".into()),
                )]),
            });
        };
        let result = (|| {
            let project = crate::ops_retention_data::project_with_effective_limits(
                services._projects.as_ref(),
                &project_id,
            )?;
            let request = crate::ops_retention_host::HostRetentionRequest {
                data_dir: ctx.request.data_dir.clone(),
                project,
                actor: ctx.request.actor.clone(),
                dry_run: ctx.request.dry_run,
                include: vec![crate::ops_retention_host::PruneTarget::Worktrees],
                host_root: None,
                lock_held: false,
                now: ctx.request.now,
            };
            let host = crate::ops_retention_host::prune_host_resources(
                services._state.as_ref(),
                services._process.as_ref(),
                engine,
                services._agents.as_ref(),
                &request,
            )?;
            #[cfg(target_os = "linux")]
            let targets = if ctx.request.dry_run {
                wefton_state_ports::filesystem::CargoTargetsPruneOutcome::default()
            } else {
                services._state.filesystem().prune_cargo_targets(
                    &request.data_dir,
                    &request.project.id,
                    crate::ops_retention_data::cargo_cache_settings(
                        services._projects.as_ref(),
                        &request.project.id,
                    )?,
                )?
            };
            #[cfg(not(target_os = "linux"))]
            let targets: wefton_state_ports::filesystem::CargoTargetsPruneOutcome =
                wefton_state_ports::filesystem::CargoTargetsPruneOutcome::default();
            Ok((host, targets))
        })();
        match result {
            Ok((host, targets)) => {
                let mut reasons = std::collections::BTreeSet::new();
                let (mut removed, mut kept, mut failed) = (0_u64, 0_u64, 0_u64);
                let mut fields = BTreeMap::new();
                for outcome in host.counts.values() {
                    if let crate::ops_retention_host::HostStepOutcome::Worktrees(worktrees) =
                        outcome
                    {
                        removed += worktrees.removed.len() as u64;
                        kept += worktrees.kept.len() as u64;
                        failed += worktrees.failed.len() as u64;
                        report_kept_tasks(&mut fields, &worktrees.kept_tasks);
                        for failure in &worktrees.failed {
                            if reasons.len() < 16 {
                                reasons
                                    .insert(failure.reason.chars().take(128).collect::<String>());
                            }
                        }
                    }
                }
                fields.extend([
                    ("dryRun".into(), JsonValue::Bool(host.dry_run)),
                    (
                        "removed".into(),
                        JsonValue::Number(JsonNumber::Unsigned(removed)),
                    ),
                    ("kept".into(), JsonValue::Number(JsonNumber::Unsigned(kept))),
                    (
                        "failed".into(),
                        JsonValue::Number(JsonNumber::Unsigned(failed)),
                    ),
                ]);
                if host.counts.values().any(|part| matches!(part,
                    crate::ops_retention_host::HostStepOutcome::Worktrees(trees)
                    if trees.kept.iter().any(|tree| tree.reason == crate::ops_retention_host::WorktreeKeptReason::StagedChanges))) {
                    fields.insert("notice".into(), JsonValue::String("staged-changes: kept copies with work only in the Git index / 已保留僅在 Git 暫存區有變更的副本".into()));
                }
                if !reasons.is_empty() {
                    fields.insert(
                        "reason".into(),
                        JsonValue::String(reasons.into_iter().collect::<Vec<_>>().join(", ")),
                    );
                }
                if !targets.removed.is_empty() {
                    fields.insert(
                        "cargoTargetsRemoved".into(),
                        JsonValue::Array(
                            targets.removed.into_iter().map(JsonValue::String).collect(),
                        ),
                    );
                }
                if targets.deferred_bytes > 0 {
                    fields.insert(
                        "cargoTargetsDeferredBytes".into(),
                        JsonValue::Number(JsonNumber::Unsigned(targets.deferred_bytes)),
                    );
                }
                StepOutcome {
                    ok: failed == 0,
                    fails_run: true,
                    fields,
                }
            }
            Err(error) => StepOutcome::failure(&error),
        }
    }
}
