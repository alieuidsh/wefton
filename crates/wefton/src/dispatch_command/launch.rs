use super::reviews::{ReviewRun, dispatch_waiting, keep_dispatch_wait};
use super::*;
use wefton_feature_ports::messages::MessageService as _;

pub(super) fn launch(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    launch_inner(argv, context, out, None)
}

pub(super) fn retry_launch(
    context: &GlobalContext,
    plan: &str,
    task: &str,
    revision: Option<u64>,
) -> Result<(), WeftonError> {
    let argv = ["launch", "--plan", plan, "--role", "reviewer"].map(str::to_owned);
    match launch_inner(&argv, context, &mut std::io::sink(), Some((task, revision))) {
        Ok(_) => Ok(()),
        Err(error) if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if matches!(reason.as_str(), "dispatch_route_unavailable" | "dispatch_reviewer_already_launched")) => {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn launch_inner(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
    retry: Option<(&str, Option<u64>)>,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse(
        argv.get(1..).unwrap_or_default(),
        &["actor", "project", "plan", "role", "name", "effort"],
        &["json"],
    )?;
    let plan_id = flags
        .value("plan")
        .ok_or_else(|| usage(USAGE_LAUNCH))?
        .to_string();
    let actor = flags.actor(context)?;
    let project_id = flags.project_required(context)?;
    // One word for one thing: the guide's seat name counts as the actor,
    // turned into the id here, before the spawn request, the review
    // assignment and the audit below see it.
    let actor = with_services(context, Some(&project_id), |_, handles| {
        Ok::<_, WeftonError>(canonical_actor_of(handles, &actor, Some(&project_id)))
    })?;
    let role = flags.value("role").unwrap_or("worker").to_string();
    if role != "worker" && role != "reviewer" {
        return Err(usage(
            "dispatch launch --role must be worker or reviewer / --role 須為 worker 或 reviewer",
        ));
    }
    let _lock = if retry.is_some() {
        let Some(lock) = journal::try_lock(context)? else {
            return Ok(ExitCode::Success);
        };
        lock
    } else {
        journal::lock(context)?
    };
    let mut plan = find_plan(context, &plan_id)?;
    if plan.project_id != project_id {
        return Err(usage(&format!(
            "dispatch plan {plan_id} belongs to project {}, not {project_id} / 派工計畫 {plan_id} 屬於專案 {}，不是 {project_id}",
            plan.project_id, plan.project_id
        )));
    }
    let digest = wefton_foundation::sha256_hex(plan.goal.as_bytes());
    if plan
        .brief_sha256
        .as_ref()
        .is_some_and(|expected| expected != &digest)
    {
        return Err(hash_mismatch());
    }
    let adopt = plan.brief_sha256.is_none();
    if let Some(id) = &plan.brief_task_id {
        let original = with_services(context, Some(&project_id), |set, _| {
            task_brief(set, &project_id, id)
        })?;
        if original != plan.goal {
            return Err(hash_mismatch());
        }
    } else if adopt || plan.brief_origin == "create" {
        return Err(original_unprovable(&plan_id));
    }
    wefton_messages::task_lifecycle::parse_task_brief(plan.goal.as_bytes())?;
    let _admission = with_services(context, Some(&project_id), |set, _| {
        inputs_of(set)?
            .0
            .state
            .project_store(&project_id)?
            .begin_host_work(wefton_state_ports::host_work::WorkKind::Turn, &plan_id)
    })?;
    if adopt {
        plan.brief_sha256 = Some(digest);
        plan.brief_origin = "legacy".into();
    }
    let mut plan = reviews::refresh_for_launch(context, &plan)?;
    // Reports, automatic review and the runner retry use this same lock.
    // Hold it across the route check, the spawn claim and the assignment.
    let _review_lock = if role == "reviewer" && plan.status == "launched" {
        Some(with_services(context, Some(&project_id), |_, handles| {
            handles.lock_dispatch_replies(&project_id)
        })?)
    } else {
        None
    };
    let mut review_request = String::new();
    let claimed_reviewer = if role == "reviewer" && plan.status == "launched" {
        let (claim, request) =
            prepare_reviewer(context, &mut plan, &actor, flags.value("name"), retry)?;
        review_request = request;
        claim
    } else {
        None
    };
    let (runtime, model, planned_effort) = if role == "reviewer" {
        (
            plan.reviewer_runtime.clone(),
            plan.reviewer_model.clone(),
            plan.reviewer_effort.clone(),
        )
    } else {
        (
            plan.worker_runtime.clone(),
            plan.worker_model.clone(),
            plan.worker_effort.clone(),
        )
    };
    // --effort overrules the planned effort (a plan can be
    // overruled where the flag exists). The planning rules and the one
    // start function below still judge the effective effort, so an
    // unoffered or unlaunchable override refuses instead of silently
    // substituting.
    let written_effort = flags
        .value("effort")
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let effort = wefton_feature_ports::launch_plan::in_order(
        written_effort.as_deref(),
        None,
        planned_effort.as_deref(),
        None,
    )
    .map(|(effort, _)| effort.to_owned());
    if plan.reason == wefton_dispatcher_rules::route::TOP_RESERVED {
        return Err(failure(
            ErrorCode::InvalidInput,
            &plan.reason,
            "top_seat_reserved",
        ));
    }
    if (role == "worker" && model.is_empty()) || plan.status == "hold" {
        // A review leg that waits on its own (the worker routes)
        // names its own reason, the vendor question and its
        // commands; the top-level reason is the worker's and would
        // mislead here. When the worker holds, its reason explains
        // both legs, as before.
        let leg_reason = if role == "reviewer"
            && !plan.worker_model.is_empty()
            && !plan.reviewer_reason.is_empty()
        {
            &plan.reviewer_reason
        } else {
            &plan.reason
        };
        return Err(failure(
            ErrorCode::InvalidInput,
            &format!(
                "dispatch plan {plan_id} holds the {role} route ({}); make a new plan with `wefton dispatch plan` / 派工計畫 {plan_id} 已擱置 {role} 路由（{}）；請用 `wefton dispatch plan` 建立新計畫",
                leg_reason, leg_reason
            ),
            "dispatch_route_unavailable",
        ));
    }
    match (role.as_str(), plan.status.as_str()) {
        ("worker", "planned" | "launching") | ("reviewer", "launched") => {}
        ("reviewer", "planned") => {
            return Err(failure(
                ErrorCode::InvalidInput,
                &format!(
                    "dispatch plan {plan_id} has no launched worker yet; launch the worker first / 派工計畫 {plan_id} 尚未啟動工人；請先啟動工人"
                ),
                "dispatch_worker_not_launched",
            ));
        }
        ("reviewer", "reviewing") => {
            return Err(failure(
                ErrorCode::InvalidInput,
                &format!(
                    "dispatch plan {plan_id} already has a launched reviewer / 派工計畫 {plan_id} 已啟動審查員"
                ),
                "dispatch_reviewer_already_launched",
            ));
        }
        _ => {
            return Err(failure(
                ErrorCode::InvalidInput,
                &format!(
                    "dispatch plan {plan_id} is {} and cannot be launched; make a new plan / 派工計畫 {plan_id} 的狀態是 {}，無法啟動；請建立新計畫",
                    plan.status, plan.status
                ),
                "dispatch_plan_not_launchable",
            ));
        }
    }
    let json = flags.has("json");
    let name = flags
        .value("name")
        .map(str::to_owned)
        .or_else(|| {
            if role == "worker" {
                plan.launch_name.clone()
            } else {
                plan.reviewer_name.clone()
            }
        })
        .unwrap_or_else(|| {
            format!(
                "dispatch-{}-{}",
                &plan_id[plan_id.len().saturating_sub(6)..],
                role
            )
        });
    if role == "worker" && plan.launch_name.as_ref().is_some_and(|n| n != &name) {
        return Err(usage(
            "resume the launch with its original name / 請使用原名稱繼續派工",
        ));
    }
    if claimed_reviewer.is_some()
        && (plan.reviewer_name.as_deref() != Some(name.as_str()) || effort != plan.reviewer_effort)
    {
        return Err(usage(
            "resume the reviewer launch with its original name and effort / 請以原名稱與 effort 繼續啟動審查員",
        ));
    }
    let request = wefton_feature_ports::agents::SpawnRequest {
        project_id: project_id.clone(),
        role: role.clone(),
        actor: actor.clone(),
        runtime: Some(runtime.clone()),
        parent: None,
        model: Some(model.clone()),
        effort: effort.clone(),
        worktree: None,
        worktree_of: None,
        refs: Vec::new(),
        options: Vec::new(),
        no_create_worktree: false,
        purpose: Some(plan.goal.clone()),
        name: Some(name),
        task_class: None,
    };
    let mut launched = plan.clone();
    let worker_task_ids: Vec<String> = plan
        .parts
        .iter()
        .filter_map(|part| part.task_id.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut review_runs = Vec::new();
    let dispatched = with_services(
        context,
        flags.project(context).as_deref(),
        |set, handles| {
            // Bind the chosen runtime/model/effort to execution. Refuse if
            // that exact route no longer passes the live catalog checks.
            let catalog = live_catalog(set, handles, &project_id, &role)?;
            revalidate_route(&catalog, &role, &runtime, &model, &effort)?;
            if role == "worker" {
                catalog::check_reserve(&catalog, &plan.tier, &runtime, &model)?;
            }
            if adopt {
                audit_dispatch(
                    set,
                    &actor,
                    "dispatch.brief.legacy_adopted",
                    &project_id,
                    &plan_id,
                    &[(
                        "briefSha256",
                        plan.brief_sha256.as_deref().unwrap_or_default(),
                    )],
                )?;
            }
            let agents = agents_of(handles)?;
            let state = &inputs_of(set)?.0.state;
            let admission =
                crate::app_entry::runtime_reporting::admission(state.as_ref(), &runtime)?;
            if admission.is_none()
                && wefton_contracts::acp_manifest_facts::uses_generic_acp(&runtime)
            {
                return Err(failure(
                    ErrorCode::InvalidInput,
                    "The runtime has no confirmed admission / 執行環境尚未確認准入",
                    "selected_launch_unverified",
                ));
            }
            // Whatever launches can start: the one start function
            // proves the recorded route for this leg's role (runtime,
            // role, model, effort together) before anything spawns.
            prove_launch_choice(
                set,
                handles,
                &project_id,
                &role,
                &runtime,
                &model,
                effort.as_deref(),
            )?;
            if role == "reviewer" {
                // The reviewer leg runs on the worker's task, and
                // only once that task is REPORTED.
                if worker_task_ids.is_empty() {
                    return Err(failure(
                        ErrorCode::InvalidInput,
                        &format!(
                            "dispatch plan {plan_id} records no dispatched worker task; launch the worker first / 派工計畫 {plan_id} 沒有已派工的工人任務；請先啟動工人"
                        ),
                        "dispatch_worker_not_launched",
                    ));
                }
                let mut pending = Vec::new();
                for task_id in &worker_task_ids {
                    let task = task_review(set, &project_id, task_id)?;
                    if claimed_reviewer
                        .as_deref()
                        .is_some_and(|reader| task.verdict(reader).is_some())
                    {
                        continue;
                    }
                    let request = claimed_reviewer
                        .as_deref()
                        .and_then(|reader| task.request_for(reader))
                        .map(str::to_owned);
                    pending.push((task_id, request));
                    let state = task.state;
                    if state != "REPORTED" {
                        return Err(failure(
                            ErrorCode::InvalidInput,
                            &format!(
                                "dispatch task {task_id} is {state}, not REPORTED; the reviewer can only start after the worker reports / 派工任務 {task_id} 的狀態是 {state}，不是 REPORTED；審查員只能在工人回報後啟動"
                            ),
                            "dispatch_task_not_reported",
                        ));
                    }
                }
                let reviewer_agent_id = match claimed_reviewer.as_ref() {
                    Some(id) => id.clone(),
                    None => spawn_id(&agents.spawn_agent_for_request(&request, &review_request)?)?,
                };
                if let Some(admission) = admission.as_deref() {
                    crate::app_entry::runtime_reporting::record_assignment(
                        state.project_store(&project_id)?,
                        &reviewer_agent_id,
                        &runtime,
                        admission,
                    )?;
                }
                launched.reviewer_name = request.name.clone();
                launched.reviewer_effort = effort.clone();
                for (task_id, existing_request) in pending {
                    review_runs.push(assign_dispatch_review(
                        state.as_ref(),
                        handles,
                        reviews::Assignment {
                            project: &project_id,
                            plan: &launched.plan_id,
                            task: task_id,
                            actor: &actor,
                            reviewer: &reviewer_agent_id,
                            override_diversity: launched.cross_vendor == Some(false),
                        },
                        existing_request,
                    )?);
                }
                return Ok(vec![(reviewer_agent_id, String::new(), String::new())]);
            }
            workers::workers(
                context,
                set,
                agents.as_ref(),
                &mut launched,
                request,
                workers::Given {
                    admission: admission.as_deref(),
                    effort: written_effort.as_deref(),
                },
                handles,
            )
        },
    )?;
    if role == "reviewer" {
        launched.reviewer_agent_id = Some(dispatched[0].0.clone());
        launched.status = "reviewing".into();
        for run in &review_runs {
            launched.set_review_run(run.clone());
        }
        save_plan(context, &launched)?;
        let agent_id = dispatched[0].0.clone();
        if json {
            let value = serde_json::json!({
                "plan_id": plan_id, "status": "reviewing", "role": role,
                "runtime": runtime, "model": model, "effort": effort,
                "agent_id": agent_id, "reviewer_agent_id": agent_id,
                "reviewer_same_vendor_fallback": launched.reviewer_same_vendor_fallback,
                "task_id": launched.task_id, "task_ids": worker_task_ids, "review_runs":review_runs,
            });
            writeln!(out, "{value}").map_err(io_failure)?;
        } else {
            writeln!(
                out,
                "dispatch launched: plan {plan_id} role {role} agent {agent_id} on {runtime} {model} effort={} / 已啟動：計畫 {plan_id} 角色 {role} 代理 {agent_id} 於 {runtime} {model} effort={}",
                effort.as_deref().unwrap_or("unset"),
                effort.as_deref().unwrap_or("unset")
            )
            .map_err(io_failure)?;
            if launched.reviewer_same_vendor_fallback == Some(true) {
                writeln!(out, "{}", launched.reviewer_reason).map_err(io_failure)?;
            }
        }
        return Ok(ExitCode::Success);
    }
    let agent_id = launched.worker_agent_id.clone().unwrap_or_default();
    let task_id = launched.task_id.clone().unwrap_or_default();
    if json {
        let value = serde_json::json!({
            "plan_id": plan_id, "status": "launched", "role": role,
            "runtime": runtime, "model": model, "effort": effort,
            "agent_id": agent_id, "worker_agent_id": agent_id,
            "task_id": task_id,
            "tasks": dispatched.iter().map(|row| serde_json::json!({"agent_id": row.0, "task_id": row.1, "part": row.2})).collect::<Vec<_>>(),
            "queued_parts": ordered_parts(&launched).iter().filter(|p| p.state == "queued_conflict").map(|p| p.id.clone()).collect::<Vec<_>>(),
        });
        writeln!(out, "{value}").map_err(io_failure)?;
    } else {
        writeln!(
            out,
            "dispatch launched: plan {plan_id} role {role} agent {agent_id} task {task_id} on {runtime} {model} effort={} / 已啟動：計畫 {plan_id} 角色 {role} 代理 {agent_id} 任務 {task_id} 於 {runtime} {model} effort={}",
            effort.as_deref().unwrap_or("unset"),
            effort.as_deref().unwrap_or("unset")
        )
        .map_err(io_failure)?;
        for (worker, task, part) in &dispatched {
            writeln!(
                out,
                "part {part} worker {worker} task {task} / 部分 {part} 工人 {worker} 任務 {task}"
            )
            .map_err(io_failure)?;
        }
        for part in launched
            .parts
            .iter()
            .filter(|p| p.state == "queued_conflict")
        {
            writeln!(out, "queued / 排隊中 — {}", part.id).map_err(io_failure)?;
        }
    }
    Ok(ExitCode::Success)
}

/// Refresh the preview at launch. An existing spawn claim identifies the
/// seat to resume, even if an interruption preceded the plan's final save.
fn prepare_reviewer(
    context: &GlobalContext,
    plan: &mut PersistedPlan,
    actor: &str,
    name: Option<&str>,
    retry: Option<(&str, Option<u64>)>,
) -> Result<(Option<String>, String), WeftonError> {
    let project = plan.project_id.clone();
    with_services(context, Some(&project), |set, handles| {
        let agents = agents_of(handles)?;
        // One word for one thing: the guide's seat name counts as the actor.
        let owned = canonical_actor(agents.as_ref(), actor, Some(&project));
        let actor = owned.as_str();
        let Some(task_id) = plan.task_id.as_deref() else {
            return Err(failure(
                ErrorCode::IntegrityFailure,
                "dispatch plan has no launched worker task / 派工計畫沒有已啟動的工人任務",
                "dispatch_worker_not_launched",
            ));
        };
        let task = task_review(set, &project, task_id)?;
        let request = task.spawn_request(task_id);
        let task_ids = plan
            .parts
            .iter()
            .filter_map(|part| part.task_id.as_deref())
            .chain([task_id])
            .collect::<std::collections::BTreeSet<_>>();
        let tasks = task_ids
            .into_iter()
            .map(|id| Ok((id, task_review(set, &project, id)?)))
            .collect::<Result<Vec<_>, WeftonError>>()?;
        if let Some((id, revision)) = retry {
            if !tasks.iter().any(|(task_id, task)| {
                *task_id == id && task.is_dispatch_wait(&plan.plan_id, revision)
            }) {
                return Err(failure(
                    ErrorCode::InvalidInput,
                    "the waiting report changed / 等待中的回報已變更",
                    "dispatch_route_unavailable",
                ));
            }
        } else if tasks.iter().any(|(_, task)| task.waits_for_dispatch()) {
            return Err(dispatch_waiting(
                "The runner is waiting to start this review / 執行器正等待啟動此審查",
            ));
        }
        let already_assigned = || {
            failure(
                ErrorCode::InvalidInput,
                "this report already has a reviewer request / 此回報已有審查請求",
                "dispatch_reviewer_already_launched",
            )
        };
        let claimed = agents.claimed_spawn(&project, &request, actor)?;
        let rework_seat = plan.reviewer_agent_id.as_deref().filter(|reviewer| {
            name.is_none_or(|name| plan.reviewer_name.as_deref() == Some(name))
                && tasks
                    .iter()
                    .any(|(_, task)| task.state == "REPORTED" && task.rework(reviewer).is_some())
        });
        if let Some(id) = claimed.or_else(|| rework_seat.map(str::to_owned)) {
            if tasks
                .iter()
                .any(|(_, task)| task.has_request() && task.request_for(&id).is_none())
            {
                return Err(already_assigned());
            }
            let seat = agents.get_agent(&id)?;
            let missing_choice = || {
                failure(
                    ErrorCode::IntegrityFailure,
                    "the claimed reviewer has no runtime or model / 已保留的審查席位缺少執行環境或模型",
                    "dispatch_reviewer_claim_unverified",
                )
            };
            if json_text(&seat, "role").as_deref() != Some("reviewer") {
                return Err(missing_choice());
            }
            plan.reviewer_runtime =
                json_text(&seat, "runtimePluginId").ok_or_else(missing_choice)?;
            plan.reviewer_model = json_text(&seat, "modelId").ok_or_else(missing_choice)?;
            plan.reviewer_effort = json_text(&seat, "effort");
            plan.reviewer_name = json_text(&seat, "name");
            if plan.reviewer_agent_id.as_deref() != Some(id.as_str()) {
                plan.reviewer_reason =
                    "resuming the claimed reviewer seat / 繼續啟動已保留的審查席位".into();
                plan.reviewer_same_vendor_fallback = Some(same_vendor_reviewer(plan));
            }
            return Ok((Some(id), request));
        }
        if tasks.iter().any(|(_, task)| task.has_request()) {
            return Err(already_assigned());
        }
        let tier = Tier::parse(&plan.tier).ok_or_else(|| {
            failure(
                ErrorCode::IntegrityFailure,
                &format!(
                    "dispatch plan {} has tier {:?}; make a new plan / 派工計畫 {} 的層級是 {:?}；請建立新計畫",
                    plan.plan_id, plan.tier, plan.plan_id, plan.tier
                ),
                "dispatch_plan_tier_unknown",
            )
        })?;
        let mut catalog = live_catalog(set, handles, &project, "reviewer")?;
        let pinned = crate::optimizer::ledger::reviewers(&context.data_dir, &project, false)?
            .map(|pinned| pinned.reviewer);
        if let Some(pin) = &pinned {
            catalog.retain(|row| row.model == *pin);
        }
        let stored = inputs_of(set)?
            .0
            .state
            .store()
            .get("projects", &project)?
            .and_then(|record| record.fields.get("policy").cloned());
        let answer = StoredAnswer::of_diversity(wefton_feature_ports::launch_judge::diversity(
            stored.as_ref(),
        ));
        let outcome = reviewer_for(
            tier,
            &plan.worker_runtime,
            &plan.worker_model,
            &catalog,
            plan.cross_vendor != Some(false),
            answer,
        );
        let reason = match outcome {
            RouteOutcome::Routed(routed) => {
                plan.reviewer_runtime = routed.runtime;
                plan.reviewer_model = routed.model;
                plan.reviewer_effort = routed.effort;
                let same = same_vendor_reviewer(plan);
                plan.reviewer_same_vendor_fallback = Some(same && pinned.is_none());
                plan.reviewer_reason = if let Some(pin) = pinned.filter(|_| same) {
                    let base = routed
                        .reason
                        .split_once("; same-vendor fallback:")
                        .map_or(routed.reason.as_str(), |(base, _)| base);
                    format!(
                        "{base}; reviewer model pinned to {pin} by the optimizer / 審查員模型已被優化器鎖定為 {pin}"
                    )
                } else {
                    routed.reason
                };
                return Ok((None, request));
            }
            RouteOutcome::Hold { reason } => reason,
            RouteOutcome::ReviewHeld {
                reason_en,
                reason_zh,
                ask,
            } => held_reviewer_reason(&project, actor, &reason_en, &reason_zh, &ask, answer),
        };
        let mut kept = false;
        if crate::next_commands::leader_round_actor(agents.as_ref(), &project, actor)? {
            let store = inputs_of(set)?.0.state.project_store(&project)?;
            for (id, task) in tasks {
                if task.state == "REPORTED"
                    && keep_dispatch_wait(
                        store,
                        id,
                        &task,
                        &plan.plan_id,
                        actor,
                        plan.cross_vendor == Some(false),
                    )?
                {
                    kept = true;
                    review_of(handles)?.note_seat_wait(id, true)?;
                }
            }
        }
        if kept {
            return Err(dispatch_waiting(&reason));
        }
        Err(failure(
            ErrorCode::InvalidInput,
            &format!(
                "dispatch plan {} holds the reviewer route ({reason}); make a new plan with `wefton dispatch plan` / 派工計畫 {} 已擱置審查員路由（{reason}）；請用 `wefton dispatch plan` 建立新計畫",
                plan.plan_id, plan.plan_id,
            ),
            "dispatch_route_unavailable",
        ))
    })
}

/// The assignment, queued run, and link to the plan commit together. The
/// journal can be published afterwards, or rebuilt from the link by the runner.
pub(super) fn assign_dispatch_review(
    state: &dyn wefton_state_ports::store::StatePorts,
    handles: &wefton_feature_ports::compose::ServiceHandles,
    assignment: reviews::Assignment<'_>,
    request: Option<String>,
) -> Result<ReviewRun, WeftonError> {
    use wefton_state_ports::store::{REVIEW_DECIDES, project_command_retry_on_conflict};
    let reviews::Assignment {
        project,
        plan,
        task,
        actor,
        reviewer,
        override_diversity,
    } = assignment;
    let store = state.project_store(project)?;
    // The seal stages the chain entry: a runner's direct write can take the
    // number before the publish. Run again on the conflicting row; the spawn
    // is already done outside, the copy is undone on abort, the queued run
    // is found again by its deterministic row id.
    project_command_retry_on_conflict(store, project, true, REVIEW_DECIDES, || {
        let unconfirmed = || {
            failure(
                ErrorCode::IntegrityFailure,
                "review assignment has no request / 審查指派缺少請求",
                "review_run_binding_unconfirmed",
            )
        };
        let message = match request.clone() {
            Some(message) => message,
            None => {
                let assigned = review_of(handles)?
                    .assign_review_exact(task, actor, reviewer, override_diversity)
                    .map_err(|error| {
                        if error.details.get("reason") != Some(&JsonValue::String("review_reviewer_substituted".into())) {
                            return error;
                        }
                        failure(
                            ErrorCode::InvalidInput,
                            &format!(
                                "review assignment for task {task} would not name the planned reviewer {reviewer}; refusing the silent substitution, nothing was sent — the plan stays launched / 任務 {task} 的審查指派不會是已計畫的審查員 {reviewer}；拒絕悄悄替換，未送出任何訊息 — 計畫維持已啟動狀態"
                            ),
                            "dispatch_reviewer_substituted",
                        )
                    })?;
                json_text(&assigned, "reviewRequestMessageId").ok_or_else(unconfirmed)?
            }
        };
        let run = wefton_agents::agent_dispatch::queue_review_run(
            state, project, task, reviewer, &message, actor,
        )?;
        let binding = ReviewRun {
            task_id: task.into(),
            reviewer_agent_id: reviewer.into(),
            request_message_id: message,
            run_id: run.run_id,
        };
        binding.record(store, plan)?;
        // Test pause: the seal's chain entry is staged now; a forced rival
        // write here proves the publish conflict runs again. Compiled out
        // without test-runtime.
        #[cfg(all(target_os = "linux", feature = "test-runtime"))]
        crate::test_seams::pause_after_dispatch_stage();
        Ok(binding)
    })
}

fn same_vendor_reviewer(plan: &PersistedPlan) -> bool {
    use wefton_contracts::runtime_list::vendor::{Vendor, vendor_of_runtime_model};
    plan.cross_vendor != Some(false)
        && !Vendor::differs(
            &vendor_of_runtime_model(&plan.worker_runtime, &plan.worker_model),
            &vendor_of_runtime_model(&plan.reviewer_runtime, &plan.reviewer_model),
        )
}
