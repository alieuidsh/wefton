//! One pending restore per private agent directory. Only the host can see
//! this directory. The guest sees the runtime subdirectory beneath it.
use std::fs::File;
use std::path::Path;

use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_foundation::sha256_hex;
use wefton_state_ports::filesystem::{EntryIdentity, EntryKind, FilesystemBoundary, OwnedEntry};

use super::dir::PreparedStagingDir;
use super::{MAX_EXISTING_BYTES, read_existing_in_prepared, stage_error, write_atomic_in_prepared};

pub(super) fn conflict() -> WeftonError {
    stage_error(
        ErrorCode::Conflict,
        "l1_instruction_file_changed",
        "Instruction file or recovery record changed. Check the saved original before retrying.",
        "指令檔或復原紀錄已變更。請先檢查保存的原始檔再重試。",
    )
}

fn identity(id: &EntryIdentity) -> String {
    let birth = id
        .birth_time
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!("{}:{}:{}", id.device, id.inode, birth.as_nanos())
}

fn private_file(
    dir: &PreparedStagingDir,
    name: &str,
    id: &EntryIdentity,
) -> Result<File, WeftonError> {
    dir.check()?;
    let file =
        crate::fs_identity::open_no_follow(&dir.leaf_path().join(name)).map_err(|_| conflict())?;
    let (actual, links) = crate::fs_identity::identity_of(&file)?;
    if actual.kind != EntryKind::File || actual != *id || links != 1 {
        return Err(conflict());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata().map_err(|_| conflict())?;
        if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o077 != 0 {
            return Err(conflict());
        }
    }
    #[cfg(windows)]
    crate::fs_login_windows::verify_owner_only(&file)?;
    dir.check()?;
    Ok(file)
}

#[cfg(not(windows))]
type TurnLock = File;
#[cfg(windows)]
type TurnLock = std::os::windows::io::OwnedHandle;

fn busy() -> WeftonError {
    stage_error(
        ErrorCode::Conflict,
        "l1_staging_busy",
        "Another turn is staging instructions for this agent.",
        "此代理程式另有一輪正在暫存指令。",
    )
}

// An open lock file also prevents ancestor moves. On local Windows volumes
// keep an exclusive named kernel object for the turn instead. Its last handle
// closes on process exit, including a crash. Network shares need the server's
// file lock to exclude other hosts.
#[cfg(windows)]
#[allow(unsafe_code)]
fn turn_lock(file: File, path: &Path, id: &EntryIdentity) -> Result<TurnLock, WeftonError> {
    use std::os::windows::io::FromRawHandle;
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows::Win32::System::Threading::CreateEventW;
    use windows::core::HSTRING;

    let absolute = std::path::absolute(path).map_err(|e| crate::fs_identity::io_error(&e))?;
    let root: std::path::PathBuf = absolute.components().take(2).collect();
    // SAFETY: HSTRING owns the terminated volume root for the call.
    let drive = unsafe { GetDriveTypeW(&HSTRING::from(root.as_os_str())) };
    if !matches!(drive, 2 | 3 | 6) {
        // removable, fixed, RAM disk
        return Ok(file.into());
    }
    let name = HSTRING::from(format!(r"Global\Wefton-L1-{:x}-{:x}", id.device, id.inode));
    // SAFETY: the name lives through CreateEventW. Transfer the returned
    // handle exactly once, including on the already-existing path.
    unsafe {
        let handle = CreateEventW(None, true, false, &name).map_err(|_| busy())?;
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        let owned = TurnLock::from_raw_handle(handle.0);
        if exists {
            return Err(busy());
        }
        Ok(owned)
    }
}

pub(super) struct Recovery {
    dir: PreparedStagingDir,
    name: String,
    _lock: TurnLock,
}

impl Recovery {
    pub(super) fn open(path: &Path, target: &str) -> Result<Self, WeftonError> {
        let dir = PreparedStagingDir::for_existing_dir(path)?;
        let boundary = dir.boundary()?;
        let name = format!(".wefton-l1-{target}.restore");
        let lock_name = ".wefton-l1.lock";
        let rel = Path::new(lock_name);
        let id = match boundary.stat(rel)? {
            Some(id) => id,
            None => boundary.create_file(rel, &[], 0o600)?.identity(),
        };
        let lock = private_file(&dir, lock_name, &id)?;
        lock.try_lock().map_err(|_| busy())?;
        #[cfg(windows)]
        let lock = turn_lock(lock, path, &id)?;
        if boundary.stat(rel)?.as_ref() != Some(&id) {
            return Err(conflict());
        }
        Ok(Self {
            dir,
            name,
            _lock: lock,
        })
    }

    // Bind the restore to the file identity *before* its atomic rename.
    // A process exit either leaves the previous state or this exact file.
    pub(super) fn save(
        &self,
        staged: &EntryIdentity,
        bytes: &[u8],
        previous: Option<&[u8]>,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.write_record(&self.name, staged, bytes, previous)
    }

    fn write_record(
        &self,
        name: &str,
        staged: &EntryIdentity,
        bytes: &[u8],
        previous: Option<&[u8]>,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let mut body = format!("L1-v1\n{}\n{}\n", identity(staged), sha256_hex(bytes)).into_bytes();
        body.push(u8::from(previous.is_some()));
        body.extend_from_slice(previous.unwrap_or_default());
        let mut record = sha256_hex(&body).into_bytes();
        record.extend(body);
        self.dir.check()?;
        let mut entry = self
            .dir
            .boundary()?
            .create_file(Path::new(name), &record, 0o600)?;
        entry.sync()?;
        private_file(&self.dir, name, &entry.identity())?;
        self.dir.check()?;
        Ok(entry)
    }

    // Retain the pre-publication record until a complete replacement is
    // ready. Recovery after a restart still requires a full identity match.
    #[cfg(windows)]
    pub(super) fn refresh(
        &self,
        record: &mut dyn OwnedEntry,
        installed: &EntryIdentity,
        bytes: &[u8],
        previous: Option<&[u8]>,
    ) -> Result<(), WeftonError> {
        let name = format!("{}.{}", self.name, super::random_hex()?);
        let mut updated = self.write_record(&name, installed, bytes, previous)?;
        if let Err(error) = updated.rename(record) {
            let _ = updated.remove();
            return Err(error);
        }
        updated.sync()
    }

    pub(super) fn restore(
        &self,
        dir: &PreparedStagingDir,
        name: &str,
        active: Option<&EntryIdentity>,
    ) -> Result<(), WeftonError> {
        dir.check()?;
        self.dir.check()?;
        let boundary = self.dir.boundary()?;
        let rel = Path::new(&self.name);
        let Some(id) = boundary.stat(rel)? else {
            return if active.is_none() {
                Ok(())
            } else {
                Err(conflict())
            };
        };
        let _pin = private_file(&self.dir, &self.name, &id)?;
        let record = boundary.read_bounded(rel, MAX_EXISTING_BYTES + 256)?;
        let mut owned = boundary.acquire_owned(rel, &id, "l1_recovery")?;
        let (checksum, body) = record.split_at_checked(64).ok_or_else(conflict)?;
        if checksum != sha256_hex(body).as_bytes() {
            return Err(conflict());
        }
        let mut parts = body.splitn(4, |b| *b == b'\n');
        if parts.next() != Some(b"L1-v1".as_slice()) {
            return Err(conflict());
        }
        let staged = parts.next().ok_or_else(conflict)?;
        let digest = parts.next().ok_or_else(conflict)?;
        let previous = match parts.next() {
            Some([0]) => None,
            Some([1, bytes @ ..]) if bytes.len() <= MAX_EXISTING_BYTES => Some(bytes),
            _ => return Err(conflict()),
        };
        let current = read_existing_in_prepared(dir, name)?;
        // A crash before publication or after restoration needs only record cleanup.
        if active.is_none() && current.as_ref().map(|file| file.bytes.as_slice()) == previous {
            return owned.remove();
        }
        let unchanged = current.as_ref().is_some_and(|file| {
            let actual = file.entry.identity();
            active.is_none_or(|entry| *entry == actual)
                && identity(&actual).as_bytes() == staged
                && sha256_hex(&file.bytes).as_bytes() == digest
        });
        if !unchanged {
            if active.is_some() {
                return Err(conflict());
            }
            // Never replay the previous turn over a later edit. Keep one
            // unresolved original, then let the next turn stage over the
            // writer's bytes and restore them. Never replace an archive.
            if previous.is_some() {
                let archive = format!("{}.conflict", self.name);
                let mut dest = boundary
                    .new_child_destination(Path::new(&archive))
                    .map_err(|_| conflict())?;
                owned.rename(dest.as_mut()).map_err(|_| conflict())?;
                return owned.sync();
            }
            return owned.remove();
        }
        let current = current.ok_or_else(conflict)?;
        if let Some(original) = previous {
            write_atomic_in_prepared(dir, name, original, Some(current.entry), |_| {
                if dir
                    .boundary()?
                    .read_bounded(&dir.target_relative(name), super::MAX_L1_BYTES)?
                    != current.bytes
                {
                    return Err(conflict());
                }
                Ok(())
            })?
            .sync()?;
        } else {
            current.entry.remove()?;
            #[cfg(target_os = "linux")]
            dir.leaf_dir_fd()
                .ok_or_else(conflict)?
                .sync_all()
                .map_err(|e| crate::fs_identity::io_error(&e))?;
        }
        owned.remove()
    }
}
