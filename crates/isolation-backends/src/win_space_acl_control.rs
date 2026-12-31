//! An owner-only folder directly under the data directory, used for install records (the
//! process-container probe record). Every access goes through the pinned, no-follow handles of
//! the ledger store: each path component is opened relative to its parent handle without
//! following links, a reparse point (link, junction) anywhere is refused, a file with more
//! than one link is refused, and the folder and the file must be owner-only (owner = this
//! user, protected DACL, allow entries only for this user, SYSTEM and Administrators). All
//! checks are made on the handle that is then used, never on a path.

use super::store::ControlStore;
use super::{ErrorCode, WeftonError};
use std::path::Path;

pub(crate) struct ControlDir {
    store: ControlStore,
}

/// An exclusive lock on a file in a [`ControlDir`], released when dropped (or when the
/// process ends).
pub(crate) struct ControlLock {
    _file: std::fs::File,
}

fn absent(error: &WeftonError) -> bool {
    error.code == ErrorCode::NotFound
}

impl ControlDir {
    /// Opens `<data_root>\<name>`, creating it owner-only when `create` is set; `None` when
    /// it (or the data root) is absent and `create` is not set.
    pub(crate) fn open(
        data_root: &Path,
        name: &str,
        create: bool,
    ) -> Result<Option<Self>, WeftonError> {
        Ok(ControlStore::open_named(data_root, name, create)?.map(|store| Self { store }))
    }

    /// The bytes of `file` (at most `max`), or `None` when it is absent. Refused when the file
    /// is linked, not owner-only, read-only, held open by someone who does not share delete,
    /// or larger than `max`.
    pub(crate) fn read(&self, file: &str, max: u64) -> Result<Option<Vec<u8>>, WeftonError> {
        match self.store.read_removable(file, max) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if absent(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Replaces `file` atomically (owner-only temporary file, flushed, renamed over the name;
    /// a link at the name is replaced, never followed).
    pub(crate) fn replace(&self, file: &str, bytes: &[u8]) -> Result<(), WeftonError> {
        self.store.replace(file, bytes)
    }

    /// Deletes `file`; `false` when it was absent.
    pub(crate) fn remove(&self, file: &str) -> Result<bool, WeftonError> {
        match self.store.remove_removable(file) {
            Ok(()) => Ok(true),
            Err(error) if absent(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Takes the exclusive lock on `file` without waiting; `None` when another process holds
    /// it.
    #[allow(unsafe_code)]
    pub(crate) fn try_lock(&self, file: &str) -> Result<Option<ControlLock>, WeftonError> {
        use std::os::windows::io::AsRawHandle as _;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Storage::FileSystem::{
            LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
        };
        use windows::Win32::System::IO::OVERLAPPED;
        let lock = self.store.lock_file_named(file)?;
        let mut overlapped = OVERLAPPED::default();
        // SAFETY: the handle is live for the call and `overlapped` is a valid out-pointer.
        let taken = unsafe {
            LockFileEx(
                HANDLE(lock.as_raw_handle()),
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                None,
                1,
                0,
                &mut overlapped,
            )
        }
        .is_ok();
        Ok(taken.then_some(ControlLock { _file: lock }))
    }
}
