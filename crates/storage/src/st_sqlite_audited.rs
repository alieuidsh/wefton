use std::collections::BTreeMap;
use std::time::Duration;
#[cfg(test)]
use std::time::Instant;

use rusqlite::params;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, DurableCommit, validate_audited_batch,
};

use super::{FileStore, StorageStatePorts, sqlite_crud, sqlite_engine};
use crate::st_obligation_relay::{RelayFailure, StoreRelay};

const CROSS_SCOPE_REASON: &str = "audit_fence_cross_database";
pub(super) type PlannedSource = (
    String,
    String,
    &'static str,
    Option<wefton_state_ports::store::StoredRecord>,
);

fn cross_scope() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "audited batch spans database scopes".to_string(),
        details: BTreeMap::from([
            (
                "reason".to_string(),
                JsonValue::String(CROSS_SCOPE_REASON.to_string()),
            ),
            ("committed".to_string(), JsonValue::Bool(false)),
            ("keys".to_string(), JsonValue::Array(Vec::new())),
        ]),
    }
}

pub(super) fn commit_audited(
    store: &FileStore,
    changes: &[AuditedChange],
    obligations: &[AuditObligation],
) -> Result<DurableCommit<()>, WeftonError> {
    let plan = canonical_plan(store, changes, obligations)?;
    sqlite_crud::after_predecessor(store, || run(store, &plan, obligations))
}

pub(super) fn commit_audited_at_head(
    store: &FileStore,
    changes: &[AuditedChange],
    obligations: &[AuditObligation],
) -> Result<DurableCommit<()>, WeftonError> {
    let plan = canonical_plan(store, changes, obligations)?;
    sqlite_crud::after_predecessor(store, || {
        run_inner(store, &plan, obligations, false, false, true)
    })
}

pub(super) fn canonical_plan(
    store: &FileStore,
    changes: &[AuditedChange],
    obligations: &[AuditObligation],
) -> Result<Vec<AuditedChange>, WeftonError> {
    let mut plan = changes.to_vec();
    for change in &mut plan {
        match change {
            AuditedChange::Insert { collection, .. }
            | AuditedChange::Replace { collection, .. }
            | AuditedChange::Delete { collection, .. } => {
                *collection = sqlite_crud::canonical(collection)?.to_string();
            }
            AuditedChange::Fence {
                scope_collection,
                claim_collection,
                ..
            } => {
                *scope_collection = sqlite_crud::canonical(scope_collection)?.to_string();
                *claim_collection = sqlite_crud::canonical(claim_collection)?.to_string();
            }
        }
    }
    validate_audited_batch(&plan, obligations)?;
    for change in &plan {
        let (first, second) = match change {
            AuditedChange::Insert { collection, .. }
            | AuditedChange::Replace { collection, .. }
            | AuditedChange::Delete { collection, .. } => (collection, None),
            AuditedChange::Fence {
                scope_collection,
                claim_collection,
                ..
            } => (scope_collection, Some(claim_collection)),
        };
        for collection in std::iter::once(first).chain(second) {
            if let Err(error) = sqlite_crud::route(store, collection) {
                if error.message == "collection requires a different store scope" {
                    return Err(cross_scope());
                }
                return Err(error);
            }
        }
    }
    Ok(plan)
}

pub(super) fn refused(
    code: ErrorCode,
    message: &str,
    reason: &str,
    committed: JsonValue,
    keys: Vec<String>,
) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::from([
            ("reason".to_string(), JsonValue::String(reason.to_string())),
            ("committed".to_string(), committed),
            (
                "keys".to_string(),
                JsonValue::Array(keys.into_iter().map(JsonValue::String).collect()),
            ),
        ]),
    }
}

pub(super) fn input_error(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

fn run(
    store: &FileStore,
    changes: &[AuditedChange],
    obligations: &[AuditObligation],
) -> Result<DurableCommit<()>, WeftonError> {
    run_with_fault(store, changes, obligations, false, false)
}

pub(super) fn run_with_fault(
    store: &FileStore,
    changes: &[AuditedChange],
    obligations: &[AuditObligation],
    sync_fault: bool,
    commit_fault: bool,
) -> Result<DurableCommit<()>, WeftonError> {
    run_inner(store, changes, obligations, sync_fault, commit_fault, false)
}

#[path = "st_audit_reservation.rs"]
pub(crate) mod reservation;
use reservation::{Plan, Reserved};
use wefton_state_ports::store::reservation::{Reservation, timed_out};

/// The publishing transaction: one reserved here, or the writer a command has
/// held since its first read.
enum Tx<'a> {
    Reserved(sqlite_engine::Writer<'a>),
    Held(rusqlite::Connection),
}
impl std::ops::Deref for Tx<'_> {
    type Target = rusqlite::Connection;
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Reserved(tx) => tx,
            Self::Held(db) => db,
        }
    }
}
impl Tx<'_> {
    /// Commits, and hands back the command's own connection if it was that.
    fn commit(self) -> rusqlite::Result<Option<rusqlite::Connection>> {
        match self {
            Self::Reserved(tx) => tx.commit().map(|()| None),
            Self::Held(db) => db.execute_batch("COMMIT").map(|()| Some(db)),
        }
    }
}

fn database_error(mut error: WeftonError, relative: &std::path::Path) -> WeftonError {
    if timed_out(&error) {
        let path = relative
            .join("wefton.db")
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        error.details.insert("path".into(), JsonValue::String(path));
        error
            .details
            .insert("retryable".into(), JsonValue::Bool(true));
    }
    error
}

fn run_inner(
    store: &FileStore,
    changes: &[AuditedChange],
    obligations: &[AuditObligation],
    sync_fault: bool,
    commit_fault: bool,
    current_head: bool,
) -> Result<DurableCommit<()>, WeftonError> {
    use wefton_state_ports::store::StorePort;

    // This writer owns the queued audit delivery from before the SQL commit
    // through append and disarm. On failure the durable obligation remains.
    let _flush = obligations
        .first()
        .map(|first| {
            store.begin_host_work(wefton_state_ports::host_work::WorkKind::Flush, &first.key)
        })
        .transpose()?;
    let mut wake = store.wake_batch();
    let keys: Vec<String> = obligations.iter().map(|item| item.key.clone()).collect();
    let Some(audit) = &store.audit else {
        return Err(refused(
            ErrorCode::Unsupported,
            "audit binding unavailable",
            "audit_binding_unavailable",
            JsonValue::Bool(false),
            Vec::new(),
        ));
    };
    let dir = &store._options.dir;
    let root = if dir
        .parent()
        .and_then(|path| path.file_name())
        .is_some_and(|name| name == "projects")
    {
        dir.parent().and_then(|path| path.parent())
    } else {
        Some(dir.as_path())
    }
    .ok_or_else(cross_scope)?;
    if !root.is_absolute() || crate::st_audit_log::bound_file(audit).parent() != Some(root) {
        return Err(refused(
            ErrorCode::Unsupported,
            "audit binding unavailable",
            "audit_binding_unavailable",
            JsonValue::Bool(false),
            Vec::new(),
        ));
    }
    let barrier_path = root.join("locks").join("audit-obligations.lock");
    // Barrier lock files only, never sqlite writes; pinned when the store is.
    let barrier_store = match store.must_exist_pin() {
        Some(pin) => super::open_pinned_file_store(
            pin,
            super::FileStoreOptions {
                dir: root.to_path_buf(),
                lock_timeout: store._options.lock_timeout,
                max_cache_bytes: 0,
            },
        ),
        None => super::open_file_store(super::FileStoreOptions {
            dir: root.to_path_buf(),
            lock_timeout: store._options.lock_timeout,
            max_cache_bytes: 0,
        }),
    };
    let budget = if wefton_state_ports::store::lock_wait_disabled() {
        Duration::ZERO
    } else {
        wefton_state_ports::store::record_retry_timeout(store._options.lock_timeout)
    };
    let retry = Reservation::new(store, budget);
    let relative = dir.strip_prefix(root).map_err(|_| cross_scope())?;
    let plan = Plan {
        store: &barrier_store,
        path: &barrier_path,
        relative,
        retry: retry.clone(),
    };
    let mut opened = None;
    let (barrier, guard, tx) = if let Some(db) = super::command::held_writer(store)? {
        // A command that already holds the writer takes the barrier and the
        // audit head after it, only by trying: whoever else reserves them
        // gives both up when it finds the writer busy.
        let (barrier, guard) = loop {
            let barrier = retry.barrier(&barrier_store, &barrier_path)?;
            match crate::st_audit_log::try_reserve(audit, None) {
                Ok(guard) => break (barrier, guard),
                Err(error) => {
                    drop(barrier);
                    retry.pause(error)?;
                }
            }
        };
        (barrier, Some(guard), Tx::Held(db))
    } else {
        // No held writer: open fresh, pinned when the store is. A held
        // writer was checked once when the command opened it.
        let Some(db) = match store.must_exist_pin() {
            Some(pin) => sqlite_engine::open_pinned(dir, retry.remaining(), true, pin),
            // Unpinned first use, setup and restore.
            None => sqlite_engine::open(dir, retry.remaining(), true),
        }
        .map_err(|e| database_error(e, relative))?
        else {
            return Err(input_error("database unavailable"));
        };
        let conn = opened.insert(db);
        let reserved = plan.reserve(conn, Some(audit), None).map_err(|error| {
            if current_head
                && timed_out(&error)
                && error.details.get("path")
                    == crate::st_audit_log::bound_file(audit)
                        .file_name()
                        .map(|name| JsonValue::String(format!("{}.lock", name.to_string_lossy())))
                        .as_ref()
            {
                refused(
                    ErrorCode::Conflict,
                    "audit head busy; retry",
                    "audit_head_retry",
                    JsonValue::Bool(false),
                    Vec::new(),
                )
            } else {
                error
            }
        })?;
        (reserved.barrier, reserved.audit, Tx::Reserved(reserved.tx))
    };
    let mut head = guard.ok_or_else(cross_scope)?.pin()?;
    let tail = head.tail;
    // The review indexes and triggers already exist: the schema step
    // creates them once when the store is opened.
    let mut collisions = std::collections::BTreeSet::new();
    for key in &keys {
        if !head.find(key)?.is_empty() {
            collisions.insert(key.clone());
        }
    }
    for item in obligations {
        let pending: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM records WHERE collection='audit-obligations' AND id=?1)
             OR EXISTS(SELECT 1 FROM pending_sources WHERE obligation_key=?1)",
            [&item.key], |row| row.get(0),
        ).map_err(sqlite_engine::sqlite_error)?;
        if pending {
            collisions.insert(item.key.clone());
        }
    }
    if !collisions.is_empty() {
        return Err(refused(
            ErrorCode::Conflict,
            "audit key collision",
            "audit_key_collision",
            JsonValue::Bool(false),
            collisions.into_iter().collect(),
        ));
    }
    let mut bound = obligations.to_vec();
    if current_head {
        for item in &mut bound {
            item.after_seq = tail;
        }
    }
    let obligations = bound.as_slice();
    if obligations.iter().any(|item| item.after_seq > tail) {
        return Err(input_error("audit cursor exceeds confirmed history"));
    }
    let mut targets = Vec::new();
    for change in changes {
        match change {
            AuditedChange::Insert { collection, record } => {
                targets.push((sqlite_crud::route(store, collection)?, record.id.as_str()))
            }
            AuditedChange::Replace { collection, record } => {
                targets.push((sqlite_crud::route(store, collection)?, record.id.as_str()))
            }
            AuditedChange::Delete { collection, id, .. } => {
                targets.push((sqlite_crud::route(store, collection)?, id.as_str()))
            }
            AuditedChange::Fence {
                scope_collection,
                scope_id,
                claim_collection,
                identity,
            } => {
                super::sqlite_fence::check(
                    &tx,
                    store,
                    scope_collection,
                    scope_id,
                    claim_collection,
                    identity,
                )?;
            }
        }
    }
    super::command::check_seen(store, &tx)?;
    sqlite_crud::guard_pending(&tx, &targets)?;
    let mut sources = Vec::new();
    let mut planned = Vec::new();
    for change in changes {
        let (collection, id, version, operation, after) = match change {
            AuditedChange::Insert { collection, record } => {
                let name = sqlite_crud::route(store, collection)?;
                if sqlite_crud::row(&tx, name, &record.id)?.is_some() {
                    return Err(WeftonError {
                        code: ErrorCode::Conflict,
                        message: format!("{name}/{} already exists", record.id),
                        details: BTreeMap::new(),
                    });
                }
                let row = wefton_state_ports::store::StoredRecord {
                    id: record.id.clone(),
                    version: 1,
                    fields: record.fields.clone(),
                };
                wake.change(name, None, &row);
                (name, record.id.as_str(), 1, "insert", Some(row))
            }
            AuditedChange::Replace { collection, record } => {
                let name = sqlite_crud::route(store, collection)?;
                let old = sqlite_crud::checked(
                    sqlite_crud::row(&tx, name, &record.id)?,
                    name,
                    &record.id,
                    Some(record.version),
                )?;
                let mut row = record.clone();
                row.version = row
                    .version
                    .checked_add(1)
                    .ok_or_else(|| input_error("record version overflow"))?;
                wake.change(name, Some(&old), &row);
                (name, record.id.as_str(), row.version, "replace", Some(row))
            }
            AuditedChange::Delete {
                collection,
                id,
                version,
            } => {
                let name = sqlite_crud::route(store, collection)?;
                sqlite_crud::checked(sqlite_crud::row(&tx, name, id)?, name, id, Some(*version))?;
                (name, id.as_str(), *version, "delete", None)
            }
            AuditedChange::Fence { .. } => continue,
        };
        let fields = BTreeMap::from([
            (
                "collection".to_string(),
                JsonValue::String(collection.to_string()),
            ),
            ("id".to_string(), JsonValue::String(id.to_string())),
            (
                "version".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(version)),
            ),
            (
                "operation".to_string(),
                JsonValue::String(operation.to_string()),
            ),
        ]);
        sources.push(JsonValue::Object(fields));
        planned.push((collection.to_string(), id.to_string(), operation, after));
    }
    let mut obligation_bodies = Vec::new();
    for (ordinal, item) in obligations.iter().enumerate() {
        let body = JsonValue::Object(BTreeMap::from([
            ("key".to_string(), JsonValue::String(item.key.clone())),
            (
                "after_seq".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(item.after_seq)),
            ),
            ("batch_key".to_string(), JsonValue::String(keys[0].clone())),
            (
                "batch_keys".to_string(),
                JsonValue::Array(keys.iter().cloned().map(JsonValue::String).collect()),
            ),
            (
                "ordinal".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(ordinal as u64)),
            ),
            ("sources".to_string(), JsonValue::Array(sources.clone())),
            (
                "event".to_string(),
                wefton_state_ports::audit::sanitized_audit_event_value(&item.event).clone(),
            ),
        ]));
        obligation_bodies.push(crate::st_audit_log::canonical_json(&body));
    }
    for (collection, id, operation, after) in &planned {
        match (operation, after) {
            (&"insert", Some(record)) => {
                sqlite_crud::refuse_unbased_task(&tx, collection, id, &record.fields)?;
                let body =
                    crate::st_audit_log::canonical_json(&JsonValue::Object(record.fields.clone()));
                tx.execute(
                    "INSERT INTO records(collection,id,version,body) VALUES(?1,?2,1,?3)",
                    params![collection, id, body],
                )
                .map_err(sqlite_engine::sqlite_error)?;
            }
            (&"replace", Some(record)) => sqlite_crud::write(&tx, collection, record)?,
            (&"delete", None) => {
                tx.execute(
                    "DELETE FROM records WHERE collection=?1 AND id=?2",
                    params![collection, id],
                )
                .map_err(sqlite_engine::sqlite_error)?;
            }
            _ => return Err(input_error("invalid planned source")),
        }
        for key in &keys {
            tx.execute("INSERT INTO pending_sources(collection,record_id,batch_key,obligation_key) VALUES(?1,?2,?3,?4)", params![collection, id, keys[0], key]).map_err(sqlite_engine::sqlite_error)?;
        }
    }
    for (item, body) in obligations.iter().zip(&obligation_bodies) {
        tx.execute("INSERT INTO records(collection,id,version,body,protected_pending) VALUES('audit-obligations',?1,1,?2,1)", params![item.key, body]).map_err(sqlite_engine::sqlite_error)?;
    }
    sqlite_engine::time_gate()?;
    let kept = tx.commit().map_err(|cause| {
        sqlite_engine::with_sqlite_details(
            refused(
                ErrorCode::IoError,
                "audit commit unconfirmed",
                "audit_commit_unconfirmed",
                JsonValue::String("unconfirmed".to_string()),
                keys.clone(),
            ),
            sqlite_engine::sqlite_error(cause),
        )
    })?;
    wake.committed = true;
    if let Some(db) = kept {
        opened = Some(db);
    }
    let Some(db) = opened.as_mut() else {
        return Err(input_error("database unavailable"));
    };
    if commit_fault {
        return Err(refused(
            ErrorCode::IoError,
            "audit commit unconfirmed",
            "audit_commit_unconfirmed",
            JsonValue::String("unconfirmed".to_string()),
            keys,
        ));
    }
    let events: Vec<_> = obligations
        .iter()
        .map(|item| (item.key.clone(), item.event.clone()))
        .collect();
    let appended = head.append(&events, sync_fault).map_err(|_| {
        refused(
            ErrorCode::IoError,
            "audit pending",
            "audit_pending",
            JsonValue::Bool(true),
            keys.clone(),
        )
    })?;
    if appended.len() != keys.len()
        || appended
            .iter()
            .zip(obligations)
            .any(|(seq, item)| *seq <= item.after_seq)
    {
        return Err(refused(
            ErrorCode::IntegrityFailure,
            "audit confirmation failed",
            "audit_confirmation_invalid",
            JsonValue::Bool(true),
            keys,
        ));
    }
    let clear = || -> Result<(), WeftonError> {
        let mut held = Some(barrier);
        loop {
            let attempt = (|| {
                let Reserved {
                    tx,
                    barrier: _barrier,
                    ..
                } = plan.reserve(db, None, held.take())?;
                // Another relay can only clear the complete protected batch.
                if sqlite_crud::row(&tx, "audit-obligations", &keys[0])?.is_none() {
                    return Ok(());
                }
                StorageStatePorts::clear_in(&tx, &planned, &keys[0], &keys, &obligation_bodies)?;
                tx.commit().map_err(sqlite_engine::sqlite_error)
            })();
            match attempt {
                Err(error) if timed_out(&error) => retry.pause(error)?,
                result => return result,
            }
        }
    };
    clear().map_err(|cause| {
        sqlite_engine::with_sqlite_details(
            refused(
                ErrorCode::IoError,
                "audit pending",
                "audit_pending",
                JsonValue::Bool(true),
                keys.clone(),
            ),
            cause,
        )
    })?;
    Ok(DurableCommit { value: () })
}

impl StorageStatePorts {
    pub(super) fn clear_in(
        tx: &rusqlite::Transaction<'_>,
        planned: &[PlannedSource],
        batch_key: &str,
        keys: &[String],
        bodies: &[String],
    ) -> Result<(), WeftonError> {
        for (collection, id, _, after) in planned {
            let stored = sqlite_crud::row(tx, collection, id)?.map(|(record, _)| record);
            let matches = match (stored.as_ref(), after.as_ref()) {
                (None, None) => true,
                (Some(stored), Some(after)) => {
                    stored.id == after.id
                        && stored.version == after.version
                        && crate::st_audit_log::canonical_json(&JsonValue::Object(
                            stored.fields.clone(),
                        )) == crate::st_audit_log::canonical_json(&JsonValue::Object(
                            after.fields.clone(),
                        ))
                }
                _ => false,
            };
            if !matches {
                return Err(input_error("audit source mismatch"));
            }
        }
        let mut expected = std::collections::BTreeSet::new();
        for (collection, id, _, _) in planned {
            for key in keys {
                expected.insert((collection.clone(), id.clone(), key.clone()));
            }
        }
        let mut actual = std::collections::BTreeSet::new();
        {
            let mut query = tx.prepare("SELECT collection,record_id,obligation_key FROM pending_sources WHERE batch_key=?1")
                    .map_err(sqlite_engine::sqlite_error)?;
            let rows = query
                .query_map([batch_key], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })
                .map_err(sqlite_engine::sqlite_error)?;
            for row in rows {
                actual.insert(row.map_err(sqlite_engine::sqlite_error)?);
            }
        }
        if actual != expected {
            return Err(input_error("audit source index mismatch"));
        }
        for (key, body) in keys.iter().zip(bodies) {
            let count = tx.execute("DELETE FROM records WHERE collection='audit-obligations' AND id=?1 AND version=1 AND body=?2 AND protected_pending=1", params![key, body]).map_err(sqlite_engine::sqlite_error)?;
            if count != 1 {
                return Err(input_error("audit obligation mismatch"));
            }
        }
        let deleted = tx
            .execute(
                "DELETE FROM pending_sources WHERE batch_key=?1",
                [batch_key],
            )
            .map_err(sqlite_engine::sqlite_error)?;
        if deleted != planned.len() * keys.len() {
            return Err(input_error("audit source index mismatch"));
        }
        Ok(())
    }
}

crate::obligation_relay_impl!();

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use wefton_state_ports::audit::sanitize_audit_event;
    use wefton_state_ports::store::{InsertRecord, StorePort};

    #[test]
    fn preflight_refuses_empty_and_cross_scope_before_writes() {
        let dir = std::env::temp_dir()
            .join(format!("wefton-audited-preflight-{}", std::process::id()))
            .join("projects")
            .join("p1");
        let store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::ZERO,
            max_cache_bytes: 0,
        });
        assert_eq!(
            store.commit_audited(&[], &[]),
            Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: "invalid audited batch".to_string(),
                details: BTreeMap::new(),
            })
        );
        let key = "audit.obligation/6531".to_string();
        let data = JsonValue::Object(BTreeMap::from([(
            "outboxKey".to_string(),
            JsonValue::String(key.clone()),
        )]));
        let event = match sanitize_audit_event(
            "human",
            "test",
            &JsonValue::Null,
            &JsonValue::Null,
            &data,
            &wefton_foundation::redact::held_value_registry(),
        ) {
            Ok(event) => event,
            Err(error) => panic!("sanitize: {error:?}"),
        };
        let changes = [AuditedChange::Insert {
            collection: "projects".to_string(),
            record: InsertRecord {
                id: "p1".to_string(),
                fields: BTreeMap::new(),
            },
        }];
        let obligations = [AuditObligation {
            key,
            after_seq: 0,
            event,
        }];
        assert_eq!(
            store.commit_audited(&changes, &obligations),
            Err(cross_scope())
        );
        assert_eq!(dir.try_exists().map_err(|error| error.kind()), Ok(false));
    }
    #[test]
    fn audited_writer_confirms_integral_json_numbers() {
        let root =
            std::env::temp_dir().join(format!("wefton-audited-numbers-{}", std::process::id()));
        assert_eq!(
            std::fs::create_dir_all(root.join("locks")).map_err(|error| error.kind()),
            Ok(())
        );
        let mut store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: root.join("projects").join("p1"),
            lock_timeout: Duration::ZERO,
            max_cache_bytes: 0,
        });
        store.audit = Some(crate::st_audit_log::open_audit_log(
            crate::st_audit_log::AuditLogOptions {
                file: root.join("audit.jsonl"),
                lock_timeout: Duration::ZERO,
                max_segment_bytes: 5_242_880,
            },
        ));
        let key = "audit.obligation/61".to_string();
        let event_data = JsonValue::Object(BTreeMap::from([(
            "outboxKey".to_string(),
            JsonValue::String(key.clone()),
        )]));
        let event = match sanitize_audit_event(
            "human",
            "test",
            &JsonValue::Null,
            &JsonValue::Null,
            &event_data,
            &wefton_foundation::redact::held_value_registry(),
        ) {
            Ok(event) => event,
            Err(error) => panic!("sanitize: {error:?}"),
        };
        let changes = [AuditedChange::Insert {
            collection: "tasks".to_string(),
            record: InsertRecord {
                id: "t1".to_string(),
                fields: BTreeMap::from([
                    (
                        "float".to_string(),
                        JsonValue::Number(JsonNumber::Float(1.0)),
                    ),
                    (
                        "signed".to_string(),
                        JsonValue::Number(JsonNumber::Signed(2)),
                    ),
                ]),
            },
        }];
        let obligations = [AuditObligation {
            key,
            after_seq: 0,
            event,
        }];
        match store.commit_audited(&changes, &obligations) {
            Ok(_) => {}
            Err(error) => panic!("commit: {error:?}"),
        }
        let row = match store.get("tasks", "t1") {
            Ok(Some(row)) => row,
            other => panic!("read: {other:?}"),
        };
        assert_eq!(row.id, "t1");
        assert_eq!(row.version, 1);
        assert_eq!(row.fields.len(), 2);
        assert!(matches!(
            row.fields.get("float"),
            Some(JsonValue::Number(JsonNumber::Unsigned(1)))
        ));
        assert!(matches!(
            row.fields.get("signed"),
            Some(JsonValue::Number(JsonNumber::Unsigned(2)))
        ));
        assert_eq!(
            std::fs::remove_dir_all(root).map_err(|error| error.kind()),
            Ok(())
        );
    }

    #[test]
    fn recovery_aliases_are_canonicalized_before_batch_validation() {
        let dir = std::env::temp_dir()
            .join(format!("wefton-alias-preflight-{}", std::process::id()))
            .join("projects")
            .join("p1");
        let store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::ZERO,
            max_cache_bytes: 0,
        });
        let changes = [
            AuditedChange::Insert {
                collection: "recovery_work_scope".to_string(),
                record: InsertRecord {
                    id: "same".to_string(),
                    fields: BTreeMap::new(),
                },
            },
            AuditedChange::Insert {
                collection: "recovery-work-scope".to_string(),
                record: InsertRecord {
                    id: "same".to_string(),
                    fields: BTreeMap::new(),
                },
            },
        ];
        let err = match store.commit_audited(&changes, &[]) {
            Err(err) => err,
            other => panic!("duplicate accepted: {other:?}"),
        };
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert_eq!(err.message, "invalid audited batch");
        assert_eq!(err.details.len(), 0);
        assert_eq!(dir.try_exists().map_err(|error| error.kind()), Ok(false));
        assert_eq!(
            sqlite_crud::canonical("recovery_dispatch_claims"),
            Ok("recovery-dispatch-claims")
        );
    }

    #[test]
    fn real_audited_insert_and_collision_after_reopen() {
        use crate::st_audit_log::{AuditLogOptions, key_is_appended, open_audit_log};
        let root =
            std::env::temp_dir().join(format!("wefton-audited-success-{}", std::process::id()));
        let dir = root.join("projects").join("p1");
        assert_eq!(
            std::fs::create_dir_all(root.join("locks")).map_err(|error| error.kind()),
            Ok(())
        );
        let mut store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::ZERO,
            max_cache_bytes: 0,
        });
        let key = "audit.obligation/6531".to_string();
        let data = JsonValue::Object(BTreeMap::from([(
            "outboxKey".to_string(),
            JsonValue::String(key.clone()),
        )]));
        let event = match sanitize_audit_event(
            "human",
            "test",
            &JsonValue::Null,
            &JsonValue::Null,
            &data,
            &wefton_foundation::redact::held_value_registry(),
        ) {
            Ok(event) => event,
            Err(error) => panic!("sanitize: {error:?}"),
        };
        let changes = [AuditedChange::Insert {
            collection: "tasks".to_string(),
            record: InsertRecord {
                id: "t1".to_string(),
                fields: BTreeMap::new(),
            },
        }];
        let obligations = [AuditObligation {
            key: key.clone(),
            after_seq: 0,
            event,
        }];
        let unbound = store.commit_audited(&changes, &obligations);
        assert_eq!(
            unbound,
            Err(refused(
                ErrorCode::Unsupported,
                "audit binding unavailable",
                "audit_binding_unavailable",
                JsonValue::Bool(false),
                Vec::new()
            ))
        );
        assert_eq!(dir.try_exists().map_err(|error| error.kind()), Ok(false));
        let audit = open_audit_log(AuditLogOptions {
            file: root.join("audit.jsonl"),
            lock_timeout: Duration::ZERO,
            max_segment_bytes: 5_242_880,
        });
        store.audit = Some(audit.clone());
        assert_eq!(
            store.commit_audited(&changes, &obligations),
            Ok(DurableCommit { value: () })
        );
        assert_eq!(key_is_appended(&audit, &key), Ok(true));
        let reopened = super::super::open_file_store(super::super::FileStoreOptions {
            dir,
            lock_timeout: Duration::ZERO,
            max_cache_bytes: 0,
        });
        let row = match reopened.get("tasks", "t1") {
            Ok(Some(row)) => row,
            other => panic!("reopen: {other:?}"),
        };
        assert_eq!(row.id, "t1");
        assert_eq!(row.version, 1);
        assert_eq!(row.fields, BTreeMap::new());
        assert_eq!(reopened.get("audit-obligations", &key), Ok(None));
        let error = match store.commit_audited(&changes, &obligations) {
            Ok(_) => panic!("fresh key reused"),
            Err(error) => error,
        };
        assert_eq!(
            error,
            refused(
                ErrorCode::Conflict,
                "audit key collision",
                "audit_key_collision",
                JsonValue::Bool(false),
                vec![key]
            )
        );
        assert_eq!(
            std::fs::remove_dir_all(root).map_err(|error| error.kind()),
            Ok(())
        );
    }

    pub(super) fn obligation(key: &str) -> AuditObligation {
        let data = JsonValue::Object(BTreeMap::from([(
            "outboxKey".into(),
            JsonValue::String(key.into()),
        )]));
        AuditObligation {
            key: key.into(),
            after_seq: 0,
            event: sanitize_audit_event(
                "agent:a",
                "test",
                &JsonValue::Null,
                &JsonValue::Null,
                &data,
                &wefton_foundation::redact::held_value_registry(),
            )
            .unwrap(),
        }
    }

    pub(super) fn insert(id: &str) -> AuditedChange {
        AuditedChange::Insert {
            collection: "tasks".into(),
            record: InsertRecord {
                id: id.into(),
                fields: BTreeMap::new(),
            },
        }
    }

    #[test]
    fn audit_contention_allows_plain_project_write_and_two_commits() {
        use crate::st_audit_log::{AuditLogOptions, open_audit_log};
        use std::sync::mpsc;
        use std::time::Instant;
        use wefton_state_ports::audit::AuditPort;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        let timeout = Duration::from_secs(10);
        let audit = open_audit_log(AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: timeout,
            max_segment_bytes: 5_242_880,
        });
        let mut store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: root.join("projects").join("p1"),
            lock_timeout: timeout,
            max_cache_bytes: 0,
        });
        store.audit = Some(audit.clone());
        let held = crate::st_audit_log::lock(&audit).unwrap();
        let deadline = Instant::now() + timeout;
        let remaining = || deadline.saturating_duration_since(Instant::now());
        let (started, ready) = mpsc::channel();
        let (done, results) = mpsc::channel();
        let keys = ["audit.obligation/31", "audit.obligation/32"];
        for (id, key) in ["first", "second"].into_iter().zip(keys) {
            let store = store.clone();
            let started = started.clone();
            let done = done.clone();
            std::thread::spawn(move || {
                let changes = [insert(id)];
                let obligations = [obligation(key)];
                started.send(()).unwrap();
                let result = if id == "first" {
                    store.commit_audited(&changes, &obligations)
                } else {
                    store.commit_audited_at_head(&changes, &obligations)
                };
                done.send((id, result.map(|_| ()))).unwrap();
            });
        }
        for _ in 0..2 {
            ready.recv_timeout(remaining()).unwrap();
        }
        let barrier = root.join("locks").join("audit-obligations.lock");
        while !barrier.exists() {
            assert!(
                !remaining().is_zero(),
                "neither commit acquired the barrier"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        let plain = store.clone();
        std::thread::spawn(move || {
            let row = InsertRecord {
                id: "plain".into(),
                fields: BTreeMap::new(),
            };
            done.send(("plain", plain.insert("tasks", &row).map(|_| ())))
                .unwrap();
        });
        assert_eq!(
            results.recv_timeout(remaining()).unwrap(),
            ("plain", Ok(()))
        );
        drop(held);
        for _ in 0..2 {
            let (_, result) = results.recv_timeout(remaining()).unwrap();
            result.unwrap();
        }
        for id in ["first", "second", "plain"] {
            assert!(store.get("tasks", id).unwrap().is_some());
        }
        let records = audit.read_since(0, &mut |_| {}).unwrap();
        assert_eq!(records.len(), 2);
        for key in keys {
            assert!(
                records
                    .iter()
                    .any(|row| matches!(&row.data, JsonValue::Object(fields)
                if fields.get("outboxKey") == Some(&JsonValue::String(key.into()))))
            );
            assert!(store.get("audit-obligations", key).unwrap().is_none());
        }
    }

    #[test]
    fn write_callback_cannot_request_effect_lock() {
        let mut db = rusqlite::Connection::open_in_memory().unwrap();
        let err = sqlite_engine::commit_in_transaction(
            &mut db,
            sqlite_engine::Budget::new(Duration::ZERO),
            |_| wefton_state_ports::store::authority_reentry::ensure_authority_order(),
        )
        .unwrap_err();
        assert_eq!(
            err.details["reason"],
            JsonValue::String("lock_order_violation".into())
        );
    }

    #[test]
    fn write_callback_cannot_request_audit_lock() {
        let mut db = rusqlite::Connection::open_in_memory().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let log = crate::st_audit_log::open_audit_log(crate::st_audit_log::AuditLogOptions {
            file: temp.path().join("audit.log"),
            lock_timeout: Duration::ZERO,
            max_segment_bytes: 0,
        });
        let err = sqlite_engine::commit_in_transaction(
            &mut db,
            sqlite_engine::Budget::new(Duration::ZERO),
            |_| crate::st_audit_log::lock(&log).map(drop),
        )
        .unwrap_err();
        assert_eq!(
            err.details["reason"],
            JsonValue::String("lock_order_violation".into())
        );
    }

    #[test]
    fn an_audit_delivery_failure_still_reports_the_durable_queued_record() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("locks")).unwrap();
        let project = root.path().join("projects/p1");
        super::super::project_locks::ensure_locks_dir(None, &project).unwrap();
        let mut store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: project,
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        store.audit = Some(crate::st_audit_log::open_audit_log(
            crate::st_audit_log::AuditLogOptions {
                file: root.path().join("audit.jsonl"),
                lock_timeout: Duration::from_secs(2),
                max_segment_bytes: 5_242_880,
            },
        ));
        store.wake_project = Some("p1".into());
        let notes = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let observed = notes.clone();
        *store.wake.lock().unwrap() = Some(std::sync::Arc::new(move |project| {
            observed.lock().unwrap().push(project.into())
        }));
        let changes = [AuditedChange::Insert {
            collection: "messages".into(),
            record: InsertRecord {
                id: "queued".into(),
                fields: BTreeMap::from([(
                    "delivery_state".into(),
                    JsonValue::String("QUEUED".into()),
                )]),
            },
        }];
        let obligations = [obligation("audit.obligation/61")];
        let plan = canonical_plan(&store, &changes, &obligations).unwrap();
        let error = run_inner(&store, &plan, &obligations, true, false, true).unwrap_err();
        assert_eq!(
            error.details["reason"],
            JsonValue::String("audit_pending".into())
        );
        assert!(store.get("messages", "queued").unwrap().is_some());
        assert_eq!(*notes.lock().unwrap(), ["p1"]);
    }

    #[test]
    fn current_head_is_pinned_through_commit() {
        use crate::st_audit_log::{AuditLogOptions, open_audit_log};
        let root = std::env::temp_dir().join(format!(
            "wefton-audited-current-head-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(root.join("locks")).unwrap();
        let mut store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: root.join("projects").join("p1"),
            lock_timeout: Duration::from_secs(1),
            max_cache_bytes: 0,
        });
        store.audit = Some(open_audit_log(AuditLogOptions {
            file: root.join("audit.jsonl"),
            lock_timeout: Duration::from_secs(1),
            max_segment_bytes: 5_242_880,
        }));
        store
            .commit_audited(&[insert("first")], &[obligation("audit.obligation/31")])
            .unwrap();
        let guard = crate::st_audit_log::lock(store.audit.as_ref().unwrap()).unwrap();
        let busy_changes = [insert("busy")];
        let busy_obligations = [obligation("audit.obligation/33")];
        let busy = std::thread::scope(|scope| {
            scope
                .spawn(|| store.commit_audited_at_head(&busy_changes, &busy_obligations))
                .join()
                .unwrap()
        })
        .unwrap_err();
        assert_eq!(busy.code, ErrorCode::Conflict);
        assert_eq!(
            busy.details.get("reason"),
            Some(&JsonValue::String("audit_head_retry".into()))
        );
        assert_eq!(store.get("tasks", "busy").unwrap(), None);
        drop(guard);
        let pending = obligation("audit.obligation/32");
        let changes = [insert("second")];
        let plan = canonical_plan(&store, &changes, std::slice::from_ref(&pending)).unwrap();
        let error = run_inner(
            &store,
            &plan,
            std::slice::from_ref(&pending),
            true,
            false,
            true,
        )
        .unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("audit_pending".into()))
        );
        let row = store
            .get("audit-obligations", &pending.key)
            .unwrap()
            .unwrap();
        assert_eq!(
            row.fields.get("after_seq"),
            Some(&JsonValue::Number(JsonNumber::Unsigned(1)))
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn refused_append_preserves_pending_and_blocks_only_source() {
        use crate::st_audit_log::{AuditLogOptions, open_audit_log};
        let root =
            std::env::temp_dir().join(format!("wefton-audited-pending-{}", std::process::id()));
        let dir = root.join("projects").join("p1");
        assert_eq!(
            std::fs::create_dir_all(root.join("locks")).map_err(|error| error.kind()),
            Ok(())
        );
        let mut store = super::super::open_file_store(super::super::FileStoreOptions {
            dir,
            lock_timeout: Duration::ZERO,
            max_cache_bytes: 0,
        });
        store.audit = Some(open_audit_log(AuditLogOptions {
            file: root.join("audit.jsonl"),
            lock_timeout: Duration::ZERO,
            max_segment_bytes: 1,
        }));
        let key = "audit.obligation/6531".to_string();
        let data = JsonValue::Object(BTreeMap::from([(
            "outboxKey".to_string(),
            JsonValue::String(key.clone()),
        )]));
        let event = match sanitize_audit_event(
            "human",
            "test",
            &JsonValue::Null,
            &JsonValue::Null,
            &data,
            &wefton_foundation::redact::held_value_registry(),
        ) {
            Ok(event) => event,
            Err(error) => panic!("sanitize: {error:?}"),
        };
        let changes = [AuditedChange::Insert {
            collection: "tasks".to_string(),
            record: InsertRecord {
                id: "t1".to_string(),
                fields: BTreeMap::new(),
            },
        }];
        let obligations = [AuditObligation {
            key: key.clone(),
            after_seq: 0,
            event,
        }];
        assert_eq!(
            store.commit_audited(&changes, &obligations),
            Err(refused(
                ErrorCode::IoError,
                "audit pending",
                "audit_pending",
                JsonValue::Bool(true),
                vec![key.clone()]
            ))
        );
        let pending = match store.get("audit-obligations", &key) {
            Ok(Some(row)) => row,
            other => panic!("pending: {other:?}"),
        };
        assert_eq!(pending.id, key);
        assert_eq!(pending.version, 1);
        let blocked = match store.delete("tasks", "t1", Some(1)) {
            Ok(_) => panic!("pending source deleted"),
            Err(error) => error,
        };
        assert_eq!(
            blocked,
            refused(
                ErrorCode::IoError,
                "audit predecessor is pending",
                "audit_predecessor_pending",
                JsonValue::Bool(false),
                vec![key.clone()]
            )
        );
        assert_eq!(
            store.commit_audited(&changes, &obligations),
            Err(refused(
                ErrorCode::Conflict,
                "audit key collision",
                "audit_key_collision",
                JsonValue::Bool(false),
                vec![key]
            ))
        );
        let unrelated = InsertRecord {
            id: "u1".to_string(),
            fields: BTreeMap::new(),
        };
        match store.insert("tasks", &unrelated) {
            Ok(commit) => assert_eq!(commit.value.version, 1),
            Err(error) => panic!("unrelated insert: {error:?}"),
        }
        assert_eq!(
            std::fs::remove_dir_all(root).map_err(|error| error.kind()),
            Ok(())
        );
    }
}

#[cfg(test)]
#[path = "st_audited_contention_tests.rs"]
mod contention_tests;
