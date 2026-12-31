use wefton_foundation::core_error::{JsonValue, WeftonError};
#[cfg(test)]
use wefton_state_ports::audit::SanitizedAuditEvent;
use wefton_state_ports::store::StatePorts;

use crate::st_store::StorageStatePorts;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqliteFailure {
    pub primary_code: i64,
    pub extended_code: i64,
    pub description: String,
}

impl SqliteFailure {
    pub fn from_error(error: &WeftonError) -> Option<Self> {
        let code = |name: &str| match error.details.get(name) {
            Some(JsonValue::Number(n)) => n.as_i64(),
            _ => None,
        };
        let JsonValue::String(description) = error.details.get("sqlite_description")? else {
            return None;
        };
        Some(Self {
            primary_code: code("sqlite_primary_code")?,
            extended_code: code("sqlite_extended_code")?,
            description: description.clone(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayFailure {
    pub scope: String,
    pub batch_key: String,
    pub keys: Vec<String>,
    pub reason: String,
    pub sqlite: Option<SqliteFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayUnreadable {
    pub project_id: String,
    pub reason: String,
    pub sqlite: Option<SqliteFailure>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RelayReport {
    pub cleared_batches: usize,
    pub appended_keys: usize,
    pub relayed_keys: Vec<String>,
    pub already_present_keys: Vec<String>,
    pub failed: Vec<RelayFailure>,
    pub unreadable: Vec<RelayUnreadable>,
}

#[derive(Debug, Default)]
pub(crate) struct StoreRelay {
    pub(crate) cleared_batches: usize,
    pub(crate) appended_keys: usize,
    pub(crate) relayed_keys: Vec<String>,
    pub(crate) already_present_keys: Vec<String>,
    pub(crate) failed: Vec<RelayFailure>,
}

impl RelayReport {
    fn absorb(&mut self, scope: &str, relay: StoreRelay) {
        self.cleared_batches += relay.cleared_batches;
        self.appended_keys += relay.appended_keys;
        self.relayed_keys.extend(relay.relayed_keys);
        self.already_present_keys.extend(relay.already_present_keys);
        for mut failure in relay.failed {
            failure.scope = scope.to_string();
            self.failed.push(failure);
        }
    }
}

pub fn relay_diagnostic(reason: &str, sqlite: Option<&SqliteFailure>) -> String {
    match sqlite {
        Some(e) => format!(
            "{reason} (SQLite {}/{} {})",
            e.primary_code, e.extended_code, e.description
        ),
        None => reason.to_owned(),
    }
}

fn reason_of(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        _ => error.message.clone(),
    }
}

pub fn relay_pending_obligations(ports: &StorageStatePorts) -> Result<RelayReport, WeftonError> {
    relay_stores(ports, false)
}

/// A live command may read before its first write. Once the non-creating
/// relay has released B, complete an interrupted creation for such commands.
/// Missing databases stay absent. Preview and backup never use this path.
/// Best effort at startup: a store a newer wefton may write keeps its
/// obligations pending here, and the command's own work surfaces the refusal
/// if it writes.
pub fn prepare_command(ports: &StorageStatePorts) -> Result<RelayReport, WeftonError> {
    match relay_stores(ports, true) {
        Err(error) if wefton_foundation::core_error::is_schema_write_refusal(&error) => {
            Ok(RelayReport::default())
        }
        result => result,
    }
}

fn relay_stores(ports: &StorageStatePorts, repair: bool) -> Result<RelayReport, WeftonError> {
    let mut report = RelayReport::default();
    let global = match ports.global_file_store().relay_audit_obligations() {
        Err(error) if reason_of(&error) == "database_not_initialized" => {
            if repair {
                ports.global_file_store().initialize_schema()?;
            }
            return Ok(report);
        }
        result => result?,
    };
    report.absorb("global", global);
    let mut projects: Vec<String> = ports
        .store()
        .list("projects", &|_| true)?
        .into_iter()
        .map(|record| record.id)
        .collect();
    projects.sort();
    projects.dedup();
    for id in projects {
        let relayed =
            ports
                .project_file_store(&id)
                .and_then(|store| match store.relay_audit_obligations() {
                    Err(error) if repair && reason_of(&error) == "database_not_initialized" => {
                        store.initialize_schema()?;
                        Ok(StoreRelay::default())
                    }
                    result => result,
                });
        match relayed {
            Ok(relay) => report.absorb(&id, relay),
            Err(error) if reason_of(&error) == "database_not_initialized" => continue,
            Err(error) if error.details.get("relay_barrier") == Some(&JsonValue::Bool(true)) => {
                return Err(error);
            }
            Err(error) => report.unreadable.push(RelayUnreadable {
                project_id: id,
                reason: reason_of(&error),
                sqlite: SqliteFailure::from_error(&error),
            }),
        }
    }
    Ok(report)
}

#[doc(hidden)]
#[macro_export]
macro_rules! obligation_relay_impl {
    () => {
impl StorageStatePorts {
    pub(crate) fn global_file_store(&self) -> &FileStore {
        &self._store
    }

    pub(crate) fn project_file_store(&self, id: &str) -> Result<&FileStore, WeftonError> {
        use wefton_state_ports::store::StatePorts;
        self.project_store(id)?;
        let mut slot = &self.projects;
        while let Some(node) = slot.get() {
            if node.id == id {
                return Ok(&node.store);
            }
            slot = &node.next;
        }
        Err(input_error("project store unavailable"))
    }
}

struct ObligationRow {
    key: String,
    body: String,
    batch_key: String,
    batch_keys: Vec<String>,
    ordinal: usize,
    after_seq: u64,
    sources: Vec<(String, String, u64, String)>,
    event: wefton_state_ports::audit::SanitizedAuditEvent,
}

fn text(value: Option<&JsonValue>) -> Option<&str> {
    match value {
        Some(JsonValue::String(text)) => Some(text),
        _ => None,
    }
}

fn unsigned(value: Option<&JsonValue>) -> Option<u64> {
    match value {
        Some(JsonValue::Number(JsonNumber::Unsigned(number))) => Some(*number),
        Some(JsonValue::Number(JsonNumber::Signed(number))) => u64::try_from(*number).ok(),
        _ => None,
    }
}

fn reason_of(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        _ => error.message.clone(),
    }
}

fn decode_obligation(
    id: &str,
    version: i64,
    protected: i64,
    body: String,
) -> Result<ObligationRow, WeftonError> {
    let bad = || input_error("audit obligation unreadable");
    if version != 1 || protected != 1 {
        return Err(bad());
    }
    let Ok(JsonValue::Object(fields)) = $crate::st_state_files::parse_json_text(&body) else {
        return Err(bad());
    };
    if fields.len() != 7 || text(fields.get("key")) != Some(id) {
        return Err(bad());
    }
    let after_seq = unsigned(fields.get("after_seq")).ok_or_else(bad)?;
    let batch_key = text(fields.get("batch_key")).ok_or_else(bad)?.to_string();
    let ordinal =
        usize::try_from(unsigned(fields.get("ordinal")).ok_or_else(bad)?).map_err(|_| bad())?;
    let Some(JsonValue::Array(manifest)) = fields.get("batch_keys") else {
        return Err(bad());
    };
    let batch_keys = manifest
        .iter()
        .map(|item| text(Some(item)).map(str::to_string))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(bad)?;
    let distinct: std::collections::BTreeSet<_> = batch_keys.iter().collect();
    if batch_keys.first() != Some(&batch_key)
        || batch_keys.get(ordinal).map(String::as_str) != Some(id)
        || distinct.len() != batch_keys.len()
    {
        return Err(bad());
    }
    let Some(JsonValue::Array(listed)) = fields.get("sources") else {
        return Err(bad());
    };
    let mut sources = Vec::new();
    for item in listed {
        let JsonValue::Object(item) = item else {
            return Err(bad());
        };
        let (Some(collection), Some(source_id), Some(source_version), Some(operation)) = (
            text(item.get("collection")),
            text(item.get("id")),
            unsigned(item.get("version")),
            text(item.get("operation")),
        ) else {
            return Err(bad());
        };
        if item.len() != 4 || !matches!(operation, "insert" | "replace" | "delete") {
            return Err(bad());
        }
        sources.push((
            collection.to_string(),
            source_id.to_string(),
            source_version,
            operation.to_string(),
        ));
    }
    let event_value = fields.get("event").ok_or_else(bad)?;
    let JsonValue::Object(event) = event_value else {
        return Err(bad());
    };
    let (Some(actor), Some(action)) = (text(event.get("actor")), text(event.get("action"))) else {
        return Err(bad());
    };
    let (Some(scope), Some(correlation), Some(data)) = (
        event.get("scope"),
        event.get("correlationId"),
        event.get("data"),
    ) else {
        return Err(bad());
    };
    let keyed = matches!(data, JsonValue::Object(map) if text(map.get("outboxKey")) == Some(id));
    if event.len() != 5 || !keyed {
        return Err(bad());
    }
    let sanitized = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        action,
        scope,
        correlation,
        data,
        &wefton_foundation::redact::held_value_registry(),
    )
    .map_err(|_| bad())?;
    if wefton_state_ports::audit::sanitized_audit_event_value(&sanitized) != event_value {
        return Err(bad());
    }
    Ok(ObligationRow {
        key: id.to_string(),
        body,
        batch_key,
        batch_keys,
        ordinal,
        after_seq,
        sources,
        event: sanitized,
    })
}

fn read_obligation_rows(
    db: &rusqlite::Connection,
) -> Result<Vec<(String, i64, i64, String)>, WeftonError> {
    let has_pending: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('records') WHERE name='protected_pending')",
            params![],
            |row| row.get(0),
        )
        .map_err(sqlite_engine::sqlite_error)?;
    let sql = if has_pending {
        "SELECT id,version,protected_pending,body FROM records
         WHERE collection='audit-obligations' ORDER BY id"
    } else {
        "SELECT id,version,0,body FROM records
         WHERE collection='audit-obligations' ORDER BY id"
    };
    let mut statement = db.prepare(sql).map_err(sqlite_engine::sqlite_error)?;
    let rows = statement
        .query_map(params![], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(sqlite_engine::sqlite_error)?;
    let collected: Result<Vec<_>, _> = rows
        .map(|item| item.map_err(sqlite_engine::sqlite_error))
        .collect();
    collected
}

fn pending_index(
    db: &rusqlite::Connection,
    batch_key: &str,
) -> Result<std::collections::BTreeSet<(String, String, String)>, WeftonError> {
    let mut query = db
        .prepare(
            "SELECT collection,record_id,obligation_key FROM pending_sources WHERE batch_key=?1",
        )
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
    let collected: Result<std::collections::BTreeSet<_>, _> = rows
        .map(|item| item.map_err(sqlite_engine::sqlite_error))
        .collect();
    collected
}

fn relay_batch(
    db: &rusqlite::Transaction<'_>,
    mut head: $crate::st_audit_log::AuditHead<'_>,
    rows: &[ObligationRow],
    allow_append: bool,
) -> Result<(Vec<String>, Vec<String>), WeftonError> {
    let first = rows
        .first()
        .ok_or_else(|| input_error("audit batch empty"))?;
    let keys = &first.batch_keys;
    let consistent = rows.len() == keys.len()
        && rows.iter().enumerate().all(|(index, row)| {
            row.ordinal == index
                && keys.get(index) == Some(&row.key)
                && row.batch_keys == *keys
                && row.sources == first.sources
        });
    if !consistent {
        return Err(input_error("audit batch manifest mismatch"));
    }
    let mut planned: Vec<PlannedSource> = Vec::new();
    for (collection, id, version, operation) in &first.sources {
        let current = sqlite_crud::row(db, collection, id)?.map(|(record, _)| record);
        let (name, after) = match (operation.as_str(), current) {
            ("insert", Some(record)) if record.version == *version => ("insert", Some(record)),
            ("replace", Some(record)) if record.version == *version => ("replace", Some(record)),
            ("delete", None) => ("delete", None),
            _ => return Err(input_error("audit source mismatch")),
        };
        planned.push((collection.clone(), id.clone(), name, after));
    }
    let expected: std::collections::BTreeSet<(String, String, String)> = planned
        .iter()
        .flat_map(|(collection, id, _, _)| {
            keys.iter()
                .map(move |key| (collection.clone(), id.clone(), key.clone()))
        })
        .collect();
    if pending_index(db, &first.batch_key)? != expected {
        return Err(input_error("audit source index mismatch"));
    }
    let mut appended = Vec::new();
    let mut present = Vec::new();
    let mut previous = 0;
    // Reconfirm even a complete, readable record. A crash after write_all
    // can leave it in the page cache without a durable file or directory.

    let mut missing = Vec::new();
    for row in rows {
        if let Some(seq) = head.confirmed_event(&row.key, &row.event, row.after_seq)? {
            // Only a manifest prefix may have survived a crash.
            if !missing.is_empty() || seq <= previous {
                return Err(input_error("audit batch sequence mismatch"));
            }
            previous = seq;
            present.push(row.key.clone());
        } else {
            missing.push(row);
        }
    }
    if !missing.is_empty() {
        if !allow_append {
            return Err(input_error("audit event missing"));
        }
        let events: Vec<_> = missing
            .iter()
            .map(|row| (row.key.clone(), row.event.clone()))
            .collect();
        head.append(&events, false).map_err(|e| match e {
            $crate::st_audit_log::KeyedAppendError::Refused(e)
            | $crate::st_audit_log::KeyedAppendError::Ambiguous(e) => e,
        })?;
        appended.extend(events.into_iter().map(|(key, _)| key));
    }
    let bodies: Vec<String> = rows.iter().map(|row| row.body.clone()).collect();
    StorageStatePorts::clear_in(db, &planned, &first.batch_key, keys, &bodies)?;
    Ok((appended, present))
}

impl wefton_state_ports::store::ProtectedAuditBatches for FileStore {
    fn has_bound_log(&self) -> bool {
        self.audit.is_some()
    }

    fn clear_confirmed(
        &self,
        keys: &[String],
        barrier: &std::path::Path,
        retry: Reservation,
    ) -> Result<(), WeftonError> {
        let audit = self
            .audit
            .as_ref()
            .ok_or_else(|| input_error("audit binding unavailable"))?;
        let root = $crate::st_audit_log::bound_file(audit)
            .parent()
            .ok_or_else(cross_scope)?;
        if barrier != root.join("locks/audit-obligations.lock") {
            return Err(input_error("audit barrier required"));
        }
        let dir = &self._options.dir;
        // Barrier lock files only, never sqlite writes; pinned when the store is.
        let store = match self.must_exist_pin() {
            Some(pin) => super::open_pinned_file_store(
                pin,
                super::FileStoreOptions {
                    dir: root.to_owned(),
                    lock_timeout: retry.remaining(),
                    max_cache_bytes: 0,
                },
            ),
            None => super::open_file_store(super::FileStoreOptions {
                dir: root.to_owned(),
                lock_timeout: retry.remaining(),
                max_cache_bytes: 0,
            }),
        };
        let plan = Plan {
            store: &store,
            path: barrier,
            relative: dir.strip_prefix(root).map_err(|_| cross_scope())?,
            retry: retry.clone(),
        };
        let mut db = sqlite_engine::open(dir, retry.remaining(), false)?
            .ok_or_else(|| input_error("database unavailable"))?;
        let Reserved {
            tx,
            audit,
            barrier: _barrier,
        } = plan.reserve(&mut db, Some(audit), None)?;
        let head = audit.ok_or_else(cross_scope)?.pin()?;
        let mut rows = Vec::new();
        for key in keys {
            use rusqlite::OptionalExtension;
            let Some((version, protected, body)) = tx.query_row(
                "SELECT version,protected_pending,body FROM records WHERE collection='audit-obligations' AND id=?1",
                [key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            ).optional().map_err(sqlite_engine::sqlite_error)? else {continue};
            rows.push(decode_obligation(key, version, protected, body)?);
        }
        // A concurrent relay may have cleared this complete batch after
        // the handoff. A partial manifest is always an integrity failure.
        if rows.is_empty() && !keys.is_empty() {
            return Ok(());
        }
        if rows.len() != keys.len() {
            return Err(input_error("audit batch manifest mismatch"));
        }
        // Only the bound log can attest this batch, even if a caller supplied
        // a different AuditPort. Never append missing events in a clear call.
        relay_batch(&tx, head, &rows, false)?;
        tx.commit().map_err(sqlite_engine::sqlite_error)
    }
}

impl FileStore {
    pub(crate) fn initialize_schema(&self) -> Result<(), WeftonError> {
        match self.must_exist_pin() {
            Some(pin) => sqlite_engine::open_pinned(
                &self._options.dir,
                self._options.lock_timeout,
                true,
                pin,
            ),
            // Unpinned first use, setup and restore.
            None => sqlite_engine::open(&self._options.dir, self._options.lock_timeout, true),
        }
        .map(drop)
    }

    pub(crate) fn relay_audit_obligations(&self) -> Result<StoreRelay, WeftonError> {
        let mut relay = StoreRelay::default();
        let dir = &self._options.dir;
        let timeout = self._options.lock_timeout;
        let unavailable = || {
            refused(
                ErrorCode::Unsupported,
                "audit binding unavailable",
                "audit_binding_unavailable",
                JsonValue::Bool(false),
                Vec::new(),
            )
        };
        let audit = self.audit.as_ref().ok_or_else(unavailable)?;
        let root = if dir
            .parent()
            .and_then(|path| path.file_name())
            .is_some_and(|name| name == "projects")
        {
            dir.parent().and_then(|path| path.parent())
        } else {
            Some(dir.as_path())
        }
        .ok_or_else(unavailable)?;
        if !root.is_absolute() || $crate::st_audit_log::bound_file(audit).parent() != Some(root) {
            return Err(unavailable());
        }
        super::project_locks::ensure_locks_dir(self.must_exist_pin(), root)?;
        // Barrier lock files only, never sqlite writes; pinned when the store is.
        let barrier_store = match self.must_exist_pin() {
            Some(pin) => super::open_pinned_file_store(
                pin,
                super::FileStoreOptions {
                    dir: root.to_path_buf(),
                    lock_timeout: timeout,
                    max_cache_bytes: 0,
                },
            ),
            None => super::open_file_store(super::FileStoreOptions {
                dir: root.to_path_buf(),
                lock_timeout: timeout,
                max_cache_bytes: 0,
            }),
        };
        let path = root.join("locks/audit-obligations.lock");
        let retry = Reservation::new(self, timeout);
        let plan = Plan {
            store: &barrier_store,
            path: &path,
            relative: dir.strip_prefix(root).map_err(|_| cross_scope())?,
            retry: retry.clone(),
        };
        // The scan is read-only and never waits for a creator while holding the
        // global barrier; an idle relay opens nothing for writing, so read
        // commands keep working on a store a newer wefton may write.
        let scan = sqlite_engine::open_read(dir, retry.remaining())?;
        if let Some(scan) = &scan {
            scan.busy_timeout(std::time::Duration::ZERO)
                .map_err(sqlite_engine::sqlite_error)?;
        }
        let (barrier,rows)=retry.checked(&barrier_store,&path,||match &scan {
            Some(db)=>read_obligation_rows(db),
            None=>Ok(Vec::new()),
        }).map_err(|mut error| {
            if matches!(error.details.get("path"),Some(JsonValue::String(p)) if p.ends_with("audit-obligations.lock")) || error.code==ErrorCode::Forbidden {
                error.details.insert("relay_barrier".to_string(),JsonValue::Bool(true));
            }
            error
        })?;
        barrier.release()?;
        let mut batches: BTreeMap<String, Vec<ObligationRow>> = BTreeMap::new();
        for (id, version, protected, body) in rows {
            match decode_obligation(&id, version, protected, body) {
                Ok(row) => batches.entry(row.batch_key.clone()).or_default().push(row),
                Err(error) => relay.failed.push(RelayFailure {
                    scope: String::new(),
                    batch_key: id.clone(),
                    keys: vec![id],
                    reason: reason_of(&error),
                    sqlite: $crate::st_obligation_relay::SqliteFailure::from_error(&error),
                }),
            }
        }
        let mut batches: Vec<_> = batches.into_iter().collect();
        batches.sort_by(|a, b| {
            a.1.iter()
                .map(|row| &row.key)
                .min()
                .cmp(&b.1.iter().map(|row| &row.key).min())
        });
        if batches.is_empty() {
            return Ok(relay);
        }
        // Work to do: open for writing, which refuses below the write minimum
        // like every other writer. Each batch re-validates its rows inside its
        // own reservation, so a scan that raced a concurrent relay clears
        // nothing stale.
        let Some(mut db) = sqlite_engine::open(dir, retry.remaining(), false)? else {
            return Ok(relay);
        };
        db.busy_timeout(std::time::Duration::ZERO)
            .map_err(sqlite_engine::sqlite_error)?;
        for (batch_key, mut rows) in batches {
            rows.sort_by_key(|row| row.ordinal);
            let attempt = (|| {
                let _flush = wefton_state_ports::store::StorePort::begin_host_work(
                    self,
                    wefton_state_ports::host_work::WorkKind::Flush,
                    &batch_key,
                )?;
                let Reserved {
                    tx,
                    audit,
                    barrier: _barrier,
                } = plan.reserve(&mut db, Some(audit), None)?;
                // A concurrent relay may have cleared the snapshot. Never
                // append from a stale scan or accept a partial replacement.
                let mut found = 0;
                for row in &rows {
                    use rusqlite::OptionalExtension;
                    let body:Option<String>=tx.query_row("SELECT body FROM records WHERE collection='audit-obligations' AND id=?1 AND version=1 AND protected_pending=1",[&row.key],|r|r.get(0)).optional().map_err(sqlite_engine::sqlite_error)?;
                    if let Some(body) = body {
                        if body != row.body {
                            return Err(input_error("audit obligation mismatch"));
                        }
                        found += 1;
                    }
                }
                if found == 0 {
                    return Ok(None);
                }
                if found != rows.len() {
                    return Err(input_error("audit batch manifest mismatch"));
                }
                let result = relay_batch(&tx, audit.ok_or_else(cross_scope)?.pin()?, &rows, true)?;
                tx.commit().map_err(sqlite_engine::sqlite_error)?;
                Ok(Some(result))
            })();
            match attempt {
                Ok(None) => continue,
                Ok(Some((appended, present))) => {
                    relay.cleared_batches += 1;
                    relay.appended_keys += appended.len();
                    relay.relayed_keys.extend(appended);
                    relay.already_present_keys.extend(present);
                }
                Err(error) if wefton_foundation::core_error::is_schema_write_refusal(&error) => {
                    return Err(error);
                }
                Err(error) => relay.failed.push(RelayFailure {
                    scope: String::new(),
                    batch_key,
                    keys: rows.iter().map(|row| row.key.clone()).collect(),
                    reason: reason_of(&error),
                    sqlite: $crate::st_obligation_relay::SqliteFailure::from_error(&error),
                }),
            }
        }
        Ok(relay)
    }
}

    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::st_audit_log::{AuditLogOptions, open_audit_log};
    use crate::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::time::Duration;
    use wefton_foundation::core_error::ErrorCode;
    use wefton_state_ports::audit::sanitize_audit_event;
    use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
    use wefton_state_ports::filesystem::{
        AcquisitionRequest, DisposableCopy, EntryStat, FilesystemBoundary, FilesystemPort,
        PinnedEntry,
    };
    use wefton_state_ports::store::{AuditObligation, AuditedChange, DurableCommit, InsertRecord};

    const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";
    const FIRST: &str = "audit.obligation/6131";
    const SECOND: &str = "audit.obligation/6132";
    const BIG: u64 = 5_242_880;

    fn unavailable() -> WeftonError {
        WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: "test adapter unused".to_string(),
            details: BTreeMap::new(),
        }
    }
    struct Unused;
    impl FilesystemPort for Unused {
        fn entry_stat(&self, _: &Path) -> Result<EntryStat, WeftonError> {
            Err(unavailable())
        }
        fn real_path(&self, _: &Path) -> Result<PathBuf, WeftonError> {
            Err(unavailable())
        }
        fn readable_dir(&self, _: &Path) -> Result<bool, WeftonError> {
            Err(unavailable())
        }
        fn checked_path(&self, _: &Path, _: bool) -> Result<Box<dyn PinnedEntry>, WeftonError> {
            Err(unavailable())
        }
        fn acquire(
            &self,
            _: &AcquisitionRequest,
        ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
            Err(unavailable())
        }
        fn allocate_disposable_copy(
            &self,
            _: &AcquisitionRequest,
            _: &Path,
            _: &Path,
        ) -> Result<DisposableCopy, WeftonError> {
            Err(unavailable())
        }
    }
    impl CredentialPort for Unused {
        fn save(
            &self,
            _: &wefton_contracts::usage_records::UsageLaunchContext,
            _: &[u8],
        ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
            Err(unavailable())
        }
        fn acquire(
            &self,
            _: &CredentialReference,
            _: &wefton_contracts::usage_records::UsageLaunchContext,
        ) -> Result<Box<dyn CredentialLease>, WeftonError> {
            Err(unavailable())
        }
    }

    fn fresh_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("wefton-r11b-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("locks")).unwrap();
        root
    }

    fn open(root: &Path, max_segment_bytes: u64) -> StorageStatePorts {
        open_with_timeout(root, max_segment_bytes, Duration::ZERO)
    }
    fn open_with_timeout(
        root: &Path,
        max_segment_bytes: u64,
        lock_timeout: Duration,
    ) -> StorageStatePorts {
        storage_state_ports(
            open_file_store(FileStoreOptions {
                dir: root.to_path_buf(),
                lock_timeout,
                max_cache_bytes: 0,
            }),
            open_audit_log(AuditLogOptions {
                file: root.join("audit.jsonl"),
                lock_timeout,
                max_segment_bytes,
            }),
            Box::new(Unused),
            Box::new(Unused),
        )
    }

    fn event(key: &str) -> SanitizedAuditEvent {
        let data = JsonValue::Object(BTreeMap::from([(
            "outboxKey".to_string(),
            JsonValue::String(key.to_string()),
        )]));
        sanitize_audit_event(
            "human",
            "test",
            &JsonValue::Null,
            &JsonValue::Null,
            &data,
            &wefton_foundation::redact::held_value_registry(),
        )
        .unwrap()
    }

    fn obligations(keys: &[&str]) -> Vec<AuditObligation> {
        keys.iter()
            .map(|key| AuditObligation {
                key: key.to_string(),
                after_seq: 0,
                event: event(key),
            })
            .collect()
    }

    fn insert(collection: &str, id: &str) -> AuditedChange {
        AuditedChange::Insert {
            collection: collection.to_string(),
            record: InsertRecord {
                id: id.to_string(),
                fields: BTreeMap::new(),
            },
        }
    }

    fn crash_global(root: &Path, keys: &[&str]) {
        let crashed = open(root, 1);
        let outcome = crashed
            .store()
            .commit_audited(&[insert("projects", PROJECT)], &obligations(keys));
        assert_eq!(
            outcome.map_err(|error| reason_of(&error)),
            Err("audit_pending".to_string())
        );
    }

    fn pending(ports: &StorageStatePorts, key: &str) -> bool {
        ports
            .store()
            .get("audit-obligations", key)
            .unwrap()
            .is_some()
    }

    fn logged_keys(ports: &StorageStatePorts) -> Vec<String> {
        ports
            .audit()
            .read_since(0, &mut |_| {})
            .unwrap()
            .into_iter()
            .filter_map(|record| match record.data {
                JsonValue::Object(data) => match data.get("outboxKey") {
                    Some(JsonValue::String(key)) => Some(key.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }

    #[test]
    fn r11b_keys_are_relayed_in_manifest_ordinal_order() {
        let root = fresh_root("ordinal-order");
        crash_global(&root, &[SECOND, FIRST]);
        let reopened = open(&root, BIG);
        let report = relay_pending_obligations(&reopened).unwrap();
        assert_eq!(
            report.relayed_keys,
            vec![SECOND.to_string(), FIRST.to_string()]
        );
        assert_eq!(
            logged_keys(&reopened),
            vec![SECOND.to_string(), FIRST.to_string()]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn r11b_barrier_failure_keeps_pending() {
        let root = fresh_root("barrier");
        crash_global(&root, &[FIRST]);
        let reopened = open(&root, BIG);
        let guard = reopened
            .store()
            .acquire_file_lock(
                &root.join("locks").join("audit-obligations.lock"),
                &wefton_state_ports::store::LockOptions {
                    timeout: Duration::ZERO,
                    stale_after: Duration::from_secs(5),
                },
            )
            .unwrap();
        assert!(relay_pending_obligations(&reopened).is_err());
        assert!(pending(&reopened, FIRST));
        assert!(logged_keys(&reopened).is_empty());
        drop(guard);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn r11b_crash_after_commit_relays_once() {
        let root = fresh_root("once");
        crash_global(&root, &[FIRST]);
        let reopened = open(&root, BIG);
        assert!(pending(&reopened, FIRST));
        let report = relay_pending_obligations(&reopened).unwrap();
        assert_eq!(report.cleared_batches, 1);
        assert_eq!(report.appended_keys, 1);
        assert_eq!(report.relayed_keys, vec![FIRST.to_string()]);
        assert!(report.already_present_keys.is_empty());
        assert!(report.failed.is_empty() && report.unreadable.is_empty());
        assert_eq!(logged_keys(&reopened), vec![FIRST.to_string()]);
        assert!(!pending(&reopened, FIRST));
        assert!(
            reopened
                .store()
                .delete("projects", PROJECT, Some(1))
                .is_ok()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn relay_contention_protected_writer_deadline_and_retry() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        use wefton_state_ports::audit::{AuditRelayBudget, relay_audit_obligations};
        use wefton_state_ports::store::reservation::Timer;
        struct AdvancingTimer {
            ticks: Arc<AtomicU64>,
            advance: Arc<AtomicBool>,
            start: u64,
        }
        impl Timer for AdvancingTimer {
            fn elapsed(&self) -> Duration {
                // SQLite's busy callback reads the deadline directly, so
                // advance there as well as in the reservation sleep hook.
                let step = if self.advance.load(Ordering::SeqCst) {
                    100
                } else {
                    0
                };
                Duration::from_millis(
                    self.ticks.fetch_add(step, Ordering::SeqCst) + step - self.start,
                )
            }
            fn sleep(&self, _: Duration) {
                if self.advance.load(Ordering::SeqCst) {
                    self.ticks.fetch_add(100, Ordering::SeqCst);
                }
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        crash_global(&root, &[FIRST, SECOND]);
        let ports = open(&root, BIG);
        let writer = rusqlite::Connection::open(root.join("wefton.db")).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        let mut budget = AuditRelayBudget {
            max_clear_attempts: 3,
            max_rows: 10,
            max_steps: 20,
            max_elapsed: Duration::from_millis(100),
            rows_used: 0,
            steps_used: 0,
            cleared: 0,
            last_elapsed: Duration::ZERO,
        };
        let relay = |budget: &mut AuditRelayBudget| {
            let start = std::time::Instant::now();
            let result = relay_audit_obligations(
                &ports,
                &root.join("locks/audit-obligations.lock"),
                None,
                &wefton_foundation::redact::held_value_registry(),
                budget,
                &|| Duration::ZERO,
            );
            eprintln!(
                "protected elapsed={:?} budget={budget:?} result={result:?}",
                start.elapsed()
            );
            result
        };
        let ticks = Arc::new(AtomicU64::new(0));
        let advance = Arc::new(AtomicBool::new(true));
        let factory_ticks = ticks.clone();
        let factory_advance = advance.clone();
        crate::st_store::with_test_reservation_timer(
            Box::new(move || {
                Arc::new(AdvancingTimer {
                    start: factory_ticks.load(Ordering::SeqCst),
                    ticks: factory_ticks.clone(),
                    advance: factory_advance.clone(),
                })
            }),
            || {
                let start = ticks.load(Ordering::SeqCst);
                let failure = relay(&mut budget).unwrap_err();
                let elapsed = Duration::from_millis(ticks.load(Ordering::SeqCst) - start);
                assert_eq!(
                    failure.details["reason"],
                    JsonValue::String("audit_relay_budget_exhausted".into())
                );
                assert_eq!(
                    failure.details["limit"],
                    JsonValue::String("deadline".into())
                );
                let bound = wefton_state_ports::store::default_lock_options().timeout;
                assert!((bound..bound + Duration::from_secs(2)).contains(&elapsed));
                assert_eq!((budget.steps_used, budget.cleared), (0, 0));
                assert!(pending(&ports, FIRST) && pending(&ports, SECOND));
                writer.execute_batch("ROLLBACK").unwrap();
                // Keep the retry inside the existing post-progress budget.
                advance.store(false, Ordering::SeqCst);
                relay(&mut budget).unwrap();
                assert_eq!((budget.steps_used, budget.cleared), (1, 2));
                assert_eq!(logged_keys(&ports), [FIRST, SECOND]);
                assert!(!pending(&ports, FIRST) && !pending(&ports, SECOND));
            },
        );
    }

    #[test]
    fn real_store_in_process_relay_clears_protected_batch_and_sources() {
        use wefton_state_ports::audit::{AuditRelayBudget, relay_audit_obligations};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        crash_global(&root, &[FIRST, SECOND]);
        let ports = open(&root, BIG);
        let mut budget = AuditRelayBudget {
            max_clear_attempts: 2,
            max_rows: 1,
            max_steps: 100,
            max_elapsed: Duration::from_secs(5),
            rows_used: 0,
            steps_used: 0,
            cleared: 0,
            last_elapsed: Duration::ZERO,
        };
        let relay = |budget: &mut AuditRelayBudget| {
            relay_audit_obligations(
                &ports,
                &root.join("locks/audit-obligations.lock"),
                None,
                &wefton_foundation::redact::held_value_registry(),
                budget,
                &|| Duration::ZERO,
            )
        };
        assert!(relay(&mut budget).is_err());
        assert_eq!(budget.cleared, 0);
        assert!(pending(&ports, FIRST) && pending(&ports, SECOND));
        assert_eq!(logged_keys(&ports), [FIRST]);
        budget.max_rows = 3;
        relay(&mut budget).unwrap();
        assert_eq!(budget.cleared, 2);
        assert!(!pending(&ports, FIRST) && !pending(&ports, SECOND));
        assert_eq!(logged_keys(&ports), [FIRST, SECOND]);
        assert!(
            ports
                .store()
                .delete("projects", PROJECT, Some(1))
                .unwrap()
                .value
        );
    }

    #[test]
    fn relay_requires_sync_before_clearing_visible_key() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        let ports = open(&root, BIG);
        crate::st_audit_log::arm_audit_sync_fault_on_write(1);
        let error = ports
            .store()
            .commit_audited(&[insert("projects", PROJECT)], &obligations(&[FIRST]))
            .unwrap_err();
        assert_eq!(reason_of(&error), "audit_pending");
        assert_eq!(logged_keys(&ports), [FIRST]);
        crate::st_audit_log::FAIL_CONFIRM_SYNC.set(true);
        let failed = relay_pending_obligations(&ports).unwrap();
        assert_eq!(failed.failed[0].reason, "audit_sync_unconfirmed");
        assert!(pending(&ports, FIRST));
        let report = relay_pending_obligations(&ports).unwrap();
        assert_eq!((report.cleared_batches, report.appended_keys), (1, 0));
        assert!(!pending(&ports, FIRST));
        assert_eq!(logged_keys(&ports), [FIRST]);
    }

    #[test]
    fn r11b_already_appended_only_clears() {
        let root = fresh_root("appended");
        crash_global(&root, &[FIRST]);
        let reopened = open(&root, BIG);
        reopened.audit().append(&event(FIRST), &mut |_| {}).unwrap();
        let report = relay_pending_obligations(&reopened).unwrap();
        assert_eq!(report.cleared_batches, 1);
        assert_eq!(report.appended_keys, 0);
        assert!(report.relayed_keys.is_empty());
        assert_eq!(report.already_present_keys, vec![FIRST.to_string()]);
        assert!(report.failed.is_empty());
        assert_eq!(logged_keys(&reopened), vec![FIRST.to_string()]);
        assert!(!pending(&reopened, FIRST));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn r11b_second_open_relays_nothing() {
        let root = fresh_root("second");
        crash_global(&root, &[FIRST]);
        let first_open = open(&root, BIG);
        assert_eq!(
            relay_pending_obligations(&first_open)
                .unwrap()
                .cleared_batches,
            1
        );
        let second_open = open(&root, BIG);
        let report = relay_pending_obligations(&second_open).unwrap();
        assert_eq!(report, RelayReport::default());
        assert_eq!(logged_keys(&second_open), vec![FIRST.to_string()]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn r11b_failed_append_stays_pending() {
        let root = fresh_root("failed");
        crash_global(&root, &[FIRST]);
        let refusing = open(&root, 1);
        let report = relay_pending_obligations(&refusing).unwrap();
        assert_eq!(report.cleared_batches, 0);
        assert_eq!(report.failed.len(), 1);
        assert_eq!(report.failed[0].scope, "global");
        assert_eq!(report.failed[0].keys, vec![FIRST.to_string()]);
        assert!(pending(&refusing, FIRST));
        assert!(
            refusing
                .store()
                .delete("projects", PROJECT, Some(1))
                .is_err()
        );
        let working = open(&root, BIG);
        let report = relay_pending_obligations(&working).unwrap();
        assert_eq!((report.cleared_batches, report.appended_keys), (1, 1));
        assert!(!pending(&working, FIRST));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn r11b_multi_key_batch_cleared_atomically() {
        let root = fresh_root("batch");
        crash_global(&root, &[FIRST, SECOND]);
        let reopened = open(&root, BIG);
        crate::st_audit_log::arm_audit_sync_fault_on_write(1);
        let report = relay_pending_obligations(&reopened).unwrap();
        assert_eq!(report.cleared_batches, 0);
        assert_eq!(report.failed.len(), 1);
        assert_eq!(
            report.failed[0].keys,
            vec![FIRST.to_string(), SECOND.to_string()]
        );
        assert!(pending(&reopened, FIRST) && pending(&reopened, SECOND));
        assert_eq!(logged_keys(&reopened), vec![FIRST.to_string()]);
        assert!(
            reopened
                .store()
                .delete("projects", PROJECT, Some(1))
                .is_err()
        );
        let next = open(&root, BIG);
        let report = relay_pending_obligations(&next).unwrap();
        assert_eq!((report.cleared_batches, report.appended_keys), (1, 1));
        assert!(!pending(&next, FIRST) && !pending(&next, SECOND));
        assert_eq!(
            logged_keys(&next),
            vec![FIRST.to_string(), SECOND.to_string()]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn relay_failed_batch_keeps_safe_sqlite_error() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        crash_global(&root, &[FIRST]);
        let db = rusqlite::Connection::open(root.join("wefton.db")).unwrap();
        db.execute_batch("DROP TABLE pending_sources").unwrap();
        let ports = open(&root, BIG);
        let report = relay_pending_obligations(&ports).unwrap();
        let failure = report.failed[0].sqlite.as_ref().unwrap();
        assert_eq!((failure.primary_code, failure.extended_code), (1, 1));
        assert_eq!(failure.description, "no such table: pending_sources");
        assert!(pending(&ports, FIRST));
    }

    #[test]
    fn relay_unreadable_keeps_safe_sqlite_error() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let ports = open(&root, BIG);
        ports
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: PROJECT.into(),
                    fields: BTreeMap::new(),
                },
            )
            .unwrap();
        let dir = root.join("projects").join(PROJECT);
        assert!(
            relay_pending_obligations(&ports)
                .unwrap()
                .unreadable
                .is_empty()
        );
        assert!(!dir.join("wefton.db").exists());
        let db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
        db.execute_batch("PRAGMA user_version=2;").unwrap();
        let report = relay_pending_obligations(&ports).unwrap();
        let failure = report.unreadable[0].sqlite.as_ref().unwrap();
        assert_eq!((failure.primary_code, failure.extended_code), (1, 1));
        assert_eq!(failure.description, "no such table: records");
    }

    #[test]
    fn r11b_project_store_batch_is_relayed_through_the_registry() {
        let root = fresh_root("project");
        let crashed = open(&root, 1);
        crashed
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: PROJECT.to_string(),
                    fields: BTreeMap::new(),
                },
            )
            .unwrap();
        let outcome = crashed
            .project_store(PROJECT)
            .unwrap()
            .commit_audited(&[insert("tasks", "t1")], &obligations(&[FIRST]));
        assert_eq!(
            outcome.map_err(|error| reason_of(&error)),
            Err("audit_pending".to_string())
        );
        let reopened = open(&root, BIG);
        let guard = reopened
            .store()
            .acquire_file_lock(
                &root.join("locks").join("audit-obligations.lock"),
                &wefton_state_ports::store::LockOptions {
                    timeout: Duration::ZERO,
                    stale_after: Duration::from_secs(5),
                },
            )
            .unwrap();
        assert!(relay_pending_obligations(&reopened).is_err());
        assert!(
            reopened
                .project_store(PROJECT)
                .unwrap()
                .get("audit-obligations", FIRST)
                .unwrap()
                .is_some()
        );
        drop(guard);
        let report = relay_pending_obligations(&reopened).unwrap();
        assert_eq!((report.cleared_batches, report.appended_keys), (1, 1));
        assert!(report.failed.is_empty() && report.unreadable.is_empty());
        let project = reopened.project_store(PROJECT).unwrap();
        assert!(project.get("audit-obligations", FIRST).unwrap().is_none());
        assert!(project.delete("tasks", "t1", Some(1)).is_ok());
        assert_eq!(logged_keys(&reopened), vec![FIRST.to_string()]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn probe_new_startup_wedge_on_crashed_global_db() {
        for wal in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            std::fs::create_dir(root.join("locks")).unwrap();
            let path = root.join("wefton.db");
            if wal {
                rusqlite::Connection::open(&path)
                    .unwrap()
                    .execute_batch("PRAGMA journal_mode=WAL; PRAGMA user_version=0")
                    .unwrap();
            } else {
                std::fs::File::create(&path).unwrap();
            }
            assert_eq!(path.metadata().unwrap().len(), if wal { 4096 } else { 0 });
            for read in [
                crate::st_store::sqlite_engine::open_readonly,
                crate::st_store::sqlite_engine::open,
            ] {
                let now = std::time::Instant::now();
                let err = read(&root, Duration::from_secs(1), false).unwrap_err();
                assert_eq!(reason_of(&err), "database_not_initialized");
                assert!(now.elapsed() < Duration::from_secs(60));
            }
            let ports = open(&root, BIG);
            let now = std::time::Instant::now();
            relay_pending_obligations(&ports).unwrap();
            assert!(now.elapsed() < Duration::from_secs(60));
            ports
                .store()
                .insert(
                    "projects",
                    &InsertRecord {
                        id: PROJECT.into(),
                        fields: BTreeMap::new(),
                    },
                )
                .unwrap();
            let db = rusqlite::Connection::open(path).unwrap();
            assert_eq!(
                db.pragma_query_value(None, "auto_vacuum", |r| r.get::<_, i64>(0))
                    .unwrap(),
                2
            );
            assert_eq!(
                db.pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0))
                    .unwrap(),
                "wal"
            );
        }
    }

    #[test]
    fn waiting_relay_releases_barrier_during_writer_contention() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        crash_global(&root, &[FIRST]);
        let ports = open_with_timeout(&root, BIG, Duration::from_secs(3));
        let db = rusqlite::Connection::open(root.join("wefton.db")).unwrap();
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        std::thread::scope(|s| {
            let worker = s.spawn(|| relay_pending_obligations(&ports));
            std::thread::sleep(Duration::from_millis(60));
            let opts = wefton_state_ports::store::LockOptions {
                timeout: Duration::from_millis(300),
                ..wefton_state_ports::store::default_lock_options()
            };
            let barrier = ports
                .store()
                .acquire_file_lock(&root.join("locks/audit-obligations.lock"), &opts)
                .unwrap();
            assert!(!worker.is_finished());
            // Force a failed reverse try, then let the retry proceed.
            db.execute_batch("ROLLBACK").unwrap();
            std::thread::sleep(Duration::from_millis(30));
            db.busy_timeout(Duration::from_millis(200)).unwrap();
            db.execute_batch("BEGIN IMMEDIATE; ROLLBACK").unwrap();
            barrier.release().unwrap();
            let report = worker.join().unwrap().unwrap();
            assert_eq!(report.cleared_batches, 1, "{report:?}");
        });
    }
    #[test]
    fn probe_6a_multi_order() {
        use wefton_state_ports::audit::{AuditRelayBudget, relay_audit_obligations};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        let keys = ["audit.obligation/7a7a", "audit.obligation/6161"];
        crash_global(&root, &keys);
        let ports = open(&root, BIG);
        crate::st_audit_log::arm_audit_sync_fault_on_write(1);
        let report = relay_pending_obligations(&ports).unwrap();
        assert_eq!(report.cleared_batches, 0);
        assert_eq!(logged_keys(&ports), [keys[0]]);
        let mut budget = AuditRelayBudget {
            max_clear_attempts: 2,
            max_rows: 10,
            max_steps: 100,
            max_elapsed: Duration::from_secs(5),
            rows_used: 0,
            steps_used: 0,
            cleared: 0,
            last_elapsed: Duration::ZERO,
        };
        relay_audit_obligations(
            &ports,
            &root.join("locks/audit-obligations.lock"),
            None,
            &wefton_foundation::redact::held_value_registry(),
            &mut budget,
            &|| Duration::ZERO,
        )
        .unwrap();
        assert_eq!(logged_keys(&ports), keys);
        assert_eq!(budget.cleared, 2);
    }

    #[test]
    fn probe_6c_zero_byte_audit() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        let ports = open(&root, BIG);
        std::fs::File::create(root.join("audit.jsonl")).unwrap();
        crate::st_audit_log::FAIL_DIRECTORY_SYNC.set(Some(root.clone()));
        let result = ports
            .store()
            .commit_audited(&[insert("projects", PROJECT)], &obligations(&[FIRST]));
        assert_eq!(reason_of(&result.unwrap_err()), "audit_pending");
        assert!(pending(&ports, FIRST));
        assert_eq!(
            relay_pending_obligations(&ports).unwrap().cleared_batches,
            1
        );
        assert_eq!(logged_keys(&ports), [FIRST]);
    }

    #[test]
    fn unlisted_segment_sync_precedes_manifest_publication() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let ports = open(&root, BIG);
        ports.audit().append(&event(FIRST), &mut |_| {}).unwrap();
        let dir = root.join("audit-segments");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::rename(root.join("audit.jsonl"), dir.join("audit-1-1.log")).unwrap();
        crate::st_audit_log::FAIL_DIRECTORY_SYNC.set(Some(dir));
        let result = ports.audit().append(&event(SECOND), &mut |_| {});
        assert_eq!(
            reason_of(&result.unwrap_err()),
            "audit_directory_sync_failed"
        );
        assert!(!root.join("audit-segments.json").exists());
        assert_eq!(
            ports
                .audit()
                .append(&event(SECOND), &mut |_| {})
                .unwrap()
                .seq,
            2
        );
        assert_eq!(logged_keys(&ports), [FIRST, SECOND]);
    }

    #[test]
    fn relay_refuses_format_upgrade_between_scan_and_reservation() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        crash_global(&root, &[FIRST, SECOND]);
        let ports = open(&root, BIG);
        crate::st_store::sqlite_engine::format_test::upgrade_before_next_write(&root);
        let refused = relay_pending_obligations(&ports).unwrap_err();
        assert!(
            wefton_foundation::core_error::is_schema_write_refusal(&refused),
            "{refused:?}"
        );
        assert!(pending(&ports, FIRST) && pending(&ports, SECOND));
        assert!(logged_keys(&ports).is_empty());
    }

    #[test]
    fn write_minimum_refuses_relay_and_keeps_obligations() {
        use wefton_state_ports::audit::{AuditRelayBudget, relay_audit_obligations};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        crash_global(&root, &[FIRST, SECOND]);
        // A newer wefton raised the write minimum: the relay cannot clear, so it
        // refuses instead of forwarding what it cannot acknowledge.
        let db = rusqlite::Connection::open(root.join("wefton.db")).unwrap();
        db.execute(
            "UPDATE store_meta SET value = '2' WHERE key = 'format_write_min'",
            [],
        )
        .unwrap();
        drop(db);
        let ports = open(&root, BIG);
        let mut budget = AuditRelayBudget {
            max_clear_attempts: 2,
            max_rows: 3,
            max_steps: 100,
            max_elapsed: Duration::from_secs(5),
            rows_used: 0,
            steps_used: 0,
            cleared: 0,
            last_elapsed: Duration::ZERO,
        };
        let refused = relay_audit_obligations(
            &ports,
            &root.join("locks/audit-obligations.lock"),
            None,
            &wefton_foundation::redact::held_value_registry(),
            &mut budget,
            &|| Duration::ZERO,
        )
        .unwrap_err();
        assert_eq!(reason_of(&refused), "schema_write_too_new");
        // Forwarded but not cleared, like a stop between the two (or a spent
        // budget): the audit keeps the event, the obligation stays pending, and
        // the next relay finishes without relaying twice.
        assert_eq!(budget.cleared, 0);
        assert!(pending(&ports, FIRST) && pending(&ports, SECOND));
        assert_eq!(logged_keys(&ports), [FIRST, SECOND]);
    }

    #[test]
    fn startup_relay_skips_a_write_minimum_store() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        crash_global(&root, &[FIRST, SECOND]);
        let db = rusqlite::Connection::open(root.join("wefton.db")).unwrap();
        db.execute(
            "UPDATE store_meta SET value = '2' WHERE key = 'format_write_min'",
            [],
        )
        .unwrap();
        drop(db);
        let ports = open(&root, BIG);
        // Best effort at startup: no error, nothing cleared, nothing forwarded
        // (the scan found work but the write open refused before any batch ran).
        let report = super::prepare_command(&ports).unwrap();
        assert_eq!(report.cleared_batches, 0);
        assert!(pending(&ports, FIRST) && pending(&ports, SECOND));
        assert!(logged_keys(&ports).is_empty());
    }

    #[test]
    fn idle_startup_relay_opens_nothing_for_writing() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        let ports = open(&root, BIG);
        ports
            .store()
            .insert(
                "projects",
                &wefton_state_ports::store::InsertRecord {
                    id: PROJECT.into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        let db = rusqlite::Connection::open(root.join("wefton.db")).unwrap();
        db.execute(
            "UPDATE store_meta SET value = '2' WHERE key = 'format_write_min'",
            [],
        )
        .unwrap();
        drop(db);
        // No obligations: the scan is read-only and no write open happens, so
        // this succeeds on a store whose writes refuse.
        let report = super::prepare_command(&ports).unwrap();
        assert_eq!(report.cleared_batches, 0);
    }
}
