use super::*;
use std::path::{Path, PathBuf};

const MAX_LEDGER_BYTES: u64 = 1024 * 1024;

#[cfg(windows)]
pub(super) fn write_recovery(
    dir: &LedgerDir,
    name: &str,
    pid: u32,
    creation: u64,
) -> Result<(), WeftonError> {
    let mut doc: serde_json::Value =
        serde_json::from_slice(&dir.read(name)?).map_err(|_| durability_failed())?;
    doc["recovery_v1"] = serde_json::json!({
        "pid": pid,
        "creation": creation,
        "kill_on_close": true,
        "no_breakaway": true,
        "non_inheritable": true,
    });
    let bytes = serde_json::to_vec_pretty(&doc).map_err(|_| durability_failed())?;
    if bytes.len() as u64 > MAX_LEDGER_BYTES {
        return Err(durability_failed());
    }
    dir.store.replace(name, &bytes)?;
    let actual = dir.read(name)?;
    if actual != bytes
        || parse_ledger(&actual).ok().and_then(|r| r.recovery) != Some((pid, creation))
    {
        return Err(durability_failed());
    }
    Ok(())
}

#[cfg(target_os = "windows")]
#[path = "win_space_acl_store_win.rs"]
#[allow(unsafe_code)]
mod windows_store;

#[cfg(target_os = "windows")]
pub(super) use windows_store::Store as ControlStore;
#[cfg(target_os = "windows")]
pub(super) use windows_store::current_sid as current_user_sid;
#[cfg(target_os = "windows")]
pub(super) use windows_store::verify_local as verify_local_volume;
#[cfg(target_os = "windows")]
pub(super) use windows_store::{
    create_host_only_directory, verify_host_only_directory, verify_host_only_directory_reading,
};

pub(super) struct LedgerDir {
    pub(super) data_root: PathBuf,
    #[cfg(target_os = "windows")]
    pub(super) store: windows_store::Store,
    #[cfg(not(target_os = "windows"))]
    path: PathBuf,
}

impl LedgerDir {
    pub(super) fn names(&self) -> Result<Vec<String>, WeftonError> {
        #[cfg(target_os = "windows")]
        return self.store.names();
        #[cfg(not(target_os = "windows"))]
        std::fs::read_dir(&self.path)
            .map_err(|e| io_error(&e))?
            .filter_map(|entry| match entry {
                Ok(entry) => {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    name.ends_with(".json").then_some(Ok(name))
                }
                Err(e) => Some(Err(io_error(&e))),
            })
            .collect()
    }

    pub(super) fn read(&self, name: &str) -> Result<Vec<u8>, WeftonError> {
        #[cfg(target_os = "windows")]
        return self.store.read(name);
        #[cfg(not(target_os = "windows"))]
        {
            use std::io::Read;
            let path = self.path.join(name);
            if !std::fs::symlink_metadata(&path)
                .map_err(|e| io_error(&e))?
                .is_file()
            {
                return Err(durability_failed());
            }
            let mut bytes = Vec::new();
            std::fs::File::open(path)
                .map_err(|e| io_error(&e))?
                .take(MAX_LEDGER_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| io_error(&e))?;
            if bytes.len() as u64 > MAX_LEDGER_BYTES {
                return Err(durability_failed());
            }
            Ok(bytes)
        }
    }

    /// Atomically replaces (or creates) a host-only file in the ledger directory.
    #[cfg(target_os = "windows")]
    pub(super) fn replace(&self, name: &str, bytes: &[u8]) -> Result<(), WeftonError> {
        self.store.replace(name, bytes)
    }

    pub(super) fn remove(&self, name: &str) -> Result<(), WeftonError> {
        #[cfg(target_os = "windows")]
        return self.store.remove(name);
        #[cfg(not(target_os = "windows"))]
        std::fs::remove_file(self.path.join(name)).map_err(|e| io_error(&e))
    }
}

pub(super) fn pinned_ledger_dir(
    data_root: &Path,
    create: bool,
) -> Result<Option<LedgerDir>, WeftonError> {
    #[cfg(target_os = "windows")]
    return Ok(
        windows_store::Store::open(data_root, create)?.map(|store| LedgerDir {
            data_root: data_root.to_path_buf(),
            store,
        }),
    );
    #[cfg(not(target_os = "windows"))]
    Ok(
        portable_ledger_dir(data_root, create)?.map(|path| LedgerDir {
            data_root: data_root.to_path_buf(),
            path,
        }),
    )
}

#[cfg(not(target_os = "windows"))]
fn portable_ledger_dir(data_root: &Path, create: bool) -> Result<Option<PathBuf>, WeftonError> {
    if !data_root.is_absolute() {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "invalid_input",
            "data root must be absolute",
        ));
    }
    let root_meta = match std::fs::symlink_metadata(data_root) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(&e)),
    };
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(refusal(
            ErrorCode::Forbidden,
            "policy_denied",
            "grant ledger path is not a directory",
        ));
    }
    let data_canon = std::fs::canonicalize(data_root).map_err(|_| {
        refusal(
            ErrorCode::Forbidden,
            "policy_denied",
            "grant ledger path is not a directory",
        )
    })?;
    let dir = data_root.join(LEDGER_DIR);
    if create {
        match std::fs::create_dir(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(io_error(&e)),
        }
    }
    let meta = match std::fs::symlink_metadata(&dir) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(&e)),
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(refusal(
            ErrorCode::Forbidden,
            "policy_denied",
            "grant ledger path is not a directory",
        ));
    }
    let dir_canon = std::fs::canonicalize(&dir).map_err(|_| {
        refusal(
            ErrorCode::Forbidden,
            "policy_denied",
            "grant ledger path is not a directory",
        )
    })?;
    if dir_canon != data_canon.join(LEDGER_DIR) {
        return Err(refusal(
            ErrorCode::Forbidden,
            "policy_denied",
            "grant ledger path is not a directory",
        ));
    }
    Ok(Some(dir_canon))
}

pub(super) fn write_ledger(
    dir: &LedgerDir,
    name: &str,
    spec: &SpaceSpec,
    applied: &[AppliedGrant],
    job_id: Option<u128>,
) -> Result<(), WeftonError> {
    let grants: Vec<serde_json::Value> = applied
        .iter()
        .map(|g| {
            serde_json::json!({
                "path": g.path.to_string_lossy(),
                "volume_serial": g.identity.volume_serial,
                "file_id": format!("{:032x}", g.identity.file_id),
                "is_dir": g.identity.is_dir,
                "access": g.access.name(),
                "mask": g.mask,
                "inherit_flags": g.inherit_flags,
                "kind": match g.kind {
                    AceKind::Allow => "allow".to_string(),
                    AceKind::Deny => "deny".to_string(),
                    AceKind::Other(v) => format!("other:{v}"),
                },
            })
        })
        .collect();
    let mut doc = serde_json::json!({
        "format": LEDGER_FORMAT,
        "profile_name": spec.profile_name,
        "sid_hex": hex_of(&spec.sid),
        "owner_pid": spec.owner.pid,
        "owner_creation": spec.owner.creation,
        "space_id": spec.space_id,
        "run_id": spec.run_id,
        "attempt_id": spec.attempt_id,
        "grants": grants,
        "profile_pending": !applied.is_empty(),
    });
    if let Some(id) = job_id {
        doc["owned_job_v1"] = serde_json::Value::String(format!("{id:032x}"));
    }
    let bytes = serde_json::to_vec_pretty(&doc).map_err(|_| {
        refusal(
            ErrorCode::IoError,
            "durability_failed",
            "ledger could not be serialized",
        )
    })?;
    if bytes.len() as u64 > MAX_LEDGER_BYTES {
        return Err(durability_failed());
    }
    #[cfg(target_os = "windows")]
    dir.store.commit(name, &bytes)?;
    #[cfg(not(target_os = "windows"))]
    durable_commit(&dir.path, name, &bytes)?;
    let actual = dir.read(name)?;
    if actual != bytes || parse_ledger(&actual).is_err() {
        return Err(durability_failed());
    }
    Ok(())
}

fn durability_failed() -> WeftonError {
    refusal(
        ErrorCode::IoError,
        "durability_failed",
        "ledger could not be durably committed",
    )
}

fn sync_temp(file: &std::fs::File) -> Result<(), WeftonError> {
    #[cfg(test)]
    if super::DURABILITY_FAIL.with(|flag| flag.get()) {
        return Err(durability_failed());
    }
    file.sync_all().map_err(|_| durability_failed())
}

#[cfg(not(target_os = "windows"))]
fn durable_commit(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), WeftonError> {
    use std::io::Write;
    let target = dir.join(name);
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|_| durability_failed())?;
    let tmp = dir.join(format!("ledger-{}.tmp", hex_of(&random)));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| io_error(&e))?;
    let result = (|| {
        file.write_all(bytes).map_err(|e| io_error(&e))?;
        sync_temp(&file)?;
        platform_atomic_replace(&tmp, &target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return result;
    }
    file.sync_all().map_err(|_| durability_failed())
}

pub(super) fn parse_ledger(bytes: &[u8]) -> Result<LedgerRecord, ()> {
    let v: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| ())?;
    if v.get("format").and_then(|f| f.as_str()) != Some(LEDGER_FORMAT) {
        return Err(());
    }
    let profile_name = v
        .get("profile_name")
        .and_then(|s| s.as_str())
        .ok_or(())?
        .to_string();
    if !profile_name_valid(&profile_name) {
        return Err(());
    }
    let sid = v
        .get("sid_hex")
        .and_then(|s| s.as_str())
        .ok_or(())
        .and_then(unhex)?;
    validate_sid(&sid).map_err(|_| ())?;
    let pid_raw = v.get("owner_pid").and_then(|n| n.as_u64()).ok_or(())?;
    let pid = u32::try_from(pid_raw).map_err(|_| ())?;
    let creation = v.get("owner_creation").and_then(|n| n.as_u64()).ok_or(())?;
    if pid == 0 || creation == 0 {
        return Err(());
    }
    let owner = OwnerIdentity { pid, creation };
    #[cfg(target_os = "windows")]
    let job_id = v
        .get("owned_job_v1")
        .map(|id| {
            let hex = id.as_str().filter(|s| s.len() == 32).ok_or(())?;
            match u128::from_str_radix(hex, 16) {
                Ok(id) if id != 0 => Ok(id),
                _ => Err(()),
            }
        })
        .transpose()?;
    #[cfg(target_os = "windows")]
    let recovery = v.get("recovery_v1").and_then(|proof| {
        if job_id.is_none()
            || proof.get("kill_on_close")?.as_bool() != Some(true)
            || proof.get("no_breakaway")?.as_bool() != Some(true)
            || proof.get("non_inheritable")?.as_bool() != Some(true)
        {
            return None;
        }
        let pid = u32::try_from(proof.get("pid")?.as_u64()?).ok()?;
        let creation = proof.get("creation")?.as_u64()?;
        (pid != 0 && creation != 0).then_some((pid, creation))
    });
    let mut grants = Vec::new();
    for g in v.get("grants").and_then(|g| g.as_array()).ok_or(())? {
        let path_text = g.get("path").and_then(|s| s.as_str()).ok_or(())?;
        let path = PathBuf::from(path_text);
        if !path.is_absolute() {
            return Err(());
        }
        let access_text = g.get("access").and_then(|s| s.as_str()).ok_or(())?;
        let access = match access_text {
            "rw" => AccessClass::ReadWrite,
            "ro" => AccessClass::ReadOnly,
            "rx-ea" => AccessClass::ReadExecuteEa,
            #[cfg(target_os = "windows")]
            "metadata-traverse" => AccessClass::MetadataTraverse,
            #[cfg(target_os = "windows")]
            "ro-root-traverse" => AccessClass::ReadOnlyRootTraverse,
            #[cfg(target_os = "windows")]
            "rw-root-traverse" => AccessClass::ReadWriteRootTraverse,
            _ => return Err(()),
        };
        let mask_raw = g.get("mask").and_then(|n| n.as_u64()).ok_or(())?;
        let mask = u32::try_from(mask_raw).map_err(|_| ())?;
        let inherit_raw = g.get("inherit_flags").and_then(|n| n.as_u64()).ok_or(())?;
        let inherit_flags = u32::try_from(inherit_raw).map_err(|_| ())?;
        let file_id_text = g.get("file_id").and_then(|s| s.as_str()).ok_or(())?;
        if file_id_text.len() != 32 {
            return Err(());
        }
        let file_id = u128::from_str_radix(file_id_text, 16).map_err(|_| ())?;
        let kind_text = g.get("kind").and_then(|s| s.as_str()).ok_or(())?;
        let is_dir = g.get("is_dir").and_then(|b| b.as_bool()).ok_or(())?;
        if (!is_dir
            && matches!(
                access,
                AccessClass::ReadOnlyRootTraverse | AccessClass::ReadWriteRootTraverse
            ))
            || kind_text != "allow"
            || mask != access.mask()
            || inherit_flags != access.inherit_for(is_dir)
        {
            return Err(());
        }
        grants.push(LedgerGrant {
            path,
            volume_serial: g.get("volume_serial").and_then(|n| n.as_u64()).ok_or(())?,
            file_id,
            is_dir,
            access,
            mask,
            inherit_flags,
        });
    }
    let space_id = v
        .get("space_id")
        .and_then(|s| s.as_str())
        .ok_or(())?
        .to_string();
    let run_id = v
        .get("run_id")
        .and_then(|s| s.as_str())
        .ok_or(())?
        .to_string();
    let attempt_id = v
        .get("attempt_id")
        .and_then(|s| s.as_str())
        .ok_or(())?
        .to_string();
    if space_id.is_empty() || run_id.is_empty() || attempt_id.is_empty() {
        return Err(());
    }
    Ok(LedgerRecord {
        profile_name,
        sid,
        owner,
        #[cfg(target_os = "windows")]
        job_id,
        #[cfg(target_os = "windows")]
        recovery,
        space_id,
        run_id,
        attempt_id,
        grants,
        profile_pending: v
            .get("profile_pending")
            .and_then(|b| b.as_bool())
            .unwrap_or(true),
    })
}

fn hex_of(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(char::from_digit(u32::from(*b >> 4), 16).unwrap_or('0'));
        s.push(char::from_digit(u32::from(*b & 0x0f), 16).unwrap_or('0'));
    }
    s
}

fn unhex(text: &str) -> Result<Vec<u8>, ()> {
    if !text.len().is_multiple_of(2) {
        return Err(());
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16).ok_or(())?;
        let lo = (bytes[i + 1] as char).to_digit(16).ok_or(())?;
        out.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    Ok(out)
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
pub(super) struct LedgerLock {
    #[allow(dead_code)]
    file: std::fs::File,
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
pub(super) struct LedgerLock {
    path: PathBuf,
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
impl Drop for LedgerLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(target_os = "linux")]
const LOCK_RETRY_ATTEMPTS: u32 = 20;

#[cfg(target_os = "linux")]
const LOCK_RETRY_WAIT: std::time::Duration = std::time::Duration::from_millis(5);

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub(super) fn take_ledger_lock(dir: &LedgerDir) -> Result<LedgerLock, WeftonError> {
    use std::os::unix::io::AsRawFd;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.path.join(LEDGER_LOCK))
        .map_err(|e| io_error(&e))?;
    let mut attempt = 0u32;
    loop {
        // SAFETY: fd is live and flock takes only the fd and flags.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Ok(LedgerLock { file });
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EWOULDBLOCK) {
            return Err(io_error(&err));
        }
        attempt += 1;
        if attempt >= LOCK_RETRY_ATTEMPTS {
            return Err(refusal(
                ErrorCode::IoError,
                "reconcile_in_progress",
                "another reconcile owns the ledger",
            ));
        }
        std::thread::sleep(LOCK_RETRY_WAIT);
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub(super) fn take_ledger_lock(dir: &LedgerDir) -> Result<LedgerLock, WeftonError> {
    use std::os::windows::io::AsRawHandle;
    let file = dir.store.lock_file()?;
    // SAFETY: handle is live and overlapped is a valid stack out-pointer.
    unsafe {
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Storage::FileSystem::{
            LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
        };
        use windows::Win32::System::IO::OVERLAPPED;
        let handle = HANDLE(file.as_raw_handle());
        let mut ov = OVERLAPPED::default();
        if LockFileEx(
            handle,
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            None,
            1,
            0,
            &mut ov,
        )
        .is_err()
        {
            return Err(refusal(
                ErrorCode::IoError,
                "reconcile_in_progress",
                "another reconcile owns the ledger",
            ));
        }
    }
    Ok(LedgerLock { file })
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
pub(super) fn take_ledger_lock(dir: &LedgerDir) -> Result<LedgerLock, WeftonError> {
    let path = dir.path.join(LEDGER_LOCK);
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(mut f) => {
            use std::io::Write;
            let _ = write!(f, "{}", std::process::id());
            let _ = f.sync_all();
            Ok(LedgerLock { path })
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(refusal(
            ErrorCode::IoError,
            "reconcile_in_progress",
            "another reconcile owns the ledger",
        )),
        Err(e) => Err(io_error(&e)),
    }
}
