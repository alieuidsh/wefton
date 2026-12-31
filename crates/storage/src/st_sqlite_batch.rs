use std::collections::{BTreeMap, BTreeSet};

use rusqlite::params;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AuditedChange, DurableCommit, InsertRecord, ReadRow, StoredRecord,
};

use super::{FileStore, sqlite_crud, sqlite_engine};

fn refuse(code: ErrorCode, message: impl Into<String>) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: BTreeMap::new(),
    }
}

fn reserved(fields: &BTreeMap<String, JsonValue>) -> Result<(), WeftonError> {
    if fields.contains_key("id") || fields.contains_key("version") {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "record fields contain reserved keys",
        ));
    }
    Ok(())
}

enum Planned<'a> {
    Insert(&'a str, &'a InsertRecord),
    Replace(&'a str, &'a StoredRecord),
    Delete(&'a str, &'a str, u64),
}

impl Planned<'_> {
    fn target(&self) -> (&str, &str) {
        match self {
            Planned::Insert(name, record) => (name, &record.id),
            Planned::Replace(name, record) => (name, &record.id),
            Planned::Delete(name, id, _) => (name, id),
        }
    }
}

fn preflight<'a>(
    store: &FileStore,
    changes: &'a [AuditedChange],
) -> Result<Vec<Planned<'a>>, WeftonError> {
    if changes.is_empty() {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "batch commit requires at least one change",
        ));
    }
    let mut planned = Vec::with_capacity(changes.len());
    let mut seen = BTreeSet::new();
    for change in changes {
        let item = match change {
            AuditedChange::Fence { .. } => {
                return Err(refuse(
                    ErrorCode::Unsupported,
                    "batch commit does not support fences",
                ));
            }
            AuditedChange::Insert { collection, record } => {
                let name = sqlite_crud::route(store, collection)?;
                reserved(&record.fields)?;
                Planned::Insert(name, record)
            }
            AuditedChange::Replace { collection, record } => {
                let name = sqlite_crud::route(store, collection)?;
                reserved(&record.fields)?;
                Planned::Replace(name, record)
            }
            AuditedChange::Delete {
                collection,
                id,
                version,
            } => {
                let name = sqlite_crud::route(store, collection)?;
                if name != wefton_state_ports::stall_zero::PRELAUNCH_REPLAY {
                    sqlite_crud::refuse_stall_delete(name)?;
                }
                Planned::Delete(name, id, *version)
            }
        };
        let (name, id) = item.target();
        if id.is_empty() {
            return Err(refuse(
                ErrorCode::InvalidInput,
                "record.id must be a non-empty string",
            ));
        }
        if name == "audit-obligations" {
            return Err(WeftonError {
                code: ErrorCode::IntegrityFailure,
                message: "audit predecessor cannot be verified".to_string(),
                details: BTreeMap::from([(
                    "reason".to_string(),
                    JsonValue::String("audit_pending_sources_unavailable".to_string()),
                )]),
            });
        }
        if !seen.insert((name.to_string(), id.to_string())) {
            return Err(refuse(
                ErrorCode::InvalidInput,
                format!("batch changes {name}/{id} more than once"),
            ));
        }
        planned.push(item);
    }
    Ok(planned)
}

pub(super) fn commit_batch(
    store: &FileStore,
    read: &[ReadRow],
    changes: &[AuditedChange],
) -> Result<DurableCommit<()>, WeftonError> {
    let mut wake = store.wake_batch();
    let planned = preflight(store, changes)?;
    // The command's writer, held or fresh; the command checks the pin once
    // at every opening when the store is pinned.
    let budget = sqlite_engine::Budget::new(store._options.lock_timeout);
    let db = super::command::writer(store)?;
    // The statements run again while they meet a held lock; each run after
    // the first rolls the transaction back first, so repeating them cannot
    // write twice. The commit below runs exactly once: its outcome on a
    // busy answer is unknown, and repeating it could commit twice.
    let begin = || -> Result<(), WeftonError> {
        if db.is_autocommit() {
            sqlite_engine::begin_owned_write(&db, budget)?;
        }
        Ok(())
    };
    let rollback = || -> Result<(), WeftonError> {
        // A refused attempt gives up the write lock, so the other writer can finish.
        if !db.is_autocommit() {
            db.execute_batch("ROLLBACK")
                .map_err(sqlite_engine::sqlite_error)?;
        }
        Ok(())
    };
    sqlite_crud::after_predecessor(store, || {
        wake.projects.clear();
        begin()?;
        let mut attempt = || -> Result<(), WeftonError> {
            // The review indexes and triggers already exist: the schema
            // step creates them once when the store is opened.
            {
                let tx = &db;
                let targets: Vec<(&str, &str)> = planned.iter().map(Planned::target).collect();
                super::command::check_seen(store, tx)?;
                for row in read {
                    if sqlite_crud::version(store, tx, &row.collection, &row.id)? != row.version {
                        return Err(row.changed());
                    }
                }
                sqlite_crud::guard_pending(tx, &targets)?;
                for item in &planned {
                    match item {
                        Planned::Insert(name, record) => {
                            if sqlite_crud::row(tx, name, &record.id)?.is_some() {
                                return Err(refuse(
                                    ErrorCode::Conflict,
                                    format!("{name}/{} already exists", record.id),
                                ));
                            }
                            sqlite_crud::refuse_unbased_task(tx, name, &record.id, &record.fields)?;
                            let body = crate::st_audit_log::canonical_json(&JsonValue::Object(
                                record.fields.clone(),
                            ));
                            tx.execute(
                            "INSERT INTO records(collection,id,version,body) VALUES(?1,?2,1,?3)",
                            params![name, record.id, body],
                        )
                        .map_err(sqlite_engine::sqlite_error)?;
                            if wake.observes(name) {
                                wake.change(
                                    name,
                                    None,
                                    &StoredRecord {
                                        id: record.id.clone(),
                                        version: 1,
                                        fields: record.fields.clone(),
                                    },
                                );
                            }
                        }
                        Planned::Replace(name, record) => {
                            let old = sqlite_crud::checked(
                                sqlite_crud::row(tx, name, &record.id)?,
                                name,
                                &record.id,
                                Some(record.version),
                            )?;
                            let mut next = (*record).clone();
                            next.version = record.version.checked_add(1).ok_or_else(|| {
                                refuse(ErrorCode::InvalidInput, "record version overflow")
                            })?;
                            sqlite_crud::write(tx, name, &next)?;
                            wake.change(name, Some(&old), &next);
                        }
                        Planned::Delete(name, id, version) => {
                            sqlite_crud::checked(
                                sqlite_crud::row(tx, name, id)?,
                                name,
                                id,
                                Some(*version),
                            )?;
                            tx.execute(
                                "DELETE FROM records WHERE collection=?1 AND id=?2",
                                params![name, id],
                            )
                            .map_err(sqlite_engine::sqlite_error)?;
                        }
                    }
                }
            }
            Ok(())
        };
        loop {
            match attempt() {
                Ok(()) => break,
                Err(error) if sqlite_engine::transient_busy_error(&error) && !budget.expired() => {
                    rollback()?;
                    begin()?;
                }
                Err(error) => {
                    rollback()?;
                    return Err(sqlite_engine::refresh_busy_wait(error, budget.elapsed()));
                }
            }
        }
        let result = sqlite_engine::time_gate().and_then(|()| {
            db.execute_batch("COMMIT")
                .map_err(|error| sqlite_engine::sqlite_error_after(error, budget.elapsed()))
        });
        if result.is_err() {
            rollback()?;
        }
        result
    })?;
    wake.committed = true;
    Ok(DurableCommit { value: () })
}
