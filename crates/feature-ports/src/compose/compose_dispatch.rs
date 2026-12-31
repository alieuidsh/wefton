#[path = "compose_auto_review.rs"]
pub mod compose_auto_review;
use super::ServiceHandles;
use wefton_contracts::dispatch_directives::{DispatchDirective, dispatch_decision_of};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchOutcome {
    Ignored,
    Unusable { reason: String, notified: bool },
    Dispatched { seat: String },
    Returned { notified: bool },
    SeatsNeeded { notified: bool },
}

fn field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a str> {
    match value {
        JsonValue::Object(fields) => match fields.get(key) {
            Some(JsonValue::String(value)) => Some(value),
            _ => None,
        },
        _ => None,
    }
}

fn router_refuse(reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message: format!("{en} / {zh}"),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String(reason.to_string()),
        )]),
    }
}

fn unsigned_field(value: &JsonValue, key: &str) -> Option<u64> {
    match value {
        JsonValue::Object(fields) => match fields.get(key) {
            Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) => {
                Some(*n)
            }
            _ => None,
        },
        _ => None,
    }
}

/// Pre-launch guard on the pre-dispatch snapshot: an exhausted budget or a
/// ticket already returned to the leader never reaches `begin_ask`, even on
/// the already-dispatched path that skips `dispatch_action`.
fn launch_blocked(task: &JsonValue) -> Option<WeftonError> {
    let flag = |key: &str| match task {
        JsonValue::Object(fields) => fields.get(key) == Some(&JsonValue::Bool(true)),
        _ => false,
    };
    if flag("tierReturnedToLeader") {
        return Some(router_refuse(
            "dispatch_returned_to_leader",
            "dispatch refused: the third FAIL returns the ticket to the leader",
            "派發已拒絕：第三次 FAIL 將任務交回負責人",
        ));
    }
    let calls_spent = unsigned_field(task, "budgetModelCallsSpent");
    let calls_max = unsigned_field(task, "budgetMaxModelCalls");
    let tokens_spent = unsigned_field(task, "budgetTokensSpent");
    let tokens_max = unsigned_field(task, "budgetMaxTokens");
    if flag("budgetExhausted")
        || calls_spent.zip(calls_max).is_some_and(|(s, m)| s >= m)
        || tokens_spent.zip(tokens_max).is_some_and(|(s, m)| s >= m)
    {
        let calls = wefton_contracts::dispatch_directives::DEFAULT_TIER_BUDGET_MODEL_CALLS;
        return Some(router_refuse(
            "dispatch_budget_exhausted",
            &format!(
                "dispatch refused: ticket budget exhausted; a task may use {calls} model calls by default, tokens uncapped. Raise it with `wefton settings set task_budget '{{\"max_model_calls\":40}}'`"
            ),
            &format!(
                "派發已拒絕：任務預算已用盡；一個任務預設可用 {calls} 次模型呼叫，Token 不設限。可用 `wefton settings set task_budget '{{\"max_model_calls\":40}}'` 調高"
            ),
        ));
    }
    None
}

fn invalid(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.into(),
        details: Default::default(),
    }
}

/// A short, stable stand-in for a dispatcher reply id inside other ids. A reply id from a runtime
/// session is long (it carries the session and turn ids), and message and request ids built from
/// it are at most 128 characters.
fn reply_digest(reply_id: &str) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(reply_id.as_bytes());
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// The idempotency key of the notice to the task's creator: one per task and dispatcher reply.
fn creator_notice_key(task_id: &str, reply_id: &str) -> String {
    format!("dispatch:{task_id}:{}:leader", reply_digest(reply_id))
}

/// The request id of the worker's turn started by a DISPATCH: one per task and dispatcher reply.
fn worker_request_id(task_id: &str, reply_id: &str) -> String {
    format!("dispatch:{task_id}:{}:work", reply_digest(reply_id))
}

/// The agent that answers for a task: its creator, or the leader for a human.
fn upstream_of(
    handles: &ServiceHandles,
    project: &str,
    creator: &str,
) -> Result<Option<String>, WeftonError> {
    let agents = slot_get!(handles, Agents)?;
    let roster = agents.roster(project)?;
    let mut ids: Vec<String> = roster
        .into_iter()
        .filter_map(|entry| entry.agent_id)
        .collect();
    ids.sort();
    let creator_id = creator.strip_prefix("agent:").unwrap_or(creator);
    let mut recipient = None;
    for id in &ids {
        let record = agents.get_agent(id)?;
        if field(&record, "projectId") != Some(project)
            || field(&record, "status") == Some("RETIRED")
        {
            continue;
        }
        if id == creator_id
            || (creator.starts_with("human:") && field(&record, "role") == Some("leader"))
        {
            recipient = Some(id.clone());
            break;
        }
    }
    drop(agents);
    Ok(recipient)
}

fn notify_creator(
    handles: &ServiceHandles,
    project: &str,
    sender: &str,
    task_id: &str,
    reply_id: &str,
    creator: &str,
    body: &str,
) -> Result<bool, WeftonError> {
    let Some(to) = upstream_of(handles, project, creator)? else {
        return Ok(false);
    };
    let input = wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: project.into(),
        from: sender.into(),
        to,
        message_type: wefton_contracts::proto_vocab::MessageType::Info,
        body: std::collections::BTreeMap::from([("text".into(), JsonValue::String(body.into()))]),
        idempotency_key: creator_notice_key(task_id, reply_id),
        task_id: Some(task_id.into()),
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    };
    crate::notice_policy::send_addressed_user_notice(&*slot_get!(handles, Messages)?, &input)?;
    Ok(true)
}

/// Tell the creator why there are no suggested spawn commands.
fn seat_plan_unavailable(error: Option<&WeftonError>) -> String {
    let mut note = "\nseat suggestions are unavailable; check project status and retry / 無法提供席次建議；請檢查專案狀態後重試".to_owned();
    if let Some(error) = error {
        let held = wefton_foundation::redact::held_value_registry();
        let detail = wefton_contracts::outside_text::OutsideText::new(&error.message)
            .plain_for_person(
                &held,
                wefton_contracts::outside_text::PersonStyle::OneLine,
                240,
            );
        if !detail.is_empty() {
            note.push_str(&format!("\nplanner detail / 規劃器詳細資訊：{detail}"));
        }
    }
    note
}

/// A decision that cannot be applied must reach somebody who can act on it:
/// the first time the dispatcher, with the reason, so that it can answer again;
/// after that the task creator (the leader for a human creator).
fn report_apply_failure(
    handles: &ServiceHandles,
    project: &str,
    dispatcher: &str,
    task_id: &str,
    reply_id: &str,
    error: &WeftonError,
) -> Result<(), WeftonError> {
    let messages = slot_get!(handles, Messages)?;
    let task = messages.get_task(task_id)?;
    if field(&task, "projectId") != Some(project) {
        return Ok(());
    }
    let creator = field(&task, "creator").unwrap_or_default().to_owned();
    let first_key = format!(
        "apply-failed-{}",
        wefton_foundation::sha256_hex(task_id.as_bytes())
    );
    let first = messages.dispatch_applied(project, &first_key)?;
    let repeated = match &first {
        Some(value) if field(value, "reply") == Some(reply_id) => return Ok(()),
        Some(_) => true,
        None => false,
    };
    let reason = &error.message;
    if repeated {
        let first_reason = first
            .as_ref()
            .and_then(|value| field(value, "reason"))
            .unwrap_or("earlier dispatch could not be applied")
            .to_owned();
        let combined = format!("first try: {first_reason}; second try: {reason}");
        if field(&task, "assignee") == Some(dispatcher) || field(&task, "assignee").is_none() {
            let _ = messages.dispatch_action(
                task_id,
                &format!("agent:{dispatcher}"),
                &crate::messages::DispatchAction::Return {
                    reasons: combined.clone(),
                },
            );
        }
        drop(messages);
        notify_creator(
            handles,
            project,
            dispatcher,
            task_id,
            reply_id,
            &creator,
            &{
                let hand_over =
                    wefton_foundation::next_command::PrintedCommand::wefton(&["task", "hand-over"])
                        .arg(task_id)
                        .flag_raw("agent", "<seat>")
                        .flag("project", project);
                let hand_over_zh =
                    wefton_foundation::next_command::PrintedCommand::wefton(&["task", "hand-over"])
                        .arg(task_id)
                        .flag_raw("agent", "<席位>")
                        .flag("project", project);
                format!(
                    "Dispatch could not be applied again for task {task_id} ({combined}). Assign it yourself: {hand_over} / 任務 {task_id} 的派發再次無法套用（第一次：{first_reason}；第二次：{reason}）。請自行指派：{hand_over_zh}"
                )
            },
        )?;
        return Ok(());
    }
    drop(messages);
    let Some(from) = upstream_of(handles, project, &creator)? else {
        return Ok(());
    };
    let messages = slot_get!(handles, Messages)?;
    messages.send(&wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: project.into(),
        from,
        to: dispatcher.into(),
        message_type: wefton_contracts::proto_vocab::MessageType::Question,
        body: std::collections::BTreeMap::from([(
            "text".into(),
            JsonValue::String(format!(
                "Your dispatch decision for task {task_id} could not be applied: {reason}. Answer with a corrected decision line; the task id may be left out (DISPATCH: seat ...). / 任務 {task_id} 的派發決定無法套用：{reason}。請回覆修正後的決定行；任務 id 可以省略（DISPATCH: seat ...）。"
            )),
        )]),
        idempotency_key: format!("dispatch-retry:{}", wefton_foundation::sha256_hex(reply_id.as_bytes())),
        task_id: Some(task_id.into()),
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: Some(true),
        message_id: None,
        context_policy: None,
    })?;
    messages.record_dispatch_applied(
        project,
        &first_key,
        &JsonValue::Object(std::collections::BTreeMap::from([
            ("reply".into(), JsonValue::String(reply_id.into())),
            ("reason".into(), JsonValue::String(reason.clone())),
        ])),
    )?;
    Ok(())
}

fn skills_joined(skills: &[String]) -> String {
    skills.join(", ")
}

#[allow(clippy::too_many_arguments)]
fn notify_dropped_skills(
    handles: &ServiceHandles,
    project_id: &str,
    dispatcher_agent_id: &str,
    task_id: &str,
    reply_message_id: &str,
    creator: &str,
    requested: &[String],
    assigned: &JsonValue,
) -> Result<(), WeftonError> {
    if requested.is_empty() {
        return Ok(());
    }
    let kept: std::collections::HashSet<&str> = match assigned {
        JsonValue::Object(fields) => match fields.get("skills") {
            Some(JsonValue::Array(items)) => items
                .iter()
                .filter_map(|item| match item {
                    JsonValue::String(id) => Some(id.as_str()),
                    _ => None,
                })
                .collect(),
            _ => std::collections::HashSet::new(),
        },
        _ => std::collections::HashSet::new(),
    };
    let mut seen_dropped = std::collections::HashSet::new();
    let dropped: Vec<&str> = requested
        .iter()
        .map(String::as_str)
        .filter(|id| !kept.contains(id) && seen_dropped.insert(*id))
        .collect();
    if dropped.is_empty() {
        return Ok(());
    }
    let body = format!("dispatch skills dropped: {}", dropped.join(", "));
    notify_creator(
        handles,
        project_id,
        dispatcher_agent_id,
        task_id,
        reply_message_id,
        creator,
        &body,
    )?;
    Ok(())
}

/// What the leader reads when a turn brought no decision: the dispatcher's
/// own question, when it asked one.
fn unusable_text(reason: &str, reply: &str) -> String {
    match reply.lines().next().map(str::trim) {
        Some(question) if reason == "dispatch_line_missing" && question.starts_with("BLOCKER:") => {
            question.to_owned()
        }
        _ => format!("dispatch reply unusable: {reason}"),
    }
}

fn apply_once(
    handles: &ServiceHandles,
    project_id: &str,
    dispatcher_agent_id: &str,
    task_id: &str,
    reply_message_id: &str,
    reply: Option<&wefton_contracts::turn_text::FinalAnswer>,
    typed: bool,
) -> Result<DispatchOutcome, WeftonError> {
    // No final answer reads like an empty reply: unusable, never a dispatch.
    let reply_text = reply
        .map(wefton_contracts::turn_text::FinalAnswer::text)
        .unwrap_or_default();
    let agent = slot_get!(handles, Agents)?.get_agent(dispatcher_agent_id)?;
    if field(&agent, "projectId") != Some(project_id) {
        return Err(invalid("dispatch agent project mismatch"));
    }
    if field(&agent, "role") != Some("dispatcher") || field(&agent, "status") == Some("RETIRED") {
        if field(&agent, "status") == Some("RETIRED")
            || !wefton_contracts::dispatch_directives::dispatch_directives_of(reply_text).is_empty()
        {
            slot_get!(handles, Messages)?.dispatch_lines_refused(
                project_id,
                task_id,
                &format!("agent:{dispatcher_agent_id}"),
            )?;
        }
        if let Ok(DispatchDirective::Dispatch { skills, .. }) = dispatch_decision_of(reply_text)
            && !skills.is_empty()
        {
            slot_get!(handles, Messages)?.dispatch_skills_refused(
                project_id,
                task_id,
                &format!("agent:{dispatcher_agent_id}"),
                &skills_joined(&skills),
            )?;
        }
        return Ok(DispatchOutcome::Ignored);
    }
    let task = slot_get!(handles, Messages)?.get_task(task_id)?;
    if field(&task, "projectId") != Some(project_id) {
        return Err(invalid("dispatch task project mismatch"));
    }
    let actor = format!("agent:{dispatcher_agent_id}");
    let creator = field(&task, "creator").ok_or_else(|| invalid("task creator missing"))?;
    let decision = match dispatch_decision_of(reply_text) {
        Ok(decision) => decision,
        Err(reason) => {
            slot_get!(handles, Messages)?
                .dispatch_unusable(project_id, task_id, &actor, &reason)?;
            let notified = notify_creator(
                handles,
                project_id,
                dispatcher_agent_id,
                task_id,
                reply_message_id,
                creator,
                &unusable_text(&reason, reply_text),
            )?;
            return Ok(DispatchOutcome::Unusable { reason, notified });
        }
    };
    let (target, seat, tier, review, reviewer, skills, context) = match decision {
        DispatchDirective::Dispatch {
            task_id,
            seat,
            tier,
            review,
            reviewer,
            skills,
            context,
        } => (task_id, seat, tier, review, reviewer, skills, context),
        DispatchDirective::Return {
            task_id: target,
            reasons,
        } => {
            if !target.is_empty() && target != task_id {
                return Err(invalid("dispatch task mismatch"));
            }
            if field(&task, "returnedBy") != Some(dispatcher_agent_id)
                || field(&task, "assignee") != Some(creator)
            {
                slot_get!(handles, Messages)?.dispatch_action(
                    task_id,
                    &actor,
                    &crate::messages::DispatchAction::Return {
                        reasons: reasons.clone(),
                    },
                )?;
            }
            let notified = notify_creator(
                handles,
                project_id,
                dispatcher_agent_id,
                task_id,
                reply_message_id,
                creator,
                &reasons,
            )?;
            return Ok(DispatchOutcome::Returned { notified });
        }
        DispatchDirective::SeatsNeeded {
            task_id: target,
            seats,
            tier,
        } => {
            if !target.is_empty() && target != task_id {
                return Err(invalid("dispatch task mismatch"));
            }
            let effective_tier = tier
                .or_else(|| {
                    field(&task, "tier")
                        .filter(|t| wefton_contracts::dispatch_directives::tier_level(t).is_some())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| {
                    wefton_contracts::dispatch_directives::DEFAULT_TASK_TIER.to_owned()
                });
            let spawn_actor = upstream_of(handles, project_id, creator)?
                .map_or_else(|| creator.to_owned(), |id| format!("agent:{id}"));
            let result = slot_get!(handles, Sessions).and_then(|sessions| {
                sessions.plan_seats_needed(
                    project_id,
                    task_id,
                    &spawn_actor,
                    &seats,
                    &effective_tier,
                )
            });
            let (plan, plan_error) = match result {
                Ok(plan) => (plan, None),
                Err(error) => {
                    wefton_foundation::eprintln_clean!(
                        "seat proposals: not known (planning failed)"
                    );
                    (None, Some(error))
                }
            };
            let proposals = plan
                .as_ref()
                .map_or_else(Vec::new, |plan| plan.proposals.clone());
            slot_get!(handles, Messages)?.dispatch_action(
                task_id,
                &actor,
                &crate::messages::DispatchAction::SeatsNeeded {
                    seats: seats.clone(),
                    tier: Some(effective_tier.clone()),
                    proposals: proposals.clone(),
                },
            )?;
            let summary = seats
                .iter()
                .map(|(role, count)| format!("{role} x{count}"))
                .collect::<Vec<_>>()
                .join(", ");
            let mut body = format!("{summary} (tier {effective_tier})");
            if plan_error.is_some() {
                body.push_str("\nSeat proposals are not known because planning could not be read. / 無法讀取規劃，席位建議未知。");
            }
            if plan.is_none() {
                body.push_str(&seat_plan_unavailable(plan_error.as_ref()));
            }
            for p in &proposals {
                match &p.outcome {
                    crate::sessions::SeatProposalOutcome::Proposed {
                        runtime,
                        model,
                        effort,
                        reason,
                        command,
                        same_vendor_note,
                    } => {
                        body.push_str(&format!(
                            "\n- {} ({}): runtime={runtime} model={model} level={} — {reason}",
                            p.role,
                            p.name,
                            effort.as_deref().unwrap_or("unset"),
                        ));
                        if let Some(note) = same_vendor_note {
                            body.push_str(&format!("; {note}"));
                        }
                        body.push_str(&format!("\n  command: {command}"));
                    }
                    crate::sessions::SeatProposalOutcome::Hold { reason, ends_at } => {
                        body.push_str(&format!(
                            "\n- {} ({}): HOLD — {reason} (ends: {})",
                            p.role,
                            p.name,
                            ends_at.as_deref().unwrap_or("unknown"),
                        ));
                    }
                }
            }
            let notified = notify_creator(
                handles,
                project_id,
                dispatcher_agent_id,
                task_id,
                reply_message_id,
                creator,
                &body,
            )?;
            return Ok(DispatchOutcome::SeatsNeeded { notified });
        }
        DispatchDirective::Malformed { .. } => return Err(invalid("dispatch decision malformed")),
    };
    if !target.is_empty() && target != task_id {
        return Err(invalid("dispatch task mismatch"));
    }
    let seat = slot_get!(handles, Agents)?.resolve_agent_id(&seat, Some(project_id))?;
    if let Ok(sessions) = slot_get!(handles, Sessions)
        && let crate::sessions::SeatStartStatus::Cannot { code, reason, .. } =
            sessions.check_seat_start(project_id, &seat)?
    {
        if code == "model_retirement_hold" {
            sessions.reconcile_seat_model(project_id, &seat, None)?;
        }
        return Err(WeftonError {
            code: ErrorCode::Conflict,
            message: format!("seat {seat} cannot start: {reason}"),
            details: std::collections::BTreeMap::from([
                ("reason".into(), JsonValue::String(code)),
                ("seat".into(), JsonValue::String(seat)),
            ]),
        });
    }
    let description = field(&task, "description")
        .ok_or_else(|| invalid("task description missing"))?
        .to_owned();
    if field(&task, "state") != Some("ASSIGNED")
        || field(&task, "assignee") != Some(seat.as_str())
        || field(&task, "dispatchedBy") != Some(dispatcher_agent_id)
    {
        let assigned = slot_get!(handles, Messages)?.dispatch_action(
            task_id,
            &actor,
            &crate::messages::DispatchAction::Assign {
                seat: seat.clone(),
                tier,
                review,
                reviewer,
                skills: skills.clone(),
            },
        )?;
        notify_dropped_skills(
            handles,
            project_id,
            dispatcher_agent_id,
            task_id,
            reply_message_id,
            creator,
            &skills,
            &assigned,
        )?;
    }
    if let Some(blocked) = launch_blocked(&task) {
        return Err(blocked);
    }
    let queued = slot_get!(handles, Agents)?.begin_ask(&crate::sessions::AskRequest {
        routing: None,
        agent: seat.clone(),
        text: description,
        actor,
        project_id: Some(project_id.into()),
        from: Some(dispatcher_agent_id.into()),
        request_id: Some(worker_request_id(task_id, reply_message_id)),
        task: Some(task_id.into()),
        task_assign: true,
        task_tier: None,
        write: true,
        model: None,
        effort: None,
        named_choice: Default::default(),
        timeout_min: None,
        context: context.map(wefton_contracts::dispatch_directives::DispatchContext::policy),
        ignore_quota: false,
        kind: if typed {
            Some("after_settlement".into())
        } else {
            context.map(|_| "dispatch_decision".into())
        },
        files: Vec::new(),
    })?;
    if let Ok(sessions) = slot_get!(handles, Sessions)
        && let Some(message) = field(&queued, "requestMessageId")
    {
        sessions.reconcile_seat_model(project_id, &seat, Some(message))?;
    }
    Ok(DispatchOutcome::Dispatched { seat })
}

fn outcome_value(outcome: &DispatchOutcome) -> JsonValue {
    let (kind, detail, notified) = match outcome {
        DispatchOutcome::Ignored => ("ignored", None, None),
        DispatchOutcome::Unusable { reason, notified } => {
            ("unusable", Some(reason), Some(*notified))
        }
        DispatchOutcome::Dispatched { seat } => ("dispatched", Some(seat), None),
        DispatchOutcome::Returned { notified } => ("returned", None, Some(*notified)),
        DispatchOutcome::SeatsNeeded { notified } => ("seats-needed", None, Some(*notified)),
    };
    let mut fields =
        std::collections::BTreeMap::from([("kind".into(), JsonValue::String(kind.into()))]);
    if let Some(detail) = detail {
        fields.insert("detail".into(), JsonValue::String(detail.clone()));
    }
    if let Some(notified) = notified {
        fields.insert("notified".into(), JsonValue::Bool(notified));
    }
    JsonValue::Object(fields)
}
fn outcome_from(value: &JsonValue) -> Result<DispatchOutcome, WeftonError> {
    let notified = match value {
        JsonValue::Object(fields) => match fields.get("notified") {
            Some(JsonValue::Bool(v)) => Some(*v),
            _ => None,
        },
        _ => None,
    };
    match field(value, "kind") {
        Some("ignored") => Ok(DispatchOutcome::Ignored),
        Some("dispatched") => Ok(DispatchOutcome::Dispatched {
            seat: field(value, "detail")
                .ok_or_else(|| invalid("invalid dispatch marker"))?
                .into(),
        }),
        Some("unusable") => Ok(DispatchOutcome::Unusable {
            reason: field(value, "detail")
                .ok_or_else(|| invalid("invalid dispatch marker"))?
                .into(),
            notified: notified.ok_or_else(|| invalid("invalid dispatch marker"))?,
        }),
        Some("returned") => Ok(DispatchOutcome::Returned {
            notified: notified.ok_or_else(|| invalid("invalid dispatch marker"))?,
        }),
        Some("seats-needed") => Ok(DispatchOutcome::SeatsNeeded {
            notified: notified.ok_or_else(|| invalid("invalid dispatch marker"))?,
        }),
        _ => Err(invalid("invalid dispatch marker")),
    }
}
pub fn apply_dispatch_reply(
    handles: &ServiceHandles,
    project_id: &str,
    dispatcher_agent_id: &str,
    task_id: &str,
    reply_message_id: &str,
    reply: Option<&wefton_contracts::turn_text::FinalAnswer>,
) -> Result<DispatchOutcome, WeftonError> {
    apply_dispatch_reply_with_binding(
        handles,
        project_id,
        dispatcher_agent_id,
        task_id,
        reply_message_id,
        reply,
        false,
    )
}

pub fn apply_dispatch_reply_with_binding(
    handles: &ServiceHandles,
    project_id: &str,
    dispatcher_agent_id: &str,
    task_id: &str,
    reply_message_id: &str,
    reply: Option<&wefton_contracts::turn_text::FinalAnswer>,
    typed: bool,
) -> Result<DispatchOutcome, WeftonError> {
    if task_id.is_empty() || reply_message_id.is_empty() {
        return Err(invalid("dispatch marker identity missing"));
    }
    let hex = |s: &str| {
        s.as_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    let key = format!("{}-{}", hex(task_id), hex(reply_message_id));
    let _lock = slot_get!(handles, Messages)?.lock_dispatch_replies(project_id)?;
    if let Some(value) = slot_get!(handles, Messages)?.dispatch_applied(project_id, &key)? {
        return outcome_from(&value);
    }
    let outcome = match apply_once(
        handles,
        project_id,
        dispatcher_agent_id,
        task_id,
        reply_message_id,
        reply,
        typed,
    ) {
        Ok(outcome) => outcome,
        Err(mut error) => {
            if let Err(notice) = report_apply_failure(
                handles,
                project_id,
                dispatcher_agent_id,
                task_id,
                reply_message_id,
                &error,
            ) {
                // The cause stays the answer; say that nobody was told.
                error
                    .details
                    .insert("noticeFailed".into(), JsonValue::String(notice.message));
            }
            return Err(error);
        }
    };
    slot_get!(handles, Messages)?.record_dispatch_applied(
        project_id,
        &key,
        &outcome_value(&outcome),
    )?;
    Ok(outcome)
}

#[cfg(test)]
#[test]
fn dispatch_ids_fit_the_message_id_rule_for_a_session_reply() {
    // A reply id as the session host builds it: "reply:<len>:<runtime session id><turn id>".
    let task = "task_a74245c6fc4a43bbb0ac42450ed41e33";
    let reply =
        "reply:36:01a2951b-c4ec-7a73-a270-43b29f817978turn_e4ac5fd336ed43ff8b5d8ab431f9f581";
    let key = creator_notice_key(task, reply);
    // Message ids follow /^[A-Za-z0-9._:-]{1,128}$/.
    assert!(key.len() <= 128, "{} chars: {key}", key.len());
    assert!(
        key.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-')),
        "{key}"
    );
    assert!(key.starts_with(&format!("dispatch:{task}:")) && key.ends_with(":leader"));
    assert_eq!(key, creator_notice_key(task, reply));
    assert_ne!(key, creator_notice_key(task, "reply:1:xturn_2"));
    // The worker's request id becomes part of the ask message key "ask:<project>:<request>".
    let request = worker_request_id(task, reply);
    let ask_key = format!("ask:proj_7787af05d2364cd29abb0525b08a9f3c:{request}");
    assert!(ask_key.len() <= 128, "{} chars: {ask_key}", ask_key.len());
    assert!(request.ends_with(":work") && request != key);
}

#[cfg(test)]
#[test]
fn seat_plan_error_is_safe_and_explains_the_missing_commands() {
    let error = WeftonError {
        code: ErrorCode::IoError,
        message: "catalog read failed\ntry again".into(),
        details: Default::default(),
    };
    let notice = seat_plan_unavailable(Some(&error));
    assert!(notice.contains("seat suggestions are unavailable"));
    assert!(notice.contains("無法提供席次建議"));
    assert!(
        notice.contains("catalog read failed\\x0atry again"),
        "{notice:?}"
    );
    assert!(
        !notice.contains("catalog read failed\ntry again"),
        "{notice:?}"
    );
}
