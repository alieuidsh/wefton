//! Write-ahead ledger for the entries restricted launches put on this logon session's window
//! objects (WinSta0, WinSta0\Default and the session's alternate station).
//!
//! The entries name the install's environment SID (E): a deny on WinSta0 and its Default
//! desktop, so no agent can reach the interactive desktop, and a deny plus an allow of the agent
//! mask on the alternate station the agents' private desktops live in. They are not per launch:
//! every running launch of the install needs them. So each launch:
//!
//! 1. writes a hold record (owner pid and creation time, E, the station name) and makes it
//!    durable before the first entry is written; the restricted spawn refuses without it
//!    (`WindowEntryLedger`);
//! 2. on release, after its job is confirmed empty, removes its record, and removes every entry
//!    naming E from the window objects when no other live hold of E remains;
//! 3. a hold whose owner process is gone (crash, kill) is settled by `reconcile`, which every new
//!    hold runs first under the same lock, and which the Windows host runs at start.
//!
//! The objects belong to the logon session: a record from another session is dropped, since
//! its objects went away at sign-out.

use std::io::Write;
use std::path::{Path, PathBuf};

use std::collections::BTreeMap;

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use super::native;

/// One line for people (English, then Traditional Chinese); the reason id stays in `details`.
fn refused(reason: &str, path: Option<&Path>) -> WeftonError {
    let mut details = BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]);
    let place = path.map(|path| path.to_string_lossy().into_owned());
    if let Some(place) = &place {
        details.insert("path".into(), JsonValue::String(place.clone()));
    }
    let zh = match &place {
        Some(place) => format!("無法保存 {place} 的視窗存取紀錄，未啟動代理。"),
        None => "無法保存視窗存取紀錄，未啟動代理。".into(),
    };
    let message = match &place {
        Some(place) => format!(
            "the record of the window access entries in {place} could not be kept; no agent was started. / {zh}"
        ),
        None => format!(
            "the record of the window access entries could not be kept; no agent was started. / {zh}"
        ),
    };
    details.insert("message_zh_tw".into(), JsonValue::String(zh));
    WeftonError {
        code: ErrorCode::Forbidden,
        message,
        details,
    }
}

/// Folder of the ledger under the data folder (owner and SYSTEM only).
pub const LEDGER_DIR: &str = "window-acl";
const LEDGER_LOCK: &str = "ledger.lock";
const LEDGER_FORMAT: &str = "win-window-ledger/1";
const RECORD_SUFFIX: &str = ".json";
const MAX_RECORD_BYTES: u64 = 64 * 1024;
#[cfg(not(test))]
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(15);
#[cfg(test)]
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// What a reconcile did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowReconcile {
    /// Holds whose owner still runs.
    pub kept: usize,
    /// Holds of ended owners that were settled.
    pub settled: usize,
    /// Window entries removed while settling.
    pub entries_removed: u32,
}

/// One launch's hold on the window entries of its install.
#[derive(Debug)]
pub struct WindowHold {
    dir: PathBuf,
    name: String,
    environment: String,
    released: bool,
}

struct Record {
    name: String,
    pid: u32,
    creation: u64,
    environment: String,
    station: String,
}

struct LedgerLock {
    _station: wefton_process::win_process::StationLock,
    _file: std::fs::File,
}

fn lock(dir: &Path) -> Result<LedgerLock, WeftonError> {
    lock_until(dir, std::time::Instant::now() + LOCK_WAIT)
}
fn lock_until(dir: &Path, end: std::time::Instant) -> Result<LedgerLock, WeftonError> {
    use std::os::windows::fs::OpenOptionsExt;
    let start = std::time::Instant::now();
    let station = wefton_process::win_process::lock_session_station(
        LOCK_WAIT.min(end.saturating_duration_since(start)),
    )?;
    // A data folder can also be open from another session. Serialize its files separately.
    loop {
        if std::time::Instant::now() >= end {
            return Err(crate::win_mxc_plan::launch_deadline("window_ledger"));
        }
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(dir.join(LEDGER_LOCK))
        {
            Ok(file) => {
                return Ok(LedgerLock {
                    _station: station,
                    _file: file,
                });
            }
            Err(_) if start.elapsed() < LOCK_WAIT => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(_) => return Err(refused("window_ledger_busy", Some(dir))),
        }
    }
}

fn ledger_dir(data_root: &Path) -> Result<PathBuf, WeftonError> {
    if !data_root.is_dir() {
        return Err(refused("window_ledger_unavailable", Some(data_root)));
    }
    let dir = data_root.join(LEDGER_DIR);
    if native::create_owner_only_dir(&dir)? {
        native::flush_dir(data_root)?;
    }
    native::verify_owner_only_dir(&dir).map_err(|reason| refused(reason, Some(&dir)))?;
    Ok(dir)
}

fn record_name_valid(name: &str) -> bool {
    name.strip_suffix(RECORD_SUFFIX).is_some_and(|stem| {
        let parts: Vec<&str> = stem.split('-').collect();
        parts.len() == 3
            && parts.iter().all(|part| {
                !part.is_empty() && part.len() <= 20 && part.bytes().all(|b| b.is_ascii_digit())
            })
    })
}

fn environment_valid(sid: &str) -> bool {
    sid.starts_with("S-1-5-21-")
        && sid.len() <= 184
        && sid
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'-' || b == b'S')
}

fn parse_record(name: &str, bytes: &[u8]) -> Option<Record> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    if value.get("format")?.as_str()? != LEDGER_FORMAT {
        return None;
    }
    let environment = value.get("environment")?.as_str()?.to_owned();
    if !environment_valid(&environment) {
        return None;
    }
    let station = value.get("station")?.as_str()?.to_owned();
    if station.is_empty() || station.len() > 256 {
        return None;
    }
    Some(Record {
        name: name.to_owned(),
        pid: u32::try_from(value.get("pid")?.as_u64()?).ok()?,
        creation: value.get("creation")?.as_str()?.parse().ok()?,
        environment,
        station,
    })
}

/// Every record in the ledger. A file that is not a valid record refuses (fail closed).
fn read_records(dir: &Path) -> Result<Vec<Record>, WeftonError> {
    let entries =
        std::fs::read_dir(dir).map_err(|_| refused("window_ledger_unavailable", Some(dir)))?;
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| refused("window_ledger_unavailable", Some(dir)))?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == LEDGER_LOCK {
            continue;
        }
        let damaged = || refused("window_ledger_damaged", Some(&path));
        if !record_name_valid(&name) {
            return Err(damaged());
        }
        let meta = std::fs::symlink_metadata(&path).map_err(|_| damaged())?;
        if !meta.is_file() || meta.len() > MAX_RECORD_BYTES {
            return Err(damaged());
        }
        let bytes = std::fs::read(&path).map_err(|_| damaged())?;
        out.push(parse_record(&name, &bytes).ok_or_else(damaged)?);
    }
    Ok(out)
}

fn live(record: &Record) -> bool {
    native::owner_alive(record.pid, record.creation) != Some(false)
}

/// Removes every entry naming `environment` from this session's window objects.
fn revoke(environment: &str) -> Result<u32, WeftonError> {
    wefton_process::win_process::revoke_window_objects(environment)
}

/// Settles the records of ended owners. Their entries are removed when no live hold of the same
/// install remains in this logon session; a record from another session is only dropped.
fn reconcile_locked(dir: &Path, station: &str) -> Result<WindowReconcile, WeftonError> {
    let mut report = WindowReconcile::default();
    let records = read_records(dir)?;
    let mut ended: Vec<&Record> = Vec::new();
    for record in &records {
        if live(record) {
            report.kept += 1;
        } else {
            ended.push(record);
        }
    }
    for record in ended {
        let path = dir.join(&record.name);
        if record.station.eq_ignore_ascii_case(station) {
            let held = records.iter().any(|other| {
                other.name != record.name
                    && other.environment.eq_ignore_ascii_case(&record.environment)
                    && other.station.eq_ignore_ascii_case(station)
                    && live(other)
            });
            if !held {
                report.entries_removed += revoke(&record.environment)?;
            }
        }
        std::fs::remove_file(&path)
            .map_err(|_| refused("window_ledger_unavailable", Some(&path)))?;
        report.settled += 1;
    }
    native::flush_dir(dir)?;
    Ok(report)
}

/// Settles holds whose owner process ended without releasing them. Nothing to do without a
/// ledger folder; a damaged record refuses, naming the file.
pub fn reconcile(data_root: &Path) -> Result<WindowReconcile, WeftonError> {
    if std::fs::symlink_metadata(data_root.join(LEDGER_DIR)).is_err() {
        return Ok(WindowReconcile::default());
    }
    let dir = ledger_dir(data_root)?;
    let station = wefton_process::win_process::session_station_name()?;
    let _lock = lock(&dir)?;
    reconcile_locked(&dir, &station)
}

/// Live holds of the ledger, for `doctor`: (record file, environment SID). Changes nothing.
pub fn holds(data_root: &Path) -> Result<Vec<(PathBuf, String, bool)>, WeftonError> {
    let dir = data_root.join(LEDGER_DIR);
    if std::fs::symlink_metadata(&dir).is_err() {
        return Ok(Vec::new());
    }
    Ok(read_records(&dir)?
        .into_iter()
        .map(|record| {
            let alive = live(&record);
            (dir.join(&record.name), record.environment, alive)
        })
        .collect())
}

impl WindowHold {
    /// Records, durably, that this process is about to hold install `environment`'s window
    /// entries. Settles ended holds first.
    pub fn acquire(data_root: &Path, environment: &str) -> Result<Self, WeftonError> {
        Self::acquire_until(
            data_root,
            environment,
            std::time::Instant::now() + LOCK_WAIT,
        )
    }
    pub(crate) fn acquire_until(
        data_root: &Path,
        environment: &str,
        end: std::time::Instant,
    ) -> Result<Self, WeftonError> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if !environment_valid(environment) {
            return Err(refused("window_ledger_unavailable", Some(data_root)));
        }
        let dir = ledger_dir(data_root)?;
        let station = wefton_process::win_process::session_station_name()?;
        let _lock = lock_until(&dir, end)?;
        reconcile_locked(&dir, &station)?;
        let (pid, creation) = native::current_owner()
            .ok_or_else(|| refused("window_ledger_owner_unknown", Some(data_root)))?;
        let name = format!(
            "{pid}-{creation}-{}{RECORD_SUFFIX}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let path = dir.join(&name);
        let text = serde_json::json!({
            "format": LEDGER_FORMAT,
            "pid": pid,
            "creation": creation.to_string(),
            "environment": environment,
            "station": station,
        })
        .to_string();
        let fail = || refused("window_ledger_unavailable", Some(&path));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|_| fail())?;
        file.write_all(text.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|_| fail())?;
        drop(file);
        native::flush_dir(&dir)?;
        Ok(Self {
            dir,
            name,
            environment: environment.to_owned(),
            released: false,
        })
    }

    /// The record of this hold.
    pub fn record_path(&self) -> PathBuf {
        self.dir.join(&self.name)
    }

    /// Ends the hold once its job is confirmed empty: removes its record, and the install's
    /// window entries when no other live hold remains. A failure keeps the hold (and its record),
    /// so the caller can retry, and `reconcile` settles it once this process has ended.
    pub fn try_release(&mut self) -> Result<u32, WeftonError> {
        if self.released {
            return Ok(0);
        }
        native::verify_owner_only_dir(&self.dir)
            .map_err(|reason| refused(reason, Some(&self.dir)))?;
        let station = wefton_process::win_process::session_station_name()?;
        let _lock = lock(&self.dir)?;
        let records = read_records(&self.dir)?;
        let path = self.record_path();
        if !records.iter().any(|record| record.name == self.name) {
            return Err(refused("window_ledger_damaged", Some(&path)));
        }
        let held = records.iter().any(|other| {
            other.name != self.name
                && other.environment.eq_ignore_ascii_case(&self.environment)
                && other.station.eq_ignore_ascii_case(&station)
                && live(other)
        });
        let removed = if held { 0 } else { revoke(&self.environment)? };
        std::fs::remove_file(&path)
            .map_err(|_| refused("window_ledger_unavailable", Some(&path)))?;
        native::flush_dir(&self.dir)?;
        self.released = true;
        Ok(removed)
    }

    /// Keeps the record for `reconcile`: for a launch whose job could not be confirmed empty,
    /// whose agents may still need the entries.
    pub fn keep_for_reconcile(mut self) {
        self.released = true;
    }
}

impl wefton_process::win_process::WindowEntryLedger for WindowHold {
    fn record(&self, environment_sid: &str) -> Result<(), WeftonError> {
        if self.released
            || !environment_sid.eq_ignore_ascii_case(&self.environment)
            || !self.record_path().is_file()
        {
            return Err(refused("window_ledger_unavailable", Some(&self.dir)));
        }
        Ok(())
    }
}

impl Drop for WindowHold {
    fn drop(&mut self) {
        let _ = self.try_release();
    }
}

#[cfg(test)]
#[test]
fn two_installs_in_the_same_session_take_turns() {
    let root = std::env::temp_dir().join(format!("station-lock-{}", std::process::id()));
    let first = root.join("a");
    let second = root.join("b");
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();
    for (a, b) in [(&first, &second), (&second, &first)] {
        let held = lock(a).unwrap();
        std::thread::scope(|scope| {
            let (send, recv) = std::sync::mpsc::channel();
            let task = scope.spawn(move || {
                assert!(
                    wefton_process::win_process::lock_session_station(std::time::Duration::ZERO)
                        .is_err()
                );
                send.send(()).unwrap();
                let _guard = lock(b).unwrap();
            });
            recv.recv().unwrap();
            drop(held);
            task.join().unwrap();
        });
    }
    for dir in [first, second] {
        std::fs::remove_file(dir.join(LEDGER_LOCK)).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
    std::fs::remove_dir(root).unwrap();
}
