use super::{FileStore, sqlite_crud, sqlite_engine};
use rusqlite::{Transaction, params};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{DurableCommit, InsertRecord, StoredRecord};

const MAX_RECORDS: usize = 100_000;
const BATCH_SIZE: usize = 1_000;
#[derive(Default)]
pub(crate) struct ProtectionCounts {
    pub pending: std::cell::Cell<usize>,
    pub newest: std::cell::Cell<usize>,
    pub open_task: std::cell::Cell<usize>,
}

fn invalid(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_string(),
        details: Default::default(),
    }
}

fn select(
    tx: &Transaction<'_>,
    collection: &str,
    predicate: &dyn Fn(&StoredRecord) -> bool,
    skip_pending: bool,
    protection_counts: Option<&ProtectionCounts>,
    start: Option<i64>,
    open_tasks_only: bool,
) -> Result<Vec<StoredRecord>, WeftonError> {
    if skip_pending && sqlite_crud::retain_stall_row(collection) {
        return Ok(Vec::new());
    }
    let _ = sqlite_crud::row(tx, collection, "")?;
    let mut stmt = tx
        .prepare("WITH candidates AS (SELECT id,version,body,protected_pending OR EXISTS(SELECT 1 FROM pending_sources p WHERE p.collection=records.collection AND p.record_id=records.id) AS pending,rowid AS rid, CASE WHEN json_valid(body) THEN COALESCE(CASE json_extract(body,'$.delivery_state') WHEN 'ACKNOWLEDGED' THEN json_extract(body,'$.acknowledged_at') WHEN 'FAILED' THEN json_extract(body,'$.failed_at') WHEN 'EXPIRED' THEN json_extract(body,'$.expired_at') WHEN 'WITHDRAWN' THEN json_extract(body,'$.withdrawn_at') END,json_extract(body,'$.updatedAt'),json_extract(body,'$.updated_at'),json_extract(body,'$.createdAt'),json_extract(body,'$.created_at'),json_extract(body,'$.queued_at'),json_extract(body,'$.expiresAt')) END AS stamp, CASE WHEN json_valid(body) AND collection='runtime-probes' THEN json_extract(body,'$.expiresAtNanos') END AS probe_expiry FROM records WHERE collection=?1 AND (?4=0 OR CASE WHEN NOT json_valid(body) THEN 1 WHEN ?1='tasks' THEN COALESCE(json_extract(body,'$.state'),'') NOT IN ('DONE','FAILED','CANCELLED') WHEN ?1='messages' THEN COALESCE(json_extract(body,'$.delivery_state'),'') NOT IN ('ACKNOWLEDGED','FAILED','EXPIRED','WITHDRAWN') WHEN ?1='review-fix-loops' THEN COALESCE(json_extract(body,'$.status'),'')!='passed' ELSE 1 END)) SELECT id,version,body,pending,rid FROM candidates ORDER BY CASE WHEN ?5=0 THEN 0 WHEN NOT json_valid(body) THEN 1 WHEN ?1='tasks' AND COALESCE(json_extract(body,'$.state'),'') NOT IN ('DONE','FAILED','CANCELLED') THEN 1 WHEN ?1='messages' AND COALESCE(json_extract(body,'$.delivery_state'),'') NOT IN ('ACKNOWLEDGED','FAILED','EXPIRED','WITHDRAWN') THEN 1 WHEN ?1='approvals' AND COALESCE(json_extract(body,'$.decision'),'') NOT IN ('APPROVED','DENIED','EXPIRED','REVOKED') THEN 1 ELSE 0 END,COALESCE(CAST(probe_expiry AS INTEGER),CASE WHEN typeof(stamp) IN ('integer','real') THEN CAST(stamp*1000000 AS INTEGER) ELSE CAST(unixepoch(stamp,'subsec')*1000000000 AS INTEGER) END,9223372036854775807),rid LIMIT ?3 OFFSET ?2")
        .map_err(sqlite_engine::sqlite_error)?;
    let ids = stmt
        .query_map(
            params![
                collection,
                start.unwrap_or(0),
                if start.is_some() {
                    BATCH_SIZE as i64
                } else {
                    (MAX_RECORDS + 1) as i64
                },
                open_tasks_only,
                protection_counts.is_some()
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, bool>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )
        .map_err(sqlite_engine::sqlite_error)?;
    let ids = ids
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite_engine::sqlite_error)?;
    if start.is_none() && ids.len() > MAX_RECORDS {
        return Err(invalid("retention record limit reached / 已達保留記錄上限"));
    }
    let mut decoded = Vec::new();
    for (id, version, body, pending, _) in ids {
        let JsonValue::Object(fields) = crate::st_state_files::parse_json_text(&body)
            .map_err(|_| invalid("invalid stored record / 儲存的記錄無效"))?
        else {
            return Err(invalid("invalid stored record / 儲存的記錄無效"));
        };
        let version = u64::try_from(version)
            .map_err(|_| invalid("invalid stored version / 儲存的版本無效"))?;
        if version == 0 || fields.contains_key("id") || fields.contains_key("version") {
            return Err(invalid("invalid stored record / 儲存的記錄無效"));
        }
        decoded.push((
            StoredRecord {
                id,
                version,
                fields,
            },
            pending,
        ));
    }
    let mut newest_by_runtime = std::collections::BTreeMap::<String, String>::new();
    let mut referenced_tasks = std::collections::BTreeSet::<String>::new();
    if collection == "tasks" && protection_counts.is_some() && !decoded.is_empty() {
        let corrupt: bool = tx
            .query_row("SELECT EXISTS(SELECT 1 FROM records WHERE collection IN ('messages','review-fix-loops') AND NOT json_valid(body))", [], |r| r.get(0))
            .map_err(sqlite_engine::sqlite_error)?;
        if corrupt {
            return Err(invalid("invalid work reference / 工作參照無效"));
        }
        let ids: Vec<&str> = decoded
            .iter()
            .map(|(record, _)| record.id.as_str())
            .collect();
        let placeholders = vec!["?"; ids.len()].join(",");
        let query = format!(
            "SELECT DISTINCT json_extract(body,'$.task_id') FROM records WHERE json_valid(body) AND ((collection='messages' AND COALESCE(json_extract(body,'$.delivery_state'),'') NOT IN ('ACKNOWLEDGED','FAILED','EXPIRED','WITHDRAWN')) OR (collection='review-fix-loops' AND COALESCE(json_extract(body,'$.status'),'')!='passed')) AND json_extract(body,'$.task_id') IN ({placeholders})"
        );
        let mut query = tx.prepare(&query).map_err(sqlite_engine::sqlite_error)?;
        let rows = query
            .query_map(rusqlite::params_from_iter(ids.iter()), |r| {
                r.get::<_, String>(0)
            })
            .map_err(sqlite_engine::sqlite_error)?;
        for row in rows {
            referenced_tasks.insert(row.map_err(sqlite_engine::sqlite_error)?);
        }
    }
    if collection == "runtime-probes" && protection_counts.is_some() {
        let runtimes: std::collections::BTreeSet<String> = decoded
            .iter()
            .filter_map(|(record, _)| match record.fields.get("runtime") {
                Some(JsonValue::String(value)) => Some(value.clone()),
                _ => None,
            })
            .collect();
        if !runtimes.is_empty() {
            let placeholders = vec!["?"; runtimes.len()].join(",");
            let int_expr = |field: &str| {
                format!(
                    "CASE WHEN typeof(json_extract(body,'$.{field}'))='text' AND ((length(json_extract(body,'$.{field}'))>0 AND json_extract(body,'$.{field}') NOT GLOB '*[^0-9]*') OR (substr(json_extract(body,'$.{field}'),1,1)='-' AND length(json_extract(body,'$.{field}'))>1 AND substr(json_extract(body,'$.{field}'),2) NOT GLOB '*[^0-9]*')) THEN CAST(json_extract(body,'$.{field}') AS INTEGER) END"
                )
            };
            let observed_sql = int_expr("observedAtNanos");
            let exp_nanos_sql = int_expr("expiresAtNanos");
            let exp_sql = "CASE WHEN typeof(json_extract(body,'$.expiresAt')) IN ('integer','real') THEN CAST(json_extract(body,'$.expiresAt')*1000000 AS INTEGER) WHEN typeof(json_extract(body,'$.expiresAt'))='text' AND json_extract(body,'$.expiresAt') GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9][Tt][0-9][0-9]:[0-9][0-9]:[0-9][0-9]*' AND (json_extract(body,'$.expiresAt') LIKE '%Z' OR json_extract(body,'$.expiresAt') LIKE '%z' OR json_extract(body,'$.expiresAt') GLOB '*[+-][0-9][0-9]:[0-9][0-9]') AND unixepoch(json_extract(body,'$.expiresAt'),'subsec') IS NOT NULL THEN CAST(unixepoch(json_extract(body,'$.expiresAt'),'subsec')*1000000000 AS INTEGER) END";
            let query = format!(
                "SELECT runtime,id FROM (SELECT json_extract(body,'$.runtime') AS runtime,id,ROW_NUMBER() OVER (PARTITION BY json_extract(body,'$.runtime') ORDER BY COALESCE({observed_sql},{exp_sql},{exp_nanos_sql},-9223372036854775807) DESC,id DESC) AS rank FROM records WHERE collection='runtime-probes' AND json_valid(body) AND json_extract(body,'$.runtime') IN ({placeholders}) AND COALESCE({exp_sql},{exp_nanos_sql}) IS NOT NULL) WHERE rank=1"
            );
            let mut query = tx.prepare(&query).map_err(sqlite_engine::sqlite_error)?;
            let rows = query
                .query_map(rusqlite::params_from_iter(runtimes.iter()), |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(sqlite_engine::sqlite_error)?;
            for row in rows {
                let (runtime, id) = row.map_err(sqlite_engine::sqlite_error)?;
                newest_by_runtime.insert(runtime, id);
            }
        }
    }
    let mut selected = Vec::new();
    for (record, pending) in decoded {
        if skip_pending && pending {
            if let Some(counts) = protection_counts {
                counts.pending.set(counts.pending.get() + 1);
            } else {
                let _ = predicate(&record);
            }
            continue;
        }
        if collection == "tasks"
            && let Some(counts) = protection_counts
            && referenced_tasks.contains(&record.id)
        {
            counts.open_task.set(counts.open_task.get() + 1);
            continue;
        }
        if collection == "runtime-probes"
            && let Some(counts) = protection_counts
            && crate::st_record_retention::expiry(&record).is_some()
            && let Some(JsonValue::String(runtime)) = record.fields.get("runtime")
            && newest_by_runtime.get(runtime) == Some(&record.id)
        {
            counts.newest.set(counts.newest.get() + 1);
            continue;
        }
        if predicate(&record) {
            selected.push(record);
        }
    }
    Ok(selected)
}

pub(crate) fn snapshot(
    store: &FileStore,
    collection: &str,
) -> Result<Vec<StoredRecord>, WeftonError> {
    let collection = sqlite_crud::route(store, collection)?;
    let Some(mut db) = sqlite_engine::open_read(&store._options.dir, store._options.lock_timeout)?
    else {
        return Ok(Vec::new());
    };
    let tx = db.transaction().map_err(sqlite_engine::sqlite_error)?;
    let rows = select(
        &tx,
        collection,
        &|_| true,
        false,
        None,
        None,
        matches!(collection, "tasks" | "messages" | "review-fix-loops"),
    )?;
    tx.commit().map_err(sqlite_engine::sqlite_error)?;
    Ok(rows)
}

fn guard_versions(
    tx: &Transaction<'_>,
    collection: &str,
) -> Result<std::collections::BTreeMap<String, u64>, WeftonError> {
    let mut stmt = tx.prepare("SELECT id,version FROM records WHERE collection=?1 AND CASE WHEN NOT json_valid(body) THEN 1 WHEN ?1='tasks' THEN COALESCE(json_extract(body,'$.state'),'') NOT IN ('DONE','FAILED','CANCELLED') WHEN ?1='messages' THEN COALESCE(json_extract(body,'$.delivery_state'),'') NOT IN ('ACKNOWLEDGED','FAILED','EXPIRED','WITHDRAWN') WHEN ?1='review-fix-loops' THEN COALESCE(json_extract(body,'$.status'),'')!='passed' ELSE 1 END ORDER BY id LIMIT 100001").map_err(sqlite_engine::sqlite_error)?;
    let rows = stmt
        .query_map([collection], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })
        .map_err(sqlite_engine::sqlite_error)?;
    let mut result = std::collections::BTreeMap::new();
    for row in rows {
        let (id, version) = row.map_err(sqlite_engine::sqlite_error)?;
        result.insert(
            id,
            u64::try_from(version)
                .map_err(|_| invalid("invalid stored version / 儲存的版本無效"))?,
        );
        if result.len() > MAX_RECORDS {
            return Err(invalid("retention record limit reached / 已達保留記錄上限"));
        }
    }
    Ok(result)
}

fn remove(
    tx: &Transaction<'_>,
    collection: &str,
    records: &[StoredRecord],
) -> Result<Vec<String>, WeftonError> {
    let targets: Vec<_> = records
        .iter()
        .map(|r| (collection, r.id.as_str()))
        .collect();
    sqlite_crud::guard_pending(tx, &targets)?;
    for record in records {
        sqlite_crud::checked(
            sqlite_crud::row(tx, collection, &record.id)?,
            collection,
            &record.id,
            Some(record.version),
        )?;
        tx.execute(
            "DELETE FROM records WHERE collection=?1 AND id=?2",
            params![collection, record.id],
        )
        .map_err(sqlite_engine::sqlite_error)?;
    }
    Ok(records.iter().map(|r| r.id.clone()).collect())
}

pub(super) fn prune(
    store: &FileStore,
    collection: &str,
    predicate: &dyn Fn(&StoredRecord) -> bool,
    dry_run: bool,
) -> Result<Vec<String>, WeftonError> {
    prune_guarded(store, collection, predicate, dry_run, &[], None, None)
}

pub(crate) fn prune_guarded(
    store: &FileStore,
    collection: &str,
    predicate: &dyn Fn(&StoredRecord) -> bool,
    dry_run: bool,
    guards: &[(&str, &[StoredRecord])],
    protection_counts: Option<&ProtectionCounts>,
    batch_exhausted: Option<&std::cell::Cell<bool>>,
) -> Result<Vec<String>, WeftonError> {
    let budget = sqlite_engine::Budget::new(store._options.lock_timeout);
    let collection = sqlite_crud::route(store, collection)?;
    // A dry run only reads, so it never meets the write minimum; a real prune
    // opens for writing and is refused below it like every other writer.
    let Some(mut db) = (if dry_run {
        sqlite_engine::open_read(&store._options.dir, store._options.lock_timeout)?
    } else {
        sqlite_engine::open(&store._options.dir, store._options.lock_timeout, false)?
    }) else {
        return Ok(Vec::new());
    };
    let cursor_exists: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='retention_scan_cursors')", [], |r| r.get(0)).map_err(sqlite_engine::sqlite_error)?;
    if !dry_run && !cursor_exists {
        sqlite_engine::commit_in_transaction(&mut db, budget, |tx| {
            tx.execute_batch("CREATE TABLE IF NOT EXISTS retention_scan_cursors(collection TEXT PRIMARY KEY, last_rowid INTEGER NOT NULL)").map_err(sqlite_engine::sqlite_error)
        })?;
    }
    let data_version: i64 = db
        .pragma_query_value(None, "data_version", |r| r.get(0))
        .map_err(sqlite_engine::sqlite_error)?;
    let tx = db.transaction().map_err(sqlite_engine::sqlite_error)?;
    for (name, expected) in guards {
        let name = sqlite_crud::route(store, name)?;
        let versions = |rows: &[StoredRecord]| -> std::collections::BTreeMap<String, u64> {
            rows.iter().map(|r| (r.id.clone(), r.version)).collect()
        };
        if guard_versions(&tx, name)? != versions(expected) {
            return Err(invalid("retention snapshot changed / 保留快照已變更"));
        }
    }
    let exists: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='retention_scan_cursors')", [], |r| r.get(0)).map_err(sqlite_engine::sqlite_error)?;
    let mut start: i64 = if exists {
        tx.query_row("SELECT COALESCE((SELECT last_rowid FROM retention_scan_cursors WHERE collection=?1),0)", [collection], |r| r.get(0)).map_err(sqlite_engine::sqlite_error)?
    } else {
        0
    };
    let batch = |start: i64| -> Result<i64, WeftonError> {
        tx.query_row("SELECT COUNT(*) FROM (SELECT rowid FROM records WHERE collection=?1 LIMIT ?3 OFFSET ?2)", params![collection, start, BATCH_SIZE as i64], |r| r.get(0)).map_err(sqlite_engine::sqlite_error)
    };
    let mut count = batch(start)?;
    if count == 0 && start != 0 {
        start = 0;
        count = batch(start)?;
    }
    if let Some(exhausted) = batch_exhausted {
        exhausted.set(count == BATCH_SIZE as i64);
    }
    let records = select(
        &tx,
        collection,
        predicate,
        true,
        protection_counts,
        Some(start),
        false,
    )?;
    if dry_run {
        let targets: Vec<_> = records
            .iter()
            .map(|r| (collection, r.id.as_str()))
            .collect();
        sqlite_crud::guard_pending(&tx, &targets)?;
        for record in &records {
            sqlite_crud::checked(
                sqlite_crud::row(&tx, collection, &record.id)?,
                collection,
                &record.id,
                Some(record.version),
            )?;
        }
        tx.commit().map_err(sqlite_engine::sqlite_error)?;
        return Ok(records.into_iter().map(|r| r.id).collect());
    }
    tx.commit().map_err(sqlite_engine::sqlite_error)?;
    sqlite_engine::commit_in_transaction(&mut db, budget, |tx| {
        let current: i64 = tx
            .pragma_query_value(None, "data_version", |r| r.get(0))
            .map_err(sqlite_engine::sqlite_error)?;
        if current != data_version {
            return Err(invalid("retention snapshot changed / 保留快照已變更"));
        }
        let removed = remove(tx, collection, &records)?;
        let next = if count < BATCH_SIZE as i64 {
            0
        } else {
            start + count - removed.len() as i64
        };
        tx.execute("INSERT INTO retention_scan_cursors(collection,last_rowid) VALUES(?1,?2) ON CONFLICT(collection) DO UPDATE SET last_rowid=excluded.last_rowid", params![collection, next]).map_err(sqlite_engine::sqlite_error)?;
        Ok(removed)
    })
}

pub(super) fn archive_and_prune(
    store: &FileStore,
    collection: &str,
    archive: &str,
    predicate: &dyn Fn(&StoredRecord) -> bool,
    summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
) -> Result<DurableCommit<Vec<String>>, WeftonError> {
    let budget = sqlite_engine::Budget::new(store._options.lock_timeout);
    let collection = sqlite_crud::route(store, collection)?;
    let archive = sqlite_crud::route(store, archive)?;
    if collection == archive {
        return Err(invalid(
            "archive must differ from source / 封存集合必須不同",
        ));
    }
    let Some(mut db) =
        sqlite_engine::open(&store._options.dir, store._options.lock_timeout, false)?
    else {
        return Ok(DurableCommit { value: Vec::new() });
    };
    let value = sqlite_engine::commit_in_transaction(&mut db, budget, |tx| {
        tx.execute_batch("CREATE TABLE IF NOT EXISTS retention_scan_cursors(collection TEXT PRIMARY KEY, last_rowid INTEGER NOT NULL)").map_err(sqlite_engine::sqlite_error)?;
        let cursor_key = format!("archive:{collection}:{archive}");
        let mut start: i64 = tx.query_row("SELECT COALESCE((SELECT last_rowid FROM retention_scan_cursors WHERE collection=?1),0)", [&cursor_key], |r| r.get(0)).map_err(sqlite_engine::sqlite_error)?;
        let batch = |start: i64| -> Result<i64, WeftonError> {
            tx.query_row("SELECT COUNT(*) FROM (SELECT rowid FROM records WHERE collection=?1 LIMIT ?3 OFFSET ?2)", params![collection, start, BATCH_SIZE as i64], |r| r.get(0)).map_err(sqlite_engine::sqlite_error)
        };
        let mut count = batch(start)?;
        if count == 0 && start != 0 {
            start = 0;
            count = batch(start)?;
        }
        let records = select(tx, collection, predicate, true, None, Some(start), false)?;
        for record in &records {
            let summary = summarize(record)?;
            if summary.id.is_empty()
                || summary.fields.contains_key("id")
                || summary.fields.contains_key("version")
                || archive == "audit-obligations"
            {
                return Err(invalid("invalid archive record / 封存紀錄無效"));
            }
            sqlite_crud::guard_pending(tx, &[(archive, &summary.id)])?;
            if sqlite_crud::row(tx, archive, &summary.id)?.is_some() {
                return Err(WeftonError {
                    code: ErrorCode::Conflict,
                    message: "archive record already exists / 封存記錄已存在".into(),
                    details: Default::default(),
                });
            }
            let body = crate::st_audit_log::canonical_json(&JsonValue::Object(summary.fields));
            tx.execute(
                "INSERT INTO records(collection,id,version,body) VALUES(?1,?2,1,?3)",
                params![archive, summary.id, body],
            )
            .map_err(sqlite_engine::sqlite_error)?;
        }
        let removed = remove(tx, collection, &records)?;
        let next = if count < BATCH_SIZE as i64 {
            0
        } else {
            start + count - removed.len() as i64
        };
        tx.execute("INSERT INTO retention_scan_cursors(collection,last_rowid) VALUES(?1,?2) ON CONFLICT(collection) DO UPDATE SET last_rowid=excluded.last_rowid", params![cursor_key, next]).map_err(sqlite_engine::sqlite_error)?;
        Ok(removed)
    })?;
    Ok(DurableCommit { value })
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct ArchiveBatchOutcome {
    pub moved: Vec<String>,

    pub skipped: Vec<String>,
    pub next: i64,

    pub done: bool,
}

pub(crate) fn archive_and_prune_tolerant(
    store: &FileStore,
    collection: &str,
    archive: &str,
    start: i64,
    predicate: &dyn Fn(&StoredRecord) -> bool,
    summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
) -> Result<DurableCommit<ArchiveBatchOutcome>, WeftonError> {
    let budget = sqlite_engine::Budget::new(store._options.lock_timeout);
    let collection = sqlite_crud::route(store, collection)?;
    let archive = sqlite_crud::route(store, archive)?;
    if collection == archive {
        return Err(invalid(
            "archive must differ from source / 封存集合必須不同",
        ));
    }
    let Some(mut db) =
        sqlite_engine::open(&store._options.dir, store._options.lock_timeout, false)?
    else {
        return Ok(DurableCommit {
            value: ArchiveBatchOutcome {
                done: true,
                ..ArchiveBatchOutcome::default()
            },
        });
    };
    let value = sqlite_engine::commit_in_transaction(&mut db, budget, |tx| {
        let count: i64 = tx.query_row("SELECT COUNT(*) FROM (SELECT rowid FROM records WHERE collection=?1 LIMIT ?3 OFFSET ?2)", params![collection, start, BATCH_SIZE as i64], |r| r.get(0)).map_err(sqlite_engine::sqlite_error)?;
        let done = count < BATCH_SIZE as i64;
        let records = select(tx, collection, predicate, true, None, Some(start), false)?;
        let mut delete = Vec::new();
        let mut skipped = Vec::new();
        for record in &records {
            let summary = summarize(record)?;
            if summary.id.is_empty()
                || summary.fields.contains_key("id")
                || summary.fields.contains_key("version")
                || archive == "audit-obligations"
            {
                return Err(invalid("invalid archive record / 封存紀錄無效"));
            }
            sqlite_crud::guard_pending(tx, &[(archive, &summary.id)])?;
            match sqlite_crud::row(tx, archive, &summary.id)? {
                None => {
                    let body = crate::st_audit_log::canonical_json(&JsonValue::Object(
                        summary.fields.clone(),
                    ));
                    tx.execute(
                        "INSERT INTO records(collection,id,version,body) VALUES(?1,?2,1,?3)",
                        params![archive, summary.id, body],
                    )
                    .map_err(sqlite_engine::sqlite_error)?;
                    delete.push(record.clone());
                }
                Some((existing, _)) if existing.fields == summary.fields => {
                    delete.push(record.clone());
                }
                Some(_) => {
                    skipped.push(record.id.clone());
                }
            }
        }
        let removed = remove(tx, collection, &delete)?;
        let next = start + count - removed.len() as i64;
        Ok(ArchiveBatchOutcome {
            moved: removed,
            skipped,
            next,
            done,
        })
    })?;
    Ok(DurableCommit { value })
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct PruneBatchOutcome {
    pub removed: Vec<String>,
    pub next: i64,

    pub done: bool,
}

pub(crate) fn prune_window(
    store: &FileStore,
    collection: &str,
    start: i64,
    predicate: &dyn Fn(&StoredRecord) -> bool,
) -> Result<DurableCommit<PruneBatchOutcome>, WeftonError> {
    let budget = sqlite_engine::Budget::new(store._options.lock_timeout);
    let collection = sqlite_crud::route(store, collection)?;
    let Some(mut db) =
        sqlite_engine::open(&store._options.dir, store._options.lock_timeout, false)?
    else {
        return Ok(DurableCommit {
            value: PruneBatchOutcome {
                done: true,
                ..PruneBatchOutcome::default()
            },
        });
    };
    let value = sqlite_engine::commit_in_transaction(&mut db, budget, |tx| {
        let count: i64 = tx.query_row("SELECT COUNT(*) FROM (SELECT rowid FROM records WHERE collection=?1 LIMIT ?3 OFFSET ?2)", params![collection, start, BATCH_SIZE as i64], |r| r.get(0)).map_err(sqlite_engine::sqlite_error)?;
        let done = count < BATCH_SIZE as i64;
        let records = select(tx, collection, predicate, true, None, Some(start), false)?;
        let removed = remove(tx, collection, &records)?;
        let next = start + count - removed.len() as i64;
        Ok(PruneBatchOutcome {
            removed,
            next,
            done,
        })
    })?;
    Ok(DurableCommit { value })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use wefton_state_ports::store::StorePort;

    #[test]
    fn dg_db_a1_atomic_archive_and_dry_run() {
        let root = tempfile::Builder::new()
            .prefix("space 中文 ")
            .tempdir()
            .expect("tempdir");
        let store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: root.path().join("projects").join("p"),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        for id in ["one", "two"] {
            store
                .insert(
                    "tasks",
                    &InsertRecord {
                        id: id.into(),
                        fields: Default::default(),
                    },
                )
                .expect("insert");
        }
        let expected = store.prune("tasks", &|_| true, true).expect("dry run");
        assert_eq!(expected.len(), 2);
        assert_eq!(store.list("tasks", &|_| true).expect("list").len(), 2);
        let mut calls = 0;
        let failed = store.archive_and_prune("tasks", "task-archive", &|_| true, &mut |r| {
            calls += 1;
            if calls == 2 {
                return Err(invalid("test"));
            }
            Ok(InsertRecord {
                id: r.id.clone(),
                fields: r.fields.clone(),
            })
        });
        assert!(failed.is_err());
        assert_eq!(store.list("tasks", &|_| true).expect("list").len(), 2);
        assert!(
            store
                .list("task-archive", &|_| true)
                .expect("archive")
                .is_empty()
        );
        let archived = store
            .archive_and_prune("tasks", "task-archive", &|_| true, &mut |r| {
                Ok(InsertRecord {
                    id: r.id.clone(),
                    fields: r.fields.clone(),
                })
            })
            .expect("archive");
        assert_eq!(archived.value, expected);
        assert!(store.list("tasks", &|_| true).expect("list").is_empty());
        assert_eq!(
            store
                .list("task-archive", &|_| true)
                .expect("archive")
                .len(),
            2
        );
    }

    #[test]
    fn dg_db_fix1_archive_conflict_preserves_source() {
        let root = tempfile::Builder::new()
            .prefix("archive 中文 ")
            .tempdir()
            .expect("tempdir");
        let store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: root.path().join("projects").join("p"),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        let input = InsertRecord {
            id: "t".into(),
            fields: [("state".into(), JsonValue::String("DONE".into()))]
                .into_iter()
                .collect(),
        };
        store.insert("tasks", &input).expect("task");
        store.insert("task-archive", &input).expect("archive");
        let mut summary = |_: &StoredRecord| Ok(input.clone());
        let error = store
            .archive_and_prune("tasks", "task-archive", &|_| true, &mut summary)
            .expect_err("conflict");
        assert_eq!(error.code, ErrorCode::Conflict);
        assert!(store.get("tasks", "t").expect("task").is_some());
        assert!(
            store
                .archive_and_prune("tasks", "tasks", &|_| true, &mut summary)
                .is_err()
        );
    }

    #[test]
    fn dg_db_fix1_indexed_pending_is_retained() {
        let root = tempfile::Builder::new()
            .prefix("pending 中文 ")
            .tempdir()
            .expect("tempdir");
        let store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: root.path().join("projects").join("p"),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        for id in ["held", "free"] {
            let input = InsertRecord {
                id: id.into(),
                fields: [("state".into(), JsonValue::String("DONE".into()))]
                    .into_iter()
                    .collect(),
            };
            store.insert("tasks", &input).expect("insert");
        }
        let db = sqlite_engine::open(&store._options.dir, Duration::from_secs(2), false)
            .expect("open")
            .expect("db");
        db.execute_batch("UPDATE records SET protected_pending=1 WHERE collection='tasks' AND id='held'; INSERT INTO pending_sources(collection,record_id,batch_key,obligation_key) VALUES('tasks','held','b','o');").expect("pending");
        let removed = store.prune("tasks", &|_| true, false).expect("prune");
        assert_eq!(removed, vec!["free"]);
        assert!(store.get("tasks", "held").expect("get").is_some());
        let report = crate::st_record_retention::prune_project_records(
            &store,
            &JsonValue::Object(Default::default()),
            &Default::default(),
            std::time::UNIX_EPOCH,
            false,
        )
        .expect("report");
        assert_eq!(
            report.collections["tasks"].kept_by_reason["pending_audit"],
            1
        );
    }

    #[test]
    fn dg_db_a1_guard_rejects_changed_tasks() {
        let root = tempfile::Builder::new()
            .prefix("guard 中文 ")
            .tempdir()
            .expect("tempdir");
        let store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: root.path().join("projects").join("p"),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        store
            .insert(
                "messages",
                &InsertRecord {
                    id: "message".into(),
                    fields: Default::default(),
                },
            )
            .expect("insert");
        let snapshot = store.list("tasks", &|_| true).expect("snapshot");
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "new".into(),
                    fields: Default::default(),
                },
            )
            .expect("insert task");
        let error = prune_guarded(
            &store,
            "messages",
            &|_| true,
            false,
            &[("tasks", &snapshot)],
            None,
            None,
        )
        .expect_err("snapshot changed");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(error.message.contains("retention snapshot changed"));
        assert!(store.get("messages", "message").expect("read").is_some());
    }

    #[test]
    fn dg_db_fix1_large_collection_advances_in_batches() {
        let root = tempfile::Builder::new()
            .prefix("limit 中文 ")
            .tempdir()
            .expect("tempdir");
        let store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: root.path().join("projects").join("p"),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        let db = sqlite_engine::open(&store._options.dir, Duration::from_secs(2), true)
            .expect("open")
            .expect("database");
        db.execute_batch("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<100001) INSERT INTO records(collection,id,version,body) SELECT 'tasks',printf('t%d',i),1,'{\"state\":\"DONE\"}' FROM n;").expect("insert");
        assert_eq!(
            store.prune("tasks", &|_| true, false).expect("first").len(),
            BATCH_SIZE
        );
        assert_eq!(
            store
                .prune("tasks", &|_| true, false)
                .expect("second")
                .len(),
            BATCH_SIZE
        );
        let count: i64 = db
            .query_row(
                "SELECT count(*) FROM records WHERE collection='tasks'",
                [],
                |row| row.get(0),
            )
            .expect("count");
        assert_eq!(count, 100_001 - 2 * BATCH_SIZE as i64);
    }
    #[test]
    fn dg_db_fix1_batches_oldest_first() {
        let root = tempfile::Builder::new()
            .prefix("oldest 中文 ")
            .tempdir()
            .expect("tempdir");
        let store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: root.path().join("projects").join("p"),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        let db = sqlite_engine::open(&store._options.dir, Duration::from_secs(2), true)
            .expect("open")
            .expect("database");
        db.execute_batch("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<1001) INSERT INTO records(collection,id,version,body) SELECT 'tasks',printf('new%d',i),1,'{\"state\":\"DONE\",\"updatedAt\":\"2020-01-01T00:00:00.000Z\"}' FROM n; INSERT INTO records(collection,id,version,body) VALUES('tasks','old',1,'{\"state\":\"DONE\",\"updatedAt\":\"2010-01-01T00:00:00.000Z\"}');").expect("insert");
        let first = store.prune("tasks", &|_| true, false).expect("prune");
        assert_eq!(first.len(), BATCH_SIZE);
        assert_eq!(first.first().map(String::as_str), Some("old"));
    }
    #[test]
    fn dg_db_fix1_concurrent_write_invalidates_read_snapshot() {
        let root = tempfile::Builder::new()
            .prefix("race 中文 ")
            .tempdir()
            .expect("tempdir");
        let store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: root.path().join("projects").join("p"),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        let record = |id: &str, state: &str| InsertRecord {
            id: id.into(),
            fields: [("state".into(), JsonValue::String(state.into()))]
                .into_iter()
                .collect(),
        };
        store
            .insert("tasks", &record("old", "DONE"))
            .expect("insert");
        let inserted = std::cell::Cell::new(false);
        let result = store.prune(
            "tasks",
            &|_| {
                if !inserted.replace(true) {
                    store
                        .insert("tasks", &record("new", "PENDING"))
                        .expect("concurrent insert");
                }
                true
            },
            false,
        );
        let error = result.expect_err("snapshot changed");
        assert!(error.message.contains("retention snapshot changed"));
        assert!(store.get("tasks", "old").expect("get").is_some());
    }

    #[test]
    fn prune_refuses_format_upgrade_during_selection() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("projects").join("p");
        let store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "old".into(),
                    fields: [("state".into(), JsonValue::String("DONE".into()))].into(),
                },
            )
            .unwrap();
        // Create the scan cursor so the next write is the prune publish.
        assert!(store.prune("tasks", &|_| false, false).unwrap().is_empty());
        let upgraded = std::cell::Cell::new(false);
        let error = store
            .prune(
                "tasks",
                &|_| {
                    if !upgraded.replace(true) {
                        sqlite_engine::format_test::upgrade_before_next_write(&dir);
                    }
                    true
                },
                false,
            )
            .unwrap_err();
        assert!(
            wefton_foundation::core_error::is_schema_write_refusal(&error),
            "{error:?}"
        );
        assert!(store.get("tasks", "old").unwrap().is_some());
    }

    #[test]
    fn write_minimum_refuses_every_prune_writer_but_dry_run() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("projects").join("p");
        let store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        });
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "t1".into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        drop(store);
        // A newer wefton raised the write minimum: reads go on, writes refuse.
        let db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
        db.execute(
            "UPDATE store_meta SET value = '2' WHERE key = 'format_write_min'",
            [],
        )
        .unwrap();
        drop(db);
        let store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        });
        let is_write_refusal = |name: &str, refused: WeftonError| {
            assert_eq!(
                refused.details.get("reason"),
                Some(&JsonValue::String("schema_write_too_new".to_string())),
                "{name}: {}",
                refused.message
            );
        };
        // A dry run only reads, so it lists the row.
        assert_eq!(store.prune("tasks", &|_| true, true).unwrap().len(), 1);
        is_write_refusal("prune", store.prune("tasks", &|_| true, false).unwrap_err());
        is_write_refusal(
            "archive",
            store
                .archive_and_prune("tasks", "task-archive", &|_| true, &mut |record| {
                    Ok(InsertRecord {
                        id: record.id.clone(),
                        fields: record.fields.clone(),
                    })
                })
                .unwrap_err(),
        );
        is_write_refusal(
            "window",
            prune_window(&store, "tasks", 0, &|_| true).unwrap_err(),
        );
        is_write_refusal(
            "tolerant",
            archive_and_prune_tolerant(
                &store,
                "tasks",
                "task-archive",
                0,
                &|_| true,
                &mut |record| {
                    Ok(InsertRecord {
                        id: record.id.clone(),
                        fields: record.fields.clone(),
                    })
                },
            )
            .unwrap_err(),
        );
        // And nothing was removed or moved.
        assert_eq!(store.list("tasks", &|_| true).unwrap().len(), 1);
        assert!(store.list("task-archive", &|_| true).unwrap().is_empty());
    }
}
