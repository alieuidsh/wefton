use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::StoredRecord;

use super::{sqlite_crud, sqlite_engine};

/// Stream several collections from one SQLite read transaction. The caller's
/// row budget is shared across collections and databases. The body is borrowed
/// from SQLite so a projection can skip fields it doesn't use.
pub struct RecordScan<'a> {
    db: &'a rusqlite::Connection,
    end: Instant,
}

pub fn scan_snapshot<T>(
    dir: &Path,
    end: Instant,
    read: impl FnOnce(RecordScan<'_>) -> Result<T, WeftonError>,
) -> Result<Option<T>, WeftonError> {
    let pin = match crate::st_must_exist::pin_data_dir(dir) {
        Ok(pin) => pin,
        Err(error) if crate::st_must_exist::is_data_dir_gone(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    let path = pin.path().join("wefton.db");
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Err(failed("snapshot_not_a_file")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(failed("snapshot_unreadable")),
    }
    if Instant::now() >= end {
        return Err(failed("snapshot_deadline_expired"));
    }
    // The one read-only open: it refuses a store below its read minimum.
    let wait = Duration::from_millis(100).min(end.saturating_duration_since(Instant::now()));
    let Some(db) = sqlite_engine::open_read_pinned(pin.path(), wait, &pin)? else {
        return Ok(None);
    };
    pin.check()?;
    db.execute_batch("BEGIN")
        .map_err(sqlite_engine::sqlite_error)?;
    if !matches!(sqlite_engine::schema(&db), Ok(Some(version)) if version > 0) {
        return Err(failed("snapshot_schema_unavailable"));
    }
    let result = read(RecordScan { db: &db, end })?;
    pin.check()?;
    Ok(Some(result))
}

impl RecordScan<'_> {
    pub fn visit_records(
        &self,
        collection: &str,
        budget: &mut usize,
        mut visit: impl FnMut(StoredRecord) -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        self.visit(collection, budget, |id, version, body| {
            visit(sqlite_crud::decode(id.into(), version, body.into())?)
        })
    }

    pub fn visit(
        &self,
        collection: &str,
        budget: &mut usize,
        mut visit: impl FnMut(&str, i64, &str) -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        const MAX_ID_BYTES: usize = 1024;
        const MAX_BODY_BYTES: usize = 1024 * 1024;
        let mut stmt = self
            .db
            .prepare("SELECT id,version,body FROM records WHERE collection=?1 ORDER BY id LIMIT ?2")
            .map_err(sqlite_engine::sqlite_error)?;
        let limit = i64::try_from(budget.saturating_add(1)).unwrap_or(i64::MAX);
        let mut rows = stmt
            .query(rusqlite::params![collection, limit])
            .map_err(sqlite_engine::sqlite_error)?;
        while let Some(row) = rows.next().map_err(sqlite_engine::sqlite_error)? {
            if Instant::now() >= self.end {
                return Err(failed("snapshot_deadline_expired"));
            }
            *budget = budget
                .checked_sub(1)
                .ok_or_else(|| failed("snapshot_row_limit"))?;
            let id = row
                .get_ref(0)
                .map_err(sqlite_engine::sqlite_error)?
                .as_str()
                .map_err(|_| failed("snapshot_invalid_record"))?;
            let version: i64 = row.get(1).map_err(sqlite_engine::sqlite_error)?;
            let body = row
                .get_ref(2)
                .map_err(sqlite_engine::sqlite_error)?
                .as_str()
                .map_err(|_| failed("snapshot_invalid_record"))?;
            if id.len() > MAX_ID_BYTES || body.len() > MAX_BODY_BYTES || version <= 0 {
                return Err(failed("snapshot_record_out_of_bounds"));
            }
            visit(id, version, body)?;
        }
        Ok(())
    }
}

fn failed(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "storage snapshot unavailable".to_string(),
        details: BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]),
    }
}

fn journal_quiet(dir: &Path) -> Result<(), WeftonError> {
    match dir.join("wefton.db-journal").symlink_metadata() {
        Ok(_) => return Err(failed("snapshot_journal_active")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(failed("snapshot_unreadable")),
    }
    Ok(())
}

pub fn snapshot_record(
    dir: &Path,
    collection: &str,
    id: &str,
    wait: Duration,
) -> Result<Option<StoredRecord>, WeftonError> {
    snapshot_record_inner(dir, collection, id, wait, None, false)
}

pub fn snapshot_record_at(
    dir: &Path,
    collection: &str,
    id: &str,
    end: Instant,
) -> Result<Option<StoredRecord>, WeftonError> {
    if Instant::now() >= end {
        return Err(failed("snapshot_deadline_expired"));
    }
    let wait = end.saturating_duration_since(Instant::now());
    snapshot_record_inner(dir, collection, id, wait, Some(end), false)
}

/// Read a checkpointed record without creating SQLite sidecars. Unlike
/// mode=ro, immutable mode does not open WAL files, so it must never be
/// used to infer a missing record or a lower watermark from a live DB.
pub fn quiet_snapshot_record_at(
    dir: &Path,
    collection: &str,
    id: &str,
    end: Instant,
) -> Result<Option<StoredRecord>, WeftonError> {
    let before = checkpoint(dir)?;
    let result = snapshot_record_inner(
        dir,
        collection,
        id,
        end.saturating_duration_since(Instant::now()),
        Some(end),
        true,
    )?;
    if checkpoint(dir)? != before {
        return Err(failed("snapshot_changed_during_read"));
    }
    Ok(result)
}

/// Like quiet_snapshot_record_at, for a bounded set of IDs when the
/// caller cannot create sidecars even to discover the project names.
pub fn quiet_snapshot_ids_at(
    dir: &Path,
    collection: &str,
    mut budget: usize,
    end: Instant,
) -> Result<Vec<String>, WeftonError> {
    let before = checkpoint(dir)?;
    let wait = end.saturating_duration_since(Instant::now());
    if wait.is_zero() {
        return Err(failed("snapshot_deadline_expired"));
    }
    let Some(db) = sqlite_engine::open_readonly(dir, wait, true)? else {
        return Ok(Vec::new());
    };
    let mut ids = Vec::new();
    RecordScan { db: &db, end }.visit(collection, &mut budget, |id, _, _| {
        ids.push(id.to_owned());
        Ok(())
    })?;
    if checkpoint(dir)? != before {
        return Err(failed("snapshot_changed_during_read"));
    }
    Ok(ids)
}

fn checkpoint(dir: &Path) -> Result<Option<(std::time::SystemTime, u64)>, WeftonError> {
    journal_quiet(dir)?;
    match dir.join("wefton.db-wal").symlink_metadata() {
        Ok(meta) if meta.is_file() && meta.len() == 0 => {}
        Ok(_) => return Err(failed("snapshot_wal_active")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(failed("snapshot_unreadable")),
    }
    match dir.join("wefton.db").symlink_metadata() {
        Ok(meta) if meta.is_file() => Ok(Some((
            meta.modified().map_err(|_| failed("snapshot_unreadable"))?,
            meta.len(),
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(failed("snapshot_unreadable")),
    }
}

fn snapshot_record_inner(
    dir: &Path,
    collection: &str,
    id: &str,
    wait: Duration,
    end: Option<Instant>,
    immutable: bool,
) -> Result<Option<StoredRecord>, WeftonError> {
    let expired = |end: Option<Instant>| end.is_some_and(|end| Instant::now() >= end);
    if expired(end) {
        return Err(failed("snapshot_deadline_expired"));
    }
    let path = dir.join("wefton.db");
    match path.symlink_metadata() {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(failed("snapshot_link_refused"));
        }
        Ok(meta) if !meta.is_file() => return Err(failed("snapshot_not_a_file")),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(failed("snapshot_unreadable")),
    }
    journal_quiet(dir)?;
    if expired(end) {
        return Err(failed("snapshot_deadline_expired"));
    }
    let Some(db) = sqlite_engine::open_readonly(dir, wait, immutable)? else {
        return Ok(None);
    };
    db.execute_batch("BEGIN")
        .map_err(sqlite_engine::sqlite_error)?;
    let read = (|| {
        let before: i64 = db
            .pragma_query_value(None, "data_version", |row| row.get(0))
            .map_err(sqlite_engine::sqlite_error)?;
        if expired(end) {
            return Err(failed("snapshot_deadline_expired"));
        }
        let found = sqlite_crud::snapshot_row(&db, collection, id, end)?;
        let after: i64 = db
            .pragma_query_value(None, "data_version", |row| row.get(0))
            .map_err(sqlite_engine::sqlite_error)?;
        if before != after {
            return Err(failed("snapshot_changed_during_read"));
        }
        if expired(end) {
            return Err(failed("snapshot_deadline_expired"));
        }
        Ok(found)
    })();
    let committed = db
        .execute_batch("COMMIT")
        .map_err(sqlite_engine::sqlite_error);
    let found = read?;
    committed?;
    Ok(found.map(|(record, _pending)| record))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reason_of(error: &WeftonError) -> &str {
        match error.details.get("reason") {
            Some(JsonValue::String(reason)) => reason,
            _ => "",
        }
    }

    #[test]
    fn quiet_snapshot_never_ignores_wal_or_creates_sidecars() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("quiet");
        let writer = sqlite_engine::open(&dir, Duration::ZERO, true)
            .unwrap()
            .unwrap();
        writer.execute("INSERT INTO records(collection,id,version,body) VALUES('runtime-lists','current',42,'{}')",[]).unwrap();
        let read = || {
            quiet_snapshot_record_at(
                &dir,
                "runtime-lists",
                "current",
                Instant::now() + Duration::from_secs(60),
            )
        };
        let ids = |budget| {
            quiet_snapshot_ids_at(
                &dir,
                "runtime-lists",
                budget,
                Instant::now() + Duration::from_secs(5),
            )
        };
        assert_eq!(reason_of(&read().unwrap_err()), "snapshot_wal_active");
        assert_eq!(reason_of(&ids(1).unwrap_err()), "snapshot_wal_active");
        drop(writer);
        assert_eq!(read().unwrap().unwrap().version, 42);
        assert_eq!(ids(1).unwrap(), ["current"]);
        assert_eq!(reason_of(&ids(0).unwrap_err()), "snapshot_row_limit");
        for file in ["wefton.db-wal", "wefton.db-shm"] {
            assert!(!dir.join(file).exists());
        }
    }

    #[test]
    fn snapshot_refuses_active_journal() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("sidecar");
        let db = sqlite_engine::open(&dir, Duration::ZERO, true)
            .expect("create")
            .expect("db");
        drop(db);
        std::fs::write(dir.join("wefton.db-journal"), b"journal").unwrap();
        let refused = snapshot_record(&dir, "runtime-lists", "current", Duration::ZERO);
        assert_eq!(reason_of(&refused.unwrap_err()), "snapshot_journal_active");
    }

    #[test]
    fn snapshot_reads_committed_wal_frames_while_writer_is_open() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("wal-live");
        let writer = sqlite_engine::open(&dir, Duration::ZERO, true)
            .expect("create")
            .expect("db");
        writer
            .execute(
                "INSERT INTO records(collection,id,version,body) VALUES(?1,?2,1,?3)",
                rusqlite::params!["runtime-lists", "current", r#"{"v":2}"#],
            )
            .unwrap();
        let wal_len = std::fs::metadata(dir.join("wefton.db-wal")).unwrap().len();
        assert!(wal_len > 32, "uncheckpointed frames present: {wal_len}");
        let found = snapshot_record(&dir, "runtime-lists", "current", Duration::ZERO)
            .expect("locking snapshot reads through WAL frames");
        let record = found.expect("committed row is visible");
        assert_eq!(record.version, 1);
        assert_eq!(
            record.fields.get("v"),
            Some(&JsonValue::Number(
                wefton_foundation::core_error::JsonNumber::Unsigned(2)
            ))
        );
        drop(writer);
    }

    #[test]
    fn snapshot_refuses_multibyte_body_over_the_byte_cap() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("multibyte");
        let db = sqlite_engine::open(&dir, Duration::ZERO, true)
            .expect("create")
            .expect("db");
        let filler = "é".repeat(2_098_192);
        let body = serde_json::json!({"envelope": filler}).to_string();
        assert!(body.len() as u64 > sqlite_crud::MAX_SNAPSHOT_BODY_BYTES);
        assert!(body.chars().count() as u64 <= sqlite_crud::MAX_SNAPSHOT_BODY_BYTES);
        db.execute(
            "INSERT INTO records(collection,id,version,body) VALUES(?1,?2,1,?3)",
            rusqlite::params!["runtime-lists", "current", body],
        )
        .unwrap();
        drop(db);
        let refused = snapshot_record(&dir, "runtime-lists", "current", Duration::ZERO);
        let error = refused.unwrap_err();
        assert_eq!(error.code, ErrorCode::LimitExceeded);
        assert_eq!(reason_of(&error), "snapshot_body_oversized");
    }

    #[test]
    fn snapshot_enforces_size_bound_before_decode() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("oversized");
        let db = sqlite_engine::open(&dir, Duration::ZERO, true)
            .expect("create")
            .expect("db");
        let big = "x".repeat((sqlite_crud::MAX_SNAPSHOT_BODY_BYTES + 1024) as usize);
        let body = serde_json::json!({"envelope": big}).to_string();
        db.execute(
            "INSERT INTO records(collection,id,version,body) VALUES(?1,?2,1,?3)",
            rusqlite::params!["runtime-lists", "current", body],
        )
        .unwrap();
        drop(db);
        let refused = snapshot_record(&dir, "runtime-lists", "current", Duration::ZERO);
        let error = refused.unwrap_err();
        assert_eq!(error.code, ErrorCode::LimitExceeded);
        assert_eq!(reason_of(&error), "snapshot_body_oversized");
    }

    #[test]
    fn snapshot_at_refuses_expired_deadline_without_reading() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("expired");
        let end = Instant::now() - Duration::from_secs(1);
        let refused = snapshot_record_at(&dir, "runtime-lists", "current", end);
        assert_eq!(
            reason_of(&refused.unwrap_err()),
            "snapshot_deadline_expired"
        );
    }
}
