use super::*;

/// A turn-intent row holding the complete reply of a dead turn: the session
/// host keeps the answer before anything is done with it ("intent first"), so
/// a crash between the keep and the staging still leaves the exact bytes.
/// Field names mirror the sessions-owned writer; recovery only reads.
pub(super) struct KeptReply {
    project_id: String,
    agent_id: String,
    pub(super) turn_id: String,
    session_id: String,
    pub(super) reply: String,
    at_ms: u64,
    addressed: Vec<String>,
}

/// Every complete kept reply for `message_id`, oldest first. Rows that miss
/// an identity field, hold no answer, or name another project are not replies
/// and are left for the sweeper, never settled here.
pub(super) fn pending_replies_for(
    store: &dyn StorePort,
    project_id: &str,
    message_id: &str,
) -> Result<(Vec<KeptReply>, bool), WeftonError> {
    let rows = open_intent_rows_for(store, message_id)?;
    let mut out = Vec::new();
    let mut early_follow_up_pending = false;
    for row in rows {
        let field = |key: &str| text_of(row.fields.get(key));
        if field("projectId").as_deref() != Some(project_id) {
            continue;
        }
        // The same decoder as everywhere else (`TurnText::from_stored`):
        // a row without the mark counts as early, never as a complete reply.
        if row.fields.get("early") != Some(&JsonValue::Bool(false)) {
            early_follow_up_pending |= row.fields.get("followedUp") != Some(&JsonValue::Bool(true));
            continue;
        }
        let answered = !matches!(row.fields.get("unanswered"), Some(JsonValue::String(left)) if !left.trim().is_empty());
        let role_ok = matches!(row.fields.get("role"), Some(JsonValue::String(role)) if matches!(role.as_str(), "worker" | "researcher" | "reviewer"));
        let (Some(project), Some(agent), Some(turn), Some(session), Some(reply)) = (
            field("projectId"),
            field("agentId"),
            field("turnId"),
            field("sessionId"),
            field("reply"),
        ) else {
            continue;
        };
        if !(row.fields.contains_key("end") || role_ok && answered) {
            continue;
        }
        let addressed = match row.fields.get("addressed") {
            Some(JsonValue::Array(ids)) => ids.iter().filter_map(|id| text_of(Some(id))).collect(),
            _ => vec![message_id.to_owned()],
        };
        out.push(KeptReply {
            project_id: project,
            agent_id: agent,
            turn_id: turn,
            session_id: session,
            reply,
            at_ms: u64_of(row.fields.get("atMs")).unwrap_or(0),
            addressed,
        });
    }
    out.sort_by_key(|kept| kept.at_ms);
    Ok((out, early_follow_up_pending))
}

/// Rebuilds the auditable [`ReplySettlement`] for a kept reply so a restart
/// settles the exact bytes the turn kept, without re-executing it. The turn
/// and session ids are the kept ones, never invented.
fn reply_settlement_from_intent(
    message_id: &str,
    kept: &KeptReply,
    reply: String,
) -> Result<ReplySettlement, WeftonError> {
    use wefton_feature_ports::messages::reply_settlement_audit;
    let addressed = kept.addressed.clone();
    let audit = reply_settlement_audit(
        &kept.project_id,
        &kept.agent_id,
        message_id,
        &kept.session_id,
        &kept.turn_id,
        &addressed,
    )?;
    let settlement = ReplySettlement {
        project_id: kept.project_id.clone(),
        agent_id: kept.agent_id.clone(),
        message_id: message_id.to_string(),
        turn_id: kept.turn_id.clone(),
        runtime_session_id: kept.session_id.clone(),
        reply,
        // Only final rows reach here: `pending_replies_for` leaves every
        // early or unmarked row for the session host's follow-up.
        early: false,
        addressed_message_ids: addressed,
        audit,
    };
    settlement.validate()?;
    Ok(settlement)
}

pub(super) fn prepare_kept_reply(
    settlement: &RecoverySettlement,
    message_id: &str,
    kept: &KeptReply,
) -> Result<ReplySettlement, WeftonError> {
    use wefton_feature_ports::messages::{MAX_SETTLEMENT_REPLY_BYTES, bound_settlement_reply};
    let display = if kept.reply.len() <= MAX_SETTLEMENT_REPLY_BYTES {
        kept.reply.clone()
    } else {
        let store = settlement._state.project_store(&kept.project_id)?;
        let task = store.get("messages", message_id)?.and_then(|row| {
            text_of(row.fields.get("task_id")).or_else(|| match row.fields.get("body") {
                Some(JsonValue::Object(body)) => {
                    text_of(body.get("taskId").or_else(|| body.get("task_id")))
                }
                _ => None,
            })
        });
        let reply_id =
            wefton_feature_ports::messages::settled_reply_id(&kept.session_id, &kept.turn_id);
        let saved = crate::reply_evidence::save_with_reply_id(
            settlement._state.as_ref(),
            crate::reply_evidence::Source {
                project: &kept.project_id,
                turn: &kept.turn_id,
                agent: &kept.agent_id,
                message: message_id,
                task: task.as_deref(),
                at: settlement._failures._clock.now(),
            },
            &kept.reply,
            &reply_id,
        );
        match saved {
            Ok(saved) => bound_settlement_reply(&kept.reply, Some(&saved), None),
            Err(reason)
                if reason == wefton_feature_ports::messages::reply_evidence::BUSY
                    || crate::reply_evidence::write_refused(reason) =>
            {
                // Keep the complete intent for a later recovery attempt.
                return Err(recovery_error(
                    ErrorCode::IoError,
                    "Saved reply publication is pending",
                    "已保留的回覆尚待發佈",
                    reason,
                    &[],
                ));
            }
            Err(reason) => bound_settlement_reply(&kept.reply, None, Some(reason)),
        }
    };
    reply_settlement_from_intent(message_id, kept, display)
}

pub(super) fn settle_kept_reply(
    settlement: &RecoverySettlement,
    message_id: &str,
    kept: &KeptReply,
) -> Result<DoorOutcome, WeftonError> {
    let reply = prepare_kept_reply(settlement, message_id, kept)?;
    // The replay settles from the stage row, so each door try stages the
    // kept bytes first; staging the same turn twice is idempotent. The
    // kept reply itself is never touched.
    let scoped = settlement.scoped(&reply.project_id)?;
    Ok(scoped
        .settle_door(
            &reply,
            None,
            RecoveryBatch::default(),
            false,
            DoorSource::KeptReply,
            Some(&kept.reply),
        )?
        .outcome)
}
