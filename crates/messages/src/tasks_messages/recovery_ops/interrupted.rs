use super::*;

/// Returns one unaddressed message to QUEUED after a crashed runner.
/// Only work that never reached a runtime is requeued: a settled receipt, a
/// production stage binding or a journal-staged reply marks the message
/// addressed and fails closed, and terminal messages are never revived. One
/// project transaction carries the state change and its audit line; a version
/// conflict retries once from a fresh snapshot.
pub fn requeue_unaddressed(
    settlement: &RecoverySettlement,
    message_id: &str,
    run_id: &str,
    actor: &str,
) -> Result<crate::msg_send::MessageRecord, wefton_foundation::core_error::WeftonError> {
    requeue(settlement, message_id, run_id, actor, false)
}

fn requeue(
    settlement: &RecoverySettlement,
    message_id: &str,
    run_id: &str,
    actor: &str,
    require_route_owner: bool,
) -> Result<crate::msg_send::MessageRecord, WeftonError> {
    use wefton_contracts::proto_vocab::DeliveryState;
    use wefton_task_rules::msg_state::transition_delivery;
    if message_id.trim().is_empty() {
        return Err(recovery_error(
            ErrorCode::InvalidInput,
            "message id is required",
            "需要訊息編號",
            "message_id_required",
            &[],
        ));
    }
    if actor.trim().is_empty() {
        return Err(recovery_error(
            ErrorCode::InvalidInput,
            "actor is required",
            "需要操作者",
            "actor_required",
            &[("message_id", JsonValue::String(message_id.to_string()))],
        ));
    }
    let addressed = || {
        recovery_error(
            ErrorCode::Conflict,
            "message is already handled and cannot be requeued",
            "訊息已處理，不可重新排入佇列",
            "message_already_addressed",
            &[("message_id", JsonValue::String(message_id.to_string()))],
        )
    };
    let project_id = message_project(settlement, message_id)?;
    let scoped = settlement._state.project_store(&project_id)?;
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(scoped, &project_id)?;
    for _ in 0..2 {
        let current = message_row(scoped, message_id)?;
        let record = crate::msg_send::message_from_record(&current)?;
        if require_route_owner && has_other_route_owner(&current, run_id) {
            return Err(recovery_error(
                ErrorCode::Conflict,
                "the message is routed to another run",
                "訊息已路由至另一個執行程序",
                "message_route_owner_changed",
                &[("message_id", JsonValue::String(message_id.to_string()))],
            ));
        }
        if !requeue_actor_permitted(actor, &record.envelope.from) {
            return Err(recovery_error(
                ErrorCode::Forbidden,
                "only the sender, a human operator or recovery may requeue",
                "只有傳送者、人類操作者或復原程序可以重新排入佇列",
                "requeue_actor_forbidden",
                &[("message_id", JsonValue::String(message_id.to_string()))],
            ));
        }
        crate::msg_send::check_assignment(scoped, &current, &record.envelope.to)?;
        if settled_receipt_for(scoped, message_id)? {
            return Err(addressed());
        }
        if !unsettled_stage_for(scoped, message_id)?.is_empty() {
            return Err(addressed());
        }
        if !journal_staged_for(settlement, &project_id, message_id)?.is_empty() {
            return Err(recovery_error(
                ErrorCode::Conflict,
                "message has a staged reply; commit it instead of requeueing",
                "訊息已有暫存回覆，請提交而非重新排入佇列",
                "message_has_staged_reply",
                &[("message_id", JsonValue::String(message_id.to_string()))],
            ));
        }
        if record.delivery_state == DeliveryState::Queued {
            return Ok(record);
        }
        let now = settlement._failures._clock.now();
        let mut fields = current.fields.clone();
        match record.delivery_state {
            DeliveryState::Routed => {
                // The launch that routed the message died before any runtime
                // saw it: same narrow reset as route release, plus an audit.
                fields.insert("delivery_state".into(), JsonValue::String("QUEUED".into()));
                fields.remove("routed_at");
                let at = crate::msg_send::message_time::format_time(now).ok_or_else(|| {
                    recovery_error(
                        ErrorCode::InvalidInput,
                        "clock time is out of range",
                        "時鐘時間超出範圍",
                        "clock_out_of_range",
                        &[],
                    )
                })?;
                fields.insert("queued_at".into(), JsonValue::String(at));
                fields.insert("outcome".into(), JsonValue::String("requeued".into()));
            }
            DeliveryState::Injected => {
                let JsonValue::Object(next) = transition_delivery(
                    &JsonValue::Object(fields),
                    DeliveryState::Queued,
                    Some("requeued"),
                    now,
                )?
                else {
                    return Err(recovery_error(
                        ErrorCode::IntegrityFailure,
                        "message transition is unreadable",
                        "訊息轉換無法讀取",
                        "message_transition_invalid",
                        &[("message_id", JsonValue::String(message_id.to_string()))],
                    ));
                };
                fields = next;
            }
            DeliveryState::Failed => {
                fields.insert("delivery_state".into(), JsonValue::String("QUEUED".into()));
                let at = crate::msg_send::message_time::format_time(now).ok_or_else(|| {
                    recovery_error(
                        ErrorCode::InvalidInput,
                        "clock time is out of range",
                        "時鐘時間超出範圍",
                        "clock_out_of_range",
                        &[],
                    )
                })?;
                fields.insert("queued_at".into(), JsonValue::String(at));
                fields.insert("outcome".into(), JsonValue::String("requeued".into()));
                if let Some(row) = wefton_feature_ports::request::load(scoped, message_id)? {
                    // Reconciliation is not a manual retry. Leave a wait or
                    // stop to the clock or an explicit message retry.
                    if matches!(
                        row.state,
                        wefton_contracts::request::State::Waits
                            | wefton_contracts::request::State::Held
                            | wefton_contracts::request::State::Stopped
                    ) {
                        return Ok(record);
                    }
                } else {
                    crate::msg_failures::clear_retry_failures(&settlement._failures, message_id)?;
                }
            }
            DeliveryState::Acknowledged | DeliveryState::Expired | DeliveryState::Withdrawn => {
                return Err(addressed());
            }
            DeliveryState::Queued => {
                return Ok(record);
            }
        }
        let mut updated = current.clone();
        fields.remove(super::recovery_settlement::ROUTE_RUN_ID);
        updated.fields = fields;
        let obligation = requeue_obligation(message_id, run_id, &project_id, current.version)?;
        let mut changes = Vec::new();
        if let Some(request) = wefton_feature_ports::request::load(scoped, message_id)? {
            use wefton_contracts::request::{Event, State};
            // Only an interrupted owner reports a lost turn. An explicit
            // return of unaddressed work releases the reservation even
            // when the caller had already injected the message.
            let event = if require_route_owner
                && request.state == State::Runs
                && record.delivery_state == DeliveryState::Injected
            {
                Event::Broken("turn_process_gone".into())
            } else {
                Event::Released
            };
            let request = crate::request::commit_with_worktree(
                scoped,
                settlement._state.root_store(),
                &lock,
                &current,
                event,
                wefton_state_ports::stall_zero_results::epoch_ms(now),
                &mut changes,
            )?;
            if request.state != State::Queued && changes.is_empty() {
                return Ok(record);
            }
        }
        if !changes
            .iter()
            .any(|c| matches!(c,AuditedChange::Replace{collection,..} if collection=="messages"))
        {
            changes.push(AuditedChange::Replace {
                collection: "messages".into(),
                record: updated,
            });
        }
        match scoped.commit_audited_at_head(&changes, &[obligation]) {
            Ok(_) => {
                // The commit above made runner-visible work again; the
                // store reports it once behind the store port.
                let row = message_row(scoped, message_id)?;
                return crate::msg_send::message_from_record(&row);
            }
            Err(error) if error.code == ErrorCode::Conflict => {
                let fresh = message_row(scoped, message_id)?;
                let record = crate::msg_send::message_from_record(&fresh)?;
                if record.delivery_state == DeliveryState::Queued {
                    return Ok(record);
                }
                continue;
            }
            Err(error) => return Err(error),
        }
    }
    Err(recovery_error(
        ErrorCode::Conflict,
        "message requeue contention",
        "訊息重新排入佇列發生競爭",
        "requeue_contention",
        &[("message_id", JsonValue::String(message_id.to_string()))],
    ))
}

/// An in-flight route can be recovered only by the run that took it.
pub fn has_other_route_owner(message: &StoredRecord, run_id: &str) -> bool {
    message
        .fields
        .get(super::recovery_settlement::ROUTE_RUN_ID)
        .is_some_and(|owner| !matches!(owner, JsonValue::String(id) if id == run_id))
}

/// What happened to the message of a turn whose process ended without
/// settling it (a runner killed mid-turn, a turn process that died).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterruptedMessage {
    /// No reply was recorded: the message is back in QUEUED for a new turn.
    Requeued,
    /// A vendor ended the turn early and the request is waiting to retry.
    EarlyEnd,
    /// The turn's reply was recorded: the message settles as that reply.
    Settled,
    /// The message was not in flight (queued, terminal or gone): unchanged.
    Untouched,
    /// Another run took the message and still owns its delivery.
    OtherOwner,
}

/// Converges the message of an interrupted turn. A message the turn took
/// (`ROUTED` or `INJECTED`) whose reply is already recorded (a settled
/// receipt, a production stage or a journal-staged reply) settles as that
/// reply; one with no recorded reply returns to QUEUED through
/// the route requeue, so the work is never stranded and never settled
/// twice. Any other message is left as it is.
pub fn recover_interrupted_message(
    settlement: &RecoverySettlement,
    message_id: &str,
    run_id: &str,
    actor: &str,
) -> Result<InterruptedMessage, WeftonError> {
    use wefton_contracts::proto_vocab::DeliveryState;
    let project_id = match message_project(settlement, message_id) {
        Ok(project_id) => project_id,
        Err(error) if error.code == ErrorCode::NotFound => {
            return Ok(InterruptedMessage::Untouched);
        }
        Err(error) => return Err(error),
    };
    let scoped = settlement._state.project_store(&project_id)?;
    let row = message_row(scoped, message_id)?;
    // Only a message a turn took is in flight; anything else is left as is.
    if !matches!(
        row.fields.get("delivery_state"),
        Some(JsonValue::String(state)) if state == "ROUTED" || state == "INJECTED"
    ) {
        return Ok(InterruptedMessage::Untouched);
    }
    let record = crate::msg_send::message_from_record(&row)?;
    if !matches!(
        record.delivery_state,
        DeliveryState::Routed | DeliveryState::Injected
    ) {
        return Ok(InterruptedMessage::Untouched);
    }
    if has_other_route_owner(&row, run_id) {
        return Ok(InterruptedMessage::OtherOwner);
    }
    // Every recorded reply goes through the one door, which retries a
    // failing settle and tells the leader. The first failure stops this
    // round; the running row brings the next one back. A reply the
    // interrupted turn kept before dying is settled as it stands: no new
    // turn starts for work that already has its answer. A door call that
    // succeeds settles the round even when no receipt row is readable:
    // the claim is the proof, the receipts are detail.
    let mut failure: Option<WeftonError> = None;
    let mut door_settled = false;
    let mut stages = unsettled_stage_for(scoped, message_id)?;
    stages.sort_by(|a, b| a.id.cmp(&b.id));
    for stage in &stages {
        if failure.is_some() || settled_receipt_for(scoped, message_id)? {
            break;
        }
        let reply = reply_settlement_from_stage(stage)?;
        match settle_production_stage(settlement, &reply) {
            Ok(_) => door_settled = true,
            Err(error) => failure = Some(error),
        }
    }
    let mut staged = journal_staged_for(settlement, &project_id, message_id)?;
    staged.sort_by(|a, b| a.request_id.cmp(&b.request_id));
    for reply in &staged {
        if failure.is_some() || settled_receipt_for(scoped, message_id)? {
            break;
        }
        match commit_staged_reply(settlement, reply) {
            Ok(_) => door_settled = true,
            Err(error) => failure = Some(error),
        }
    }
    let (intents, early_follow_up_pending) = pending_replies_for(scoped, &project_id, message_id)?;
    if failure.is_none()
        && !settled_receipt_for(scoped, message_id)?
        && let Some(newest) = intents.last()
    {
        match settle_kept_reply(settlement, message_id, newest) {
            Ok(_) => door_settled = true,
            Err(error) => failure = Some(error),
        }
    }
    if !door_settled && !settled_receipt_for(scoped, message_id)? {
        // A recorded reply lies here but could not be settled: the message
        // stays in recovery (the running row brings the round back) and is
        // never requeued as new work.
        if let Some(error) = failure {
            return Err(error);
        }
        if early_follow_up_pending {
            return Err(recovery_error(
                ErrorCode::Conflict,
                "The stopped turn still has follow-up to apply",
                "已結束的回合仍有待處理的後續工作",
                "turn_follow_up_pending",
                &[],
            ));
        }
        requeue(settlement, message_id, run_id, actor, true)?;
        return Ok(InterruptedMessage::Requeued);
    }
    // The receipt is durable first. A crash here replays just the acknowledgement.
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(scoped, &project_id)?;
    let now = settlement._failures._clock.now();
    let mut changes = Vec::new();
    crate::request::commit_request(
        scoped,
        &lock,
        &row,
        wefton_contracts::request::Event::Answered,
        wefton_state_ports::stall_zero_results::epoch_ms(now),
        &mut changes,
    )?;
    changes.push(super::recovery_settlement::acknowledge_recovered(
        row,
        record.delivery_state,
        now,
    )?);
    scoped.commit_batch(&changes)?;
    lock.release()?;
    Ok(InterruptedMessage::Settled)
}
