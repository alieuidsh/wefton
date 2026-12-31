//! The store's version marks, and the way it moves between versions.
//!
//! Two numbers describe a database file: SQLite's `user_version` (the SQL shape, almost
//! never changed) and the content format below (the JSON record bodies, changed by every
//! release). `store_meta` carries the content format: which wefton wrote the file, the
//! oldest wefton that may read it, and the oldest that may write it. A newer minor
//! release that only adds fields raises neither number, so an older wefton keeps reading
//! and only refuses writes, with one clear sentence.
//!
//! Before any step that moves `user_version`, the whole file is copied aside with
//! SQLite's own backup call and checked with `integrity_check`: no good copy, no
//! step. The copy stays beside the store as a file; no program puts it back in
//! this release. Every step itself is one SQLite transaction, so a process
//! stopped mid-step leaves the old state behind and the next start simply runs
//! the step again: there is nothing to repair.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, Transaction};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use super::sqlite_engine::{Budget, retry_busy, sqlite_error, sqlite_error_after};

/// The content format this program reads and writes. Raised only when an older wefton
/// must no longer touch the bodies: additive releases keep it.
pub(crate) const STORE_FORMAT: i64 = 1;

const KEY_READ_MIN: &str = "format_read_min";
const KEY_WRITE_MIN: &str = "format_write_min";
const KEY_CURRENT: &str = "format_current";
const KEY_CREATED_BY: &str = "created_by";
const KEY_LAST_WRITTEN_BY: &str = "last_written_by";
const KEY_INSTALL_ID: &str = "install_id";

pub(crate) fn wefton_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn error(code: ErrorCode, message: String, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message,
        details: BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]),
    }
}

fn corrupt() -> WeftonError {
    error(
        ErrorCode::IoError,
        "storage I/O failed".to_string(),
        "schema_corrupt",
    )
}

/// Recovery is deliberately gated on stopping every writer; a failed stop is
/// not evidence that the process has exited.
fn recovery_data_dir(dir: &Path) -> &Path {
    if let Some(projects) = dir.parent()
        && projects.file_name().is_some_and(|name| name == "projects")
        && dir
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("project_"))
        && let Some(data) = projects.parent()
    {
        return data;
    }
    dir
}

#[cfg(not(windows))]
fn snapshot_recovery(database: &Path, copy: &Path) -> String {
    use wefton_foundation::next_command::PrintedCommand;
    let dir = database.parent().unwrap_or_else(|| Path::new("."));
    let data_dir = recovery_data_dir(dir).to_string_lossy();
    let keep = dir.join("wefton-recovery");
    let keep_word = keep.to_string_lossy();
    let keep_into = format!("{keep_word}/");
    let db = database.to_string_lossy();
    let wal_path = database.with_file_name("wefton.db-wal");
    let wal = wal_path.to_string_lossy();
    let shm_path = database.with_file_name("wefton.db-shm");
    let shm = shm_path.to_string_lossy();
    let copy = copy.to_string_lossy();
    let stop = PrintedCommand::wefton(&["runner", "stop"])
        .flag_raw("project", "<id>")
        .flag("data-dir", &data_dir);
    let host_stop = PrintedCommand::wefton(&["host-service", "stop"])
        .flag_raw("project", "<id>")
        .flag("data-dir", &data_dir);
    let mkdir = PrintedCommand::new("mkdir", &[]).arg(&keep_word);
    let mv_db = PrintedCommand::new("mv", &[]).arg(&db).arg(&keep_into);
    let mv_wal = PrintedCommand::new("mv", &[]).arg(&wal).arg(&keep_into);
    let mv_shm = PrintedCommand::new("mv", &[]).arg(&shm).arg(&keep_into);
    let cp = PrintedCommand::new("cp", &[]).arg(&copy).arg(&db);
    let start = PrintedCommand::wefton(&["runner", "start"])
        .flag_raw("project", "<id>")
        .flag("data-dir", &data_dir);
    let status = PrintedCommand::wefton(&["status"]).flag("data-dir", &data_dir);
    format!(
        "\nTo return to the snapshot (newer records will be lost): stop every wefton command. For each project run `{stop}`, then on Linux `{host_stop}` if its host service is running. If a stop fails, do not continue until every process using this data folder has ended. Prevent automatic restarts.\nCreate a new folder with `{mkdir}`; if it already exists, choose a different new folder and use it in the following commands. Move the store with `{mv_db}`; if present, also move `{mv_wal}` and `{mv_shm}`. Never delete these files. Then copy `{cp}`. If any step fails, keep all files, leave wefton stopped, and finish the remaining steps before restarting; do not move the restored store into the preservation folder. Restart each project with `{start}` and check `{status}`. These file commands are for a POSIX shell."
    )
}

#[cfg(windows)]
fn snapshot_recovery(database: &Path, copy: &Path) -> String {
    use wefton_foundation::next_command::PrintedCommand;
    let dir = database.parent().unwrap_or_else(|| Path::new("."));
    let data_dir = recovery_data_dir(dir).to_string_lossy();
    let keep_path = dir.join("wefton-recovery");
    let keep = keep_path.to_string_lossy();
    let db = database.to_string_lossy();
    let wal_path = database.with_file_name("wefton.db-wal");
    let wal = wal_path.to_string_lossy();
    let shm_path = database.with_file_name("wefton.db-shm");
    let shm = shm_path.to_string_lossy();
    let copy = copy.to_string_lossy();
    let stop = PrintedCommand::wefton(&["runner", "stop"])
        .flag_raw("project", "<id>")
        .flag("data-dir", &data_dir);
    // PowerShell cmdlets take single-dash flags, so the flag names travel
    // as fixed words with their values beside them.
    let new_item = PrintedCommand::new("New-Item", &[])
        .arg("-ItemType")
        .arg("Directory")
        .arg("-Path")
        .arg(&keep);
    let move_db = PrintedCommand::new("Move-Item", &[])
        .arg("-LiteralPath")
        .arg(&db)
        .arg("-Destination")
        .arg(&keep);
    let move_wal = PrintedCommand::new("Move-Item", &[])
        .arg("-LiteralPath")
        .arg(&wal)
        .arg("-Destination")
        .arg(&keep);
    let move_shm = PrintedCommand::new("Move-Item", &[])
        .arg("-LiteralPath")
        .arg(&shm)
        .arg("-Destination")
        .arg(&keep);
    let copy_item = PrintedCommand::new("Copy-Item", &[])
        .arg("-LiteralPath")
        .arg(&copy)
        .arg("-Destination")
        .arg(&db);
    let start = PrintedCommand::wefton(&["runner", "start"])
        .flag_raw("project", "<id>")
        .flag("data-dir", &data_dir);
    let status = PrintedCommand::wefton(&["status"]).flag("data-dir", &data_dir);
    format!(
        "\nTo return to the snapshot (newer records will be lost), stop every wefton command and run `{stop}` for each project. If a stop fails, do not continue until every process using this data folder has ended. Prevent automatic restarts. In PowerShell create a new folder with `{new_item}`; if it already exists choose another new folder for the following commands. Move `{move_db}` and, if present, `{move_wal}` and `{move_shm}`. Never delete these files. Then copy `{copy_item}`. If a step fails, leave wefton stopped and finish the remaining steps before restarting; do not move the restored store into the preservation folder. Restart each project with `{start}` and check `{status}`."
    )
}

/// An older wefton may read this store but not write it: reads go on working, writes
/// stop here with one sentence. The way back is the pre-upgrade copy the step put
/// beside the store, named with where it lies; no program puts it back.
pub(crate) fn write_refused(
    database: Option<&Path>,
    last_written_by: &str,
    snapshot: Option<&Path>,
) -> WeftonError {
    let back = match snapshot.zip(database) {
        Some((copy, database)) => snapshot_recovery(database, copy),
        None => String::new(),
    };
    let back_zh = match snapshot.zip(database) {
        Some((copy, database)) => format!(
            "。升級前的快照位於 {copy}；請保留快照、{db} 及其 -wal 和 -shm 檔案。任何 wefton 程序可能仍在執行時，請勿將快照複製到存放區",
            db = database.display(),
            copy = copy.display()
        ),
        None => String::new(),
    };
    let writer = if last_written_by.is_empty() {
        "a newer wefton".to_string()
    } else {
        format!("wefton {last_written_by}")
    };
    error(
        ErrorCode::IoError,
        format!(
            "This data was upgraded by {writer} and cannot be changed here; reading still works. End this running wefton. To write here again, update wefton{back}. / 此資料已由 {writer} 升級，無法在此變更；讀取仍可使用。請結束目前執行中的 wefton。若要在此寫入，請更新 wefton{back_zh}。"
        ),
        wefton_foundation::core_error::SCHEMA_WRITE_TOO_NEW,
    )
}

pub(crate) fn publish_format(tx: &Transaction<'_>) -> Result<(), WeftonError> {
    ensure_marks(tx)?;
    // Format changes and their write minimum are committed together.
    // Never lower a mark that was already published.
    for key in [KEY_CURRENT, KEY_WRITE_MIN] {
        tx.execute(
            "UPDATE store_meta SET value = ?1 WHERE key = ?2 AND CAST(value AS INTEGER) < ?1",
            (STORE_FORMAT, key),
        )
        .map_err(sqlite_error)?;
    }
    touch_writer(tx)?;
    reset_changes(tx)
}

/// The content-format marks of one database file. A file without the table (made before
/// the release) reads as format 1 throughout with an unknown writer.
pub(crate) struct StoreMarks {
    pub read_min: i64,
    pub write_min: i64,
    pub last_written_by: String,
}

impl StoreMarks {
    fn pre_release() -> Self {
        Self {
            read_min: 1,
            write_min: 1,
            last_written_by: String::new(),
        }
    }
}

fn mark_number(value: Option<String>) -> Result<i64, WeftonError> {
    match value {
        None => Ok(1),
        Some(text) => text
            .parse::<i64>()
            .ok()
            .filter(|number| *number >= 0)
            .ok_or_else(corrupt),
    }
}

pub(crate) fn has_marks_table(db: &Connection, budget: Budget) -> Result<bool, WeftonError> {
    retry_busy(budget, || {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'store_meta')",
            [],
            |row| row.get(0),
        )
    })
    .map_err(|cause| sqlite_error_after(cause, budget.elapsed()))
}

pub(crate) fn read_marks(db: &Connection, budget: Budget) -> Result<StoreMarks, WeftonError> {
    if !has_marks_table(db, budget)? {
        return Ok(StoreMarks::pre_release());
    }
    let (read_min, write_min, last_written_by) = retry_busy(budget, || {
        db.query_row(
            "SELECT
                 (SELECT CASE WHEN length(value) <= 19 THEN value ELSE '' END FROM store_meta WHERE key = ?1),
                 (SELECT CASE WHEN length(value) <= 19 THEN value ELSE '' END FROM store_meta WHERE key = ?2),
                 (SELECT substr(value, 1, 128) FROM store_meta WHERE key = ?3)",
            (KEY_READ_MIN, KEY_WRITE_MIN, KEY_LAST_WRITTEN_BY),
            |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, Option<String>>(2)?)),
        )
    })
    .map_err(|cause| sqlite_error_after(cause, budget.elapsed()))?;
    Ok(StoreMarks {
        read_min: mark_number(read_min)?,
        write_min: mark_number(write_min)?,
        last_written_by: last_written_by.unwrap_or_default(),
    })
}

fn install_id() -> Result<String, WeftonError> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|_| {
        error(
            ErrorCode::IoError,
            "storage I/O failed".to_string(),
            "sqlite_open_failed",
        )
    })?;
    Ok(random.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Creates the table and fills the rows it still lacks, inside the caller's write
/// transaction: one content-format step, run once per file. Randomness is only drawn
/// when the install row is really missing.
pub(crate) fn ensure_marks(tx: &Transaction<'_>) -> Result<(), WeftonError> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS store_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    )
    .map_err(sqlite_error)?;
    let version = wefton_version();
    for (key, value) in [
        (KEY_READ_MIN, "1"),
        (KEY_WRITE_MIN, "1"),
        (KEY_CURRENT, "1"),
        (KEY_CREATED_BY, version),
        (KEY_LAST_WRITTEN_BY, version),
    ] {
        tx.execute(
            "INSERT INTO store_meta (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO NOTHING",
            (key, value),
        )
        .map_err(sqlite_error)?;
    }
    let has_id: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM store_meta WHERE key = ?1)",
            [KEY_INSTALL_ID],
            |row| row.get(0),
        )
        .map_err(sqlite_error)?;
    if !has_id {
        // Ignored on conflict: two first writers without a shared lock (two
        // libraries) race here, and one install id is enough for both.
        tx.execute(
            "INSERT OR IGNORE INTO store_meta (key, value) VALUES (?1, ?2)",
            (KEY_INSTALL_ID, install_id()?),
        )
        .map_err(sqlite_error)?;
    }
    reset_changes(tx)
}

/// Leave the connection's row count as the open found it: SQLite keeps the last
/// statement's count across later statements, and callers observe it
/// (`recovery_alias_refuses_raw_evidence_before_absence`). Ends every open-time
/// write sequence below.
pub(crate) fn reset_changes(tx: &Transaction<'_>) -> Result<(), WeftonError> {
    tx.execute("UPDATE store_meta SET value = value WHERE 0", [])
        .map_err(sqlite_error)?;
    Ok(())
}

/// Whether the marks are complete and already name this wefton as the last writer: the
/// steady state, reached without opening a write transaction.
pub(crate) fn marks_current(db: &Connection, budget: Budget) -> Result<bool, WeftonError> {
    let has_table: bool = retry_busy(budget, || {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'store_meta')",
            [],
            |row| row.get(0),
        )
    })
    .map_err(|cause| sqlite_error_after(cause, budget.elapsed()))?;
    if !has_table {
        return Ok(false);
    }
    retry_busy(budget, || {
        db.query_row(
            "SELECT count(*) = 6 AND max(CASE WHEN key = ?5 AND value = ?7 THEN 1 ELSE 0 END)
             FROM store_meta WHERE key IN (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                KEY_READ_MIN,
                KEY_WRITE_MIN,
                KEY_CURRENT,
                KEY_CREATED_BY,
                KEY_LAST_WRITTEN_BY,
                KEY_INSTALL_ID,
                wefton_version()
            ],
            |row| row.get(0),
        )
    })
    .map_err(|cause| sqlite_error_after(cause, budget.elapsed()))
}

/// Names this wefton as the last writer, inside the caller's write transaction. Only
/// called when [`marks_current`] said otherwise, so the steady state writes nothing.
pub(crate) fn touch_writer(tx: &Transaction<'_>) -> Result<(), WeftonError> {
    tx.execute(
        "UPDATE store_meta SET value = ?1 WHERE key = ?2 AND value != ?1",
        (wefton_version(), KEY_LAST_WRITTEN_BY),
    )
    .map_err(sqlite_error)?;
    Ok(())
}

const SNAPSHOT_PREFIX: &str = "wefton.db.pre-upgrade-";
const SNAPSHOT_SUFFIX: &str = ".sqlite";

/// How many pre-upgrade snapshots stay beside a store: the newest two.
const SNAPSHOTS_KEPT: usize = 2;

/// A directory listing never grows a boundless answer: past this many entries the
/// oldest snapshots stay instead of being pruned.
const LISTING_CAP: usize = 10_000;

fn moment_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0)
}

/// `wefton.db.pre-upgrade-<from>-to-<to>-<nanos>-<pid>.sqlite`: names sort newest last.
pub(crate) fn snapshot_name(from: i64, to: i64) -> String {
    format!(
        "{SNAPSHOT_PREFIX}{from}-to-{to}-{}-{}.sqlite",
        moment_nanos(),
        std::process::id()
    )
}

pub(crate) fn is_snapshot_name(name: &str) -> bool {
    name.starts_with(SNAPSHOT_PREFIX) && name.ends_with(SNAPSHOT_SUFFIX)
}

/// When a snapshot was taken, from its name: `...-<nanos>-<pid>.sqlite`. The text
/// of a version never orders copies (`10-to-11` sorts before `9-to-10`); time does.
/// A name without a readable moment sorts last, so it is kept, never pruned.
fn snapshot_nanos(name: &str) -> Option<u128> {
    let middle = name
        .strip_prefix(SNAPSHOT_PREFIX)?
        .strip_suffix(SNAPSHOT_SUFFIX)?;
    let mut parts = middle.split('-');
    parts.next()?;
    let to_word = parts.next()?;
    if to_word != "to" {
        return None;
    }
    parts.next()?.parse::<i64>().ok()?;
    parts.next()?.parse::<u128>().ok()
}

fn sort_snapshots_oldest_first(names: &mut [String]) {
    names.sort_by(|left, right| {
        (snapshot_nanos(left).is_none(), snapshot_nanos(left), left).cmp(&(
            snapshot_nanos(right).is_none(),
            snapshot_nanos(right),
            right,
        ))
    });
}

fn snapshots_newest_last(dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return names;
    };
    for entry in entries.flatten().take(LISTING_CAP) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_snapshot_name(&name) {
            names.push(name);
        }
    }
    sort_snapshots_oldest_first(&mut names);
    names
}

/// The newest pre-upgrade snapshot beside the store, for the refusal text.
pub(crate) fn latest_pre_upgrade_snapshot(dir: &Path) -> Option<String> {
    snapshots_newest_last(dir).pop()
}

fn sync_dir(dir: &Path) -> Result<(), WeftonError> {
    #[cfg(unix)]
    std::fs::File::open(dir)
        .and_then(|file| file.sync_all())
        .map_err(|_| {
            error(
                ErrorCode::IoError,
                "storage I/O failed".to_string(),
                "sqlite_open_failed",
            )
        })?;
    let _ = dir;
    Ok(())
}

fn secure_mode(path: &Path) -> Result<(), WeftonError> {
    #[cfg(unix)]
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).map_err(
        |_| {
            error(
                ErrorCode::IoError,
                "storage I/O failed".to_string(),
                "sqlite_open_failed",
            )
        },
    )?;
    let _ = path;
    Ok(())
}

/// Free bytes for a new file below `path`, or `None` where the platform cannot say.
#[allow(unsafe_code)]
pub(crate) fn free_space(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let bytes = path.as_os_str().as_bytes();
        if bytes.contains(&0) {
            return None;
        }
        let mut owned = bytes.to_vec();
        owned.push(0);
        // SAFETY: `owned` is NUL-terminated and `stat` is a live writable struct.
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(owned.as_ptr() as *const libc::c_char, &raw mut stat) } != 0 {
            return None;
        }
        Some((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        use windows::core::PCWSTR;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut available = 0u64;
        // SAFETY: `wide` is NUL-terminated and `available` is live and writable.
        unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&raw mut available), None, None) }
            .ok()?;
        Some(available)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        None
    }
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

/// Copies the database aside with SQLite's own backup call before a version step. The
/// step does not start when the snapshot does not fit (the refusal names what it
/// needs and what is free) nor when the copy fails its `integrity_check`: no good
/// copy, no step. Answers the snapshot's file name.
pub(crate) fn take_pre_upgrade_snapshot(
    db: &Connection,
    dir: &Path,
    from: i64,
    to: i64,
    budget: Budget,
) -> Result<String, WeftonError> {
    take_pre_upgrade_snapshot_with(db, dir, from, to, budget, free_space)
}

/// A copy that is not a whole database is no safety copy: one `integrity_check`
/// row, read-only. A good database answers a single `ok`; anything else, or a
/// database that will not open, refuses the step that asked for the copy.
fn snapshot_copy_is_whole(path: &Path) -> bool {
    let db = match Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
    ) {
        Ok(db) => db,
        Err(_) => return false,
    };
    db.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
        .is_ok_and(|first| first == "ok")
}

fn take_pre_upgrade_snapshot_with(
    db: &Connection,
    dir: &Path,
    from: i64,
    to: i64,
    budget: Budget,
    free_space: impl Fn(&Path) -> Option<u64>,
) -> Result<String, WeftonError> {
    let needed = file_len(&dir.join("wefton.db"))
        .saturating_add(file_len(&dir.join("wefton.db-wal")))
        .saturating_add(1024 * 1024);
    if let Some(free) = free_space(dir)
        && needed > free
    {
        return Err(error(
            ErrorCode::LimitExceeded,
            format!(
                "the store upgrade cannot start: its safety copy needs {needed} bytes but only {free} are free in {}; free some room and run again / 無法開始升級存放區：安全備份需要 {needed} 位元組，但 {} 僅剩 {free} 位元組；請清出空間後重試",
                dir.display(),
                dir.display()
            ),
            "migration_snapshot_no_space",
        ));
    }
    let name = snapshot_name(from, to);
    let temp = dir.join(format!(
        ".wefton-migrate-{}-{}.tmp",
        moment_nanos(),
        std::process::id()
    ));
    let copied = (|| -> Result<(), WeftonError> {
        let mut destination = Connection::open(&temp).map_err(sqlite_error)?;
        {
            use rusqlite::backup::StepResult;
            let backup =
                rusqlite::backup::Backup::new(db, &mut destination).map_err(sqlite_error)?;
            loop {
                match backup.step(128) {
                    Ok(StepResult::Done) => break,
                    Ok(StepResult::More) => {}
                    // A zero budget still runs uncontended steps; it only refuses
                    // to wait out contention.
                    Ok(StepResult::Busy | StepResult::Locked) if budget.expired() => {
                        return Err(sqlite_error_after(
                            rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(5), None),
                            budget.elapsed(),
                        ));
                    }
                    Ok(StepResult::Busy | StepResult::Locked) => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    // A future step answer: going on copies more, stopping would cut
                    // the snapshot short.
                    Ok(_) => {}
                    Err(cause) => return Err(sqlite_error_after(cause, budget.elapsed())),
                }
            }
        }
        destination
            .pragma_update(None, "journal_mode", "DELETE")
            .map_err(sqlite_error)?;
        drop(destination);
        // Windows requires a writable handle to flush file buffers.
        std::fs::OpenOptions::new()
            .write(true)
            .open(&temp)
            .and_then(|file| file.sync_all())
            .map_err(|_| {
                error(
                    ErrorCode::IoError,
                    "storage I/O failed".to_string(),
                    "sqlite_open_failed",
                )
            })?;
        secure_mode(&temp)?;
        std::fs::rename(&temp, dir.join(&name)).map_err(|_| {
            error(
                ErrorCode::IoError,
                "storage I/O failed".to_string(),
                "sqlite_open_failed",
            )
        })?;
        sync_dir(dir)?;
        Ok(())
    })();
    if copied.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    copied?;
    if !snapshot_copy_is_whole(&dir.join(&name)) {
        let _ = std::fs::remove_file(dir.join(&name));
        return Err(error(
            ErrorCode::IoError,
            format!(
                "the store upgrade cannot start: its safety copy {} failed its integrity check, so the store was not changed / 無法開始升級存放區：安全備份 {} 未通過完整性檢查，存放區未變更",
                dir.join(&name).display(),
                dir.join(&name).display()
            ),
            "migration_snapshot_unusable",
        ));
    }
    prune_snapshots(dir, &name);
    Ok(name)
}

/// Keeps the newly created snapshot plus the newest remaining snapshot beside the
/// store; older ones go. When the listing hit its cap the set may be partial, and
/// nothing is removed.
fn prune_snapshots(dir: &Path, keep: &str) {
    let mut names = Vec::new();
    let mut seen = 0usize;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            seen += 1;
            if seen > LISTING_CAP {
                return;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_snapshot_name(&name) && name != keep {
                names.push(name);
            }
        }
    }
    sort_snapshots_oldest_first(&mut names);
    let keep_others = SNAPSHOTS_KEPT.saturating_sub(1);
    for old in names.iter().take(names.len().saturating_sub(keep_others)) {
        let _ = std::fs::remove_file(dir.join(old));
        let _ = std::fs::remove_file(dir.join(format!("{old}-wal")));
        let _ = std::fs::remove_file(dir.join(format!("{old}-shm")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(dir: &Path) -> Connection {
        super::super::sqlite_engine::open(dir, Duration::from_secs(10), true)
            .unwrap()
            .unwrap()
    }

    fn user_version(dir: &Path) -> i64 {
        let db = Connection::open_with_flags(
            dir.join("wefton.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        db.pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    }

    fn backdate(dir: &Path, version: i64) {
        let db = Connection::open(dir.join("wefton.db")).unwrap();
        db.pragma_update(None, "user_version", version).unwrap();
    }

    #[test]
    fn fresh_store_is_born_with_marks_and_no_snapshot() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let db = open(dir);
        let marks = read_marks(&db, Budget::new(Duration::from_secs(10))).unwrap();
        assert_eq!((marks.read_min, marks.write_min), (1, 1));
        assert_eq!(marks.last_written_by, wefton_version());
        let count: i64 = db
            .query_row("SELECT count(*) FROM store_meta", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 6);
        let install: String = db
            .query_row(
                "SELECT value FROM store_meta WHERE key = 'install_id'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(install.len(), 32);
        drop(db);
        assert!(latest_pre_upgrade_snapshot(dir).is_none());
    }

    #[test]
    fn write_minimum_refuses_writes_but_reads_go_on() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        drop(open(dir));
        let db = Connection::open(dir.join("wefton.db")).unwrap();
        db.execute(
            "UPDATE store_meta SET value = '2' WHERE key = 'format_write_min'",
            [],
        )
        .unwrap();
        db.execute(
            "UPDATE store_meta SET value = '9.9' WHERE key = 'last_written_by'",
            [],
        )
        .unwrap();
        drop(db);
        let refused =
            super::super::sqlite_engine::open(dir, Duration::from_secs(10), true).unwrap_err();
        assert_eq!(
            refused.details.get("reason"),
            Some(&JsonValue::String("schema_write_too_new".to_string()))
        );
        assert!(
            refused.message.contains("wefton 9.9") && refused.message.contains("update wefton"),
            "{}",
            refused.message
        );
        // Reads go on: the read-only connection and a read open alike.
        let readable =
            super::super::sqlite_engine::open_readonly(dir, Duration::from_secs(10), false)
                .unwrap();
        assert!(readable.is_some());
        let read_open =
            super::super::sqlite_engine::open_read(dir, Duration::from_secs(10)).unwrap();
        assert!(read_open.is_some());
        // And every write open refuses, not only the creating one.
        let refused_again =
            super::super::sqlite_engine::open(dir, Duration::from_secs(10), false).unwrap_err();
        assert_eq!(
            refused_again.details.get("reason"),
            Some(&JsonValue::String("schema_write_too_new".to_string()))
        );
    }

    #[test]
    fn migrate_refuses_format_upgrade_after_safety_copy() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        drop(open(dir));
        backdate(dir, 3);
        super::super::sqlite_engine::format_test::upgrade_before_next_write(dir);
        let error =
            super::super::sqlite_engine::open(dir, Duration::from_secs(2), true).unwrap_err();
        assert!(
            wefton_foundation::core_error::is_schema_write_refusal(&error),
            "{error:?}"
        );
        assert_eq!(user_version(dir), 3);
        assert!(latest_pre_upgrade_snapshot(dir).is_some());
    }

    #[test]
    fn write_refusal_names_the_copy_beside_the_store() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        drop(open(dir));
        backdate(dir, 3);
        drop(open(dir));
        let snapshot = latest_pre_upgrade_snapshot(dir).expect("the step left its copy");
        let db = Connection::open(dir.join("wefton.db")).unwrap();
        db.execute(
            "UPDATE store_meta SET value = '2' WHERE key = 'format_write_min'",
            [],
        )
        .unwrap();
        drop(db);
        let refused =
            super::super::sqlite_engine::open(dir, Duration::from_secs(10), false).unwrap_err();
        let copy = dir.join(&snapshot).display().to_string();
        assert!(
            refused.message.contains(&copy) && refused.message.contains("wefton runner stop"),
            "{}",
            refused.message
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn printed_commands_restore_snapshot_and_keep_damaged_files() {
        for interrupted_after in 0..=5 {
            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path().join("data with space");
            std::fs::create_dir(&dir).unwrap();
            let db = dir.join("wefton.db");
            let snapshot = dir.join("snapshot ' before.sqlite");
            let connection = Connection::open(&snapshot).unwrap();
            connection
                .execute_batch(
                    "CREATE TABLE saved (value TEXT); INSERT INTO saved VALUES ('snapshot row');",
                )
                .unwrap();
            drop(connection);
            std::fs::write(&db, b"damaged").unwrap();
            std::fs::write(dir.join("wefton.db-wal"), b"wal").unwrap();
            std::fs::write(dir.join("wefton.db-shm"), b"shm").unwrap();
            let message = write_refused(Some(&db), "new", Some(&snapshot)).message;
            let commands: Vec<_> = message
                .split('`')
                .skip(1)
                .step_by(2)
                .filter(|command| {
                    command.starts_with("mkdir ")
                        || command.starts_with("mv ")
                        || command.starts_with("cp ")
                })
                .collect();
            assert_eq!(commands.len(), 5, "{message}");
            for (index, command) in commands.iter().enumerate() {
                if index == interrupted_after {
                    assert!(snapshot.is_file());
                    for name in ["wefton.db", "wefton.db-wal", "wefton.db-shm"] {
                        assert!(
                            dir.join(name).exists()
                                || dir.join("wefton-recovery").join(name).exists()
                        );
                    }
                }
                assert!(
                    std::process::Command::new("sh")
                        .arg("-c")
                        .arg(command)
                        .status()
                        .unwrap()
                        .success(),
                    "{command}"
                );
            }
            assert!(snapshot.is_file());
            let restored = Connection::open(&db).unwrap();
            let row: String = restored
                .query_row("SELECT value FROM saved", [], |row| row.get(0))
                .unwrap();
            assert_eq!(row, "snapshot row");
            let keep = dir.join("wefton-recovery");
            for (name, expected) in [
                ("wefton.db", &b"damaged"[..]),
                ("wefton.db-wal", &b"wal"[..]),
                ("wefton.db-shm", &b"shm"[..]),
            ] {
                assert_eq!(std::fs::read(keep.join(name)).unwrap(), expected);
            }
        }
    }

    #[test]
    fn printed_commands_use_data_root_for_project_snapshot() {
        let data = Path::new("/data with space");
        let project = data.join("projects/project_000000000000000000000000000000a1");
        let message = write_refused(
            Some(&project.join("wefton.db")),
            "new",
            Some(&project.join("snapshot.sqlite")),
        )
        .message;
        assert!(
            message.contains("--data-dir '/data with space'"),
            "{message}"
        );
        assert!(
            message.contains("projects/project_000000000000000000000000000000a1"),
            "{message}"
        );
    }

    #[test]
    fn copies_sort_by_time_not_by_version_text() {
        // The review's repro: textually `10-to-11` sorts before `9-to-10`.
        let mut names = vec![
            "wefton.db.pre-upgrade-10-to-11-200-1.sqlite".to_string(),
            "wefton.db.pre-upgrade-11-to-12-300-1.sqlite".to_string(),
            "wefton.db.pre-upgrade-9-to-10-100-1.sqlite".to_string(),
        ];
        sort_snapshots_oldest_first(&mut names);
        assert_eq!(
            names,
            vec![
                "wefton.db.pre-upgrade-9-to-10-100-1.sqlite".to_string(),
                "wefton.db.pre-upgrade-10-to-11-200-1.sqlite".to_string(),
                "wefton.db.pre-upgrade-11-to-12-300-1.sqlite".to_string(),
            ]
        );
        // A name without a readable moment is kept, never pruned first.
        let mut names = vec![
            "wefton.db.pre-upgrade-9-to-10-100-1.sqlite".to_string(),
            "wefton.db.pre-upgrade-9-to-10-soon-1.sqlite".to_string(),
        ];
        sort_snapshots_oldest_first(&mut names);
        assert_eq!(
            names[1],
            "wefton.db.pre-upgrade-9-to-10-soon-1.sqlite".to_string()
        );
    }

    #[test]
    fn later_format_that_stays_readable_opens_for_reads() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        drop(open(dir));
        // A later version stepped the schema but kept old reads working.
        let db = Connection::open(dir.join("wefton.db")).unwrap();
        let later = super::super::sqlite_engine::SCHEMA_VERSION + 1;
        db.pragma_update(None, "user_version", later).unwrap();
        db.execute(
            "UPDATE store_meta SET value = '9.9' WHERE key = 'last_written_by'",
            [],
        )
        .unwrap();
        drop(db);
        // Reads work through both read opens, and opening writes nothing: no
        // migration, no mark backfill on a newer file (its marks stay the
        // future's, even when this version would otherwise touch them).
        let engine = super::super::sqlite_engine::open_readonly;
        assert!(
            engine(dir, Duration::from_secs(10), false)
                .unwrap()
                .is_some()
        );
        assert!(
            super::super::sqlite_engine::open_read(dir, Duration::from_secs(10))
                .unwrap()
                .is_some()
        );
        drop(
            super::super::sqlite_engine::open(dir, Duration::from_secs(10), false)
                .unwrap()
                .unwrap(),
        );
        assert_eq!(user_version(dir), later);
        let db = Connection::open(dir.join("wefton.db")).unwrap();
        let writer: String = db
            .query_row(
                "SELECT value FROM store_meta WHERE key = 'last_written_by'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(writer, "9.9");
        // Readable but no longer writable: reads go on, writes refuse.
        db.execute(
            "UPDATE store_meta SET value = '2' WHERE key = 'format_write_min'",
            [],
        )
        .unwrap();
        drop(db);
        assert!(
            engine(dir, Duration::from_secs(10), false)
                .unwrap()
                .is_some()
        );
        let refused =
            super::super::sqlite_engine::open(dir, Duration::from_secs(10), false).unwrap_err();
        assert_eq!(
            refused.details.get("reason"),
            Some(&JsonValue::String("schema_write_too_new".to_string()))
        );
        // A newer file without its marks table proves nothing: refused like new.
        let db = Connection::open(dir.join("wefton.db")).unwrap();
        db.execute_batch("DROP TABLE store_meta").unwrap();
        drop(db);
        let newer = super::super::sqlite_engine::open_readonly(dir, Duration::from_secs(10), false)
            .unwrap_err();
        assert_eq!(
            newer.details.get("reason"),
            Some(&JsonValue::String("schema_too_new".to_string()))
        );
    }

    #[test]
    fn only_a_whole_copy_lets_a_step_start() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        drop(open(dir));
        assert!(snapshot_copy_is_whole(&dir.join("wefton.db")));
        let damaged = dir.join("damaged.sqlite");
        std::fs::copy(dir.join("wefton.db"), &damaged).unwrap();
        {
            let db = Connection::open(&damaged).unwrap();
            db.execute_batch("PRAGMA journal_mode=DELETE").unwrap();
            db.execute("CREATE TABLE bulk(body TEXT)", []).unwrap();
            for _ in 0..50 {
                db.execute("INSERT INTO bulk VALUES (zeroblob(3000))", [])
                    .unwrap();
            }
        }
        // Zero the last page: still a SQLite file, but no longer whole.
        let len = std::fs::metadata(&damaged).unwrap().len();
        assert!(len > 4096);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&damaged)
            .and_then(|mut file| {
                use std::io::{Seek, Write};
                file.seek(std::io::SeekFrom::End(-4096))?;
                file.write_all(&vec![0u8; 4096])?;
                file.sync_all()
            })
            .unwrap();
        assert!(!snapshot_copy_is_whole(&damaged));
        assert!(!snapshot_copy_is_whole(&dir.join("no-such-file.sqlite")));
    }

    #[test]
    fn read_minimum_refuses_both_paths_like_a_newer_schema() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        drop(open(dir));
        let db = Connection::open(dir.join("wefton.db")).unwrap();
        db.execute(
            "UPDATE store_meta SET value = '2' WHERE key = 'format_read_min'",
            [],
        )
        .unwrap();
        drop(db);
        for refused in [
            super::super::sqlite_engine::open(dir, Duration::from_secs(10), true).unwrap_err(),
            super::super::sqlite_engine::open_readonly(dir, Duration::from_secs(10), false)
                .unwrap_err(),
        ] {
            assert_eq!(
                refused.details.get("reason"),
                Some(&JsonValue::String("schema_too_new".to_string()))
            );
        }
    }

    #[test]
    fn damaged_mark_is_corruption_not_a_newer_wefton() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        drop(open(dir));
        let db = Connection::open(dir.join("wefton.db")).unwrap();
        db.execute(
            "UPDATE store_meta SET value = 'later' WHERE key = 'format_write_min'",
            [],
        )
        .unwrap();
        drop(db);
        let refused =
            super::super::sqlite_engine::open(dir, Duration::from_secs(10), true).unwrap_err();
        assert_eq!(
            refused.details.get("reason"),
            Some(&JsonValue::String("schema_corrupt".to_string()))
        );
    }

    #[test]
    fn step_takes_a_snapshot_first_and_keeps_two() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let db = open(dir);
        db.execute(
            "INSERT INTO records(collection,id,version,body) VALUES ('tasks','t1',1,'{}')",
            [],
        )
        .unwrap();
        drop(db);
        backdate(dir, 3);
        // Two older snapshots stand already; the step's own plus the newer of
        // those stay, the oldest goes.
        std::fs::write(dir.join("wefton.db.pre-upgrade-1-to-2-1-1.sqlite"), b"old").unwrap();
        std::fs::write(dir.join("wefton.db.pre-upgrade-2-to-3-2-2.sqlite"), b"old").unwrap();
        drop(open(dir));
        let schema = super::super::sqlite_engine::SCHEMA_VERSION;
        assert_eq!(user_version(dir), schema);
        let kept: Vec<String> = snapshots_newest_last(dir);
        assert_eq!(kept.len(), 2);
        assert!(kept[0].contains("2-to-3"));
        // One more step: the two real snapshots stay.
        backdate(dir, 3);
        drop(open(dir));
        let kept = snapshots_newest_last(dir);
        assert_eq!(kept.len(), 2);
        let step = format!("3-to-{schema}");
        assert!(kept.iter().all(|name| name.contains(&step)));
        // The snapshot holds the pre-step file: version 3, record inside.
        let snap = Connection::open(dir.join(&kept[1])).unwrap();
        let version: i64 = snap
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        let count: i64 = snap
            .query_row("SELECT count(*) FROM records WHERE id = 't1'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!((version, count), (3, 1));
    }

    #[test]
    fn without_room_the_step_does_not_start_and_names_what_it_needs() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        drop(open(dir));
        backdate(dir, 3);
        let db = Connection::open_with_flags(
            dir.join("wefton.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let refused = take_pre_upgrade_snapshot_with(
            &db,
            dir,
            3,
            4,
            Budget::new(Duration::from_secs(10)),
            |_| Some(7),
        )
        .unwrap_err();
        assert_eq!(
            refused.details.get("reason"),
            Some(&JsonValue::String(
                "migration_snapshot_no_space".to_string()
            ))
        );
        let db_len = std::fs::metadata(dir.join("wefton.db")).unwrap().len();
        let wal_len = std::fs::metadata(dir.join("wefton.db-wal"))
            .map(|meta| meta.len())
            .unwrap_or(0);
        let needed = db_len + wal_len + 1024 * 1024;
        assert!(
            refused.message.contains(&format!("needs {needed} bytes"))
                && refused.message.contains("only 7 are free"),
            "{}",
            refused.message
        );
        assert!(latest_pre_upgrade_snapshot(dir).is_none());
        assert_eq!(user_version(dir), 3);
    }

    /// The review's case: snapshot recovery with a data folder that holds
    /// hidden characters prints runnable one-line commands that reach
    /// exactly those paths on every shell.
    #[cfg(unix)]
    #[test]
    fn snapshot_recovery_with_hidden_marks_runs_with_the_true_paths() {
        let lrm = char::from_u32(0x200E).unwrap();
        let dir = std::path::PathBuf::from(format!("/tmp/qr2-recov-{lrm}"));
        let database = dir.join("wefton.db");
        let copy = dir.join("pre-upgrade-copy.db");
        let text = snapshot_recovery(&database, &copy);
        let commands: Vec<&str> = text
            .split('`')
            .enumerate()
            .filter(|(index, _)| index % 2 == 1)
            .map(|(_, span)| span)
            .collect();
        assert_eq!(commands.len(), 9, "{text}");
        let db = database.to_string_lossy().into_owned();
        let wal = database
            .with_file_name("wefton.db-wal")
            .to_string_lossy()
            .into_owned();
        let shm = database
            .with_file_name("wefton.db-shm")
            .to_string_lossy()
            .into_owned();
        let keep = dir.join("wefton-recovery").to_string_lossy().into_owned();
        let keep_into = format!("{keep}/");
        let copy_word = copy.to_string_lossy().into_owned();
        let data_dir = dir.to_string_lossy().into_owned();
        let expected: Vec<Vec<String>> = vec![
            vec![
                "runner",
                "stop",
                "--project",
                "proj_test",
                "--data-dir",
                &data_dir,
            ],
            vec![
                "host-service",
                "stop",
                "--project",
                "proj_test",
                "--data-dir",
                &data_dir,
            ],
            vec![&keep],
            vec![&db, &keep_into],
            vec![&wal, &keep_into],
            vec![&shm, &keep_into],
            vec![&copy_word, &db],
            vec![
                "runner",
                "start",
                "--project",
                "proj_test",
                "--data-dir",
                &data_dir,
            ],
            vec!["status", "--data-dir", &data_dir],
        ]
        .into_iter()
        .map(|words| words.into_iter().map(str::to_owned).collect())
        .collect();
        for command in &commands {
            assert!(!command.contains('\n'), "{command:?}");
        }
        assert!(text.contains("$(printf"), "{text}");
        for shell in ["sh", "dash", "bash"] {
            for (command, expected) in commands.iter().zip(expected.iter()) {
                // The `<id>` placeholder is the reader's to replace before
                // the line can run; the replaced line must reach the shell
                // with exactly the true paths.
                let runnable = command.replace("<id>", "proj_test");
                let script = format!(
                    "wefton() {{ printf '%s\\0' \"$@\"; }}; mkdir() {{ printf '%s\\0' \"$@\"; }}; mv() {{ printf '%s\\0' \"$@\"; }}; cp() {{ printf '%s\\0' \"$@\"; }}; {runnable}"
                );
                let output = std::process::Command::new(shell)
                    .args(["-c", &script])
                    .output()
                    .unwrap_or_else(|error| panic!("{shell} missing: {error}"));
                assert!(output.status.success(), "{shell} {command:?}: {output:?}");
                assert!(output.stderr.is_empty(), "{shell} {command:?}: {output:?}");
                let mut argv: Vec<Vec<u8>> = output
                    .stdout
                    .split(|byte| *byte == 0)
                    .map(<[u8]>::to_vec)
                    .collect();
                assert_eq!(argv.pop(), Some(Vec::new()), "{shell} {command:?}");
                assert_eq!(
                    argv,
                    expected
                        .iter()
                        .map(|word| word.as_bytes().to_vec())
                        .collect::<Vec<_>>(),
                    "{shell} {command:?}"
                );
            }
        }
        // Only a trailing line break has no command: the sentence names
        // the folder instead.
        let trailing = dir.join("wefton.db\n");
        let text = snapshot_recovery(&trailing, &copy);
        assert!(text.contains("ends in a line break"), "{text}");
    }
}
