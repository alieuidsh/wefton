//! Crash-recovery effects for staged replies and unaddressed messages.
//!
//! This module holds the recovery policy that converges a crashed runner to
//! exactly one visible result per message: [`replay_permitted`] decides
//! whether re-execution is safe, [`commit_staged_reply`] commits one staged
//! reply exactly once, the route requeue returns unaddressed work to
//! `QUEUED`, [`reconcile_work`] applies the owner fence and classifies every
//! work id, and [`settle_task`] settles one task through the same machinery.

use super::recovery_settlement::{DoorOutcome, DoorSource, RecoveryBatch, RecoverySettlement};
use wefton_feature_ports::messages::{ReplySettlement, SettlementResult};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, InsertRecord, StorePort, StoredRecord,
};

/// Decides whether recovery may re-execute the work for an effect described by
/// journal evidence, without ever replaying blindly:
/// - `NotSent`: nothing reached the remote side, so running is safe.
/// - `Accepted`: safe only with cited evidence that the remote side exercised
///   idempotency for this attempt (`exercised`); a carried key alone is never
///   proof the remote honors it (spec-work-recovery I12).
/// - `Unknown`: never replay; the effect must be reconciled by a human first.
/// - `Settled`: nothing left to do, so no replay is permitted either.
pub fn replay_permitted(
    effect: wefton_contracts::platform_recovery_records::EffectEvidence,
    exercised_remote_idempotency: bool,
) -> bool {
    use wefton_contracts::platform_recovery_records::EffectEvidence;
    match effect {
        EffectEvidence::NotSent => true,
        EffectEvidence::Accepted => exercised_remote_idempotency,
        EffectEvidence::Unknown | EffectEvidence::Settled => false,
    }
}

fn recovery_error(
    code: ErrorCode,
    message_en: &str,
    message_zh: &str,
    reason: &str,
    extra: &[(&str, JsonValue)],
) -> WeftonError {
    let mut details = std::collections::BTreeMap::from([(
        "reason".to_string(),
        JsonValue::String(reason.to_string()),
    )]);
    for (key, value) in extra {
        details.insert((*key).to_string(), value.clone());
    }
    wefton_foundation::core_error::wefton_error(
        code,
        &format!("{message_en} ({message_zh})"),
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

fn text_of(value: Option<&JsonValue>) -> Option<String> {
    match value {
        Some(JsonValue::String(text)) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

pub(super) fn u64_of(value: Option<&JsonValue>) -> Option<u64> {
    match value {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(value))) => {
            Some(*value)
        }
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(value)))
            if *value >= 0 =>
        {
            Some(*value as u64)
        }
        _ => None,
    }
}

/// Bare worker id for a journal envelope sender such as `agent:worker-1`.
/// Recovery never invents an identity: an empty sender fails closed.
fn agent_id_of(from: &str) -> Option<String> {
    let bare = from
        .strip_prefix("agent:")
        .or_else(|| from.strip_prefix("human:"))
        .unwrap_or(from);
    if bare.trim().is_empty() {
        None
    } else {
        Some(bare.to_string())
    }
}

/// The reply text staged inside a journal envelope body. Recovery never
/// invents reply bytes: a staged envelope without `reply`/`text` fails closed.
fn reply_text_of(body: &std::collections::BTreeMap<String, JsonValue>) -> Option<String> {
    text_of(body.get("reply")).or_else(|| text_of(body.get("text")))
}

/// A recovery runner acts under the fence, but it is neither the sender nor a
/// human operator, so it carries its own auditable `recovery:` identity.
fn requeue_actor_permitted(actor: &str, sender: &str) -> bool {
    if actor.trim().is_empty() {
        return false;
    }
    if let Some(name) = actor.strip_prefix("human:") {
        return !name.trim().is_empty();
    }
    if let Some(run) = actor.strip_prefix("recovery:") {
        return !run.trim().is_empty();
    }
    actor == format!("agent:{sender}")
}

fn message_task_matches(record: &StoredRecord, task_id: &str) -> bool {
    if record.id == *task_id {
        return true;
    }
    if matches!(record.fields.get("task_id"), Some(JsonValue::String(id)) if id == task_id) {
        return true;
    }
    match record.fields.get("body") {
        Some(JsonValue::Object(body)) => {
            matches!(body.get("taskId"), Some(JsonValue::String(id)) if id == task_id)
                || matches!(body.get("task_id"), Some(JsonValue::String(id)) if id == task_id)
        }
        _ => false,
    }
}

fn not_found_message(message_id: &str) -> WeftonError {
    recovery_error(
        ErrorCode::NotFound,
        "message not found",
        "找不到訊息",
        "message_not_found",
        &[("message_id", JsonValue::String(message_id.to_string()))],
    )
}

fn message_row(store: &dyn StorePort, message_id: &str) -> Result<StoredRecord, WeftonError> {
    store
        .get("messages", message_id)?
        .ok_or_else(|| not_found_message(message_id))
}

/// Resolves the project owning a message id. A scoped settlement reads its
/// visible store directly; a global settlement resolves through the project
/// index, because message rows live in project scope.
fn message_project(
    settlement: &RecoverySettlement,
    message_id: &str,
) -> Result<String, WeftonError> {
    match settlement._state.store().get("messages", message_id) {
        Ok(Some(row)) => Ok(crate::msg_send::message_from_record(&row)?
            .envelope
            .project_id),
        Ok(None) => Err(not_found_message(message_id)),
        Err(scope_error) => {
            match crate::project_scope::project_of(
                settlement._state.as_ref(),
                "messages",
                message_id,
            ) {
                Ok(project) => Ok(project),
                Err(not_found) if not_found.code == ErrorCode::NotFound => Err(not_found),
                Err(_) => Err(scope_error),
            }
        }
    }
}

/// Every message matching a task: the row itself plus rows bound to the task
/// through `task_id`/`body.taskId`, each paired with its owning project.
/// Works from a global or a project-scoped settlement.
fn task_messages(
    settlement: &RecoverySettlement,
    task_id: &str,
) -> Result<Vec<(String, StoredRecord)>, WeftonError> {
    let mut out: Vec<(String, StoredRecord)> = Vec::new();
    let mut push = |project: String, row: StoredRecord| {
        if !out
            .iter()
            .any(|(known_project, known)| known_project == &project && known.id == row.id)
        {
            out.push((project, row));
        }
    };
    match message_project(settlement, task_id) {
        Ok(project) => {
            let store = settlement._state.project_store(&project)?;
            if let Some(row) = store.get("messages", task_id)? {
                push(project, row);
            }
        }
        Err(error) if error.code == ErrorCode::NotFound => {}
        Err(error) => return Err(error),
    }
    let projects: Vec<String> = settlement
        ._state
        .store()
        .list("projects", &|_| true)
        .map(|rows| rows.iter().map(|row| row.id.clone()).collect())
        .unwrap_or_default();
    if projects.is_empty() {
        for row in settlement
            ._state
            .store()
            .list("messages", &|record| message_task_matches(record, task_id))?
        {
            let project = crate::msg_send::message_from_record(&row)?
                .envelope
                .project_id;
            push(project, row);
        }
    } else {
        for project in projects {
            let store = settlement._state.project_store(&project)?;
            for row in store.list("messages", &|record| message_task_matches(record, task_id))? {
                push(project.clone(), row);
            }
        }
    }
    Ok(out)
}

fn settled_receipt_for(store: &dyn StorePort, message_id: &str) -> Result<bool, WeftonError> {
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

fn unsettled_stage_for(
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

fn journal_staged_for(
    settlement: &RecoverySettlement,
    project_id: &str,
    message_id: &str,
) -> Result<Vec<crate::tasks_messages::recovery_journal::StagedReply>, WeftonError> {
    let journal = settlement.journal_for(project_id)?;
    Ok(
        crate::tasks_messages::recovery_journal::staged_for_work(&journal, message_id)?
            .into_iter()
            .filter(|staged| !staged.finalized)
            .collect(),
    )
}

/// Rebuilds the auditable [`ReplySettlement`] for a journal-staged reply.
/// `turn_id` reuses the journal request id and `runtime_session_id` the run id;
/// both are opaque correlation keys, never invented content.
fn reply_settlement_of(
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

/// Rebuilds the auditable [`ReplySettlement`] for a production stage row so a
/// restart can settle the exact bytes the turn staged, without re-executing it.
fn reply_settlement_from_stage(row: &StoredRecord) -> Result<ReplySettlement, WeftonError> {
    use wefton_feature_ports::messages::reply_settlement_audit;
    let field = |key: &str| {
        text_of(row.fields.get(key)).ok_or_else(|| {
            recovery_error(
                ErrorCode::IntegrityFailure,
                "reply stage row is unreadable",
                "回覆暫存列無法讀取",
                "reply_stage_unreadable",
                &[("stage_id", JsonValue::String(row.id.clone()))],
            )
        })
    };
    let project_id = field("project_id")?;
    let agent_id = field("agent_id")?;
    let message_id = field("message_id")?;
    let turn_id = field("turn_id")?;
    let runtime_session_id = field("session_id")?;
    let reply = field("reply")?;
    let addressed = match row.fields.get("addressed_message_ids") {
        Some(JsonValue::Array(ids)) => ids
            .iter()
            .map(|id| {
                text_of(Some(id)).ok_or_else(|| {
                    recovery_error(
                        ErrorCode::IntegrityFailure,
                        "reply stage row is unreadable",
                        "回覆暫存列無法讀取",
                        "reply_stage_unreadable",
                        &[("stage_id", JsonValue::String(row.id.clone()))],
                    )
                })
            })
            .collect::<Result<Vec<String>, WeftonError>>()?,
        _ => {
            return Err(recovery_error(
                ErrorCode::IntegrityFailure,
                "reply stage row is unreadable",
                "回覆暫存列無法讀取",
                "reply_stage_unreadable",
                &[("stage_id", JsonValue::String(row.id.clone()))],
            ));
        }
    };
    let audit = reply_settlement_audit(
        &project_id,
        &agent_id,
        &message_id,
        &runtime_session_id,
        &turn_id,
        &addressed,
    )?;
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
    settlement.validate()?;
    Ok(settlement)
}

fn settle_production_stage(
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

/// A turn-intent row holding the complete reply of a dead turn: the session
/// host keeps the answer before anything is done with it ("intent first"), so
/// a crash between the keep and the staging still leaves the exact bytes.
/// Field names mirror the sessions-owned writer; recovery only reads.
struct KeptReply {
    project_id: String,
    agent_id: String,
    turn_id: String,
    session_id: String,
    reply: String,
    at_ms: u64,
    addressed: Vec<String>,
}

/// Walk the kept rows to the end before answering: until the index is
/// whole no reader says "nothing open", so no kept reply is lost. The
/// walk runs once for old rows; rows kept after it carry their own open
/// row in the same commit. A read or write that fails while walking is
/// an error, never a guess from the old scan, except on a store that
/// refuses writes (a dry-run preview), where the caller falls back to
/// the bounded scan.
fn ensure_turn_intent_index(store: &dyn StorePort) -> Result<(), WeftonError> {
    use wefton_state_ports::store::open_index;
    open_index::ensure_whole(
        store,
        open_index::KIND_TURN_INTENT,
        "turn-intents",
        |page| {
            let items: Vec<(
                &str,
                &str,
                &str,
                std::collections::BTreeMap<String, JsonValue>,
            )> = page
                .iter()
                .filter_map(|row| match row.fields.get("messageId") {
                    Some(JsonValue::String(message)) => Some((
                        open_index::KIND_TURN_INTENT,
                        message.as_str(),
                        row.id.as_str(),
                        std::collections::BTreeMap::from([
                            ("messageId".into(), JsonValue::String(message.clone())),
                            ("turnId".into(), JsonValue::String(row.id.clone())),
                        ]),
                    )),
                    _ => None,
                })
                .collect();
            open_index::ensure_member_rows(store, &items)
        },
    )
}

/// Every kept intent row named for one message: its open rows page out
/// by id order, so rows of other messages are never read. Heals dangling
/// open rows. Shared by recovery and the start-failure draft, so both
/// wait for the same whole walk.
/// The bounded scan from before the open index, for stores that
/// refuse writes (a dry-run preview): it needs no write. Every other
/// walk failure stays an error, never a guess from this scan.
fn legacy_open_intent_rows_for(
    store: &dyn StorePort,
    message_id: &str,
) -> Result<Vec<StoredRecord>, WeftonError> {
    super::route_owner::bounded(
        store,
        "turn-intents",
        &|record| matches!(record.fields.get("messageId"), Some(JsonValue::String(id)) if id == message_id),
        1024,
    )
}

pub(super) fn open_intent_rows_for(
    store: &dyn StorePort,
    message_id: &str,
) -> Result<Vec<StoredRecord>, WeftonError> {
    use wefton_state_ports::store::open_index;
    if let Err(error) = ensure_turn_intent_index(store) {
        if open_index::is_read_only_refusal(&error) {
            return legacy_open_intent_rows_for(store, message_id);
        }
        return Err(error);
    }
    let open = open_index::page_open_for(
        store,
        open_index::KIND_TURN_INTENT,
        message_id,
        open_index::OPEN_MATCHES,
    )?;
    let ids: std::collections::HashSet<&str> = open
        .iter()
        .filter_map(|row| match row.fields.get("turnId") {
            Some(JsonValue::String(id)) if !id.is_empty() => Some(id.as_str()),
            _ => None,
        })
        .collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = store.list_ids("turn-intents", &ids)?;
    // Open rows whose intent is missing are skipped, never healed: the
    // intent may still be coming (its open row is written first), and a
    // read that deletes it would lose kept work.
    Ok(rows
        .into_iter()
        .filter(|row| {
            let ours = matches!(row.fields.get("messageId"), Some(JsonValue::String(id)) if id == message_id);
            if !ours {
                open_index::heal_open_by_id(
                    store,
                    &open_index::open_id(open_index::KIND_TURN_INTENT, message_id, &row.id),
                );
            }
            ours
        })
        .collect())
}

/// Every complete kept reply for `message_id`, oldest first. Rows that miss
/// an identity field, hold no answer, or name another project are not replies
/// and are left for the sweeper, never settled here.
fn pending_replies_for(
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

fn prepare_kept_reply(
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

fn settle_kept_reply(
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

fn missing_stage() -> WeftonError {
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

pub(super) fn requeue_obligation(
    message_id: &str,
    run_id: &str,
    project_id: &str,
    version: u64,
) -> Result<AuditObligation, WeftonError> {
    use wefton_state_ports::audit::sanitize_audit_event;
    let event_id = format!("message.requeued:{message_id}:{version}");
    let key = format!(
        "audit.obligation/{}",
        event_id
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let scope = JsonValue::String(format!("project:{project_id}"));
    let data = JsonValue::Object(std::collections::BTreeMap::from([
        ("outboxKey".into(), JsonValue::String(key.clone())),
        (
            "messageId".into(),
            JsonValue::String(message_id.to_string()),
        ),
        ("runId".into(), JsonValue::String(run_id.to_string())),
        (
            "previousState".into(),
            JsonValue::String("requeue".to_string()),
        ),
    ]));
    let event = sanitize_audit_event(
        "recovery:reconcile",
        "message.requeued",
        &scope,
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    Ok(AuditObligation {
        key,
        after_seq: 0,
        event,
    })
}

pub(super) fn route_obligation(
    action: &str,
    message_id: &str,
    run_id: &str,
    project_id: &str,
    version: u64,
    extra: &[(&str, String)],
) -> Result<AuditObligation, WeftonError> {
    use wefton_state_ports::audit::sanitize_audit_event;
    let event_id = format!("{action}:{message_id}:{version}");
    let key = format!(
        "audit.obligation/{}",
        event_id
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let scope = JsonValue::String(format!("project:{project_id}"));
    let mut fields = std::collections::BTreeMap::from([
        ("outboxKey".into(), JsonValue::String(key.clone())),
        (
            "messageId".into(),
            JsonValue::String(message_id.to_string()),
        ),
        ("runId".into(), JsonValue::String(run_id.to_string())),
    ]);
    for (name, value) in extra {
        fields.insert((*name).into(), JsonValue::String(value.clone()));
    }
    let event = sanitize_audit_event(
        "recovery:reconcile",
        action,
        &scope,
        &JsonValue::Null,
        &JsonValue::Object(fields),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    Ok(AuditObligation {
        key,
        after_seq: 0,
        event,
    })
}

pub(super) fn uncertain_obligation(
    message_id: &str,
    run_id: &str,
    project_id: &str,
    version: u64,
    attempt: &str,
    send_state: &str,
) -> Result<AuditObligation, WeftonError> {
    route_obligation(
        "message.uncertain",
        message_id,
        run_id,
        project_id,
        version,
        &[
            ("attemptId", attempt.to_string()),
            ("sendState", send_state.to_string()),
        ],
    )
}

pub(super) fn proof_obligation(
    message_id: &str,
    run_id: &str,
    project_id: &str,
    version: u64,
    kind: &str,
    reference: &str,
) -> Result<AuditObligation, WeftonError> {
    route_obligation(
        "message.proof_settled",
        message_id,
        run_id,
        project_id,
        version,
        &[
            ("proofKind", kind.to_string()),
            ("proofRef", reference.to_string()),
        ],
    )
}

/// Only evidence from this delivery can settle a managed route.
pub(super) fn recorded_route_reply(
    settlement: &RecoverySettlement,
    store: &dyn StorePort,
    project: &str,
    row: &StoredRecord,
    turn: &str,
) -> Result<Option<(ReplySettlement, Option<String>)>, WeftonError> {
    use super::route_owner::field;
    // Open rows only (a settled stage is proof, found one step later by
    // route_proof, not a reply to settle again).
    let stages = unsettled_stage_for(store, &row.id)?;
    if let Some(stage) = stages
        .iter()
        .find(|stage| field(stage, "turn_id") == Some(turn))
    {
        return Ok(Some((reply_settlement_from_stage(stage)?, None)));
    }
    let (kept, _) = pending_replies_for(store, project, &row.id)?;
    kept.into_iter()
        .rev()
        .find(|kept| kept.turn_id == turn)
        .map(|kept| {
            let reply = prepare_kept_reply(settlement, &row.id, &kept)?;
            Ok((reply, Some(kept.reply)))
        })
        .transpose()
}

pub(super) fn recover_legacy_route_reply(
    settlement: &RecoverySettlement,
    store: &dyn StorePort,
    project: &str,
    row: &StoredRecord,
) -> Result<bool, WeftonError> {
    use super::route_owner::field;
    if settled_receipt_for(store, &row.id)?
        || !unsettled_stage_for(store, &row.id)?.is_empty()
        || !journal_staged_for(settlement, project, &row.id)?.is_empty()
        || !pending_replies_for(store, project, &row.id)?.0.is_empty()
    {
        let run = super::route_owner::assigned_run(store, row)?;
        let id = field(row, super::recovery_settlement::ROUTE_RUN_ID)
            .or_else(|| run.as_ref().and_then(|run| field(run, "runId")))
            .unwrap_or_default();
        return recover_interrupted_message(settlement, &row.id, id, "recovery:runner")
            .map(|result| result == InterruptedMessage::Settled);
    }
    Ok(false)
}

/// What the dead turn's send reached: the attempt and the journal's send
/// state (`intent`, `sending`, `accepted`, ...), kept as evidence.
pub(super) struct RetiredAttempt {
    pub(super) attempt: String,
    pub(super) send_state: Option<String>,
}

/// Disarm the exact turn represented by the route. Every send state retires
/// the claim and settles the journal row, so the seat is free at once, and
/// the message runs anew by itself; the caller decides from the returned
/// send state (a death at `sending` or later marks the message) and from
/// the take count (past the limit the message ends as uncertain).
pub(super) fn retire_route_claim(
    store: &dyn StorePort,
    project: &str,
    message: &StoredRecord,
    run: &str,
    turn: &str,
    changes: &mut Vec<AuditedChange>,
) -> Result<Option<RetiredAttempt>, WeftonError> {
    use super::route_owner::{error, field};
    let agent = field(message, "to")
        .ok_or_else(|| error(ErrorCode::IntegrityFailure, "message_route_run_mismatch"))?;
    const SCOPES: &str = "recovery_work_scope";
    const CLAIMS: &str = "recovery_dispatch_claims";
    let Some(mut scope) = store.get(SCOPES, &format!("{project}/{agent}/{run}"))? else {
        return Ok(None);
    };
    let Some(attempt) = field(&scope, "activeAttemptId") else {
        return Ok(None);
    };
    let mut claim = store
        .get(CLAIMS, attempt)?
        .ok_or_else(|| error(ErrorCode::IntegrityFailure, "message_route_claim_missing"))?;
    if field(&claim, "turnId") != Some(turn) {
        return Ok(None);
    }
    if field(&claim, "projectId") != Some(project)
        || field(&claim, "runId") != Some(run)
        || field(&claim, "agentId") != Some(agent)
        || !matches!(claim.fields.get("requestMessageIds"), Some(JsonValue::Array(ids))
            if ids.contains(&JsonValue::String(message.id.clone())))
    {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "message_route_claim_changed",
        ));
    }
    let send_state = if let Some(mut journal) =
        store.get("tasks_messages_recovery", &format!("dispatch:{attempt}"))?
    {
        // The send state is kept as evidence; only the settled flag moves,
        // so no later recovery road replays or re-holds this attempt.
        let state = field(&journal, "send_state")
            .unwrap_or("unknown")
            .to_string();
        journal
            .fields
            .insert("settled".into(), JsonValue::Bool(true));
        changes.push(AuditedChange::Replace {
            collection: "tasks_messages_recovery".into(),
            record: journal,
        });
        Some(state)
    } else {
        None
    };
    let retired = RetiredAttempt {
        attempt: attempt.to_string(),
        send_state,
    };
    claim
        .fields
        .insert("status".into(), JsonValue::String("retired".into()));
    scope.fields.remove("claimIntent");
    scope
        .fields
        .insert("activeAttemptId".into(), JsonValue::Null);
    changes.extend([
        AuditedChange::Replace {
            collection: CLAIMS.into(),
            record: claim,
        },
        AuditedChange::Replace {
            collection: SCOPES.into(),
            record: scope,
        },
    ]);
    Ok(Some(retired))
}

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

#[allow(clippy::too_many_arguments)]
fn reconcile_item(
    work: &str,
    lifecycle: &str,
    reason: &str,
    disposition: Option<wefton_contracts::platform_recovery_records::RecoveryDisposition>,
    effect: wefton_contracts::platform_recovery_records::EffectEvidence,
    checkpoint: Option<String>,
    attempt: Option<String>,
    idempotency: Option<String>,
    human: Option<String>,
) -> wefton_contracts::platform_recovery_records::RecoveryItem {
    use wefton_contracts::platform_recovery_records::RecoveryItem;
    RecoveryItem {
        work_identity_ref: work.to_string(),
        disposition,
        lifecycle_state_ref: lifecycle.to_string(),
        reason_code: reason.to_string(),
        checkpoint_ref: checkpoint,
        attempt_ref: attempt,
        effect_evidence: effect,
        idempotency_evidence_ref: idempotency,
        safe_retry_after: None,
        human_action_key: human,
    }
}

fn held_item(
    work: &str,
    lifecycle: &str,
    reason: &str,
    effect: wefton_contracts::platform_recovery_records::EffectEvidence,
    attempt: Option<String>,
) -> wefton_contracts::platform_recovery_records::RecoveryItem {
    reconcile_item(
        work,
        lifecycle,
        reason,
        None,
        effect,
        None,
        attempt,
        None,
        Some("recovery.human.reconcile".to_string()),
    )
}

fn scope_owner_epoch(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    run: &str,
) -> Result<Option<u64>, WeftonError> {
    let key = format!("{project}/{agent}/{run}");
    let Some(record) = store.get("recovery_work_scope", &key)? else {
        return Ok(None);
    };
    u64_of(record.fields.get("ownerEpoch")).map_or_else(
        || {
            Err(recovery_error(
                ErrorCode::IntegrityFailure,
                "recovery scope record is invalid",
                "復原範圍記錄無效",
                "recovery_scope_record_invalid",
                &[("scope", JsonValue::String(key))],
            ))
        },
        |epoch| Ok(Some(epoch)),
    )
}

fn record_stale_epoch(
    settlement: &RecoverySettlement,
    project: &str,
    agent: &str,
    run: &str,
    scope_epoch: u64,
    stop_intent_revision: u64,
    work: &str,
) -> Result<(), WeftonError> {
    use wefton_state_ports::audit::sanitize_audit_event;
    let scope = format!("{project}/{agent}/{run}");
    let event_id = format!("recovery.stale_epoch:{scope}:{scope_epoch}:{stop_intent_revision}");
    let key = format!(
        "audit.obligation/{}",
        event_id
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let store = settlement._state.project_store(project)?;
    let reject_id = format!("stale-epoch:{scope}:{scope_epoch}:{stop_intent_revision}");
    let fields = std::collections::BTreeMap::from([
        ("scope".to_string(), JsonValue::String(scope.clone())),
        (
            "ownerEpoch".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                scope_epoch,
            )),
        ),
        (
            "stopIntentRevision".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                stop_intent_revision,
            )),
        ),
        ("work".to_string(), JsonValue::String(work.to_string())),
        (
            "step".to_string(),
            JsonValue::String("reconcile".to_string()),
        ),
    ]);
    let data = JsonValue::Object(std::collections::BTreeMap::from([
        ("outboxKey".into(), JsonValue::String(key.clone())),
        ("scope".into(), JsonValue::String(scope)),
        (
            "ownerEpoch".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                scope_epoch,
            )),
        ),
        ("work".into(), JsonValue::String(work.to_string())),
        ("step".into(), JsonValue::String("reconcile".to_string())),
    ]));
    let event = sanitize_audit_event(
        "recovery:reconcile",
        "recovery.stale_epoch",
        &JsonValue::String(format!("project:{project}")),
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    match store.commit_audited_at_head(
        &[AuditedChange::Insert {
            collection: "recovery-settlement-rejects".into(),
            record: InsertRecord {
                id: reject_id,
                fields,
            },
        }],
        &[AuditObligation {
            key,
            after_seq: 0,
            event,
        }],
    ) {
        // The reject row and its audit share one deterministic identity, so a
        // replayed restart conflicts on the same keys: one rejection, ever.
        // Any other failure fails closed so a lost rejection never passes.
        Ok(_) => Ok(()),
        Err(error) if error.code == ErrorCode::Conflict => Ok(()),
        Err(error) => Err(error),
    }
}

/// Checks one (project, agent, run) identity against the authoritative owner
/// fence: a scope row newer than this caller records one deduplicated
/// `stale_epoch` rejection and marks this owner stopped. A fence read error
/// breaks the fence closed (held), never open.
#[allow(clippy::too_many_arguments)]
fn check_owner_fence(
    settlement: &RecoverySettlement,
    project: &str,
    agent: &str,
    run_id: &str,
    owner_epoch: u64,
    stop_intent_revision: u64,
    work: &str,
    stale_scope: &mut Option<(String, String, String)>,
    fence_broken: &mut bool,
) -> Result<(), WeftonError> {
    let store = settlement._state.project_store(project)?;
    match scope_owner_epoch(store, project, agent, run_id) {
        Ok(Some(scope_epoch)) if scope_epoch > owner_epoch => {
            record_stale_epoch(
                settlement,
                project,
                agent,
                run_id,
                scope_epoch,
                stop_intent_revision,
                work,
            )?;
            *stale_scope = Some((project.to_string(), agent.to_string(), run_id.to_string()));
        }
        Ok(_) => {}
        Err(_) => {
            *fence_broken = true;
        }
    }
    Ok(())
}

fn stage_claim_run(
    store: &dyn StorePort,
    reply: &ReplySettlement,
) -> Result<Option<String>, WeftonError> {
    let claims = store.list("recovery_dispatch_claims", &|row| {
        matches!(row.fields.get("projectId"), Some(JsonValue::String(id)) if id == &reply.project_id)
            && matches!(row.fields.get("agentId"), Some(JsonValue::String(id)) if id == &reply.agent_id)
            && matches!(row.fields.get("requestMessageIds"), Some(JsonValue::Array(ids))
                if ids.iter().any(|id| matches!(id, JsonValue::String(id) if id == &reply.message_id)))
    })?;
    let mut run = None;
    for claim in claims {
        let claimed_run = text_of(claim.fields.get("runId")).filter(|id| !id.trim().is_empty());
        if claimed_run.is_none() || (run.is_some() && run != claimed_run) {
            return Err(missing_stage());
        }
        run = claimed_run;
    }
    Ok(run)
}

/// Reconciles each work id after a runner crash or restart, converging to
/// exactly one visible result per message under the existing owner fence:
/// the caller's `owner_epoch` loses to a newer scope epoch (one deduplicated
/// `stale_epoch` audit names the work and the step), a staged reply is
/// committed once, only unaddressed work is requeued, and an uncertain effect
/// without remote idempotency evidence stays held. Same-owner version
/// contention retries from a fresh snapshot inside each effect commit.
/// Owner-to-owner handoff across a crashed runner stays out of scope: a
/// different owner that never claimed the scope is not migrated here.
pub fn reconcile_work(
    settlement: &RecoverySettlement,
    work_ids: &[String],
    owner_epoch: u64,
    stop_intent_revision: u64,
) -> Result<
    Vec<wefton_contracts::platform_recovery_records::RecoveryItem>,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_contracts::platform_recovery_records::{EffectEvidence, RecoveryDisposition};
    let mut items = Vec::with_capacity(work_ids.len());
    for work in work_ids {
        if work.trim().is_empty() {
            return Err(recovery_error(
                ErrorCode::InvalidInput,
                "work id is required",
                "需要工作編號",
                "work_id_required",
                &[],
            ));
        }
        // Journal rows live in project scope, so every visible project is
        // bound in turn and the matches are merged.
        let mut intents = Vec::new();
        let mut staged = Vec::new();
        for journal in settlement.bound_journals()? {
            intents.extend(crate::tasks_messages::recovery_journal::dispatch_intents(
                &journal,
                std::slice::from_ref(work),
            )?);
            staged.extend(crate::tasks_messages::recovery_journal::staged_for_work(
                &journal, work,
            )?);
        }
        let pending: Vec<_> = staged.iter().filter(|row| !row.finalized).collect();
        let work_rows = task_messages(settlement, work)?;
        let attempt = intents.first().map(|intent| intent.attempt_id.clone());
        let intent_effect = intents.first().map(|intent| intent.effect.clone());

        // The owner fence: a scope row newer than this caller means an
        // authorized successor already owns the run, so this owner stops
        // entirely instead of partially committing. Every effect is checked
        // before any mutation. Journal rows carry the run identity and
        // production stages get it from the message's claim.
        let mut stale_scope: Option<(String, String, String)> = None;
        let mut fence_broken = false;
        for row in pending.iter() {
            let project = row.reply.project_id.clone();
            let Some(agent) = agent_id_of(&row.reply.from) else {
                continue;
            };
            check_owner_fence(
                settlement,
                &project,
                &agent,
                &row.run_id,
                owner_epoch,
                stop_intent_revision,
                work,
                &mut stale_scope,
                &mut fence_broken,
            )?;
        }
        // Resolve the messages this work touches before mutating anything, so
        // the production stages below are fence-checked first: an old owner
        // never settles a production-stage reply after a newer scope epoch
        // was recorded, even when no pending journal row exists for it.
        let mut known: Vec<(String, StoredRecord)> = work_rows.clone();
        for row in staged.iter() {
            if known
                .iter()
                .any(|(_, known)| known.id == row.reply.message_id)
            {
                continue;
            }
            for (project, found) in task_messages(settlement, &row.reply.message_id)? {
                if found.id == row.reply.message_id {
                    known.push((project, found));
                    break;
                }
            }
        }
        let mut production_stages = Vec::new();
        for (project, row) in known.iter() {
            let store = settlement._state.project_store(project)?;
            for stage in unsettled_stage_for(store, &row.id)? {
                let reply = reply_settlement_from_stage(&stage)?;
                if reply.project_id != *project {
                    fence_broken = true;
                    continue;
                }
                match stage_claim_run(store, &reply) {
                    Ok(Some(run)) => check_owner_fence(
                        settlement,
                        project,
                        &reply.agent_id,
                        &run,
                        owner_epoch,
                        stop_intent_revision,
                        work,
                        &mut stale_scope,
                        &mut fence_broken,
                    )?,
                    Ok(None) => {}
                    Err(_) => fence_broken = true,
                }
                production_stages.push(reply);
            }
        }
        if fence_broken {
            items.push(held_item(
                work,
                &format!("work:{work}"),
                "held:fence_unreadable",
                intent_effect.clone().unwrap_or(EffectEvidence::Unknown),
                attempt.clone(),
            ));
            continue;
        }
        if let Some((project, agent, run)) = stale_scope {
            items.push(reconcile_item(
                work,
                &format!("scope:{project}/{agent}/{run}"),
                "stale_epoch",
                None,
                intent_effect.clone().unwrap_or(EffectEvidence::Unknown),
                None,
                attempt.clone(),
                None,
                Some("recovery.human.retry".to_string()),
            ));
            continue;
        }
        let mut committed: Vec<String> = Vec::new();
        for row in pending.iter() {
            match commit_staged_reply(settlement, row)? {
                DoorOutcome::Settled(_) => committed.push(row.reply.message_id.clone()),
                // Settled by another path: the receipt check below sees it.
                DoorOutcome::AlreadySettled => {}
            }
        }
        for reply in production_stages {
            match settle_production_stage(settlement, &reply)? {
                DoorOutcome::Settled(_) => committed.push(reply.message_id),
                // Settled by another path: the receipt check below sees it.
                DoorOutcome::AlreadySettled => {}
            }
        }
        let mut receipted = false;
        for (project, row) in known.iter() {
            let store = settlement._state.project_store(project)?;
            if settled_receipt_for(store, &row.id)? {
                receipted = true;
            }
        }
        if !committed.is_empty() || receipted {
            committed.sort();
            committed.dedup();
            let first = committed.first().cloned().unwrap_or_else(|| work.clone());
            let checkpoint = if receipted && committed.is_empty() {
                known.first().map(|(_, row)| format!("messages:{}", row.id))
            } else {
                Some(format!("settled-replies:reply-for:{first}"))
            };
            items.push(reconcile_item(
                work,
                &format!("message:{first}"),
                "finalization:staged",
                Some(RecoveryDisposition::Resumed),
                EffectEvidence::Settled,
                checkpoint,
                attempt.clone(),
                None,
                None,
            ));
            continue;
        }
        if staged.iter().any(|row| row.finalized) {
            items.push(held_item(
                work,
                &format!("work:{work}"),
                "held:missing_receipt",
                intent_effect.clone().unwrap_or(EffectEvidence::Unknown),
                attempt.clone(),
            ));
            continue;
        }
        // No staged reply and no receipt: decide from the message row.
        let Some((_, primary)) = known.first().cloned() else {
            items.push(held_item(
                work,
                &format!("work:{work}"),
                "unknown_work",
                EffectEvidence::Unknown,
                attempt.clone(),
            ));
            continue;
        };
        let record = crate::msg_send::message_from_record(&primary)?;
        let lifecycle = format!("message:{}", primary.id);
        // A local idempotency key is not proof the remote endpoint exercised
        // idempotency: spec-work-recovery I12 replays an accepted effect only
        // with a cited exercised remote idempotency contract, and no such
        // evidence is recorded on this path. Fail closed, so an accepted
        // effect stays held; the key is still cited on requeued items but is
        // never substituted for proof.
        let exercised = false;
        let idempotency = exercised.then(|| record.envelope.idempotency_key.clone());
        match record.delivery_state {
            wefton_contracts::proto_vocab::DeliveryState::Queued => {
                items.push(reconcile_item(
                    work,
                    &lifecycle,
                    "queued",
                    Some(RecoveryDisposition::Resumed),
                    EffectEvidence::NotSent,
                    Some(format!("messages:{}", primary.id)),
                    attempt.clone(),
                    None,
                    None,
                ));
            }
            wefton_contracts::proto_vocab::DeliveryState::Acknowledged => {
                items.push(reconcile_item(
                    work,
                    &lifecycle,
                    "settled",
                    Some(RecoveryDisposition::Resumed),
                    EffectEvidence::Settled,
                    Some(format!("messages:{}", primary.id)),
                    attempt.clone(),
                    None,
                    None,
                ));
            }
            wefton_contracts::proto_vocab::DeliveryState::Expired
            | wefton_contracts::proto_vocab::DeliveryState::Withdrawn => {
                items.push(reconcile_item(
                    work,
                    &lifecycle,
                    "terminal",
                    Some(RecoveryDisposition::Resumed),
                    EffectEvidence::Settled,
                    Some(format!("messages:{}", primary.id)),
                    attempt.clone(),
                    None,
                    None,
                ));
            }
            state @ (wefton_contracts::proto_vocab::DeliveryState::Routed
            | wefton_contracts::proto_vocab::DeliveryState::Failed
            | wefton_contracts::proto_vocab::DeliveryState::Injected) => {
                let effect = intent_effect.clone().unwrap_or_else(|| {
                    if state == wefton_contracts::proto_vocab::DeliveryState::Injected {
                        EffectEvidence::Unknown
                    } else {
                        EffectEvidence::NotSent
                    }
                });
                if replay_permitted(effect.clone(), exercised) {
                    let run = intents
                        .first()
                        .map(|intent| intent.run_id.clone())
                        .unwrap_or_else(|| work.clone());
                    requeue_unaddressed(settlement, &primary.id, &run, "recovery:reconcile")?;
                    items.push(reconcile_item(
                        work,
                        &lifecycle,
                        "requeued",
                        Some(RecoveryDisposition::Restarted),
                        effect,
                        Some(format!("messages:{}", primary.id)),
                        attempt.clone(),
                        idempotency,
                        None,
                    ));
                } else {
                    items.push(held_item(
                        work,
                        &lifecycle,
                        "held:uncertain_effect",
                        effect,
                        attempt.clone(),
                    ));
                }
            }
        }
    }
    Ok(items)
}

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
    let matches = |r: &StoredRecord| matches!(r.fields.get("message_id"),Some(JsonValue::String(id)) if id==work);
    let rows = store.list("tasks_messages_recovery", &matches)?;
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
        let reply = reply_settlement_from_stage(&row)?;
        if reply.project_id != project || stage.is_some() {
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

#[cfg(test)]
mod open_index_tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    use wefton_state_ports::store::DurableCommit;

    /// In-memory store that refuses every whole-collection read of the
    /// settlement and intent history, like a project whose history
    /// passed every scan cap. Keyed reads and the open collection stay.
    struct NoScanStore {
        rows: Mutex<BTreeMap<(String, String), StoredRecord>>,
    }

    impl NoScanStore {
        fn refused() -> WeftonError {
            WeftonError {
                code: ErrorCode::LimitExceeded,
                message: "scan refused: history past its cap".into(),
                details: BTreeMap::new(),
            }
        }

        fn conflict(what: &str) -> WeftonError {
            WeftonError {
                code: ErrorCode::Conflict,
                message: what.into(),
                details: BTreeMap::new(),
            }
        }
    }

    impl StorePort for NoScanStore {
        fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            Ok(self
                .rows
                .lock()
                .unwrap()
                .get(&(collection.into(), id.into()))
                .cloned())
        }
        fn list(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            if matches!(collection, "reply-settlements" | "turn-intents") {
                return Err(Self::refused());
            }
            Ok(self
                .rows
                .lock()
                .unwrap()
                .iter()
                .filter(|((name, _), row)| name == collection && predicate(row))
                .map(|(_, row)| row.clone())
                .collect())
        }
        fn list_ids(
            &self,
            collection: &str,
            ids: &std::collections::HashSet<&str>,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            let rows = self.rows.lock().unwrap();
            Ok(ids
                .iter()
                .filter_map(|id| rows.get(&(collection.to_string(), id.to_string())).cloned())
                .collect())
        }
        fn list_page(
            &self,
            collection: &str,
            after: &str,
            limit: usize,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            // Pages the history without scanning it whole, like the real
            // store's keyset pages; only the page is cloned, so a full
            // walk over 100,000 rows stays fast.
            use std::ops::Bound;
            let start = (collection.to_string(), after.to_string());
            Ok(self
                .rows
                .lock()
                .unwrap()
                .range((Bound::Excluded(start), Bound::Unbounded))
                .take_while(|((name, _), _)| name == collection)
                .take(limit)
                .map(|(_, row)| row.clone())
                .collect())
        }
        fn insert(
            &self,
            collection: &str,
            record: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            let mut rows = self.rows.lock().unwrap();
            if rows.contains_key(&(collection.into(), record.id.clone())) {
                return Err(Self::conflict("duplicate"));
            }
            let row = StoredRecord {
                id: record.id.clone(),
                version: 1,
                fields: record.fields.clone(),
            };
            rows.insert((collection.into(), row.id.clone()), row.clone());
            Ok(DurableCommit { value: row })
        }
        fn update(
            &self,
            collection: &str,
            id: &str,
            expected: Option<u64>,
            mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            let mut rows = self.rows.lock().unwrap();
            let key = (collection.to_string(), id.to_string());
            let old = rows
                .get(&key)
                .cloned()
                .ok_or_else(|| Self::conflict("missing"))?;
            if expected.is_some_and(|version| version != old.version) {
                return Err(Self::conflict("stale"));
            }
            let mut next = old.clone();
            if let Some(replacement) = mutator(&mut next)? {
                next = replacement;
            }
            next.version = old.version + 1;
            rows.insert(key, next.clone());
            Ok(DurableCommit { value: next })
        }
        fn update_many(
            &self,
            _: &str,
            _: &[wefton_state_ports::store::VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            Err(Self::refused())
        }
        fn delete(
            &self,
            collection: &str,
            id: &str,
            expected: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            let mut rows = self.rows.lock().unwrap();
            let key = (collection.to_string(), id.to_string());
            match rows.get(&key) {
                Some(old) if expected.is_some_and(|version| version != old.version) => {
                    Err(Self::conflict("stale"))
                }
                Some(_) => {
                    rows.remove(&key);
                    Ok(DurableCommit { value: true })
                }
                None => Ok(DurableCommit { value: false }),
            }
        }
        fn prune(
            &self,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: bool,
        ) -> Result<Vec<String>, WeftonError> {
            Err(Self::refused())
        }
        fn archive_and_prune(
            &self,
            _: &str,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            Err(Self::refused())
        }
        fn commit_batch(
            &self,
            changes: &[AuditedChange],
        ) -> Result<DurableCommit<()>, WeftonError> {
            // Sequential over the live map, journaling the old value of
            // every touched key: a refused change rolls the touched keys
            // back, so the batch still lands whole or not at all, with no
            // whole-map copy per batch (that copy made the 100,001-row
            // walks take minutes).
            fn rollback(
                rows: &mut BTreeMap<(String, String), StoredRecord>,
                journal: &mut Vec<((String, String), Option<StoredRecord>)>,
            ) {
                for (key, old) in journal.drain(..).rev() {
                    match old {
                        Some(row) => {
                            rows.insert(key, row);
                        }
                        None => {
                            rows.remove(&key);
                        }
                    }
                }
            }
            let mut rows = self.rows.lock().unwrap();
            let mut journal: Vec<((String, String), Option<StoredRecord>)> = Vec::new();
            for change in changes {
                match change {
                    AuditedChange::Insert { collection, record } => {
                        let key = (collection.clone(), record.id.clone());
                        if rows.contains_key(&key) {
                            rollback(&mut rows, &mut journal);
                            return Err(Self::conflict("duplicate"));
                        }
                        journal.push((key.clone(), None));
                        rows.insert(
                            key,
                            StoredRecord {
                                id: record.id.clone(),
                                version: 1,
                                fields: record.fields.clone(),
                            },
                        );
                    }
                    AuditedChange::Replace { collection, record } => {
                        let key = (collection.clone(), record.id.clone());
                        match rows.get(&key) {
                            Some(previous) if previous.version == record.version => {
                                journal.push((key.clone(), Some(previous.clone())));
                                let mut updated = record.clone();
                                updated.version += 1;
                                rows.insert(key, updated);
                            }
                            Some(_) => {
                                rollback(&mut rows, &mut journal);
                                return Err(Self::conflict("stale"));
                            }
                            None => {
                                rollback(&mut rows, &mut journal);
                                return Err(Self::conflict("missing"));
                            }
                        }
                    }
                    AuditedChange::Delete { .. } => {
                        rollback(&mut rows, &mut journal);
                        return Err(Self::refused());
                    }
                    AuditedChange::Fence { .. } => {
                        rollback(&mut rows, &mut journal);
                        return Err(Self::refused());
                    }
                }
            }
            Ok(DurableCommit { value: () })
        }
        fn commit_audited(
            &self,
            _: &[AuditedChange],
            _: &[AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            Err(Self::refused())
        }
        fn acquire_file_lock(
            &self,
            _: &std::path::Path,
            _: &wefton_state_ports::store::LockOptions,
        ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
            Err(Self::refused())
        }
    }

    fn settled_stage(id: &str, message: &str) -> InsertRecord {
        InsertRecord {
            id: id.into(),
            fields: BTreeMap::from([
                ("message_id".into(), JsonValue::String(message.into())),
                ("settled".into(), JsonValue::Bool(true)),
            ]),
        }
    }

    fn open_stage(store: &NoScanStore, stage: &str, message: &str) {
        use wefton_state_ports::store::open_index;
        open_index::insert_if_absent(
            store,
            open_index::KIND_REPLY_STAGE,
            message,
            stage,
            BTreeMap::from([
                ("messageId".into(), JsonValue::String(message.into())),
                ("stageId".into(), JsonValue::String(stage.into())),
            ]),
        )
        .unwrap();
    }

    fn kept_intent(id: &str, message: &str) -> InsertRecord {
        InsertRecord {
            id: id.into(),
            fields: BTreeMap::from([
                ("projectId".into(), JsonValue::String("p1".into())),
                ("agentId".into(), JsonValue::String("a1".into())),
                ("role".into(), JsonValue::String("worker".into())),
                ("messageId".into(), JsonValue::String(message.into())),
                ("turnId".into(), JsonValue::String(id.into())),
                ("sessionId".into(), JsonValue::String("s1".into())),
                ("early".into(), JsonValue::Bool(false)),
                ("reply".into(), JsonValue::String("done".into())),
                ("unanswered".into(), JsonValue::String(String::new())),
                ("end".into(), JsonValue::String("{}".into())),
                (
                    "atMs".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(7)),
                ),
            ]),
        }
    }

    fn open_intent(store: &NoScanStore, turn: &str, message: &str) {
        use wefton_state_ports::store::open_index;
        open_index::insert_if_absent(
            store,
            open_index::KIND_TURN_INTENT,
            message,
            turn,
            BTreeMap::from([
                ("messageId".into(), JsonValue::String(message.into())),
                ("turnId".into(), JsonValue::String(turn.into())),
            ]),
        )
        .unwrap();
    }

    /// Past the old 100,000-row cap recovery still finds the unsettled
    /// stage of one message: 100,001 settled stages, and no scan is
    /// attempted. Red on main (`unsettled_stage_for` scans them).
    #[test]
    fn unsettled_stage_answers_past_100000_settled_rows() {
        let store = NoScanStore {
            rows: Mutex::new(BTreeMap::new()),
        };
        for index in 0..100_001 {
            store
                .insert(
                    "reply-settlements",
                    &settled_stage(&format!("stage-{index:06}"), &format!("old-{index}")),
                )
                .unwrap();
        }
        store
            .insert(
                "reply-settlements",
                &InsertRecord {
                    id: "stage-live".into(),
                    fields: BTreeMap::from([("message_id".into(), JsonValue::String("m1".into()))]),
                },
            )
            .unwrap();
        open_stage(&store, "stage-live", "m1");
        let stages = unsettled_stage_for(&store, "m1").unwrap();
        assert_eq!(stages.len(), 1);
        assert_eq!(stages[0].id, "stage-live");
        assert!(unsettled_stage_for(&store, "m-none").unwrap().is_empty());
    }

    /// Past the old 100,000-row cap recovery still finds the kept reply
    /// of one message: 100,001 kept rows of other messages, and no scan
    /// is attempted. Red on main (`pending_replies_for` scans them).
    #[test]
    fn pending_replies_answer_past_100000_intent_rows() {
        let store = NoScanStore {
            rows: Mutex::new(BTreeMap::new()),
        };
        for index in 0..100_001 {
            store
                .insert(
                    "turn-intents",
                    &kept_intent(&format!("turn-{index:06}"), &format!("old-{index}")),
                )
                .unwrap();
        }
        store
            .insert("turn-intents", &kept_intent("turn-live", "m1"))
            .unwrap();
        open_intent(&store, "turn-live", "m1");
        let (replies, early) = pending_replies_for(&store, "p1", "m1").unwrap();
        assert!(!early);
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].turn_id, "turn-live");
        assert_eq!(replies[0].reply, "done");
        let (none, _) = pending_replies_for(&store, "p1", "m-none").unwrap();
        assert!(none.is_empty());
    }

    /// An old unsettled stage without an open row is found after one
    /// bounded walk; a missing stage is skipped and left alone (its row
    /// may still be coming), while a settled one heals its open row.
    #[test]
    fn old_stage_is_walked_once_and_dangling_rows_heal() {
        use wefton_state_ports::store::open_index;
        let store = NoScanStore {
            rows: Mutex::new(BTreeMap::new()),
        };
        store
            .insert(
                "reply-settlements",
                &InsertRecord {
                    id: "stage-old".into(),
                    fields: BTreeMap::from([("message_id".into(), JsonValue::String("m1".into()))]),
                },
            )
            .unwrap();
        // No open row yet: the walk files it on the first read.
        let stages = unsettled_stage_for(&store, "m1").unwrap();
        assert_eq!(stages.len(), 1);
        assert!(open_index::migration_done(&store, open_index::KIND_REPLY_STAGE).unwrap());
        // A missing stage is skipped, never healed away.
        open_stage(&store, "stage-gone", "m2");
        assert!(unsettled_stage_for(&store, "m2").unwrap().is_empty());
        assert!(
            store
                .get(
                    open_index::OPEN_COLLECTION,
                    &open_index::open_id(open_index::KIND_REPLY_STAGE, "m2", "stage-gone"),
                )
                .unwrap()
                .is_some()
        );
        // A settled stage heals its left-behind open row.
        store
            .insert(
                "reply-settlements",
                &InsertRecord {
                    id: "stage-done".into(),
                    fields: BTreeMap::from([
                        ("message_id".into(), JsonValue::String("m3".into())),
                        ("settled".into(), JsonValue::Bool(true)),
                    ]),
                },
            )
            .unwrap();
        open_stage(&store, "stage-done", "m3");
        assert!(unsettled_stage_for(&store, "m3").unwrap().is_empty());
        assert!(
            store
                .get(
                    open_index::OPEN_COLLECTION,
                    &open_index::open_id(open_index::KIND_REPLY_STAGE, "m3", "stage-done"),
                )
                .unwrap()
                .is_none()
        );
    }

    /// An old kept intent without an open row is found after one
    /// bounded walk; a missing intent is skipped and left alone (its row
    /// may still be coming), while a foreign one heals its open row.
    #[test]
    fn old_intent_is_walked_once_and_dangling_rows_heal() {
        use wefton_state_ports::store::open_index;
        let store = NoScanStore {
            rows: Mutex::new(BTreeMap::new()),
        };
        store
            .insert("turn-intents", &kept_intent("turn-old", "m1"))
            .unwrap();
        let (replies, _) = pending_replies_for(&store, "p1", "m1").unwrap();
        assert_eq!(replies.len(), 1);
        assert!(open_index::migration_done(&store, open_index::KIND_TURN_INTENT).unwrap());
        // A missing intent is skipped, never healed away.
        open_intent(&store, "turn-gone", "m2");
        let (none, _) = pending_replies_for(&store, "p1", "m2").unwrap();
        assert!(none.is_empty());
        assert!(
            store
                .get(
                    open_index::OPEN_COLLECTION,
                    &open_index::open_id(open_index::KIND_TURN_INTENT, "m2", "turn-gone"),
                )
                .unwrap()
                .is_some()
        );
        // An intent naming another message heals its open row.
        store
            .insert("turn-intents", &kept_intent("turn-foreign", "m-other"))
            .unwrap();
        open_intent(&store, "turn-foreign", "m3");
        let (none, _) = pending_replies_for(&store, "p1", "m3").unwrap();
        assert!(none.is_empty());
        assert!(
            store
                .get(
                    open_index::OPEN_COLLECTION,
                    &open_index::open_id(open_index::KIND_TURN_INTENT, "m3", "turn-foreign"),
                )
                .unwrap()
                .is_none()
        );
    }

    /// A store that dies after a number of writes, like a kill in the
    /// middle of the walk. Reads always work; every page read is counted.
    struct DyingStore<'a> {
        inner: &'a NoScanStore,
        writes_left: Mutex<usize>,
        pages: Mutex<usize>,
    }

    impl DyingStore<'_> {
        fn spend(&self) -> Result<(), WeftonError> {
            let mut left = self.writes_left.lock().unwrap();
            if *left == 0 {
                return Err(WeftonError {
                    code: ErrorCode::IoError,
                    message: "killed in the middle of the walk".into(),
                    details: BTreeMap::new(),
                });
            }
            *left -= 1;
            Ok(())
        }
    }

    impl StorePort for DyingStore<'_> {
        fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            self.inner.get(collection, id)
        }
        fn list(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            self.inner.list(collection, predicate)
        }
        fn list_ids(
            &self,
            collection: &str,
            ids: &std::collections::HashSet<&str>,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            self.inner.list_ids(collection, ids)
        }
        fn list_page(
            &self,
            collection: &str,
            after: &str,
            limit: usize,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            if collection == "reply-settlements" {
                *self.pages.lock().unwrap() += 1;
            }
            self.inner.list_page(collection, after, limit)
        }
        fn insert(
            &self,
            collection: &str,
            record: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.spend()?;
            self.inner.insert(collection, record)
        }
        fn update(
            &self,
            collection: &str,
            id: &str,
            expected: Option<u64>,
            mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.spend()?;
            self.inner.update(collection, id, expected, mutator)
        }
        fn update_many(
            &self,
            collection: &str,
            patches: &[wefton_state_ports::store::VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            self.spend()?;
            self.inner.update_many(collection, patches)
        }
        fn delete(
            &self,
            collection: &str,
            id: &str,
            expected: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            self.spend()?;
            self.inner.delete(collection, id, expected)
        }
        fn prune(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            delete: bool,
        ) -> Result<Vec<String>, WeftonError> {
            self.spend()?;
            self.inner.prune(collection, predicate, delete)
        }
        fn archive_and_prune(
            &self,
            collection: &str,
            archive: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            mapper: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            self.spend()?;
            self.inner
                .archive_and_prune(collection, archive, predicate, mapper)
        }
        fn commit_batch(
            &self,
            changes: &[AuditedChange],
        ) -> Result<DurableCommit<()>, WeftonError> {
            self.spend()?;
            self.inner.commit_batch(changes)
        }
        fn commit_audited(
            &self,
            changes: &[AuditedChange],
            obligations: &[AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            self.spend()?;
            self.inner.commit_audited(changes, obligations)
        }
        fn acquire_file_lock(
            &self,
            path: &std::path::Path,
            options: &wefton_state_ports::store::LockOptions,
        ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
            self.inner.acquire_file_lock(path, options)
        }
    }

    /// An old store with more than one page of finished rows before one
    /// open stage and one kept reply: the FIRST call finds both, and the
    /// walk is done. (the first call answered from one
    /// page: stages=0 kept=0, the reply lost, the turn run twice).
    #[test]
    fn old_store_first_read_finds_unwalked_stage_and_kept_reply() {
        use wefton_state_ports::store::open_index;
        let dir = tempfile::tempdir().unwrap();
        let store = file_project_store(dir.path());
        let _held = store.hold_open();
        let mut stages = Vec::new();
        let mut intents = Vec::new();
        for index in 0..600 {
            let name = format!("old-{index:06}");
            stages.push(AuditedChange::Insert {
                collection: "reply-settlements".into(),
                record: settled_stage(&format!("old-stage-{index:06}"), &name),
            });
            intents.push(AuditedChange::Insert {
                collection: "turn-intents".into(),
                record: kept_intent(&format!("old-kept-{index:06}"), &name),
            });
        }
        store.commit_batch(&stages).unwrap();
        store.commit_batch(&intents).unwrap();
        // Live rows WITHOUT open rows, sorting after the finished ones.
        store
            .insert(
                "reply-settlements",
                &InsertRecord {
                    id: "stage-live".into(),
                    fields: BTreeMap::from([(
                        "message_id".into(),
                        JsonValue::String("m-live".into()),
                    )]),
                },
            )
            .unwrap();
        store
            .insert("turn-intents", &kept_intent("turn-live", "m-live"))
            .unwrap();
        let found = unsettled_stage_for(&store, "m-live").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "stage-live");
        let (replies, _) = pending_replies_for(&store, "p1", "m-live").unwrap();
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].turn_id, "turn-live");
        assert!(open_index::migration_done(&store, open_index::KIND_REPLY_STAGE).unwrap());
        assert!(open_index::migration_done(&store, open_index::KIND_TURN_INTENT).unwrap());
    }

    /// A new store is marked whole at birth: the first read finds nothing
    /// to walk and leaves the done marker behind.
    #[test]
    fn new_store_is_marked_whole_at_birth() {
        use wefton_state_ports::store::open_index;
        let dir = tempfile::tempdir().unwrap();
        let store = file_project_store(dir.path());
        assert!(unsettled_stage_for(&store, "m1").unwrap().is_empty());
        let (replies, _) = pending_replies_for(&store, "p1", "m1").unwrap();
        assert!(replies.is_empty());
        assert!(open_index::migration_done(&store, open_index::KIND_REPLY_STAGE).unwrap());
        assert!(open_index::migration_done(&store, open_index::KIND_TURN_INTENT).unwrap());
    }

    /// A kill in the middle of the walk is an error, never a "none"; the
    /// next read goes on from the saved place (one page, not three) and
    /// finds the live row.
    #[test]
    fn walk_resumes_after_a_kill_in_the_middle() {
        use wefton_state_ports::store::open_index;
        let inner = NoScanStore {
            rows: Mutex::new(BTreeMap::new()),
        };
        for index in 0..600 {
            inner
                .insert(
                    "reply-settlements",
                    &settled_stage(&format!("a-{index:06}"), &format!("old-{index}")),
                )
                .unwrap();
        }
        inner
            .insert(
                "reply-settlements",
                &InsertRecord {
                    id: "z-live".into(),
                    fields: BTreeMap::from([(
                        "message_id".into(),
                        JsonValue::String("m-live".into()),
                    )]),
                },
            )
            .unwrap();
        // Two writes buy the first two page saves; the third page dies.
        let dying = DyingStore {
            inner: &inner,
            writes_left: Mutex::new(2),
            pages: Mutex::new(0),
        };
        let error = unsettled_stage_for(&dying, "m-live")
            .expect_err("a killed walk is an error, never a none");
        assert!(
            error.message.contains("open-index walk"),
            "the walk names itself: {}",
            error.message
        );
        assert!(!open_index::migration_done(&inner, open_index::KIND_REPLY_STAGE).unwrap());
        assert_eq!(*dying.pages.lock().unwrap(), 3);
        // Healed: the next read walks only the missing page, then answers.
        *dying.writes_left.lock().unwrap() = 100;
        *dying.pages.lock().unwrap() = 0;
        let found = unsettled_stage_for(&dying, "m-live").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "z-live");
        assert_eq!(*dying.pages.lock().unwrap(), 1);
        assert!(open_index::migration_done(&inner, open_index::KIND_REPLY_STAGE).unwrap());
    }

    /// Two readers on one old store at once: both help the same walk and
    /// both get the true answer, never a "none".
    #[test]
    fn two_readers_walk_one_old_store_together() {
        let dir = tempfile::tempdir().unwrap();
        let first = file_project_store(dir.path());
        {
            let _held = first.hold_open();
            let mut stages = Vec::new();
            for index in 0..600 {
                stages.push(AuditedChange::Insert {
                    collection: "reply-settlements".into(),
                    record: settled_stage(
                        &format!("old-stage-{index:06}"),
                        &format!("old-{index}"),
                    ),
                });
            }
            first.commit_batch(&stages).unwrap();
            first
                .insert(
                    "reply-settlements",
                    &InsertRecord {
                        id: "stage-live".into(),
                        fields: BTreeMap::from([(
                            "message_id".into(),
                            JsonValue::String("m-live".into()),
                        )]),
                    },
                )
                .unwrap();
        }
        let second = file_project_store(dir.path());
        std::thread::scope(|scope| {
            let a = scope.spawn(|| unsettled_stage_for(&first, "m-live").unwrap());
            let b = scope.spawn(|| unsettled_stage_for(&second, "m-live").unwrap());
            for found in [a.join().unwrap(), b.join().unwrap()] {
                assert_eq!(found.len(), 1);
                assert_eq!(found[0].id, "stage-live");
            }
        });
    }

    /// The slow-walk line is said exactly once, and never for a fast walk.
    #[test]
    fn walk_announces_once_when_slow() {
        use wefton_state_ports::store::open_index;
        let store = NoScanStore {
            rows: Mutex::new(BTreeMap::new()),
        };
        for index in 0..600 {
            store
                .insert(
                    "reply-settlements",
                    &settled_stage(&format!("a-{index:06}"), &format!("old-{index}")),
                )
                .unwrap();
        }
        let mut said = Vec::new();
        open_index::ensure_whole_announced(
            &store,
            "probe-once",
            "reply-settlements",
            |_| Ok(()),
            0,
            &mut |pages| said.push(pages),
        )
        .unwrap();
        assert_eq!(said, vec![1]);
        let quiet = NoScanStore {
            rows: Mutex::new(BTreeMap::new()),
        };
        for index in 0..600 {
            quiet
                .insert(
                    "reply-settlements",
                    &settled_stage(&format!("a-{index:06}"), &format!("old-{index}")),
                )
                .unwrap();
        }
        let mut said = Vec::new();
        open_index::ensure_whole_announced(
            &quiet,
            "probe-quiet",
            "reply-settlements",
            |_| Ok(()),
            usize::MAX,
            &mut |pages| said.push(pages),
        )
        .unwrap();
        assert!(said.is_empty());
    }

    /// A store that refuses every write like a dry-run preview, with the
    /// same reason on the refusal. Reads pass through.
    struct ReadOnlyVeil<'a> {
        inner: &'a wefton_storage::st_store::FileStore,
    }

    impl ReadOnlyVeil<'_> {
        fn refused(operation: &str) -> WeftonError {
            use wefton_state_ports::store::open_index;
            WeftonError {
                code: ErrorCode::Forbidden,
                message: format!("dry-run read-only store refused {operation}"),
                details: BTreeMap::from([(
                    "reason".to_string(),
                    JsonValue::String(open_index::DRY_RUN_READ_ONLY_REASON.to_string()),
                )]),
            }
        }
    }

    impl StorePort for ReadOnlyVeil<'_> {
        fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            self.inner.get(collection, id)
        }
        fn list(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            self.inner.list(collection, predicate)
        }
        fn list_ids(
            &self,
            collection: &str,
            ids: &std::collections::HashSet<&str>,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            self.inner.list_ids(collection, ids)
        }
        fn list_page(
            &self,
            collection: &str,
            after: &str,
            limit: usize,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            self.inner.list_page(collection, after, limit)
        }
        fn list_bounded(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            max_matches: usize,
            max_scanned: usize,
        ) -> Result<wefton_state_ports::store::Bounded<Vec<StoredRecord>>, WeftonError> {
            self.inner
                .list_bounded(collection, predicate, max_matches, max_scanned)
        }
        fn insert(
            &self,
            _: &str,
            _: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            Err(Self::refused("insert"))
        }
        fn update(
            &self,
            _: &str,
            _: &str,
            _: Option<u64>,
            _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            Err(Self::refused("update"))
        }
        fn update_many(
            &self,
            _: &str,
            _: &[wefton_state_ports::store::VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            Err(Self::refused("update_many"))
        }
        fn delete(
            &self,
            _: &str,
            _: &str,
            _: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            Err(Self::refused("delete"))
        }
        fn prune(
            &self,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: bool,
        ) -> Result<Vec<String>, WeftonError> {
            Err(Self::refused("prune"))
        }
        fn archive_and_prune(
            &self,
            _: &str,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            Err(Self::refused("archive_and_prune"))
        }
        fn commit_batch(&self, _: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
            Err(Self::refused("commit_batch"))
        }
        fn commit_audited(
            &self,
            _: &[AuditedChange],
            _: &[AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            Err(Self::refused("commit_audited"))
        }
        fn commit_audited_at_head(
            &self,
            _: &[AuditedChange],
            _: &[AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            Err(Self::refused("commit_audited_at_head"))
        }
        fn acquire_file_lock(
            &self,
            path: &std::path::Path,
            options: &wefton_state_ports::store::LockOptions,
        ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
            self.inner.acquire_file_lock(path, options)
        }
    }

    /// A dry-run preview refuses every write, so the walk cannot mark its
    /// place: both readers answer from the bounded scan instead, and the
    /// store gains no row. (the walk error became a
    /// settlement retry instead of the plain refusal).
    #[test]
    fn read_only_store_answers_from_the_bounded_scan() {
        let dir = tempfile::tempdir().unwrap();
        let inner = file_project_store(dir.path());
        inner
            .insert(
                "reply-settlements",
                &InsertRecord {
                    id: "stage-live".into(),
                    fields: BTreeMap::from([("message_id".into(), JsonValue::String("m1".into()))]),
                },
            )
            .unwrap();
        inner
            .insert("turn-intents", &kept_intent("turn-live", "m1"))
            .unwrap();
        let veiled = ReadOnlyVeil { inner: &inner };
        let stages = unsettled_stage_for(&veiled, "m1").unwrap();
        assert_eq!(stages.len(), 1);
        assert_eq!(stages[0].id, "stage-live");
        let (replies, _) = pending_replies_for(&veiled, "p1", "m1").unwrap();
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].turn_id, "turn-live");
        assert!(
            inner
                .list(
                    wefton_state_ports::store::open_index::OPEN_COLLECTION,
                    &|_| true
                )
                .unwrap()
                .is_empty()
        );
    }

    /// Time one old-store walk over 100,000 finished rows, once, for the
    /// report. Ignored: minutes of planting, not for every gate.
    #[test]
    #[ignore]
    fn time_old_store_walk_100000_rows_reports_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = file_project_store(dir.path());
        plant_history(&store, 100_000);
        store
            .insert(
                "reply-settlements",
                &InsertRecord {
                    id: "stage-live".into(),
                    fields: BTreeMap::from([(
                        "message_id".into(),
                        JsonValue::String("m-live".into()),
                    )]),
                },
            )
            .unwrap();
        let clock = wefton_testkit::clock::FakeClock::new(0);
        let walked = elapsed_of(&clock, || {
            let found = unsettled_stage_for(&store, "m-live").unwrap();
            assert_eq!(found.len(), 1);
        });
        eprintln!("old-store walk 100,000 finished rows + first answer: {walked:?}");
    }

    fn file_project_store(dir: &std::path::Path) -> wefton_storage::st_store::FileStore {
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: dir.join("projects").join("p1"),
            lock_timeout: std::time::Duration::from_secs(30),
            max_cache_bytes: 0,
        })
    }

    fn elapsed_of(
        clock: &dyn wefton_execution_ports::clock::ClockPort,
        run: impl FnOnce(),
    ) -> std::time::Duration {
        let start = clock.elapsed_origin();
        run();
        start()
    }

    fn old_turn_change(index: usize) -> AuditedChange {
        AuditedChange::Insert {
            collection: "host-run-records".into(),
            record: InsertRecord {
                id: format!("old-turn-{index:06}"),
                fields: BTreeMap::from([
                    ("action".into(), JsonValue::String("send_turn".into())),
                    (
                        "agentId".into(),
                        JsonValue::String(format!("other-{}", index % 50)),
                    ),
                    ("runtimeId".into(), JsonValue::String("rt".into())),
                    (
                        "at".into(),
                        JsonValue::String("2025-01-01T00:00:00Z".into()),
                    ),
                    ("tokensModel".into(), JsonValue::String("model-old".into())),
                ]),
            },
        }
    }

    fn old_stage_change(index: usize) -> AuditedChange {
        AuditedChange::Insert {
            collection: "reply-settlements".into(),
            record: settled_stage(&format!("old-stage-{index:06}"), &format!("old-{index:06}")),
        }
    }

    fn old_intent_change(index: usize) -> AuditedChange {
        let mut intent = kept_intent(&format!("old-kept-{index:06}"), &format!("old-{index:06}"));
        intent.fields.insert(
            "agentId".into(),
            JsonValue::String(format!("other-{}", index % 50)),
        );
        AuditedChange::Insert {
            collection: "turn-intents".into(),
            record: intent,
        }
    }

    fn plant_history(store: &dyn StorePort, count: usize) {
        let _held = store.hold_open();
        let mut turns = Vec::new();
        let mut stages = Vec::new();
        let mut intents = Vec::new();
        for index in 0..count {
            turns.push(old_turn_change(index));
            stages.push(old_stage_change(index));
            intents.push(old_intent_change(index));
            if turns.len() >= 2000 {
                store.commit_batch(&turns).unwrap();
                store.commit_batch(&stages).unwrap();
                store.commit_batch(&intents).unwrap();
                turns.clear();
                stages.clear();
                intents.clear();
            }
        }
        for left in [&turns, &stages, &intents] {
            if !left.is_empty() {
                store.commit_batch(left).unwrap();
            }
        }
    }

    /// The same history rows as [`plant_history`], written straight into
    /// the store's own format in one transaction per store: planting
    /// 20,000 rows row-by-row would cost minutes, not the reads.
    fn plant_history_bulk(store: &wefton_storage::st_store::FileStore, count: usize) {
        let mut changes = Vec::with_capacity(count * 3);
        for index in 0..count {
            changes.push(old_turn_change(index));
            changes.push(old_stage_change(index));
            changes.push(old_intent_change(index));
        }
        wefton_storage::st_store::plant_records_bulk(store, &changes).unwrap();
    }

    fn plant_live(store: &dyn StorePort) {
        use wefton_state_ports::store::open_index;
        let changes = open_index::seat_last_changes(
            store,
            "a1",
            "rt",
            "",
            "2026-06-01T00:00:00Z",
            "row-live",
            Some("model-live"),
        )
        .unwrap();
        assert!(open_index::apply_changes_best_effort(store, &changes));
        store
            .insert(
                "reply-settlements",
                &InsertRecord {
                    id: "stage-live".into(),
                    fields: BTreeMap::from([(
                        "message_id".into(),
                        JsonValue::String("m-live".into()),
                    )]),
                },
            )
            .unwrap();
        open_index::insert_if_absent(
            store,
            open_index::KIND_REPLY_STAGE,
            "m-live",
            "stage-live",
            BTreeMap::from([
                ("messageId".into(), JsonValue::String("m-live".into())),
                ("stageId".into(), JsonValue::String("stage-live".into())),
            ]),
        )
        .unwrap();
        store
            .insert("turn-intents", &kept_intent("turn-live", "m-live"))
            .unwrap();
        open_index::insert_if_absent(
            store,
            open_index::KIND_TURN_INTENT,
            "m-live",
            "turn-live",
            BTreeMap::from([
                ("messageId".into(), JsonValue::String("m-live".into())),
                ("turnId".into(), JsonValue::String("turn-live".into())),
            ]),
        )
        .unwrap();
        store
            .insert(
                crate::tasks_messages::recovery_settlement::SETTLED_REQUEST_COLLECTION,
                &InsertRecord {
                    id: "m-settled".into(),
                    fields: BTreeMap::from([("settled".into(), JsonValue::String("test".into()))]),
                },
            )
            .unwrap();
    }

    /// Store rows read, by call: rows the store decoded, not rows
    /// returned, so one filtered scan counts as the history it walks.
    #[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
    struct ReadCounts {
        get: usize,
        list: usize,
        list_ids: usize,
        list_page: usize,
        list_bounded: usize,
    }

    /// Rows the real store decoded while one read call ran: the delta
    /// of the store's read counter around the call.
    fn decoded_while<T>(
        run: impl FnOnce() -> Result<T, WeftonError>,
    ) -> Result<(T, usize), WeftonError> {
        let before = wefton_storage::st_store::read_decodes();
        let value = run()?;
        Ok((
            value,
            wefton_storage::st_store::read_decodes().saturating_sub(before),
        ))
    }

    /// A file store that counts the rows its reads decode, per call,
    /// and passes everything through.
    struct CountingStore<'a> {
        inner: &'a wefton_storage::st_store::FileStore,
        reads: Mutex<ReadCounts>,
    }

    impl StorePort for CountingStore<'_> {
        fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            let (found, read) = decoded_while(|| self.inner.get(collection, id))?;
            self.reads.lock().unwrap().get += read;
            Ok(found)
        }
        fn list(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            let (rows, read) = decoded_while(|| self.inner.list(collection, predicate))?;
            self.reads.lock().unwrap().list += read;
            Ok(rows)
        }
        fn list_ids(
            &self,
            collection: &str,
            ids: &std::collections::HashSet<&str>,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            let (rows, read) = decoded_while(|| self.inner.list_ids(collection, ids))?;
            self.reads.lock().unwrap().list_ids += read;
            Ok(rows)
        }
        fn list_page(
            &self,
            collection: &str,
            after: &str,
            limit: usize,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            let (rows, read) = decoded_while(|| self.inner.list_page(collection, after, limit))?;
            self.reads.lock().unwrap().list_page += read;
            Ok(rows)
        }
        fn list_bounded(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            max_matches: usize,
            max_scanned: usize,
        ) -> Result<wefton_state_ports::store::Bounded<Vec<StoredRecord>>, WeftonError> {
            let (bounded, read) = decoded_while(|| {
                self.inner
                    .list_bounded(collection, predicate, max_matches, max_scanned)
            })?;
            self.reads.lock().unwrap().list_bounded += read;
            Ok(bounded)
        }
        fn insert(
            &self,
            collection: &str,
            record: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.inner.insert(collection, record)
        }
        fn update(
            &self,
            collection: &str,
            id: &str,
            expected: Option<u64>,
            mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            self.inner.update(collection, id, expected, mutator)
        }
        fn update_many(
            &self,
            collection: &str,
            patches: &[wefton_state_ports::store::VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            self.inner.update_many(collection, patches)
        }
        fn delete(
            &self,
            collection: &str,
            id: &str,
            expected: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            self.inner.delete(collection, id, expected)
        }
        fn prune(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            delete: bool,
        ) -> Result<Vec<String>, WeftonError> {
            self.inner.prune(collection, predicate, delete)
        }
        fn archive_and_prune(
            &self,
            collection: &str,
            archive: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
            mapper: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            self.inner
                .archive_and_prune(collection, archive, predicate, mapper)
        }
        fn commit_batch(
            &self,
            changes: &[AuditedChange],
        ) -> Result<DurableCommit<()>, WeftonError> {
            self.inner.commit_batch(changes)
        }
        fn commit_audited(
            &self,
            changes: &[AuditedChange],
            obligations: &[AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            self.inner.commit_audited(changes, obligations)
        }
        fn commit_audited_at_head(
            &self,
            changes: &[AuditedChange],
            obligations: &[AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            self.inner.commit_audited_at_head(changes, obligations)
        }
        fn acquire_file_lock(
            &self,
            path: &std::path::Path,
            options: &wefton_state_ports::store::LockOptions,
        ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
            self.inner.acquire_file_lock(path, options)
        }
    }

    /// Starts: the seat pool of one seat.
    fn probe_seat(store: &dyn StorePort) {
        use wefton_feature_ports::launch_judge::{SeatAccount, seat_pool};
        let pool = seat_pool(store, "a1", "rt", SeatAccount::Exact(None), None).unwrap();
        assert_eq!(pool.model(), Some("model-live"));
    }

    /// Settles: the keyed receipt check.
    fn probe_receipt(store: &dyn StorePort) {
        assert!(settled_receipt_for(store, "m-settled").unwrap());
        assert!(!settled_receipt_for(store, "m-live").unwrap());
    }

    /// Recovers: stages and replies of one message.
    fn probe_recover(store: &dyn StorePort) {
        let stages = unsettled_stage_for(store, "m-live").unwrap();
        assert_eq!(stages.len(), 1);
        let (replies, _) = pending_replies_for(store, "p1", "m-live").unwrap();
        assert_eq!(replies.len(), 1);
    }

    /// Store reads of five probes through a counting veil.
    fn reads_of(
        store: &wefton_storage::st_store::FileStore,
        probe: fn(&dyn StorePort),
    ) -> ReadCounts {
        let counting = CountingStore {
            inner: store,
            reads: Mutex::new(ReadCounts::default()),
        };
        for _ in 0..5 {
            probe(&counting);
        }
        *counting.reads.lock().unwrap()
    }

    /// 2,000 and 20,000 finished rows of each history kind: a turn starts
    /// (seat pool), settles (receipt check), and recovers (stages,
    /// replies) reading the same number of rows at both sizes, so the
    /// cost is flat in history. The migration walks run first, uncounted,
    /// like the old proof's first probes; the 100,000-row caps are
    /// crossed really by the scan-refusing store tests. Red when any of
    /// the three reads scans history (its rows grow tenfold).
    #[test]
    fn open_reads_cost_flat_by_growth() {
        let small_dir = tempfile::tempdir().unwrap();
        let small = file_project_store(small_dir.path());
        plant_history_bulk(&small, 2_000);
        plant_live(&small);
        let big_dir = tempfile::tempdir().unwrap();
        let big = file_project_store(big_dir.path());
        plant_history_bulk(&big, 20_000);
        plant_live(&big);
        // Migrate both stores first: the counted probes below run on
        // whole indexes.
        probe_seat(&small);
        probe_seat(&big);
        probe_receipt(&small);
        probe_receipt(&big);
        probe_recover(&small);
        probe_recover(&big);
        for (name, probe) in [
            ("seat_pool", probe_seat as fn(&dyn StorePort)),
            ("settled_receipt", probe_receipt as fn(&dyn StorePort)),
            ("recover_reads", probe_recover as fn(&dyn StorePort)),
        ] {
            let small_reads = reads_of(&small, probe);
            let big_reads = reads_of(&big, probe);
            eprintln!("{name} small={small_reads:?} big={big_reads:?}");
            assert_eq!(
                small_reads, big_reads,
                "{name} rows read grow with history: {small_reads:?} against {big_reads:?}"
            );
        }
    }

    const R6_PROJECT: &str = "project_00000000000000000000000000000001";

    /// Harness: a real file store behind project scoping, with a
    /// real audit log so production settle commits land.
    fn r6_ports(
        dir: &std::path::Path,
    ) -> std::sync::Arc<wefton_storage::st_store::StorageStatePorts> {
        use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
        use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
        // The audit barrier takes a lock file under locks/: the pin
        // helper makes the folder (no std::fs in this crate, S2).
        let pin = wefton_storage::st_must_exist::pin_data_dir(dir).unwrap();
        pin.create_below(&dir.join("locks")).unwrap();
        let store = open_file_store(FileStoreOptions {
            dir: dir.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(30),
            max_cache_bytes: 0,
        });
        let audit = open_audit_log(AuditLogOptions {
            file: dir.join("audit.jsonl"),
            lock_timeout: std::time::Duration::from_secs(30),
            max_segment_bytes: 5_242_880,
        });
        std::sync::Arc::new(storage_state_ports(
            store,
            audit,
            Box::new(wefton_testkit::filesystem::FakeFilesystemPort::new()),
            Box::new(wefton_testkit::credentials::FakeCredentialPort::new()),
        ))
    }

    fn r6_settlement(
        ports: &std::sync::Arc<wefton_storage::st_store::StorageStatePorts>,
    ) -> RecoverySettlement {
        crate::tasks_messages::recovery_settlement::production_settlement(
            ports.clone(),
            std::sync::Arc::new(wefton_testkit::clock::FakeClock::new(1_700_000_000)),
        )
    }

    fn r6_rig() -> (
        tempfile::TempDir,
        std::sync::Arc<wefton_storage::st_store::StorageStatePorts>,
        RecoverySettlement,
    ) {
        use wefton_state_ports::store::StatePorts;
        let dir = tempfile::tempdir().unwrap();
        let ports = r6_ports(dir.path());
        ports
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: R6_PROJECT.into(),
                    fields: BTreeMap::new(),
                },
            )
            .unwrap();
        let settlement = r6_settlement(&ports);
        (dir, ports, settlement)
    }

    fn r6_reply(message: &str, session: &str, turn: &str) -> ReplySettlement {
        use wefton_feature_ports::messages::{ReplySettlement, reply_settlement_audit};
        let addressed = vec![message.to_string()];
        ReplySettlement {
            project_id: R6_PROJECT.into(),
            agent_id: "agent-1".into(),
            message_id: message.into(),
            turn_id: turn.into(),
            runtime_session_id: session.into(),
            reply: format!("answer {turn}"),
            early: false,
            addressed_message_ids: addressed.clone(),
            audit: reply_settlement_audit(
                R6_PROJECT, "agent-1", message, session, turn, &addressed,
            )
            .unwrap(),
        }
    }

    /// A message a turn took, so recovery owns it.
    fn r6_seed_message(store: &dyn StorePort, message: &str) {
        use wefton_foundation::core_error::JsonNumber;
        store
            .insert(
                "messages",
                &InsertRecord {
                    id: message.into(),
                    fields: BTreeMap::from([
                        ("project_id".into(), JsonValue::String(R6_PROJECT.into())),
                        ("message_id".into(), JsonValue::String(message.into())),
                        ("idempotency_key".into(), JsonValue::String(message.into())),
                        ("delivery_state".into(), JsonValue::String("ROUTED".into())),
                        ("from".into(), JsonValue::String("human:test".into())),
                        ("to".into(), JsonValue::String("agent_break".into())),
                        ("type".into(), JsonValue::String("TASK_ASSIGN".into())),
                        ("priority".into(), JsonValue::String("normal".into())),
                        ("schema_version".into(), JsonValue::String("1".into())),
                        (
                            "queued_at".into(),
                            JsonValue::String("2026-01-01T00:00:00.000Z".into()),
                        ),
                        ("response_required".into(), JsonValue::Bool(false)),
                        ("correlation_id".into(), JsonValue::Null),
                        ("thread_id".into(), JsonValue::Null),
                        ("outcome".into(), JsonValue::Null),
                        (
                            "body".into(),
                            JsonValue::Object(BTreeMap::from([(
                                "text".into(),
                                JsonValue::String("do the thing".into()),
                            )])),
                        ),
                        ("seq".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
                    ]),
                },
            )
            .unwrap();
    }

    #[test]
    fn settled_assignment_releases_only_its_own_queued_run() {
        use wefton_feature_ports::messages::MessageRecovery;
        use wefton_state_ports::store::StatePorts;
        let (_dir, ports, settlement) = r6_rig();
        let store = ports.project_store(R6_PROJECT).unwrap();
        let string = |s: &str| JsonValue::String(s.to_owned());
        let put = |collection, id: &str, fields: &[(&str, &str)]| {
            store
                .insert(
                    collection,
                    &InsertRecord {
                        id: id.into(),
                        fields: fields
                            .iter()
                            .map(|(k, v)| (k.to_string(), string(v)))
                            .collect(),
                    },
                )
                .unwrap();
        };
        put(
            "tasks",
            "t",
            &[("projectId", R6_PROJECT), ("assignee", "agent-1")],
        );
        r6_seed_message(store, "m");
        store
            .update("messages", "m", None, &mut |row| {
                for (key, value) in [
                    ("to", "agent-1"),
                    ("task_id", "t"),
                    ("route_run_id", "r"),
                    ("route_turn_id", "turn"),
                ] {
                    row.fields.insert(key.into(), string(value));
                }
                Ok(None)
            })
            .unwrap();
        for (run, message) in [("r", "m"), ("next", "new")] {
            put(
                "runs",
                run,
                &[
                    ("runId", run),
                    ("agentId", "agent-1"),
                    ("taskId", "t"),
                    ("projectId", R6_PROJECT),
                    ("requestMessageId", message),
                    ("status", "queued"),
                ],
            );
        }
        let reply = r6_reply("m", "session", "turn");
        settlement.stage_reply(&reply).unwrap();
        for _ in 0..2 {
            settlement.settle_reply(&reply).unwrap();
            let status = |id| store.get("runs", id).unwrap().unwrap().fields["status"].clone();
            assert_eq!(status("r"), string("completed"));
            assert_eq!(status("next"), string("queued"));
        }
    }

    /// The probe: a stage written behind the saved
    /// cursor is found, because the stage files its open row in the same
    /// commit. (the read found 0, the message requeued
    /// and the turn ran twice).
    #[test]
    fn rv_stage_written_behind_the_cursor_is_found() {
        use wefton_feature_ports::messages::MessageRecovery;
        use wefton_state_ports::store::StatePorts;
        let (_dir, ports, settlement) = r6_rig();
        let store = ports.project_store(R6_PROJECT).unwrap();
        r6_seed_message(store, "m-probe-1");
        r6_seed_message(store, "m-probe-2");
        settlement
            .stage_reply(&r6_reply("m-probe-1", "session1", "turn-9"))
            .unwrap();
        let found = unsettled_stage_for(store, "m-probe-1").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "8:session1turn-9");
        // Sorts before the walked cursor ("...turn-10" < "...turn-9").
        settlement
            .stage_reply(&r6_reply("m-probe-2", "session1", "turn-10"))
            .unwrap();
        let found = unsettled_stage_for(store, "m-probe-2").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "8:session1turn-10");
        // The first message is still there, once.
        assert_eq!(unsettled_stage_for(store, "m-probe-1").unwrap().len(), 1);
        // The real entry settles the recorded reply; it never requeues.
        let outcome =
            recover_interrupted_message(&settlement, "m-probe-2", "run-probe", "recovery:test")
                .unwrap();
        assert_eq!(outcome, InterruptedMessage::Settled);
    }

    /// Many stages whose ids sort falling, then in shuffled
    /// order, are all found with a read between each.
    /// (every stage behind the cursor was missed).
    #[test]
    fn stages_in_falling_and_random_id_order_are_all_found() {
        use wefton_feature_ports::messages::MessageRecovery;
        use wefton_state_ports::store::StatePorts;
        let (_dir, ports, settlement) = r6_rig();
        let store = ports.project_store(R6_PROJECT).unwrap();
        r6_seed_message(store, "m-fall");
        // Falling id order: turn-9 first, turn-0 last.
        for (count, turn) in (0..10).rev().enumerate() {
            let id = format!("turn-{turn}");
            settlement
                .stage_reply(&r6_reply("m-fall", "session1", &id))
                .unwrap();
            let found = unsettled_stage_for(store, "m-fall").unwrap();
            assert_eq!(found.len(), count + 1, "after staging {id}");
        }
        r6_seed_message(store, "m-shuffle");
        // Shuffled order of 20 turns: stride 7 over 20 is a permutation,
        // fixed, with no clock in it. Its own session: a stage id names
        // the session and the turn, so restaging one for another message
        // is rightly refused.
        let order: Vec<usize> = (0..20).map(|slot| (slot * 7) % 20).collect();
        for (count, turn) in order.iter().enumerate() {
            let id = format!("turn-{turn}");
            settlement
                .stage_reply(&r6_reply("m-shuffle", "session2", &id))
                .unwrap();
            let found = unsettled_stage_for(store, "m-shuffle").unwrap();
            assert_eq!(found.len(), count + 1, "after staging {id}");
        }
        // Both messages settle from their recorded replies.
        for message in ["m-fall", "m-shuffle"] {
            let outcome =
                recover_interrupted_message(&settlement, message, "run-shapes", "recovery:test")
                    .unwrap();
            assert_eq!(outcome, InterruptedMessage::Settled, "{message}");
        }
    }

    /// A kill between the stage and the settle loses nothing:
    /// reopening (no memory survives a kill) still recovers the recorded
    /// reply and settles exactly once.
    #[test]
    fn kill_between_stage_and_settle_recovers_the_recorded_reply() {
        use wefton_feature_ports::messages::MessageRecovery;
        use wefton_state_ports::store::StatePorts;
        let dir = tempfile::tempdir().unwrap();
        let ports = r6_ports(dir.path());
        ports
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: R6_PROJECT.into(),
                    fields: BTreeMap::new(),
                },
            )
            .unwrap();
        let settlement = r6_settlement(&ports);
        r6_seed_message(ports.project_store(R6_PROJECT).unwrap(), "m-kill");
        settlement
            .stage_reply(&r6_reply("m-kill", "session1", "turn-1"))
            .unwrap();
        // The kill: every handle drops, nothing in memory survives.
        drop(settlement);
        drop(ports);
        // A new process opens the same store.
        let ports = r6_ports(dir.path());
        let settlement = r6_settlement(&ports);
        let outcome =
            recover_interrupted_message(&settlement, "m-kill", "run-kill", "recovery:test")
                .unwrap();
        assert_eq!(outcome, InterruptedMessage::Settled);
        // Exactly once: one settled reply holding the staged bytes, and
        // a second round adds nothing.
        let project = ports.project_store(R6_PROJECT).unwrap();
        let settled = project.list("settled-replies", &|_| true).unwrap();
        assert_eq!(settled.len(), 1);
        assert_eq!(
            settled[0].fields.get("reply"),
            Some(&JsonValue::String("answer turn-1".into()))
        );
        recover_interrupted_message(&settlement, "m-kill", "run-kill", "recovery:test").unwrap();
        assert_eq!(project.list("settled-replies", &|_| true).unwrap().len(), 1);
    }

    /// An old store with 1,000 rows and no open rows, walked by
    /// one process while a second stages new rows behind any cursor: the
    /// read finds every unsettled old row and every new one, once.
    #[test]
    fn old_store_1000_rows_with_new_writes_during_the_walk() {
        use wefton_feature_ports::messages::MessageRecovery;
        use wefton_state_ports::store::StatePorts;
        let dir = tempfile::tempdir().unwrap();
        let ports = r6_ports(dir.path());
        ports
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: R6_PROJECT.into(),
                    fields: BTreeMap::new(),
                },
            )
            .unwrap();
        let project = ports.project_store(R6_PROJECT).unwrap();
        // 1,000 old rows: 990 settled, 10 unsettled, none with an open row.
        let mut batch = Vec::new();
        for index in 0..1000 {
            let mut fields = BTreeMap::from([(
                "message_id".into(),
                JsonValue::String(format!("old-{index}")),
            )]);
            if index % 100 != 0 {
                fields.insert("settled".into(), JsonValue::Bool(true));
            }
            batch.push(AuditedChange::Insert {
                collection: "reply-settlements".into(),
                record: InsertRecord {
                    id: format!("old-stage-{index:06}"),
                    fields,
                },
            });
        }
        project.commit_batch(&batch).unwrap();
        for n in 0..10 {
            r6_seed_message(project, &format!("m-new-{n}"));
        }
        // The second process opens the same store.
        let second = r6_ports(dir.path());
        let staging = r6_settlement(&second);
        std::thread::scope(|scope| {
            // The walk: repeated reads while the second process writes.
            // Mid-walk counts grow, so only "never twice" holds here.
            let walker = scope.spawn(|| {
                for _ in 0..5 {
                    for n in 0..10 {
                        let old = format!("old-{}", n * 100);
                        assert!(unsettled_stage_for(project, &old).unwrap().len() <= 1);
                        let new = format!("m-new-{n}");
                        assert!(unsettled_stage_for(project, &new).unwrap().len() <= 1);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            });
            let writer = scope.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(5));
                for n in 0..10 {
                    // "1:..." sorts before every "old-stage-..." cursor.
                    staging
                        .stage_reply(&r6_reply(&format!("m-new-{n}"), "!", &format!("turn-{n}")))
                        .unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            });
            writer.join().unwrap();
            walker.join().unwrap();
        });
        // Every unsettled old row and every new row is found, once.
        for n in 0..10 {
            let old = format!("old-{}", n * 100);
            assert_eq!(
                unsettled_stage_for(project, &old).unwrap().len(),
                1,
                "{old}"
            );
            let new = format!("m-new-{n}");
            assert_eq!(
                unsettled_stage_for(project, &new).unwrap().len(),
                1,
                "{new}"
            );
        }
        // And one of the new messages settles from its recorded reply.
        let settlement = r6_settlement(&ports);
        let outcome =
            recover_interrupted_message(&settlement, "m-new-0", "run-walk", "recovery:test")
                .unwrap();
        assert_eq!(outcome, InterruptedMessage::Settled);
    }
}
