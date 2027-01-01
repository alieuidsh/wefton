use super::*;
use std::collections::BTreeSet;
use wefton_feature_ports::agents::{AgentService, SpawnRequest};

/// Scope reservations survive a crash between an ask and the next plan
/// write. Only the plan which owns the reservation can resume that work.
fn reserve_scope(
    context: &GlobalContext,
    set: &wefton_cli::compose::ServiceSet,
    plan: &mut PersistedPlan,
) -> Result<(), WeftonError> {
    let mut busy = Vec::new();
    let mut seen = std::collections::BTreeMap::new();
    for other in read_plans(context)? {
        if other.project_id != plan.project_id
            || other.plan_id == plan.plan_id
            || !matches!(
                other.status.as_str(),
                "launching" | "launched" | "reviewing"
            )
        {
            continue;
        }
        for part in other.parts {
            if part.state == "queued_conflict" {
                continue;
            }
            if let Some(task) = part.task_id.as_ref().or(other
                .task_id
                .as_ref()
                .filter(|_| other.status != "launching"))
            {
                let state = match seen.entry(task.clone()) {
                    std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::btree_map::Entry::Vacant(e) => {
                        e.insert(task_review(set, &plan.project_id, task)?.state)
                    }
                };
                if matches!(state.as_str(), "DONE" | "FAILED" | "CANCELLED") {
                    continue;
                }
            }
            busy.extend(part.files);
        }
    }
    if busy.is_empty() {
        return Ok(());
    }
    let parts: Vec<_> = plan
        .parts
        .iter()
        .filter(|p| p.state == "runnable")
        .map(PlanPart::definition)
        .collect();
    let decision = assess_dependency(&parts, &busy);
    if !decision.queued_parts.is_empty() {
        for part in &mut plan.parts {
            if decision.queued_parts.contains(&part.id) {
                part.state = "queued_conflict".into();
            }
        }
        plan.conflicts.extend(decision.conflicts);
        plan.dependency = decision.kind.name().into();
        if decision.runnable_parts.is_empty() {
            plan.status = "queued_conflict".into();
            save_plan(context, plan)?;
            return Err(failure(
                ErrorCode::Conflict,
                "all dispatch scopes overlap active tasks / 所有派工範圍均與進行中任務重疊",
                "dispatch_scope_busy",
            ));
        }
    }
    Ok(())
}

fn valid_name(name: &str) -> bool {
    // One rule: dispatch labels become agent names, so they follow the
    // same predicate spawn enforces (names in any language).
    wefton_agents::agent_lifecycle::valid_agent_name(name)
}

fn slice_routing(group: &[&PlanPart]) -> String {
    let mut routing = String::new();
    for part in group {
        if !routing.is_empty() {
            routing.push_str("\n\n");
        }
        routing.push_str(&format!(
            "Slice {}: {} / 工作分段 {}",
            part.id, part.title, part.id
        ));
        if !part.files.is_empty() {
            routing.push_str(&format!("\nFiles / 檔案: {}", part.files.join(", ")));
        }
        if !part.depends_on.is_empty() {
            routing.push_str(&format!(
                "\nDepends on / 相依項目: {}",
                part.depends_on.join(", ")
            ));
        }
    }
    routing
}

pub(super) type Assignment = (String, String, String);

/// The leaderless-dispatch refusal names the exact command with the real
/// project and actor in it: re-seat the recorded leader when one exists,
/// else bootstrap a new one.
pub(super) fn elect_leader_message(project: &str, actor: &str, reseat: Option<&str>) -> String {
    match reseat.filter(|id| !id.is_empty()) {
        Some(id) => {
            let acquire =
                wefton_foundation::next_command::PrintedCommand::wefton(&["leader", "acquire"])
                    .flag("agent", id)
                    .flag("project", project)
                    .flag("actor", actor);
            format!(
                "no live project leader; re-seat {id}: {acquire} / 專案領導者不在任；請讓 {id} 重新就座：{acquire}"
            )
        }
        None => {
            let spawn =
                wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "spawn"])
                    .flag("role", "leader")
                    .flag("project", project)
                    .flag("actor", actor);
            format!(
                "no project leader yet; bootstrap one: {spawn} / 尚無專案領導者；請建立一位：{spawn}"
            )
        }
    }
}

/// The id of a live leader agent to re-seat, if the project has one.
fn reseat_candidate(agents: &dyn AgentService, project: &str) -> Option<String> {
    agents
        .list_agent_rows(project, None, Some("leader"), false)
        .ok()?
        .iter()
        .find(|row| json_text(row, "status").as_deref() != Some("RETIRED"))
        .and_then(|row| json_text(row, "id"))
}

/// What the launch brings beside the plan.
pub(super) struct Given<'a> {
    /// The runtime's recorded admission.
    pub admission: Option<&'a str>,
    /// `--effort` as the person wrote it; it wins over the plan's and the
    /// optimizer's.
    pub effort: Option<&'a str>,
}

pub(super) fn workers(
    context: &GlobalContext,
    set: &wefton_cli::compose::ServiceSet,
    agents: &dyn AgentService,
    plan: &mut PersistedPlan,
    mut request: SpawnRequest,
    given: Given<'_>,
    handles: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<Vec<Assignment>, WeftonError> {
    let Given {
        admission,
        effort: written_effort,
    } = given;
    let project = &request.project_id.clone();
    let actor = &request.actor.clone();
    // Check sender authority before recording a scope reservation. Spawn
    // and ask still enforce their own authorization under service locks.
    use wefton_policy_rules::rbac::{Principal, parse_principal};
    let leader = match parse_principal(actor) {
        Principal::Human(_) => match agents.current_leader(project)? {
            Some(leader) => leader,
            None => {
                let reseat = reseat_candidate(agents, project);
                return Err(failure(
                    ErrorCode::InvalidInput,
                    &elect_leader_message(project, actor, reseat.as_deref()),
                    "ask_sender_unresolved",
                ));
            }
        },
        Principal::Agent(id)
            if {
                let row = agents.get_agent(&id)?;
                json_text(&row, "projectId").as_ref() == Some(project)
                    && json_text(&row, "role").as_deref() == Some("leader")
                    && json_text(&row, "status").as_deref() != Some("RETIRED")
            } =>
        {
            id
        }
        _ => {
            return Err(failure(
                ErrorCode::Forbidden,
                "only a human or a live project leader may spawn workers / 僅限人員或在任專案領導者建立工人",
                "agent_spawn_forbidden",
            ));
        }
    };
    if plan.status == "planned" {
        reserve_scope(context, set, plan)?;
    }
    let snapshot = plan.clone();
    let ordered = ordered_parts(&snapshot)
        .into_iter()
        .filter(|p| p.state != "queued_conflict")
        .collect::<Vec<_>>();
    if ordered.is_empty() {
        return Err(usage("no runnable parts / 沒有可派工的部分"));
    }
    let defs = ordered.iter().map(|p| p.definition()).collect::<Vec<_>>();
    let groups = wefton_dispatcher_rules::dependency::worker_groups(&defs)
        .into_iter()
        .map(|indices| indices.into_iter().map(|i| ordered[i]).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    // launch --task starts that task instead of making a second one. That is
    // the single-group plan: several groups expand the brief task into worker
    // tasks, each carrying the brief bytes.
    let brief_task = plan.brief_task_id.clone().filter(|_| groups.len() == 1);
    let name = request.name.clone().unwrap_or_default();
    let mut unique = BTreeSet::new();
    let mut claims = Vec::new();
    let store = inputs_of(set)?.0.state.project_store(project)?;
    let existing = store.list("agents", &|_| true)?;
    for group in &groups {
        let label = if groups.len() > 1 {
            format!("{name}-{}", group[0].id)
        } else {
            name.to_owned()
        };
        let id = format!("dispatch:{}:{}", plan.plan_id, group[0].id);
        // Spawn and roster lookup compare Unicode lowercase. Check every
        // label before a partial launch pins the name for all retries.
        let folded = label.to_lowercase();
        if !valid_name(&label) || !unique.insert(folded.clone()) {
            return Err(failure(
                ErrorCode::InvalidInput,
                &format!("invalid or duplicate worker name {label} / 工人名稱無效或重複 {label}"),
                "name_invalid",
            ));
        }
        let claim = wefton_agents::agent_dispatch::check_first_turn_request(store, agents, project, actor, &id)
            .map_err(|mut error| {
                if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "ask_request_id_invalid") {
                    error.message = format!(
                        "Part {} cannot form a worker request id. Use a shorter --part id with ASCII letters, digits or ._:- / 分段 {} 無法產生工人請求識別碼。請縮短 --part 識別碼，僅使用英數字或 ._:-",
                        group[0].id, group[0].id
                    );
                }
                error
            })?;
        let taken = existing.iter().any(|row| {
            let Some(JsonValue::String(existing_name)) = row.fields.get("name") else {
                return false;
            };
            existing_name.to_lowercase() == folded && Some(&row.id) != claim.as_ref()
        });
        if taken {
            return Err(failure(
                ErrorCode::Conflict,
                &format!("worker name {label} is in use / 工人名稱 {label} 已使用"),
                "name_in_use",
            ));
        }
        claims.push((label, id));
    }
    // An optimizer may choose a different seat for each group. Check the
    // entire set before recording a launch or spawning the first worker.
    let mut prepared = Vec::new();
    let mut live = if context.data_dir.join("optimizer.json").is_file() {
        Some(live_catalog(set, handles, project, "worker")?)
    } else {
        None
    };
    for (group, (_, id)) in groups.iter().zip(&claims) {
        request.model = Some(plan.worker_model.clone());
        request.runtime = Some(plan.worker_runtime.clone());
        request.effort = wefton_feature_ports::launch_plan::in_order(
            written_effort,
            None,
            plan.worker_effort.as_deref(),
            None,
        )
        .map(|(effort, _)| effort.to_owned());
        let mut guidance = String::new();
        if let Some(catalog) = &mut live
            && group[0].task_id.is_none()
        {
            guidance = crate::optimizer::ledger::dispatch(
                context,
                project,
                id,
                plan.goal.clone(),
                &mut request,
            )?;
            if let Some(written) = written_effort {
                request.effort = Some(written.to_owned());
            }
            let runtime = request.runtime.as_deref().unwrap_or_default();
            let model = request.model.as_deref().unwrap_or_default();
            revalidate_route(catalog, "worker", runtime, model, &request.effort)?;
            catalog::check_reserve(catalog, &plan.tier, runtime, model)?;
            for row in catalog
                .iter_mut()
                .filter(|row| row.runtime == runtime && row.model == model)
            {
                row.load_count = row.load_count.saturating_add(1);
            }
        }
        prepared.push((
            request.runtime.take(),
            request.model.take(),
            request.effort.take(),
            guidance,
        ));
    }
    // Whatever launches can start: prove every prepared seat with the
    // one start function BEFORE "launching" is stored. Seats whose
    // runtime resolves later prove at spawn instead.
    for (runtime, model, effort, _) in &prepared {
        if let (Some(runtime), Some(model)) = (runtime, model) {
            prove_launch_choice(
                set,
                handles,
                project,
                "worker",
                runtime,
                model,
                effort.as_deref(),
            )?;
        }
    }
    if plan.status == "planned" {
        plan.status = "launching".into();
        plan.launch_name = Some(name);
        save_plan(context, plan)?;
    }
    let mut results = Vec::new();
    for ((group, (label, id)), choice) in groups.iter().zip(claims).zip(prepared) {
        let first = group[0];
        if let (Some(agent), Some(task)) = (&first.agent_id, &first.task_id) {
            results.push((agent.clone(), task.clone(), first.id.clone()));
            continue;
        }
        let guidance;
        (request.runtime, request.model, request.effort, guidance) = choice;
        let mut routing = slice_routing(group);
        if !guidance.is_empty() {
            routing.push_str("\n\nGuidance / 指引\n");
            routing.push_str(&guidance);
        }
        let brief = plan.goal.clone();
        let digest = wefton_foundation::sha256_hex(brief.as_bytes());
        if plan.brief_sha256.as_ref() != Some(&digest) {
            return Err(hash_mismatch());
        }
        request.name = Some(label);
        let spawned = agents.spawn_agent_for_request(&request, &id)?;
        let agent = spawn_id(&spawned)?;
        for part in group {
            audit_dispatch(
                set,
                actor,
                "dispatch.brief.verified",
                project,
                &plan.plan_id,
                &[("part", &part.id), ("briefSha256", &digest)],
            )?;
        }
        if let Some(admission) = admission {
            crate::app_entry::runtime_reporting::record_assignment(
                store,
                &agent,
                &plan.worker_runtime,
                admission,
            )?;
        }
        let began = agents.begin_ask(&wefton_feature_ports::sessions::AskRequest {
            routing: Some(routing),
            agent: agent.clone(),
            text: brief,
            actor: actor.clone(),
            project_id: Some(project.clone()),
            from: Some(leader.clone()),
            request_id: Some(id.clone()),
            task: brief_task.clone(),
            task_assign: true,
            task_tier: Some(plan.tier.clone()),
            write: true,
            model: request.model.clone(),
            effort: request.effort.clone(),
            named_choice: Default::default(),
            timeout_min: None,
            context: None,
            ignore_quota: false,
            // `dispatch launch --task` starts a stored task with a new seat:
            // the dispatch flow's own ask, the blessed move an ask gate
            // otherwise refuses (`ask_may_change_task`).
            kind: brief_task.clone().map(|_| "dispatch".to_string()),
            files: group
                .iter()
                .flat_map(|part| part.files.iter().cloned())
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect(),
        })?;
        let task = json_text(&began, "taskId").ok_or_else(|| {
            failure(
                ErrorCode::IntegrityFailure,
                "worker ask returned no task id / 工人提問沒有回傳任務編號",
                "dispatch_no_task",
            )
        })?;
        crate::optimizer::ledger::bind(context, project, &id, &task)?;
        #[cfg(test)]
        if INTERRUPT.with(|flag| flag.replace(false)) {
            return Err(usage("interrupted"));
        }
        for part in &mut plan.parts {
            if group.iter().any(|p| p.id == part.id) {
                part.state = "launched".into();
                part.task_id = Some(task.clone());
                part.agent_id = Some(agent.clone());
            }
        }
        plan.worker_agent_id.get_or_insert_with(|| agent.clone());
        plan.task_id.get_or_insert_with(|| task.clone());
        results.push((agent, task, first.id.clone()));
        if results.len() < groups.len() {
            save_plan(context, plan)?;
        }
    }
    plan.status = "launched".into();
    save_plan(context, plan)?;
    Ok(results)
}
