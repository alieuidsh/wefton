//! One lock file per data folder: the kernel says whether an install is
//! in use. A resource is one byte of the file, an OFD lock (`fcntl`
//! `F_OFD_SETLK`) on that byte. Shared (`F_RDLCK`) for a run, exclusive
//! (`F_WRLCK`) for an uninstall, fetch, remove or clean-up; uninstall takes
//! the whole file.
//!
//! The file lies at `<data>/locks/run-leases`, so everybody who shares an
//! install (same data folder, every project) sees the same file. It is made
//! once (`0600`), opened with `O_CLOEXEC` and `O_NOFOLLOW`, and never passed
//! to a sandbox: the host process that starts a program holds its shared
//! lock from before the first look at the program's files until its wait
//! for the child has ended. A sandbox that outlived that wait would run
//! unlocked, so every launch dies with its starter (`--die-with-parent`,
//! `--unshare-pid`, and the death signal set where the child is made).
//! Nothing is judged, swept or written down. A host crash, kill or reboot
//! frees every lock.
//!
//! Without OFD locks a shared take runs unprotected (like a turn on main),
//! and every exclusive take is refused with the same sentence.

use std::path::Path;
use std::time::Duration;

/// The lock key of a run use: `run:<runtime>:<install>`.
pub fn run_key(runtime: &str, install: &str) -> String {
    format!("run:{runtime}:{install}")
}

/// The runtime tree's lease for a seat; the identity uses the common lock key.
pub fn seat_key(project: &str, agent: &str) -> String {
    wefton_state_ports::store::seat_turn_lock_path(project, agent)
        .to_string_lossy()
        .into_owned()
}

/// The ONE install-id derivation, re-exported where the locks live.
pub use wefton_contracts::platform_policy_records::install_for_digest;

/// One refusal error from its parts: the reason, the EN/zh-TW message
/// and manual steps, plus extra details. Every busy and unsupported
/// refusal below goes through here, so all read the same.
fn refusal(
    reason: &str,
    message: &str,
    message_zh: String,
    step_en: String,
    step_zh: String,
    extra: &[(&str, String)],
) -> wefton_foundation::core_error::WeftonError {
    use std::collections::BTreeMap;
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let held = wefton_foundation::redact::held_value_registry();
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    for (key, value) in extra {
        details.insert((*key).to_string(), JsonValue::String(value.clone()));
    }
    details.insert("message_zh_tw".to_string(), JsonValue::String(message_zh));
    details.insert("manual_step".to_string(), JsonValue::String(step_en));
    details.insert("manual_step_zh_tw".to_string(), JsonValue::String(step_zh));
    wefton_foundation::core_error::wefton_error(ErrorCode::Conflict, message, &details, &held)
}

/// Which side waits: the sentence names who can hold the other side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusySide {
    /// An exclusive use waits (uninstall, fetch, remove): a turn, sign-in,
    /// probe or usage query holds the shared lock.
    ExclusiveTaker,
    /// A start waits: an uninstall, fetch, remove or cleanup holds
    /// the exclusive lock.
    SharedTaker,
}

/// The true sentence after a wait of at most 2 s: which program is in use,
/// what kind of holder can hold it, and what to type. The kernel lock
/// proves a holder exists but never names it (OFD locks own no pid, and
/// neither rows nor pids are consulted), so the sentence names the program
/// exactly and the holder only by its exhaustive kinds: never a wrong name.
///
/// `command` is the bare command to run again (`wefton setup fetch
/// --runtime x`); both languages and both manual steps are made here, the
/// one function for every busy refusal.
pub fn install_busy_sentence(
    runtime: &str,
    install: &str,
    side: BusySide,
    command: &str,
) -> wefton_foundation::core_error::WeftonError {
    let (holders_en, holders_zh) = match side {
        BusySide::ExclusiveTaker => (
            "a turn, sign-in, probe or usage query",
            "回合、登入、探測或用量查詢",
        ),
        BusySide::SharedTaker => (
            "an uninstall, fetch, remove or cleanup",
            "解除安裝、擷取、移除或清理",
        ),
    };
    let step_en = format!("run `{command}` again");
    let step_zh = format!("請重新執行 `{command}`");
    let message_zh =
        format!("安裝 {install}（{runtime}）使用中（{holders_zh}正在執行）；{step_zh}");
    let message = format!(
        "install {install} of {runtime} is in use by {holders_en}; {step_en} / {message_zh}"
    );
    // An unchecked id is never echoed: anything failing the safe-name
    // rule reads "invalid" here (the message still names the program).
    let safe = |text: &str| {
        if safe_id(text) {
            text.to_owned()
        } else {
            "invalid".to_owned()
        }
    };
    refusal(
        "install_busy",
        &message,
        message_zh,
        step_en,
        step_zh,
        &[
            ("runtime", runtime.to_string()),
            ("runtime_id", safe(runtime)),
            ("install", safe(install)),
        ],
    )
}

/// The true sentence when the whole data folder is in use (uninstall holds
/// the whole lock file): the holder only by its exhaustive kinds, and the
/// bare command to run again. Made here, beside the install sentence.
pub fn data_busy_sentence(command: &str) -> wefton_foundation::core_error::WeftonError {
    let step_en = format!("run `{command}` again");
    let step_zh = format!("請重新執行 `{command}`");
    let message_zh = format!("資料目錄使用中（回合、登入、探測或用量查詢正在執行）；{step_zh}");
    let message = format!(
        "the data folder is in use by a turn, sign-in, probe or usage query; {step_en} / {message_zh}"
    );
    refusal("install_busy", &message, message_zh, step_en, step_zh, &[])
}

/// The one refusal on a file system without OFD locks (Linux): a true
/// sentence and the next command. Every exclusive taker refuses through
/// this function; none proceeds unlocked.
pub fn lock_unsupported_sentence(command: &str) -> wefton_foundation::core_error::WeftonError {
    let step_en = format!(
        "move the data folder to a file system with OFD locks (ext4, xfs, btrfs, tmpfs) and run `{command}` again"
    );
    let step_zh = format!(
        "請將資料目錄移到支援 OFD 鎖定的檔案系統（ext4、xfs、btrfs、tmpfs）並重新執行 `{command}`"
    );
    let message_zh = format!("此檔案系統不支援安裝鎖定；未移除或取代任何項目。{step_zh}");
    let message = format!(
        "this file system does not support install locks; nothing was removed or replaced. {step_en} / {message_zh}"
    );
    refusal(
        "install_lock_unsupported",
        &message,
        message_zh,
        step_en,
        step_zh,
        &[],
    )
}

/// Whether an id may appear in refusal details: the same rule the fetch
/// engine enforces (`valid_runtime_id`), so a path- or secret-shaped id
/// is never echoed back.
fn safe_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && !text.starts_with('.')
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
}

/// The byte of the lock file a key owns: the first 62 bits of the SHA-256 of
/// the key. 62 bits keep every offset positive in an `off_t`.
#[cfg(target_os = "linux")]
fn byte_offset(key: &str) -> u64 {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(key.as_bytes());
    let mut first = [0_u8; 8];
    first.copy_from_slice(&digest[..8]);
    u64::from_be_bytes(first) & ((1_u64 << 62) - 1)
}

/// Why a lock could not be taken or read.
#[derive(Debug)]
pub enum TakeError {
    /// Somebody else holds a conflicting lock.
    Busy,
    /// This machine cannot do OFD locks (another OS, or a file system
    /// without them). A shared take runs unprotected; an exclusive take
    /// is refused through [`lock_unsupported_sentence`].
    Unsupported,
    /// Opening or locking failed.
    Io(std::io::Error),
}

impl From<std::io::Error> for TakeError {
    fn from(error: std::io::Error) -> Self {
        TakeError::Io(error)
    }
}

impl std::fmt::Display for TakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TakeError::Busy => write!(f, "install is in use"),
            TakeError::Unsupported => write!(f, "lock file does not support OFD locks"),
            TakeError::Io(error) => write!(f, "lock file failed: {error}"),
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::fs::File;
    use std::os::fd::AsFd;
    use std::os::unix::fs::MetadataExt;

    const LOCKS_DIR: &str = "locks";
    const LEASES_FILE: &str = "run-leases";
    /// How many times a take re-opens when the file at the path is not the
    /// open one: then the take fails.
    const REOPEN_LIMIT: u32 = 8;

    fn refused(what: &str) -> std::io::Error {
        std::io::Error::new(std::io::ErrorKind::PermissionDenied, what)
    }

    /// The data folder by descriptor, never following a link.
    fn open_data_dir(data: &Path) -> std::io::Result<rustix::fd::OwnedFd> {
        use rustix::fs::{Mode, OFlags, openat};
        if data.as_os_str().is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "data folder is missing",
            ));
        }
        openat(
            rustix::fs::CWD,
            data,
            OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(std::io::Error::from)
    }

    /// Make `<data>/locks` (`0700`) where the data folder is made, before
    /// any plan of a sandbox. Idempotent: a folder that is already there is
    /// hardened to `0700` through its own descriptor, a foreign one refused.
    pub fn ensure_lock_dir(data: &Path) -> std::io::Result<()> {
        use rustix::fs::{Mode, OFlags, fchmod, mkdirat, openat};
        let data_fd = open_data_dir(data)?;
        match mkdirat(&data_fd, LOCKS_DIR, Mode::RWXU) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        let locks = openat(
            &data_fd,
            LOCKS_DIR,
            OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(std::io::Error::from)?;
        let stat = rustix::fs::fstat(&locks).map_err(std::io::Error::from)?;
        if stat.st_mode & libc::S_IFMT != libc::S_IFDIR
            || stat.st_uid != rustix::process::geteuid().as_raw()
        {
            return Err(refused("lock folder is not ours"));
        }
        // The mode is set on the descriptor, never through a path.
        fchmod(&locks, Mode::RWXU).map_err(std::io::Error::from)?;
        Ok(())
    }

    /// The open lock file with the descriptor of its folder, for the
    /// (device, inode) check after the lock is taken.
    struct Opened {
        locks: File,
        file: File,
    }

    /// Open the one lock file, making it (`0600`) only for normal takes. Everything
    /// by descriptor (`openat`, never following a link); the data folder
    /// itself is never made here. Never deletes or renames.
    fn open(data: &Path, create: bool) -> std::io::Result<Opened> {
        use rustix::fs::{Mode, OFlags, openat};
        use std::os::unix::ffi::OsStrExt;
        if data.as_os_str().as_bytes().len() > 4096 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "lock path is too long",
            ));
        }
        if create {
            ensure_lock_dir(data)?;
        }
        let data_fd = open_data_dir(data)?;
        let locks = File::from(
            openat(
                &data_fd,
                LOCKS_DIR,
                OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(std::io::Error::from)?,
        );
        let file = File::from(
            openat(
                &locks,
                LEASES_FILE,
                OFlags::RDWR
                    | if create {
                        OFlags::CREATE
                    } else {
                        OFlags::empty()
                    }
                    | OFlags::CLOEXEC
                    | OFlags::NOFOLLOW
                    | OFlags::NONBLOCK,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(std::io::Error::from)?,
        );
        // Made once: an existing file with another owner, more links or
        // another mode is refused, never repaired or replaced.
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.uid() != rustix::process::geteuid().as_raw()
            || meta.nlink() != 1
            || meta.mode() & 0o7777 != 0o600
        {
            return Err(refused("lock file is not ours"));
        }
        Ok(Opened { locks, file })
    }

    /// Whether the file at the path is still the open one (device, inode).
    /// Not the same: the caller opens again. The path is never followed
    /// through a link: a swapped-in link fails the check like any change.
    fn same_file(opened: &Opened) -> bool {
        use rustix::fs::{AtFlags, fstat, statat};
        let (live, held) = (
            fstat(&opened.file),
            statat(&opened.locks, LEASES_FILE, AtFlags::SYMLINK_NOFOLLOW),
        );
        match (live, held) {
            (Ok(live), Ok(held)) => live.st_dev == held.st_dev && live.st_ino == held.st_ino,
            _ => false,
        }
    }

    fn flock(offset: u64, len: u64, lock: i32) -> libc::flock {
        libc::flock {
            l_type: lock as libc::c_short,
            l_whence: libc::SEEK_SET as libc::c_short,
            l_start: offset as libc::off_t,
            l_len: len as libc::off_t,
            l_pid: 0,
        }
    }

    #[allow(unsafe_code)]
    fn setlk(
        file: std::os::fd::BorrowedFd<'_>,
        offset: u64,
        len: u64,
        lock: i32,
    ) -> Result<(), TakeError> {
        use std::os::fd::AsRawFd;
        let mut request = flock(offset, len, lock);
        // SAFETY: fcntl only reads the request below; the fd is open.
        let held = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_OFD_SETLK, &mut request) };
        if held == 0 {
            return Ok(());
        }
        let errno = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO);
        if errno == libc::EAGAIN || errno == libc::EACCES {
            return Err(TakeError::Busy);
        }
        if matches!(errno, libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP) {
            return Err(TakeError::Unsupported);
        }
        Err(TakeError::Io(std::io::Error::from_raw_os_error(errno)))
    }

    #[allow(unsafe_code)]
    fn getlk(file: std::os::fd::BorrowedFd<'_>, offset: u64) -> Result<bool, TakeError> {
        use std::os::fd::AsRawFd;
        let mut request = flock(offset, 1, libc::F_WRLCK);
        // SAFETY: fcntl only reads and writes the request below; the fd is open.
        let read = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_OFD_GETLK, &mut request) };
        if read != 0 {
            let errno = std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EIO);
            if matches!(errno, libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP) {
                return Err(TakeError::Unsupported);
            }
            return Err(TakeError::Io(std::io::Error::from_raw_os_error(errno)));
        }
        Ok(i32::from(request.l_type) != libc::F_UNLCK)
    }

    /// An open lock file with at least one byte locked. Close-on-exec, never
    /// inherited, never passed to a sandbox: the host holds it until its
    /// wait for the child has ended, and closing frees every byte it holds.
    #[derive(Debug)]
    pub struct RunLock {
        // Held for its close: dropping frees every byte this lock holds.
        #[allow(dead_code)]
        file: File,
    }

    fn lock_waiting(
        file: std::os::fd::BorrowedFd<'_>,
        offset: u64,
        len: u64,
        lock: i32,
        wait: Duration,
    ) -> Result<(), TakeError> {
        let until = std::time::Instant::now() + wait;
        loop {
            match setlk(file, offset, len, lock) {
                Ok(()) => return Ok(()),
                Err(TakeError::Busy) => {
                    if std::time::Instant::now() >= until {
                        return Err(TakeError::Busy);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Open, lock, and compare the file at the path with the open one; not
    /// the same: open again, at most [`REOPEN_LIMIT`] times.
    fn take_verified(
        data: &Path,
        offset: u64,
        len: u64,
        lock: i32,
        wait: Duration,
    ) -> Result<RunLock, TakeError> {
        let mut opened = 0_u32;
        loop {
            let found = open(data, true)?;
            lock_waiting(found.file.as_fd(), offset, len, lock, wait)?;
            if same_file(&found) {
                return Ok(RunLock { file: found.file });
            }
            opened += 1;
            if opened >= REOPEN_LIMIT {
                return Err(TakeError::Io(std::io::Error::new(
                    std::io::ErrorKind::StaleNetworkFileHandle,
                    "lock file changed under the take",
                )));
            }
        }
    }

    /// Take the shared lock of `key`, waiting at most `wait`, then busy.
    pub fn take_shared(data: &Path, key: &str, wait: Duration) -> Result<RunLock, TakeError> {
        take_verified(data, byte_offset(key), 1, libc::F_RDLCK, wait)
    }

    /// Take the exclusive lock of `key` once, never waiting. Not free means
    /// busy. The automatic uses (prune, tidy) take it and silently go on to
    /// the next when busy or unsupported: they remove nothing then.
    pub fn take_exclusive(data: &Path, key: &str) -> Result<RunLock, TakeError> {
        take_verified(data, byte_offset(key), 1, libc::F_WRLCK, Duration::ZERO)
    }

    /// Take the exclusive lock of `key`, waiting at most `wait`, then busy.
    /// For a person at a terminal (fetch, remove): refused through
    /// [`lock_unsupported_sentence`](super::lock_unsupported_sentence) where
    /// the file system has no OFD locks.
    pub fn take_exclusive_waiting(
        data: &Path,
        key: &str,
        wait: Duration,
    ) -> Result<RunLock, TakeError> {
        take_verified(data, byte_offset(key), 1, libc::F_WRLCK, wait)
    }

    /// Uninstall must never create the lock file or change folder modes.
    /// If nobody has made it yet there cannot be any outstanding byte locks.
    pub fn hold_existing_leases(data: &Path) -> Result<Option<RunLock>, TakeError> {
        let found = match open(data, false) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        setlk(found.file.as_fd(), 0, 0, libc::F_WRLCK)?;
        if !same_file(&found) {
            return Err(refused("lock file changed").into());
        }
        Ok(Some(RunLock { file: found.file }))
    }

    /// Take the exclusive lock over the whole file, waiting at most `wait`.
    pub fn take_exclusive_whole(data: &Path, wait: Duration) -> Result<RunLock, TakeError> {
        take_verified(data, 0, 0, libc::F_WRLCK, wait)
    }

    /// Whether this data folder's file system does OFD locks at all. Probes
    /// a temporary file made and removed within the call, never the lock
    /// file itself. True when the probe cannot run: nothing is proven, and
    /// other checks report a broken folder.
    pub fn supports_locks(data: &Path) -> bool {
        use std::os::unix::fs::OpenOptionsExt;
        if !data.is_absolute() {
            return true;
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|held| held.as_nanos())
            .unwrap_or(0);
        let path = data.join(format!(".run-locks-probe-{}-{nanos}", std::process::id()));
        let file = match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
            .mode(0o600)
            .open(&path)
        {
            Ok(file) => file,
            Err(_) => return true,
        };
        let supported = getlk(file.as_fd(), 0).is_ok();
        drop(file);
        let _ = std::fs::remove_file(&path);
        supported
    }
}

#[cfg(not(target_os = "linux"))]
mod other {
    use super::*;

    #[derive(Debug)]
    pub struct RunLock {
        _hidden: (),
    }

    /// Windows builds keep what main has: no kernel lock, always unsupported.
    pub fn take_shared(_data: &Path, _key: &str, _wait: Duration) -> Result<RunLock, TakeError> {
        Err(TakeError::Unsupported)
    }

    pub fn take_exclusive(_data: &Path, _key: &str) -> Result<RunLock, TakeError> {
        Err(TakeError::Unsupported)
    }

    pub fn take_exclusive_waiting(
        _data: &Path,
        _key: &str,
        _wait: Duration,
    ) -> Result<RunLock, TakeError> {
        Err(TakeError::Unsupported)
    }

    pub fn take_exclusive_whole(_data: &Path, _wait: Duration) -> Result<RunLock, TakeError> {
        Err(TakeError::Unsupported)
    }

    pub fn supports_locks(_data: &Path) -> bool {
        false
    }

    pub fn ensure_lock_dir(_data: &Path) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(target_os = "linux")]
pub use linux::{
    RunLock, ensure_lock_dir, hold_existing_leases, supports_locks, take_exclusive,
    take_exclusive_waiting, take_exclusive_whole, take_shared,
};
#[cfg(not(target_os = "linux"))]
pub use other::{
    RunLock, ensure_lock_dir, supports_locks, take_exclusive, take_exclusive_waiting,
    take_exclusive_whole, take_shared,
};

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn data_dir(label: &str) -> std::path::PathBuf {
        let mut base = std::env::temp_dir();
        base.push(format!(
            "wefton-run-locks-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    fn lock_file(data: &Path) -> std::path::PathBuf {
        data.join("locks").join("run-leases")
    }

    /// Whether `key` is free right now, through the live interface only.
    fn is_free(data: &Path, key: &str) -> bool {
        take_exclusive(data, key).is_ok()
    }

    #[test]
    fn offsets_are_stable_and_inside_62_bits() {
        let key = run_key("openai.codex", "host-abc");
        assert_eq!(byte_offset(&key), byte_offset(&key));
        assert!(byte_offset(&key) < (1_u64 << 62));
        assert_ne!(
            byte_offset(&run_key("openai.codex", "host-abc")),
            byte_offset(&run_key("openai.codex", "host-abd"))
        );
    }

    #[test]
    fn lock_file_is_made_once_private_and_reused() {
        use std::os::unix::fs::MetadataExt;
        let data = data_dir("file");
        let first = take_shared(&data, &run_key("r", "i"), Duration::from_secs(0)).unwrap();
        drop(first);
        let path = lock_file(&data);
        assert!(path.is_file());
        let meta = std::fs::symlink_metadata(&path).unwrap();
        assert_eq!(meta.mode() & 0o7777, 0o600);
        assert_eq!(meta.nlink(), 1);
        let dir_meta = std::fs::symlink_metadata(data.join("locks")).unwrap();
        assert_eq!(dir_meta.mode() & 0o777, 0o700);
        // Made once: a second take reuses the same file.
        let second = take_shared(&data, &run_key("r", "i"), Duration::from_secs(0)).unwrap();
        assert!(lock_file(&data).is_file());
        drop(second);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn uninstall_takes_only_existing_leases_without_changing_modes() {
        use std::os::unix::fs::PermissionsExt;
        let data = tempfile::tempdir().unwrap();
        let root = data.path();
        let locks = root.join("locks");
        assert!(hold_existing_leases(root).unwrap().is_none());
        assert!(!locks.exists());
        std::fs::create_dir(&locks).unwrap();
        let mode = std::fs::Permissions::from_mode(0o750);
        std::fs::set_permissions(&locks, mode.clone()).unwrap();
        assert!(hold_existing_leases(root).unwrap().is_none());
        assert!(!lock_file(root).exists());
        assert_eq!(
            locks.metadata().unwrap().permissions().mode() & 0o777,
            0o750
        );
        let seat = take_shared(root, "seat", Duration::ZERO).unwrap();
        std::fs::set_permissions(&locks, mode).unwrap();
        assert!(matches!(hold_existing_leases(root), Err(TakeError::Busy)));
        drop(seat);
        let hold = hold_existing_leases(root).unwrap().unwrap();
        assert_eq!(
            locks.metadata().unwrap().permissions().mode() & 0o777,
            0o750
        );
        assert!(matches!(
            take_shared(root, "seat", Duration::ZERO),
            Err(TakeError::Busy)
        ));
        drop(hold);
    }

    #[test]
    fn two_shared_coexist_exclusive_is_busy() {
        let data = data_dir("shared");
        let key = run_key("openai.codex", "host-abc");
        let first = take_shared(&data, &key, Duration::from_secs(0)).unwrap();
        let second = take_shared(&data, &key, Duration::from_secs(0)).unwrap();
        assert!(!is_free(&data, &key));
        assert!(is_free(&data, &run_key("openai.codex", "host-other")));
        let busy = take_exclusive(&data, &key);
        assert!(matches!(busy, Err(TakeError::Busy)));
        drop(first);
        assert!(!is_free(&data, &key));
        drop(second);
        assert!(is_free(&data, &key));
        // Free again: exclusive goes through at once.
        let held = take_exclusive(&data, &key).unwrap();
        assert!(!is_free(&data, &key));
        drop(held);
        assert!(is_free(&data, &key));
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn shared_waits_then_is_busy() {
        let data = data_dir("wait");
        let key = run_key("meta.muse", "host-abc");
        let _held = take_exclusive(&data, &key).unwrap();
        let start = std::time::Instant::now();
        let busy = take_shared(&data, &key, Duration::from_millis(200));
        assert!(matches!(busy, Err(TakeError::Busy)));
        assert!(start.elapsed() >= Duration::from_millis(200));
        drop(_held);
        take_shared(&data, &key, Duration::from_secs(0)).unwrap();
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn whole_file_excludes_bytes_and_bytes_exclude_whole() {
        let data = data_dir("whole");
        let key = run_key("openai.codex", "host-abc");
        let shared = take_shared(&data, &key, Duration::from_secs(0)).unwrap();
        assert!(matches!(
            take_exclusive_whole(&data, Duration::from_secs(0)),
            Err(TakeError::Busy)
        ));
        drop(shared);
        let whole = take_exclusive_whole(&data, Duration::from_secs(0)).unwrap();
        assert!(matches!(
            take_shared(&data, &key, Duration::from_secs(0)),
            Err(TakeError::Busy)
        ));
        assert!(matches!(take_exclusive(&data, &key), Err(TakeError::Busy)));
        drop(whole);
        take_shared(&data, &key, Duration::from_secs(0)).unwrap();
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn removed_lock_file_is_made_again_on_the_next_take() {
        let data = data_dir("remade");
        let key = run_key("openai.codex", "host-abc");
        let held = take_shared(&data, &key, Duration::from_secs(0)).unwrap();
        drop(held);
        std::fs::remove_file(lock_file(&data)).unwrap();
        // The file was removed externally; the next take makes it again.
        take_shared(&data, &key, Duration::from_secs(0)).unwrap();
        assert!(lock_file(&data).is_file());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn busy_sentence_names_runtime_install_and_both_languages() {
        use wefton_foundation::core_error::JsonValue;
        let error = install_busy_sentence(
            "openai.codex",
            "host-abc",
            BusySide::ExclusiveTaker,
            "wefton setup fetch --runtime openai.codex",
        );
        let detail = |name: &str| match error.details.get(name) {
            Some(JsonValue::String(text)) => text.clone(),
            other => panic!("{name} is not a string: {other:?}"),
        };
        assert_eq!(detail("reason"), "install_busy");
        assert_eq!(detail("runtime_id"), "openai.codex");
        assert_eq!(detail("install"), "host-abc");
        assert!(
            detail("message_zh_tw").contains("host-abc"),
            "{}",
            detail("message_zh_tw")
        );
        assert!(
            detail("manual_step").contains("wefton setup fetch --runtime openai.codex"),
            "{}",
            detail("manual_step")
        );
        assert!(
            detail("manual_step_zh_tw").contains("wefton setup fetch --runtime openai.codex"),
            "{}",
            detail("manual_step_zh_tw")
        );
        assert!(error.message.contains("openai.codex"));
    }
}
