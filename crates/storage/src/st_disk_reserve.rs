//! A store uses the normal SQLite WAL path even at zero free bytes. A
//! read may itself need two inodes and 32 KiB of shared memory. Only an
//! explicitly admitted recovery command can release the second allocation.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub(crate) const RESERVE_FILE: &str = ".disk-reserve";
const RECOVERY: &str = ".disk-recovery";
const SLOTS: &str = ".disk-inodes";
const COUNT: usize = 16;
pub(crate) const RESERVE_BYTES: u64 = 1024 * 1024;
const FULL_ROOM: u64 = 384 * 1024;
const REFILL_ROOM: u64 = RESERVE_BYTES + FULL_ROOM;
const MAGIC: &[u8] = b"wefton-disk-reserve-v1\n";

/// The data root above a store folder: the folder itself, or two levels up
/// for `projects/<id>`.
fn root_for(dir: &Path) -> PathBuf {
    if dir
        .parent()
        .and_then(|parent| parent.file_name())
        .is_some_and(|name| name == "projects")
    {
        dir.parent()
            .and_then(|parent| parent.parent())
            .unwrap_or(dir)
            .to_path_buf()
    } else {
        dir.to_path_buf()
    }
}

/// All children are relative to a directory held for the whole operation.
struct Folder {
    handle: File,
    path: PathBuf,
}

impl Folder {
    fn open(path: &Path) -> Option<Self> {
        #[cfg(unix)]
        let handle = {
            use std::os::unix::fs::OpenOptionsExt;
            OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NONBLOCK)
                .open(path)
                .ok()?
        };
        #[cfg(not(unix))]
        let handle = crate::st_must_exist::open_must_exist_dir(path).ok()?;
        #[cfg(target_os = "linux")]
        let path = {
            use std::os::fd::AsRawFd;
            PathBuf::from(format!("/proc/self/fd/{}", handle.as_raw_fd()))
        };
        #[cfg(not(target_os = "linux"))]
        let path = path.to_path_buf();
        Some(Self { handle, path })
    }

    fn slots(&self, create: bool) -> Option<Self> {
        let path = self.path.join(SLOTS);
        if create {
            #[cfg(unix)]
            let created = {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new().mode(0o700).create(&path)
            };
            #[cfg(not(unix))]
            let created = fs::create_dir(&path);
            if let Err(e) = created
                && e.kind() != io::ErrorKind::AlreadyExists
            {
                return None;
            }
        }
        let dir = Self::open(&path)?;
        let meta = dir.handle.metadata().ok()?;
        if !same(&path, &dir.handle) || !meta.is_dir() {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.mode() & 0o077 != 0 || meta.uid() != self.handle.metadata().ok()?.uid() {
                return None;
            }
        }
        Some(dir)
    }
}

fn same(path: &Path, held: &File) -> bool {
    let Ok(named) = path.symlink_metadata() else {
        return false;
    };
    if named.is_symlink() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        held.metadata()
            .is_ok_and(|m| (m.dev(), m.ino()) == (named.dev(), named.ino()))
    }
    #[cfg(windows)]
    {
        use winapi_util::file::information;
        let Ok(a) = information(held) else {
            return false;
        };
        let other = if named.is_dir() {
            crate::st_must_exist::open_must_exist_dir(path).ok()
        } else {
            File::open(path).ok()
        };
        other.and_then(|f| information(&f).ok()).is_some_and(|b| {
            a.volume_serial_number() == b.volume_serial_number()
                && a.file_index() == b.file_index()
                && (named.is_dir() || a.number_of_links() == 1)
        })
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = held;
        false
    }
}

fn open_owned(path: &Path, slot: bool) -> Option<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT.0);
    }
    let mut file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > RESERVE_BYTES {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1
            || meta.uid() != fs::metadata(path.parent()?).ok()?.uid()
            || (meta.mode() & 0o777 != 0o600 && (slot || meta.len() != 0))
        {
            return None;
        }
    }
    if slot {
        return (meta.len() == 0).then_some(file);
    }
    let mut head = [0; MAGIC.len()];
    let n = (meta.len() as usize).min(head.len());
    file.read_exact(&mut head[..n]).ok()?;
    (head[..n] == MAGIC[..n]).then_some(file)
}

fn complete(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.blocks().saturating_mul(512) < RESERVE_BYTES {
            return false;
        }
    }
    meta.is_file() && meta.len() == RESERVE_BYTES
}

fn release(path: &Path, slot: bool) -> bool {
    let Some(held) = open_owned(path, slot) else {
        return false;
    };
    held.try_lock().is_ok() && same(path, &held) && fs::remove_file(path).is_ok()
}

fn slots_low(root: &Path, threshold: u64) -> bool {
    #[cfg(target_os = "linux")]
    return rustix::fs::statvfs(root).is_ok_and(|s| s.f_files != 0 && s.f_favail < threshold);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (root, threshold);
        false
    }
}

fn spend(root: &Path, recovery: bool, forced: bool) -> bool {
    let bytes = forced || super::sqlite_migrate::free_space(root).is_some_and(|n| n < FULL_ROOM);
    let inodes = slots_low(root, 8);
    if !bytes && !inodes {
        return false;
    }
    let Some(folder) = Folder::open(root) else {
        return false;
    };
    let mut freed = false;
    if inodes && let Some(slots) = folder.slots(false) {
        for bank in 0..=usize::from(recovery) {
            for n in 0..COUNT {
                freed |= release(&slots.path.join(format!("{bank}-{n}")), true);
            }
            if !slots_low(&folder.path, 8) {
                break;
            }
        }
    }
    if bytes {
        let ordinary = release(&folder.path.join(RESERVE_FILE), false);
        freed |= ordinary;
        if recovery
            && (!ordinary
                || super::sqlite_migrate::free_space(&folder.path).is_some_and(|n| n < FULL_ROOM))
        {
            freed |= release(&folder.path.join(RECOVERY), false);
        }
    }
    freed
}

/// Run before startup can need lock files or a WAL. An ordinary store
/// open, including one in another project or a daemon, never opts in.
pub fn prepare_disk_space(root: &Path, recovery: bool) {
    if root.join("wefton.db").is_file() {
        spend(root, recovery, false);
    }
}

pub(crate) fn spend_when_low(dir: &Path) {
    spend(&root_for(dir), false, false);
}

pub(crate) fn released_for_retry(dir: &Path, is_store: bool, error: &WeftonError) -> bool {
    if !is_store
        || error.code != ErrorCode::IoError
        || super::sqlite_engine::transient_busy_error(error)
    {
        return false;
    }
    let full = matches!(error.details.get("sqlite_primary_code"), Some(JsonValue::Number(n)) if n.as_i64()==Some(13))
        || matches!(error.details.get("reason"), Some(JsonValue::String(s)) if s == wefton_foundation::disk_full::FULL_REASON || s == "storage_quota");
    spend(&root_for(dir), false, full)
}

pub(crate) fn ensure_store(dir: &Path) {
    let root = root_for(dir);
    // Keep the common path to cheap stat calls. Neither a short file nor
    // a zero-filled sparse impostor can suppress a refill.
    if [RESERVE_FILE, RECOVERY].iter().all(|name| {
        root.join(name)
            .symlink_metadata()
            .is_ok_and(|m| complete(&m))
    }) && root.join(SLOTS).join("0-0").is_file()
        && root.join(SLOTS).join("1-0").is_file()
    {
        return;
    }
    if slots_low(&root, 64) {
        return;
    }
    if super::sqlite_migrate::free_space(&root).is_none_or(|n| n <= REFILL_ROOM) {
        return;
    }
    let Some(folder) = Folder::open(&root) else {
        return;
    };
    let Some(slots) = folder.slots(true) else {
        return;
    };
    #[cfg(unix)]
    if slots.handle.try_lock().is_err() {
        return;
    }
    // Create slot zero last. Any interrupted refill is retried.
    for bank in [1, 0] {
        for n in (0..COUNT).rev() {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            if let Err(e) = options.open(slots.path.join(format!("{bank}-{n}")))
                && e.kind() != io::ErrorKind::AlreadyExists
            {
                break;
            }
        }
    }
    for name in [RECOVERY, RESERVE_FILE] {
        if super::sqlite_migrate::free_space(&folder.path).is_none_or(|n| n <= REFILL_ROOM) {
            break;
        }
        let path = folder.path.join(name);
        if let Some(held) = open_owned(&path, false) {
            if held.metadata().is_ok_and(|m| complete(&m))
                || held.try_lock().is_err()
                || !same(&path, &held)
            {
                continue;
            }
            if fs::remove_file(&path).is_err() {
                continue;
            }
        } else if path.try_exists().unwrap_or(true) {
            continue;
        }
        let _ = write_reserve(&folder, &slots, &path);
    }
}

fn write_reserve(root: &Folder, slots: &Folder, path: &Path) -> io::Result<()> {
    // A stopped writer leaves at most one staging file. Only reclaim
    // it while holding the private folder lock, never under a live writer.
    #[cfg(unix)]
    let mut tmp = {
        let stage = slots.path.join(".refill");
        let _ = release(&stage, false);
        tempfile::Builder::new()
            .prefix(".refill")
            .rand_bytes(0)
            .tempfile_in(&slots.path)?
    };
    #[cfg(not(unix))]
    let mut tmp = tempfile::NamedTempFile::new_in(&slots.path)?;
    tmp.write_all(MAGIC)?;
    // Incompressible blocks also work on volumes that compress or
    // deduplicate zeroes. Verify the allocation after sync, before publish.
    let mut buf = [0u8; 32 * 1024];
    let mut left = RESERVE_BYTES as usize - MAGIC.len();
    while left > 0 {
        let n = left.min(buf.len());
        getrandom::fill(&mut buf[..n]).map_err(|_| io::Error::other("reserve allocation"))?;
        tmp.write_all(&buf[..n])?;
        left -= n;
    }
    tmp.as_file().sync_all()?;
    if !complete(&tmp.as_file().metadata()?) || !same(tmp.path(), tmp.as_file()) {
        return Err(io::ErrorKind::StorageFull.into());
    }
    tmp.persist_noclobber(path)?;
    #[cfg(unix)]
    root.handle.sync_all()?;
    #[cfg(not(unix))]
    let _ = root;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full_error() -> wefton_foundation::core_error::WeftonError {
        use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
        WeftonError {
            code: ErrorCode::IoError,
            message: "storage I/O failed".to_string(),
            details: [(
                "sqlite_primary_code".to_string(),
                JsonValue::Number(JsonNumber::Signed(13)),
            )]
            .into(),
        }
    }

    fn busy_error() -> wefton_foundation::core_error::WeftonError {
        use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
        WeftonError {
            code: ErrorCode::IoError,
            message: "database is busy".to_string(),
            details: [
                (
                    "reason".to_string(),
                    JsonValue::String("lock_timeout".to_string()),
                ),
                (
                    "sqlite_extended_code".to_string(),
                    JsonValue::Number(JsonNumber::Signed(5)),
                ),
            ]
            .into(),
        }
    }

    #[test]
    fn ensure_makes_an_owner_only_reserve_when_roomy() {
        let dir = tempfile::tempdir().unwrap();
        ensure_store(dir.path());
        let path = dir.path().join(RESERVE_FILE);
        let meta = std::fs::symlink_metadata(&path).unwrap();
        assert!(meta.is_file());
        assert_eq!(meta.len(), RESERVE_BYTES);
        assert!(open_owned(&path, false).is_some());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        }
        // A second ensure leaves it alone.
        ensure_store(dir.path());
        assert_eq!(
            std::fs::symlink_metadata(&path).unwrap().len(),
            RESERVE_BYTES
        );
    }

    #[test]
    fn ensure_serves_a_project_store_from_the_data_root() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("projects").join("proj1");
        std::fs::create_dir_all(&project).unwrap();
        ensure_store(&project);
        assert!(dir.path().join(RESERVE_FILE).is_file());
        assert!(!project.join(RESERVE_FILE).exists());
    }

    #[test]
    fn spend_before_trying_keeps_the_reserve_when_roomy() {
        let dir = tempfile::tempdir().unwrap();
        ensure_store(dir.path());
        spend_when_low(dir.path());
        assert!(dir.path().join(RESERVE_FILE).is_file());
    }

    #[test]
    fn full_disk_releases_the_reserve_once() {
        let dir = tempfile::tempdir().unwrap();
        ensure_store(dir.path());
        assert!(released_for_retry(dir.path(), true, &full_error()));
        assert!(!dir.path().join(RESERVE_FILE).exists());
        assert!(!released_for_retry(dir.path(), true, &full_error()));
        assert!(dir.path().join(RECOVERY).is_file());
    }

    #[test]
    fn partial_reserves_are_rebuilt_without_spending_recovery() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        ensure_store(root);
        for (name, len) in [(RESERVE_FILE, 0), (RECOVERY, 13)] {
            let path = root.join(name);
            OpenOptions::new()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(len)
                .unwrap();
            ensure_store(root);
            assert!(complete(
                &open_owned(&path, false).unwrap().metadata().unwrap()
            ));
        }
        assert!(spend(root, false, true));
        assert!(!spend(root, false, true));
        assert!(root.join(RECOVERY).exists());
        assert!(spend(root, true, true));
        assert!(!root.join(RECOVERY).exists());
    }

    #[cfg(unix)]
    #[test]
    fn interrupted_refill_leaves_no_partial_reserve_or_second_staging_file() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let folder = Folder::open(root).unwrap();
        let slots = folder.slots(true).unwrap();
        slots.handle.try_lock().unwrap();
        let stage = slots.path.join(".refill");
        tempfile::Builder::new()
            .prefix(".refill")
            .rand_bytes(0)
            .tempfile_in(&slots.path)
            .unwrap()
            .keep()
            .unwrap();
        fs::write(&stage, MAGIC).unwrap();
        ensure_store(root);
        assert!(stage.is_file());
        assert!(!root.join(RESERVE_FILE).exists());
        drop(slots);
        ensure_store(root);
        assert!(!root.join(SLOTS).join(".refill").exists());
        assert!(complete(&root.join(RESERVE_FILE).metadata().unwrap()));
        assert!(complete(&root.join(RECOVERY).metadata().unwrap()));
    }

    #[cfg(unix)]
    #[test]
    fn replaced_or_linked_reserve_is_never_spent() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        ensure_store(root);
        let path = root.join(RESERVE_FILE);
        let other = root.join("other");
        let held = open_owned(&path, false).unwrap();
        fs::rename(&path, &other).unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        assert!(!same(&path, &held));
        assert!(!spend(root, false, true));
        fs::remove_file(&path).unwrap();
        fs::hard_link(&other, &path).unwrap();
        assert!(!spend(root, false, true));
        assert_eq!(other.metadata().unwrap().len(), RESERVE_BYTES);
    }

    #[test]
    fn foreign_files_and_busy_and_limits_keep_the_reserve() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(RESERVE_FILE), b"not ours").unwrap();
        assert!(!released_for_retry(dir.path(), true, &full_error()));
        assert!(dir.path().join(RESERVE_FILE).is_file());

        std::fs::remove_file(dir.path().join(RESERVE_FILE)).unwrap();
        ensure_store(dir.path());
        assert!(!released_for_retry(dir.path(), true, &busy_error()));
        assert!(dir.path().join(RESERVE_FILE).is_file());
        assert!(!released_for_retry(dir.path(), false, &full_error()));

        let mut limited = full_error();
        limited.code = wefton_foundation::core_error::ErrorCode::LimitExceeded;
        limited.details.remove("sqlite_primary_code");
        limited.details.insert(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(
                "migration_snapshot_no_space".to_string(),
            ),
        );
        assert!(!released_for_retry(dir.path(), true, &limited));
        assert!(dir.path().join(RESERVE_FILE).is_file());
    }
}
