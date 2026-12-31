//! OS file locks (`std::fs::File::try_lock` / `lock_shared`) for per-repository build/prune
//! mutual exclusion and per-generation reader-vs-prune leases.
//!
//! Because locks are held in the kernel on open file handles, a dead or `SIGKILL`ed holder's
//! lock is released immediately by the OS with zero stale-lock rename/delete logic, making it
//! impossible for any contender to remove a live holder's lock or temporary files.

use std::collections::BTreeMap;
use std::fs::{self, File, TryLockError};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use crate::generations::{RepoIndexPaths, atomic_rename, next_nonce, sync_dir, write_and_sync};
use crate::private_fs;
use crate::{bilingual_error, bilingual_error_with_details, now_epoch_ms};

/// Legacy constant retained for API compatibility; OS shared locks protect readers for their
/// entire open lifetime without wall-clock expiry.
pub const DEFAULT_READER_LEASE_TTL_MS: u64 = 5 * 60 * 1000;

/// Filename storing the last build outcome (failure/interruption reason for `index status`).
pub const LAST_BUILD_STATUS_FILE: &str = "LAST_BUILD_STATUS.json";

fn local_hostname() -> String {
    // The kernel's own name first: `$HOSTNAME` is unset in systemd, cron and
    // clean environments, and a dead legacy lock then looks live forever.
    if let Some(host) = system_hostname()
        && !host.is_empty()
    {
        return host;
    }
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "localhost".into())
}

/// The machine name from the kernel, before any environment variable.
#[cfg(target_os = "linux")]
fn system_hostname() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}

#[cfg(not(target_os = "linux"))]
fn system_hostname() -> Option<String> {
    None
}

#[cfg(target_os = "linux")]
fn linux_proc_stat_info(pid: u32) -> Option<(char, u64)> {
    let raw = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rparen = raw.rfind(')')?;
    let after = raw.get(rparen + 2..)?;
    let mut fields = after.split_whitespace();
    let state = fields.next()?.chars().next()?;
    // Field 3 is `state`, field 22 is `starttime` -> skip 18 fields (fields 4..=21).
    let starttime = fields.nth(18)?.parse::<u64>().ok()?;
    Some((state, starttime))
}

/// Return `true` when a legacy `.lock/holder.json` record describes a process that is still alive.
fn legacy_holder_is_alive(holder: &Value) -> bool {
    if let Some(host) = holder.get("host").and_then(Value::as_str)
        && host != local_hostname()
    {
        return true;
    }
    let Some(pid) = holder.get("pid").and_then(Value::as_u64) else {
        return false;
    };
    let Ok(pid_u32) = u32::try_from(pid) else {
        return false;
    };
    if pid_u32 == 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        match linux_proc_stat_info(pid_u32) {
            None => false,
            Some(('Z' | 'X', _)) => false,
            Some((_, current_start)) => {
                match holder.get("proc_starttime_ticks").and_then(Value::as_u64) {
                    Some(recorded_start) => current_start == recorded_start,
                    None => true,
                }
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid_u32;
        true
    }
}

enum LegacyLockState {
    Live(String),
    DeadOrUnreadable(Option<Value>),
}

fn inspect_legacy_lock_dir(lock_dir: &Path) -> LegacyLockState {
    let holder_path = lock_dir.join("holder.json");
    let mut raw: Option<String> = None;
    for attempt in 0..3 {
        match fs::read_to_string(&holder_path) {
            Ok(text) => {
                raw = Some(text);
                break;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if !lock_dir.exists() || attempt == 2 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break,
        }
    }
    let Some(text) = raw else {
        return LegacyLockState::DeadOrUnreadable(None);
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(val) if legacy_holder_is_alive(&val) => LegacyLockState::Live(text),
        Ok(val) => LegacyLockState::DeadOrUnreadable(Some(val)),
        Err(_) => LegacyLockState::DeadOrUnreadable(None),
    }
}

/// If `.lock` is a pre-upgrade directory (`mkdir` lock with `holder.json`), check liveness:
/// live holder -> return busy (`Conflict`); dead or unreadable -> atomically rename aside and remove.
fn migrate_legacy_lock_dir_if_present(
    paths: &RepoIndexPaths,
    lock_path: &Path,
) -> Result<Option<Value>, WeftonError> {
    let Ok(meta) = fs::symlink_metadata(lock_path) else {
        return Ok(None);
    };
    if !meta.is_dir() {
        return Ok(None);
    }
    match inspect_legacy_lock_dir(lock_path) {
        LegacyLockState::Live(holder) => Err(bilingual_error_with_details(
            ErrorCode::Conflict,
            "index_repo_locked",
            &format!("code index repository lock is already held: {holder}"),
            &format!("程式碼索引儲存庫鎖定已被佔用：{holder}"),
            BTreeMap::from([("holder".into(), JsonValue::String(holder))]),
        )),
        LegacyLockState::DeadOrUnreadable(dead_val) => {
            let reclaim = paths
                .repo_dir
                .join(format!(".lock-legacy-reclaim-{}", next_nonce()));
            // POSIX rename cannot replace a directory with a regular file.
            // Enforce that invariant in the syscall even if an external
            // process replaces the source after inspection.
            #[cfg(unix)]
            private_fs::directory()
                .recursive(false)
                .create(&reclaim)
                .map_err(|e| {
                    bilingual_error(
                        ErrorCode::IoError,
                        "index_lock_failed",
                        &format!("cannot reserve legacy lock destination: {e}"),
                        &format!("無法建立舊版鎖定目錄：{e}"),
                    )
                })?;
            let moved = fs::rename(lock_path, &reclaim);
            #[cfg(unix)]
            if moved.is_err() {
                let _ = fs::remove_dir(&reclaim);
            }
            match moved {
                Ok(()) => {
                    let _ = fs::remove_dir_all(&reclaim);
                    sync_dir(&paths.repo_dir)?;
                    Ok(Some(dead_val.unwrap_or(Value::Null)))
                }
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
                Err(e) => Err(bilingual_error(
                    ErrorCode::IoError,
                    "index_lock_failed",
                    &format!("cannot migrate legacy repository lock directory: {e}"),
                    &format!("無法遷移舊版儲存庫鎖定目錄：{e}"),
                )),
            }
        }
    }
}

/// Remove orphaned `.tmp-*` files left behind by a killed builder; called ONLY while holding
/// the exclusive `RepoLock` OS lock so no live builder can be creating temp files concurrently.
fn cleanup_orphaned_temps(repo_dir: &Path) {
    let Ok(entries) = fs::read_dir(repo_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(".tmp-") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Persist the last build outcome (`ok`, `reason`, `message`, `at_ms`) atomically for `index status`.
pub fn record_build_outcome(
    paths: &RepoIndexPaths,
    ok: bool,
    reason: Option<&str>,
    message: Option<&str>,
) {
    record_build_outcome_with_identity(paths, ok, reason, message, None);
}

/// Atomically record a build outcome and, when known, its input identity.
pub fn record_build_outcome_with_identity(
    paths: &RepoIndexPaths,
    ok: bool,
    reason: Option<&str>,
    message: Option<&str>,
    identity: Option<&str>,
) {
    if private_fs::create_below(&paths.data_dir, &paths.repo_dir).is_err() {
        return;
    }
    let payload = json!({
        "identity": identity,
        "ok": ok,
        "reason": reason,
        "message": message.map(|message| message.chars().take(1024).collect::<String>()),
        "at_ms": now_epoch_ms(),
    });
    let nonce = next_nonce();
    let tmp = paths.repo_dir.join(format!(".tmp-status-{nonce}.json"));
    let dst = paths.repo_dir.join(LAST_BUILD_STATUS_FILE);
    if write_and_sync(&tmp, payload.to_string().as_bytes()).is_ok() {
        let _ = atomic_rename(&tmp, &dst);
        let _ = sync_dir(&paths.repo_dir);
    } else {
        let _ = fs::remove_file(&tmp);
    }
}

/// Read the last recorded build outcome if present (strictly read-only).
pub fn read_last_build_status(paths: &RepoIndexPaths) -> Option<Value> {
    let bytes = wefton_foundation::fs_probe::read_regular_file_bounded(
        &paths.repo_dir.join(LAST_BUILD_STATUS_FILE),
        16 * 1024,
    )
    .ok()?;
    serde_json::from_slice(&bytes).ok()
}

// LockFileEx denies reads through a second handle, even in the same process.
// Keep .lock authoritative for exclusion and crash recovery. Only live status
// readers need the Windows snapshot, published under that exclusive lock.
#[cfg(windows)]
const LIVE_HOLDER: &str = ".lock-holder.json";

fn read_holder_text(lock_path: &Path) -> std::io::Result<String> {
    let text = fs::read_to_string(lock_path);
    #[cfg(windows)]
    {
        const ERROR_LOCK_VIOLATION: i32 = 33;
        if matches!(&text, Err(e) if e.raw_os_error() == Some(ERROR_LOCK_VIOLATION)) {
            return fs::read_to_string(lock_path.with_file_name(LIVE_HOLDER));
        }
    }
    text
}

/// Per-repository exclusive OS file lock on `<data>/index/<repo-id>/.lock`.
///
/// The lock file is never unlinked or renamed, so two contenders always lock the same inode.
/// If a holder dies (`SIGKILL`/crash), the kernel drops its lock immediately and the next
/// exclusive holder safely cleans up orphaned `.tmp-*` files while owning the lock.
#[derive(Debug)]
pub struct RepoLock {
    file: File,
    #[cfg(windows)]
    live_holder: PathBuf,
}

impl RepoLock {
    /// Non-blocking kernel lock probe: `true` when another open handle holds the
    /// exclusive `.lock` on this repository right now. Never writes or creates files.
    pub fn is_locked(paths: &RepoIndexPaths) -> bool {
        let lock_path = paths.lock_file();
        let Ok(file) = File::open(&lock_path) else {
            return false;
        };
        match file.try_lock_shared() {
            Ok(()) => {
                let _ = file.unlock();
                false
            }
            Err(TryLockError::WouldBlock) => true,
            Err(TryLockError::Error(_)) => false,
        }
    }
    pub fn acquire(paths: &RepoIndexPaths, purpose: &str) -> Result<Self, WeftonError> {
        private_fs::directory()
            .create(&paths.repo_dir)
            .map_err(|e| {
                bilingual_error(
                    ErrorCode::IoError,
                    "index_dir_create_failed",
                    &format!("cannot create index directory: {e}"),
                    &format!("無法建立索引目錄：{e}"),
                )
            })?;
        let lock_path = paths.lock_file();
        // All contenders serialize inspection, legacy rename and file creation.
        // Never unlink either lock file. Waiting migrants must recheck the type
        // after the first one has installed the permanent .lock inode.
        let lock_error = |e| {
            bilingual_error(
                ErrorCode::IoError,
                "index_lock_failed",
                &format!("cannot open or lock repository lock file: {e}"),
                &format!("無法開啟或鎖定儲存庫鎖定檔案：{e}"),
            )
        };
        let migration =
            private_fs::open_lock(&paths.repo_dir.join(".lock-migrate")).map_err(lock_error)?;
        migration.lock().map_err(lock_error)?;
        let reclaimed_legacy = migrate_legacy_lock_dir_if_present(paths, &lock_path)?;
        let mut file = private_fs::open_lock(&lock_path).map_err(lock_error)?;

        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                let holder = read_holder_text(&lock_path)
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "active_lock".into());
                return Err(bilingual_error_with_details(
                    ErrorCode::Conflict,
                    "index_repo_locked",
                    &format!("code index repository lock is already held: {holder}"),
                    &format!("程式碼索引儲存庫鎖定已被佔用：{holder}"),
                    BTreeMap::from([("holder".into(), JsonValue::String(holder))]),
                ));
            }
            Err(TryLockError::Error(e)) => {
                return Err(bilingual_error(
                    ErrorCode::IoError,
                    "index_lock_failed",
                    &format!("cannot acquire exclusive repository OS lock: {e}"),
                    &format!("無法取得儲存庫獨佔作業系統鎖定：{e}"),
                ));
            }
        }

        drop(migration);
        // We now hold the exclusive OS lock. Detect if the previous holder died uncleanly
        // (left active holder JSON behind when the kernel released its lock) and clean any
        // orphaned `.tmp-*` files strictly under exclusive ownership.
        let mut prev_raw = String::new();
        let _ = file.seek(SeekFrom::Start(0));
        let _ = file.read_to_string(&mut prev_raw);
        let unclean_prev = serde_json::from_str::<Value>(prev_raw.trim())
            .ok()
            .filter(|v| v.get("active").and_then(Value::as_bool) == Some(true))
            .or(reclaimed_legacy);
        if let Some(prev_val) = unclean_prev {
            let dead_pid = prev_val.get("pid").and_then(Value::as_u64);
            let dead_purpose = prev_val
                .get("purpose")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let msg = format!(
                "interrupted_build: previous holder pid {:?} ({dead_purpose}) terminated uncleanly / 前次持有者 pid {:?}（{dead_purpose}）異常中斷",
                dead_pid, dead_pid
            );
            record_build_outcome(paths, false, Some("interrupted_build"), Some(&msg));
        }
        cleanup_orphaned_temps(&paths.repo_dir);

        let holder = json!({
            "active": true,
            "pid": std::process::id(),
            "host": local_hostname(),
            "acquired_at_ms": now_epoch_ms(),
            "purpose": purpose,
        });
        let payload = holder.to_string();
        #[cfg(windows)]
        let live_holder = {
            let dst = paths.repo_dir.join(LIVE_HOLDER);
            let tmp = paths.repo_dir.join(format!(".tmp-holder-{}", next_nonce()));
            crate::generations::write_file_only(&tmp, payload.as_bytes())?;
            atomic_rename(&tmp, &dst)?;
            dst
        };
        file.set_len(0).map_err(|e| {
            bilingual_error(
                ErrorCode::IoError,
                "index_lock_write_failed",
                &format!("cannot reset lock file: {e}"),
                &format!("無法重置鎖定檔案：{e}"),
            )
        })?;
        file.seek(SeekFrom::Start(0)).map_err(|e| {
            bilingual_error(
                ErrorCode::IoError,
                "index_lock_write_failed",
                &format!("cannot seek lock file: {e}"),
                &format!("無法定位鎖定檔案：{e}"),
            )
        })?;
        file.write_all(payload.as_bytes()).map_err(|e| {
            bilingual_error(
                ErrorCode::IoError,
                "index_lock_write_failed",
                &format!("cannot write lock holder metadata: {e}"),
                &format!("無法寫入鎖定持有者中繼資料：{e}"),
            )
        })?;
        let _ = file.sync_all();
        Ok(Self {
            file,
            #[cfg(windows)]
            live_holder,
        })
    }

    /// Read the active holder metadata from `.lock` (or legacy `.lock/holder.json`) without writing anything.
    pub fn read_holder(paths: &RepoIndexPaths) -> Result<Option<Value>, WeftonError> {
        let lock_path = paths.lock_file();
        if fs::symlink_metadata(&lock_path).is_ok_and(|m| m.is_dir()) {
            let holder_path = lock_path.join("holder.json");
            return match fs::read_to_string(&holder_path) {
                Ok(text) => serde_json::from_str(&text).map(Some).map_err(|e| {
                    bilingual_error(
                        ErrorCode::IoError,
                        "index_lock_holder_corrupt",
                        &format!("cannot parse legacy lock holder metadata: {e}"),
                        &format!("無法解析舊版鎖定持有者中繼資料：{e}"),
                    )
                }),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
                Err(e) => Err(bilingual_error(
                    ErrorCode::IoError,
                    "index_lock_holder_read_failed",
                    &format!("cannot read legacy lock holder metadata: {e}"),
                    &format!("無法讀取舊版鎖定持有者中繼資料：{e}"),
                )),
            };
        }
        match read_holder_text(&lock_path) {
            Ok(text) if text.trim().is_empty() => Ok(None),
            Ok(text) => {
                let val: Value = serde_json::from_str(&text).map_err(|e| {
                    bilingual_error(
                        ErrorCode::IoError,
                        "index_lock_holder_corrupt",
                        &format!("cannot parse lock holder metadata: {e}"),
                        &format!("無法解析鎖定持有者中繼資料：{e}"),
                    )
                })?;
                if val.get("active").and_then(Value::as_bool) == Some(true) {
                    Ok(Some(val))
                } else {
                    Ok(None)
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(bilingual_error(
                ErrorCode::IoError,
                "index_lock_holder_read_failed",
                &format!("cannot read lock holder metadata: {e}"),
                &format!("無法讀取鎖定持有者中繼資料：{e}"),
            )),
        }
    }

    /// Read-only OS-lock probe reporting whether `.lock` contains an unclean active holder record
    /// whose exclusive OS lock has already been dropped by the kernel (e.g. after `SIGKILL`),
    /// or a legacy `.lock/` directory whose holder process is dead or unreadable.
    pub fn is_holder_stale(paths: &RepoIndexPaths) -> Option<Value> {
        let lock_path = paths.lock_file();
        let meta = fs::symlink_metadata(&lock_path).ok()?;
        if meta.is_dir() {
            return match inspect_legacy_lock_dir(&lock_path) {
                LegacyLockState::Live(_) => None,
                LegacyLockState::DeadOrUnreadable(Some(val)) => Some(val),
                LegacyLockState::DeadOrUnreadable(None) => {
                    Some(json!({"pid": null, "purpose": "legacy_lock_dir"}))
                }
            };
        }
        if meta.len() == 0 {
            return None;
        }
        // Read the crash record under the shared lock, never from the live
        // snapshot. A writer could have exited since the first status read.
        let file = File::open(&lock_path).ok()?;
        file.try_lock_shared().ok()?;
        let holder: Value = serde_json::from_reader(std::io::BufReader::new(file)).ok()?;
        (holder["active"] == true).then_some(holder)
    }
}

impl Drop for RepoLock {
    fn drop(&mut self) {
        // Clear holder metadata while STILL holding the exclusive OS lock, then explicitly
        // unlock so any concurrent thread mid-fork/exec cannot briefly keep the lock alive.
        let _ = self.file.set_len(0);
        let _ = self.file.seek(SeekFrom::Start(0));
        let _ = self.file.flush();
        #[cfg(windows)]
        let _ = fs::remove_file(&self.live_holder);
        let _ = self.file.unlock();
    }
}

/// Outcome of acquiring a shared OS reader lease for a generation before opening its DB.
pub(crate) enum LeaseAcquireOutcome {
    /// Reader holds a kernel shared lock (`LOCK_SH`) on `<dir>/.leases/<filename>.lease`.
    Acquired(ReaderLease),
    /// Directory is strictly read-only (e.g. sandbox `/run/wefton-index` or `0o555`) with no lease file.
    ReadOnlyNoLease,
    /// Generation or its lease file was concurrently pruned while acquiring; caller should retry pointer.
    GenerationPruned,
}

/// Active OS shared lock held by a reader on `<dir>/.leases/<filename>.lease`.
///
/// Released automatically by the kernel on `Drop` or process crash (`SIGKILL`).
/// Never unlinks the lease file on drop so concurrent readers and prune share one stable inode.
#[derive(Debug)]
pub struct ReaderLease {
    _file: File,
    lease_path: PathBuf,
    pub filename: String,
}

impl ReaderLease {
    /// Acquire a shared OS lock on `filename`'s lease file under `<data>/index/<repo-id>/.leases/`.
    pub fn acquire(
        paths: &RepoIndexPaths,
        filename: &str,
        _ttl_ms: u64,
    ) -> Result<Self, WeftonError> {
        match Self::acquire_shared_in_dir(&paths.repo_dir, filename)? {
            LeaseAcquireOutcome::Acquired(lease) => Ok(lease),
            LeaseAcquireOutcome::ReadOnlyNoLease => Err(bilingual_error(
                ErrorCode::IoError,
                "index_lease_readonly",
                "cannot acquire reader lease in read-only directory",
                "無法在唯讀目錄中取得讀取租約",
            )),
            LeaseAcquireOutcome::GenerationPruned => Err(bilingual_error(
                ErrorCode::NotFound,
                "index_generation_pruned",
                &format!("generation `{filename}` was pruned while acquiring reader lease"),
                &format!("取得讀取租約期間世代 `{filename}` 已被清理"),
            )),
        }
    }

    /// Coordinate with `prune_generations`: acquire a shared OS lock on `<dir>/.leases/<filename>.lease`
    /// BEFORE reading the generation database, while preserving zero-write behavior in read-only
    /// directories (`/run/wefton-index` or `0o555`). Fails closed on real I/O errors in writable dirs.
    pub(crate) fn acquire_shared_in_dir(
        dir: &Path,
        filename: &str,
    ) -> Result<LeaseAcquireOutcome, WeftonError> {
        let leases_dir = dir.join(".leases");
        let lease_path = leases_dir.join(format!("{filename}.lease"));
        let is_readonly = is_readonly_index_dir(dir);

        if is_readonly {
            if let Ok(file) = File::open(&lease_path)
                && file.lock_shared().is_ok()
            {
                return Ok(LeaseAcquireOutcome::Acquired(Self {
                    _file: file,
                    lease_path,
                    filename: filename.to_owned(),
                }));
            }
            return Ok(LeaseAcquireOutcome::ReadOnlyNoLease);
        }

        private_fs::directory().create(&leases_dir).map_err(|e| {
            bilingual_error(
                ErrorCode::IoError,
                "index_lease_dir_failed",
                &format!("cannot create reader leases directory: {e}"),
                &format!("無法建立讀取租約目錄：{e}"),
            )
        })?;

        // Prefer opening an existing lease file read-only first; create it if absent (e.g. manually
        // seeded test DBs). Lock shared BEFORE checking inode stability and DB existence.
        let file = match File::open(&lease_path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if !dir.join(filename).is_file() {
                    return Ok(LeaseAcquireOutcome::GenerationPruned);
                }
                private_fs::open_lock(&lease_path).map_err(|err| {
                    bilingual_error(
                        ErrorCode::IoError,
                        "index_lease_open_failed",
                        &format!("cannot open reader lease `{}`: {err}", lease_path.display()),
                        &format!("無法開啟讀取租約 `{}`：{err}", lease_path.display()),
                    )
                })?
            }
            Err(e) => {
                return Err(bilingual_error(
                    ErrorCode::IoError,
                    "index_lease_open_failed",
                    &format!("cannot open reader lease `{}`: {e}", lease_path.display()),
                    &format!("無法開啟讀取租約 `{}`：{e}", lease_path.display()),
                ));
            }
        };

        file.lock_shared().map_err(|e| {
            bilingual_error(
                ErrorCode::IoError,
                "index_lease_lock_failed",
                &format!("cannot acquire shared reader lock on `{filename}`: {e}"),
                &format!("無法取得世代 `{filename}` 的共享讀取鎖定：{e}"),
            )
        })?;

        // Verify the locked FD still refers to the live lease file on disk AND the DB still exists.
        // If prune acquired exclusive lock, deleted the DB, and unlinked the lease file before our
        // `lock_shared()` completed, signal `GenerationPruned` so the opener retries `CURRENT`.
        if !same_live_file(&file, &lease_path) || !dir.join(filename).is_file() {
            return Ok(LeaseAcquireOutcome::GenerationPruned);
        }

        Ok(LeaseAcquireOutcome::Acquired(Self {
            _file: file,
            lease_path,
            filename: filename.to_owned(),
        }))
    }

    pub fn path(&self) -> &Path {
        &self.lease_path
    }
}

impl Drop for ReaderLease {
    fn drop(&mut self) {
        let _ = self._file.unlock();
    }
}

/// Exclusive OS lock held by `prune_generations` or `discard_space` on one generation's lease file.
pub(crate) struct ExclusiveGenerationLock {
    _file: File,
    lease_path: PathBuf,
}

impl Drop for ExclusiveGenerationLock {
    fn drop(&mut self) {
        let _ = self._file.unlock();
    }
}

impl ExclusiveGenerationLock {
    /// Attempt a non-blocking exclusive OS lock on `<leases_dir>/<filename>.lease`.
    /// Returns `Ok(None)` when a reader holds a shared lock (`WouldBlock`), so prune skips it.
    pub(crate) fn try_acquire(
        leases_dir: &Path,
        filename: &str,
    ) -> Result<Option<Self>, WeftonError> {
        private_fs::directory().create(leases_dir).map_err(|e| {
            bilingual_error(
                ErrorCode::IoError,
                "index_lease_dir_failed",
                &format!("cannot access reader leases directory: {e}"),
                &format!("無法存取讀取租約目錄：{e}"),
            )
        })?;
        let lease_path = leases_dir.join(format!("{filename}.lease"));
        let file = private_fs::open_lock(&lease_path).map_err(|e| {
            bilingual_error(
                ErrorCode::IoError,
                "index_lease_open_failed",
                &format!("cannot open lease file for `{filename}`: {e}"),
                &format!("無法開啟世代 `{filename}` 的租約檔案：{e}"),
            )
        })?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self {
                _file: file,
                lease_path,
            })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(bilingual_error(
                ErrorCode::IoError,
                "index_lease_lock_failed",
                &format!("cannot test exclusive lease lock for `{filename}`: {e}"),
                &format!("無法檢查世代 `{filename}` 的獨佔租約鎖定：{e}"),
            )),
        }
    }

    /// Remove the lease file ONLY after the target generation DB has been removed, while still
    /// holding the exclusive OS lock on `_file`.
    pub(crate) fn remove_lease_file(self) {
        let _ = fs::remove_file(&self.lease_path);
        let _ = self._file.unlock();
    }
}

/// Ensure a generation's lease file exists before the generation DB is renamed into place.
pub(crate) fn ensure_generation_lease_file(
    paths: &RepoIndexPaths,
    filename: &str,
) -> Result<(), WeftonError> {
    let leases_dir = paths.leases_dir();
    private_fs::directory().create(&leases_dir).map_err(|e| {
        bilingual_error(
            ErrorCode::IoError,
            "index_lease_dir_failed",
            &format!("cannot create reader leases directory: {e}"),
            &format!("無法建立讀取租約目錄：{e}"),
        )
    })?;
    let lease_path = paths.lease_file(filename);
    private_fs::open_lock(&lease_path).map_err(|e| {
        bilingual_error(
            ErrorCode::IoError,
            "index_lease_create_failed",
            &format!("cannot create generation lease file `{filename}`: {e}"),
            &format!("無法建立世代 `{filename}` 的租約檔案：{e}"),
        )
    })?;
    Ok(())
}

fn is_readonly_index_dir(dir: &Path) -> bool {
    if dir == Path::new("/run/wefton-index") {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(dir)
            && meta.permissions().mode() & 0o200 == 0
        {
            return true;
        }
    }
    false
}

fn same_live_file(file: &File, path: &Path) -> bool {
    let Ok(fmeta) = file.metadata() else {
        return false;
    };
    let Ok(pmeta) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        fmeta.dev() == pmeta.dev() && fmeta.ino() == pmeta.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = (fmeta, pmeta);
        true
    }
}

#[cfg(test)]
mod is_locked_tests {
    use super::*;

    #[test]
    fn repo_lock_is_locked_tracks_live_handle() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("wefton-repolock-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let paths = RepoIndexPaths::new(&dir, "proj-lock").unwrap();
        assert!(!RepoLock::is_locked(&paths));
        let held = RepoLock::acquire(&paths, "bg-build").unwrap();
        assert!(RepoLock::is_locked(&paths));
        drop(held);
        assert!(!RepoLock::is_locked(&paths));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_late_outcome_never_brings_a_removed_data_folder_back() {
        let root = std::env::temp_dir().join(format!("wefton-late-outcome-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let data = root.join("data");
        let paths = RepoIndexPaths::new(&data, "proj_1").unwrap();
        record_build_outcome(&paths, false, Some("gone"), None);
        assert!(!data.exists());
        fs::create_dir(&data).unwrap();
        record_build_outcome(&paths, true, None, None);
        assert_eq!(read_last_build_status(&paths).unwrap()["ok"], true);
        fs::remove_dir_all(&root).unwrap();
    }
}
