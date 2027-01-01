//! Crash-recovery effects for staged replies and unaddressed messages.
//!
//! This module holds the recovery policy that converges a crashed runner to
//! exactly one visible result per message: [`replay_permitted`] decides
//! whether re-execution is safe, [`commit_staged_reply`] commits one staged
//! reply exactly once, the route requeue returns unaddressed work to
//! `QUEUED`, [`reconcile_work`] applies the owner fence and classifies every
//! work id, and [`settle_task`] settles one task through the same machinery.

use super::recovery_settlement::{DoorOutcome, DoorSource, RecoveryBatch, RecoverySettlement};
use super::{recovery_journal, recovery_settlement, route_owner};
use wefton_feature_ports::messages::{ReplySettlement, SettlementResult};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, InsertRecord, StorePort, StoredRecord,
};

mod interrupted;
mod journal;
mod kept_replies;
mod reconcile;
mod stages;
mod tasks;

pub use interrupted::{
    InterruptedMessage, has_other_route_owner, recover_interrupted_message, requeue_unaddressed,
};
use journal::missing_stage;
pub use journal::{commit_staged_reply, recovery_audit, recovery_fence, settle_recovery};
use kept_replies::{pending_replies_for, prepare_kept_reply, settle_kept_reply};
use reconcile::held_item;
pub use reconcile::reconcile_work;
use stages::{
    journal_staged_for, reply_settlement_from_stage, reply_settlement_of, settle_production_stage,
    settled_receipt_for, unsettled_stage_for,
};
pub(crate) use tasks::{flush_journal, project_evidence, settle_task};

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
        .find(|stage| field(stage, "turn_id").is_none_or(|id| id.trim().is_empty() || id == turn))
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

#[cfg(test)]
mod open_index_tests;
