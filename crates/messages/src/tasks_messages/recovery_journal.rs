use std::collections::BTreeMap;

use wefton_contracts::platform_records;
use wefton_contracts::platform_recovery_records::{
    CommittedRevision, EffectEvidence, RecoveryFlushRequest, RecoveryFlushResult,
    RecoveryFlushStatus,
};
use wefton_contracts::proto_envelope::Envelope;
use wefton_contracts::proto_vocab::{ContextPolicy, MessagePriority, MessageType};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;
use wefton_state_ports::stall_zero::ModelFlags;
use wefton_state_ports::store::{
    AuditedChange, DurableCommit, InsertRecord, StorePort, StoredRecord,
};

const COLLECTION: &str = "tasks_messages_recovery";
const OWNER_AREA: &str = "tasks-messages";
const KIND: &str = "kind";
const KIND_DISPATCH: &str = "dispatch_intent";
const KIND_STAGED: &str = "staged_reply";

const SUSPEND_FLUSH_BOUND_MS: u64 = 1_000;
const FLUSH_BOUND_MS: u64 = 2_000;
const LOCAL_WRITE_BOUND_MS: u64 = 2_000;

#[derive(Clone)]
pub struct RecoveryJournal {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    project: Option<String>,
}

pub fn recovery_journal(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
) -> crate::tasks_messages::recovery_journal::RecoveryJournal {
    RecoveryJournal {
        _state: state,
        project: None,
    }
}

impl RecoveryJournal {
    /// Binds the journal to one registered project: every intent, effect and
    /// staged-reply operation then uses that project's store, and a supplied
    /// reply or flush scope for another project fails closed. Rebinding an
    /// already bound journal moves the binding; selection failures propagate
    /// without any global fallback.
    pub fn scoped(
        &self,
        project_id: &str,
    ) -> Result<crate::tasks_messages::recovery_journal::RecoveryJournal, WeftonError> {
        Ok(RecoveryJournal {
            _state: crate::project_scope::scoped_state(&self._state, project_id)?,
            project: Some(project_id.to_string()),
        })
    }
}

fn check_binding(
    journal: &crate::tasks_messages::recovery_journal::RecoveryJournal,
    project_id: &str,
    what: &str,
) -> Result<(), WeftonError> {
    match &journal.project {
        Some(bound) if bound != project_id => Err(input_err(&format!(
            "{what} project does not match the journal binding"
        ))),
        _ => Ok(()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchIntent {
    pub message_id: String,
    pub request_id: String,
    pub run_id: String,
    pub turn_id: String,
    pub attempt_id: String,
    pub owner_epoch: u64,
    pub revisions: Vec<wefton_contracts::platform_recovery_records::CommittedRevision>,
    pub effect: wefton_contracts::platform_recovery_records::EffectEvidence,
    pub requested: ModelFlags,
}

pub fn commit_dispatch_intent(
    journal: &crate::tasks_messages::recovery_journal::RecoveryJournal,
    intent: &crate::tasks_messages::recovery_journal::DispatchIntent,
) -> Result<
    wefton_contracts::platform_recovery_records::CommittedRevision,
    wefton_foundation::core_error::WeftonError,
> {
    if intent.attempt_id.is_empty() {
        return Err(input_err("dispatch intent attempt id is required"));
    }
    let fields = encode_dispatch(intent);
    let id = dispatch_id(&intent.attempt_id);
    let store = journal._state.store();
    let failure = store.get(super::route_owner::WAKE_FAILURES, &intent.message_id)?;
    let revision = match store.get(COLLECTION, &id)? {
        Some(current) => {
            let previous = decode_dispatch(&current)?;
            if previous.owner_epoch > intent.owner_epoch
                || previous.effect != EffectEvidence::NotSent
            {
                return Err(conflict_err(
                    "dispatch intent is stale or has recorded effect",
                ));
            }
            if let Some(failure) = failure {
                let revision = current
                    .version
                    .checked_add(1)
                    .ok_or_else(|| conflict_err("journal record revision overflow"))?;
                commit_intent_and_clear_failure(
                    store,
                    AuditedChange::Replace {
                        collection: COLLECTION.into(),
                        record: StoredRecord { fields, ..current },
                    },
                    failure,
                )?;
                revision
            } else {
                update_record(store, &id, current.version, fields)?
            }
        }
        None => {
            if let Some(failure) = failure {
                commit_intent_and_clear_failure(
                    store,
                    AuditedChange::Insert {
                        collection: COLLECTION.into(),
                        record: InsertRecord {
                            id: id.clone(),
                            fields,
                        },
                    },
                    failure,
                )?;
                1
            } else {
                insert_record(store, &id, fields)?
            }
        }
    };
    Ok(committed_revision(&id, revision))
}

fn commit_intent_and_clear_failure(
    store: &dyn StorePort,
    intent: AuditedChange,
    failure: StoredRecord,
) -> Result<(), WeftonError> {
    store.commit_batch(&[
        intent,
        AuditedChange::Delete {
            collection: super::route_owner::WAKE_FAILURES.into(),
            id: failure.id,
            version: failure.version,
        },
    ])?;
    Ok(())
}

pub fn record_effect(
    journal: &crate::tasks_messages::recovery_journal::RecoveryJournal,
    attempt_id: &str,
    effect: wefton_contracts::platform_recovery_records::EffectEvidence,
) -> Result<
    wefton_contracts::platform_recovery_records::CommittedRevision,
    wefton_foundation::core_error::WeftonError,
> {
    record_effect_with(journal, attempt_id, effect, None)
}

pub fn record_effect_with(
    journal: &RecoveryJournal,
    attempt_id: &str,
    effect: wefton_contracts::platform_recovery_records::EffectEvidence,
    accepted: Option<wefton_state_ports::store::AuditedChange>,
) -> Result<wefton_contracts::platform_recovery_records::CommittedRevision, WeftonError> {
    if attempt_id.is_empty() {
        return Err(input_err("attempt id is required"));
    }
    let id = dispatch_id(attempt_id);
    let store = journal._state.store();
    let Some(current) = store.get(COLLECTION, &id)? else {
        return Err(not_found_err("dispatch intent record is missing"));
    };
    let previous = decode_dispatch(&current)?;
    if previous.effect != EffectEvidence::NotSent && effect == EffectEvidence::NotSent {
        return Err(conflict_err("effect evidence cannot be downgraded"));
    }
    let mut fields = current.fields;
    put(&mut fields, "send_state", text(send_state(&effect)));
    put(&mut fields, "effect", text(effect_wire(&effect)));
    let revision = if let Some(accepted) = accepted {
        use wefton_state_ports::store::AuditedChange;
        let revision = current
            .version
            .checked_add(1)
            .ok_or_else(|| conflict_err("journal record revision overflow"))?;
        let record = StoredRecord { fields, ..current };
        store.commit_batch(&[
            AuditedChange::Replace {
                collection: COLLECTION.into(),
                record,
            },
            accepted,
        ])?;
        revision
    } else {
        update_record(store, &id, current.version, fields)?
    };
    Ok(committed_revision(&id, revision))
}

pub fn dispatch_intents(
    journal: &crate::tasks_messages::recovery_journal::RecoveryJournal,
    work_ids: &[String],
) -> Result<
    Vec<crate::tasks_messages::recovery_journal::DispatchIntent>,
    wefton_foundation::core_error::WeftonError,
> {
    let store = journal._state.store();
    let rows = store.list(COLLECTION, &|rec| {
        is_kind(rec, KIND_DISPATCH) && any_dispatch_match(rec, work_ids)
    })?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(decode_dispatch(&row)?);
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq)]
pub struct StagedReply {
    pub reply: wefton_contracts::proto_envelope::Envelope,
    pub request_id: String,
    pub run_id: String,
    pub owner_epoch: u64,
    /// Set once the staged reply has been committed to the visible result by
    /// recovery. Fresh rows staged by a runner always carry `false`; only
    /// [`finalize_staged_reply`] flips the stored flag, under a version check.
    pub finalized: bool,
}

pub fn stage_reply(
    journal: &crate::tasks_messages::recovery_journal::RecoveryJournal,
    reply: &crate::tasks_messages::recovery_journal::StagedReply,
) -> Result<
    wefton_contracts::platform_recovery_records::CommittedRevision,
    wefton_foundation::core_error::WeftonError,
> {
    if reply.request_id.is_empty() {
        return Err(input_err("staged reply request id is required"));
    }
    if reply.reply.project_id.is_empty() {
        return Err(input_err("staged reply project id is required"));
    }
    check_binding(journal, &reply.reply.project_id, "staged reply")?;
    let fields = encode_staged(reply);
    let id = staged_id(&reply.request_id);
    let store = journal._state.store();
    let revision = match store.get(COLLECTION, &id)? {
        Some(current) => {
            let previous = decode_staged(&current)?;
            if previous.reply.project_id != reply.reply.project_id
                || previous.owner_epoch > reply.owner_epoch
            {
                return Err(conflict_err("staged reply project or epoch conflict"));
            }
            if previous.finalized {
                // A finalized row was already committed to the visible result.
                // Re-staging identical content is a harmless replay; anything
                // else conflicts so a committed reply is never overwritten.
                if previous.reply != reply.reply
                    || previous.run_id != reply.run_id
                    || previous.owner_epoch != reply.owner_epoch
                {
                    return Err(conflict_err("staged reply is already finalized"));
                }
                return Ok(committed_revision(&id, current.version));
            }
            update_record(store, &id, current.version, fields)?
        }
        None => insert_record(store, &id, fields)?,
    };
    Ok(committed_revision(&id, revision))
}

/// Lists every staged reply whose request, run or addressed message matches
/// `work`, regardless of project. Recovery resolves the project from each
/// returned row.
pub fn staged_for_work(
    journal: &crate::tasks_messages::recovery_journal::RecoveryJournal,
    work: &str,
) -> Result<
    Vec<crate::tasks_messages::recovery_journal::StagedReply>,
    wefton_foundation::core_error::WeftonError,
> {
    if work.is_empty() {
        return Err(input_err("work id is required"));
    }
    let store = journal._state.store();
    let rows = super::route_owner::bounded(
        store,
        COLLECTION,
        &|rec| is_kind(rec, KIND_STAGED) && staged_matches(rec, work),
        1024,
    )?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(decode_staged(&row).map_err(|mut error| {
            error
                .details
                .entry("reason".into())
                .or_insert_with(|| text("reply_stage_unreadable"));
            error
        })?);
    }
    Ok(out)
}

/// Marks the staged reply for `request_id` as committed to the visible
/// result. Idempotent: a row that is already finalized reports its current
/// revision. A version conflict retries once from a fresh snapshot so two
/// owners racing the same commit converge instead of duplicating it.
pub fn finalize_staged_reply(
    journal: &crate::tasks_messages::recovery_journal::RecoveryJournal,
    request_id: &str,
) -> Result<
    wefton_contracts::platform_recovery_records::CommittedRevision,
    wefton_foundation::core_error::WeftonError,
> {
    if request_id.is_empty() {
        return Err(input_err("staged reply request id is required"));
    }
    let id = staged_id(request_id);
    let store = journal._state.store();
    let finalize = |fields: &mut std::collections::BTreeMap<
        String,
        wefton_foundation::core_error::JsonValue,
    >| {
        put(fields, "staged_finalized", JsonValue::Bool(true));
    };
    for _ in 0..2 {
        let Some(current) = store.get(COLLECTION, &id)? else {
            return Err(not_found_err("staged reply is missing"));
        };
        if decode_staged(&current)?.finalized {
            return Ok(committed_revision(&id, current.version));
        }
        let mut fields = current.fields.clone();
        finalize(&mut fields);
        match update_record(store, &id, current.version, fields) {
            Ok(revision) => return Ok(committed_revision(&id, revision)),
            Err(error) if error.code == wefton_foundation::core_error::ErrorCode::Conflict => {
                continue;
            }
            Err(error) => return Err(error),
        }
    }
    Err(conflict_err("staged reply finalize contention"))
}

pub fn staged_replies(
    journal: &crate::tasks_messages::recovery_journal::RecoveryJournal,
    project_id: &str,
) -> Result<
    Vec<crate::tasks_messages::recovery_journal::StagedReply>,
    wefton_foundation::core_error::WeftonError,
> {
    if project_id.is_empty() {
        return Err(input_err("project id is required"));
    }
    check_binding(journal, project_id, "staged reply query")?;
    let store = journal._state.store();
    let rows = store.list(COLLECTION, &|rec| {
        is_kind(rec, KIND_STAGED) && matches_field(rec, "project_id", project_id)
    })?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(decode_staged(&row)?);
    }
    Ok(out)
}

#[path = "recovery_journal_flush.rs"]
mod flush;
pub use flush::{
    ATTEMPT_NOT_CURRENT, flush_bound_ms, flush_journal, local_write_bound_ms,
    suspend_flush_bound_ms,
};

fn is_kind(record: &StoredRecord, kind: &str) -> bool {
    matches_field(record, KIND, kind)
}

fn any_dispatch_match(record: &StoredRecord, work_ids: &[String]) -> bool {
    for work in work_ids {
        if dispatch_matches(record, work) {
            return true;
        }
    }
    false
}

fn dispatch_matches(record: &StoredRecord, work: &str) -> bool {
    if !is_kind(record, KIND_DISPATCH) {
        return false;
    }
    matches_field(record, "message_id", work)
        || matches_field(record, "request_id", work)
        || matches_field(record, "run_id", work)
        || matches_field(record, "turn_id", work)
        || matches_field(record, "attempt_id", work)
}

/// Secondary evidence can associate a damaged row with work to hold.
/// Never use it to fill in a missing message id for settlement.
pub(super) fn addresses(record: &StoredRecord, work: &str) -> bool {
    matches_field(record, "message_id", work)
        || matches!(record.fields.get("envelope"), Some(JsonValue::Object(fields))
            if matches!(fields.get("message_id"), Some(JsonValue::String(id)) if id == work))
}

/// Read failures prevent a decision. Keep decoding separate so bad evidence
/// for one work id cannot abort decisions about other ids in the same pass.
pub(super) fn work_rows(
    journal: &RecoveryJournal,
    work: &str,
) -> Result<Vec<StoredRecord>, WeftonError> {
    super::route_owner::bounded(
        journal._state.store(),
        COLLECTION,
        &|row| dispatch_matches(row, work) || staged_matches(row, work),
        1024,
    )
}

fn staged_matches(record: &StoredRecord, work: &str) -> bool {
    if !is_kind(record, KIND_STAGED) {
        return false;
    }
    matches_field(record, "request_id", work)
        || matches_field(record, "run_id", work)
        || addresses(record, work)
}

fn matches_field(record: &StoredRecord, key: &str, value: &str) -> bool {
    record.fields.get(key) == Some(&JsonValue::String(value.to_string()))
}

fn dispatch_id(attempt_id: &str) -> String {
    format!("dispatch:{attempt_id}")
}

pub(crate) fn staged_id(request_id: &str) -> String {
    format!("staged:{request_id}")
}

fn committed_revision(record_ref: &str, revision: u64) -> CommittedRevision {
    CommittedRevision {
        owner_area: OWNER_AREA.to_string(),
        record_ref: record_ref.to_string(),
        revision,
    }
}

fn insert_record(
    store: &dyn StorePort,
    id: &str,
    fields: BTreeMap<String, JsonValue>,
) -> Result<u64, WeftonError> {
    let record = InsertRecord {
        id: id.to_string(),
        fields,
    };
    Ok(store.insert(COLLECTION, &record)?.value.version)
}

fn update_record(
    store: &dyn StorePort,
    id: &str,
    expected_version: u64,
    fields: BTreeMap<String, JsonValue>,
) -> Result<u64, WeftonError> {
    let mut mutator = move |rec: &mut StoredRecord| -> Result<Option<StoredRecord>, WeftonError> {
        if rec.version != expected_version {
            return Err(conflict_err("journal record revision conflict"));
        }
        Ok(Some(StoredRecord {
            id: rec.id.clone(),
            version: rec.version,
            fields: fields.clone(),
        }))
    };
    let commit: DurableCommit<StoredRecord> =
        store.update(COLLECTION, id, Some(expected_version), &mut mutator)?;
    Ok(commit.value.version)
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn unsigned(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn put(map: &mut BTreeMap<String, JsonValue>, key: &str, value: JsonValue) {
    map.insert(key.to_string(), value);
}

fn encode_dispatch(intent: &DispatchIntent) -> BTreeMap<String, JsonValue> {
    let record_ref = dispatch_id(&intent.attempt_id);
    let mut fields = BTreeMap::new();
    put(&mut fields, "journal_format", unsigned(2));
    put(&mut fields, KIND, text(KIND_DISPATCH));
    put(&mut fields, "record_ref", text(&record_ref));
    put(&mut fields, "message_id", text(&intent.message_id));
    put(&mut fields, "request_id", text(&intent.request_id));
    put(&mut fields, "run_id", text(&intent.run_id));
    put(&mut fields, "turn_id", text(&intent.turn_id));
    put(&mut fields, "attempt_id", text(&intent.attempt_id));
    put(&mut fields, "owner_epoch", unsigned(intent.owner_epoch));
    put(&mut fields, "send_state", text(send_state(&intent.effect)));
    put(&mut fields, "effect", text(effect_wire(&intent.effect)));
    let revisions = encode_revisions(&intent.revisions);
    put(&mut fields, "revisions", JsonValue::Array(revisions));
    intent.requested.write_fields(&mut fields);
    fields
}

fn send_state(effect: &EffectEvidence) -> &'static str {
    match effect {
        EffectEvidence::NotSent => "intent",
        EffectEvidence::Unknown => "sending",
        other => effect_wire(other),
    }
}

pub fn journal_format(row: &StoredRecord) -> u64 {
    match row.fields.get("journal_format") {
        None => 1,
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
        _ => 0,
    }
}

fn check_format(row: &StoredRecord) -> Result<(), WeftonError> {
    match journal_format(row) {
        1 | 2 => Ok(()),
        _ => Err(WeftonError {
            code:ErrorCode::Unsupported,
            message:"Held: the recovery record uses a newer or unknown format. / 已暫停：復原紀錄的格式較新或無法辨識。".into(),
            details:[("reason".into(),text("recovery_journal_format_unknown"))].into(),
        }),
    }
}

pub(crate) fn decode_dispatch(record: &StoredRecord) -> Result<DispatchIntent, WeftonError> {
    check_format(record)?;
    let attempt_id = required_string(record, "attempt_id")?;
    let mut effect = decode_effect(record)?;
    if effect == EffectEvidence::NotSent
        && (journal_format(record) != 2 || !matches_field(record, "send_state", "intent"))
    {
        effect = EffectEvidence::Unknown;
    }
    Ok(DispatchIntent {
        message_id: string_field(&record.fields, "message_id")?,
        request_id: string_field(&record.fields, "request_id")?,
        run_id: string_field(&record.fields, "run_id")?,
        turn_id: string_field(&record.fields, "turn_id")?,
        attempt_id,
        owner_epoch: required_u64(record, "owner_epoch")?,
        revisions: decode_revisions(record)?,
        effect,
        requested: ModelFlags::from_record(record),
    })
}

fn encode_staged(reply: &StagedReply) -> BTreeMap<String, JsonValue> {
    let env = &reply.reply;
    let record_ref = staged_id(&reply.request_id);
    let mut fields = BTreeMap::new();
    put(&mut fields, "journal_format", unsigned(2));
    put(&mut fields, KIND, text(KIND_STAGED));
    put(&mut fields, "record_ref", text(&record_ref));
    put(&mut fields, "project_id", text(&env.project_id));
    put(&mut fields, "message_id", text(&env.message_id));
    put(&mut fields, "request_id", text(&reply.request_id));
    put(&mut fields, "run_id", text(&reply.run_id));
    put(&mut fields, "owner_epoch", unsigned(reply.owner_epoch));
    put(
        &mut fields,
        "staged_finalized",
        JsonValue::Bool(reply.finalized),
    );
    let envelope = encode_envelope(env);
    put(&mut fields, "envelope", JsonValue::Object(envelope));
    fields
}

pub(crate) fn decode_staged(record: &StoredRecord) -> Result<StagedReply, WeftonError> {
    check_format(record)?;
    let request_id = required_string(record, "request_id")?;
    let run_id = string_field(&record.fields, "run_id")?;
    let owner_epoch = required_u64(record, "owner_epoch")?;
    let envelope = record
        .fields
        .get("envelope")
        .ok_or_else(|| integrity_err("staged reply envelope is missing"))?;
    let reply = decode_envelope(envelope)?;
    if required_string(record, "message_id")? != reply.message_id
        || reply.message_id.trim().is_empty()
    {
        return Err(integrity_err("staged reply message is inconsistent"));
    }
    if required_string(record, "project_id")? != reply.project_id {
        return Err(integrity_err("staged reply project is inconsistent"));
    }
    let finalized = matches!(
        record.fields.get("staged_finalized"),
        Some(JsonValue::Bool(true))
    );
    Ok(StagedReply {
        reply,
        request_id,
        run_id,
        owner_epoch,
        finalized,
    })
}

fn encode_envelope(env: &Envelope) -> BTreeMap<String, JsonValue> {
    let kind = message_type_wire(&env.message_type);
    let priority = priority_wire(&env.priority);
    let mut map = BTreeMap::new();
    put(&mut map, "schema_version", text(&env.schema_version));
    put(&mut map, "message_id", text(&env.message_id));
    put(&mut map, "project_id", text(&env.project_id));
    put(&mut map, "from", text(&env.from));
    put(&mut map, "to", text(&env.to));
    put(&mut map, "message_type", text(kind));
    put(&mut map, "body", JsonValue::Object(env.body.clone()));
    put(&mut map, "idempotency_key", text(&env.idempotency_key));
    if let Some(task_id) = &env.task_id {
        put(&mut map, "task_id", text(task_id));
    }
    if let Some(thread_id) = &env.thread_id {
        put(&mut map, "thread_id", text(thread_id));
    }
    if let Some(correlation_id) = &env.correlation_id {
        put(&mut map, "correlation_id", text(correlation_id));
    }
    put(&mut map, "priority", text(priority));
    let required = JsonValue::Bool(env.response_required);
    put(&mut map, "response_required", required);
    if let Some(policy) = &env.context_policy {
        let wire = context_policy_wire(policy);
        put(&mut map, "context_policy", text(wire));
    }
    map
}

fn decode_envelope(value: &JsonValue) -> Result<Envelope, WeftonError> {
    let obj = match value {
        JsonValue::Object(map) => map,
        _ => return Err(integrity_err("staged reply envelope is unreadable")),
    };
    let message_type = string_field(obj, "message_type")?;
    let priority = string_field(obj, "priority")?;
    let body = match obj.get("body") {
        Some(JsonValue::Object(map)) => map.clone(),
        _ => return Err(integrity_err("staged reply body is unreadable")),
    };
    let context_policy = match obj.get("context_policy") {
        Some(JsonValue::String(policy)) => Some(parse_context_policy(policy)?),
        None => None,
        _ => return Err(integrity_err("context policy is unreadable")),
    };
    Ok(Envelope {
        schema_version: string_field(obj, "schema_version")?,
        message_id: string_field(obj, "message_id")?,
        project_id: string_field(obj, "project_id")?,
        from: string_field(obj, "from")?,
        to: string_field(obj, "to")?,
        message_type: parse_message_type(&message_type)?,
        body,
        idempotency_key: string_field(obj, "idempotency_key")?,
        task_id: optional_checked_string(obj, "task_id")?,
        thread_id: optional_checked_string(obj, "thread_id")?,
        correlation_id: optional_checked_string(obj, "correlation_id")?,
        priority: parse_priority(&priority)?,
        response_required: match obj.get("response_required") {
            Some(JsonValue::Bool(value)) => *value,
            _ => return Err(integrity_err("response required is unreadable")),
        },
        context_policy,
    })
}

fn encode_revisions(revisions: &[CommittedRevision]) -> Vec<JsonValue> {
    let mut out = Vec::with_capacity(revisions.len());
    for rev in revisions {
        let mut map = BTreeMap::new();
        put(&mut map, "owner_area", text(&rev.owner_area));
        put(&mut map, "record_ref", text(&rev.record_ref));
        put(&mut map, "revision", unsigned(rev.revision));
        out.push(JsonValue::Object(map));
    }
    out
}

fn decode_revisions(record: &StoredRecord) -> Result<Vec<CommittedRevision>, WeftonError> {
    let Some(JsonValue::Array(items)) = record.fields.get("revisions") else {
        return Err(integrity_err("dispatch revisions are unreadable"));
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let obj = match item {
            JsonValue::Object(map) => map,
            _ => return Err(integrity_err("dispatch revisions are unreadable")),
        };
        let owner_area = string_field(obj, "owner_area")?;
        let record_ref = string_field(obj, "record_ref")?;
        let revision = match obj.get("revision") {
            Some(JsonValue::Number(JsonNumber::Unsigned(v))) => *v,
            _ => return Err(integrity_err("dispatch revision is unreadable")),
        };
        out.push(CommittedRevision {
            owner_area,
            record_ref,
            revision,
        });
    }
    Ok(out)
}

fn decode_effect(record: &StoredRecord) -> Result<EffectEvidence, WeftonError> {
    let wire = required_string(record, "effect")?;
    parse_effect(wire.as_str())
}

fn effect_wire(effect: &EffectEvidence) -> &'static str {
    match effect {
        EffectEvidence::NotSent => "not_sent",
        EffectEvidence::Accepted => "accepted",
        EffectEvidence::Settled => "settled",
        EffectEvidence::Unknown => "unknown",
    }
}

fn parse_effect(text: &str) -> Result<EffectEvidence, WeftonError> {
    match text {
        "not_sent" => Ok(EffectEvidence::NotSent),
        "accepted" => Ok(EffectEvidence::Accepted),
        "settled" => Ok(EffectEvidence::Settled),
        "unknown" => Ok(EffectEvidence::Unknown),
        _ => Err(integrity_err("effect evidence is unreadable")),
    }
}

fn message_type_wire(kind: &MessageType) -> &'static str {
    match kind {
        MessageType::Info => "INFO",
        MessageType::Question => "QUESTION",
        MessageType::Answer => "ANSWER",
        MessageType::TaskAssign => "TASK_ASSIGN",
        MessageType::TaskResult => "TASK_RESULT",
        MessageType::ReviewRequest => "REVIEW_REQUEST",
        MessageType::ReviewResult => "REVIEW_RESULT",
        MessageType::Blocker => "BLOCKER",
        MessageType::ApprovalRequest => "APPROVAL_REQUEST",
        MessageType::Cancel => "CANCEL",
        MessageType::Heartbeat => "HEARTBEAT",
        MessageType::Handoff => "HANDOFF",
    }
}

fn parse_message_type(text: &str) -> Result<MessageType, WeftonError> {
    match text {
        "INFO" => Ok(MessageType::Info),
        "QUESTION" => Ok(MessageType::Question),
        "ANSWER" => Ok(MessageType::Answer),
        "TASK_ASSIGN" => Ok(MessageType::TaskAssign),
        "TASK_RESULT" => Ok(MessageType::TaskResult),
        "REVIEW_REQUEST" => Ok(MessageType::ReviewRequest),
        "REVIEW_RESULT" => Ok(MessageType::ReviewResult),
        "BLOCKER" => Ok(MessageType::Blocker),
        "APPROVAL_REQUEST" => Ok(MessageType::ApprovalRequest),
        "CANCEL" => Ok(MessageType::Cancel),
        "HEARTBEAT" => Ok(MessageType::Heartbeat),
        "HANDOFF" => Ok(MessageType::Handoff),
        _ => Err(integrity_err("message type is unreadable")),
    }
}

fn priority_wire(priority: &MessagePriority) -> &'static str {
    match priority {
        MessagePriority::Low => "low",
        MessagePriority::Normal => "normal",
        MessagePriority::High => "high",
        MessagePriority::Urgent => "urgent",
    }
}

fn parse_priority(text: &str) -> Result<MessagePriority, WeftonError> {
    match text {
        "low" => Ok(MessagePriority::Low),
        "normal" => Ok(MessagePriority::Normal),
        "high" => Ok(MessagePriority::High),
        "urgent" => Ok(MessagePriority::Urgent),
        _ => Err(integrity_err("priority is unreadable")),
    }
}

fn context_policy_wire(policy: &ContextPolicy) -> &'static str {
    match policy {
        ContextPolicy::Continue => "continue",
        ContextPolicy::Compact => "compact",
        ContextPolicy::Fresh => "fresh",
    }
}

fn parse_context_policy(text: &str) -> Result<ContextPolicy, WeftonError> {
    match text {
        "continue" => Ok(ContextPolicy::Continue),
        "compact" => Ok(ContextPolicy::Compact),
        "fresh" => Ok(ContextPolicy::Fresh),
        _ => Err(integrity_err("context policy is unreadable")),
    }
}

fn string_field(map: &BTreeMap<String, JsonValue>, key: &str) -> Result<String, WeftonError> {
    match map.get(key) {
        Some(JsonValue::String(text)) => Ok(text.clone()),
        _ => Err(integrity_err("journal field is unreadable")),
    }
}

fn optional_string(map: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match map.get(key) {
        Some(JsonValue::String(text)) => Some(text.clone()),
        _ => None,
    }
}

fn optional_checked_string(
    map: &BTreeMap<String, JsonValue>,
    key: &str,
) -> Result<Option<String>, WeftonError> {
    match map.get(key) {
        None => Ok(None),
        Some(JsonValue::String(value)) => Ok(Some(value.clone())),
        _ => Err(integrity_err("optional journal field is unreadable")),
    }
}

fn required_string(record: &StoredRecord, key: &str) -> Result<String, WeftonError> {
    match record.fields.get(key) {
        Some(JsonValue::String(text)) if !text.is_empty() => Ok(text.clone()),
        Some(JsonValue::String(_)) => Err(integrity_err("journal field is empty")),
        _ => Err(integrity_err("journal field is missing")),
    }
}

fn required_u64(record: &StoredRecord, key: &str) -> Result<u64, WeftonError> {
    match record.fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Ok(*value),
        _ => Err(integrity_err("journal field is unreadable")),
    }
}

fn input_err(message: &str) -> WeftonError {
    wefton_error(
        ErrorCode::InvalidInput,
        message,
        &BTreeMap::new(),
        &held_value_registry(),
    )
}

fn forbidden_err(message: &str) -> WeftonError {
    wefton_error(
        ErrorCode::Forbidden,
        message,
        &BTreeMap::new(),
        &held_value_registry(),
    )
}

fn not_found_err(message: &str) -> WeftonError {
    wefton_error(
        ErrorCode::NotFound,
        message,
        &BTreeMap::new(),
        &held_value_registry(),
    )
}

fn integrity_err(message: &str) -> WeftonError {
    wefton_error(
        ErrorCode::IntegrityFailure,
        message,
        &BTreeMap::new(),
        &held_value_registry(),
    )
}

fn conflict_err(message: &str) -> WeftonError {
    wefton_error(
        ErrorCode::Conflict,
        message,
        &BTreeMap::new(),
        &held_value_registry(),
    )
}
