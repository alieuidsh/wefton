use super::*;
use wefton_policy_rules::rbac::{AgentRole, can};
use wefton_state_ports::store::WriteAttempt;

fn rejected(reason: &str) -> WeftonError {
    refuse_detail(
        ErrorCode::Forbidden,
        reason.to_string(),
        "reason",
        JsonValue::String(reason.to_string()),
    )
}

fn tier_refuse(reason: &str, en: &str, zh: &str) -> WeftonError {
    refuse_detail(
        ErrorCode::Forbidden,
        format!("{en} / {zh}"),
        "reason",
        JsonValue::String(reason.to_string()),
    )
}

fn returned_to_leader_refuse() -> WeftonError {
    tier_refuse(
        "dispatch_returned_to_leader",
        "dispatch refused: the third FAIL returns the ticket to the leader",
        "派發已拒絕：第三次 FAIL 將任務交回負責人",
    )
}

fn budget_refuse() -> WeftonError {
    let calls = wefton_contracts::dispatch_directives::DEFAULT_TIER_BUDGET_MODEL_CALLS;
    tier_refuse(
        "dispatch_budget_exhausted",
        &format!(
            "dispatch refused: ticket budget exhausted; a task may use {calls} model calls by default, tokens uncapped. Raise it with `wefton settings set task_budget '{{\"max_model_calls\":40}}'`"
        ),
        &format!(
            "派發已拒絕：任務預算已用盡；一個任務預設可用 {calls} 次模型呼叫，Token 不設限。可用 `wefton settings set task_budget '{{\"max_model_calls\":40}}'` 調高"
        ),
    )
}

fn unsigned_field(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<u64> {
    match fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        Some(JsonValue::Number(JsonNumber::Signed(value))) if *value >= 0 => Some(*value as u64),
        _ => None,
    }
}

fn flag_field(fields: &BTreeMap<String, JsonValue>, key: &str) -> bool {
    matches!(fields.get(key), Some(JsonValue::Bool(true)))
}

/// Project policy budget `policy.limits.task_budget.{max_model_calls,max_tokens}`.
fn policy_budget(
    root: &dyn StorePort,
    project: &str,
) -> Result<(Option<u64>, Option<u64>), WeftonError> {
    // The lifecycle may be scoped to the project store. Project policy lives
    // in the root store retained when that scope was created.
    let Some(record) = root.get("projects", project)? else {
        return Ok((None, None));
    };
    let limits = record.fields.get("policy").and_then(|policy| match policy {
        JsonValue::Object(policy) => policy.get("limits"),
        _ => None,
    });
    Ok(configured_task_budget(limits.unwrap_or(&JsonValue::Null)))
}

/// The project's caps on model calls and tokens before a task override.
pub fn configured_task_budget(limits: &JsonValue) -> (Option<u64>, Option<u64>) {
    let JsonValue::Object(limits) = limits else {
        return (None, None);
    };
    let Some(JsonValue::Object(budget)) = limits.get("task_budget") else {
        return (None, None);
    };
    (
        unsigned_field(budget, "max_model_calls"),
        unsigned_field(budget, "max_tokens"),
    )
}

struct TicketBudget {
    max_model_calls: u64,
    max_tokens: Option<u64>,
    spent_model_calls: u64,
    spent_tokens: u64,
}

fn ticket_budget(
    root: &dyn StorePort,
    project: &str,
    stored: &StoredRecord,
) -> Result<TicketBudget, WeftonError> {
    let (policy_max_calls, policy_max_tokens) = policy_budget(root, project)?;
    Ok(TicketBudget {
        max_model_calls: unsigned_field(&stored.fields, "budgetMaxModelCalls")
            .or(policy_max_calls)
            .unwrap_or(wefton_contracts::dispatch_directives::DEFAULT_TIER_BUDGET_MODEL_CALLS),
        max_tokens: unsigned_field(&stored.fields, "budgetMaxTokens").or(policy_max_tokens),
        spent_model_calls: unsigned_field(&stored.fields, "budgetModelCallsSpent").unwrap_or(0),
        spent_tokens: unsigned_field(&stored.fields, "budgetTokensSpent").unwrap_or(0),
    })
}

const PREPAID: &str = "budgetReservedOwnerEpoch";

fn prepaid(task: &StoredRecord, agent: &str) -> Result<bool, WeftonError> {
    Ok(record_text(task, "assignee") == Some(agent)
        && unsigned_field(&task.fields, PREPAID)
            == Some(owner_epoch(task.fields.get("ownerEpoch"))?))
}

/// Check before routing a new ask or opening a transport. The send guard
/// repeats this under the project lock, including for already queued work.
pub fn check_turn_budget(
    root: &dyn StorePort,
    project: &str,
    task: &StoredRecord,
    agent: &str,
) -> Result<(), WeftonError> {
    if !prepaid(task, agent)? && ticket_budget(root, project, task)?.exhausted() {
        return Err(budget_refuse());
    }
    Ok(())
}

/// Committed in the same batch as the dispatch journal's intent -> sending
/// transition. No debit for an abandoned intent or a replayed acknowledgement.
pub fn charge_turn_budget(
    root: &dyn StorePort,
    project: &str,
    mut task: StoredRecord,
    agent: &str,
) -> Result<wefton_state_ports::store::AuditedChange, WeftonError> {
    let mut budget = ticket_budget(root, project, &task)?;
    if prepaid(&task, agent)? {
        task.fields.remove(PREPAID);
    } else {
        if budget.exhausted() {
            return Err(budget_refuse());
        }
        budget.spent_model_calls += 1;
        put(
            &mut task.fields,
            "budgetModelCallsSpent",
            JsonValue::Number(JsonNumber::Unsigned(budget.spent_model_calls)),
        );
    }
    put(
        &mut task.fields,
        "budgetExhausted",
        JsonValue::Bool(budget.exhausted()),
    );
    Ok(wefton_state_ports::store::AuditedChange::Replace {
        collection: "tasks".into(),
        record: task,
    })
}

impl TicketBudget {
    fn exhausted(&self) -> bool {
        self.spent_model_calls >= self.max_model_calls
            || self.max_tokens.is_some_and(|max| self.spent_tokens >= max)
    }
    fn audit_fields(&self, data: &mut BTreeMap<String, JsonValue>) {
        put(
            data,
            "budgetModelCallsSpent",
            JsonValue::Number(JsonNumber::Unsigned(self.spent_model_calls)),
        );
        put(
            data,
            "budgetTokensSpent",
            JsonValue::Number(JsonNumber::Unsigned(self.spent_tokens)),
        );
        put(
            data,
            "budgetMaxModelCalls",
            JsonValue::Number(JsonNumber::Unsigned(self.max_model_calls)),
        );
        put(
            data,
            "budgetMaxTokens",
            self.max_tokens.map_or(JsonValue::Null, |value| {
                JsonValue::Number(JsonNumber::Unsigned(value))
            }),
        );
    }
}

fn agent(tasks: &TaskLifecycle, project: &str, reference: &str) -> Option<(String, String)> {
    let id = tasks
        ._agents
        .resolve_agent_id(reference, Some(project))
        .ok()?;
    let JsonValue::Object(fields) = tasks._agents.get_agent(&id).ok()? else {
        return None;
    };
    let text = |key| match fields.get(key) {
        Some(JsonValue::String(s)) => Some(s.as_str()),
        _ => None,
    };
    if text("projectId") != Some(project) || text("status") == Some("RETIRED") {
        return None;
    }
    Some((id, text("role")?.to_owned()))
}

fn authorize(tasks: &TaskLifecycle, task: &TaskRecord, actor: &str) -> Result<String, WeftonError> {
    let id = agent_id_of(actor).ok_or_else(|| rejected("dispatch_role_refused"))?;
    let valid = agent(tasks, &task.project_id, id)
        .is_some_and(|(resolved, role)| resolved == id && role == "dispatcher")
        && can(actor, "task.assign", Some(AgentRole::Dispatcher));
    if !valid {
        return Err(rejected("dispatch_role_refused"));
    }
    // The dispatcher holds its tickets while it dispatches them; work with
    // no holder yet may also be dispatched, straight to its seat. Work held
    // by another seat stays refused.
    if task.assignee.as_deref() != Some(id) && task.assignee.is_some() {
        return Err(rejected("dispatch_not_holder"));
    }
    Ok(id.to_owned())
}

fn assign(
    tasks: &TaskLifecycle,
    task: &TaskRecord,
    seat: &str,
    now: &JsonValue,
    fields: &mut BTreeMap<String, JsonValue>,
    extra_changes: &mut Vec<wefton_state_ports::store::AuditedChange>,
) -> Result<(), WeftonError> {
    let path: &[TaskState] = match task.state {
        TaskState::Pending => &[],
        TaskState::Assigned => &[TaskState::Ready, TaskState::Assigned],
        _ => &[TaskState::Assigned],
    };
    let mut from = task.state.clone();
    for next in path {
        assert_transition(&from, next)?;
        from = next.clone();
    }

    // The assignment pin at dispatch, same rule as delegation.
    // Clear any prior assignee's pin when the replacement has no verified base.
    let base = super::assignment_base(tasks, &task.project_id, &task.id, seat)?;
    let task_mod = fields.get("mod").cloned();
    let limit = || {
        super::flow::project_round_limit(tasks.machine_store(), &task.project_id, task_mod.as_ref())
    };
    let cycle = Some(wefton_state_ports::assignee::FreshCycle(
        tasks._state.store(),
        &task.id,
        &limit,
        extra_changes,
    ));
    wefton_state_ports::assignee::set_holder(fields, seat, base, cycle)?;
    put(
        fields,
        "state",
        JsonValue::String(state_text(&from).to_owned()),
    );
    put(fields, "updatedAt", now.clone());
    put(fields, "assignedAt", now.clone());
    Ok(())
}

fn finish(
    tasks: &TaskLifecycle,
    stored: &wefton_state_ports::store::StoredRecord,
    actor: &str,
    action: &str,
    patch: BTreeMap<String, JsonValue>,
    data: JsonValue,
    attempt: &mut WriteAttempt,
) -> Result<TaskRecord, WeftonError> {
    let written = attempt.write(patch_stored(tasks, &stored.id, stored.version, patch))?;
    let result = decode_record(&written)?;
    audit_task_details(tasks, actor, action, &result, &data)?;
    Ok(result)
}

fn finish_move(
    tasks: &TaskLifecycle,
    updated: wefton_state_ports::store::StoredRecord,
    extra: Vec<wefton_state_ports::store::AuditedChange>,
    actor: &str,
    action: &str,
    data: BTreeMap<String, JsonValue>,
    attempt: &mut WriteAttempt,
) -> Result<TaskRecord, WeftonError> {
    let result = attempt.write(super::flow::commit_task_move(tasks, updated, extra))?;
    audit_task_details(tasks, actor, action, &result, &JsonValue::Object(data))?;
    Ok(result)
}

pub(super) fn dispatch_task(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
    plan: DispatchPlan,
    attempt: &mut WriteAttempt,
) -> Result<TaskRecord, WeftonError> {
    let project = decode_record(&load_stored(tasks, task_id)?)?.project_id;
    let _lock = project_lock(tasks, &project)?;
    let stored = load_stored(tasks, task_id)?;
    let task = decode_record(&stored)?;
    // Terminal router states refuse stably on every repeat, without re-audit.
    if flag_field(&stored.fields, "tierReturnedToLeader") {
        return Err(returned_to_leader_refuse());
    }
    if flag_field(&stored.fields, "budgetExhausted") {
        return Err(budget_refuse());
    }
    // Budget is checked before holder authorization: after the first launch
    // the worker (not the dispatcher) holds the ticket, so a holder-first
    // order would never reach the budget refusal or its audit. Exhaustion
    // is a property of the stored ticket and policy, checked once here;
    // the first exhausted attempt marks and audits it, repeats refuse
    // stably via the flag above.
    let budget = ticket_budget(tasks.report_root.store(), &project, &stored)?;
    if budget.exhausted() {
        let mut patch = BTreeMap::new();
        put(&mut patch, "budgetExhausted", JsonValue::Bool(true));
        put(&mut patch, "budgetExhaustedAt", stamp(tasks)?);
        budget.audit_fields(&mut patch);
        let mut data = BTreeMap::new();
        budget.audit_fields(&mut data);
        put(
            &mut data,
            "reason",
            JsonValue::String("dispatch_budget_exhausted".to_owned()),
        );
        finish(
            tasks,
            &stored,
            actor,
            "task.dispatch_budget_exhausted",
            patch,
            JsonValue::Object(data),
            attempt,
        )?;
        return Err(budget_refuse());
    }
    let dispatcher = authorize(tasks, &task, actor)?;
    let (seat, role) =
        agent(tasks, &project, &plan.seat).ok_or_else(|| rejected("dispatch_seat_invalid"))?;
    if seat == dispatcher || !matches!(role.as_str(), "worker" | "reviewer" | "researcher") {
        return Err(rejected("dispatch_seat_invalid"));
    }
    let reviewer = if plan.reviewer == "any" {
        "any".to_string()
    } else {
        let (id, role) = agent(tasks, &project, &plan.reviewer)
            .ok_or_else(|| rejected("dispatch_reviewer_invalid"))?;
        if id == seat || role != "reviewer" {
            return Err(rejected("dispatch_reviewer_invalid"));
        }
        id
    };
    if wefton_contracts::dispatch_directives::tier_level(&plan.tier).is_none()
        || !matches!(plan.review.as_str(), "none" | "sampled" | "full")
    {
        return Err(invalid("invalid dispatch plan"));
    }
    // Tier router: deterministic T0-T3 ladder over stored FAIL count.
    // Tickets stored before tierFailCount existed derive it from reworkRound.
    let fail_count = unsigned_field(&stored.fields, "tierFailCount")
        .or_else(|| unsigned_field(&stored.fields, "reworkRound"))
        .map(|value| u32::try_from(value).unwrap_or(u32::MAX))
        .unwrap_or(0);
    // The first dispatch uses the dispatcher's plan. Only rework carries
    // the last dispatched tier into the retry ladder.
    let previous_tier = match stored.fields.get("tier") {
        Some(JsonValue::String(text))
            if fail_count > 0
                && wefton_contracts::dispatch_directives::tier_level(text).is_some() =>
        {
            text.clone()
        }
        _ => plan.tier.clone(),
    };
    let previous_worker = match stored.fields.get("tierLastWorker") {
        Some(JsonValue::String(text)) if !text.is_empty() => Some(text.clone()),
        _ => None,
    };
    let route = wefton_contracts::dispatch_directives::route_for_fail(&previous_tier, fail_count)
        .ok_or_else(|| invalid("invalid dispatch plan"))?;
    let now = stamp(tasks)?;
    if route.return_to_leader {
        let mut updated = stored.clone();
        let fields = &mut updated.fields;
        if task.assignee.as_ref() != Some(&task.creator) {
            put(
                fields,
                "ownerEpoch",
                next_owner_epoch(stored.fields.get("ownerEpoch"))?,
            );
        }
        // Back to the one who asked; the work's start commit stays with the task.
        let base = stored
            .fields
            .get("assignedBase")
            .cloned()
            .unwrap_or(JsonValue::Null);
        wefton_state_ports::assignee::set_holder(fields, &task.creator, base, None)?;
        put(fields, "state", JsonValue::String("ASSIGNED".to_owned()));
        put(fields, "updatedAt", now.clone());
        put(fields, "assignedAt", now.clone());
        put(fields, "returnedBy", JsonValue::String(dispatcher.clone()));
        put(fields, "tierReturnedToLeader", JsonValue::Bool(true));
        put(fields, "returnedToLeaderAt", now);
        put(
            fields,
            "tierSeatClass",
            JsonValue::String(route.seat_class.clone()),
        );
        append_dead_ends(
            tasks,
            &stored.fields,
            task_id,
            &task.creator,
            Some(&dispatcher),
            fields,
        );
        let mut data = BTreeMap::new();
        put(
            &mut data,
            "reasons",
            JsonValue::String("dispatch_returned_to_leader".to_owned()),
        );
        put(&mut data, "tier", JsonValue::String(route.tier.clone()));
        put(
            &mut data,
            "tierSeatClass",
            JsonValue::String(route.seat_class.clone()),
        );
        put(
            &mut data,
            "tierFailCount",
            JsonValue::Number(JsonNumber::Unsigned(u64::from(fail_count))),
        );
        finish_move(
            tasks,
            updated,
            Vec::new(),
            actor,
            "task.returned",
            data,
            attempt,
        )?;
        return Err(returned_to_leader_refuse());
    }
    if fail_count == 1
        && let Some(previous) = &previous_worker
        && seat != *previous
    {
        return Err(tier_refuse(
            "dispatch_resume_same_worker_required",
            "dispatch refused: resume the same worker after the first FAIL",
            "派發已拒絕：第一次 FAIL 後須由同一位工作者續作",
        ));
    }
    if fail_count == 2
        && let Some(previous) = &previous_worker
        && seat == *previous
    {
        return Err(tier_refuse(
            "dispatch_redesign_new_worker_required",
            "dispatch refused: a redesign with a new worker is required after the second FAIL",
            "派發已拒絕：第二次 FAIL 後須重新設計並改派新工作者",
        ));
    }
    if fail_count >= 1 && plan.tier != route.tier {
        return Err(tier_refuse(
            "dispatch_tier_route_mismatch",
            "dispatch refused: tier must follow the T0-T3 router for this ticket",
            "派發已拒絕：等級須依 T0-T3 路由規則",
        ));
    }
    // Whether a skill's folder is still as approved is looked up at the turn.
    let (valid_skills, dropped_skills) = known_skills(tasks._state.store(), &plan.skills)?;
    let mut updated = stored.clone();
    let patch = &mut updated.fields;
    let mut extra_changes = Vec::new();
    let declared = super::write_paths::stored_declared_paths(&stored.fields)?;
    if let Some(normalized) = super::write_paths::normalized_declared_paths(declared.as_deref())? {
        put(
            patch,
            "declaredPaths",
            JsonValue::Array(normalized.into_iter().map(JsonValue::String).collect()),
        );
    }
    assign(tasks, &task, &seat, &now, patch, &mut extra_changes)?;
    if task.assignee.as_ref() != Some(&seat) {
        if stored.fields.contains_key("ownerEpoch") {
            put(
                patch,
                "ownerEpoch",
                next_owner_epoch(stored.fields.get("ownerEpoch"))?,
            );
        }
        if let Some(previous) = task.assignee.as_deref() {
            wefton_state_ports::reminders::record_handover(patch, previous, &now);
        }
    }
    append_dead_ends(
        tasks,
        &stored.fields,
        task_id,
        &seat,
        Some(&dispatcher),
        patch,
    );
    let mut decision = BTreeMap::new();
    put(&mut decision, "seat", JsonValue::String(seat.clone()));
    put(&mut decision, "tier", JsonValue::String(plan.tier.clone()));
    let review = JsonValue::Object(BTreeMap::from([
        ("review".to_string(), JsonValue::String(plan.review)),
        ("reviewer".to_string(), JsonValue::String(reviewer)),
    ]));
    let list =
        |ids: Vec<String>| JsonValue::Array(ids.into_iter().map(JsonValue::String).collect());
    let (skills, dropped) = (list(valid_skills), list(dropped_skills));
    put(patch, "tier", JsonValue::String(plan.tier));
    let step_up_count = unsigned_field(&stored.fields, "tierStepUpCount").unwrap_or(0)
        + u64::from(route.redesign_required);
    let spent_model_calls = budget.spent_model_calls.saturating_add(1);
    put(
        patch,
        "tierSeatClass",
        JsonValue::String(route.seat_class.clone()),
    );
    put(
        patch,
        "tierFailCount",
        JsonValue::Number(JsonNumber::Unsigned(u64::from(fail_count))),
    );
    put(patch, "tierLastWorker", JsonValue::String(seat.clone()));
    put(
        patch,
        "tierStepUpCount",
        JsonValue::Number(JsonNumber::Unsigned(step_up_count)),
    );
    put(
        patch,
        "redesignRequired",
        JsonValue::Bool(route.redesign_required),
    );
    put(
        patch,
        "budgetModelCallsSpent",
        JsonValue::Number(JsonNumber::Unsigned(spent_model_calls)),
    );
    put(
        patch,
        "budgetTokensSpent",
        JsonValue::Number(JsonNumber::Unsigned(budget.spent_tokens)),
    );
    put(
        patch,
        "budgetMaxModelCalls",
        JsonValue::Number(JsonNumber::Unsigned(budget.max_model_calls)),
    );
    put(
        patch,
        "budgetMaxTokens",
        budget.max_tokens.map_or(JsonValue::Null, |v| {
            JsonValue::Number(JsonNumber::Unsigned(v))
        }),
    );
    // Dispatch already charges the first call. Only this ownership epoch
    // can redeem it, and only once, even if the seat is later reassigned.
    let epoch = owner_epoch(patch.get("ownerEpoch"))?;
    put(
        patch,
        PREPAID,
        JsonValue::Number(JsonNumber::Unsigned(epoch)),
    );
    put(patch, "budgetExhausted", JsonValue::Bool(false));
    put(
        &mut decision,
        "tierSeatClass",
        JsonValue::String(route.seat_class.clone()),
    );
    put(
        &mut decision,
        "tierFailCount",
        JsonValue::Number(JsonNumber::Unsigned(u64::from(fail_count))),
    );
    put(
        &mut decision,
        "redesignRequired",
        JsonValue::Bool(route.redesign_required),
    );
    put(
        &mut decision,
        "budgetModelCallsSpent",
        JsonValue::Number(JsonNumber::Unsigned(spent_model_calls)),
    );
    put(
        &mut decision,
        "budgetTokensSpent",
        JsonValue::Number(JsonNumber::Unsigned(budget.spent_tokens)),
    );
    put(
        &mut decision,
        "budgetMaxModelCalls",
        JsonValue::Number(JsonNumber::Unsigned(budget.max_model_calls)),
    );
    put(patch, "reviewPlan", review.clone());
    put(patch, "dispatchedBy", JsonValue::String(dispatcher));
    put(patch, "dispatchedAt", now);
    if matches!(&skills, JsonValue::Array(ids) if !ids.is_empty())
        && let Some(choices) = tasks._state.store().get("task-skill-choices", task_id)?
    {
        extra_changes.push(wefton_state_ports::store::AuditedChange::Delete {
            collection: "task-skill-choices".into(),
            id: task_id.into(),
            version: choices.version,
        });
    }
    put(patch, "skills", skills.clone());
    put(&mut decision, "reviewPlan", review);
    put(&mut decision, "skills", skills);
    put(&mut decision, "skillsDropped", dropped);
    finish_move(
        tasks,
        updated,
        extra_changes,
        actor,
        "task.dispatched",
        decision,
        attempt,
    )
}

pub(super) fn return_task(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
    reasons: &str,
    attempt: &mut WriteAttempt,
) -> Result<TaskRecord, WeftonError> {
    let project = decode_record(&load_stored(tasks, task_id)?)?.project_id;
    let _lock = project_lock(tasks, &project)?;
    let stored = load_stored(tasks, task_id)?;
    let task = decode_record(&stored)?;
    let dispatcher = authorize(tasks, &task, actor)?;
    if reasons.trim().is_empty() {
        return Err(invalid("reasons must not be empty"));
    }
    let reasons = reasons.to_string();
    let now = stamp(tasks)?;
    let mut updated = stored.clone();
    let patch = &mut updated.fields;
    let mut extra_changes = Vec::new();
    assign(tasks, &task, &task.creator, &now, patch, &mut extra_changes)?;
    if task.assignee.as_ref() != Some(&task.creator) {
        put(
            patch,
            "ownerEpoch",
            next_owner_epoch(stored.fields.get("ownerEpoch"))?,
        );
    }
    append_dead_ends(
        tasks,
        &stored.fields,
        task_id,
        &task.creator,
        Some(&dispatcher),
        patch,
    );
    put(patch, "returnedBy", JsonValue::String(dispatcher));
    put(patch, "returnReasons", JsonValue::String(reasons.clone()));
    put(patch, "returnedAt", now);
    let data = BTreeMap::from([("reasons".to_owned(), JsonValue::String(reasons))]);
    finish_move(
        tasks,
        updated,
        extra_changes,
        actor,
        "task.returned",
        data,
        attempt,
    )
}

/// The leader (or a human) sends reported work back to its worker with a
/// remark of its own, without a review. The worker keeps the task and the
/// same owner epoch; the send-back counts as a leader-return round of its
/// own, and the worker gets the remark like a finding.
///
/// One step: the state change and the message to the worker commit in one
/// store transaction, or neither does. A retired worker, a missing seat or
/// a failed write leaves the task REPORTED with one sentence saying why.
/// A person returning without an active leader is allowed; the sender is
/// that person.
pub(super) fn leader_return_task(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
    reason: &str,
    repair: Option<&RepairReturn<'_>>,
    attempt: &mut WriteAttempt,
) -> Result<TaskRecord, WeftonError> {
    use wefton_feature_ports::review_freshness as freshness;
    use wefton_state_ports::store::{AuditedChange, InsertRecord};

    let project = decode_record(&load_stored(tasks, task_id)?)?.project_id;
    let _lock = project_lock(tasks, &project)?;
    let stored = load_stored(tasks, task_id)?;
    let task = decode_record(&stored)?;
    require_leader_or_human(tasks, &project, actor, "task return")?;
    if task.state != TaskState::Reported {
        return Err(tier_refuse(
            "task_return_not_reported",
            &format!(
                "task return needs a reported task ({} is {:?}); the worker already has it",
                task_id, task.state,
            ),
            &format!(
                "task return 需要已報告的任務（{} 的狀態為 {:?}）；工作者已持有此任務",
                task_id, task.state,
            ),
        ));
    }
    if reason.trim().is_empty() {
        return Err(invalid("reason must not be empty"));
    }
    assert_transition(&TaskState::Reported, &TaskState::InProgress)?;
    let store = tasks._state.store();
    let mut updated = stored.clone();
    let rejection = match (
        repair,
        super::record_text(&stored, freshness::REPAIR_PENDING),
    ) {
        (Some(choice), Some(review)) if stored.fields.contains_key(freshness::REPAIR_LEADER) => {
            let base = return_repair_base(store, &stored, review, choice.before_repair)?;
            let (seat, dispatcher) = return_repair_seat(tasks, &stored, &project, choice.seat)?;
            Some((choice, review, base, seat, dispatcher))
        }
        (None, None) => None,
        _ => {
            return Err(tier_refuse(
                "repair_return_unavailable",
                "The task needs a pending repair awaiting the leader's decision to return it this way",
                "任務須有等待領導者決定的修補，才能以此方式退回",
            ));
        }
    };
    let worker = rejection
        .as_ref()
        .map(|(_, _, _, seat, _)| seat.clone())
        .or_else(|| task.assignee.clone().filter(|name| !name.is_empty()));
    let Some(worker) = worker else {
        return Err(tier_refuse(
            "task_return_worker_unconfirmed",
            "task return refused: the task has no worker, it stays REPORTED",
            "task return 已拒絕：任務沒有工作者，維持 REPORTED",
        ));
    };
    // Sender and receiver follow the same rule as every task message: a
    // non-retired agent in the project. A person returning without an
    // active leader is allowed; the sender is that person.
    let roster = tasks._agents.roster(&project)?;
    let live = |id: &str| {
        roster.iter().any(|entry| {
            entry.project_id == project
                && entry.agent_id.as_deref() == Some(id)
                && !entry
                    .statuses
                    .values()
                    .any(|status| status.eq_ignore_ascii_case("retired"))
        })
    };
    if !live(&worker) {
        return Err(tier_refuse(
            "task_return_worker_unconfirmed",
            &format!(
                "task return refused: worker {worker} is retired or not in the project, the task stays REPORTED"
            ),
            &format!("task return 已拒絕：工作者 {worker} 已退休或不在專案中，任務維持 REPORTED"),
        ));
    }
    let sender = match tasks._agents.current_leader(&project)? {
        Some(leader) if live(&leader) => leader,
        _ if is_human(actor) => actor.to_owned(),
        _ => {
            return Err(tier_refuse(
                "task_return_sender_unconfirmed",
                "task return refused: no active leader sends it and the sender is not a person, the task stays REPORTED",
                "task return 已拒絕：沒有上線的領導者可以發送，且發送者不是人類，任務維持 REPORTED",
            ));
        }
    };
    let round = unsigned_field(&stored.fields, "leaderReturnRound")
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| invalid("leader return round is out of range"))?;
    let revision = task.report_revision;
    let mut epoch = owner_epoch(stored.fields.get("ownerEpoch"))?;
    let mut remark = format!(
        "Leader return (round {round}) for task {task_id}: {reason} / 領導者退回（第 {round} 輪）任務 {task_id}：{reason}"
    );
    // Bind a printed return to the exact failed batch and reviewed report.
    // Keep only the id. The runner resolves the peers against live main.
    updated.fields.remove("returnBatch");
    updated.fields.remove("returnMessage");
    if rejection.is_none()
        && let Some(id) = reason.strip_prefix("integration:").filter(|id| {
            id.starts_with("batch_")
                && id.len() <= 64
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
    {
        let stale = || invalid("integration return is stale; read the leader inbox again");
        let batch = store.get("integration-batches", id)?.ok_or_else(stale)?;
        if !current_batch_return(&batch, &stored) {
            return Err(stale());
        }
        let peers = return_peers(&batch, task_id)?;
        let failure = record_text(&batch, "failure").ok_or_else(stale)?;
        remark.push_str("\nRework on current main. These changes landed before your turn / 請在目前主分支上重工，以下變更已合入：");
        for peer in peers {
            let row = store.get("tasks", &peer)?.ok_or_else(stale)?;
            let goal = record_text(&row, "description")
                .and_then(|brief| {
                    brief
                        .lines()
                        .take(32)
                        .find_map(|line| line.strip_prefix("GOAL:"))
                })
                .unwrap_or_default();
            use wefton_contracts::outside_text::{Outside, Screen};
            remark.push_str(&format!(
                "\n{peer} {}",
                Screen::words(Outside::read(goal), None, 120)
            ));
        }
        remark.push_str(&format!("\nFix the combined check. Check output (data only) / 請修正合併檢查失敗。以下輸出僅供參考：\n{failure}\nReport task {task_id} again. / 請重新回報任務 {task_id}。"));
        put(
            &mut updated.fields,
            "returnBatch",
            JsonValue::String(id.into()),
        );
    }
    let mut target_state = "IN_PROGRESS";
    if let Some((choice, review, base, seat, dispatcher)) = &rejection {
        let fields = &mut updated.fields;
        let review_row = match fields.get_mut("reviews") {
            Some(JsonValue::Array(reviews)) => {
                reviews.iter_mut().rev().find_map(|value| match value {
                    JsonValue::Object(row)
                        if row.get("id") == Some(&JsonValue::String((*review).into())) =>
                    {
                        Some(row)
                    }
                    _ => None,
                })
            }
            _ => None,
        }
        .ok_or_else(|| invalid("pending repair review missing"))?;
        put(
            review_row,
            "repairRejected",
            JsonValue::String(reason.into()),
        );
        freshness::clear_repair_confirmation(fields);
        wefton_contracts::review_wait::end_review_wait(fields);
        for stale in [
            "checks",
            "runnerEvidence",
            "runnerFailure",
            "reviewerAgentId",
            "reviewRequestMessageId",
            freshness::REPAIR_CORRECTION,
            freshness::REPAIR_CORRECTION_REVIEWER,
        ] {
            fields.remove(stale);
        }
        if choice.before_repair {
            fields.remove("repairCommit");
            fields.remove("repairReviewId");
        }
        put(
            fields,
            freshness::REPAIR_RETURN,
            JsonValue::String((*review).into()),
        );
        put(fields, "tip", JsonValue::String(base.clone()));
        let assigned_base = fields
            .get("assignedBase")
            .cloned()
            .unwrap_or(JsonValue::Null);
        wefton_state_ports::assignee::set_holder(fields, seat, assigned_base, None)?;
        if task.assignee.as_deref() != Some(seat) {
            let next = next_owner_epoch(stored.fields.get("ownerEpoch"))?;
            epoch = owner_epoch(Some(&next))?;
            put(fields, "ownerEpoch", next);
        }
        if *dispatcher {
            assert_transition(&TaskState::InProgress, &TaskState::Assigned)?;
            target_state = "ASSIGNED";
            remark.push_str(&format!("\nRepair unconfirmed. Dispatch this task for rework from commit {base}. / 修補未獲確認。請以提交 {base} 為起點派發重工。"));
        } else {
            remark.push_str(&format!("\nRepair unconfirmed. Rework from commit {base}. / 修補未獲確認。請以提交 {base} 為起點重工。"));
        }
    }
    let key = format!("leader-return:{task_id}:{revision}:{round}");
    let duplicate = if rejection.is_some() {
        store.get("messages", &key)?.is_some()
    } else {
        !store.list("messages", &|row| {
            matches!(row.fields.get("project_id"), Some(JsonValue::String(value)) if value == &project)
                && matches!(row.fields.get("idempotency_key"), Some(JsonValue::String(value)) if value == &key)
        })?.is_empty()
    };
    if duplicate {
        return Err(refuse_detail(
            ErrorCode::Conflict,
            format!(
                "task return refused: round {round} was already sent for {task_id}, the task stays REPORTED"
            ),
            "reason",
            JsonValue::String("task_return_duplicate".to_string()),
        ));
    }
    let envelope = wefton_contracts::proto_envelope::create_envelope(
        wefton_contracts::proto_envelope::EnvelopeInput {
            project_id: project.clone(),
            from: sender,
            to: worker,
            message_type: wefton_contracts::proto_vocab::MessageType::Question,
            body: [
                ("kind".to_owned(), JsonValue::String("leader_return".into())),
                ("text".to_owned(), JsonValue::String(remark)),
                ("taskId".to_owned(), JsonValue::String(task_id.to_owned())),
                (
                    "reportRevision".to_owned(),
                    JsonValue::Number(JsonNumber::Unsigned(revision)),
                ),
                (
                    "round".to_owned(),
                    JsonValue::Number(JsonNumber::Unsigned(round)),
                ),
                ("reason".to_owned(), JsonValue::String(reason.to_owned())),
            ]
            .into(),
            idempotency_key: key.clone(),
            task_id: Some(task_id.to_owned()),
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: Some(true),
            message_id: rejection.as_ref().map(|_| key),
            context_policy: Some(wefton_contracts::proto_vocab::ContextPolicy::Continue),
        },
    )?;
    let message_id = envelope.message_id.clone();
    if rejection.is_none()
        && record_text(&stored, "assignedBase").is_some_and(commit_id)
        && record_text(&stored, "tip").is_some_and(commit_id)
    {
        put(
            &mut updated.fields,
            "returnMessage",
            JsonValue::String(message_id.clone()),
        );
    }
    let (seq, counter) = crate::msg_send::next_message_sequence(store, &project)?;
    let queued_at =
        crate::msg_send::message_time::format_time(tasks._clock.now()).ok_or_else(|| {
            refuse_detail(
                ErrorCode::InvalidInput,
                "clock time is out of range".to_string(),
                "reason",
                JsonValue::String("task_return_clock".to_string()),
            )
        })?;
    let mut message = crate::msg_send::message_fields(&envelope, seq, &queued_at);
    // The worker answers the return with a report fenced by this epoch, so
    // the return carries the task's present owner epoch exactly as an
    // assignment does.
    message.insert(
        "ownerEpoch".into(),
        JsonValue::Number(JsonNumber::Unsigned(epoch)),
    );
    let now = stamp(tasks)?;
    let mut patch = BTreeMap::new();
    put(
        &mut patch,
        "state",
        JsonValue::String(target_state.to_owned()),
    );
    put(&mut patch, "updatedAt", now.clone());
    put(
        &mut patch,
        "leaderReturnRound",
        JsonValue::Number(JsonNumber::Unsigned(round)),
    );
    put(
        &mut patch,
        "leaderReturnReason",
        JsonValue::String(reason.to_string()),
    );
    put(
        &mut patch,
        "leaderReturnBy",
        JsonValue::String(actor.to_string()),
    );
    put(&mut patch, "leaderReturnAt", now);
    updated.fields.extend(patch);
    let result = decode_record(&updated)?;
    let mut changes = vec![AuditedChange::Replace {
        collection: "tasks".into(),
        record: updated,
    }];
    changes.push(match counter {
        Some(mut record) => {
            record.fields.extend(crate::msg_send::sequence_fields(seq));
            AuditedChange::Replace {
                collection: crate::msg_send::MESSAGE_SEQUENCES.into(),
                record,
            }
        }
        None => AuditedChange::Insert {
            collection: crate::msg_send::MESSAGE_SEQUENCES.into(),
            record: InsertRecord {
                id: project.clone(),
                fields: crate::msg_send::sequence_fields(seq),
            },
        },
    });
    changes.push(AuditedChange::Insert {
        collection: "messages".into(),
        record: InsertRecord {
            id: message_id,
            fields: message,
        },
    });
    // The audit obligation commits in the same transaction. Its key names
    // the round: two returns on one report revision are two obligations.
    let event_id = format!("task.leader_returned:{task_id}:{revision}:{round}");
    let outbox_key = format!(
        "audit.obligation/{}",
        event_id
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let scope = JsonValue::Object(
        [
            (
                "projectId".into(),
                JsonValue::String(task.project_id.clone()),
            ),
            ("taskId".into(), JsonValue::String(task.id.clone())),
        ]
        .into(),
    );
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        "task.leader_returned",
        &scope,
        &JsonValue::Null,
        &JsonValue::Object(BTreeMap::from([
            (
                "outboxKey".to_owned(),
                JsonValue::String(outbox_key.clone()),
            ),
            (
                "round".to_owned(),
                JsonValue::Number(JsonNumber::Unsigned(round)),
            ),
            ("reason".to_owned(), JsonValue::String(reason.to_string())),
        ])),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    let obligation = wefton_state_ports::store::AuditObligation {
        key: outbox_key,
        after_seq: 0,
        event,
    };
    if let Some((choice, _, base, seat, false)) = rejection {
        (choice.prepare)(&seat, &base)?;
    }
    // The durable commit above delivers the runner wake on main's design;
    // the removed process-wide queued hook is gone, so nothing fires here.
    attempt.write(store.commit_audited_at_head(&changes, &[obligation]))?;
    Ok(result)
}

fn return_repair_base(
    store: &dyn wefton_state_ports::store::StorePort,
    task: &wefton_state_ports::store::StoredRecord,
    review: &str,
    before: bool,
) -> Result<String, WeftonError> {
    use wefton_feature_ports::review_freshness::{REVIEW_RECORDS_COLLECTION, repair_tip};
    let repaired =
        repair_tip(&task.fields).ok_or_else(|| invalid("published repair is missing"))?;
    if !before {
        return Ok(repaired.into());
    }
    store
        .get(REVIEW_RECORDS_COLLECTION, review)?
        .and_then(|row| {
            super::record_text(&row, "reviewedOid")
                .filter(|oid| {
                    oid.len() == repaired.len() && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
                .map(str::to_owned)
        })
        .ok_or_else(|| invalid("the commit before the repair is missing / 找不到修補前的提交"))
}

fn return_repair_seat(
    tasks: &TaskLifecycle,
    task: &wefton_state_ports::store::StoredRecord,
    project: &str,
    seat: Option<&str>,
) -> Result<(String, bool), WeftonError> {
    let store = tasks._state.store();
    let usable = |row: &wefton_state_ports::store::StoredRecord| {
        super::record_text(row, "projectId") == Some(project)
            && super::record_text(row, "status").is_some_and(|s| !matches!(s, "RETIRED" | "FAILED"))
            && !flag_field(&row.fields, "paused")
            && !flag_field(&row.fields, "revoked")
    };
    let dispatcher = |row: &wefton_state_ports::store::StoredRecord| {
        usable(row) && super::record_text(row, "role") == Some("dispatcher")
    };
    if let Some(seat) = seat {
        let id = tasks._agents.resolve_agent_id(seat, Some(project))?;
        let row = store.get("agents", &id)?.filter(|row| usable(row)
            && matches!(super::record_text(row, "role"), Some("worker" | "engineer" | "dispatcher")))
            .ok_or_else(|| invalid("repair rework needs a live worker or dispatcher / 修補重工需要可用的工作者或派發者"))?;
        let wefton_state_ports::store::Bounded::Complete(open) = store.list_bounded(
            "tasks",
            &|other| {
                other.id != task.id
                    && super::record_text(other, "projectId") == Some(project)
                    && super::record_text(other, "assignee") == Some(id.as_str())
                    && !matches!(
                        super::record_text(other, "state"),
                        Some("DONE" | "FAILED" | "CANCELLED" | "CLOSED")
                    )
            },
            1,
            100_000,
        )?
        else {
            return Err(invalid(
                "cannot verify whether the seat has other work / 無法確認席位是否有其他任務",
            ));
        };
        if !open.is_empty() {
            return Err(invalid(
                "seat already holds another open task / 席位已有其他未結束的任務",
            ));
        }
        return Ok((id, dispatcher(&row)));
    }
    if let Some(id) = super::record_text(task, "dispatchedBy")
        && store.get("agents", id)?.is_some_and(|row| dispatcher(&row))
    {
        return Ok((id.into(), true));
    }
    if let wefton_state_ports::store::Bounded::Complete(mut seats) =
        store.list_bounded("agents", &dispatcher, 1024, 20_000)?
    {
        seats.sort_by(|a, b| a.id.cmp(&b.id));
        if let Some(row) = seats.into_iter().next() {
            return Ok((row.id, true));
        }
    }
    Err(invalid(
        "No dispatcher is available. Give a worker seat with --to. / 沒有可用的派發者，請以 --to 指定工作席位。",
    ))
}

pub(super) fn seats_needed(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
    needs: Vec<(String, u32)>,
    tier: Option<String>,
    proposals: Vec<JsonValue>,
    attempt: &mut WriteAttempt,
) -> Result<TaskRecord, WeftonError> {
    let project = decode_record(&load_stored(tasks, task_id)?)?.project_id;
    let _lock = project_lock(tasks, &project)?;
    let stored = load_stored(tasks, task_id)?;
    let task = decode_record(&stored)?;
    authorize(tasks, &task, actor)?;
    let needs = JsonValue::Array(
        needs
            .into_iter()
            .map(|(role, count)| {
                JsonValue::Object(BTreeMap::from([
                    ("role".to_string(), JsonValue::String(role)),
                    (
                        "count".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(count.into())),
                    ),
                ]))
            })
            .collect(),
    );
    let mut patch = BTreeMap::new();
    let mut audit_data = BTreeMap::from([("seatsNeeded".to_string(), needs.clone())]);
    put(&mut patch, "seatsNeeded", needs);
    put(&mut patch, "seatsNeededAt", stamp(tasks)?);
    if let Some(tier) = tier {
        put(
            &mut patch,
            "seatsNeededTier",
            JsonValue::String(tier.clone()),
        );
        audit_data.insert("tier".to_string(), JsonValue::String(tier));
    }
    if !proposals.is_empty() {
        let value = JsonValue::Array(proposals);
        put(&mut patch, "seatsNeededProposals", value.clone());
        audit_data.insert("proposals".to_string(), value);
    }
    finish(
        tasks,
        &stored,
        actor,
        "task.seats_needed",
        patch,
        JsonValue::Object(audit_data),
        attempt,
    )
}

/// The named skills that the project has, each once, and the others.
fn known_skills(
    store: &dyn wefton_state_ports::store::StorePort,
    named: &[String],
) -> Result<(Vec<String>, Vec<String>), WeftonError> {
    let (mut known, mut unknown) = (Vec::new(), Vec::new());
    for id in named {
        let list = if store
            .get("skills", id)?
            .is_some_and(|row| row.fields.contains_key("hash"))
        {
            &mut known
        } else {
            &mut unknown
        };
        if !list.contains(id) {
            list.push(id.clone());
        }
    }
    Ok((known, unknown))
}
