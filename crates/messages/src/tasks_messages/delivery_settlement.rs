use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{AuditObligation, AuditedChange, StatePorts};
use wefton_task_rules::msg_state::{
    retry_delivery, retry_fields, transition_delivery, withdraw_delivery,
};

use crate::msg_failures::{MessageFailures, clear_retry_failures};
use crate::msg_send::{MessageRecord, message_from_record};

pub(super) enum Operation {
    Withdraw,
    Retry,
}

pub(super) enum UncertainOutcome {
    Done,
    Dropped,
}

/// Settles a message whose send stayed uncertain: done when the work
/// happened, dropped when it should not run. Only the sender, a human,
/// or the project's leader may decide; anything else fails closed.
pub(super) fn settle_uncertain(
    state: &dyn StatePorts,
    failures: &MessageFailures,
    id: &str,
    actor: &str,
    outcome: UncertainOutcome,
) -> Result<MessageRecord, WeftonError> {
    let error = |code, reason: &str| WeftonError {
        code,
        message: "message delivery is unavailable".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    };
    if id.trim().is_empty() {
        return Err(error(ErrorCode::InvalidInput, "message_id_required"));
    }
    if actor.trim().is_empty() {
        return Err(error(ErrorCode::InvalidInput, "actor_required"));
    }
    let store = state.store();
    let load = || {
        store
            .get("messages", id)?
            .ok_or_else(|| error(ErrorCode::NotFound, "message_not_found"))
    };
    let project = message_from_record(&load()?)?.envelope.project_id;
    if project.trim().is_empty() || project.contains(['/', '\\']) {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "message_project_invalid",
        ));
    }
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(store, &project)?;
    let mut row = load()?;
    let record = message_from_record(&row)?;
    if record.envelope.project_id != project {
        return Err(error(ErrorCode::Conflict, "message_project_changed"));
    }
    let uncertain = matches!(
        record.delivery_state,
        wefton_contracts::proto_vocab::DeliveryState::Failed
    ) && (matches!(
        row.fields.get("outcome"),
        Some(JsonValue::String(outcome)) if outcome == super::route_owner::UNCERTAIN_OUTCOME
    ) || super::route_owner::prior_try_may_have_sent(&row));
    if !uncertain {
        return Err(error(ErrorCode::Conflict, "message_not_uncertain"));
    }
    let from = &record.envelope.from;
    let leader = wefton_state_ports::leader_inbox::leader_of_record(store, &project)?;
    let leads = wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
        actor,
        leader_id: leader.as_deref(),
    });
    if actor != format!("agent:{from}") && !leads {
        return Err(error(ErrorCode::Forbidden, "message_settle_forbidden"));
    }
    let now = failures._clock.now();
    let at = crate::msg_send::message_time::format_time(now)
        .ok_or_else(|| error(ErrorCode::InvalidInput, "clock_out_of_range"))?;
    let (state, stamp, outcome) = match outcome {
        UncertainOutcome::Done => ("ACKNOWLEDGED", "acknowledged_at", "uncertain_settled_done"),
        UncertainOutcome::Dropped => ("WITHDRAWN", "withdrawn_at", "uncertain_settled_dropped"),
    };
    row.fields
        .insert("delivery_state".into(), JsonValue::String(state.into()));
    row.fields.insert(stamp.into(), JsonValue::String(at));
    row.fields
        .insert("outcome".into(), JsonValue::String(outcome.into()));
    row.fields.remove(super::route_owner::PENDING_SEND);
    row.fields.remove(super::route_owner::ROUTE_TURN);
    row.fields.remove(super::route_owner::MAY_HAVE_SENT);

    let result = message_from_record(&row)?;
    let event_id = format!("message.settled:{id}:{}", row.version);
    let hex = event_id
        .bytes()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let key = format!("audit.obligation/{hex}");
    let scope = JsonValue::String(format!("project:{project}"));
    let data = JsonValue::Object(std::collections::BTreeMap::from([
        ("messageId".into(), JsonValue::String(id.into())),
        ("outboxKey".into(), JsonValue::String(key.clone())),
        (
            "seq".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                record.seq,
            )),
        ),
        ("from".into(), JsonValue::String(record.envelope.from)),
        ("to".into(), JsonValue::String(record.envelope.to)),
        ("decision".into(), JsonValue::String(outcome.into())),
    ]));
    let correlation = record
        .envelope
        .correlation_id
        .map_or(JsonValue::Null, JsonValue::String);
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        "message.settled",
        &scope,
        &correlation,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    lock.touch()?;
    let mut changes = Vec::new();
    let decision = if state == "ACKNOWLEDGED" {
        wefton_contracts::request::Event::Answered
    } else {
        wefton_contracts::request::Event::Unwanted
    };
    crate::request::commit_request(
        store,
        &lock,
        &row,
        decision,
        wefton_state_ports::stall_zero_results::epoch_ms(now),
        &mut changes,
    )?;
    changes.push(AuditedChange::Replace {
        collection: "messages".into(),
        record: row,
    });
    store.commit_audited_at_head(
        &changes,
        &[AuditObligation {
            key,
            after_seq: 0,
            event,
        }],
    )?;
    lock.release()?;
    Ok(result)
}

/// Recheck the inbox hint under the project lock when it is followed.
/// A held request needs a release, and an older assignment must never
/// restart work that has since moved, been replaced, or been reported.
pub fn exited_retry_current(
    store: &dyn wefton_state_ports::store::StorePort,
    message: &wefton_state_ports::store::StoredRecord,
) -> Result<bool, WeftonError> {
    use super::route_owner::field;
    use wefton_state_ports::store::Bounded;
    let empty = |rows| matches!(rows, Bounded::Complete(rows) if Vec::is_empty(&rows));
    let kind = field(message, "type");
    if !matches!(kind, Some("TASK_ASSIGN" | "REVIEW_REQUEST" | "QUESTION")) {
        return Ok(true);
    }
    if !empty(store.list_bounded(
        "recovery-holds",
        &|hold| field(hold, "work") == Some(&message.id) && field(hold, "outcome").is_none(),
        0,
        100_000,
    )?) {
        return Ok(false);
    }
    let Some(id) = field(message, "task_id") else {
        return Ok(!matches!(kind, Some("TASK_ASSIGN" | "REVIEW_REQUEST")));
    };
    let Some(task) = store.get("tasks", id)? else {
        return Ok(false);
    };
    let state = field(&task, "state");
    let seat = field(message, "to");
    // Actual review assignments travel as questions. A correction
    // already queued for that review must win over its failed delivery.
    let body = crate::task_message::kind_of(&message.fields);
    let review = matches!(body, Some("review_request" | "verdict_correction"))
        || kind == Some("REVIEW_REQUEST");
    if review {
        let request = if body == Some("verdict_correction") {
            field(message, "correlation_id")
        } else {
            Some(message.id.as_str())
        };
        if state != Some("REPORTED")
            || request.is_none()
            || field(&task, "reviewRequestMessageId") != request
            || field(&task, "reviewerAgentId") != seat
        {
            return Ok(false);
        }
    } else if kind == Some("TASK_ASSIGN") {
        if !matches!(state, Some("ASSIGNED" | "IN_PROGRESS"))
            || field(&task, "assignee") != seat
            || crate::task_lifecycle::owner_epoch(task.fields.get("ownerEpoch"))?
                != crate::task_lifecycle::owner_epoch(message.fields.get("ownerEpoch"))?
        {
            return Ok(false);
        }
    } else {
        return Ok(!matches!(state, Some("DONE" | "CANCELLED" | "FAILED")));
    }
    let seq = message_from_record(message)?.seq;
    Ok(empty(store.list_bounded(
        "messages",
        &|row| {
            field(row, "task_id") == Some(id)
                && if review {
                    field(row, "to") == seat
                        && matches!(crate::task_message::kind_of(&row.fields),
                            Some("review_request" | "verdict_correction"))
                } else {
                    field(row, "type") == kind
                }
                && matches!(row.fields.get("seq"), Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) if *n > seq)
        }, 0, 100_000,
    )?))
}

pub(super) fn settle(
    state: &dyn StatePorts,
    failures: &MessageFailures,
    id: &str,
    actor: &str,
    operation: Operation,
) -> Result<MessageRecord, WeftonError> {
    let error = |code, reason: &str| WeftonError {
        code,
        message: "message delivery is unavailable".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    };
    if id.trim().is_empty() {
        return Err(error(ErrorCode::InvalidInput, "message_id_required"));
    }
    let store = state.store();
    let load = || {
        store
            .get("messages", id)?
            .ok_or_else(|| error(ErrorCode::NotFound, "message_not_found"))
    };
    let project = message_from_record(&load()?)?.envelope.project_id;
    if project.trim().is_empty() || project.contains(['/', '\\']) {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "message_project_invalid",
        ));
    }
    wefton_state_ports::store::again_on_conflict(store, |attempt| {
        let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(store, &project)?;
        let mut row = load()?;
        let mut record = message_from_record(&row)?;
        if record.envelope.project_id != project {
            return Err(error(ErrorCode::Conflict, "message_project_changed"));
        }
        let now = failures._clock.now();
        let previous = record.delivery_state.clone();
        let original = row.clone();
        // The failed attempt and its pending redelivery share an ID. The
        // sender may withdraw a pending assignment, but cannot enqueue it a
        // second time. Keep the actual previous delivery for the audit.
        use wefton_contracts::proto_vocab::DeliveryState;
        if previous == DeliveryState::Failed
            && record.envelope.message_type
                == wefton_contracts::proto_vocab::MessageType::TaskAssign
            && let Some(request) = wefton_feature_ports::request::load(store, id)?
            && request.state == wefton_contracts::request::State::Waits
            && request.cause == "json_rpc_error"
        {
            record.delivery_state = DeliveryState::Queued;
            row.fields
                .insert("delivery_state".into(), JsonValue::String("QUEUED".into()));
        }
        let action = match operation {
            Operation::Withdraw => {
                let target =
                    withdraw_delivery(record.delivery_state, actor, &record.envelope.from)?;
                let JsonValue::Object(fields) = transition_delivery(
                    &JsonValue::Object(row.fields),
                    target,
                    Some("withdrawn"),
                    now,
                )?
                else {
                    return Err(error(
                        ErrorCode::IntegrityFailure,
                        "message_transition_invalid",
                    ));
                };
                row.fields = fields;
                "message.withdrawn"
            }
            Operation::Retry => {
                // The project's leader sends again whatever failed, whoever sent it first.
                let from = &record.envelope.from;
                let leader = wefton_state_ports::leader_inbox::leader_of_record(store, &project)?;
                let leads = leader.is_some() && actor.strip_prefix("agent:") == leader.as_deref();
                let as_sender = format!("agent:{from}");
                let may = if leads { &as_sender } else { actor };
                if let Err(mut refused) = retry_delivery(record.delivery_state.clone(), may, from) {
                    // A refusal still names the way on: a turn that failed
                    // before it delivered is re-driven by one printed
                    // command; what must not be repeated names its reason
                    // and another way. Enrichment never breaks the refusal.
                    if let Some((sentence, command)) =
                        retry_way_on(store, &project, &row, &record, actor)
                    {
                        refused.message.push_str(&format!("; {sentence}"));
                        refused
                            .details
                            .insert("nextCommand".into(), JsonValue::String(command));
                    }
                    return Err(refused);
                }
                if record.outcome.as_deref() == Some("process_exited")
                    && !exited_retry_current(store, &row)?
                {
                    return Err(error(
                        ErrorCode::InvalidTransition,
                        "retry_no_longer_current",
                    ));
                }
                if record.outcome.as_deref() == Some(super::route_owner::UNCERTAIN_OUTCOME)
                    && let Some(attempt) = row
                        .fields
                        .get(super::route_owner::UNCERTAIN_ATTEMPT)
                        .cloned()
                {
                    row.fields
                        .insert(super::route_owner::MAY_HAVE_SENT.into(), attempt);
                }
                if record.outcome.as_deref() == Some(super::route_owner::START_FAILED) {
                    row.fields.remove(super::recovery_settlement::ROUTE_RUN_ID);
                }
                row.fields.remove("wake_failed");
                retry_fields(&mut row.fields, now);
                "message.retried"
            }
        };

        let result = message_from_record(&row)?;
        let event_id = format!("{action}:{id}:{}", row.version);
        let hex = event_id
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let key = format!("audit.obligation/{hex}");
        let scope = JsonValue::String(format!("project:{project}"));
        let mut data = std::collections::BTreeMap::from([
            ("messageId".into(), JsonValue::String(id.into())),
            ("outboxKey".into(), JsonValue::String(key.clone())),
            (
                "seq".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    record.seq,
                )),
            ),
            ("from".into(), JsonValue::String(record.envelope.from)),
            ("to".into(), JsonValue::String(record.envelope.to)),
        ]);
        if matches!(operation, Operation::Withdraw) {
            let previous = match previous {
                wefton_contracts::proto_vocab::DeliveryState::Queued => "QUEUED",
                _ => "ROUTED",
            };
            data.insert("previousState".into(), JsonValue::String(previous.into()));
        }
        let data = JsonValue::Object(data);
        let correlation = record
            .envelope
            .correlation_id
            .map_or(JsonValue::Null, JsonValue::String);
        let event = wefton_state_ports::audit::sanitize_audit_event(
            actor,
            action,
            &scope,
            &correlation,
            &data,
            &wefton_foundation::redact::held_value_registry(),
        )?;
        lock.touch()?;
        let mut changes = Vec::new();
        use wefton_contracts::request::Event;
        let transition = match operation {
            Operation::Retry => Event::Retry,
            Operation::Withdraw => Event::Unwanted,
        };
        crate::request::commit_request(
            store,
            &lock,
            &original,
            transition,
            wefton_state_ports::stall_zero_results::epoch_ms(now),
            &mut changes,
        )?;
        if let Some(AuditedChange::Replace { record, .. }) = changes
            .iter_mut()
            .find(|c| matches!(c,AuditedChange::Replace{collection,..} if collection=="messages"))
        {
            row.fields.remove(super::recovery_settlement::ROUTE_RUN_ID);
            *record = row;
        } else {
            changes.push(AuditedChange::Replace {
                collection: "messages".into(),
                record: row,
            });
        }
        // A failure file can coexist with the request. Clear it only after
        // validating the retry. If the commit fails the message is still
        // FAILED and repeating the cleanup is safe.
        if matches!(operation, Operation::Retry) {
            clear_retry_failures(failures, id)?;
        }
        attempt.write(store.commit_audited_at_head(
            &changes,
            &[AuditObligation {
                key,
                after_seq: 0,
                event,
            }],
        ))?;
        lock.release()?;
        Ok(result)
    })
}

/// The way on for a refused `message retry`: the sentence the refusal
/// carries plus the command it names. `None` when nothing useful can be
/// said; the refusal then stands as it was.
fn retry_way_on(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    row: &wefton_state_ports::store::StoredRecord,
    record: &MessageRecord,
    actor: &str,
) -> Option<(String, String)> {
    use wefton_contracts::proto_vocab::DeliveryState;
    fn text<'a>(
        fields: &'a std::collections::BTreeMap<String, JsonValue>,
        key: &str,
    ) -> Option<&'a str> {
        match fields.get(key) {
            Some(JsonValue::String(value)) if !value.trim().is_empty() => Some(value.as_str()),
            _ => None,
        }
    }
    let wait_words = || {
        vec![
            "wait".to_string(),
            "--project".to_string(),
            project.to_string(),
            "--actor".to_string(),
            actor.to_string(),
            "--timeout".to_string(),
            "540".to_string(),
        ]
    };
    let wait_command = || wefton_foundation::next_command::command(&wait_words());
    if matches!(
        record.delivery_state,
        DeliveryState::Queued | DeliveryState::Routed | DeliveryState::Injected
    ) {
        let command = wait_command();
        return Some((
            format!(
                "the message is still in flight; wait for its turn with `{command}` / 此訊息仍在傳送中；請用 `{command}` 等待"
            ),
            command,
        ));
    }
    let body = match row.fields.get("body") {
        Some(JsonValue::Object(body)) => body.clone(),
        _ => std::collections::BTreeMap::new(),
    };
    let task_id = text(&row.fields, "task_id")
        .or_else(|| text(&body, "taskId"))
        .or_else(|| text(&body, "task_id"));
    if let Some(task_id) = task_id {
        let state = store
            .get("tasks", task_id)
            .ok()
            .flatten()
            .and_then(|task| text(&task.fields, "state").map(str::to_owned));
        // Delivered or closed work must not run again; `task show` prints
        // the task's true next step (review, hand-over, close).
        if matches!(
            state.as_deref(),
            Some("REPORTED" | "VERIFIED" | "DONE" | "CANCELLED" | "FAILED")
        ) {
            let words = vec![
                "task".to_string(),
                "show".to_string(),
                task_id.to_string(),
                "--project".to_string(),
                project.to_string(),
                "--actor".to_string(),
                actor.to_string(),
            ];
            let command = wefton_foundation::next_command::command(&words);
            let state = state.as_deref().unwrap_or("?");
            return Some((
                format!(
                    "the task already stands at {state} and must not run again; see `{command}` / 任務已至 {state}，不可重跑；請看 `{command}`"
                ),
                command,
            ));
        }
        let seat = if text(&row.fields, "type") == Some("REVIEW_REQUEST") {
            record.envelope.to.clone()
        } else {
            store
                .get("tasks", task_id)
                .ok()
                .flatten()
                .and_then(|task| text(&task.fields, "assignee").map(str::to_owned))
                .unwrap_or_else(|| record.envelope.to.clone())
        };
        if retry_task_live(store, project, task_id, &seat) {
            let command = wait_command();
            return Some((
                format!(
                    "the task still has a running turn; wait for it with `{command}` instead of repeating this message / 任務仍有回合在跑；請用 `{command}` 等待，不要重發此訊息"
                ),
                command,
            ));
        }
    }
    let kind = text(&row.fields, "type").unwrap_or("INFO");
    let words = crate::resume_way::resume_words(
        kind,
        &record.envelope.to,
        task_id,
        project,
        actor,
        Some(row.id.as_str()),
    );
    let command = wefton_foundation::next_command::command(&words);
    Some((crate::resume_way::resume_sentence(&words), command))
}

/// A turn for `task_id` on `seat` is still running: the seat holds a
/// current turn, the runner runs it, or an assignment is still routed.
fn retry_task_live(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    task_id: &str,
    seat: &str,
) -> bool {
    if let Ok(Some(agent)) = store.get("agents", seat)
        && let Some(JsonValue::Object(turn)) = agent.fields.get("currentTurn")
        && matches!(turn.get("messageId"), Some(JsonValue::String(id)) if !id.trim().is_empty())
    {
        return true;
    }
    if store
        .get("runner-running", &format!("{project}:{seat}"))
        .ok()
        .flatten()
        .is_some()
    {
        return true;
    }
    store
        .list("messages", &|row| {
            let field = |key: &str| match row.fields.get(key) {
                Some(JsonValue::String(value)) => Some(value.as_str()),
                _ => None,
            };
            field("project_id") == Some(project)
                && field("task_id") == Some(task_id)
                && field("to") == Some(seat)
                && field("type") == Some("TASK_ASSIGN")
                && matches!(field("delivery_state"), Some("ROUTED" | "INJECTED"))
        })
        .map(|rows| !rows.is_empty())
        .unwrap_or(false)
}

#[cfg(test)]
mod brk_tests {
    use super::*;
    use std::collections::BTreeMap;

    /// A refused reviewer retry checks the worker's seat for a live
    /// turn, not the reviewer's. A busy worker hides the reviewer's way on
    /// (`review assign`) behind a `wait` for the wrong seat.
    #[test]
    fn brk_reviewer_liveness_checks_the_reviewer_seat() {
        use wefton_contracts::proto_envelope::Envelope;
        use wefton_contracts::proto_vocab::{DeliveryState, MessagePriority, MessageType};
        use wefton_testkit::store::FakeStore;

        let store = FakeStore::new();
        let task_fields = BTreeMap::from([
            (
                "state".to_string(),
                JsonValue::String("ASSIGNED".to_string()),
            ),
            ("assignee".to_string(), JsonValue::String("w1".to_string())),
        ]);
        store.seed(
            "tasks",
            wefton_state_ports::store::StoredRecord {
                id: "task1".to_string(),
                version: 1,
                fields: task_fields,
            },
        );
        // The worker is busy; the reviewer is idle.
        store.seed(
            "agents",
            wefton_state_ports::store::StoredRecord {
                id: "w1".to_string(),
                version: 1,
                fields: BTreeMap::from([(
                    "currentTurn".to_string(),
                    JsonValue::Object(BTreeMap::from([(
                        "messageId".to_string(),
                        JsonValue::String("m_live".to_string()),
                    )])),
                )]),
            },
        );
        store.seed(
            "agents",
            wefton_state_ports::store::StoredRecord {
                id: "w2".to_string(),
                version: 1,
                fields: BTreeMap::new(),
            },
        );
        let row = wefton_state_ports::store::StoredRecord {
            id: "m1".to_string(),
            version: 1,
            fields: BTreeMap::from([
                (
                    "task_id".to_string(),
                    JsonValue::String("task1".to_string()),
                ),
                (
                    "type".to_string(),
                    JsonValue::String("REVIEW_REQUEST".to_string()),
                ),
                ("body".to_string(), JsonValue::Object(BTreeMap::new())),
            ]),
        };
        let record = MessageRecord {
            envelope: Envelope {
                schema_version: "1".to_string(),
                message_id: "m1".to_string(),
                project_id: "p".to_string(),
                from: "lead".to_string(),
                to: "w2".to_string(),
                message_type: MessageType::ReviewRequest,
                body: BTreeMap::new(),
                idempotency_key: "k".to_string(),
                task_id: Some("task1".to_string()),
                thread_id: None,
                correlation_id: None,
                priority: MessagePriority::Normal,
                response_required: false,
                context_policy: None,
            },
            id: "m1".to_string(),
            seq: 1,
            delivery_state: DeliveryState::Failed,
            queued_at: std::time::SystemTime::UNIX_EPOCH,
            outcome: None,
        };
        let (sentence, command) =
            retry_way_on(&store, "p", &row, &record, "human:a").expect("a way on");
        assert!(
            command.contains("review assign task1 --reviewer w2"),
            "an idle reviewer re-drives, even while the worker is busy: {sentence} / {command}"
        );
    }
}
