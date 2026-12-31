//! Per-project work shared by the host service and the processes that run turns.
//! Slot bytes describe live work only while the kernel holds the slot lock.
//! A killed process gives back its slots without a write or a recovery sweep.
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::{File, TryLockError};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::time::{Duration, Instant, UNIX_EPOCH};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::retention_dir::RetentionDir;
use wefton_state_ports::host_work::{OpenWork, WorkDrain, WorkGuard, WorkKind};

use super::FileStore;

const SLOTS: usize = 128;
const MAX_ID_BYTES: usize = 128;
const MAX_RECORD_BYTES: u64 = 1024;
const INDEX_WAIT: Duration = Duration::from_millis(100);

type Result<T> = std::result::Result<T, WeftonError>;
type Identity = (u64, u64);

thread_local! {
    // Synchronous settlement, cleanup and audit delivery can extend admitted
    // work on the same thread. A recursive turn must still pass admission.
    static OWNED: RefCell<BTreeMap<Identity, usize>> = const { RefCell::new(BTreeMap::new()) };
}

fn refusal(code: ErrorCode, reason: &str, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

fn registry_io(error: io::Error) -> WeftonError {
    refusal(
        ErrorCode::IoError,
        "host_work_registry_unavailable",
        &format!(
            "Cannot access the host work register ({error}) / 無法存取主機工作登記簿（{error}）"
        ),
    )
}

fn stopping() -> WeftonError {
    refusal(
        ErrorCode::Conflict,
        "host_work_admission_closed",
        "The host is stopping and cannot accept new work / 主機正在停止，無法接受新工作",
    )
}

fn capacity() -> WeftonError {
    refusal(
        ErrorCode::Conflict,
        "host_work_capacity",
        "The host work register is full / 主機工作登記簿已滿",
    )
}

fn directory(store: &FileStore) -> Result<Option<RetentionDir>> {
    let Some(project) = &store.wake_project else {
        return Ok(None);
    };
    let dir = &store._options.dir;
    let locks = match store.must_exist_pin() {
        Some(pin) => {
            let root = pin.retention_dir()?;
            root.dir(&format!("projects/{project}/locks"))
        }
        None => RetentionDir::open(dir).and_then(|project| project.dir("locks")),
    }
    .map_err(registry_io)?;
    super::project_locks::check_directory(locks.file(), &dir.join("locks"))?;
    let register = locks.mkdir("open-work").map_err(registry_io)?;
    if register.file().metadata().map_err(registry_io)?.mode() & 0o5777 != 0o700 {
        return Err(registry_io(io::ErrorKind::PermissionDenied.into()));
    }
    Ok(Some(register))
}

fn lock_index(register: &RetentionDir, wait: Duration) -> Result<File> {
    let file = register.lock_file("index").map_err(registry_io)?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::Error(error)) => return Err(registry_io(error)),
            Err(TryLockError::WouldBlock) => {
                let remaining = wait.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    return Err(registry_io(io::ErrorKind::TimedOut.into()));
                }
                std::thread::sleep(remaining.min(Duration::from_millis(2)));
            }
        }
    }
}

struct Slot {
    _file: File,
    register: Identity,
}

impl WorkGuard for Slot {}

impl Drop for Slot {
    fn drop(&mut self) {
        OWNED.with(|owned| {
            let mut owned = owned.borrow_mut();
            let depth = owned.get_mut(&self.register).expect("work guard owner");
            *depth -= 1;
            if *depth == 0 {
                owned.remove(&self.register);
            }
        });
    }
}

pub(super) fn begin(
    store: &FileStore,
    kind: WorkKind,
    id: &str,
) -> Result<Option<Box<dyn WorkGuard>>> {
    let Some(register) = directory(store)? else {
        return Ok(None);
    };
    let meta = register.file().metadata().map_err(registry_io)?;
    let identity = (meta.dev(), meta.ino());
    let continuation =
        kind != WorkKind::Turn && OWNED.with(|owned| owned.borrow().contains_key(&identity));
    let wait = if wefton_state_ports::store::lock_wait_disabled() {
        Duration::ZERO
    } else {
        wefton_state_ports::store::record_retry_timeout(store._options.lock_timeout)
    };
    match enter(&register, identity, kind, id, wait) {
        // An admitted operation still owns its original slot. Register
        // exhaustion or a metadata write error must not prevent its writes.
        Err(_) if continuation => Ok(None),
        outcome => outcome.map(Some),
    }
}

fn enter(
    register: &RetentionDir,
    identity: Identity,
    kind: WorkKind,
    id: &str,
    wait: Duration,
) -> Result<Box<dyn WorkGuard>> {
    let held = wefton_foundation::redact::held_value_registry();
    let id = wefton_foundation::redact::scrub_secrets(id, &held);
    let id = id.escape_debug().take(MAX_ID_BYTES).collect::<String>();
    let id = id[..id.floor_char_boundary(MAX_ID_BYTES)].to_string();
    let _index = lock_index(register, wait)?;
    let _gate = if kind == WorkKind::Turn {
        let gate = register.lock_file("admission").map_err(registry_io)?;
        gate.try_lock_shared().map_err(|error| match error {
            TryLockError::WouldBlock => stopping(),
            TryLockError::Error(error) => registry_io(error),
        })?;
        Some(gate)
    } else {
        None
    };
    let since_unix_ms = UNIX_EPOCH.elapsed().unwrap_or_default().as_millis() as u64;
    let record = OpenWork {
        kind,
        id,
        since_unix_ms,
    };
    for index in 0..SLOTS {
        let mut file = register
            .lock_file(&index.to_string())
            .map_err(registry_io)?;
        match file.try_lock() {
            Ok(()) => {
                file.set_len(0).map_err(registry_io)?;
                let bytes =
                    serde_json::to_vec(&record).map_err(|error| registry_io(error.into()))?;
                file.write_all(&bytes).map_err(registry_io)?;
                OWNED.with(|owned| *owned.borrow_mut().entry(identity).or_default() += 1);
                return Ok(Box::new(Slot {
                    _file: file,
                    register: identity,
                }));
            }
            Err(TryLockError::WouldBlock) => continue,
            Err(TryLockError::Error(error)) => return Err(registry_io(error)),
        }
    }
    Err(capacity())
}

struct Drain {
    register: RetentionDir,
    _gate: File,
}

impl WorkDrain for Drain {
    fn pending(&self) -> Result<Vec<OpenWork>> {
        let _index = lock_index(&self.register, INDEX_WAIT)?;
        pending_under_index(&self.register)
    }
}

fn pending_under_index(register: &RetentionDir) -> Result<Vec<OpenWork>> {
    let mut pending = Vec::new();
    for index in 0..SLOTS {
        let file = match register.regular(&index.to_string()) {
            Ok(file) => file,
            // Slots are created in order and are reused in place.
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(registry_io(error)),
        };
        match file.try_lock_shared() {
            Ok(()) => continue,
            Err(TryLockError::WouldBlock) => {
                let mut bytes = Vec::new();
                file.take(MAX_RECORD_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .map_err(registry_io)?;
                if bytes.len() as u64 > MAX_RECORD_BYTES {
                    return Err(registry_io(io::ErrorKind::InvalidData.into()));
                }
                pending.push(
                    serde_json::from_slice(&bytes).map_err(|error| registry_io(error.into()))?,
                );
            }
            Err(TryLockError::Error(error)) => return Err(registry_io(error)),
        }
    }
    Ok(pending)
}

pub(super) fn close_admission(
    store: &FileStore,
    only_if_idle: bool,
) -> Result<Option<Box<dyn WorkDrain>>> {
    let Some(register) = directory(store)? else {
        return Ok(None);
    };
    let _index = lock_index(&register, INDEX_WAIT)?;
    if only_if_idle && !pending_under_index(&register)?.is_empty() {
        return Ok(None);
    }
    let gate = register.lock_file("admission").map_err(registry_io)?;
    gate.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => stopping(),
        TryLockError::Error(error) => registry_io(error),
    })?;
    Ok(Some(Box::new(Drain {
        register,
        _gate: gate,
    })))
}
