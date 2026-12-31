use crate::st_store::sqlite_engine::{self, Budget, sqlite_error};
use rusqlite::{Connection, Error, ErrorCode as SqliteCode};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactReport {
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub busy: bool,
    pub vacuum_mode: &'static str,
    pub incremental_vacuum_run: bool,
    pub budget_exhausted: bool,
}

fn error(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "database compaction failed / 資料庫壓縮失敗".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}
fn is_busy(source: &Error) -> bool {
    matches!(source, Error::SqliteFailure(cause, _) if matches!(cause.code, SqliteCode::DatabaseBusy | SqliteCode::DatabaseLocked))
}
fn size(path: &Path) -> Result<u64, WeftonError> {
    match std::fs::metadata(path) {
        Ok(meta) => Ok(meta.len()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(_) => Err(error("stat_failed")),
    }
}
fn total(path: &Path) -> Result<u64, WeftonError> {
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    Ok(size(path)?.saturating_add(size(Path::new(&wal))?))
}
pub(crate) fn checkpoint(db: &Connection) -> Result<bool, WeftonError> {
    for attempt in 0..=3 {
        let passive: Result<(i64, i64, i64), _> =
            db.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            });
        let (_, frames, checkpointed) = match passive {
            Ok(value) => value,
            Err(source) if is_busy(&source) => {
                if attempt < 3 {
                    std::thread::sleep(Duration::from_millis(200));
                }
                continue;
            }
            Err(source) => return Err(sqlite_error(source)),
        };
        if frames > checkpointed {
            if attempt < 3 {
                std::thread::sleep(Duration::from_millis(200));
            }
            continue;
        }
        let busy: i64 = db
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
            .map_err(sqlite_error)?;
        if busy == 0 {
            return Ok(false);
        }
        if attempt < 3 {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    Ok(true)
}
pub fn compact_database(path: &Path) -> Result<CompactReport, WeftonError> {
    compact_with_clock(path, Instant::now)
}

fn compact_with_clock(
    path: &Path,
    now: impl Fn() -> Instant,
) -> Result<CompactReport, WeftonError> {
    let bytes_before = total(path)?;
    // Through the single writer gate: compaction checkpoints and vacuums, so a
    // store a newer wefton may write is refused here like for every writer.
    let dir = path.parent().filter(|dir| !dir.as_os_str().is_empty());
    let file = path.file_name().and_then(|name| name.to_str());
    let db = match (dir, file) {
        (Some(dir), Some(file)) => crate::st_store::sqlite_engine::open_inner(
            dir,
            file,
            Duration::from_millis(100),
            false,
            None,
        )?,
        _ => None,
    };
    let db = db.ok_or_else(|| {
        let mut err = error("open_failed");
        err.details
            .insert("reason".into(), JsonValue::String("open_failed".into()));
        err
    })?;
    db.busy_timeout(Duration::from_millis(100))
        .map_err(sqlite_error)?;
    let vacuum_mode: i64 = db
        .pragma_query_value(None, "auto_vacuum", |r| r.get(0))
        .map_err(sqlite_error)?;
    let mut busy = checkpoint(&db)?;
    let started = now();
    let mut remaining = 0_i64;
    let mut incremental_vacuum_run = false;
    if !busy && vacuum_mode == 2 {
        for _ in 0..128 {
            remaining = db
                .pragma_query_value(None, "freelist_count", |r| r.get(0))
                .map_err(sqlite_error)?;
            if remaining == 0 || now().duration_since(started) >= Duration::from_millis(1500) {
                break;
            }
            let result = (|| {
                let _writer = sqlite_engine::Level::Writer.acquire()?;
                let tx = sqlite_engine::begin_write(&db, Budget::new(Duration::from_millis(100)))?;
                tx.execute_batch(&"PRAGMA incremental_vacuum(256);".repeat(64))
                    .map_err(sqlite_error)?;
                tx.commit().map_err(sqlite_error)
            })();
            if let Err(error) = result {
                if sqlite_engine::transient_busy_error(&error) {
                    busy = true;
                    break;
                }
                return Err(error);
            }
            incremental_vacuum_run = true;
        }
        remaining = db
            .pragma_query_value(None, "freelist_count", |r| r.get(0))
            .map_err(sqlite_error)?;
    }
    if !busy {
        busy = checkpoint(&db)?;
    }
    Ok(CompactReport {
        bytes_before,
        bytes_after: total(path)?,
        busy,
        vacuum_mode: match vacuum_mode {
            0 => "none",
            1 => "full",
            2 => "incremental",
            _ => return Err(error("sqlite_error")),
        },
        incremental_vacuum_run,
        budget_exhausted: remaining > 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dg_db_fix1_engine_vacuum_mode() {
        let dir = tempfile::Builder::new()
            .prefix("engine 中文 ")
            .tempdir()
            .expect("dir");
        let db = crate::st_store::sqlite_engine::open(dir.path(), Duration::from_secs(2), true)
            .expect("open")
            .expect("db");
        db.execute_batch("CREATE TABLE x(v BLOB); WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<1000) INSERT INTO x SELECT zeroblob(4096) FROM n; DELETE FROM x;").expect("fill");
        db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .expect("checkpoint");
        let before = size(&dir.path().join("wefton.db")).expect("size");
        // Exercise both sides of the vacuum budget independently of disk speed.
        let path = dir.path().join("wefton.db");
        let start = Instant::now();
        let ticks = std::cell::Cell::new(0);
        let partial = compact_with_clock(&path, || {
            let tick = ticks.get();
            ticks.set(tick + 1);
            start + Duration::from_millis(750 * tick)
        })
        .expect("budgeted compact");
        assert!(partial.incremental_vacuum_run);
        assert!(partial.budget_exhausted);
        let report = compact_with_clock(&path, || start).expect("compact");
        assert!(!report.budget_exhausted);
        let freelist: i64 = db
            .pragma_query_value(None, "freelist_count", |r| r.get(0))
            .expect("freelist");
        assert_eq!(report.vacuum_mode, "incremental");
        assert!(report.incremental_vacuum_run);
        assert_eq!(freelist, 0);
        assert!(size(&dir.path().join("wefton.db")).expect("size") < before);
    }
    #[test]
    fn dg_db_fix1_existing_database_mode_is_reported() {
        let dir = tempfile::Builder::new()
            .prefix("existing 中文 ")
            .tempdir()
            .expect("dir");
        let path = dir.path().join("wefton.db");
        let db = Connection::open(&path).expect("open");
        db.execute_batch("CREATE TABLE x(v); INSERT INTO x VALUES(1); DELETE FROM x;")
            .expect("write");
        let report = compact_database(&path).expect("compact");
        assert_eq!(report.vacuum_mode, "none");
        assert!(!report.incremental_vacuum_run);
    }
    #[test]
    fn dg_db_a1_compact() {
        let dir = tempfile::Builder::new()
            .prefix("compact 中文 ")
            .tempdir()
            .expect("dir");
        let path = dir.path().join("wefton.db");
        let db = Connection::open(&path).expect("open");
        db.execute_batch("PRAGMA auto_vacuum=INCREMENTAL; PRAGMA journal_mode=WAL; CREATE TABLE x(v BLOB); WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<1000) INSERT INTO x SELECT zeroblob(4096) FROM n; DELETE FROM x;").expect("fill");
        let report = compact_database(&path).expect("compact");
        assert!(!report.busy);
        assert!(report.bytes_after <= report.bytes_before);
        assert_eq!(
            size(Path::new(&format!("{}-wal", path.display()))).expect("wal"),
            0
        );
    }
    #[test]
    fn dg_db_a1_busy_reader() {
        let dir = tempfile::Builder::new()
            .prefix("busy 中文 ")
            .tempdir()
            .expect("dir");
        let path = dir.path().join("wefton.db");
        let writer = Connection::open(&path).expect("open");
        writer
            .execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE x(v); INSERT INTO x VALUES(1);")
            .expect("setup");
        let reader = Connection::open(&path).expect("reader");
        reader
            .execute_batch("BEGIN; SELECT * FROM x;")
            .expect("snapshot");
        writer
            .execute_batch("INSERT INTO x VALUES(2);")
            .expect("write");
        let report = compact_database(&path).expect("compact busy");
        assert!(report.busy);
        reader.execute_batch("ROLLBACK").expect("release");
    }
}
