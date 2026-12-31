use std::collections::BTreeMap;

use wefton_contracts::platform_records::interface_revision;
use wefton_contracts::platform_tree_records::{WorkClaimResult, WorkClaimStatus, WorkIdentity};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord, work_claim::claim_fields};

const SCOPE_COLLECTION: &str = "recovery_work_scope";
const CLAIM_COLLECTION: &str = "recovery_dispatch_claims";

fn invalid_input(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

fn integrity_failure(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

fn scope_key(identity: &WorkIdentity) -> String {
    format!(
        "{}/{}/{}",
        identity.project_id, identity.agent_id, identity.run_id
    )
}

fn field_u64(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<u64> {
    match fields.get(key)? {
        JsonValue::Number(JsonNumber::Unsigned(value)) => Some(*value),
        JsonValue::Number(JsonNumber::Signed(value)) if *value >= 0 => Some(*value as u64),
        _ => None,
    }
}

fn field_text(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match fields.get(key) {
        Some(JsonValue::String(text)) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

fn validate_identity(identity: &WorkIdentity) -> Result<(), WeftonError> {
    if identity.project_id.is_empty()
        || identity.agent_id.is_empty()
        || identity.run_id.is_empty()
        || identity.attempt_id.is_empty()
        || identity.request_id.is_empty()
        || identity.session_id.is_empty()
    {
        return Err(invalid_input(
            "work identity requires project, agent, run, session, request and attempt ids",
        ));
    }
    Ok(())
}

struct ScopeState {
    owner_epoch: u64,
    durable_revision: u64,
    active_attempt_id: Option<String>,
    version: u64,
    claim_intent: Option<BTreeMap<String, JsonValue>>,
}

fn read_scope(store: &dyn StorePort, key: &str) -> Result<Option<ScopeState>, WeftonError> {
    let Some(record) = store.get(SCOPE_COLLECTION, key)? else {
        return Ok(None);
    };
    let Some(owner_epoch) = field_u64(&record.fields, "ownerEpoch") else {
        return Err(integrity_failure(
            "recovery scope record missing ownerEpoch",
        ));
    };
    let durable_revision = field_u64(&record.fields, "durableRevision").unwrap_or(1);
    let active_attempt_id = field_text(&record.fields, "activeAttemptId");
    let claim_intent = match record.fields.get("claimIntent") {
        Some(JsonValue::Object(fields)) => Some(fields.clone()),
        _ => None,
    };
    Ok(Some(ScopeState {
        owner_epoch,
        durable_revision,
        active_attempt_id,
        version: record.version,
        claim_intent,
    }))
}

pub(crate) fn current_epoch(
    store: &dyn StorePort,
    identity: &WorkIdentity,
) -> Result<u64, WeftonError> {
    current_epoch_for(
        store,
        &identity.project_id,
        &identity.agent_id,
        &identity.run_id,
    )
}

pub(crate) fn current_epoch_for(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    run: &str,
) -> Result<u64, WeftonError> {
    if project.is_empty() || agent.is_empty() || run.is_empty() {
        return Err(invalid_input("work scope identity is required"));
    }
    let key = format!("{project}/{agent}/{run}");
    let Some(record) = store.get(SCOPE_COLLECTION, &key)? else {
        return Ok(1);
    };
    field_u64(&record.fields, "ownerEpoch").ok_or_else(|| WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "recovery scope record is invalid".into(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("recovery_scope_record_invalid".into()),
        )]),
    })
}

fn scope_fields(state: &ScopeState) -> BTreeMap<String, JsonValue> {
    let mut fields = BTreeMap::new();
    fields.insert(
        "ownerEpoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(state.owner_epoch)),
    );
    fields.insert(
        "durableRevision".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(state.durable_revision)),
    );
    if let Some(attempt) = &state.active_attempt_id {
        fields.insert(
            "activeAttemptId".to_string(),
            JsonValue::String(attempt.clone()),
        );
    }
    if let Some(intent) = &state.claim_intent {
        fields.insert("claimIntent".to_string(), JsonValue::Object(intent.clone()));
    }
    fields
}

fn replacement(
    record: &StoredRecord,
    fields: BTreeMap<String, JsonValue>,
) -> Result<Option<StoredRecord>, WeftonError> {
    Ok(Some(StoredRecord {
        id: record.id.clone(),
        version: record.version,
        fields,
    }))
}

fn result_from(
    identity: &WorkIdentity,
    status: WorkClaimStatus,
    owner_epoch: u64,
    durable_revision: u64,
) -> WorkClaimResult {
    WorkClaimResult {
        interface_revision: interface_revision(),
        schema_version: identity.schema_version,
        request_id: identity.request_id.clone(),
        scope: identity.scope.clone(),
        reason_code: identity.reason_code.clone(),
        status,
        identity: identity.clone(),
        owner_epoch,
        durable_revision,
    }
}

fn fencing_status(
    identity: &WorkIdentity,
    scope: &Option<ScopeState>,
) -> (WorkClaimStatus, u64, u64) {
    let (current_epoch, durable_revision, active_attempt) = match scope {
        Some(state) => (
            state.owner_epoch,
            state.durable_revision,
            state.active_attempt_id.clone(),
        ),
        None => (identity.owner_epoch, 0, None),
    };
    if identity.owner_epoch < current_epoch {
        return (WorkClaimStatus::Conflict, current_epoch, durable_revision);
    }
    if let Some(active) = active_attempt {
        if identity.owner_epoch != current_epoch {
            return (WorkClaimStatus::Conflict, current_epoch, durable_revision);
        }
        if active == identity.attempt_id {
            return (
                WorkClaimStatus::Existing,
                current_epoch.max(identity.owner_epoch),
                durable_revision,
            );
        }
        return (
            WorkClaimStatus::Conflict,
            current_epoch.max(identity.owner_epoch),
            durable_revision,
        );
    }
    (
        WorkClaimStatus::Claimed,
        current_epoch.max(identity.owner_epoch),
        durable_revision,
    )
}

pub fn verify_claimed_work(
    identity: &WorkIdentity,
    store: &dyn StorePort,
) -> Result<bool, WeftonError> {
    validate_identity(identity)?;
    let key = scope_key(identity);
    let Some(before) = read_scope(store, &key)? else {
        return Ok(false);
    };
    if before.owner_epoch != identity.owner_epoch
        || before.active_attempt_id.as_deref() != Some(identity.attempt_id.as_str())
    {
        return Ok(false);
    }
    let Some(claim) = store.get(CLAIM_COLLECTION, &identity.attempt_id)? else {
        return Ok(false);
    };
    if claim.fields != claim_fields(identity) {
        return Ok(false);
    }
    let Some(after) = read_scope(store, &key)? else {
        return Ok(false);
    };
    Ok(before.version == after.version
        && after.owner_epoch == identity.owner_epoch
        && after.active_attempt_id.as_deref() == Some(identity.attempt_id.as_str()))
}

/// Give a claimed attempt back when no process started for it, so the next attempt on the run
/// can claim it. Only the holding attempt can; returns whether it was released.
pub fn release_claim(identity: &WorkIdentity, store: &dyn StorePort) -> Result<bool, WeftonError> {
    validate_identity(identity)?;
    let key = scope_key(identity);
    let Some(scope) = read_scope(store, &key)? else {
        return Ok(false);
    };
    if scope.owner_epoch != identity.owner_epoch
        || scope.active_attempt_id.as_deref() != Some(identity.attempt_id.as_str())
    {
        return Ok(false);
    }
    let claim = store.get(CLAIM_COLLECTION, &identity.attempt_id)?;
    if claim
        .as_ref()
        .is_some_and(|record| record.fields != claim_fields(identity))
    {
        return Ok(false);
    }
    if active_hold(store, &scope)? {
        return Ok(false);
    }
    let cleared = ScopeState {
        owner_epoch: scope.owner_epoch,
        durable_revision: scope.durable_revision,
        active_attempt_id: None,
        version: scope.version,
        claim_intent: None,
    };
    let fields = scope_fields(&cleared);
    let mut mutate = |record: &mut StoredRecord| replacement(record, fields.clone());
    store.update(SCOPE_COLLECTION, &key, Some(scope.version), &mut mutate)?;
    if let Some(record) = claim {
        store.delete(CLAIM_COLLECTION, &identity.attempt_id, Some(record.version))?;
    }
    Ok(true)
}

/// Clear the run's active attempt (another one of the same owner epoch) so `identity` can claim
/// the run. Only with the agent's lifecycle claim held, which every live attempt holds.
pub fn take_over_ended_attempt(
    identity: &WorkIdentity,
    store: &dyn StorePort,
) -> Result<bool, WeftonError> {
    validate_identity(identity)?;
    let key = scope_key(identity);
    let Some(scope) = read_scope(store, &key)? else {
        return Ok(false);
    };
    if scope.owner_epoch != identity.owner_epoch
        || scope.active_attempt_id.is_none()
        || scope.active_attempt_id.as_deref() == Some(identity.attempt_id.as_str())
    {
        return Ok(false);
    }
    let cleared = ScopeState {
        owner_epoch: scope.owner_epoch,
        durable_revision: scope.durable_revision,
        active_attempt_id: None,
        version: scope.version,
        claim_intent: None,
    };
    let fields = scope_fields(&cleared);
    let mut mutate = |record: &mut StoredRecord| replacement(record, fields.clone());
    store.update(SCOPE_COLLECTION, &key, Some(scope.version), &mut mutate)?;
    Ok(true)
}

pub fn fence_owner_epoch(
    _identity: &wefton_contracts::platform_tree_records::WorkIdentity,
    _store: &dyn wefton_state_ports::store::StorePort,
) -> Result<
    wefton_contracts::platform_tree_records::WorkClaimResult,
    wefton_foundation::core_error::WeftonError,
> {
    validate_identity(_identity)?;
    let key = scope_key(_identity);
    let scope = read_scope(_store, &key)?;
    let (status, owner_epoch, durable_revision) = fencing_status(_identity, &scope);
    Ok(result_from(
        _identity,
        status,
        owner_epoch,
        durable_revision,
    ))
}

pub fn claim_work(
    _identity: &wefton_contracts::platform_tree_records::WorkIdentity,
    _store: &dyn wefton_state_ports::store::StorePort,
) -> Result<
    wefton_contracts::platform_tree_records::WorkClaimResult,
    wefton_foundation::core_error::WeftonError,
> {
    validate_identity(_identity)?;
    // A concurrent claimant must wait until both the scope and claim writes
    // finish before it can treat an intent without a claim row as abandoned.
    let claim_lock = _store.acquire_file_lock(
        std::path::Path::new("locks/recovery-claim.lock"),
        &wefton_state_ports::store::default_lock_options(),
    )?;
    let outcome = claim_locked(_identity, _store);
    let released = claim_lock.release();
    let result = outcome?;
    released?;
    Ok(result)
}

fn claim_locked(
    _identity: &WorkIdentity,
    _store: &dyn StorePort,
) -> Result<WorkClaimResult, WeftonError> {
    let key = scope_key(_identity);
    let scope = read_scope(_store, &key)?;
    let (mut status, owner_epoch, durable_revision) = fencing_status(_identity, &scope);
    if owner_epoch == _identity.owner_epoch
        && scope
            .as_ref()
            .is_some_and(|s| s.active_attempt_id.is_some())
    {
        ensure_run_available(
            _store,
            &_identity.project_id,
            &_identity.agent_id,
            &_identity.run_id,
        )?;
    }
    if status == WorkClaimStatus::Conflict
        && owner_epoch == _identity.owner_epoch
        && let Some(scope) = &scope
        && let Some(active) = scope.active_attempt_id.as_deref()
        && let Some(intent) = &scope.claim_intent
        && field_text(intent, "attemptId").as_deref() == Some(active)
        && _store.get(CLAIM_COLLECTION, active)?.is_none()
    {
        status = WorkClaimStatus::Claimed;
    }
    if status == WorkClaimStatus::Existing {
        let expected = claim_fields(_identity);
        match _store.get(CLAIM_COLLECTION, &_identity.attempt_id)? {
            Some(record) if record.fields == expected => {}
            None if scope.as_ref().and_then(|state| state.claim_intent.as_ref())
                == Some(&expected) =>
            {
                let record = InsertRecord {
                    id: _identity.attempt_id.clone(),
                    fields: expected,
                };
                drop(_store.insert(CLAIM_COLLECTION, &record)?);
            }
            _ => {
                return Ok(result_from(
                    _identity,
                    WorkClaimStatus::Unconfirmed,
                    owner_epoch,
                    durable_revision,
                ));
            }
        }
    }
    if status != WorkClaimStatus::Claimed {
        return Ok(result_from(
            _identity,
            status,
            owner_epoch,
            durable_revision,
        ));
    }

    if let Some(record) = _store.get(CLAIM_COLLECTION, &_identity.attempt_id)? {
        let status = if record.fields == claim_fields(_identity) {
            WorkClaimStatus::Existing
        } else {
            WorkClaimStatus::Unconfirmed
        };
        return Ok(result_from(
            _identity,
            status,
            owner_epoch,
            durable_revision,
        ));
    }

    let next_revision = durable_revision.saturating_add(1);
    let scope_state = ScopeState {
        owner_epoch: owner_epoch.max(_identity.owner_epoch),
        durable_revision: next_revision,
        active_attempt_id: Some(_identity.attempt_id.clone()),
        version: 0,
        claim_intent: Some(claim_fields(_identity)),
    };

    if scope.is_none() {
        let record = InsertRecord {
            id: key.clone(),
            fields: scope_fields(&scope_state),
        };
        drop(_store.insert(SCOPE_COLLECTION, &record)?);
    } else {
        let fields = scope_fields(&scope_state);
        let mut mutate = |record: &mut StoredRecord| replacement(record, fields.clone());
        drop(_store.update(
            SCOPE_COLLECTION,
            &key,
            scope.as_ref().map(|state| state.version),
            &mut mutate,
        )?);
    }

    let record = InsertRecord {
        id: _identity.attempt_id.clone(),
        fields: claim_fields(_identity),
    };
    drop(_store.insert(CLAIM_COLLECTION, &record)?);

    Ok(result_from(
        _identity,
        WorkClaimStatus::Claimed,
        scope_state.owner_epoch,
        next_revision,
    ))
}

pub(crate) fn recovery_claim(
    store: &dyn StorePort,
    project: &str,
    work: &str,
    attempt: Option<&str>,
) -> Result<Option<WorkIdentity>, WeftonError> {
    let claims = store.list(CLAIM_COLLECTION, &|row| {
        let Some(JsonValue::Array(ids)) = row.fields.get("requestMessageIds") else {
            return false;
        };
        field_text(&row.fields, "status").as_deref() != Some("retired")
            && attempt.is_none_or(|id| row.id == id)
            && ids
                .iter()
                .any(|v| matches!(v, JsonValue::String(s) if s == work))
    })?;
    let mut active = None;
    for row in claims {
        let Some(identity) = decode_claim(&row) else {
            return Ok(None);
        };
        if identity.project_id != project || identity.attempt_id != row.id {
            return Ok(None);
        }
        if verify_claimed_work(&identity, store)? && active.replace(identity).is_some() {
            return Ok(None);
        }
    }
    Ok(active)
}

pub(crate) fn decode_claim(row: &StoredRecord) -> Option<WorkIdentity> {
    let f = &row.fields;
    if field_text(f, "status").as_deref() == Some("retired") {
        return None;
    }
    let JsonValue::Object(scope) = f.get("scope")? else {
        return None;
    };
    let strings = |name| match f.get(name)? {
        JsonValue::Array(values) => values
            .iter()
            .map(|v| match v {
                JsonValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .collect::<Option<Vec<_>>>(),
        _ => None,
    };
    Some(WorkIdentity {
        interface_revision: field_text(f, "interfaceRevision")?,
        schema_version: field_u64(f, "schemaVersion")?.try_into().ok()?,
        request_id: field_text(f, "requestId")?,
        scope: wefton_contracts::platform_records::PlatformScope {
            os: field_text(scope, "os")?,
            user_identity: field_text(scope, "userIdentity")?,
            data_dir_identity: field_text(scope, "dataDirIdentity")?,
            project_id: field_text(scope, "projectId"),
        },
        reason_code: field_text(f, "reasonCode")?,
        project_id: field_text(f, "projectId")?,
        agent_id: field_text(f, "agentId")?,
        run_id: field_text(f, "runId")?,
        session_id: field_text(f, "sessionId")?,
        turn_id: field_text(f, "turnId"),
        attempt_id: field_text(f, "attemptId")?,
        request_message_ids: strings("requestMessageIds")?,
        task_ids: strings("taskIds")?,
        runtime_id: field_text(f, "runtimeId")?,
        mode: field_text(f, "mode")?,
        context_identity_ref: field_text(f, "contextIdentityRef")?,
        owner_epoch: field_u64(f, "ownerEpoch")?,
        checkpoint_ref: field_text(f, "checkpointRef"),
        stop_intent_revision: field_u64(f, "stopIntentRevision")?,
        predecessor_attempt_id: field_text(f, "predecessorAttemptId"),
    })
}

/// Check the active attempt, never an unrelated historical hold for this run.
pub(crate) fn ensure_run_available(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    run: &str,
) -> Result<(), WeftonError> {
    let Some(scope) = read_scope(store, &format!("{project}/{agent}/{run}"))? else {
        return Ok(());
    };
    if active_hold(store, &scope)? {
        return Err(super::recovery_provider::refusal("recovery_run_held"));
    }
    Ok(())
}

fn active_hold(store: &dyn StorePort, scope: &ScopeState) -> Result<bool, WeftonError> {
    let Some(attempt) = scope.active_attempt_id.as_deref() else {
        return Ok(false);
    };
    // Legacy claims may not carry a repair intent on the scope.
    let row;
    let fields = if let Some(intent) = &scope.claim_intent {
        intent
    } else {
        row = store.get(CLAIM_COLLECTION, attempt)?;
        let Some(claim) = &row else { return Ok(false) };
        &claim.fields
    };
    if let Some(JsonValue::Array(ids)) = fields.get("requestMessageIds") {
        for message in ids {
            if let JsonValue::String(message) = message
                && let Some(hold) = store.get(
                    super::recovery_provider::HOLDS,
                    &format!("hold:{}:{message}", scope.owner_epoch),
                )?
                && field_text(&hold.fields, "attemptRef").as_deref() == Some(attempt)
                && field_text(&hold.fields, "outcome").is_none()
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Read once to select the lifecycle lock, then again under the project lock.
/// The transaction repeats the work fence and version checks.
pub fn held_identity(
    store: &dyn StorePort,
    scope: &wefton_contracts::platform_records::PlatformScope,
    hold: &StoredRecord,
) -> Result<WorkIdentity, WeftonError> {
    use super::recovery_provider::refusal;
    let missing = || refusal("recovery_owner_missing");
    let id = field_text(&hold.fields, "attemptRef").ok_or_else(missing)?;
    let epoch = field_u64(&hold.fields, "epoch").ok_or_else(missing)?;
    let message = field_text(&hold.fields, "work").ok_or_else(missing)?;
    let claim = store.get(CLAIM_COLLECTION, &id)?.ok_or_else(missing)?;
    let work = decode_claim(&claim).ok_or_else(missing)?;
    if work.scope != *scope || scope.project_id.as_ref() != Some(&work.project_id) {
        return Err(refusal("recovery_identity_foreign"));
    }
    if hold.id != format!("hold:{epoch}:{message}")
        || work.attempt_id != id
        || work.request_message_ids != [message]
        || field_text(&hold.fields, "outcome").is_some()
    {
        return Err(missing());
    }
    let active = read_scope(store, &scope_key(&work))?.ok_or_else(missing)?;
    if work.owner_epoch != epoch
        || active.owner_epoch != epoch
        || active.active_attempt_id.as_ref() != Some(&id)
    {
        return Err(refusal("recovery_owner_stale"));
    }
    if claim.fields != claim_fields(&work)
        || active
            .claim_intent
            .as_ref()
            .is_some_and(|intent| *intent != claim.fields)
    {
        return Err(missing());
    }
    Ok(work)
}

pub(crate) fn retire_held(
    store: &dyn StorePort,
    work: &WorkIdentity,
    hold: &StoredRecord,
) -> Result<Vec<wefton_state_ports::store::AuditedChange>, WeftonError> {
    use wefton_state_ports::store::AuditedChange;
    let lost = || super::recovery_provider::refusal("claim_lost");
    let mut scope = store
        .get(SCOPE_COLLECTION, &scope_key(work))?
        .ok_or_else(lost)?;
    let mut claim = store
        .get(CLAIM_COLLECTION, &work.attempt_id)?
        .ok_or_else(lost)?;
    if !verify_claimed_work(work, store)? {
        return Err(lost());
    }
    for name in ["ownerEpoch", "durableRevision"] {
        let next = field_u64(&scope.fields, name)
            .and_then(|n| n.checked_add(1))
            .ok_or_else(lost)?;
        scope
            .fields
            .insert(name.into(), JsonValue::Number(JsonNumber::Unsigned(next)));
    }
    // The transactional fence recognizes explicit null as a lost claim.
    scope
        .fields
        .insert("activeAttemptId".into(), JsonValue::Null);
    scope.fields.remove("claimIntent");
    claim
        .fields
        .insert("status".into(), JsonValue::String("retired".into()));
    for key in ["releaseId", "releaseActor", "releaseReason", "outcome"] {
        claim
            .fields
            .insert(key.into(), hold.fields.get(key).ok_or_else(lost)?.clone());
    }
    Ok(vec![
        wefton_messages::tasks_messages::recovery_ops::recovery_fence(work),
        AuditedChange::Replace {
            collection: SCOPE_COLLECTION.into(),
            record: scope,
        },
        AuditedChange::Replace {
            collection: CLAIM_COLLECTION.into(),
            record: claim,
        },
    ])
}
