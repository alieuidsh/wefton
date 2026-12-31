use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, params};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{
    Bounded, DurableCommit, InsertRecord, StoredRecord, VersionedPatch,
};

use super::{FileStore, sqlite_engine};

#[path = "st_sqlite_reminders.rs"]
pub(super) mod reminders;

pub(super) fn reminder_candidates(
    store: &FileStore,
    query: wefton_state_ports::reminders::Query<'_>,
) -> Result<Vec<wefton_state_ports::reminders::Candidate>, WeftonError> {
    route(store, "tasks")?;
    let budget = budget_of(store);
    sqlite_engine::retry_while_busy(budget, || {
        let Some(db) = super::command::reader(store)? else {
            return Ok(Vec::new());
        };
        reminders::read(&db, query)
    })
}

fn error(code: ErrorCode, message: String, details: BTreeMap<String, JsonValue>) -> WeftonError {
    WeftonError {
        code,
        message,
        details,
    }
}

fn basic(code: ErrorCode, message: impl Into<String>) -> WeftonError {
    error(code, message.into(), BTreeMap::new())
}

fn protected(_id: &str) -> WeftonError {
    error(
        ErrorCode::IntegrityFailure,
        "audit predecessor cannot be verified".to_string(),
        BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String("audit_pending_sources_unavailable".to_string()),
        )]),
    )
}

/// Run a write again while it meets another writer's audit batch. A batch is
/// pending between that writer's two transactions, so a write beside it has
/// to wait, not fail. A batch still pending after the lock timeout was left
/// behind and is refused as before. A refused attempt has written nothing.
pub(super) fn after_predecessor<T>(
    store: &FileStore,
    mut attempt: impl FnMut() -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    // Under the barrier the other writer could never finish.
    use wefton_state_ports::store::authority_reentry::Level;
    let timeout = if Level::Barrier.held() {
        Duration::ZERO
    } else {
        store._options.lock_timeout
    };
    let start = Instant::now();
    loop {
        match attempt() {
            Err(error)
                if matches!(error.details.get("reason"), Some(JsonValue::String(reason))
                    if reason == "audit_predecessor_pending")
                    && start.elapsed() < timeout =>
            {
                std::thread::sleep(Duration::from_millis(2));
            }
            result => return result,
        }
    }
}

pub(super) fn guard_pending(tx: &Connection, targets: &[(&str, &str)]) -> Result<(), WeftonError> {
    let mut keys = std::collections::BTreeSet::new();
    for (collection, id) in targets {
        let mut query = tx
            .prepare(
                "SELECT DISTINCT obligation_key FROM pending_sources WHERE batch_key IN (
                 SELECT batch_key FROM pending_sources WHERE collection=?1 AND record_id=?2
             )",
            )
            .map_err(sqlite_engine::sqlite_error)?;
        let rows = query
            .query_map(params![collection, id], |row| row.get::<_, String>(0))
            .map_err(sqlite_engine::sqlite_error)?;
        for row in rows {
            keys.insert(row.map_err(sqlite_engine::sqlite_error)?);
        }
        if let Some((record, _)) = row(tx, collection, id)? {
            for name in ["pending_audit", "pendingAudit"] {
                let Some(marker) = record.fields.get(name) else {
                    continue;
                };
                if *marker == JsonValue::Null {
                    continue;
                }
                let JsonValue::Object(marker) = marker else {
                    return Err(protected(id));
                };
                let Some(JsonValue::String(key)) = marker.get("key") else {
                    return Err(protected(id));
                };
                let valid_cursor = matches!(
                    marker.get("after_seq"),
                    Some(JsonValue::Number(JsonNumber::Unsigned(_)))
                ) || matches!(marker.get("after_seq"), Some(JsonValue::Number(JsonNumber::Signed(n))) if *n >= 0);
                let valid_event = matches!(marker.get("event"), Some(JsonValue::Object(event))
                    if event.len() == 5
                    && matches!(event.get("actor"), Some(JsonValue::String(_)))
                    && matches!(event.get("action"), Some(JsonValue::String(_)))
                    && event.contains_key("scope") && event.contains_key("correlationId")
                    && matches!(event.get("data"), Some(JsonValue::Object(data))
                        if matches!(data.get("outboxKey"), Some(JsonValue::String(value)) if value == key)));
                if marker.len() != 3 || key.is_empty() || !valid_cursor || !valid_event {
                    return Err(protected(id));
                }
                keys.insert(key.clone());
            }
        }
    }
    if !keys.is_empty() {
        return Err(error(
            ErrorCode::IoError,
            "audit predecessor is pending".to_string(),
            BTreeMap::from([
                (
                    "reason".to_string(),
                    JsonValue::String("audit_predecessor_pending".to_string()),
                ),
                ("committed".to_string(), JsonValue::Bool(false)),
                (
                    "keys".to_string(),
                    JsonValue::Array(keys.into_iter().map(JsonValue::String).collect()),
                ),
            ]),
        ));
    }
    // A check-only batch (a work fence with no row changes) files obligations
    // with no sources and no rows mid-flight, so there is nothing for a
    // beside writer to wait for; anything else unexplained is refused.
    let unknown: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM records AS r WHERE r.protected_pending=1
         AND NOT EXISTS(SELECT 1 FROM pending_sources AS p
             WHERE (p.collection=r.collection AND p.record_id=r.id)
                OR (r.collection='audit-obligations' AND p.obligation_key=r.id))
         AND NOT (r.collection='audit-obligations'
             AND CASE WHEN json_valid(r.body) THEN
                 json_type(r.body,'$.sources') IS 'array'
                 AND json_array_length(r.body,'$.sources') IS 0
                 ELSE 0 END))",
            [],
            |row| row.get(0),
        )
        .map_err(sqlite_engine::sqlite_error)?;
    if unknown {
        return Err(protected(""));
    }
    Ok(())
}

pub(super) fn canonical(collection: &str) -> Result<&str, WeftonError> {
    let original = collection;
    let collection = match collection {
        "guidance_versions" => "guidance-versions",
        "guidance_heads" => "guidance-heads",
        "budget_reservations" => "budget-reservations",
        "review_copy_bindings" => "review-copy-bindings",
        "review_copy_sequences" => "review-copy-sequences",
        "leader_bindings" => "leader-bindings",
        "recovery_work_scope" => "recovery-work-scope",
        "recovery_dispatch_claims" => "recovery-dispatch-claims",
        "review_fix_loops" => "review-fix-loops",
        "review_packets" => "review-packets",
        "review_sources" => "review-sources",
        "review_snapshots" => "review-snapshots",
        "review_records" => "review-records",
        "quality_events" => "quality-events",
        "native_provenance" => "native-provenance",
        "native_runtimes" => "native-runtimes",
        "recovery_summary_notices" => "recovery-summary-notices",
        "tasks_messages_recovery" => "tasks-messages-recovery",
        "startup_choice" => "startup-choice",
        "usage_health" => "usage-health",
        "usage_pool_sources" => "usage-pool-sources",
        "setup_progress" => "setup-progress",
        "active_artifact" => "active-artifact",
        "wefton.native.staged" => "wefton-native-staged",
        other => other,
    };
    let mut chars = collection.bytes();
    if !matches!(chars.next(), Some(b'a'..=b'z'))
        || !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    {
        return Err(basic(
            ErrorCode::InvalidInput,
            format!("invalid collection name: {original}"),
        ));
    }
    Ok(collection)
}

pub(super) fn route<'a>(store: &FileStore, collection: &'a str) -> Result<&'a str, WeftonError> {
    let collection = canonical(collection)?;
    let project = store
        ._options
        .dir
        .parent()
        .and_then(|path| path.file_name())
        .is_some_and(|name| name == "projects");
    let global = matches!(
        collection,
        "projects"
            | "libraries"
            | "plugins"
            | "red-list-intents"
            | "model-policy"
            | "runtime-model-lists"
            | "runtime-model-sources"
            | "runner-runtime-schedule"
            | "plugin-versions"
            | "plugin-pins"
            | "effect-authorization"
            | "review-copy-sequences"
            | "seat-refresh-operations"
            | "runtime-holds"
            | "outside-turn-reports"
            | "runtime-lists"
            | "runtime-vendor-pools"
            | "runtime-failover-selection"
            | "runtime-failover-audit"
            | "runtime-failover-notices"
            // A proposal is decided by its id alone; the record names its project.
            | "mcp-servers"
            | "maintenance-last-pass"
            | "held-quota-read"
            | "reply-retention"
            | "maintenance-host-failure"
            | "copy-sweep"
            | "host-retention-claim"
            | "native-provenance"
            | "native-runtimes"
            | "context-state"
            | "api-routes"
            | "api-route-lists"
            | "api-route-health"
            | "api-route-stops"
            | "api-route-busy"
            | "api-route-limits"
            | "api-route-cache"
            | "api-route-turns"
            | "api-usage"
            | "budget-pool-turns"
            | "sign-in-refused"
            | "sign-in-checks"
    );

    let both_scopes = matches!(
        collection,
        "audit-obligations"
            | "runtime-probes"
            | "usage-blocked"
            | "usage-health"
            | "usage-health-bindings"
    );
    if !both_scopes && global == project {
        return Err(basic(
            ErrorCode::InvalidInput,
            "collection requires a different store scope",
        ));
    }
    Ok(collection)
}

fn open(
    store: &FileStore,
    budget: sqlite_engine::Budget,
    create: bool,
) -> Result<Option<Connection>, WeftonError> {
    match store.must_exist_pin() {
        Some(pin) => {
            sqlite_engine::open_pinned(&store._options.dir, budget.remaining(), create, pin)
        }
        // Unpinned first use, setup and restore; reads pass create=false
        // and make nothing either way.
        None => sqlite_engine::open(&store._options.dir, budget.remaining(), create),
    }
}

fn budget_of(store: &FileStore) -> sqlite_engine::Budget {
    sqlite_engine::Budget::new(store._options.lock_timeout)
}

pub(super) fn decode(id: String, version: i64, body: String) -> Result<StoredRecord, WeftonError> {
    let JsonValue::Object(fields) = crate::st_state_files::parse_json_text(&body)
        .map_err(|_| basic(ErrorCode::IoError, "invalid stored record"))?
    else {
        return Err(basic(ErrorCode::IoError, "invalid stored record"));
    };
    let version =
        u64::try_from(version).map_err(|_| basic(ErrorCode::IoError, "invalid stored version"))?;
    if version == 0 || fields.contains_key("id") || fields.contains_key("version") {
        return Err(basic(ErrorCode::IoError, "invalid stored record"));
    }
    Ok(StoredRecord {
        id,
        version,
        fields,
    })
}

fn recovery_evidence(db: &Connection, collection: &str) -> Result<(), WeftonError> {
    let raw = match collection {
        "recovery-work-scope" => "recovery_work_scope",
        "recovery-dispatch-claims" => "recovery_dispatch_claims",
        _ => return Ok(()),
    };
    let occupied = |name: &str| -> Result<bool, WeftonError> {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)
             OR EXISTS(SELECT 1 FROM records WHERE collection=?1)",
            [name],
            |row| row.get(0),
        )
        .map_err(sqlite_engine::sqlite_error)
    };
    if occupied(raw)? {
        let (code, message, reason) = if occupied(collection)? {
            (
                ErrorCode::Conflict,
                "collection alias collision",
                "collection_alias_collision",
            )
        } else {
            (
                ErrorCode::IntegrityFailure,
                "legacy recovery collection evidence requires migration",
                "recovery_namespace_migration_required",
            )
        };
        return Err(error(
            code,
            message.to_string(),
            BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]),
        ));
    }
    Ok(())
}

fn query_record_row(
    db: &Connection,
    collection: &str,
    id: &str,
) -> Result<Option<(i64, String, i64)>, WeftonError> {
    let has_pending: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('records') WHERE name='protected_pending')",
            [],
            |row| row.get(0),
        )
        .map_err(sqlite_engine::sqlite_error)?;
    let sql = if has_pending {
        "SELECT version,body,protected_pending FROM records WHERE collection=?1 AND id=?2"
    } else {
        "SELECT version,body,0 FROM records WHERE collection=?1 AND id=?2"
    };
    db.query_row(sql, params![collection, id], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    })
    .optional()
    .map_err(sqlite_engine::sqlite_error)
}

pub(crate) fn row(
    db: &Connection,
    collection: &str,
    id: &str,
) -> Result<Option<(StoredRecord, bool)>, WeftonError> {
    recovery_evidence(db, collection)?;
    let found = query_record_row(db, collection, id)?;
    found
        .map(|(version, body, pending)| {
            decode(id.to_string(), version, body).map(|record| (record, pending != 0))
        })
        .transpose()
}

pub(crate) const MAX_SNAPSHOT_BODY_BYTES: u64 = 4 * 1024 * 1024;

pub(crate) fn snapshot_row(
    db: &Connection,
    collection: &str,
    id: &str,
    end: Option<std::time::Instant>,
) -> Result<Option<(StoredRecord, bool)>, WeftonError> {
    recovery_evidence(db, collection)?;
    let length: Option<i64> = db
        .query_row(
            "SELECT length(CAST(body AS BLOB)) FROM records WHERE collection=?1 AND id=?2",
            params![collection, id],
            |row| row.get(0),
        )
        .optional()
        .map_err(sqlite_engine::sqlite_error)?;
    let Some(length) = length else {
        return Ok(None);
    };
    if end.is_some_and(|end| std::time::Instant::now() >= end) {
        return Err(error(
            ErrorCode::IoError,
            "storage snapshot unavailable".to_string(),
            BTreeMap::from([(
                "reason".to_string(),
                JsonValue::String("snapshot_deadline_expired".to_string()),
            )]),
        ));
    }
    let length = u64::try_from(length).unwrap_or(u64::MAX);
    if length > MAX_SNAPSHOT_BODY_BYTES {
        return Err(error(
            ErrorCode::LimitExceeded,
            "stored record exceeds the snapshot size limit".to_string(),
            BTreeMap::from([(
                "reason".to_string(),
                JsonValue::String("snapshot_body_oversized".to_string()),
            )]),
        ));
    }
    let found = query_record_row(db, collection, id)?;
    found
        .map(|(version, body, pending)| {
            decode(id.to_string(), version, body).map(|record| (record, pending != 0))
        })
        .transpose()
}

pub(super) fn checked(
    row: Option<(StoredRecord, bool)>,
    collection: &str,
    id: &str,
    version: Option<u64>,
) -> Result<StoredRecord, WeftonError> {
    let (record, pending) =
        row.ok_or_else(|| basic(ErrorCode::NotFound, format!("{collection}/{id} not found")))?;
    if pending
        || collection == "audit-obligations"
        || record
            .fields
            .get("pending_audit")
            .is_some_and(|value| *value != JsonValue::Null)
        || record
            .fields
            .get("pendingAudit")
            .is_some_and(|value| *value != JsonValue::Null)
    {
        return Err(protected(id));
    }
    if let Some(expected) = version
        && expected != record.version
    {
        return Err(error(
            ErrorCode::Conflict,
            format!("{collection}/{id} version mismatch"),
            BTreeMap::from([
                (
                    "expected".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(expected)),
                ),
                (
                    "actual".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(record.version)),
                ),
            ]),
        ));
    }
    Ok(record)
}

pub(super) fn retain_stall_row(collection: &str) -> bool {
    use wefton_state_ports::stall_zero::*;
    matches!(
        collection,
        DISPATCHES
            | REQUESTS
            | ENDS
            | EVENTS
            | EVENT_HEAD
            | WAKE_OBLIGATIONS
            | RUNNER_HEALTH
            | WATCHDOG_HOOK
            | PRELAUNCH_REPLAY
            | REPLAY_CHILD
            | CONSUMPTION
    )
}

pub(super) fn refuse_stall_delete(collection: &str) -> Result<(), WeftonError> {
    if retain_stall_row(collection) {
        return Err(basic(
            ErrorCode::Forbidden,
            "dispatch history requires explicit retention",
        ));
    }
    Ok(())
}

/// A pending task may name its future worker. When work starts, the review
/// and promotion must have the commit the worker starts from.
pub(super) fn refuse_unbased_task(
    db: &Connection,
    collection: &str,
    id: &str,
    fields: &BTreeMap<String, JsonValue>,
) -> Result<(), WeftonError> {
    let text = |fields: &BTreeMap<String, JsonValue>, key: &str| match fields.get(key) {
        Some(JsonValue::String(value)) => value.clone(),
        _ => String::new(),
    };
    let assignee = text(fields, "assignee");
    let state = text(fields, "state");
    if collection != "tasks"
        || assignee.is_empty()
        || state == "PENDING"
        || !text(fields, "assignedBase").is_empty()
    {
        return Ok(());
    }
    // Existing assignments may predate the rule. A pending assignment
    // becomes subject to it when it moves into work.
    let starts_work = matches!(state.as_str(), "ASSIGNED" | "IN_PROGRESS" | "REPORTED");
    if row(db, "tasks", id)?.is_some_and(|(old, _)| {
        text(&old.fields, "assignee") == assignee
            && !(starts_work && text(&old.fields, "state") == "PENDING")
    }) {
        return Ok(());
    }
    let Some((agent, _)) = row(db, "agents", &assignee)? else {
        return Ok(());
    };
    let base = text(&agent.fields, "base");
    if matches!(text(&agent.fields, "role").as_str(), "worker" | "engineer")
        && base.len() == 40
        && base.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(basic(
            ErrorCode::Conflict,
            "a task cannot be given to a seat without the commit it starts from (task_base_missing) / 沒有起點提交的任務不能指派給座位（task_base_missing）",
        ));
    }
    Ok(())
}

pub(super) fn write(
    tx: &Connection,
    collection: &str,
    record: &StoredRecord,
) -> Result<(), WeftonError> {
    use wefton_state_ports::stall_zero::{ENDS, EVENTS, REQUESTS};
    if matches!(collection, ENDS | EVENTS | REQUESTS) {
        return Err(basic(
            ErrorCode::Forbidden,
            "dispatch history record is immutable",
        ));
    }
    if record.fields.contains_key("id") || record.fields.contains_key("version") {
        return Err(basic(
            ErrorCode::InvalidInput,
            "record fields contain reserved keys",
        ));
    }
    let version = i64::try_from(record.version)
        .map_err(|_| basic(ErrorCode::InvalidInput, "record version overflow"))?;
    refuse_unbased_task(tx, collection, &record.id, &record.fields)?;
    let body = crate::st_audit_log::canonical_json(&JsonValue::Object(record.fields.clone()));
    tx.execute(
        "UPDATE records SET version=?1,body=?2 WHERE collection=?3 AND id=?4",
        params![version, body, collection, record.id],
    )
    .map_err(sqlite_engine::sqlite_error)?;
    Ok(())
}

/// The version `get` would give on this connection.
pub(super) fn version(
    store: &FileStore,
    db: &rusqlite::Connection,
    collection: &str,
    id: &str,
) -> Result<Option<u64>, WeftonError> {
    if let Some((record, _)) = row(db, collection, id)? {
        return Ok(Some(record.version));
    }
    if collection == "messages"
        && let Ok(archive) = route(store, crate::st_message_archive::MESSAGE_ARCHIVE)
        && let Some((record, _)) = row(db, archive, id)?
    {
        return Ok(Some(record.version));
    }
    Ok(None)
}

pub(super) fn get(
    store: &FileStore,
    collection: &str,
    id: &str,
) -> Result<Option<StoredRecord>, WeftonError> {
    // A read that meets a held lock is tried again inside the budget; a
    // read that fails for real returns at once.
    let budget = budget_of(store);
    sqlite_engine::retry_while_busy(budget, || {
        let collection = route(store, collection)?;
        let Some(db) = super::command::reader(store)? else {
            return Ok(None);
        };
        get_in(&db, store, collection, id)
    })
}

fn get_in(
    db: &Connection,
    store: &FileStore,
    collection: &str,
    id: &str,
) -> Result<Option<StoredRecord>, WeftonError> {
    if let Some((record, _)) = row(db, collection, id)? {
        super::count_read_decode();
        return Ok(Some(record));
    }

    if collection == "messages"
        && let Ok(archive) = route(store, crate::st_message_archive::MESSAGE_ARCHIVE)
        && let Some((record, _)) = row(db, archive, id)?
    {
        super::count_read_decode();
        return Ok(Some(record));
    }
    Ok(None)
}

fn index_id(id: &str) -> Option<u32> {
    let number: u32 = id.parse().ok()?;
    (number != u32::MAX && number.to_string() == id).then_some(number)
}

pub(super) fn list(
    store: &FileStore,
    collection: &str,
    predicate: &dyn Fn(&StoredRecord) -> bool,
) -> Result<Vec<StoredRecord>, WeftonError> {
    let budget = budget_of(store);
    sqlite_engine::retry_while_busy(budget, || {
        let collection = route(store, collection)?;
        let Some(db) = super::command::reader(store)? else {
            return Ok(Vec::new());
        };
        list_in(&db, collection, predicate)
    })
}

fn list_in(
    db: &Connection,
    collection: &str,
    predicate: &dyn Fn(&StoredRecord) -> bool,
) -> Result<Vec<StoredRecord>, WeftonError> {
    recovery_evidence(db, collection)?;
    let mut statement = db
        .prepare("SELECT id,version,body FROM records WHERE collection=?1 ORDER BY rowid")
        .map_err(sqlite_engine::sqlite_error)?;
    let rows = statement
        .query_map([collection], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(sqlite_engine::sqlite_error)?;
    let mut values = Vec::new();
    for item in rows {
        let (id, version, body) = item.map_err(sqlite_engine::sqlite_error)?;
        super::count_scan_decode();
        let record = decode(id, version, body)?;
        if predicate(&record) {
            values.push(record);
        }
    }
    values.sort_by_key(|record| index_id(&record.id).map_or((1, 0), |index| (0, index)));
    Ok(values)
}

/// Bounded scan over one collection: rows stream from the statement one at
/// a time (the collection is never collected whole), each row is decoded
/// and checked against the predicate, and the scan stops at
/// `max_matches + 1` matches or `max_scanned` scanned rows with
/// [`Bounded::Exceeded`] so the caller fails closed.
/// Keyed read: the rows whose fields equal every (key, value) pair.
/// SQLite filters on the stored JSON, so only matching rows are decoded;
/// the `records_message_key` expression index answers the message
/// idempotency lookup without touching other rows. Keys are restricted to
/// a JSON-path-safe charset because they are inlined into the statement
/// (literals, not parameters, so the planner can prove the partial index
/// applies); anything else falls back to a filtered scan. The extracts
/// are guarded by `json_valid`, mirroring the index: an unreadable body
/// never matches a keyed read (direct reads still report it), and the
/// index never refuses a corrupt row's write.
pub(super) fn find_by_fields(
    store: &FileStore,
    collection: &str,
    fields: &[(&str, &str)],
) -> Result<Vec<StoredRecord>, WeftonError> {
    let budget = budget_of(store);
    sqlite_engine::retry_while_busy(budget, || {
        let collection = route(store, collection)?;
        let Some(db) = super::command::reader(store)? else {
            return Ok(Vec::new());
        };
        recovery_evidence(&db, collection)?;
        let key_ok = |key: &str| {
            !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        };
        if fields.is_empty() || !fields.iter().all(|(key, _)| key_ok(key)) {
            return list_in(&db, collection, &|row| {
                fields.iter().all(|(key, want)| {
                    matches!(row.fields.get(*key), Some(JsonValue::String(value)) if value == *want)
                })
            });
        }
        // `route` canonicalised the collection to lowercase ASCII letters,
        // digits and dashes, so inlining it cannot change the statement.
        let mut sql =
            format!("SELECT id,version,body FROM records WHERE collection='{collection}'");
        for (key, _) in fields {
            sql.push_str(&format!(
                " AND (CASE WHEN json_valid(body) THEN json_extract(body,'$.{key}') END)=?"
            ));
        }
        let wants: Vec<String> = fields.iter().map(|(_, want)| (*want).to_owned()).collect();
        let mut statement = db.prepare(&sql).map_err(sqlite_engine::sqlite_error)?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(wants.iter()), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(sqlite_engine::sqlite_error)?;
        let mut values = Vec::new();
        for item in rows {
            let (id, version, body) = item.map_err(sqlite_engine::sqlite_error)?;
            // A keyed read is not a scan: only matching rows decode.
            values.push(decode(id, version, body)?);
        }
        values.sort_by_key(|record| index_id(&record.id).map_or((1, 0), |index| (0, index)));
        Ok(values)
    })
}

pub(super) fn open_tasks_for_agent(
    store: &FileStore,
    agent: &str,
    limit: usize,
) -> Result<Vec<StoredRecord>, WeftonError> {
    route(store, "tasks")?;
    let budget = budget_of(store);
    sqlite_engine::retry_while_busy(budget, || {
        let Some(db) = super::command::reader(store)? else {
            return Ok(Vec::new());
        };
        recovery_evidence(&db, "tasks")?;
        let mut query = db.prepare(
            "SELECT id,version,body FROM records WHERE collection='tasks'
             AND (CASE WHEN json_valid(body) THEN json_extract(body,'$.assignee') END)=?1
             AND (CASE WHEN json_valid(body) THEN json_extract(body,'$.state') END)
                 IN ('PENDING','READY','ASSIGNED','IN_PROGRESS','REPORTED','VERIFIED')
             ORDER BY (CASE WHEN json_valid(body) THEN json_extract(body,'$.state') END),id LIMIT ?2"
        ).map_err(sqlite_engine::sqlite_error)?;
        let mut rows = query
            .query(params![agent, i64::try_from(limit).unwrap_or(i64::MAX)])
            .map_err(sqlite_engine::sqlite_error)?;
        let mut found = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite_engine::sqlite_error)? {
            let id = row.get(0).map_err(sqlite_engine::sqlite_error)?;
            let version = row.get(1).map_err(sqlite_engine::sqlite_error)?;
            let body = row.get(2).map_err(sqlite_engine::sqlite_error)?;
            found.push(decode(id, version, body)?);
        }
        Ok(found)
    })
}

pub(super) fn list_bounded(
    store: &FileStore,
    collection: &str,
    predicate: &dyn Fn(&StoredRecord) -> bool,
    max_matches: usize,
    max_scanned: usize,
) -> Result<Bounded<Vec<StoredRecord>>, WeftonError> {
    let budget = budget_of(store);
    sqlite_engine::retry_while_busy(budget, || {
        let collection = route(store, collection)?;
        let Some(db) = super::command::reader(store)? else {
            return Ok(Bounded::Complete(Vec::new()));
        };
        recovery_evidence(&db, collection)?;
        let mut statement = db
            .prepare("SELECT id,version,body FROM records WHERE collection=?1 ORDER BY rowid")
            .map_err(sqlite_engine::sqlite_error)?;
        let mut rows = statement
            .query([collection])
            .map_err(sqlite_engine::sqlite_error)?;
        let mut values = Vec::new();
        let mut scanned: usize = 0;
        while let Some(row) = rows.next().map_err(sqlite_engine::sqlite_error)? {
            let id: String = row.get(0).map_err(sqlite_engine::sqlite_error)?;
            let version: i64 = row.get(1).map_err(sqlite_engine::sqlite_error)?;
            let body: String = row.get(2).map_err(sqlite_engine::sqlite_error)?;
            super::count_scan_decode();
            scanned = scanned.saturating_add(1);
            let record = decode(id, version, body)?;
            if predicate(&record) {
                values.push(record);
                if values.len() > max_matches {
                    return Ok(Bounded::Exceeded {
                        matches_seen: values.len(),
                        scanned,
                    });
                }
            }
            if scanned >= max_scanned {
                return Ok(Bounded::Exceeded {
                    matches_seen: values.len(),
                    scanned,
                });
            }
        }
        values.sort_by_key(|record| index_id(&record.id).map_or((1, 0), |index| (0, index)));
        Ok(Bounded::Complete(values))
    })
}

pub(super) fn insert(
    store: &FileStore,
    collection: &str,
    input: &InsertRecord,
) -> Result<DurableCommit<StoredRecord>, WeftonError> {
    let mut wake = store.wake_batch();
    let collection = route(store, collection)?;
    if input.id.is_empty() {
        return Err(basic(
            ErrorCode::InvalidInput,
            "record.id must be a non-empty string",
        ));
    }
    if collection == "audit-obligations" {
        return Err(protected(&input.id));
    }
    let budget = budget_of(store);
    let Some(mut db) = open(store, budget, true)? else {
        return Err(basic(ErrorCode::IoError, "database unavailable"));
    };
    let record = after_predecessor(store, || {
        sqlite_engine::commit_records(&mut db, budget, |tx| {
            guard_pending(tx, &[(collection, &input.id)])?;
            if let Some((_, pending)) = row(tx, collection, &input.id)? {
                if pending {
                    return Err(protected(&input.id));
                }
                return Err(basic(
                    ErrorCode::Conflict,
                    format!("{collection}/{} already exists", input.id),
                ));
            }
            if input.fields.contains_key("id") || input.fields.contains_key("version") {
                return Err(basic(
                    ErrorCode::InvalidInput,
                    "record fields contain reserved keys",
                ));
            }
            refuse_unbased_task(tx, collection, &input.id, &input.fields)?;
            let body =
                crate::st_audit_log::canonical_json(&JsonValue::Object(input.fields.clone()));
            tx.execute(
                "INSERT INTO records(collection,id,version,body) VALUES(?1,?2,1,?3)",
                params![collection, input.id, body],
            )
            .map_err(sqlite_engine::sqlite_error)?;
            Ok(StoredRecord {
                id: input.id.clone(),
                version: 1,
                fields: input.fields.clone(),
            })
        })
    })?;
    wake.change(collection, None, &record);
    wake.committed = true;
    Ok(DurableCommit { value: record })
}

pub(super) fn update(
    store: &FileStore,
    collection: &str,
    id: &str,
    expected: Option<u64>,
    mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
) -> Result<DurableCommit<StoredRecord>, WeftonError> {
    update_with_snapshot(store, collection, id, expected, &mut |record, _| {
        mutator(record)
    })
}

struct Snapshot<'a> {
    store: &'a FileStore,
    db: &'a Connection,
}

impl wefton_state_ports::store::RecordSnapshot for Snapshot<'_> {
    fn reminders(
        &self,
        query: wefton_state_ports::reminders::Query<'_>,
    ) -> Result<Vec<wefton_state_ports::reminders::Candidate>, WeftonError> {
        route(self.store, "tasks")?;
        reminders::read(self.db, query)
    }

    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        get_in(self.db, self.store, route(self.store, collection)?, id)
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        list_in(self.db, route(self.store, collection)?, predicate)
    }
}

pub(super) fn update_with_snapshot(
    store: &FileStore,
    collection: &str,
    id: &str,
    expected: Option<u64>,
    mutator: &mut wefton_state_ports::store::SnapshotMutator<'_>,
) -> Result<DurableCommit<StoredRecord>, WeftonError> {
    let mut wake = store.wake_batch();
    let collection = route(store, collection)?;
    let budget = budget_of(store);
    let Some(mut db) = open(store, budget, true)? else {
        return Err(basic(ErrorCode::IoError, "database unavailable"));
    };
    let value = after_predecessor(store, || {
        wake.projects.clear();
        sqlite_engine::commit_records(&mut db, budget, |tx| {
            guard_pending(tx, &[(collection, id)])?;
            let mut draft = checked(row(tx, collection, id)?, collection, id, expected)?;
            let version = draft
                .version
                .checked_add(1)
                .ok_or_else(|| basic(ErrorCode::InvalidInput, "record version overflow"))?;
            let old = wake.observes(collection).then(|| draft.clone());
            let snapshot = Snapshot { store, db: tx };
            let reader = wefton_state_ports::store::RecordReader::Snapshot(&snapshot);
            let mut result = mutator(&mut draft, reader)?.unwrap_or(draft);
            result.id = id.to_string();
            result.version = version;
            write(tx, collection, &result)?;
            wake.change(collection, old.as_ref(), &result);
            Ok(result)
        })
    })?;
    wake.committed = true;
    Ok(DurableCommit { value })
}

pub(super) fn update_many(
    store: &FileStore,
    collection: &str,
    patches: &[VersionedPatch],
) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
    let mut wake = store.wake_batch();
    let collection = route(store, collection)?;
    if patches.is_empty() {
        return Ok(DurableCommit { value: Vec::new() });
    }
    let budget = budget_of(store);
    let Some(mut db) = open(store, budget, true)? else {
        return Err(basic(ErrorCode::IoError, "database unavailable"));
    };
    let value = after_predecessor(store, || {
        wake.projects.clear();
        sqlite_engine::commit_records(&mut db, budget, |tx| {
            let targets: Vec<_> = patches
                .iter()
                .map(|patch| (collection, patch.id.as_str()))
                .collect();
            guard_pending(tx, &targets)?;
            let mut values = Vec::new();
            let mut ids = std::collections::BTreeSet::new();
            for patch in patches {
                if !ids.insert(&patch.id) {
                    return Err(basic(ErrorCode::InvalidInput, "duplicate record id"));
                }
                let mut record = checked(
                    row(tx, collection, &patch.id)?,
                    collection,
                    &patch.id,
                    Some(patch.version),
                )?;
                let old = wake.observes(collection).then(|| record.clone());
                record.version = record
                    .version
                    .checked_add(1)
                    .ok_or_else(|| basic(ErrorCode::InvalidInput, "record version overflow"))?;
                record.fields.extend(patch.patch.clone());
                wake.change(collection, old.as_ref(), &record);
                values.push(record);
            }
            for record in &values {
                write(tx, collection, record)?;
            }
            Ok(values)
        })
    })?;
    wake.committed = true;
    Ok(DurableCommit { value })
}

pub(super) fn delete(
    store: &FileStore,
    collection: &str,
    id: &str,
    expected: Option<u64>,
) -> Result<DurableCommit<bool>, WeftonError> {
    let collection = route(store, collection)?;
    refuse_stall_delete(collection)?;
    let budget = budget_of(store);
    let Some(mut db) = open(store, budget, true)? else {
        return Err(basic(ErrorCode::IoError, "database unavailable"));
    };
    let value = after_predecessor(store, || {
        sqlite_engine::commit_records(&mut db, budget, |tx| {
            guard_pending(tx, &[(collection, id)])?;
            let found = row(tx, collection, id)?;
            if found.is_none() {
                return Ok(false);
            }
            checked(found, collection, id, expected)?;
            tx.execute(
                "DELETE FROM records WHERE collection=?1 AND id=?2",
                params![collection, id],
            )
            .map_err(sqlite_engine::sqlite_error)?;
            Ok(true)
        })
    })?;
    Ok(DurableCommit { value })
}

#[allow(dead_code)]
pub(crate) fn pending_exists(
    store: &FileStore,
    collection: &str,
    id: &str,
) -> Result<bool, WeftonError> {
    let budget = budget_of(store);
    sqlite_engine::retry_while_busy(budget, || {
        let collection = route(store, collection)?;
        let Some(db) = super::command::reader(store)? else {
            return Ok(false);
        };
        let mapped: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pending_sources WHERE collection=?1 AND record_id=?2)",
                params![collection, id],
                |row| row.get(0),
            )
            .map_err(sqlite_engine::sqlite_error)?;
        Ok(mapped || row(&db, collection, id)?.is_some_and(|(_, pending)| pending))
    })
}

#[cfg(test)]
#[path = "sqlite_crud_tests.rs"]
mod sqlite_crud_tests;
pub(super) fn list_page(
    store: &FileStore,
    collection: &str,
    after: &str,
    limit: usize,
) -> Result<Vec<StoredRecord>, WeftonError> {
    let budget = budget_of(store);
    sqlite_engine::retry_while_busy(budget, || {
        let collection = route(store, collection)?;
        let Some(db) = super::command::reader(store)? else {
            return Ok(Vec::new());
        };
        recovery_evidence(&db, collection)?;
        let mut statement = db
            .prepare("SELECT id,version,body FROM records WHERE collection=?1 AND id>?2 ORDER BY id LIMIT ?3")
            .map_err(sqlite_engine::sqlite_error)?;
        let rows = statement
            .query_map(rusqlite::params![collection, after, limit as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(sqlite_engine::sqlite_error)?;
        let mut values = Vec::new();
        for item in rows {
            let (id, version, body) = item.map_err(sqlite_engine::sqlite_error)?;
            super::count_scan_decode();
            let record = decode(id, version, body)?;
            values.push(record);
        }
        Ok(values)
    })
}

pub(super) fn list_ids(
    store: &FileStore,
    collection: &str,
    ids: &std::collections::HashSet<&str>,
) -> Result<Vec<StoredRecord>, WeftonError> {
    let ids = serde_json::to_string(ids)
        .map_err(|error| basic(ErrorCode::InvalidInput, error.to_string()))?;
    let budget = budget_of(store);
    sqlite_engine::retry_while_busy(budget, || {
        let collection = route(store, collection)?;
        let Some(db) = super::command::reader(store)? else {
            return Ok(Vec::new());
        };
        recovery_evidence(&db, collection)?;
        // Visit only the supplied IDs, even when the collection has a long history.
        let mut statement = db
            .prepare(
                "SELECT r.id,r.version,r.body FROM json_each(?2) AS ids
                      CROSS JOIN records AS r WHERE r.collection=?1 AND r.id=ids.value",
            )
            .map_err(sqlite_engine::sqlite_error)?;
        let mut rows = statement
            .query(params![collection, ids])
            .map_err(sqlite_engine::sqlite_error)?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().map_err(sqlite_engine::sqlite_error)? {
            super::count_read_decode();
            records.push(decode(
                row.get(0).map_err(sqlite_engine::sqlite_error)?,
                row.get(1).map_err(sqlite_engine::sqlite_error)?,
                row.get(2).map_err(sqlite_engine::sqlite_error)?,
            )?);
        }
        Ok(records)
    })
}
