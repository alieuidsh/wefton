use super::*;

pub(super) fn settled_receipt_for(
    store: &dyn StorePort,
    message_id: &str,
) -> Result<bool, WeftonError> {
    // One keyed read, never a scan: the door writes this row in the same
    // commit as the settlement, while the receipts grow one per turn.
    Ok(store
        .get(
            super::recovery_settlement::SETTLED_REQUEST_COLLECTION,
            message_id,
        )?
        .is_some())
}

/// Walk the settlement history to the end before answering: until the
/// index is whole no reader says "nothing open", so no recorded reply is
/// lost and no turn runs twice. The walk runs once for old rows; rows
/// staged after it carry their own open row in the same commit. A read
/// or write that fails while walking is an error, never a guess from
/// the old scan, except on a store that refuses writes (a dry-run
/// preview), where the caller falls back to the bounded scan.
fn ensure_reply_stage_index(store: &dyn StorePort) -> Result<(), WeftonError> {
    use wefton_state_ports::store::open_index;
    open_index::ensure_whole(
        store,
        open_index::KIND_REPLY_STAGE,
        "reply-settlements",
        |page| {
            let items: Vec<(
                &str,
                &str,
                &str,
                std::collections::BTreeMap<String, JsonValue>,
            )> = page
                .iter()
                .filter(|row| !matches!(row.fields.get("settled"), Some(JsonValue::Bool(true))))
                .filter_map(|row| match row.fields.get("message_id") {
                    Some(JsonValue::String(message)) => Some((
                        open_index::KIND_REPLY_STAGE,
                        message.as_str(),
                        row.id.as_str(),
                        std::collections::BTreeMap::from([
                            ("messageId".into(), JsonValue::String(message.clone())),
                            ("stageId".into(), JsonValue::String(row.id.clone())),
                        ]),
                    )),
                    _ => None,
                })
                .collect();
            open_index::ensure_member_rows(store, &items)
        },
    )
}

/// The bounded scan from before the open index, for stores that
/// refuse writes (a dry-run preview): it needs no write. Every other
/// walk failure stays an error, never a guess from this scan.
fn legacy_unsettled_stage_for(
    store: &dyn StorePort,
    message_id: &str,
) -> Result<Vec<StoredRecord>, WeftonError> {
    super::route_owner::bounded(
        store,
        "reply-settlements",
        &|record| {
            matches!(record.fields.get("message_id"), Some(JsonValue::String(id)) if id == message_id)
                && !matches!(record.fields.get("settled"), Some(JsonValue::Bool(true)))
        },
        1024,
    )
}

pub(super) fn unsettled_stage_for(
    store: &dyn StorePort,
    message_id: &str,
) -> Result<Vec<StoredRecord>, WeftonError> {
    use wefton_state_ports::store::open_index;
    if let Err(error) = ensure_reply_stage_index(store) {
        if open_index::is_read_only_refusal(&error) {
            return legacy_unsettled_stage_for(store, message_id);
        }
        return Err(error);
    }
    // This message's open rows only: the settlements grow one row per
    // settled turn, so scanning them breaks at the cap and recovery
    // stops past it. Rows of other messages are never read.
    let open = open_index::page_open_for(
        store,
        open_index::KIND_REPLY_STAGE,
        message_id,
        open_index::OPEN_MATCHES,
    )?;
    let ids: std::collections::HashSet<&str> = open
        .iter()
        .filter_map(|row| match row.fields.get("stageId") {
            Some(JsonValue::String(id)) if !id.is_empty() => Some(id.as_str()),
            _ => None,
        })
        .collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let stages = store.list_ids("reply-settlements", &ids)?;
    let mut out = Vec::with_capacity(stages.len());
    for stage in stages {
        if matches!(stage.fields.get("settled"), Some(JsonValue::Bool(true))) {
            // Settled after its open row was left behind: heal it.
            open_index::heal_open_by_id(
                store,
                &open_index::open_id(open_index::KIND_REPLY_STAGE, message_id, &stage.id),
            );
            continue;
        }
        // An unreadable id is not evidence that the stage moved. Keep
        // its open row so every retry sees the damage and refuses replay.
        if !matches!(stage.fields.get("message_id"), Some(JsonValue::String(id)) if !id.trim().is_empty())
        {
            out.push(stage);
            continue;
        }
        if !matches!(stage.fields.get("message_id"), Some(JsonValue::String(id)) if id == message_id)
        {
            open_index::heal_open_by_id(
                store,
                &open_index::open_id(open_index::KIND_REPLY_STAGE, message_id, &stage.id),
            );
            continue;
        }
        out.push(stage);
    }
    // Open rows whose stage is missing are skipped, never healed: the
    // stage may still be coming (its open row is written first), and a
    // read that deletes it would lose staged work. Only present rows
    // heal, above.
    Ok(out)
}

pub(super) fn journal_staged_for(
    settlement: &RecoverySettlement,
    project_id: &str,
    message_id: &str,
) -> Result<Vec<crate::tasks_messages::recovery_journal::StagedReply>, WeftonError> {
    let journal = settlement.journal_for(project_id)?;
    let pending: Vec<_> =
        crate::tasks_messages::recovery_journal::staged_for_work(&journal, message_id)?
            .into_iter()
            .filter(|staged| !staged.finalized)
            .collect();
    for staged in &pending {
        reply_settlement_of(staged).map_err(|_| unreadable_stage(&staged.request_id))?;
    }
    Ok(pending)
}

/// Rebuilds the auditable [`ReplySettlement`] for a journal-staged reply.
/// `turn_id` reuses the journal request id and `runtime_session_id` the run id;
/// both are opaque correlation keys, never invented content.
pub(super) fn reply_settlement_of(
    staged: &crate::tasks_messages::recovery_journal::StagedReply,
) -> Result<ReplySettlement, WeftonError> {
    use wefton_feature_ports::messages::reply_settlement_audit;
    let agent_id = agent_id_of(&staged.reply.from).ok_or_else(|| {
        recovery_error(
            ErrorCode::InvalidInput,
            "staged reply sender is missing",
            "缺少暫存回覆的傳送者",
            "staged_reply_sender_missing",
            &[("request_id", JsonValue::String(staged.request_id.clone()))],
        )
    })?;
    let reply = reply_text_of(&staged.reply.body).ok_or_else(|| {
        recovery_error(
            ErrorCode::IntegrityFailure,
            "staged reply text is unreadable",
            "暫存回覆文字無法讀取",
            "staged_reply_text_missing",
            &[("request_id", JsonValue::String(staged.request_id.clone()))],
        )
    })?;
    let addressed = vec![staged.reply.message_id.clone()];
    let audit = reply_settlement_audit(
        &staged.reply.project_id,
        &agent_id,
        &staged.reply.message_id,
        &staged.run_id,
        &staged.request_id,
        &addressed,
    )?;
    let settlement = ReplySettlement {
        project_id: staged.reply.project_id.clone(),
        agent_id,
        message_id: staged.reply.message_id.clone(),
        turn_id: staged.request_id.clone(),
        runtime_session_id: staged.run_id.clone(),
        reply,
        // The journal does not state the kind of the text: a row without
        // the mark counts as early, so the rebuilt settlement says so.
        early: true,
        addressed_message_ids: addressed,
        audit,
    };
    settlement.validate()?;
    Ok(settlement)
}

fn unreadable_stage(id: &str) -> WeftonError {
    recovery_error(
        ErrorCode::IntegrityFailure,
        "reply stage row is unreadable",
        "回覆暫存列無法讀取",
        "reply_stage_unreadable",
        &[("stage_id", JsonValue::String(id.into()))],
    )
}

/// Rebuilds the auditable [`ReplySettlement`] for a production stage row so a
/// restart can settle the exact bytes the turn staged, without re-executing it.
pub(super) fn reply_settlement_from_stage(
    row: &StoredRecord,
) -> Result<ReplySettlement, WeftonError> {
    use wefton_feature_ports::messages::reply_settlement_audit;
    let unreadable = || unreadable_stage(&row.id);
    let field = |key: &str| text_of(row.fields.get(key)).ok_or_else(unreadable);
    let project_id = field("project_id")?;
    let agent_id = field("agent_id")?;
    let message_id = field("message_id")?;
    if message_id.trim().is_empty() {
        return Err(unreadable());
    }
    let turn_id = field("turn_id")?;
    let runtime_session_id = field("session_id")?;
    let reply = field("reply")?;
    let addressed = match row.fields.get("addressed_message_ids") {
        Some(JsonValue::Array(ids)) => ids
            .iter()
            .map(|id| text_of(Some(id)).ok_or_else(unreadable))
            .collect::<Result<Vec<String>, WeftonError>>()?,
        _ => return Err(unreadable()),
    };
    let audit = reply_settlement_audit(
        &project_id,
        &agent_id,
        &message_id,
        &runtime_session_id,
        &turn_id,
        &addressed,
    )
    .map_err(|_| unreadable())?;
    let settlement = ReplySettlement {
        project_id,
        agent_id,
        message_id,
        turn_id,
        runtime_session_id,
        reply,
        // The stage row carries the mark: a row without it counts as early.
        early: row.fields.get("early") != Some(&JsonValue::Bool(false)),
        addressed_message_ids: addressed,
        audit,
    };
    settlement.validate().map_err(|_| unreadable())?;
    Ok(settlement)
}

pub(super) fn settle_production_stage(
    settlement: &RecoverySettlement,
    reply: &ReplySettlement,
) -> Result<DoorOutcome, WeftonError> {
    let scoped = settlement.scoped(&reply.project_id)?;
    // Recovery acknowledges after all journal stages have also been finalized.
    Ok(scoped
        .settle_door(
            reply,
            None,
            RecoveryBatch::default(),
            false,
            DoorSource::ProductionStage,
            None,
        )?
        .outcome)
}
