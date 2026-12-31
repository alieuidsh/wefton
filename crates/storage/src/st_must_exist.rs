//! The data folder that must already exist.
//!
//! Steady-state opens (runner rounds, the maintenance pass, the end of a
//! turn, every command except first use, setup and restore) may create
//! folders BELOW the data root, never the root itself: only first use,
//! setup and restore create it. [`DataDirPin`] is the one way in: it holds
//! the root's open directory handle for as long as it lives, and every
//! folder creation below the root goes through [`DataDirPin::create_below`]:
//! the pin is checked first, then each missing level below it is created
//! one level at a time, so a gone root is an error and is never rebuilt.

use std::fs::File;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// Reason when the data folder is gone or another folder stands in its
/// place. The runner matches this exact string to end itself; the agents
/// crate has no dependency on this one, so the string is matched literally
/// there (see `DATA_DIR_GONE_REASON`).
pub const DATA_DIR_GONE: &str = "data_dir_gone";
/// Reason when the folder cannot be reached for the moment (a network disk,
/// a permission): not gone; the caller waits.
pub const DATA_DIR_UNREACHABLE: &str = "data_dir_unreachable";

fn reason_is(error: &WeftonError, reason: &str) -> bool {
    matches!(error.details.get("reason"), Some(JsonValue::String(have)) if have == reason)
}

/// Whether `error` reports a gone or replaced data folder.
pub fn is_data_dir_gone(error: &WeftonError) -> bool {
    reason_is(error, DATA_DIR_GONE)
}

/// Whether `error` reports a data folder that cannot be reached for the
/// moment.
pub fn is_data_dir_unreachable(error: &WeftonError) -> bool {
    reason_is(error, DATA_DIR_UNREACHABLE)
}

fn failure(code: ErrorCode, reason: &str, message: String) -> WeftonError {
    WeftonError {
        code,
        message,
        details: [("reason".to_owned(), JsonValue::String(reason.into()))].into(),
    }
}

fn gone() -> WeftonError {
    failure(
        ErrorCode::NotFound,
        DATA_DIR_GONE,
        "the data folder is gone; not creating it / 資料夾已消失，不會重建".into(),
    )
}

fn unreachable(error: &dyn std::fmt::Display) -> WeftonError {
    failure(
        ErrorCode::IoError,
        DATA_DIR_UNREACHABLE,
        format!("the data folder cannot be reached ({error}) / 暫時無法存取資料夾"),
    )
}

fn open_dir(path: &Path) -> std::io::Result<File> {
    #[cfg(windows)]
    {
        // A directory open on Windows needs FILE_FLAG_BACKUP_SEMANTICS;
        // without it every directory open fails with ERROR_ACCESS_DENIED.
        // Links are followed: a symlinked root pins through to its target.
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(windows::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS.0)
            .open(path)
    }
    #[cfg(not(windows))]
    {
        File::open(path)
    }
}

/// Opens `path`, which must already exist and be a folder. Nothing is
/// created: a missing path, or anything that is not a folder, is [`gone`];
/// any other failure (a permission, a network disk) is unreachable, not
/// gone.
pub fn open_must_exist_dir(path: &Path) -> Result<File, WeftonError> {
    let file = open_dir(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            return gone();
        }
        unreachable(&error)
    })?;
    match file.metadata() {
        Ok(metadata) if metadata.is_dir() => Ok(file),
        // Proven: something else stands at the path.
        Ok(_) => Err(gone()),
        // A failed stat proves nothing about absence: unreachable, not gone.
        Err(error) => Err(unreachable(&error)),
    }
}

/// What makes a folder this folder: device and inode on Unix, the volume
/// and file id on Windows, plus the birth time everywhere: a removed and
/// remade folder reuses the freed inode on some filesystems, so the inode
/// alone cannot tell a replacement. Times that change without replacing
/// the folder (modified, changed) are deliberately not part of this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirIdentity {
    device: u64,
    file: u64,
    birth_secs: u64,
    birth_nanos: u64,
}

fn birth_of(metadata: &std::fs::Metadata) -> (u64, u64) {
    metadata
        .created()
        .ok()
        .and_then(|birth| birth.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|age| (age.as_secs(), u64::from(age.subsec_nanos())))
        .unwrap_or((0, 0))
}

fn identity_of(file: &File) -> Result<DirIdentity, WeftonError> {
    let metadata = file
        .metadata()
        .map_err(|error| unreachable(&error as &dyn std::fmt::Display))?;
    if !metadata.is_dir() {
        return Err(gone());
    }
    let (birth_secs, birth_nanos) = birth_of(&metadata);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(DirIdentity {
            device: metadata.dev(),
            file: metadata.ino(),
            birth_secs,
            birth_nanos,
        })
    }
    #[cfg(windows)]
    {
        let info = winapi_util::file::information(file)
            .map_err(|error| unreachable(&error as &dyn std::fmt::Display))?;
        Ok(DirIdentity {
            device: info.volume_serial_number(),
            file: info.file_index(),
            birth_secs,
            birth_nanos,
        })
    }
    #[cfg(not(any(unix, windows)))]
    {
        // No file identity there; the open above still detects a gone folder.
        let _ = metadata;
        Ok(DirIdentity {
            device: 0,
            file: 0,
            birth_secs,
            birth_nanos,
        })
    }
}

#[derive(Debug)]
struct PinInner {
    path: PathBuf,
    identity: DirIdentity,
    /// The open directory handle, held for as long as the pin lives. On
    /// Unix it keeps the unlinked inode from being reused and exposes the
    /// removal as `nlink == 0`; on Windows it keeps the file id from being
    /// reused while the pin compares identities.
    dir: File,
}

/// The data folder a process serves, pinned when the folder already holds
/// state: the path, the identity [`open_must_exist_dir`] saw, and the
/// folder's open handle, held for as long as the pin lives.
/// [`DataDirPin::check`] proves the same folder is still there; anything
/// else in its place is gone. [`DataDirPin::create_below`] is the one way
/// to make anything below the folder.
#[derive(Debug, Clone)]
pub struct DataDirPin {
    inner: Arc<PinInner>,
}

/// Pins `path` as the folder that must keep existing. Fails when it is
/// already gone or unreachable; creates nothing.
pub fn pin_data_dir(path: &Path) -> Result<DataDirPin, WeftonError> {
    let file = open_must_exist_dir(path)?;
    pin_open_dir(path, file)
}

/// Open the data directory without following its final component, and
/// share that same descriptor with the record store and filesystem sweeps.
#[cfg(target_os = "linux")]
pub fn pin_retention_data_dir(
    path: &Path,
) -> Result<(DataDirPin, wefton_foundation::retention_dir::RetentionDir), WeftonError> {
    let root = wefton_foundation::retention_dir::RetentionDir::open(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            gone()
        } else {
            unreachable(&error)
        }
    })?;
    let file = root
        .file()
        .try_clone()
        .map_err(|error| unreachable(&error))?;
    Ok((pin_open_dir(path, file)?, root))
}

fn pin_open_dir(path: &Path, file: File) -> Result<DataDirPin, WeftonError> {
    let identity = identity_of(&file)?;
    Ok(DataDirPin {
        inner: Arc::new(PinInner {
            path: path.to_path_buf(),
            identity,
            dir: file,
        }),
    })
}

impl DataDirPin {
    #[cfg(target_os = "linux")]
    pub(crate) fn retention_dir(
        &self,
    ) -> Result<wefton_foundation::retention_dir::RetentionDir, WeftonError> {
        self.check()?;
        self.inner
            .dir
            .try_clone()
            .and_then(wefton_foundation::retention_dir::RetentionDir::from_file)
            .map_err(|error| unreachable(&error))
    }

    /// Compare a filesystem boundary with this held directory handle.
    #[cfg(any(windows, target_os = "linux"))]
    pub fn matches_boundary(
        &self,
        identity: &wefton_state_ports::filesystem::EntryIdentity,
    ) -> bool {
        identity.kind == wefton_state_ports::filesystem::EntryKind::Directory
            && identity.device == self.inner.identity.device
            && identity.inode == self.inner.identity.file
    }

    /// The pinned path, as passed to [`pin_data_dir`].
    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// Re-checks that the pinned path is still the same folder. Gone, or
    /// another folder in its place, is [`DATA_DIR_GONE`]; a folder that
    /// cannot be reached for the moment is [`DATA_DIR_UNREACHABLE`].
    /// Nothing is created and nothing is written.
    ///
    /// Only a proven absence is gone: the held handle reading `nlink == 0`
    /// on Unix (or zero links on Windows, where a delete-pending folder
    /// still resolves but refuses a fresh open), the path no longer
    /// resolving, or another identity at the path. Every other failure is
    /// unreachable.
    pub fn check(&self) -> Result<(), WeftonError> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            match self.inner.dir.metadata() {
                Ok(metadata) if metadata.nlink() == 0 => return Err(gone()),
                Ok(_) => {}
                Err(error) => return Err(unreachable(&error)),
            }
        }
        #[cfg(windows)]
        {
            match winapi_util::file::information(&self.inner.dir) {
                Ok(info) if info.number_of_links() == 0 => return Err(gone()),
                Ok(_) => {}
                Err(error) => return Err(unreachable(&error)),
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            if let Err(error) = self.inner.dir.metadata() {
                return Err(unreachable(&error));
            }
        }
        let file = open_must_exist_dir(&self.inner.path)?;
        if identity_of(&file)? == self.inner.identity {
            Ok(())
        } else {
            Err(gone())
        }
    }

    /// Creates `dir` and any missing level between the pinned root and
    /// `dir`, like `create_dir_all` except the root itself: the pin is
    /// checked first, and a `dir` outside the root (or reaching through
    /// `..`) is refused. Single-level creates cannot rebuild a missing
    /// parent, so a root that vanishes meanwhile ends the call with
    /// [`gone`] instead of remaking anything above. This is the one way to
    /// make anything below the data folder for a process that did not
    /// start with an empty one.
    ///
    /// A root replaced by another folder between the check and a create is
    /// not detected here; the runner's round check, which compares
    /// identities, ends the runner at the next round.
    pub fn create_below(&self, dir: &Path) -> Result<(), WeftonError> {
        self.check()?;
        let root = &self.inner.path;
        if dir == root {
            return Ok(());
        }
        let outside = || {
            failure(
                ErrorCode::InvalidInput,
                "data_dir_escape",
                format!(
                    "refusing to create {} outside the data folder {} / 拒絕在資料夾 {} 外建立 {}",
                    dir.display(),
                    root.display(),
                    root.display(),
                    dir.display()
                ),
            )
        };
        let relative = dir.strip_prefix(root).map_err(|_| outside())?;
        if relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
        {
            return Err(outside());
        }
        let mut current = root.clone();
        for component in relative.components() {
            current.push(component.as_os_str());
            match create_owner_only_dir(&current) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    if !current.is_dir() {
                        return Err(failure(
                            ErrorCode::IoError,
                            "data_dir_blocked",
                            format!(
                                "the data folder holds {} which is not a folder / 資料夾中的 {} 不是資料夾",
                                current.display(),
                                current.display()
                            ),
                        ));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Err(gone());
                }
                Err(error) => {
                    return Err(unreachable(&error));
                }
            }
        }
        Ok(())
    }
}

fn create_owner_only_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reason_of(error: &WeftonError) -> Option<&str> {
        match error.details.get("reason") {
            Some(JsonValue::String(reason)) => Some(reason),
            _ => None,
        }
    }

    fn pin_of(root: &Path) -> DataDirPin {
        pin_data_dir(root).unwrap()
    }

    #[test]
    fn missing_root_is_gone_and_creates_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        assert_eq!(
            reason_of(&pin_data_dir(&root).unwrap_err()),
            Some(DATA_DIR_GONE)
        );
        assert!(!root.exists());
        std::fs::create_dir(&root).unwrap();
        let pin = pin_of(&root);
        std::fs::remove_dir_all(&root).unwrap();
        let error = pin
            .create_below(&root.join("projects").join("p"))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(reason_of(&error), Some(DATA_DIR_GONE));
        assert!(!root.exists());
        assert_eq!(
            open_must_exist_dir(&root).unwrap_err().code,
            ErrorCode::NotFound
        );
        assert_eq!(
            reason_of(&pin_data_dir(&root).unwrap_err()),
            Some(DATA_DIR_GONE)
        );
    }

    #[test]
    fn missing_levels_below_an_existing_root_are_created() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        std::fs::create_dir(&root).unwrap();
        let pin = pin_of(&root);
        pin.create_below(&root.join("projects").join("p")).unwrap();
        assert!(root.join("projects").join("p").is_dir());
        pin.create_below(&root).unwrap();
        assert!(root.join("projects").join("p").is_dir());
    }

    #[test]
    fn target_outside_the_root_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        std::fs::create_dir(&root).unwrap();
        let pin = pin_of(&root);
        let error = pin
            .create_below(&temp.path().join("elsewhere"))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(!temp.path().join("elsewhere").exists());
    }

    #[test]
    fn dotdot_below_the_root_is_refused_and_creates_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        std::fs::create_dir(&root).unwrap();
        let pin = pin_of(&root);
        let escape = root.join("..").join("escaped");
        let error = pin.create_below(&escape).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(reason_of(&error), Some("data_dir_escape"));
        assert!(!temp.path().join("escaped").exists());
    }

    #[test]
    fn file_in_the_path_is_an_error_not_a_follow() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("projects"), b"x").unwrap();
        let pin = pin_of(&root);
        let error = pin
            .create_below(&root.join("projects").join("p"))
            .unwrap_err();
        assert_eq!(reason_of(&error), Some("data_dir_blocked"));
    }

    #[test]
    fn pin_accepts_the_same_folder_and_rejects_a_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("data");
        std::fs::create_dir(&root).unwrap();
        let pin = pin_data_dir(&root).unwrap();
        pin.check().unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::create_dir(&root).unwrap();
        assert_eq!(reason_of(&pin.check().unwrap_err()), Some(DATA_DIR_GONE));
        assert!(root.read_dir().unwrap().next().is_none());
    }

    /// The pin holds the folder's open handle for as long as it lives:
    /// after the folder is removed, one of this process's file descriptors
    /// still points at the deleted folder. Without the held handle the
    /// kernel reuses the freed inode (and the birth time is (0, 0) where
    /// `created()` is unsupported), so a remade folder reads as the same
    /// one and the replacement check passes wrongly.
    #[cfg(target_os = "linux")]
    #[test]
    fn pin_holds_the_folder_open() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("data");
        std::fs::create_dir(&root).unwrap();
        let pin = pin_data_dir(&root).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(reason_of(&pin.check().unwrap_err()), Some(DATA_DIR_GONE));
        let prefix = root.to_string_lossy().into_owned();
        let mut held = false;
        for entry in std::fs::read_dir("/proc/self/fd").unwrap() {
            // Entries may vanish mid-iteration when other tests run beside
            // this one; a vanishing fd is never our held-open pin.
            let Ok(entry) = entry else {
                continue;
            };
            let Ok(link) = std::fs::read_link(entry.path()) else {
                continue;
            };
            if link.to_string_lossy().starts_with(&prefix) {
                held = true;
            }
        }
        assert!(
            held,
            "the pin must keep an open handle to the removed folder"
        );
    }

    #[test]
    fn unreachable_folder_is_not_gone() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        std::fs::create_dir(&root).unwrap();
        let pin = pin_data_dir(&root).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o000)).unwrap();
            let result = pin.check();
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
            // A superuser opens anything: then there is nothing to assert.
            let Err(error) = result else {
                return;
            };
            assert_eq!(reason_of(&error), Some(DATA_DIR_UNREACHABLE));
        }
        #[cfg(not(unix))]
        {
            let _ = pin;
        }
    }
}
