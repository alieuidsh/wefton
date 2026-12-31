use super::*;

fn scopes(paths: Vec<String>) -> Result<Vec<String>, WeftonError> {
    let mut unique = Vec::new();
    for path in paths {
        let scope = wefton_dispatcher_rules::dependency::scope(&path).ok_or_else(|| {
            usage(&format!(
                "invalid repository path {path} / 無效的儲存庫相對路徑 {path}"
            ))
        })?;
        if !unique.contains(&scope) {
            unique.push(scope);
        }
    }
    Ok(unique)
}

// Scope entries are repository-relative. Convert a translated drive path only
// after establishing that it is inside the recorded repository.
fn relative_scopes(
    paths: Vec<String>,
    root: Option<&std::path::Path>,
) -> Result<Vec<String>, WeftonError> {
    paths
        .into_iter()
        .map(|path| {
            let candidate = std::path::Path::new(&path);
            if candidate.is_absolute() {
                let Some(root) = root else { return Ok(path) };
                let rel = candidate
                    .strip_prefix(root)
                    .map_err(|_| usage("scope is outside the repository / 路徑不在儲存庫內"))?;
                if rel
                    .components()
                    .any(|p| matches!(p, std::path::Component::ParentDir))
                {
                    return Err(usage("scope is outside the repository / 路徑不在儲存庫內"));
                }
                return Ok(rel.to_string_lossy().into_owned());
            }
            Ok(path)
        })
        .collect()
}

fn parse_part(spec: &str) -> Result<Part, WeftonError> {
    let fields: Vec<&str> = spec.split('|').collect();
    if fields.len() < 3 || fields[0].trim().is_empty() {
        return Err(usage(
            "dispatch plan --part must be id|title|file1,file2|dep1,dep2 / --part 格式須為 id|title|file1,file2|dep1,dep2",
        ));
    }
    let split = |text: &str| -> Vec<String> {
        text.split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    };
    let id = fields[0].trim();
    // The "__" prefix is reserved for implicit parts (e.g. the
    // "__files" part built from --file paths). Refusing it here
    // keeps the implicit part id unique, so a user part can never
    // collide with it and swallow or re-queue its files.
    if id.starts_with("__") {
        return Err(usage(&format!(
            "dispatch plan --part id \"{id}\" uses the reserved \"__\" prefix; rename the part (e.g. use \"files\" instead of \"__files\") / --part 的 id「{id}」使用了保留前綴「__」；請重新命名（例如改用「files」而非「__files」）"
        )));
    }
    Ok(Part {
        id: id.into(),
        title: fields[1].trim().into(),
        files: scopes(split(fields[2]))?,
        depends_on: fields.get(3).map(|d| split(d)).unwrap_or_default(),
    })
}

pub(super) fn plan(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(
        argv.get(1..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::DISPATCH_PLAN,
    )?;
    if flags.all("goal").len() + flags.all("task").len() != 1 {
        return Err(usage(USAGE_PLAN));
    }
    let actor = flags.actor(context)?;
    let project_id = flags.project_required(context)?;
    let brief_task_id = flags.value("task").map(str::to_owned);
    let (goal, stored_tier) = if let Some(id) = &brief_task_id {
        with_services(context, Some(&project_id), |set, handles| {
            // One word for one thing: the guide's seat name counts as the actor.
            let actor = canonical_actor_of(handles, &actor, Some(&project_id));
            use wefton_policy_rules::rbac::{Principal, parse_principal};
            match parse_principal(&actor) {
                Principal::Human(_) => {}
                Principal::Agent(agent)
                    if agents_of(handles)?.current_leader(&project_id)?.as_ref()
                        == Some(&agent) => {}
                _ => {
                    return Err(failure(
                        ErrorCode::Forbidden,
                        "Only a human or project leader may plan a stored task / 僅人員或專案領導者可規劃已儲存的任務",
                        "task_show_forbidden",
                    ));
                }
            }
            task_brief_and_tier(set, &project_id, id)
        })?
    } else {
        (
            flags.value("goal").ok_or_else(|| usage(USAGE_PLAN))?.into(),
            None,
        )
    };
    let explicit_tier = flags.value("tier");
    let tier = explicit_tier
        .or(stored_tier.as_deref())
        .unwrap_or(wefton_contracts::dispatch_directives::DEFAULT_TASK_TIER);
    if wefton_contracts::dispatch_directives::tier_level(tier).is_none() {
        return Err(usage(
            "--tier must be T0, T1, T2 or T3 / --tier 須為 T0、T1、T2 或 T3",
        ));
    }
    // Mechanical work uses the existing lowest-cost routing band.
    let routing_tier = Tier::parse(tier).expect("validated tier");
    let brief_sha256 = wefton_messages::task_lifecycle::parse_task_brief(goal.as_bytes())?.sha256;
    let file_paths = flags.all("file");
    let inflight_paths = flags.all("inflight-file");
    let needs_root = file_paths
        .iter()
        .chain(&inflight_paths)
        .any(|p| std::path::Path::new(p).is_absolute());
    let root = if needs_root && wefton_isolation_backends::wsl::detect().is_some() {
        with_services(context, Some(&project_id), |set, _| {
            let (state, _) = inputs_of(set)?;
            let record = state
                .state
                .store()
                .get("projects", &project_id)?
                .ok_or_else(|| usage("project is missing"))?;
            match record.fields.get("repo") {
                Some(JsonValue::String(repo)) => Ok(Some(std::path::PathBuf::from(repo))),
                _ => Err(usage("project repository is missing")),
            }
        })?
    } else {
        None
    };
    let files = scopes(relative_scopes(file_paths, root.as_deref())?)?;
    let est_lines: Option<u32> = match flags.value("est-lines") {
        Some(text) => Some(text.parse().map_err(|_| {
            usage("dispatch plan --est-lines must be a whole number / --est-lines 須為整數")
        })?),
        None => None,
    };
    let mut parts: Vec<Part> = Vec::new();
    for spec in flags.all("part") {
        parts.push(parse_part(&spec)?);
    }
    if parts.is_empty() {
        parts.push(Part {
            id: "main".into(),
            title: String::new(),
            files: files.clone(),
            depends_on: Vec::new(),
        });
    } else if !files.is_empty() {
        // --file paths keep their own conflict detection when --part
        // is also given: paths no part covers become one extra part,
        // so an in-flight overlap on a --file path queues that part
        // instead of being silently dropped.
        let uncovered: Vec<String> = files
            .iter()
            .filter(|file| !parts.iter().any(|part| part.files.contains(file)))
            .cloned()
            .collect();
        if !uncovered.is_empty() {
            parts.push(Part {
                id: "__files".into(),
                title: String::new(),
                files: uncovered,
                depends_on: Vec::new(),
            });
        }
    }
    wefton_dispatcher_rules::dependency::checked_order(&parts).map_err(|reason| usage(&reason))?;
    let inflight = scopes(relative_scopes(inflight_paths, root.as_deref())?)?;
    let cross_vendor = !flags.has("no-cross-vendor");
    let json = flags.has("json");
    let plan_id =
        wefton_foundation::core_ids::opaque_id_text(&wefton_foundation::core_ids::new_id("plan")?)
            .to_owned();
    let _lock = journal::lock(context)?;
    let (needs_reassessment, mut tier_reasons) = size_note(est_lines);
    let tier_reason = if explicit_tier.is_some() {
        "tier selected by caller / 由呼叫者選擇等級"
    } else if stored_tier.is_some() {
        "tier from task record / 使用任務記錄的等級"
    } else {
        "default tier T2 / 預設等級 T2"
    };
    tier_reasons.insert(0, tier_reason.into());
    if tier == "T0" {
        tier_reasons
            .push("T0 uses the lowest-cost routing band / T0 使用最低成本的路由層級".into());
    }
    let (worker, reviewer, dependency, pinned_reviewer, same_vendor_answer) = with_services(
        context,
        flags.project(context).as_deref(),
        |set, handles| {
            let catalog = live_catalog(set, handles, &project_id, "worker")?;
            // The project's answer to "may a vendor review its own
            // work when no other vendor is available": the
            // `review.diversity` setting, read every time a plan is
            // made. An explicit `prefer` is yes, `require` is no,
            // `off` counts as answered, and nothing (or `auto`) is
            // unanswered.
            let stored = inputs_of(set)?
                .0
                .state
                .store()
                .get("projects", &project_id)?
                .and_then(|record| record.fields.get("policy").cloned());
            let same_vendor_answer = StoredAnswer::of_diversity(
                wefton_feature_ports::launch_judge::diversity(stored.as_ref()),
            );
            let dependency = assess_dependency(&parts, &inflight);
            let worker = route(routing_tier, &catalog);
            // The reviewer leg reads its own role-proved catalog: rows
            // the launch cannot take as a reviewer are not offered.
            let mut review_catalog = live_catalog(set, handles, &project_id, "reviewer")?;
            let pinned_reviewer =
                crate::optimizer::ledger::reviewers(&context.data_dir, &project_id, false)?
                    .map(|pinned| pinned.reviewer);
            if let Some(pin) = &pinned_reviewer {
                let policy = models_of(handles)?.spawn_model_policy()?;
                let rows: Vec<wefton_contracts::launch_answer::CatalogRow> = policy
                    .catalog
                    .iter()
                    .map(|row| wefton_contracts::launch_answer::CatalogRow {
                        model: row.model.clone(),
                        cli_id: row.cli_id.clone(),
                        efforts: row.efforts.clone(),
                        namespace: row.runtime.clone(),
                    })
                    .collect();
                review_catalog.retain(|entry| {
                    wefton_contracts::model_ids::same_model(
                        &entry.runtime,
                        &rows,
                        &entry.model,
                        pin,
                    )
                });
            }
            let reviewer = match &worker {
                RouteOutcome::Routed(routed) => reviewer_for(
                    routing_tier,
                    &routed.runtime,
                    &routed.model,
                    &review_catalog,
                    cross_vendor,
                    same_vendor_answer,
                ),
                RouteOutcome::Hold { .. } | RouteOutcome::ReviewHeld { .. } => {
                    RouteOutcome::Hold {
                        reason: "worker route is on hold, so no reviewer is chosen / 工人路由已擱置，因此不選審查員".into(),
                    }
                }
            };
            if matches!(&worker, RouteOutcome::Hold { reason } if reason == wefton_dispatcher_rules::route::TOP_RESERVED)
            {
                audit_dispatch(
                    set,
                    &actor,
                    "dispatch.route.top_reserved",
                    &project_id,
                    &plan_id,
                    &[],
                )?;
            }
            Ok((
                worker,
                reviewer,
                dependency,
                pinned_reviewer,
                same_vendor_answer,
            ))
        },
    )?;
    // A hold decides the top-level status. A partial conflict does
    // not: the plan stays launchable for its runnable parts and only
    // the conflicting parts stay queued. Only when nothing can run
    // does the whole plan read queued_conflict.
    let reviewer_waiting = matches!(reviewer, RouteOutcome::ReviewHeld { .. });
    let status = if matches!(worker, RouteOutcome::Hold { .. })
        || matches!(worker, RouteOutcome::ReviewHeld { .. })
        || matches!(reviewer, RouteOutcome::Hold { .. })
    {
        "hold"
    } else if dependency.kind.name() == "queued_conflict" && dependency.runnable_parts.is_empty() {
        "queued_conflict"
    } else {
        "routed"
    };
    let (w_runtime, w_model, w_effort, w_reason) = match &worker {
        RouteOutcome::Routed(r) => (
            r.runtime.clone(),
            r.model.clone(),
            r.effort.clone(),
            r.reason.clone(),
        ),
        RouteOutcome::Hold { reason } => (String::new(), String::new(), None, reason.clone()),
        // The worker route never waits on the vendor question; if it
        // ever does, the leg is empty and the plan holds above.
        RouteOutcome::ReviewHeld {
            reason_en,
            reason_zh,
            ..
        } => (
            String::new(),
            String::new(),
            None,
            format!("{reason_en} / {reason_zh}"),
        ),
    };
    let (r_runtime, r_model, r_effort, r_reason) = match &reviewer {
        RouteOutcome::Routed(r) => (
            r.runtime.clone(),
            r.model.clone(),
            r.effort.clone(),
            r.reason.clone(),
        ),
        RouteOutcome::Hold { reason } => (String::new(), String::new(), None, reason.clone()),
        // Only the review leg waits: wrap why no other vendor serves
        // with what the choice asks (the question, the seat command,
        // or the policy hold).
        RouteOutcome::ReviewHeld {
            reason_en,
            reason_zh,
            ask,
        } => {
            let reason = held_reviewer_reason(
                &project_id,
                &actor,
                reason_en,
                reason_zh,
                ask,
                same_vendor_answer,
            );
            (String::new(), String::new(), None, reason)
        }
    };
    // A same-vendor reviewer only routes with the leader's answer
    // (`review.diversity prefer`, a pin, or --no-cross-vendor), and the
    // answer and the record say so. A pinned reviewer model is the
    // optimizer's recorded decision instead: the narrowed catalog's
    // fallback note is replaced by the pin.
    let mut r_reason = r_reason;
    let same_vendor_routed = matches!(reviewer, RouteOutcome::Routed(_))
        && !w_model.is_empty()
        // Not shown to be of another maker.
        && !wefton_contracts::runtime_list::vendor::Vendor::differs(
            &wefton_contracts::runtime_list::vendor::vendor_of_runtime_model(&r_runtime, &r_model),
            &wefton_contracts::runtime_list::vendor::vendor_of_runtime_model(&w_runtime, &w_model),
        );
    let reviewer_same_vendor_fallback =
        cross_vendor && same_vendor_routed && pinned_reviewer.is_none();
    if same_vendor_routed && let Some(pin) = &pinned_reviewer {
        r_reason = format!(
            "{}; reviewer model pinned to {pin} by the optimizer / 審查員模型已被優化器鎖定為 {pin}",
            r_reason
                .split_once("; same-vendor fallback:")
                .map_or(r_reason.as_str(), |(base, _)| base)
        );
    }
    // The fallback is announced in the plan and on the audit
    // trail, never picked silently.
    if reviewer_same_vendor_fallback {
        with_services(context, flags.project(context).as_deref(), |set, _| {
            audit_dispatch(
                set,
                &actor,
                "dispatch.route.same_vendor_fallback",
                &project_id,
                &plan_id,
                &[("worker", &w_model), ("reviewer", &r_model)],
            )?;
            Ok(())
        })?;
    }
    // A review leg that waits for the leader's answer (or a refusal of
    // it) is announced the same way: the work goes on, the review does
    // not, and the trail says why.
    if reviewer_waiting {
        with_services(context, flags.project(context).as_deref(), |set, _| {
            audit_dispatch(
                set,
                &actor,
                "dispatch.route.reviewer_waits_for_answer",
                &project_id,
                &plan_id,
                &[("worker", &w_model)],
            )?;
            Ok(())
        })?;
    }
    // Persist the plan: dispatch is a recorded lifecycle, not a print.
    // A held plan is persisted too (status hold), so a later launch of
    // it is refused against the same recorded choice.
    let mut ordered_part_defs: Vec<&Part> = Vec::new();
    for id in &dependency.order {
        if let Some(part) = parts.iter().find(|part| &part.id == id) {
            ordered_part_defs.push(part);
        }
    }
    for part in &parts {
        if !ordered_part_defs.iter().any(|seen| seen.id == part.id) {
            ordered_part_defs.push(part);
        }
    }
    let plan_parts: Vec<PlanPart> = ordered_part_defs
        .iter()
        .map(|part| PlanPart {
            id: part.id.clone(),
            title: part.title.clone(),
            files: part.files.clone(),
            depends_on: part.depends_on.clone(),
            state: if dependency.queued_parts.contains(&part.id) {
                "queued_conflict".into()
            } else {
                "runnable".into()
            },
            task_id: None,
            agent_id: None,
        })
        .collect();
    let persisted = PersistedPlan {
        plan_id: plan_id.clone(),
        project_id: project_id.clone(),
        goal: goal.clone(),
        brief_sha256: Some(brief_sha256),
        brief_origin: if brief_task_id.is_some() {
            "create".into()
        } else {
            "dispatch".into()
        },
        brief_task_id,
        tier: tier.into(),
        status: if status == "routed" {
            "planned".into()
        } else {
            status.into()
        },
        review_history: Vec::new(),
        reviewer_name: None,
        launch_name: None,
        worker_runtime: w_runtime.clone(),
        worker_model: w_model.clone(),
        worker_effort: w_effort.clone(),
        reviewer_runtime: r_runtime.clone(),
        reviewer_model: r_model.clone(),
        reviewer_effort: r_effort.clone(),
        slices: dependency.slices.clone(),
        parts: plan_parts,
        dependency: dependency.kind.name().into(),
        conflicts: dependency.conflicts.clone(),
        worker_agent_id: None,
        reviewer_agent_id: None,
        review_runs: Vec::new(),
        task_id: None,
        verdict: None,
        worker_reason: w_reason.clone(),
        reviewer_reason: r_reason.clone(),
        cross_vendor: Some(cross_vendor),
        reviewer_same_vendor_fallback: Some(reviewer_same_vendor_fallback),
        needs_reassessment: Some(needs_reassessment),
        reason: if status == "hold" && !w_model.is_empty() {
            r_reason.clone()
        } else {
            w_reason.clone()
        },
    };
    save_plan(context, &persisted)?;
    if json {
        let value = serde_json::json!({
            "plan_id": plan_id,
            "brief_sha256": persisted.brief_sha256,
            "brief_origin": persisted.brief_origin,
            "brief_task_id": persisted.brief_task_id,
            "status": status,
            "dependency": dependency.kind.name(),
            "dependency_reasons": dependency.reasons,
            "conflicts": dependency.conflicts,
            "slices": dependency.slices,
            "runnable_parts": dependency.runnable_parts,
            "queued_parts": dependency.queued_parts,
            "parts": persisted.parts.iter().map(|p| serde_json::json!({"id": p.id, "title": p.title, "files": p.files, "depends_on": p.depends_on, "state": p.state})).collect::<Vec<_>>(),
            "tier": tier,
            "tier_reasons": tier_reasons,
            "needs_reassessment": needs_reassessment,
            "wall_clock_minutes": routing_tier.wall_clock_minutes(),
            "cross_vendor": cross_vendor,
            "reviewer_same_vendor_fallback": reviewer_same_vendor_fallback,
            "worker": {"runtime": w_runtime, "model": w_model, "effort": w_effort, "reason": w_reason},
            "reviewer": {"runtime": r_runtime, "model": r_model, "effort": r_effort, "reason": r_reason},
        });
        writeln!(out, "{value}").map_err(io_failure)?;
    } else {
        writeln!(
            out,
            "dispatch plan: {status} / 派工計畫：{status}\nplan_id: {plan_id}\ndependency: {} / 相依判斷：{}\ntier: {} (wall clock {} min) / 難度：{}（牆鐘上限 {} 分鐘）\nworker: {} {} effort={} / 工人：{} {} effort={}\nreviewer: {} {} effort={} / 審查員：{} {} effort={}\nreasons / 理由：\n- {}\n- {}\n- {}",
            dependency.kind.name(),
            dependency.kind.name(),
            tier,
            routing_tier.wall_clock_minutes(),
            tier,
            routing_tier.wall_clock_minutes(),
            w_runtime,
            w_model,
            w_effort.as_deref().unwrap_or("unset"),
            w_runtime,
            w_model,
            w_effort.as_deref().unwrap_or("unset"),
            r_runtime,
            r_model,
            r_effort.as_deref().unwrap_or("unset"),
            r_runtime,
            r_model,
            r_effort.as_deref().unwrap_or("unset"),
            tier_reasons.join("; "),
            w_reason,
            r_reason,
        )
        .map_err(io_failure)?;
        if reviewer_same_vendor_fallback {
            writeln!(
                out,
                "warning: the reviewer is the worker's own vendor; no other vendor could serve (see reviewer reason) / 警告：審查員與工人同廠商；其他廠商皆無法擔任（見審查員理由）"
            )
            .map_err(io_failure)?;
        }
        if reviewer_waiting {
            writeln!(
                out,
                "review waits: no other vendor can review; the work goes on while the review waits for the leader's answer (see reviewer reason) / 審查等待中：沒有其他廠商可審查；工作繼續，審查等待領導者的回答（見審查員理由）"
            )
            .map_err(io_failure)?;
        }
        for conflict in &dependency.conflicts {
            writeln!(out, "conflict / 衝突：{conflict}").map_err(io_failure)?;
        }
        if needs_reassessment {
            writeln!(
                out,
                "re-assessment needed before dispatch / 派工前需要重新評估"
            )
            .map_err(io_failure)?;
        }
    }
    Ok(ExitCode::Success)
}

#[cfg(test)]
mod wsl_scope_tests {
    use super::relative_scopes;
    use std::path::Path;

    #[test]
    fn translated_scope_stays_in_project() {
        let root = Path::new("/mnt/c/Project Name");
        assert_eq!(
            relative_scopes(vec!["/mnt/c/Project Name/src/a.rs".into()], Some(root)).unwrap(),
            vec!["src/a.rs"]
        );
        assert!(relative_scopes(vec!["/mnt/c/Project Name/../other".into()], Some(root)).is_err());
        assert!(
            relative_scopes(vec!["/mnt/c/Project Name-other/file".into()], Some(root)).is_err()
        );
        assert_eq!(
            relative_scopes(vec!["src/a.rs".into()], Some(root)).unwrap(),
            vec!["src/a.rs"]
        );
    }
}
