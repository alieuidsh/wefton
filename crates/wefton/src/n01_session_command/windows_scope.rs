use super::{failure, io_failure};
use std::fs::{File, OpenOptions, TryLockError};
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::Path;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_host_state::fs_identity::{CheckedPathLease, check_file, checked_path};
use wefton_state_ports::filesystem::{EntryIdentity, EntryKind, PinnedEntry as _};

const NO_FOLLOW: u32 = 0x0020_0000; // FILE_FLAG_OPEN_REPARSE_POINT
const SHARE_READ_WRITE: u32 = 3; // Deliberately no FILE_SHARE_DELETE.
const LOCK_NAME: &str = ".wefton-windows-session.lock";

pub(super) struct LaunchScope {
    file: File,
    pin: CheckedPathLease,
    root: CheckedPathLease,
    identity: EntryIdentity,
}

impl LaunchScope {
    pub(super) fn acquire(root: &Path) -> Result<Self, WeftonError> {
        if root.as_os_str().is_empty() {
            return Err(crate::context_defaults::missing_data_dir());
        }
        wefton_host_state::core_synced_folders::assert_local_folder(root)?;
        let root_pin = checked_path(root, false)?;
        let identity = root_pin
            .identity()
            .filter(|entry| entry.kind == EntryKind::Directory)
            .ok_or_else(|| failure(ErrorCode::Forbidden, "invalid session data root", "EUNSAFE"))?;
        let path = root.join(LOCK_NAME);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(SHARE_READ_WRITE)
            .custom_flags(NO_FOLLOW)
            .open(&path)
            .map_err(io_failure)?;
        let scope = Self {
            file,
            pin: checked_path(&path, false)?,
            root: root_pin,
            identity,
        };
        scope.check()?;
        match scope.file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(failure(
                    ErrorCode::Conflict,
                    "a standalone Windows session owns this data root",
                    "windows_session_scope_locked",
                ));
            }
            Err(TryLockError::Error(error)) => return Err(io_failure(error)),
        }
        scope.check()?;
        Ok(scope)
    }

    pub(super) fn check(&self) -> Result<(), WeftonError> {
        self.root.check()?;
        check_file(&self.pin, &self.file)
    }

    pub(super) fn identity(&self) -> &EntryIdentity {
        &self.identity
    }
}
