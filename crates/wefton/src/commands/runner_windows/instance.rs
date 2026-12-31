//! The one-runner-per-project lock. The runner holds an exclusive lock on
//! `<data>\locks\runner-<project>.lock` for its whole life; the kernel drops it
//! when the process ends, so a lock left by a crashed runner never holds.
use std::fs::{File, OpenOptions, TryLockError};
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::Path;
use std::time::Duration;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

const NO_FOLLOW: u32 = 0x0020_0000; // FILE_FLAG_OPEN_REPARSE_POINT
const SHARE_READ_WRITE: u32 = 3; // No FILE_SHARE_DELETE: the file cannot be swapped while held.
/// A status reader holds the lock while it reconciles a stopped runner's
/// record and turns; a starting runner retries this long (2 s) before it
/// decides another runner holds it.
const ACQUIRE_ATTEMPTS: u32 = 80;
const ACQUIRE_PAUSE: Duration = Duration::from_millis(25);

fn failure(message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: message.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

fn open(path: &Path, create: bool) -> Result<Option<File>, WeftonError> {
    let opened = OpenOptions::new()
        .read(true)
        .write(true)
        .create(create)
        .truncate(false)
        .share_mode(SHARE_READ_WRITE)
        .custom_flags(NO_FOLLOW)
        .open(path);
    let file = match opened {
        Ok(file) => file,
        Err(error) if !create && error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(failure(
                &format!(
                    "the runner lock could not be opened: {error} / 無法開啟執行器鎖：{error}"
                ),
                "runner_lock_unavailable",
            ));
        }
    };
    let meta = file.metadata().map_err(|error| {
        failure(
            &format!("the runner lock could not be read: {error} / 無法讀取執行器鎖：{error}"),
            "runner_lock_unavailable",
        )
    })?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(failure(
            "the runner lock is not a plain file / 執行器鎖不是一般檔案",
            "runner_lock_unsafe",
        ));
    }
    Ok(Some(file))
}

pub(super) struct RunnerLock {
    _file: File,
}

impl RunnerLock {
    /// Observe a live runner without creating its lock file.
    pub(super) fn is_held(path: &Path) -> Result<bool, WeftonError> {
        open(path, false)?.map_or(Ok(false), |file| {
            Self::try_take(file).map(|lock| lock.is_none())
        })
    }

    /// `None` when another process holds the lock. Through the pin: a
    /// gone or replaced data folder fails instead of being rebuilt for
    /// the lock.
    pub(super) fn acquire(
        pin: &wefton_storage::st_must_exist::DataDirPin,
        path: &Path,
    ) -> Result<Option<Self>, WeftonError> {
        if let Some(parent) = path.parent() {
            pin.create_below(parent)?;
        }
        let file = open(path, true)?.ok_or_else(|| {
            failure(
                "the runner lock could not be created / 無法建立執行器鎖",
                "runner_lock_unavailable",
            )
        })?;
        for attempt in 0..ACQUIRE_ATTEMPTS {
            match file.try_lock() {
                Ok(()) => return Ok(Some(Self { _file: file })),
                Err(TryLockError::WouldBlock) => {
                    if attempt + 1 < ACQUIRE_ATTEMPTS {
                        std::thread::sleep(ACQUIRE_PAUSE);
                    }
                }
                Err(TryLockError::Error(error)) => {
                    return Err(failure(
                        &format!(
                            "the runner lock could not be taken: {error} / 無法取得執行器鎖：{error}"
                        ),
                        "runner_lock_unavailable",
                    ));
                }
            }
        }
        Ok(None)
    }
}

impl RunnerLock {
    /// Takes the lock once, without waiting: `Some` (held until dropped) when
    /// no runner holds it, `None` when another process does.
    pub(super) fn try_hold(
        pin: &wefton_storage::st_must_exist::DataDirPin,
        path: &Path,
    ) -> Result<Option<Self>, WeftonError> {
        let Some(file) = open(path, false)? else {
            // No runner ever ran here: create the lock the same way a runner does.
            return Self::acquire(pin, path);
        };
        Self::try_take(file)
    }

    fn try_take(file: File) -> Result<Option<Self>, WeftonError> {
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(failure(
                &format!(
                    "the runner lock could not be checked: {error} / 無法檢查執行器鎖：{error}"
                ),
                "runner_lock_unavailable",
            )),
        }
    }
}
