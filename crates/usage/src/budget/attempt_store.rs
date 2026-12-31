use super::attempt_map::{AttemptEntry, AttemptKey, AttemptState, PROJECT_CAP};
use super::ledger::validate_project_id;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue as V, WeftonError};
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord, project_lock::ProjectLock};

const COLLECTION: &str = "budget-attempt-map";

pub struct ProjectBindingGuard<'a> {
    store: &'a dyn StorePort,
    lock: ProjectLock,
}

impl<'a> ProjectBindingGuard<'a> {
    pub fn acquire(
        lock_store: &dyn StorePort,
        project_store: &'a dyn StorePort,
        project: &str,
    ) -> Result<Self, WeftonError> {
        validate_project_id(project)?;
        let lock = ProjectLock::acquire(lock_store, project)?;
        Ok(Self {
            store: project_store,
            lock,
        })
    }

    pub fn release(self) -> Result<(), WeftonError> {
        self.lock.release()
    }
}

pub(super) fn check_lock(lock: &ProjectLock, project: &str) -> Result<(), WeftonError> {
    if lock.project() != project {
        return Err(error(
            ErrorCode::InvalidInput,
            "budget_project_lock_mismatch",
        ));
    }
    Ok(())
}

pub fn write_binding_with_held_lock(
    lock: &ProjectLock,
    store: &dyn StorePort,
    proof: &OwnerEvidence,
    notice: &mut FullNotice<'_>,
) -> Result<AttemptEntry, WeftonError> {
    check_lock(lock, &proof.entry.key.project)?;
    let key = id(&proof.entry.key)?;
    let fields = encode(&proof.entry)?;
    let result = put_inner(store, proof, key, fields);
    finish_notice(store, proof, notice, result, |operation| operation())
}

pub fn recover_binding_with_held_lock(
    lock: &ProjectLock,
    store: &dyn StorePort,
    key: &AttemptKey,
) -> Result<Option<AttemptEntry>, WeftonError> {
    check_lock(lock, &key.project)?;
    let id = id(key)?;
    store
        .get(COLLECTION, &id)?
        .map(|row| decode(&row))
        .transpose()
}

/// Resolve retries against the same durable work identity used by the host.
/// A pruned or unreadable binding cannot identify a retry.
pub(crate) fn route_turn_ids(store: &dyn StorePort) -> BTreeMap<AttemptKey, String> {
    let Ok(wefton_state_ports::store::Bounded::Complete(rows)) = store.list_bounded(
        COLLECTION,
        &|row| matches!(row.fields.get("runtime"), Some(V::String(id)) if id == crate::api_route::RUNTIME),
        PROJECT_CAP, PROJECT_CAP + 1,
    ) else {
        return BTreeMap::new();
    };
    rows.iter()
        .filter_map(|row| {
            let entry = decode(row).ok()?;
            Some((entry.key, entry.work.turn_id?))
        })
        .collect()
}

pub(crate) fn list_entries(store: &dyn StorePort) -> Result<Vec<AttemptEntry>, WeftonError> {
    let rows = store.list(COLLECTION, &|_| true)?;
    if rows.len() > PROJECT_CAP {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "budget_attempt_map_too_large",
        ));
    }
    let mut entries = Vec::with_capacity(rows.len());
    for row in &rows {
        entries.push(decode(row)?);
    }
    entries.sort_by_key(|entry| entry.key.clone());
    Ok(entries)
}

pub fn attempts_for_message_with_held_lock(
    lock: &ProjectLock,
    store: &dyn StorePort,
    project: &str,
    runtime: &str,
    agent: &str,
    message: &str,
) -> Result<Vec<AttemptEntry>, WeftonError> {
    check_lock(lock, project)?;
    validate_project_id(project)?;
    if runtime.is_empty() || agent.is_empty() || message.is_empty() {
        return Err(error(ErrorCode::InvalidInput, "budget_attempt_key_invalid"));
    }
    Ok(list_entries(store)?
        .into_iter()
        .filter(|entry| {
            entry.key.project == project
                && entry.key.runtime == runtime
                && entry.key.agent == agent
                && entry.key.message == message
        })
        .collect())
}

pub(crate) fn settle_not_sent_held(
    lock: &ProjectLock,
    store: &dyn StorePort,
    key: &AttemptKey,
    work: &wefton_contracts::platform_tree_records::WorkIdentity,
) -> Result<(), WeftonError> {
    check_lock(lock, &key.project)?;
    let record_id = id(key)?;
    let row = store
        .get(COLLECTION, &record_id)?
        .ok_or_else(|| error(ErrorCode::NotFound, "budget_attempt_missing"))?;
    let current = decode(&row)?;
    if current.work != *work || current.state != AttemptState::New || current.reconciled {
        return Err(error(
            ErrorCode::Conflict,
            "budget_attempt_evidence_changed",
        ));
    }
    let mut next = current.clone();
    next.state = AttemptState::NotSent;
    next.reconciled = true;
    if !current.permits_transition(&next, true) {
        return Err(error(
            ErrorCode::Conflict,
            "budget_attempt_evidence_changed",
        ));
    }
    let fields = encode(&next)?;
    store.update(COLLECTION, &record_id, Some(row.version), &mut |target| {
        target.fields = fields.clone();
        Ok(None)
    })?;
    Ok(())
}

pub fn write_binding_locked(
    guard: &ProjectBindingGuard<'_>,
    proof: &OwnerEvidence,
    notice: &mut FullNotice<'_>,
) -> Result<AttemptEntry, WeftonError> {
    write_binding_with_held_lock(&guard.lock, guard.store, proof, notice)
}

pub fn recover_binding_locked(
    guard: &ProjectBindingGuard<'_>,
    key: &AttemptKey,
) -> Result<Option<AttemptEntry>, WeftonError> {
    recover_binding_with_held_lock(&guard.lock, guard.store, key)
}

fn error(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: "Budget attempt map unavailable".into(),
        details: BTreeMap::from([("reason".into(), V::String(reason.into()))]),
    }
}
pub(super) fn id(key: &AttemptKey) -> Result<String, WeftonError> {
    validate_project_id(&key.project)?;
    if [&key.runtime, &key.agent, &key.message]
        .into_iter()
        .any(String::is_empty)
    {
        return Err(error(ErrorCode::InvalidInput, "budget_attempt_key_invalid"));
    }
    let mut out = String::from("attempt-");
    for part in [&key.project, &key.runtime, &key.agent, &key.message] {
        write!(&mut out, "{}-", part.len()).expect("string");
        for b in part.bytes() {
            write!(&mut out, "{b:02x}").expect("string");
        }
        out.push('-');
    }
    write!(&mut out, "{}", key.attempt).expect("string");
    Ok(out)
}
pub(super) fn encode(entry: &AttemptEntry) -> Result<BTreeMap<String, V>, WeftonError> {
    if entry.work.attempt_id.is_empty() {
        return Err(error(
            ErrorCode::InvalidInput,
            "budget_work_attempt_missing",
        ));
    }
    let end = match entry.window_end {
        None => V::Null,
        Some(value) => {
            let duration = value
                .duration_since(UNIX_EPOCH)
                .map_err(|_| error(ErrorCode::InvalidInput, "budget_window_invalid"))?;
            if duration.subsec_nanos() % 1_000_000 != 0 {
                return Err(error(ErrorCode::InvalidInput, "budget_window_invalid"));
            }
            V::Number(JsonNumber::Unsigned(
                u64::try_from(duration.as_millis())
                    .map_err(|_| error(ErrorCode::InvalidInput, "budget_window_invalid"))?,
            ))
        }
    };
    let state = match entry.state {
        AttemptState::New => "new",
        AttemptState::NotSent => "not_sent",
        AttemptState::Accepted => "accepted",
        AttemptState::Unknown => "unknown",
        AttemptState::Settled => "settled",
    };
    let text = |value: &str| V::String(value.into());
    Ok(BTreeMap::from([
        ("project".into(), text(&entry.key.project)),
        ("runtime".into(), text(&entry.key.runtime)),
        ("agent".into(), text(&entry.key.agent)),
        ("message".into(), text(&entry.key.message)),
        (
            "attempt".into(),
            V::Number(JsonNumber::Unsigned(u64::from(entry.key.attempt))),
        ),
        ("work".into(), text(&entry.work.attempt_id)),
        (
            "work_identity".into(),
            super::work_identity_store::encode(&entry.work),
        ),
        ("state".into(), text(state)),
        ("reconciled".into(), V::Bool(entry.reconciled)),
        ("epoch".into(), V::Number(JsonNumber::Unsigned(entry.epoch))),
        ("window_end_ms".into(), end),
    ]))
}
pub(super) fn decode(row: &StoredRecord) -> Result<AttemptEntry, WeftonError> {
    let invalid = || error(ErrorCode::IntegrityFailure, "budget_attempt_map_invalid");
    let text = |key| match row.fields.get(key) {
        Some(V::String(v)) if !v.is_empty() => Ok(v.clone()),
        _ => Err(invalid()),
    };
    let num = |key| match row.fields.get(key) {
        Some(V::Number(JsonNumber::Unsigned(v))) => Ok(*v),
        _ => Err(invalid()),
    };
    let state = match text("state")?.as_str() {
        "new" => AttemptState::New,
        "not_sent" => AttemptState::NotSent,
        "accepted" => AttemptState::Accepted,
        "unknown" => AttemptState::Unknown,
        "settled" => AttemptState::Settled,
        _ => return Err(invalid()),
    };
    let reconciled = match row.fields.get("reconciled") {
        Some(V::Bool(v)) => *v,
        _ => return Err(invalid()),
    };
    let window_end = match row.fields.get("window_end_ms") {
        Some(V::Null) => None,
        Some(V::Number(JsonNumber::Unsigned(ms))) => Some(
            UNIX_EPOCH
                .checked_add(Duration::from_millis(*ms))
                .ok_or_else(invalid)?,
        ),
        _ => return Err(invalid()),
    };
    let entry = AttemptEntry {
        key: AttemptKey {
            project: text("project")?,
            runtime: text("runtime")?,
            agent: text("agent")?,
            message: text("message")?,
            attempt: u32::try_from(num("attempt")?).map_err(|_| invalid())?,
        },
        work: super::work_identity_store::decode(
            row.fields.get("work_identity"),
            "budget_work_identity_migration_required",
            "budget_attempt_map_invalid",
            "Budget attempt map unavailable",
        )?,
        state,
        reconciled,
        epoch: num("epoch")?,
        window_end,
    };
    if row.version == 0
        || id(&entry.key).map_err(|_| invalid())? != row.id
        || text("work")? != entry.work.attempt_id
    {
        return Err(invalid());
    }
    Ok(entry)
}

pub struct OwnerEvidence {
    pub entry: AttemptEntry,
    pub reconciliation: bool,
}

pub(super) fn with_lock<T>(
    store: &dyn StorePort,
    project: &str,
    operation: impl FnOnce() -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    validate_project_id(project)?;
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(store, project)?;
    let result = operation();
    let released = lock.release();
    match result {
        Ok(value) => released.map(|()| value),
        Err(error) => Err(error),
    }
}

pub(super) fn put(
    store: &dyn StorePort,
    proof: &OwnerEvidence,
) -> Result<AttemptEntry, WeftonError> {
    let next = &proof.entry;
    let key = id(&next.key)?;
    let fields = encode(next)?;
    with_lock(store, &next.key.project, || {
        put_inner(store, proof, key, fields)
    })
}

fn put_inner(
    store: &dyn StorePort,
    proof: &OwnerEvidence,
    key: String,
    fields: BTreeMap<String, V>,
) -> Result<AttemptEntry, WeftonError> {
    let next = &proof.entry;
    if let Some(previous) = store.get(COLLECTION, &key)? {
        let old = decode(&previous)?;
        if !old.permits_transition(next, proof.reconciliation) {
            return Err(error(
                ErrorCode::Conflict,
                "budget_attempt_evidence_changed",
            ));
        }
        if old == *next {
            return Ok(old);
        }
        store.update(COLLECTION, &key, Some(previous.version), &mut |row| {
            row.fields = fields.clone();
            Ok(None)
        })?;
    } else {
        let rows = store.list(COLLECTION, &|_| true)?;
        let mut count = 0;
        for row in &rows {
            if decode(row)?.key.project == next.key.project {
                count += 1;
            }
        }
        if count >= PROJECT_CAP {
            return Err(error(ErrorCode::Unsupported, "budget_attempt_map_full"));
        }
        if next.state != AttemptState::New || next.reconciled {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "budget_attempt_initial_state_invalid",
            ));
        }
        store.insert(COLLECTION, &InsertRecord { id: key, fields })?;
    }
    Ok(next.clone())
}

pub(super) fn reconcile_if_current(
    store: &dyn StorePort,
    previous: &AttemptEntry,
    proof: &OwnerEvidence,
) -> Result<AttemptEntry, WeftonError> {
    let record_id = id(&previous.key)?;
    let fields = encode(&proof.entry)?;
    with_lock(store, &previous.key.project, || {
        let row = store
            .get(COLLECTION, &record_id)?
            .ok_or_else(|| error(ErrorCode::Conflict, "budget_attempt_changed"))?;
        let current = decode(&row)?;
        if current != *previous || !current.permits_transition(&proof.entry, proof.reconciliation) {
            return Err(error(ErrorCode::Conflict, "budget_attempt_changed"));
        }
        if current != proof.entry {
            store.update(COLLECTION, &record_id, Some(row.version), &mut |target| {
                target.fields = fields.clone();
                Ok(None)
            })?;
        }
        Ok(proof.entry.clone())
    })
}

pub(super) fn prune_one(
    store: &dyn StorePort,
    key: &AttemptKey,
    now: SystemTime,
    epoch: u64,
) -> Result<bool, WeftonError> {
    let id = id(key)?;
    with_lock(store, &key.project, || {
        let Some(row) = store.get(COLLECTION, &id)? else {
            return Ok(false);
        };
        let entry = decode(&row)?;
        if !entry.may_remove(now, epoch) {
            return Ok(false);
        }
        store
            .delete(COLLECTION, &id, Some(row.version))
            .map(|result| result.value)
    })
}

#[cfg(test)]
#[path = "../../tests/it/support/budget_attempt_store.rs"]
mod tests;

pub struct FullNotice<'a> {
    pub actor: &'a str,
    pub after_seq: u64,
    pub held: &'a wefton_foundation::redact::HeldValueRegistry,
    pub relay: &'a mut dyn FnMut() -> Result<(), WeftonError>,
}

pub(super) fn put_with_notice(
    store: &dyn StorePort,
    proof: &OwnerEvidence,
    notice: &mut FullNotice<'_>,
) -> Result<AttemptEntry, WeftonError> {
    let result = put(store, proof);
    let project = &proof.entry.key.project;
    finish_notice(store, proof, notice, result, |operation| {
        with_lock(store, project, operation)
    })
}

fn finish_notice(
    store: &dyn StorePort,
    proof: &OwnerEvidence,
    notice: &mut FullNotice<'_>,
    result: Result<AttemptEntry, WeftonError>,
    lock: impl FnOnce(&mut dyn FnMut() -> Result<(), WeftonError>) -> Result<(), WeftonError>,
) -> Result<AttemptEntry, WeftonError> {
    let full = result.as_ref().err().and_then(|e| e.details.get("reason"))
        == Some(&V::String("budget_attempt_map_full".into()));
    if !full {
        return result;
    }
    let project = &proof.entry.key.project;
    let mut identity = String::from("budget-map-full-");
    for byte in project.bytes() {
        write!(&mut identity, "{byte:02x}").expect("string");
    }
    let mut obligation_key = String::from("audit.obligation/");
    for byte in identity.bytes() {
        write!(&mut obligation_key, "{byte:02x}").expect("string");
    }
    lock(&mut || {
        let rows = store.list(COLLECTION, &|_| true)?;
        let mut count = 0;
        for row in &rows {
            if decode(row)?.key.project == *project {
                count += 1;
            }
        }
        if count < PROJECT_CAP {
            return Err(error(ErrorCode::Conflict, "budget_attempt_map_changed"));
        }
        let collection = "budget-attempt-notices";
        if let Some(existing) = store.get(collection, &identity)? {
            if existing.id != identity
                || existing.fields.get("project") != Some(&V::String(project.clone()))
                || existing.fields.get("cause")
                    != Some(&V::String("budget_attempt_map_full".into()))
            {
                return Err(error(
                    ErrorCode::IntegrityFailure,
                    "budget_attempt_notice_invalid",
                ));
            }
            return Ok(());
        }
        if notice.actor.is_empty() {
            return Err(error(
                ErrorCode::Unsupported,
                "budget_attempt_audit_actor_unavailable",
            ));
        }
        let data = V::Object(BTreeMap::from([
            ("outboxKey".into(), V::String(obligation_key.clone())),
            ("projectId".into(), V::String(project.clone())),
            ("reason".into(), V::String("budget_attempt_map_full".into())),
            (
                "count".into(),
                V::Number(JsonNumber::Unsigned(count as u64)),
            ),
        ]));
        let event = wefton_state_ports::audit::sanitize_audit_event(
            notice.actor,
            "budget.attempt_map_full",
            &V::String(project.clone()),
            &V::Null,
            &data,
            notice.held,
        )?;
        let change = wefton_state_ports::store::AuditedChange::Insert {
            collection: collection.into(),
            record: InsertRecord {
                id: identity.clone(),
                fields: BTreeMap::from([
                    ("project".into(), V::String(project.clone())),
                    ("cause".into(), V::String("budget_attempt_map_full".into())),
                ]),
            },
        };
        let obligation = wefton_state_ports::store::AuditObligation {
            key: obligation_key.clone(),
            after_seq: notice.after_seq,
            event,
        };
        wefton_state_ports::store::validate_audited_batch(
            std::slice::from_ref(&change),
            std::slice::from_ref(&obligation),
        )?;
        store.commit_audited(&[change], &[obligation])?;
        Ok(())
    })?;
    (notice.relay)().map_err(|_| WeftonError {
        code: ErrorCode::IoError,
        message: "Budget attempt audit is pending".into(),
        details: BTreeMap::from([
            ("reason".into(), V::String("audit_pending".into())),
            ("committed".into(), V::Bool(true)),
            (
                "keys".into(),
                V::Array(vec![V::String(obligation_key.clone())]),
            ),
        ]),
    })?;
    result
}

/// Resolve only the matching admission in the caller's project transaction.
/// Settlement retains the charge even when an operator gives up the work.
/// Only a proven unsent attempt may become NotSent.
pub fn prepare_attempt_resolution(
    lock: &ProjectLock,
    store: &dyn StorePort,
    work: &wefton_contracts::platform_tree_records::WorkIdentity,
    not_sent: bool,
) -> Result<Vec<wefton_state_ports::store::AuditedChange>, WeftonError> {
    check_lock(lock, &work.project_id)?;
    let mut changes = vec![];
    let wefton_state_ports::store::Bounded::Complete(rows) = store.list_bounded(
        COLLECTION,
        &|r| matches!(r.fields.get("work"),Some(V::String(id)) if id==&work.attempt_id),
        PROJECT_CAP,
        100_000,
    )?
    else {
        return Err(error(
            ErrorCode::LimitExceeded,
            "budget_attempt_map_too_large",
        ));
    };
    for mut row in rows {
        let mut entry = decode(&row)?;
        let changed = || error(ErrorCode::Conflict, "budget_attempt_evidence_changed");
        if entry.work != *work {
            return Err(changed());
        }
        if entry.reconciled && matches!(entry.state, AttemptState::Settled | AttemptState::NotSent)
        {
            continue;
        }
        let prior = entry.state;
        let mut transition = |state, reconciled| {
            let next = AttemptEntry {
                state,
                reconciled,
                ..entry.clone()
            };
            if !entry.permits_transition(&next, true) {
                return Err(changed());
            }
            entry = next;
            Ok(())
        };
        if not_sent {
            transition(AttemptState::NotSent, true)?;
        } else {
            if matches!(prior, AttemptState::New | AttemptState::NotSent) {
                transition(AttemptState::Unknown, false)?;
            }
            transition(AttemptState::Settled, true)?;
        }
        row.fields = encode(&entry)?;
        changes.push(wefton_state_ports::store::AuditedChange::Replace {
            collection: COLLECTION.into(),
            record: row,
        });
    }
    Ok(changes)
}

/// Prepare the charge disposition of the turn whose route is being returned.
/// The caller commits these changes with the message and its old version.
pub fn prepare_route_interruption(
    lock: &ProjectLock,
    store: &dyn StorePort,
    message: &str,
    turn: &str,
    now: SystemTime,
) -> Result<Vec<wefton_state_ports::store::AuditedChange>, WeftonError> {
    use wefton_state_ports::store::Bounded;
    let Bounded::Complete(rows) = store.list_bounded(
        COLLECTION,
        &|row| {
            matches!(&row.fields.get("work_identity"), Some(V::Object(work))
            if work.get("turn_id") == Some(&V::String(turn.into())))
        },
        1,
        100_000,
    )?
    else {
        return Err(error(
            ErrorCode::LimitExceeded,
            "message_budget_attempt_scan_limit",
        ));
    };
    let Some(row) = rows.first() else {
        return Ok(Vec::new());
    };
    let entry = decode(row)?;
    if entry.key.message != message || entry.key.project != lock.project() {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "budget_attempt_evidence_changed",
        ));
    }
    // The send journal is durable before runtime I/O. No row or an intent
    // means the host stopped before it authorized the transport call.
    let journal = store.get(
        "tasks_messages_recovery",
        &format!("dispatch:{}", entry.work.attempt_id),
    )?;
    let unsent = match journal.as_ref().map(|row| row.fields.get("send_state")) {
        None => true,
        Some(Some(V::String(state))) if state == "intent" => true,
        Some(Some(V::String(state)))
            if matches!(state.as_str(), "sending" | "accepted" | "settled") =>
        {
            false
        }
        _ => {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "budget_attempt_evidence_changed",
            ));
        }
    };
    let not_sent = unsent && matches!(entry.state, AttemptState::New | AttemptState::NotSent);
    let mut changes = prepare_attempt_resolution(lock, store, &entry.work, not_sent)?;
    if not_sent
        && !changes.is_empty()
        && let Some(refund) = super::pool_ledger::prepare_route_refund(store, &entry.key, now)?
    {
        changes.push(refund);
    }
    Ok(changes)
}
