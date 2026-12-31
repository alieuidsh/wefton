use super::*;
use wefton_contracts::proto_envelope::{IDEMPOTENCY_KEY_REUSED, MESSAGE_ID_REUSED};
use wefton_feature_ports::messages::{ReportReview, ReviewSkip};
use wefton_state_ports::store::{AuditObligation, ReadRow, StorePort, project_command};

fn reuse_conflict(reason: &str, message: &str) -> WeftonError {
    let mut error = refuse(ErrorCode::Conflict, message.to_owned());
    error
        .details
        .insert("reason".into(), JsonValue::String(reason.into()));
    error
}

fn sender_is_leader_or_human(sender: &MessageSender, request: &SendRequest) -> bool {
    if is_human(&request.actor) {
        return true;
    }
    let leader = sender
        ._agents
        .current_leader(&request.project_id)
        .unwrap_or(None);
    leader.is_some() && agent_id_of(&request.actor) == leader.as_deref()
}

/// The recipient's open blocked tasks, sorted by id: each holds a question
/// waiting for an answer.
fn blocked_tasks_of(
    sender: &MessageSender,
    request: &SendRequest,
) -> Result<Vec<String>, WeftonError> {
    let mut found: Vec<String> = sender
        ._state
        .store()
        .list(TASKS, &|task| {
            project_field_is(task, "projectId", &request.project_id)
                && str_field(&task.fields, "assignee") == request.to
                && flag_field(&task.fields, "blocked", false)
                && matches!(
                    str_field(&task.fields, "state").as_str(),
                    "READY" | "ASSIGNED" | "IN_PROGRESS"
                )
        })?
        .into_iter()
        .map(|task| task.id)
        .collect();
    found.sort();
    Ok(found)
}

/// Refuse an answer that names no task while the recipient holds several
/// questions: an unbound answer would land on the wrong task or nowhere, so
/// the leader names the question it answers (T3).
fn ambiguous_answer_refusal(request: &SendRequest, blocked: &[String]) -> WeftonError {
    const SHOWN: usize = 5;
    let mut ids: Vec<&str> = blocked.iter().take(SHOWN).map(String::as_str).collect();
    if blocked.len() > SHOWN {
        ids.push("…");
    }
    let first = blocked.first().map(String::as_str).unwrap_or("<id>");
    let ids = ids.join(", ");
    let example = wefton_foundation::next_command::PrintedCommand::wefton(&["message", "send"])
        .arg(&request.to)
        .raw("\"<answer>\"")
        .flag("task", first)
        .flag("project", &request.project_id);
    let example_zh = wefton_foundation::next_command::PrintedCommand::wefton(&["message", "send"])
        .arg(&request.to)
        .raw("\"<答覆>\"")
        .flag("task", first)
        .flag("project", &request.project_id);
    refuse(
        ErrorCode::InvalidInput,
        format!(
            "worker {} has {} questions waiting ({ids}); name the one this answers with --task <id>, e.g. `{example}` / 工作者 {} 有 {} 個問題在等（{ids}）；請以 --task <id> 指明這是回答哪一個，例如 `{example_zh}`",
            request.to,
            blocked.len(),
            request.to,
            blocked.len(),
        ),
    )
}

fn review_steer(task: &StoredRecord, request: &SendRequest) -> bool {
    key_field_is(task, "state", "REPORTED")
        && str_field(&task.fields, "assignee") != request.to
        && matches!(request.body.get("kind"), Some(JsonValue::String(kind)) if kind == crate::task_message::STEER_KIND)
}

/// An answer binds an open task for context; it never reopens, transfers, or
/// closes it. The assignee must match only for a blocked task: that is an
/// answer to the assignee's outstanding question, and sending it to anyone
/// else misroutes it. An unblocked task binds as context, so steers and
/// delegation to a running turn keep working.
fn answer_task_gate(
    store: &dyn wefton_state_ports::store::StorePort,
    task: &StoredRecord,
    id: &str,
    request: &SendRequest,
) -> Result<(), WeftonError> {
    let reopen = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "hand-over"])
        .arg(id)
        .flag("agent", &request.to)
        .flag("project", &request.project_id)
        .flag("actor", &request.actor);
    let show = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"]).arg(id);
    match str_field(&task.fields, "state").as_str() {
        "READY" | "ASSIGNED" | "IN_PROGRESS" => {}
        "REPORTED" => {
            if review_steer(task, request)
                && let Some(review) = crate::task_message::running_review_request(
                    store,
                    &request.project_id,
                    &request.to,
                    task,
                )?
                && review_assigned_to(task, &request.to, &review)
            {
                return Ok(());
            }
            return Err(refuse(
                ErrorCode::InvalidInput,
                format!(
                    "task {id} is already REPORTED; use `{reopen}` to reopen it, or `{show}` to inspect it / 任務 {id} 已回報；請用 `wefton task hand-over` 重開，或用 `{show}` 查看"
                ),
            ));
        }
        state => {
            return Err(refuse(
                ErrorCode::InvalidInput,
                format!(
                    "task {id} is {state}; answers bind only open tasks / 任務 {id} 為 {state}；答覆只綁定未關閉的任務"
                ),
            ));
        }
    }
    let assignee = str_field(&task.fields, "assignee");
    if assignee.is_empty() {
        return Err(refuse(
            ErrorCode::InvalidInput,
            format!(
                "task {id} has no assignee; assign it with `{reopen}` first / 任務 {id} 尚無負責人；請先用 `wefton task hand-over` 指派"
            ),
        ));
    }
    if assignee != request.to && flag_field(&task.fields, "blocked", false) {
        return Err(refuse(
            ErrorCode::InvalidInput,
            format!(
                "task {id} is assigned to {assignee}, not {to} / 任務 {id} 的負責人是 {assignee}，不是 {to}",
                to = request.to,
            ),
        ));
    }
    Ok(())
}

/// Whether this send reopens its REPORTED task for the holder's
/// late word: state REPORTED, addressed to the assignee, a steer-kind
/// word. A task already merged to main (or being merged at this
/// moment) cannot take a late word and is refused with the follow-up
/// command. Runs under the project lock; the caller commits the
/// reopened row in the same batch as the message.
fn reopen_reported_for_word(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    task: &StoredRecord,
    task_id: &str,
    request: &SendRequest,
) -> Result<bool, WeftonError> {
    if !key_field_is(task, "state", "REPORTED")
        || str_field(&task.fields, "assignee") != request.to
        || !matches!(request.body.get("kind"), Some(JsonValue::String(kind)) if kind == crate::task_message::STEER_KIND)
    {
        return Ok(false);
    }
    if let Some(batch) =
        crate::task_lifecycle::flow::promoted_batch_of(store, project_id, task, task_id)?
    {
        return Err(merged_task_word_refusal(
            project_id,
            &request.actor,
            task_id,
            &batch.id,
            false,
        ));
    }
    if let Some(batch) =
        crate::task_lifecycle::flow::publishing_batch_of(store, project_id, task_id)?
    {
        return Err(merged_task_word_refusal(
            project_id,
            &request.actor,
            task_id,
            &batch,
            true,
        ));
    }
    Ok(true)
}

/// A merged (or merging) task cannot take a late word: one sentence,
/// naming the follow-up task command.
fn merged_task_word_refusal(
    project_id: &str,
    actor: &str,
    task_id: &str,
    batch: &str,
    publishing: bool,
) -> WeftonError {
    let create = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "create"])
        .flag("project", project_id)
        .flag("actor", actor)
        .flag_raw("brief-file", "<brief-file>");
    let (english, chinese, reason) = if publishing {
        (
            format!(
                "task {task_id} is being merged right now (batch {batch}) and cannot take a late word; open a follow-up task with `{create}`"
            ),
            format!(
                "任務 {task_id} 此刻正在併入（批次 {batch}），無法再收後補指示；請以 `{create}` 另開後續任務"
            ),
            "task_send_refused_publishing",
        )
    } else if batch == "promotedUnchecked" {
        (
            format!(
                "task {task_id} is already merged to main with its checks skipped and cannot take a late word; open a follow-up task with `{create}`"
            ),
            format!(
                "任務 {task_id} 已併入 main（略過檢查），無法再收後補指示；請以 `{create}` 另開後續任務"
            ),
            "task_send_refused_promoted",
        )
    } else {
        (
            format!(
                "task {task_id} is already merged to main in batch {batch} and cannot take a late word; open a follow-up task with `{create}`"
            ),
            format!(
                "任務 {task_id} 已在批次 {batch} 併入 main，無法再收後補指示；請以 `{create}` 另開後續任務"
            ),
            "task_send_refused_promoted",
        )
    };
    let mut error = refuse(ErrorCode::Conflict, format!("{english} / {chinese}"));
    error
        .details
        .insert("reason".into(), JsonValue::String(reason.into()));
    error
        .details
        .insert("batch".into(), JsonValue::String(batch.to_string()));
    error
}

fn review_assigned_to(task: &StoredRecord, recipient: &str, request: &str) -> bool {
    use wefton_feature_ports::required_checks::{number, object, revision, string};
    let fields = &task.fields;
    if number(fields, "reviewPartsRevision") == Some(revision(fields)) {
        return fields
            .get("reviewParts")
            .and_then(object)
            .is_some_and(|parts| {
                parts.len() <= 4
                    && parts.values().filter_map(object).any(|part| {
                        string(part, "reviewer") == Some(recipient)
                            && string(part, "request") == Some(request)
                    })
            });
    }
    string(fields, "reviewerAgentId") == Some(recipient)
        && string(fields, "reviewRequestMessageId") == Some(request)
}

pub(super) fn send_message_inner(
    sender: &MessageSender,
    request: &SendRequest,
    input: Option<&wefton_contracts::proto_envelope::EnvelopeInput>,
    message_id: Option<&str>,
    dispatch: Option<&DispatchV1>,
    notice: bool,
) -> Result<SendResult, WeftonError> {
    if request.project_id.contains('\0') {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "project id must not contain NUL".to_string(),
        ));
    }
    if request.idempotency_key.trim().is_empty() {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "idempotencyKey must be a non-empty string".to_string(),
        ));
    }
    if request
        .task_id
        .as_deref()
        .is_some_and(|task_id| task_id.trim().is_empty())
    {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "taskId must be a non-empty string".to_string(),
        ));
    }
    if request.actor.trim().is_empty() || !sender_may_send_as(&request.actor, &request.from) {
        return Err(sender_mismatch());
    }

    if request.project_id.contains(['/', '\\']) {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "project id must not contain path separators".to_string(),
        ));
    }
    let mut completed = None;
    let publication = project_command(sender._state.store(), &request.project_id, false, || {
        completed = None;
        let _lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(
            sender._state.store(),
            &request.project_id,
        )?;
        let (result, reopen) =
            send_attempt(sender, request, input, message_id, dispatch, notice, &_lock)?;
        let mut audit = None;
        if reopen && result.record.envelope.task_id.is_some() {
            reopen_locked(
                sender,
                &result.record,
                &request.actor,
                &mut Default::default(),
                &mut audit,
            )?;
        }
        completed = Some((result, audit));
        Ok(())
    });
    // The project command publishes the sequence, message and any task
    // transition together after the closure returns. Keep that exact reply
    // if only the post-commit log append could not finish.
    crate::project_scope::acknowledge(publication)?;
    let (result, audit) = completed.ok_or_else(dispatch_binding_conflict)?;
    if let Some(event) = audit {
        sender._state.audit().append(&event, &mut |_| {})?;
    }
    Ok(result)
}

fn send_audit(
    request: &SendRequest,
    insert: &InsertRecord,
    seq: u64,
) -> Result<AuditObligation, WeftonError> {
    let text = |s: &str| JsonValue::String(s.into());
    // A missing review request is published again under its original ID.
    // Its new queue sequence identifies this insert. Replaying a present
    // message returns before allocating a sequence or filing an obligation.
    let identity = format!("message.send:{}:{}:{seq}", request.project_id, insert.id);
    let key = format!(
        "audit.obligation/{}",
        identity
            .bytes()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    let event = wefton_state_ports::audit::sanitize_audit_event(
        &request.actor,
        "message.send",
        &JsonValue::Object(
            [
                ("projectId".into(), text(&request.project_id)),
                ("messageId".into(), text(&insert.id)),
            ]
            .into(),
        ),
        &JsonValue::Null,
        &JsonValue::Object(
            [
                ("from".into(), text(&request.from)),
                ("to".into(), text(&request.to)),
                ("type".into(), text(&str_field(&insert.fields, "type"))),
                ("outboxKey".into(), text(&key)),
            ]
            .into(),
        ),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    Ok(AuditObligation {
        key,
        after_seq: 0,
        event,
    })
}

fn send_attempt(
    sender: &MessageSender,
    request: &SendRequest,
    input: Option<&wefton_contracts::proto_envelope::EnvelopeInput>,
    message_id: Option<&str>,
    dispatch: Option<&DispatchV1>,
    notice: bool,
    lock: &wefton_state_ports::store::project_lock::ProjectLock,
) -> Result<(SendResult, bool), WeftonError> {
    let leader = if request.message_type == MessageType::Blocker
        && (request.task_id.is_some() || request.body.contains_key("taskId"))
    {
        crate::task_message::blocker_recipient(
            sender._state.store(),
            &request.project_id,
            &request.from,
            &request.to,
        )?
    } else {
        None
    };
    let (rerouted, rerouted_input);
    let (request, input) = match leader {
        Some(leader) => {
            let mut changed = request.clone();
            changed.to.clone_from(&leader);
            rerouted_input = input.cloned().map(|mut input| {
                input.to = leader;
                input
            });
            rerouted = changed;
            (&rerouted, rerouted_input.as_ref())
        }
        None => (request, input),
    };
    let roster = sender._agents.roster(&request.project_id)?;
    // Only the internal notice route can originate a system review choice.
    // Always validate the recipient, even when the two ids are equal.
    let system_choice = notice
        && request.from == "system:wefton"
        && request.message_type == MessageType::Info
        && request.idempotency_key.starts_with("review-choice:");
    for id in [&request.from, &request.to]
        .into_iter()
        .skip(usize::from(system_choice))
    {
        let valid = roster.iter().any(|entry| {
            entry.project_id == request.project_id
                && entry.agent_id.as_deref() == Some(id.as_str())
                && !entry
                    .statuses
                    .values()
                    .any(|status| status.eq_ignore_ascii_case("retired"))
        });
        if !valid {
            return Err(refuse(
                ErrorCode::NotFound,
                "agent not found in project".to_string(),
            ));
        }
    }
    // One command answers a worker's question: a leader (or human) INFO
    // without a task binds the recipient's one blocked task, so the worker's
    // next turn is task-bound and its report registers. Several questions
    // and no task is refused: the answer must name the question it answers
    // (T3). Other sends bind only an explicitly named task; system sends
    // keep their tag unstamped. An explicit notice is not an answer, even
    // when the leader is also its sender.
    let answer = !notice
        && matches!(request.message_type, MessageType::Info)
        && sender_is_leader_or_human(sender, request);
    let mut task_id = request.task_id.clone();
    if task_id.is_none() && answer {
        let blocked = blocked_tasks_of(sender, request)?;
        if blocked.len() >= 2 {
            return Err(ambiguous_answer_refusal(request, &blocked));
        }
        task_id = blocked.into_iter().next();
    }
    if let Some(task_id) = &task_id {
        let task = sender._state.store().get(TASKS, task_id)?;
        if !task
            .as_ref()
            .is_some_and(|task| project_field_is(task, "projectId", &request.project_id))
        {
            return Err(refuse(ErrorCode::NotFound, "task not found".to_string()));
        }
    }

    let envelope_input = match input {
        Some(input) => {
            let mut owned = input.clone();
            if owned.task_id.is_none() {
                owned.task_id = task_id.clone();
            }
            owned
        }
        None => wefton_contracts::proto_envelope::EnvelopeInput {
            project_id: request.project_id.clone(),
            from: request.from.clone(),
            to: request.to.clone(),
            message_type: request.message_type.clone(),
            body: request.body.clone(),
            idempotency_key: request.idempotency_key.clone(),
            task_id: task_id.clone(),
            thread_id: None,
            correlation_id: None,
            priority: request.priority.clone(),
            response_required: Some(request.response_required),
            message_id: message_id.map(str::to_string),
            context_policy: request.context_policy.clone(),
        },
    };
    let planned_id = message_id.is_some();
    let envelope = wefton_contracts::proto_envelope::create_envelope(envelope_input)?;
    let message_id = envelope.message_id.clone();

    let check_return = sender.planned_epoch.is_some()
        && request.message_type == MessageType::Question
        && request
            .body
            .get(wefton_feature_ports::required_checks::RETURN)
            == Some(&JsonValue::Bool(true));
    // A leader return re-opens the task for the same worker, who answers it
    // with a report fenced by the owner epoch: like an assignment, it
    // carries the task's present epoch.
    let leader_return = request.message_type == MessageType::Question
        && request.task_id.is_some()
        && matches!(request.body.get("kind"), Some(JsonValue::String(kind)) if kind == "leader_return");
    // The owner fence below guards ownership moves (assign / check return /
    // leader return): an answer only binds a task for context under
    // `answer_task_gate` (blocked tasks must match the assignee, unblocked
    // tasks bind as context), so the answer path carries no fence: fencing
    // it would refuse unblocked steers to another worker's task on real
    // rows, which always carry an epoch.
    let mut review_message = None;
    let (assignment, fenced, reopen_task) = if (request.message_type == MessageType::TaskAssign
        || check_return
        || leader_return)
        && let Some(task_id) = &task_id
    {
        let task = sender
            ._state
            .store()
            .get(TASKS, task_id)?
            .filter(|task| project_field_is(task, "projectId", &request.project_id))
            .ok_or_else(|| refuse(ErrorCode::NotFound, "task not found".to_string()))?;
        let state = str_field(&task.fields, "state");
        if check_return
            && (state != "IN_PROGRESS"
                || wefton_feature_ports::required_checks::number(&request.body, "reportRevision")
                    != Some(wefton_feature_ports::required_checks::revision(
                        &task.fields,
                    )))
        {
            return Err(wefton_task_rules::task_authority::owner_fenced());
        }
        if matches!(state.as_str(), "DONE" | "CANCELLED" | "FAILED") {
            return Err(closed_task_error(task_id, &state));
        }
        (Some(task), true, None)
    } else if answer && let Some(task_id) = &task_id {
        let task = sender
            ._state
            .store()
            .get(TASKS, task_id)?
            .filter(|task| project_field_is(task, "projectId", &request.project_id))
            .ok_or_else(|| refuse(ErrorCode::NotFound, "task not found".to_string()))?;
        if review_steer(&task, request) {
            // An acknowledged send keeps its receipt after the review ends.
            // Only a new send needs a live review and has no worker owner fence.
            review_message = Some(task);
            (None, false, None)
        } else {
            // A late word for the holder of a REPORTED task reopens it
            // under this lock; the reopened row commits with the message
            // below. Anything else passes the usual answer gate.
            let reopen = reopen_reported_for_word(
                sender._state.store(),
                &request.project_id,
                &task,
                task_id,
                request,
            )?;
            if !reopen {
                answer_task_gate(sender._state.store(), &task, task_id, request)?;
            }
            let reopened = reopen.then(|| task.clone());
            (Some(task), false, reopened)
        }
    } else {
        (None, false, None)
    };
    let answer_stamps = answer && assignment.is_some();
    if request.message_type == MessageType::TaskAssign && !is_human(&request.actor) {
        let leader = sender._agents.current_leader(&request.project_id)?;
        let dispatcher_allowed = assignment.as_ref().is_some_and(|task| {
            dispatcher_assignment(sender, task, &request.actor, &request.from, &request.to)
        });
        if (leader.is_none() || agent_id_of(&request.actor) != leader.as_deref())
            && !dispatcher_allowed
        {
            return Err(refuse(
                ErrorCode::Forbidden,
                "only a leader or human may assign a task".to_string(),
            ));
        }
    }

    let replay = |existing: MessageRecord| {
        check_dispatch_replay(
            &DispatchLedger::new(sender._state.store(), &request.project_id),
            dispatch,
            &existing.id,
        )?;
        if existing.delivery_state == DeliveryState::Queued
            && request.message_type == MessageType::TaskAssign
            && assignment
                .as_ref()
                .is_some_and(|task| task.fields.contains_key("ownerEpoch"))
        {
            let stored = sender
                ._state
                .store()
                .get(MESSAGES, &existing.id)?
                .ok_or_else(crate::task_lifecycle::owner_fenced)?;
            check_assignment(sender._state.store(), &stored, &existing.envelope.to)?;
        }
        let reopen = existing.delivery_state == DeliveryState::Queued
            && request.message_type == MessageType::TaskAssign
            && assignment.as_ref().is_some_and(|task| {
                key_field_is(task, "state", "REPORTED")
                    || flag_field(&task.fields, "blocked", false)
            });
        Ok((
            SendResult {
                record: existing,
                steer: None,
                warnings: Vec::new(),
            },
            reopen,
        ))
    };

    let existing = if notice {
        message_by_key(sender, &request.project_id, &request.idempotency_key, None)?
    } else {
        find_message_by_key(sender, &request.project_id, &request.idempotency_key)?
    };
    if let Some(existing) = existing {
        if request_matches_envelope(request, &existing.envelope)
            && (!planned_id || message_id == existing.id)
            && input.is_none_or(|input| {
                input
                    .thread_id
                    .as_ref()
                    .is_none_or(|id| existing.envelope.thread_id.as_ref() == Some(id))
                    && input
                        .correlation_id
                        .as_ref()
                        .is_none_or(|id| existing.envelope.correlation_id.as_ref() == Some(id))
                    && input
                        .message_id
                        .as_ref()
                        .is_none_or(|id| id == &existing.id)
            })
        {
            return replay(existing);
        }
        return Err(reuse_conflict(
            IDEMPOTENCY_KEY_REUSED,
            "idempotency key reused with different content",
        ));
    }

    if planned_id && let Some(item) = sender._state.store().get(MESSAGES, &message_id)? {
        if !project_field_is(&item, "project_id", &request.project_id) {
            return Err(refuse(
                ErrorCode::Conflict,
                "message id belongs to another project".to_string(),
            ));
        }
        let existing = decode_message(&item)?;
        if request_matches_envelope(request, &existing.envelope)
            && input.is_none_or(|input| {
                input
                    .thread_id
                    .as_ref()
                    .is_none_or(|id| existing.envelope.thread_id.as_ref() == Some(id))
                    && input
                        .correlation_id
                        .as_ref()
                        .is_none_or(|id| existing.envelope.correlation_id.as_ref() == Some(id))
                    && input
                        .message_id
                        .as_ref()
                        .is_none_or(|id| id == &existing.id)
            })
        {
            return replay(existing);
        }
        return Err(reuse_conflict(
            MESSAGE_ID_REUSED,
            "message id reused with different content",
        ));
    }

    // Fence new assignments under the project lock before allocating a sequence
    // or writing a message. Queued replays use the original message's fence.
    let mut assignment_epoch = 0;
    if let Some(task) = assignment {
        let epoch = task.fields.get("ownerEpoch");
        assignment_epoch = crate::task_lifecycle::owner_epoch(epoch)?;
        if fenced && (sender.planned_epoch.is_some() || epoch.is_some()) {
            wefton_task_rules::task_authority::check_task_owner(
                opt_field(&task.fields, "assignee").as_deref(),
                &request.to,
                epoch,
                sender.planned_epoch.unwrap_or(assignment_epoch),
            )?;
        }
    }

    let store = sender._state.store();
    if let Some(task) = &review_message {
        answer_task_gate(store, task, &task.id, request)?;
    }
    let (seq, counter) = next_message_sequence(store, &request.project_id)?;
    let mut queue_writes = Vec::new();
    let starts_turn = !notice
        && wefton_feature_ports::notice_policy::starts_turn(&request.body)
        && request.message_type != MessageType::Heartbeat
        && request.to != request.from;
    // The request records this sequence as its first instruction. A stop
    // before publication must leave the counter untouched as well.
    if dispatch.is_some() || starts_turn {
        queue_writes.push(match counter {
            Some(mut record) => {
                record.fields.extend(sequence_fields(seq));
                wefton_state_ports::store::AuditedChange::Replace {
                    collection: MESSAGE_SEQUENCES.into(),
                    record,
                }
            }
            None => wefton_state_ports::store::AuditedChange::Insert {
                collection: MESSAGE_SEQUENCES.into(),
                record: InsertRecord {
                    id: request.project_id.clone(),
                    fields: sequence_fields(seq),
                },
            },
        });
    } else {
        reserve_message_sequence(store, &request.project_id, counter.as_ref(), seq)?;
    }
    let now = sender._clock.now();
    now.duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_millis()).ok())
        .ok_or_else(|| {
            refuse(
                ErrorCode::InvalidInput,
                "clock time is out of range".to_string(),
            )
        })?;
    let queued_at_iso = message_time::format_time(now).ok_or_else(|| {
        refuse(
            ErrorCode::InvalidInput,
            "clock time is out of range".to_string(),
        )
    })?;
    let mut fields = message_fields(&envelope, seq, &queued_at_iso);
    sender.planned_choice.write_fields(&mut fields);
    if request.task_id.is_none()
        && task_id.is_some()
        && matches!(request.body.get("kind"), Some(JsonValue::String(kind)) if kind == crate::task_message::STEER_KIND)
    {
        fields.insert(
            crate::task_message::INFERRED_STEER_TASK.into(),
            JsonValue::Bool(true),
        );
    }
    if request.message_type == MessageType::TaskAssign
        || check_return
        || leader_return
        || answer_stamps
    {
        fields.insert(
            "ownerEpoch".into(),
            JsonValue::Number(JsonNumber::Unsigned(assignment_epoch)),
        );
    }
    crate::task_message::stamp(store, &mut fields)?;
    crate::task_message::name_generations(store, &mut fields, request.task_id.as_deref())?;
    // The reopen decided above commits in the same batch as the
    // message: the task never reopens without its word, and the word
    // never lands on a task that stayed REPORTED. Same holder, same
    // generation — only the state goes back to ASSIGNED.
    if let Some(mut task) = reopen_task {
        task.fields
            .insert("state".into(), JsonValue::String("ASSIGNED".into()));
        task.fields.insert("blocked".into(), JsonValue::Bool(false));
        task.fields
            .insert("updatedAt".into(), JsonValue::String(queued_at_iso.clone()));
        wefton_contracts::review_wait::end_review_wait(&mut task.fields);
        fields.insert(
            crate::task_message::REOPENED_TASK.into(),
            JsonValue::String(task.id.clone()),
        );
        queue_writes.push(wefton_state_ports::store::AuditedChange::Replace {
            collection: TASKS.into(),
            record: task,
        });
    }
    let insert = InsertRecord {
        id: message_id.clone(),
        fields,
    };
    if starts_turn {
        crate::request::commit_request(
            store,
            lock,
            &StoredRecord {
                id: insert.id.clone(),
                fields: insert.fields.clone(),
                version: 0,
            },
            wefton_contracts::request::Event::Asked,
            wefton_state_ports::stall_zero_results::epoch_ms(now),
            &mut queue_writes,
        )?;
    }
    let stored = if let Some(dispatch) = dispatch {
        dispatch_enqueue::commit_queue(store, request, dispatch, &message_id, insert, queue_writes)?
    } else if !notice
        && store
            .protected_audit_batches()
            .is_some_and(|b| b.has_bound_log())
    {
        // The message and its audit obligation commit together. Queued
        // writes (the sequence counter, the Asked request) ride in the
        // same audited commit, keeping their one-commit publication.
        let audit = send_audit(request, &insert, seq)?;
        queue_writes.push(wefton_state_ports::store::AuditedChange::Insert {
            collection: MESSAGES.into(),
            record: insert,
        });
        store.commit_audited_at_head(&queue_writes, &[audit])?;
        store
            .get(MESSAGES, &message_id)?
            .ok_or_else(dispatch_binding_conflict)?
    } else if !queue_writes.is_empty() {
        queue_writes.push(wefton_state_ports::store::AuditedChange::Insert {
            collection: MESSAGES.into(),
            record: insert,
        });
        store.commit_batch(&queue_writes)?;
        store
            .get(MESSAGES, &message_id)?
            .ok_or_else(dispatch_binding_conflict)?
    } else {
        store.insert(MESSAGES, &insert)?.value
    };
    // The commit above made runner-visible work. The store reports it
    // once behind the store port; no producer keeps a recorder call.
    let record = decode_message(&stored)?;
    Ok((
        SendResult {
            record,
            steer: None,
            warnings: Vec::new(),
        },
        request.message_type == MessageType::TaskAssign,
    ))
}

pub(crate) fn pending_result(task: &StoredRecord) -> bool {
    use wefton_feature_ports::messages::{report_delivery, report_revision};
    report_revision(&task.fields)
        .is_some_and(|revision| report_delivery(&task.fields, revision).is_none())
}

fn missing_revisions(history: &BTreeMap<String, JsonValue>, revision: u64) -> Vec<String> {
    let mut given = vec![0, revision];
    given.extend(
        history
            .keys()
            .filter_map(|id| id.parse::<u64>().ok())
            .filter(|n| *n < revision),
    );
    given.sort_unstable();
    given
        .windows(2)
        .filter_map(|pair| match pair[1] - pair[0] {
            0 | 1 => None,
            2 => Some((pair[0] + 1).to_string()),
            _ => Some(format!("{}–{}", pair[0] + 1, pair[1] - 1)),
        })
        .collect()
}

/// The recipient is read from the lease and fenced in the transaction
/// together with the message sequence, delivery receipt and policy-skip audit.
pub(crate) fn give_report_result(
    sender: &MessageSender,
    project: &str,
    task_id: &str,
    revision: u64,
    review: ReportReview<'_>,
) -> Result<bool, WeftonError> {
    use wefton_state_ports::store::project_lock::ProjectLock;
    let store = sender._state.project_store(project)?;
    if let ReportReview::Skipped { reason, task } = review
        && matches!(reason, ReviewSkip::Off | ReviewSkip::T3Only)
    {
        return project_command(store, project, false, || {
            store_report_result(
                sender,
                store,
                project,
                task_id,
                revision,
                ReportReview::Skipped { reason, task },
            )
        });
    }
    let _lock = ProjectLock::acquire(store, project)?;
    store_report_result(sender, store, project, task_id, revision, review)
}

fn store_report_result(
    sender: &MessageSender,
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
    revision: u64,
    review: ReportReview<'_>,
) -> Result<bool, WeftonError> {
    use wefton_feature_ports::messages::{
        answer_for_delivery, answer_retry_command, review_skip_for_report,
    };
    use wefton_state_ports::store::AuditedChange;
    let Some(mut task) = store.get(TASKS, task_id)? else {
        return Ok(false);
    };
    if !project_field_is(&task, "projectId", project)
        || wefton_feature_ports::messages::report_revision(&task.fields) != Some(revision)
    {
        return Ok(false);
    }
    if !pending_result(&task) {
        return Ok(true);
    }
    let tasks = sender._tasks.scoped(project)?;
    crate::task_lifecycle::check_required(&tasks, &task, project)?;
    if wefton_feature_ports::review_freshness::repair_confirmation_pending(&task.fields)
        || (matches!(review, ReportReview::Skipped { .. })
            && wefton_feature_ports::review_freshness::repair_followup(&task.fields))
    {
        return Ok(false);
    }
    const FROM: &str = "system:wefton";
    let Some(project_row) = sender._state.store().get("projects", project)? else {
        return Ok(false);
    };
    let mut receipt = BTreeMap::new();
    let mut audit = None;
    let mut review_id = None;
    let mut line = match review {
        ReportReview::Passed { id, line } => {
            let Some(pass) = wefton_feature_ports::review_freshness::selected_pass(&task.fields)
                .filter(|pass| str_field(pass, "id") == id)
            else {
                return Err(refuse(
                    ErrorCode::Conflict,
                    "review_unverifiable: the selected PASS changed".into(),
                ));
            };
            let host_entry = str_field(pass, "entrySource") == "host";
            if str_field(&task.fields, "state") == "REPORTED" || answer_for_delivery(&task.fields) {
                crate::task_lifecycle::check_pass(&tasks, &mut task, FROM)?;
            }
            review_id = Some(id);
            if host_entry {
                format!("{line} (manual entry on host / 主機手動輸入)")
            } else {
                line.to_owned()
            }
        }
        ReportReview::Skipped {
            reason,
            task: snapshot,
        } => {
            let JsonValue::Object(snapshot) = snapshot else {
                return Ok(false);
            };
            if ["tier", "tip", "ownerEpoch", "assignedBase"]
                .into_iter()
                .any(|key| snapshot.get(key) != task.fields.get(key))
            {
                return Ok(false);
            }
            let mode = wefton_mods::task_review(
                project_row.fields.get("policy").unwrap_or(&JsonValue::Null),
                task.fields.get("mod"),
            )
            .mode;
            let current = review_skip_for_report(
                &task.fields,
                &mode,
                || Ok(wefton_contracts::review_wait::instruction_note(&task.fields).is_some()),
                || {
                    crate::message_service::sampling::already_sampled(
                        store, project, task_id, revision,
                    )
                },
            )?;
            if current != Some(reason) {
                return Ok(false);
            }
            if matches!(reason, ReviewSkip::Off | ReviewSkip::T3Only) {
                audit = Some(unreviewed_delivery_audit(project, &task, &mode, revision)?);
            }
            if let Some(JsonValue::Object(restack)) = task.fields.get("restack")
                && str_field(restack, "state") == "reported"
            {
                let kind = str_field(restack, "kind");
                let bound = kind != "join"
                    || str_field(restack, "joinTip") == str_field(&task.fields, "tip");
                if bound {
                    let base = if kind == "join" {
                        let join_base = str_field(restack, "joinBase");
                        if !join_base.is_empty() {
                            join_base
                        } else {
                            str_field(restack, "target")
                        }
                    } else {
                        str_field(restack, "target")
                    };
                    if !base.is_empty() {
                        task.fields
                            .insert("assignedBase".into(), JsonValue::String(base));
                    }
                    task.fields.insert("restackScope".into(), JsonValue::Null);
                    if let Some(JsonValue::Object(restack)) = task.fields.get_mut("restack") {
                        restack.insert("state".into(), JsonValue::String("settled".into()));
                    }
                }
            }
            for key in ["tier", "tip", "ownerEpoch", "assignedBase"] {
                if let Some(value) = task.fields.get(key) {
                    receipt.insert(key.into(), value.clone());
                }
            }
            receipt.insert(
                "reviewSkip".into(),
                JsonValue::String(reason.reason().into()),
            );
            wefton_contracts::review_wait::end_review_wait(&mut task.fields);
            reason.delivery_line()
        }
        ReportReview::AnswerNoChange => {
            if !answer_for_delivery(&task.fields)
                || task
                    .fields
                    .get("reviewPlan")
                    .is_some_and(|v| !matches!(v, JsonValue::Null))
                || !wefton_feature_ports::messages::review_has_not_started(&task.fields, revision)
            {
                return Ok(false);
            }
            "answer, no change".to_owned()
        }
    };
    let Some(lease) = store.get("leases", project)? else {
        return Ok(false);
    };
    let Some(to) = sender._agents.current_leader(project)? else {
        return Ok(false);
    };
    let candidate = answer_for_delivery(&task.fields);
    let answer = candidate && crate::task_lifecycle::finish_answer(&tasks, &mut task)?;
    if candidate && !answer {
        // Deliver the text and retire the hint in the same commit. A retry
        // sees the receipt, not another attempt to close this revision.
        task.fields.remove("answerNoChange");
        receipt.insert("answerUnconfirmed".into(), JsonValue::Bool(true));
        if matches!(review, ReportReview::AnswerNoChange) {
            line = "answer unconfirmed / 答案未確認".into();
        }
        if let Some(cmd) = answer_retry_command(&task, project, Some(&format!("agent:{to}"))) {
            let dir = sender
                ._state
                .store()
                .data_root()
                .and_then(|root| root.to_str());
            let cmd = cmd.opt_flag("data-dir", dir);
            line.push_str(&format!(
                "\nTask remains open. Request a fresh report with `{cmd}` / 任務仍未結案，請用此命令要求重新回報"
            ));
        }
    }
    let key = format!("auto-review:{task_id}:{revision}:delivery");
    let mut history = task
        .fields
        .get("reportDeliveries")
        .and_then(wefton_feature_ports::required_checks::object)
        .cloned()
        .unwrap_or_default();
    if let Some(note) = wefton_contracts::review_wait::instruction_note(&task.fields) {
        line.push_str(&format!("; {note}"));
    }
    if answer && line != "answer, no change" && !line.starts_with("answer, no change;") {
        line = format!("answer, no change; {line}");
    }
    let mut body: BTreeMap<String, JsonValue> = [
        "summary",
        "reportedArtifacts",
        "reportedChecks",
        "reworkRound",
    ]
    .into_iter()
    .map(|key| {
        (
            key.into(),
            task.fields.get(key).cloned().unwrap_or(JsonValue::Null),
        )
    })
    .collect();
    use wefton_feature_ports::required_checks as checks;
    let policy = project_row.fields.get("policy").unwrap_or(&JsonValue::Null);
    let warning = if checks::waived(&task.fields) {
        "Required project checks waived / 已豁免專案必要檢查\n".to_owned()
    } else if checks::names(policy, &task.fields)
        .iter()
        .all(|name| name.starts_with("acceptance."))
    {
        format!(
            "no required project check / 未設定專案必要檢查. {}\n",
            checks::set_hint(project)
        )
    } else {
        String::new()
    };
    let mut text = format!(
        "Task {task_id}
{warning}Summary: {}
Artifacts: {:?}
Checks: {:?}
Review: {line}
Rework rounds: {:?}",
        str_field(&body, "summary"),
        body.get("reportedArtifacts"),
        body.get("reportedChecks"),
        body.get("reworkRound"),
    );
    if answer {
        text.push_str(
            "\nNo change: yes (clean folder, no new commit since task start; verify if this task was meant to change files) / 無變更：是（工作區乾淨、自任務開始無新提交；請確認此任務是否應修改檔案）",
        );
    }
    let older = missing_revisions(&history, revision);
    if !older.is_empty() {
        text.push_str(&format!(
            "
Earlier report revisions never given / 未傳送的先前報告版本：{}",
            older.join(", ")
        ));
    }
    body.insert("text".into(), JsonValue::String(text));
    let envelope = wefton_contracts::proto_envelope::create_envelope(
        wefton_contracts::proto_envelope::EnvelopeInput {
            project_id: project.into(),
            from: FROM.into(),
            to: to.clone(),
            message_type: MessageType::Info,
            body,
            idempotency_key: key.clone(),
            task_id: Some(task_id.into()),
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: None,
            message_id: Some(key),
            context_policy: None,
        },
    )?;
    let at = message_time::format_time(sender._clock.now())
        .ok_or_else(|| refuse(ErrorCode::InvalidInput, "clock time is out of range".into()))?;
    receipt.insert("leaderSeat".into(), JsonValue::String(to));
    receipt.insert("at".into(), JsonValue::String(at.clone()));
    history.insert(revision.to_string(), JsonValue::Object(receipt));
    task.fields
        .insert("reportDeliveries".into(), JsonValue::Object(history));
    // An answer-only delivery has nothing to promote: once the leader has the
    // answer (and any required review passed), close the task as DONE in the
    // same transaction.
    if answer {
        let note = match review_id {
            Some(id) => format!(
                "closed: answer, no change; review {id} passed / 已結案：僅回答、無變更；審查 {id} 通過"
            ),
            None => "closed: answer, no change / 已結案：僅回答、無變更".to_string(),
        };
        task.fields
            .insert("closeNote".into(), JsonValue::String(note));
    }
    let (seq, counter) = next_message_sequence(store, project)?;
    let sequence = match counter {
        Some(mut record) => {
            record.fields.extend(sequence_fields(seq));
            AuditedChange::Replace {
                collection: MESSAGE_SEQUENCES.into(),
                record,
            }
        }
        None => AuditedChange::Insert {
            collection: MESSAGE_SEQUENCES.into(),
            record: InsertRecord {
                id: project.into(),
                fields: sequence_fields(seq),
            },
        },
    };
    let changes = [
        sequence,
        AuditedChange::Insert {
            collection: MESSAGES.into(),
            record: InsertRecord {
                id: envelope.message_id.clone(),
                fields: message_fields(&envelope, seq, &at),
            },
        },
        AuditedChange::Replace {
            collection: TASKS.into(),
            record: task,
        },
    ];
    if let Some(audit) = audit {
        // The project command fences the lease read when publishing the audited batch.
        store.commit_audited_at_head(&changes, &[audit])?;
    } else {
        store.commit_batch_reading(
            &[ReadRow {
                collection: "leases".into(),
                id: lease.id,
                version: Some(lease.version),
            }],
            &changes,
        )?;
    }
    Ok(true)
}

fn unreviewed_delivery_audit(
    project: &str,
    task: &StoredRecord,
    mode: &str,
    revision: u64,
) -> Result<AuditObligation, WeftonError> {
    const ACTION: &str = "auto_review.unreviewed";
    let hex: String = format!("{ACTION}:{project}:{}:{revision}", task.id)
        .bytes()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let key = format!("audit.obligation/{hex}");
    let actor = wefton_feature_ports::required_checks::string(&task.fields, "assignee")
        .map(|worker| format!("agent:{worker}"))
        .unwrap_or_else(|| "system:wefton".into());
    let event = wefton_state_ports::audit::sanitize_audit_event(
        &actor,
        ACTION,
        &JsonValue::Object(BTreeMap::from([
            ("projectId".into(), JsonValue::String(project.into())),
            ("taskId".into(), JsonValue::String(task.id.clone())),
        ])),
        &JsonValue::Null,
        &JsonValue::Object(BTreeMap::from([
            ("mode".into(), JsonValue::String(mode.into())),
            (
                "tier".into(),
                JsonValue::String(str_field(&task.fields, "tier")),
            ),
            (
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(revision)),
            ),
            ("outboxKey".into(), JsonValue::String(key.clone())),
        ])),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    Ok(AuditObligation {
        key,
        after_seq: 0,
        event,
    })
}
