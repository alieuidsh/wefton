use super::*;

/// Settles one task or message after a restart: every staged reply for its
/// messages is committed once (journal rows and production stage rows alike),
/// receipts already on record are left alone, and messages that never reached
/// a runtime go back to QUEUED. A message a runtime already saw but that has
/// no staged reply and no receipt stays held instead of being requeued
/// blindly; settling it is a human decision, not a restart side effect.
pub(crate) fn settle_task(
    settlement: &RecoverySettlement,
    task_id: &str,
) -> Result<SettlementResult, WeftonError> {
    use wefton_contracts::proto_vocab::DeliveryState;
    if task_id.trim().is_empty() {
        return Err(recovery_error(
            ErrorCode::InvalidInput,
            "task id is required",
            "需要工作編號",
            "task_id_required",
            &[],
        ));
    }
    let candidates = task_messages(settlement, task_id)?;
    if candidates.is_empty() {
        return Err(recovery_error(
            ErrorCode::NotFound,
            "task or message not found",
            "找不到工作或訊息",
            "task_message_not_found",
            &[("task_id", JsonValue::String(task_id.to_string()))],
        ));
    }
    for (project, candidate) in candidates.iter() {
        let store = settlement._state.project_store(project)?;
        if settled_receipt_for(store, &candidate.id)? {
            continue;
        }
        let mut settled = false;
        for stage in unsettled_stage_for(store, &candidate.id)? {
            let reply = reply_settlement_from_stage(&stage)?;
            // Settled by this call or by another path: either way the
            // message is settled and must not be requeued below.
            let _ = settle_production_stage(settlement, &reply)?;
            settled = true;
        }
        for staged in journal_staged_for(settlement, project, &candidate.id)? {
            commit_staged_reply(settlement, &staged)?;
            settled = true;
        }
        if settled {
            continue;
        }
        let record = crate::msg_send::message_from_record(candidate)?;
        match record.delivery_state {
            DeliveryState::Queued
            | DeliveryState::Acknowledged
            | DeliveryState::Expired
            | DeliveryState::Withdrawn => {}
            DeliveryState::Routed | DeliveryState::Failed => {
                requeue_unaddressed(settlement, &candidate.id, task_id, "recovery:settle")?;
            }
            DeliveryState::Injected => {
                return Err(recovery_error(
                    ErrorCode::Unsupported,
                    "message effect is uncertain and stays held",
                    "訊息效果未定，維持保留",
                    "message_held_uncertain_effect",
                    &[("message_id", JsonValue::String(candidate.id.clone()))],
                ));
            }
        }
    }
    Ok(SettlementResult)
}

/// Flushes the journal for one bound project, or merges the per-project flush
/// results when the request names no scope project. The merge keeps the
/// weakest status and unions committed revisions with pending operations, so
/// a replayed restart sees the same converged flush.
pub(crate) fn flush_journal(
    settlement: &RecoverySettlement,
    request: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
) -> Result<
    wefton_contracts::platform_recovery_records::RecoveryFlushResult,
    wefton_foundation::core_error::WeftonError,
> {
    if let Some(project) = request.scope.project_id.as_deref() {
        let journal = settlement.journal_for(project)?;
        return crate::tasks_messages::recovery_journal::flush_journal(&journal, request);
    }
    let mut merged: Option<wefton_contracts::platform_recovery_records::RecoveryFlushResult> = None;
    for journal in settlement.bound_journals()? {
        let next = crate::tasks_messages::recovery_journal::flush_journal(&journal, request)?;
        merged = Some(match merged {
            None => next,
            Some(mut current) => {
                use wefton_contracts::platform_recovery_records::RecoveryFlushStatus;
                current.status = match (&current.status, &next.status) {
                    (RecoveryFlushStatus::Durable, RecoveryFlushStatus::Durable) => {
                        RecoveryFlushStatus::Durable
                    }
                    (RecoveryFlushStatus::Pending, RecoveryFlushStatus::Pending) => {
                        RecoveryFlushStatus::Pending
                    }
                    _ => RecoveryFlushStatus::Partial,
                };
                current.committed_revisions.extend(next.committed_revisions);
                current
                    .pending_operation_ids
                    .extend(next.pending_operation_ids);
                current
            }
        });
    }
    match merged {
        Some(result) => Ok(result),
        None => Err(recovery_error(
            ErrorCode::InvalidInput,
            "no project store is visible",
            "沒有可見的專案儲存",
            "flush_no_project_visible",
            &[],
        )),
    }
}

pub(crate) fn project_evidence(
    store: &dyn StorePort,
    project: &str,
    work: &str,
    epoch: u64,
) -> Result<wefton_contracts::platform_recovery_records::RecoveryItem, WeftonError> {
    use super::recovery_journal::{decode_dispatch, decode_staged, journal_format};
    use wefton_contracts::platform_recovery_records::EffectEvidence;
    let rows = route_owner::bounded(
        store,
        "tasks_messages_recovery",
        &|row| recovery_journal::addresses(row, work),
        1024,
    )?;
    let mut item = held_item(
        work,
        &format!("message:{work}"),
        "unknown_work",
        EffectEvidence::Unknown,
        None,
    );
    let mut stage = None;
    for row in &rows {
        if !matches!(journal_format(row), 1 | 2) {
            item.reason_code = "recovery_journal_format_unknown".into();
            return Ok(item);
        }
        if u64_of(row.fields.get("owner_epoch")) != Some(epoch) {
            item.reason_code = "recovery_owner_stale".into();
            return Ok(item);
        }
        match text_of(row.fields.get("kind")).as_deref() {
            Some("dispatch_intent") if item.attempt_ref.is_none() => {
                let Ok(intent) = decode_dispatch(row) else {
                    item.reason_code = "recovery_evidence_missing".into();
                    return Ok(item);
                };
                item.attempt_ref = Some(intent.attempt_id);
                item.effect_evidence = intent.effect;
                item.reason_code = match text_of(row.fields.get("send_state")).as_deref() {
                    _ if journal_format(row) == 1
                        && item.effect_evidence == EffectEvidence::Unknown =>
                    {
                        "recovery_evidence_missing"
                    }
                    Some("intent") if item.effect_evidence == EffectEvidence::NotSent => "intent",
                    Some("sending") => "sending",
                    Some("accepted") => "accepted",
                    Some("settled") => "settled",
                    None => "recovery_evidence_missing",
                    _ => "recovery_effect_uncertain",
                }
                .into();
            }
            Some("staged_reply") if stage.is_none() => {
                let Ok(saved) = decode_staged(row) else {
                    item.reason_code = "recovery_evidence_missing".into();
                    return Ok(item);
                };
                if saved.reply.message_id != work || saved.reply.project_id != project {
                    item.reason_code = "recovery_identity_foreign".into();
                    return Ok(item);
                }
                if !saved.finalized {
                    if reply_settlement_of(&saved).is_err() {
                        item.reason_code = "recovery_evidence_missing".into();
                        return Ok(item);
                    }
                    stage = Some(saved.request_id);
                }
            }
            _ => {
                item.reason_code = "recovery_evidence_missing".into();
                return Ok(item);
            }
        }
    }
    if settled_receipt_for(store, work)? {
        item.reason_code = "receipt".into();
        item.effect_evidence = EffectEvidence::Settled;
        return Ok(item);
    }
    for row in unsettled_stage_for(store, work)? {
        let Ok(reply) = reply_settlement_from_stage(&row) else {
            item.reason_code = "recovery_evidence_missing".into();
            return Ok(item);
        };
        if reply.project_id != project || reply.message_id != work || stage.is_some() {
            item.reason_code = "recovery_evidence_missing".into();
            return Ok(item);
        }
        stage = Some(reply.turn_id);
    }
    if let Some(request) = stage {
        item.reason_code = "staged".into();
        item.checkpoint_ref = Some(request);
    }
    Ok(item)
}
