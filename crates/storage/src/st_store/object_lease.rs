use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use wefton_execution_ports::clock::ClockPort;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;
use wefton_state_ports::store::object_lease::{
    ObjectLeaseConfig, ObjectLeaseGuard as GuardPort, ObjectLeasePort, ObjectLiveness,
    OwnerIdentityProbe, OwnerLiveness, live_reason_heartbeat_unexpired, live_reason_lock_held,
    live_reason_owner_alive, unknown_reason_invalid_object_id, unknown_reason_lease_corrupt,
    unknown_reason_lease_lock_unreadable, unknown_reason_lease_unreadable,
    unknown_reason_no_lease_record, unknown_reason_owner_unconfirmed,
};

const RECORD_VERSION: u64 = 1;

const MAX_OBJECT_ID_LEN: usize = 200;

#[derive(Clone)]
pub struct ObjectLeaseService {
    dir: PathBuf,
    ttl: Duration,
    lock_timeout: Duration,
    clock: Arc<dyn ClockPort>,
    probe: Arc<dyn OwnerIdentityProbe>,
    pin: Option<crate::st_must_exist::DataDirPin>,
}

impl std::fmt::Debug for ObjectLeaseService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObjectLeaseService")
            .field("dir", &self.dir)
            .field("ttl", &self.ttl)
            .field("lock_timeout", &self.lock_timeout)
            .finish()
    }
}

pub fn open_object_lease_service(
    dir: PathBuf,
    config: ObjectLeaseConfig,
    clock: Arc<dyn ClockPort>,
    probe: Arc<dyn OwnerIdentityProbe>,
) -> ObjectLeaseService {
    ObjectLeaseService {
        dir,
        ttl: config.ttl,
        lock_timeout: config.lock_timeout,
        clock,
        probe,
        pin: None,
    }
}

impl ObjectLeaseService {
    /// Serves the leases below the pinned data root: the pin is checked
    /// before any lease folder is made, and a gone or replaced root is an
    /// error that is never rebuilt. Without a pin each write pins the
    /// leases folder's parent on the spot, which still never remakes a
    /// missing root but cannot tell a replacement.
    pub fn with_pin(mut self, pin: &crate::st_must_exist::DataDirPin) -> Self {
        self.pin = Some(pin.clone());
        self
    }
}

pub struct ObjectLeaseGuard {
    lock: crate::st_store::LockHandle,
    record: PathBuf,
    nonce: String,
    clock: Arc<dyn ClockPort>,
    pin: Option<crate::st_must_exist::DataDirPin>,
}

impl std::fmt::Debug for ObjectLeaseGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObjectLeaseGuard")
            .field("record", &self.record)
            .finish()
    }
}

fn lease_error(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    wefton_error(
        code,
        message,
        &std::collections::BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
        &held_value_registry(),
    )
}

fn object_id_file_name(object_id: &str) -> Result<&str, WeftonError> {
    let bytes = object_id.as_bytes();
    let valid = !bytes.is_empty()
        && bytes.len() <= MAX_OBJECT_ID_LEN
        && object_id != "."
        && object_id != ".."
        && bytes.iter().all(|byte| {
            matches!(
                byte,
                b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'-' | b'_' | b'.'
            )
        });
    if valid {
        Ok(object_id)
    } else {
        Err(lease_error(
            ErrorCode::InvalidInput,
            "object id is not a safe file name",
            "invalid_object_id",
        ))
    }
}

fn remove_own_temp(temp: &Path) {
    let _ = std::fs::remove_file(temp);
}

fn record_path(dir: &Path, object_id: &str) -> PathBuf {
    dir.join(format!("{object_id}.lease"))
}

fn lock_path(dir: &Path, object_id: &str) -> PathBuf {
    dir.join(format!("{object_id}.lease.lock"))
}

struct LeaseRecord {
    pid: u32,
    started_at: Option<SystemTime>,
    heartbeat: SystemTime,
    ttl: Duration,
    nonce: String,
    released_at: Option<SystemTime>,
}

fn millis_since_epoch(time: SystemTime) -> Option<u64> {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .map(|span| span.as_millis().min(u128::from(u64::MAX)) as u64)
}

fn system_time_from_millis(millis: u64) -> Option<SystemTime> {
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(millis))
}

fn record_to_json(record: &LeaseRecord) -> Vec<u8> {
    let started_at = record
        .started_at
        .and_then(millis_since_epoch)
        .map_or(serde_json::Value::Null, |millis| {
            serde_json::Value::Number(millis.into())
        });
    let heartbeat_ms = millis_since_epoch(record.heartbeat).unwrap_or(0);
    let released_at = record
        .released_at
        .and_then(millis_since_epoch)
        .map_or(serde_json::Value::Null, |millis| {
            serde_json::Value::Number(millis.into())
        });
    let object = serde_json::json!({
        "version": RECORD_VERSION,
        "pid": record.pid,
        "process_started_at_ms": started_at,
        "heartbeat_ms": heartbeat_ms,
        "ttl_ms": record.ttl.as_millis().min(u128::from(u64::MAX)) as u64,
        "nonce": record.nonce.clone(),
        "released_at_ms": released_at,
    });
    serde_json::to_vec(&object).unwrap_or_default()
}

fn record_from_json(bytes: &[u8]) -> Option<LeaseRecord> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let object = value.as_object()?;
    if object.get("version")?.as_u64()? != RECORD_VERSION {
        return None;
    }
    let pid = object
        .get("pid")?
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok())?;
    let started_at = match object.get("process_started_at_ms")? {
        serde_json::Value::Null => None,
        serde_json::Value::Number(millis) => system_time_from_millis(millis.as_u64()?),
        _ => return None,
    };
    let heartbeat = system_time_from_millis(object.get("heartbeat_ms")?.as_u64()?)?;
    let ttl = Duration::from_millis(object.get("ttl_ms")?.as_u64()?);
    let nonce = object.get("nonce")?.as_str()?.to_string();
    if nonce.is_empty() {
        return None;
    }
    let released_at = match object.get("released_at_ms") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Number(millis)) => Some(system_time_from_millis(millis.as_u64()?)?),
        Some(_) => return None,
    };
    Some(LeaseRecord {
        pid,
        started_at,
        heartbeat,
        ttl,
        nonce,
        released_at,
    })
}

static TEMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

const REPLACE_MAX_ATTEMPTS: u32 = 10;

const REPLACE_BACKOFF_STEP: Duration = Duration::from_millis(10);

#[cfg(test)]
thread_local! {
    static FAIL_ONCE: std::cell::Cell<bool> = const {std::cell::Cell::new(false)};
    static REPLACE_FAILURE_FOR_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static SYNC_DIR_FAILURE_FOR_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn sync_lease_parent(parent: &Path) -> Result<(), WeftonError> {
    #[cfg(any(test, unix, windows))]
    let failed = || {
        lease_error(
            ErrorCode::IoError,
            "lease record write failed",
            "lease_unreadable",
        )
    };
    #[cfg(test)]
    if SYNC_DIR_FAILURE_FOR_TEST.with(|flag| flag.get()) {
        return Err(failed());
    }
    #[cfg(unix)]
    std::fs::File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(|_| failed())?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let mut options = std::fs::OpenOptions::new();
        options.write(true);
        options.custom_flags(windows::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS.0);
        options
            .open(parent)
            .and_then(|dir| dir.sync_all())
            .map_err(|_| failed())?;
    }
    #[cfg(not(any(unix, windows)))]
    let _ = parent;
    Ok(())
}

fn rename_replace(temp: &Path, record_file: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if REPLACE_FAILURE_FOR_TEST.with(|flag| flag.get()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "injected lease replace failure",
        ));
    }
    std::fs::rename(temp, record_file)
}

fn owner_only_options() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

fn write_record_atomic(
    record_file: &Path,
    bytes: &[u8],
    pin: Option<&crate::st_must_exist::DataDirPin>,
) -> Result<(), WeftonError> {
    let parent = record_file.parent().ok_or_else(|| {
        lease_error(
            ErrorCode::IoError,
            "lease record has no parent directory",
            "lease_unreadable",
        )
    })?;
    let map = |error: WeftonError| {
        if error.code == ErrorCode::NotFound {
            error
        } else {
            lease_error(
                ErrorCode::IoError,
                "lease directory unavailable",
                "lease_unreadable",
            )
        }
    };
    // Object ids are flat file names, so the record's parent is the leases
    // folder and its parent is the data root, which must already exist and
    // is never remade here.
    match pin {
        Some(pin) => pin.create_below(parent).map_err(map)?,
        None => {
            let root = parent.parent().unwrap_or(parent);
            let fresh = crate::st_must_exist::pin_data_dir(root).map_err(map)?;
            fresh.create_below(parent).map_err(map)?;
        }
    }
    let id = TEMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = record_file
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut temp: Option<PathBuf> = None;
    let mut retried_write = false;
    for _ in 0..8 {
        let attempt = TEMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let candidate = parent.join(format!(".{file_name}.tmp.{pid}.{id}.{attempt}"));
        match owner_only_options().open(&candidate) {
            Ok(mut file) => {
                use std::io::Write as _;
                let write = file.write_all(bytes).and_then(|()| file.sync_all());
                #[cfg(test)]
                let write = if FAIL_ONCE.with(|flag| flag.replace(false)) {
                    Err(std::io::Error::other("transient sync error"))
                } else {
                    write
                };
                drop(file);
                if write.is_err() {
                    remove_own_temp(&candidate);
                    // No rename has taken place. Retry once with a new private
                    // temp file while the lease writer still owns the lock.
                    if !retried_write {
                        retried_write = true;
                        continue;
                    }
                    return Err(lease_error(
                        ErrorCode::IoError,
                        "lease record write failed",
                        "lease_unreadable",
                    ));
                }
                temp = Some(candidate);
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => {
                return Err(lease_error(
                    ErrorCode::IoError,
                    "lease temp file unavailable",
                    "lease_unreadable",
                ));
            }
        }
    }
    let temp = temp.ok_or_else(|| {
        lease_error(
            ErrorCode::IoError,
            "lease temp file unavailable",
            "lease_unreadable",
        )
    })?;
    let mut attempt = 0_u32;
    loop {
        match rename_replace(&temp, record_file) {
            Ok(()) => {
                // The rename is only durable once the parent directory is
                // synced; without this a power loss can roll the record back
                // to the previous nonce/heartbeat or drop a release.
                sync_lease_parent(parent)?;
                return Ok(());
            }
            Err(_) if attempt < REPLACE_MAX_ATTEMPTS => {
                attempt += 1;
                std::thread::sleep(REPLACE_BACKOFF_STEP * attempt);
            }
            Err(_) => {
                remove_own_temp(&temp);
                return Err(lease_error(
                    ErrorCode::IoError,
                    "lease record replace failed",
                    "lease_unreadable",
                ));
            }
        }
    }
}

pub fn open_lease_record_reader(record_file: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_SHARE_READ: u32 = 0x0000_0001;
        const FILE_SHARE_WRITE: u32 = 0x0000_0002;
        const FILE_SHARE_DELETE: u32 = 0x0000_0004;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .open(record_file)
    }
    #[cfg(not(windows))]
    {
        std::fs::File::open(record_file)
    }
}

fn read_record(record_file: &Path) -> Result<LeaseRecord, &'static str> {
    let mut bytes = Vec::new();
    open_lease_record_reader(record_file)
        .and_then(|mut file| {
            use std::io::Read as _;
            file.read_to_end(&mut bytes)
        })
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => unknown_reason_no_lease_record(),
            std::io::ErrorKind::PermissionDenied => unknown_reason_lease_unreadable(),
            _ => unknown_reason_lease_unreadable(),
        })?;
    record_from_json(&bytes).ok_or(unknown_reason_lease_corrupt())
}

fn fresh_nonce() -> String {
    let mut random = [0_u8; 32];
    if getrandom::fill(&mut random).is_err() {
        let first = TEMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let second = TEMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return format!("unavailable-{}-{first}-{second}", std::process::id());
    }
    random.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn lock_held_by_probe(file: &std::fs::File) -> bool {
    use std::fs::TryLockError;
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(TryLockError::WouldBlock) => true,
        Err(TryLockError::Error(_)) => true,
    }
}

fn heartbeat_live(record: &LeaseRecord, now: SystemTime) -> bool {
    now.duration_since(record.heartbeat)
        .unwrap_or(Duration::ZERO)
        < record.ttl
}

fn unknown(reason: &str) -> ObjectLiveness {
    ObjectLiveness::Unknown {
        reason: reason.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StaleLeaseRetire {
    Removed,
    Skipped { reason: String },
}

impl ObjectLeaseService {
    /// Makes the leases folder below its data root, which must already
    /// exist and is never remade here. A gone root passes through as
    /// `data_dir_gone` so the runner ends itself; anything else keeps the
    /// established `lease_unreadable` reason.
    fn ensure_lease_dir(&self) -> Result<(), WeftonError> {
        let map = |error: WeftonError| {
            if error.code == ErrorCode::NotFound {
                error
            } else {
                lease_error(
                    ErrorCode::IoError,
                    "lease directory unavailable",
                    "lease_unreadable",
                )
            }
        };
        match &self.pin {
            Some(pin) => pin.create_below(&self.dir).map_err(map),
            None => {
                let root = self.dir.parent().ok_or_else(|| {
                    lease_error(
                        ErrorCode::IoError,
                        "lease directory unavailable",
                        "lease_unreadable",
                    )
                })?;
                let fresh = crate::st_must_exist::pin_data_dir(root).map_err(map)?;
                fresh.create_below(&self.dir).map_err(map)
            }
        }
    }

    fn take_locked(
        &self,
        object_id: &str,
        now: SystemTime,
    ) -> Result<ObjectLeaseGuard, WeftonError> {
        use wefton_state_ports::store::AdvisoryLock as _;
        use wefton_state_ports::store::LockOptions;
        let name = object_id_file_name(object_id)?;
        self.ensure_lease_dir()?;
        let record_file = record_path(&self.dir, name);
        let lease_lock = lock_path(&self.dir, name);
        let held = crate::st_store::acquire_file_lock(
            &lease_lock,
            &LockOptions {
                timeout: self.lock_timeout,
                stale_after: self.lock_timeout,
            },
        )?;
        let fresh = self.fresh_record(now);
        let guard = ObjectLeaseGuard {
            lock: held.inner,
            record: record_file.clone(),
            nonce: fresh.nonce.clone(),
            clock: self.clock.clone(),
            pin: self.pin.clone(),
        };
        match read_record(&record_file) {
            Err(reason) if reason == unknown_reason_no_lease_record() => {
                write_record_atomic(&record_file, &record_to_json(&fresh), self.pin.as_ref())?;
                Ok(guard)
            }
            Err(reason) => {
                let _ = Box::new(guard.lock_into()).release();
                Err(lease_error(
                    ErrorCode::IoError,
                    "lease state unknown, take refused",
                    reason,
                ))
            }
            Ok(existing) => {
                if existing.released_at.is_some() {
                    write_record_atomic(&record_file, &record_to_json(&fresh), self.pin.as_ref())?;
                    return Ok(guard);
                }
                if heartbeat_live(&existing, now) {
                    let _ = Box::new(guard.lock_into()).release();
                    return Err(lease_error(
                        ErrorCode::Conflict,
                        "another writer holds a live lease",
                        "lease_live",
                    ));
                }
                match self.probe.probe(existing.pid, existing.started_at) {
                    OwnerLiveness::Alive => {
                        let _ = Box::new(guard.lock_into()).release();
                        Err(lease_error(
                            ErrorCode::Conflict,
                            "another writer holds a live lease",
                            "lease_live",
                        ))
                    }

                    OwnerLiveness::Dead | OwnerLiveness::Mismatch => {
                        write_record_atomic(
                            &record_file,
                            &record_to_json(&fresh),
                            self.pin.as_ref(),
                        )?;
                        Ok(guard)
                    }
                    OwnerLiveness::Unconfirmed => {
                        let _ = Box::new(guard.lock_into()).release();
                        Err(lease_error(
                            ErrorCode::IoError,
                            "lease owner unconfirmed, take refused",
                            unknown_reason_owner_unconfirmed(),
                        ))
                    }
                }
            }
        }
    }

    pub fn retire_stale_lease_record(
        &self,
        object_id: &str,
    ) -> Result<StaleLeaseRetire, WeftonError> {
        use wefton_state_ports::store::LockOptions;
        let name = match object_id_file_name(object_id) {
            Ok(name) => name,
            Err(_) => {
                return Ok(StaleLeaseRetire::Skipped {
                    reason: unknown_reason_invalid_object_id().to_string(),
                });
            }
        };
        if self.ensure_lease_dir().is_err() {
            return Ok(StaleLeaseRetire::Skipped {
                reason: unknown_reason_lease_unreadable().to_string(),
            });
        }
        let record_file = record_path(&self.dir, name);
        let lease_lock = lock_path(&self.dir, name);
        let held = match crate::st_store::acquire_file_lock(
            &lease_lock,
            &LockOptions {
                timeout: Duration::ZERO,
                stale_after: self.lock_timeout,
            },
        ) {
            Ok(held) => held,
            Err(error) => {
                let reason = match error.details.get("reason") {
                    Some(wefton_foundation::core_error::JsonValue::String(reason))
                        if reason == "lock_timeout" =>
                    {
                        live_reason_lock_held().to_string()
                    }
                    _ => unknown_reason_lease_lock_unreadable().to_string(),
                };
                return Ok(StaleLeaseRetire::Skipped { reason });
            }
        };
        let now = self.clock.now();
        let record = match read_record(&record_file) {
            Ok(record) => record,
            Err(reason) => {
                return Ok(StaleLeaseRetire::Skipped {
                    reason: reason.to_string(),
                });
            }
        };
        if record.released_at.is_none() {
            if heartbeat_live(&record, now) {
                return Ok(StaleLeaseRetire::Skipped {
                    reason: live_reason_heartbeat_unexpired().to_string(),
                });
            }
            match self.probe.probe(record.pid, record.started_at) {
                OwnerLiveness::Alive => {
                    return Ok(StaleLeaseRetire::Skipped {
                        reason: live_reason_owner_alive().to_string(),
                    });
                }
                OwnerLiveness::Dead | OwnerLiveness::Mismatch => {}
                OwnerLiveness::Unconfirmed => {
                    return Ok(StaleLeaseRetire::Skipped {
                        reason: unknown_reason_owner_unconfirmed().to_string(),
                    });
                }
            }
        }
        match std::fs::remove_file(&record_file) {
            Ok(()) => {
                drop(held);
                Ok(StaleLeaseRetire::Removed)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(StaleLeaseRetire::Skipped {
                    reason: unknown_reason_no_lease_record().to_string(),
                })
            }
            Err(_) => Err(lease_error(
                ErrorCode::IoError,
                "stale lease record retire failed, record kept",
                "lease_retire_failed",
            )),
        }
    }

    fn fresh_record(&self, now: SystemTime) -> LeaseRecord {
        let (pid, started_at) = self.probe.current();
        LeaseRecord {
            pid,
            started_at,
            heartbeat: now,
            ttl: self.ttl,
            nonce: fresh_nonce(),
            released_at: None,
        }
    }

    fn liveness_locked(&self, object_id: &str, now: SystemTime) -> ObjectLiveness {
        let name = match object_id_file_name(object_id) {
            Ok(name) => name,
            Err(_) => return unknown(unknown_reason_invalid_object_id()),
        };
        let record_file = record_path(&self.dir, name);
        let lease_lock = lock_path(&self.dir, name);
        let lock_state = match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lease_lock)
        {
            Ok(file) => {
                if lock_held_by_probe(&file) {
                    LockProbe::Held
                } else {
                    LockProbe::Free
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => LockProbe::Free,
            Err(_) => LockProbe::Unreadable,
        };
        let record = match read_record(&record_file) {
            Ok(record) => record,
            Err(reason) => {
                return match lock_state {
                    LockProbe::Held => ObjectLiveness::Live {
                        reason: live_reason_lock_held().to_string(),
                    },
                    LockProbe::Unreadable => unknown(unknown_reason_lease_lock_unreadable()),
                    LockProbe::Free => unknown(reason),
                };
            }
        };

        if record.released_at.is_some() {
            return match lock_state {
                LockProbe::Held => ObjectLiveness::Live {
                    reason: live_reason_lock_held().to_string(),
                },
                LockProbe::Unreadable => unknown(unknown_reason_lease_lock_unreadable()),
                LockProbe::Free => ObjectLiveness::Dead,
            };
        }
        if lock_state == LockProbe::Held {
            return ObjectLiveness::Live {
                reason: live_reason_lock_held().to_string(),
            };
        }
        if heartbeat_live(&record, now) {
            return ObjectLiveness::Live {
                reason: live_reason_heartbeat_unexpired().to_string(),
            };
        }
        match self.probe.probe(record.pid, record.started_at) {
            OwnerLiveness::Alive => ObjectLiveness::Live {
                reason: live_reason_owner_alive().to_string(),
            },
            OwnerLiveness::Dead | OwnerLiveness::Mismatch => match lock_state {
                LockProbe::Held => ObjectLiveness::Live {
                    reason: live_reason_lock_held().to_string(),
                },
                LockProbe::Unreadable => unknown(unknown_reason_lease_lock_unreadable()),
                LockProbe::Free => ObjectLiveness::Dead,
            },
            OwnerLiveness::Unconfirmed => unknown(unknown_reason_owner_unconfirmed()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockProbe {
    Held,
    Free,
    Unreadable,
}

impl ObjectLeaseGuard {
    fn lock_into(self) -> crate::st_store::LockHandle {
        self.lock
    }

    pub fn heartbeat(&self) -> Result<(), WeftonError> {
        use wefton_state_ports::store::AdvisoryLock as _;
        self.lock
            .touch()
            .map_err(|_| lease_error(ErrorCode::IoError, "lease lock lost", "lease_lock_lost"))?;
        let existing = read_record(&self.record)
            .map_err(|reason| lease_error(ErrorCode::IoError, "lease record unreadable", reason))?;
        if existing.nonce != self.nonce {
            return Err(lease_error(
                ErrorCode::Conflict,
                "lease belongs to another writer",
                "lease_superseded",
            ));
        }
        let renewed = LeaseRecord {
            pid: existing.pid,
            started_at: existing.started_at,
            heartbeat: self.clock.now(),
            ttl: existing.ttl,
            nonce: self.nonce.clone(),
            released_at: existing.released_at,
        };
        write_record_atomic(&self.record, &record_to_json(&renewed), self.pin.as_ref())
    }

    pub fn release(self) -> Result<(), WeftonError> {
        use wefton_state_ports::store::AdvisoryLock as _;
        let Self {
            lock,
            record,
            nonce,
            clock,
            pin,
        } = self;

        if let Err(error) = lock.touch() {
            let _ = Box::new(lock).release();
            return Err(error);
        }
        let existing = match read_record(&record) {
            Ok(existing) => existing,
            Err(reason) if reason == unknown_reason_no_lease_record() => {
                return Box::new(lock).release();
            }
            Err(reason) => {
                Box::new(lock).release()?;
                return Err(lease_error(
                    ErrorCode::IoError,
                    "lease record unreadable",
                    reason,
                ));
            }
        };
        if existing.nonce != nonce {
            Box::new(lock).release()?;
            return Err(lease_error(
                ErrorCode::Conflict,
                "lease belongs to another writer",
                "lease_superseded",
            ));
        }

        let released = LeaseRecord {
            pid: existing.pid,
            started_at: existing.started_at,
            heartbeat: existing.heartbeat,
            ttl: existing.ttl,
            nonce: existing.nonce.clone(),
            released_at: Some(clock.now()),
        };
        if let Err(error) = write_record_atomic(&record, &record_to_json(&released), pin.as_ref()) {
            let _ = Box::new(lock).release();
            return Err(error);
        }
        Box::new(lock).release()
    }
}

impl GuardPort for ObjectLeaseGuard {
    fn heartbeat(&self) -> Result<(), WeftonError> {
        ObjectLeaseGuard::heartbeat(self)
    }

    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        ObjectLeaseGuard::release(*self)
    }
}

impl ObjectLeasePort for ObjectLeaseService {
    fn take(&self, object_id: &str) -> Result<Box<dyn GuardPort>, WeftonError> {
        self.take_locked(object_id, self.clock.now())
            .map(|guard| Box::new(guard) as Box<dyn GuardPort>)
    }

    fn liveness(&self, object_id: &str) -> ObjectLiveness {
        self.liveness_locked(object_id, self.clock.now())
    }
}

#[cfg(test)]
#[path = "object_lease_tests.rs"]
mod tests;
