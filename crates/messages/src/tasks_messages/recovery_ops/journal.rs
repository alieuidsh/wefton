use super::*;

/// Commits one staged reply through the one door: [`DoorOutcome::Settled`]
/// when this call settled it, [`DoorOutcome::AlreadySettled`] when another
/// path settled the message first.
pub fn commit_staged_reply(
    settlement: &RecoverySettlement,
    reply: &super::recovery_journal::StagedReply,
) -> Result<DoorOutcome, WeftonError> {
    commit_journal(settlement, reply, RecoveryBatch::default())
}

fn commit_journal(
    settlement: &RecoverySettlement,
    reply: &super::recovery_journal::StagedReply,
    mut batch: RecoveryBatch,
) -> Result<DoorOutcome, WeftonError> {
    if reply.request_id.is_empty() {
        return Err(recovery_error(
            ErrorCode::InvalidInput,
            "staged reply request id is required",
            "需要暫存回覆的請求編號",
            "staged_reply_request_required",
            &[],
        ));
    }
    let staged = reply_settlement_of(reply)?;
    let store = settlement._state.project_store(&staged.project_id)?;
    let id = super::recovery_journal::staged_id(&reply.request_id);
    let mut row = store
        .get("tasks_messages_recovery", &id)?
        .ok_or_else(missing_stage)?;
    let saved = super::recovery_journal::decode_staged(&row)?;
    if saved.reply != reply.reply
        || saved.run_id != reply.run_id
        || saved.owner_epoch != reply.owner_epoch
    {
        return Err(missing_stage());
    }
    if settled_receipt_for(store, &staged.message_id)? {
        return Ok(DoorOutcome::AlreadySettled);
    }
    if saved.finalized {
        return Err(missing_stage());
    }
    row.fields
        .insert("staged_finalized".into(), JsonValue::Bool(true));
    batch.changes.push(AuditedChange::Replace {
        collection: "tasks-messages-recovery".into(),
        record: row,
    });
    batch.journal_stage = true;
    Ok(settlement
        .settle_door(&staged, None, batch, false, DoorSource::JournalStage, None)?
        .outcome)
}

pub(super) fn missing_stage() -> WeftonError {
    recovery_error(
        ErrorCode::Conflict,
        "Staged reply changed or missing.",
        "暫存回覆已變更或遺失。",
        "recovery_evidence_missing",
        &[],
    )
}

pub fn recovery_audit(
    action: &str,
    key_id: &str,
    project: &str,
    mut data: std::collections::BTreeMap<String, JsonValue>,
) -> Result<AuditObligation, WeftonError> {
    let key = format!(
        "audit.obligation/{}",
        format!("{action}:{key_id}")
            .as_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    data.insert("outboxKey".into(), JsonValue::String(key.clone()));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        "system:recovery",
        action,
        &JsonValue::Object([("projectId".into(), JsonValue::String(project.into()))].into()),
        &JsonValue::Null,
        &JsonValue::Object(data),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    Ok(AuditObligation {
        key,
        after_seq: 0,
        event,
    })
}

pub fn recovery_fence(
    identity: &wefton_contracts::platform_tree_records::WorkIdentity,
) -> AuditedChange {
    AuditedChange::Fence {
        scope_collection: "recovery-work-scope".into(),
        scope_id: format!(
            "{}/{}/{}",
            identity.project_id, identity.agent_id, identity.run_id
        ),
        claim_collection: "recovery-dispatch-claims".into(),
        identity: identity.clone(),
    }
}

pub fn settle_recovery(
    settlement: &RecoverySettlement,
    identity: &wefton_contracts::platform_tree_records::WorkIdentity,
    message: &str,
    request: &str,
    recovery_id: &str,
) -> Result<SettlementResult, WeftonError> {
    let project = &identity.project_id;
    let store = settlement._state.project_store(project)?;
    if !identity.request_message_ids.iter().any(|v| v == message) || request.is_empty() {
        return Err(missing_stage());
    }
    let journal_id = super::recovery_journal::staged_id(request);
    let journal = store.get("tasks_messages_recovery", &journal_id)?;
    let production_id = format!(
        "{}:{}{}",
        identity.session_id.len(),
        identity.session_id,
        request
    );
    let row = match journal {
        Some(row) => row,
        None => store
            .get("reply-settlements", &production_id)?
            .ok_or_else(missing_stage)?,
    };
    let fields = std::collections::BTreeMap::from([
        ("work".into(), JsonValue::String(message.into())),
        ("message".into(), JsonValue::String(message.into())),
        ("requestId".into(), JsonValue::String(request.into())),
        ("recoveryId".into(), JsonValue::String(recovery_id.into())),
        ("action".into(), JsonValue::String("settle".into())),
        (
            "reason".into(),
            JsonValue::String("finalization:staged".into()),
        ),
        (
            "epoch".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                identity.owner_epoch,
            )),
        ),
        (
            "revision".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                row.version.saturating_add(1),
            )),
        ),
        ("evidenceRef".into(), JsonValue::String(row.id.clone())),
    ]);
    let batch = RecoveryBatch {
        obligations: ["recovery.decision", "recovery.settlement"]
            .into_iter()
            .map(|action| recovery_audit(action, message, project, fields.clone()))
            .collect::<Result<_, _>>()?,
        changes: vec![
            recovery_fence(identity),
            AuditedChange::Insert {
                collection: "recovery-decisions".into(),
                record: InsertRecord {
                    id: message.into(),
                    fields,
                },
            },
        ],
        journal_stage: false,
    };
    if row.id == journal_id {
        let staged = super::recovery_journal::decode_staged(&row)?;
        if staged.reply.project_id != *project
            || staged.reply.message_id != message
            || staged.owner_epoch != identity.owner_epoch
            || staged.run_id != identity.run_id
            || agent_id_of(&staged.reply.from).as_ref() != Some(&identity.agent_id)
            || staged.request_id != request
        {
            return Err(missing_stage());
        }
        commit_journal(settlement, &staged, batch)?;
        Ok(SettlementResult)
    } else {
        let reply = reply_settlement_from_stage(&row)?;
        if reply.project_id != *project
            || reply.message_id != message
            || reply.runtime_session_id != identity.session_id
            || reply.turn_id != request
            || reply.agent_id != identity.agent_id
        {
            return Err(missing_stage());
        }
        settlement.settle_door(
            &reply,
            None,
            batch,
            false,
            DoorSource::ProductionStage,
            None,
        )?;
        Ok(SettlementResult)
    }
}
