use std::collections::BTreeMap;
use std::path::Path;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};

/// A refused entry, rendered with its checked name and without reading its contents or target.
#[derive(Clone, Copy)]
pub enum PathRefusal {
    Changed,
    Link,
    HardLink,
    Special,
    FileRequired,
    DirectoryRequired,
    Invalid,
    Mount,
    Owner,
    Mode,
}

impl PathRefusal {
    pub fn at(self, path: &Path) -> WeftonError {
        let (cause, en, zh) = match self {
            Self::Changed => ("changed", "the entry changed", "項目已變更"),
            Self::Link => ("link", "symbolic links are refused", "不允許符號連結"),
            Self::HardLink => ("hard_link", "hard links are refused", "不允許硬連結"),
            Self::Special => (
                "special_file",
                "a special file is refused",
                "不允許特殊檔案",
            ),
            Self::FileRequired => (
                "file_required",
                "a regular file is required",
                "必須是一般檔案",
            ),
            Self::DirectoryRequired => (
                "directory_required",
                "a directory is required",
                "必須是目錄",
            ),
            Self::Invalid => ("invalid_path", "this path is not allowed", "不允許此路徑"),
            Self::Mount => ("mount", "the mount boundary changed", "掛載邊界已變更"),
            Self::Owner => (
                "foreign_owner",
                "the entry belongs to another user",
                "項目由其他使用者擁有",
            ),
            Self::Mode => ("mode", "the permissions are unsafe", "權限不安全"),
        };
        let held = wefton_foundation::redact::held_value_registry();
        let raw = path.to_string_lossy();
        let scrubbed = wefton_foundation::redact::scrub_secrets(&raw, &held);
        let mut single_line = String::new();
        if scrubbed == raw {
            for ch in scrubbed.chars() {
                if ch.is_control()
                    || matches!(ch, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                {
                    single_line.extend(ch.escape_debug());
                } else {
                    single_line.push(ch);
                }
            }
        } else {
            single_line.push_str("[path hidden / 路徑已隱藏]");
        }
        let path = if single_line.chars().count() > 512 {
            let tail: Vec<_> = single_line.chars().rev().take(511).collect();
            format!("…{}", tail.into_iter().rev().collect::<String>())
        } else {
            single_line
        };
        wefton_error(
            ErrorCode::Forbidden,
            &format!("filesystem boundary refused '{path}': {en} / 檔案系統邊界拒絕此路徑：{zh}"),
            &BTreeMap::from([
                ("reason".into(), JsonValue::String("EUNSAFE".into())),
                ("cause".into(), JsonValue::String(cause.into())),
                ("path".into(), JsonValue::String(path)),
            ]),
            &held,
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryIdentity {
    pub device: u64,
    pub inode: u64,
    pub birth_time: std::time::SystemTime,
    pub kind: crate::filesystem::EntryKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcquisitionRequest {
    pub registered_source: std::path::PathBuf,
    pub authorized_identity: crate::filesystem::EntryIdentity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseOptions {
    pub allow_missing: bool,
    pub directory: bool,
}

pub trait PinnedEntry: Send + Sync {
    fn identity(&self) -> Option<crate::filesystem::EntryIdentity>;
    fn check(&self) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn check_parents(&self) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn close(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError>;
}

pub trait RenameDestination: Send + Sync {}

pub trait OwnedEntry: crate::filesystem::RenameDestination + Send + Sync {
    fn identity(&self) -> crate::filesystem::EntryIdentity;
    /// Read the owned file through the same checked identity, up to a limit.
    fn read_bounded(
        &self,
        _max_bytes: usize,
    ) -> Result<Vec<u8>, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "owned file read unavailable".into(),
            details: Default::default(),
        })
    }
    fn file_metadata(
        &self,
    ) -> Result<(std::time::SystemTime, u64), wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "owned file metadata unavailable".into(),
            details: Default::default(),
        })
    }
    fn write(
        &mut self,
        _bytes: &[u8],
        _permissions: u32,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn rename(
        &mut self,
        _destination: &mut dyn crate::filesystem::RenameDestination,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;

    fn sync(&mut self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::wefton_error(
            wefton_foundation::core_error::ErrorCode::Unsupported,
            "owned entry durability sync is unavailable",
            &Default::default(),
            &wefton_foundation::redact::held_value_registry(),
        ))
    }
    fn remove(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError>;
}

/// An adapter-owned lock kept alive until the sandbox takes ownership.
pub type ScratchLock = Box<dyn std::any::Any + Send>;

/// Only a test child installs this hook. A short write and a complete write
/// can then be interrupted independently, without adding a release switch.
#[cfg(feature = "test-setup-write")]
pub static SETUP_WRITE: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Stage beside a setup destination. A stage is never input to a later
/// invocation. Only the creator can remove it, through the owned entry.
pub fn setup_stage(
    boundary: &dyn FilesystemBoundary,
    folder: &Path,
    bytes: &[u8],
) -> Result<(std::path::PathBuf, Box<dyn OwnedEntry>), WeftonError> {
    use wefton_foundation::core_ids::{new_id, opaque_id_text};
    let id = new_id("stage")?;
    let relative = folder.join(format!(".wefton-setup-{}.tmp", opaque_id_text(&id)));
    let initial = bytes;
    #[cfg(feature = "test-setup-write")]
    let initial = if SETUP_WRITE.get().is_some() {
        &bytes[..bytes.len() / 2]
    } else {
        initial
    };
    let mut entry = boundary.create_file(&relative, initial, 0o600)?;
    #[cfg(feature = "test-setup-write")]
    if let Some(point) = SETUP_WRITE.get() {
        point();
        entry.write(bytes, 0o600)?;
        point();
    }
    if let Err(error) = entry.sync() {
        let _ = entry.remove();
        return Err(error);
    }
    #[cfg(feature = "test-setup-write")]
    if let Some(point) = SETUP_WRITE.get() {
        point();
    }
    Ok((relative, entry))
}

pub fn rename_setup(
    entry: &mut dyn OwnedEntry,
    destination: &mut dyn RenameDestination,
) -> Result<(), WeftonError> {
    entry.rename(destination)?;
    #[cfg(feature = "test-setup-write")]
    if let Some(point) = SETUP_WRITE.get() {
        point();
    }
    Ok(())
}

/// The rename is the commit point, followed by the parent directory sync.
pub fn publish_setup(
    boundary: &dyn FilesystemBoundary,
    folder: &Path,
    bytes: &[u8],
    destination: &mut dyn RenameDestination,
) -> Result<Box<dyn OwnedEntry>, WeftonError> {
    let (_, mut staged) = setup_stage(boundary, folder, bytes)?;
    if let Err(error) = rename_setup(staged.as_mut(), destination) {
        let _ = staged.remove();
        return Err(error);
    }
    staged.sync()?;
    Ok(staged)
}

pub trait FilesystemBoundary: Send + Sync {
    fn identity(&self) -> crate::filesystem::EntryIdentity;
    fn validate_for_launch(&self) -> Result<(), wefton_foundation::core_error::WeftonError>;
    #[cfg(target_os = "linux")]
    fn verify_private_root(&self) -> Result<(), WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "Private directory validation is unavailable".into(),
            details: Default::default(),
        })
    }
    fn lease(
        &self,
        _relative: &std::path::Path,
        _options: &crate::filesystem::LeaseOptions,
    ) -> Result<Box<dyn crate::filesystem::PinnedEntry>, wefton_foundation::core_error::WeftonError>;
    fn stat(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Option<crate::filesystem::EntryIdentity>, wefton_foundation::core_error::WeftonError>;
    fn list(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Vec<std::path::PathBuf>, wefton_foundation::core_error::WeftonError>;
    fn list_entries(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Vec<crate::filesystem::ListedEntry>, wefton_foundation::core_error::WeftonError>
    {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "list_entries is unsupported".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn read(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Vec<u8>, wefton_foundation::core_error::WeftonError>;
    fn read_bounded(
        &self,
        _relative: &std::path::Path,
        _max_bytes: usize,
    ) -> Result<Vec<u8>, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Bounded reads are unsupported".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    /// Open a file for piece-by-piece reads, so a large file is never held
    /// whole. The default reads it whole; adapters that can stream override
    /// it. Callers re-check the entry after the copy, as with `read`.
    fn open_read(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Box<dyn std::io::Read>, wefton_foundation::core_error::WeftonError> {
        let bytes = self.read(_relative)?;
        Ok(Box::new(std::io::Cursor::new(bytes)))
    }
    fn create_file(
        &self,
        _relative: &std::path::Path,
        _bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn crate::filesystem::OwnedEntry>, wefton_foundation::core_error::WeftonError>;
    /// `create_file` with content that is read as it is written, so that a large file is
    /// never held whole. Answers the number of bytes written.
    fn create_file_from(
        &self,
        relative: &std::path::Path,
        source: &mut dyn std::io::Read,
        permissions: u32,
    ) -> Result<
        (Box<dyn crate::filesystem::OwnedEntry>, u64),
        wefton_foundation::core_error::WeftonError,
    > {
        let mut bytes = Vec::new();
        source.read_to_end(&mut bytes).map_err(|error| {
            wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IoError,
                message: format!("content cannot be read: {error}"),
                details: std::collections::BTreeMap::new(),
            }
        })?;
        let length = bytes.len() as u64;
        Ok((self.create_file(relative, &bytes, permissions)?, length))
    }
    /// Size and SHA-256 (hex) of a file of at most `max_bytes`, without holding it whole
    /// where the adapter can.
    fn digest_file(
        &self,
        relative: &std::path::Path,
        max_bytes: u64,
    ) -> Result<(u64, String), wefton_foundation::core_error::WeftonError> {
        let cap = usize::try_from(max_bytes).unwrap_or(usize::MAX);
        let bytes = self.read_bounded(relative, cap)?;
        Ok((bytes.len() as u64, wefton_foundation::sha256_hex(&bytes)))
    }
    fn replace_log_bounded(
        &self,
        _relative: &std::path::Path,
        _bytes: &[u8],
        _truncated: bool,
        _job_bytes: usize,
        _max_runs: usize,
        _timeout: std::time::Duration,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "bounded log replace unavailable".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    "replace_log_bounded_unavailable".to_string(),
                ),
            )]),
        })
    }
    fn read_logs_bounded(
        &self,
        _relative: &std::path::Path,
        _max_bytes: usize,
        _max_runs: usize,
        _timeout: std::time::Duration,
    ) -> Result<Option<(Vec<u8>, bool)>, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "bounded log read unavailable".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    "read_logs_bounded_unavailable".to_string(),
                ),
            )]),
        })
    }
    fn create_directory(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Box<dyn crate::filesystem::OwnedEntry>, wefton_foundation::core_error::WeftonError>;
    fn create_private_directory(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Box<dyn crate::filesystem::OwnedEntry>, wefton_foundation::core_error::WeftonError>
    {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "create_private_directory is unsupported".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn restrict_directory_to_owner(
        &self,
        _relative: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "restrict_directory_to_owner is unsupported".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }

    /// Flush a directory created through this boundary, so entries added
    /// below it survive a power loss. File syncs flush only the file's own
    /// parent, so a directory that holds nothing but subdirectories (no file
    /// directly inside it) needs this call of its own.
    fn sync_directory(
        &self,
        _relative: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "sync_directory is unsupported".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }

    fn set_read_only(
        &self,
        _relative: &std::path::Path,
        _readonly: bool,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "set_read_only is unsupported".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn read_link(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Option<std::path::PathBuf>, wefton_foundation::core_error::WeftonError>;
    fn create_symlink(
        &self,
        _relative: &std::path::Path,
        _target: &std::path::Path,
        _directory: bool,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn remove_link(
        &self,
        _relative: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn remove_tree(
        &self,
        _relative: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    /// Empty a throw-away folder that an agent wrote, so that removing it
    /// cannot fail on what was left there: unreadable or read-only folders,
    /// hard links, pipes, sockets, deep nesting. No link is followed. The
    /// folder itself stays; where `remove_tree` needs no help, nothing is done.
    fn empty_disposable_tree(
        &self,
        _relative: &std::path::Path,
        _expected: &EntryIdentity,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
    /// Clear this acquired review scratch directory through its handle.
    /// Linux returns the exclusive lock to pass to the sandbox. Windows
    /// callers hold their review lock and verify Job closure before calling.
    fn clear_review_scratch(
        &self,
        _deadline: std::time::Instant,
    ) -> Result<Option<ScratchLock>, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Review scratch cleanup is unsupported".into(),
            details: Default::default(),
        })
    }
    /// Take the sandbox's existing turn lock without clearing the directory.
    #[cfg(target_os = "linux")]
    fn lock_review_scratch(&self) -> Result<ScratchLock, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "Review scratch locking is unsupported".into(),
            details: Default::default(),
        })
    }
    /// Retire one verified entry. Hosts that stage before unlink must
    /// use exactly the caller's private, journaled name. On replay only
    /// that name is eligible. Atomic adapters need no intermediate name.
    fn retire_entry(
        &self,
        source: Option<&Path>,
        stage: &Path,
        expected: &EntryIdentity,
        modified: Option<std::time::SystemTime>,
        owner: &str,
    ) -> Result<(), WeftonError> {
        let path = source.unwrap_or(stage);
        if expected.kind == EntryKind::Directory {
            if !self.remove_tree_expect(path, expected)? {
                return Err(PathRefusal::Changed.at(path));
            }
            Ok(())
        } else {
            let entry = self.acquire_owned(path, expected, owner)?;
            if let Some(at) = modified
                && entry.file_metadata()?.0 != at
            {
                return Err(PathRefusal::Changed.at(path));
            }
            entry.remove()
        }
    }
    fn remove_tree_expect(
        &self,
        _relative: &std::path::Path,
        _expected: &crate::filesystem::EntryIdentity,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Identity-checked tree removal is unsupported".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn acquire_owned(
        &self,
        _relative: &std::path::Path,
        _expected: &crate::filesystem::EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn crate::filesystem::OwnedEntry>, wefton_foundation::core_error::WeftonError>;
    fn new_child_destination(
        &self,
        _relative: &std::path::Path,
    ) -> Result<
        Box<dyn crate::filesystem::RenameDestination>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn new_rename_destination(
        &self,
        _relative: &std::path::Path,
    ) -> Result<
        Box<dyn crate::filesystem::RenameDestination>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Contained rename destinations are unsupported".into(),
            details: std::collections::BTreeMap::new(),
        })
    }
    /// Stream one page of names in a pinned directory. The visitor
    /// returns false after consuming its last entry. Zero means EOF or
    /// start, all other positions are opaque to callers.
    fn visit_names(
        &self,
        relative: &Path,
        after: u64,
        limit: usize,
        visit: &mut dyn FnMut(&std::ffi::OsStr) -> Result<bool, WeftonError>,
    ) -> Result<u64, WeftonError> {
        let offset = usize::try_from(after).map_err(|_| PathRefusal::Invalid.at(relative))?;
        let names = self.list_entries_bounded(relative, 131_072, 32 * 1024 * 1024)?;
        for (index, entry) in names.iter().enumerate().skip(offset) {
            if index - offset >= limit {
                return Ok(index as u64);
            }
            if !visit(entry.name.as_os_str())? {
                return Ok(index as u64 + 1);
            }
        }
        Ok(0)
    }
    fn list_entries_bounded(
        &self,
        _relative: &std::path::Path,
        _max_entries: usize,
        _max_name_bytes: usize,
    ) -> Result<Vec<crate::filesystem::ListedEntry>, wefton_foundation::core_error::WeftonError>
    {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "bounded patch inventory unavailable".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    "patch_inventory_unavailable".to_string(),
                ),
            )]),
        })
    }
    /// Sample regular-file metadata inside the pinned directory. Stop at
    /// any limit, including entries that yield no file metadata.
    fn list_file_metadata_bounded(
        &self,
        _relative: &std::path::Path,
        _max_entries: usize,
        _max_name_bytes: usize,
        _time_budget: std::time::Duration,
    ) -> Result<ListedFiles, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "bounded file inventory unavailable".into(),
            details: Default::default(),
        })
    }
    fn close(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn file_mode(
        &self,
        _relative: &std::path::Path,
        _expected: &crate::filesystem::EntryIdentity,
    ) -> Result<u32, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "file mode unavailable".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    "file_mode_unavailable".to_string(),
                ),
            )]),
        })
    }
}

pub trait DisposableCopyCleanup: Send + Sync {
    fn release(&mut self) -> Result<(), wefton_foundation::core_error::WeftonError>;
}

pub struct DisposableCopy {
    _path: std::path::PathBuf,
    _cleanup: Box<dyn crate::filesystem::DisposableCopyCleanup>,
}

struct ReleasedCopy;
impl DisposableCopyCleanup for ReleasedCopy {
    fn release(&mut self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
}

impl Drop for DisposableCopy {
    fn drop(&mut self) {
        let _ = self._cleanup.release();
    }
}

pub fn disposable_copy(
    _path: std::path::PathBuf,
    _cleanup: Box<dyn crate::filesystem::DisposableCopyCleanup>,
) -> crate::filesystem::DisposableCopy {
    DisposableCopy { _path, _cleanup }
}

pub fn disposable_copy_path(_copy: &crate::filesystem::DisposableCopy) -> &std::path::Path {
    &_copy._path
}

pub fn release_disposable_copy(
    _copy: &mut crate::filesystem::DisposableCopy,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    _copy._cleanup.release()?;
    _copy._cleanup = Box::new(ReleasedCopy);
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialFileMetadata {
    pub size: u64,
    pub mode: u32,
    pub owner_uid: u32,
    pub effective_uid: u32,
    pub modified: std::time::SystemTime,
}

/// The build cache sizes the user set; `None` follows the free disk.
/// `project_entries` caps one slot's entry count; `None` takes the default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CargoCacheSettings {
    pub project_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    pub project_entries: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CargoTargetsPruneOutcome {
    pub removed: Vec<String>,
    pub deferred_bytes: u64,
}

#[rustfmt::skip]
pub trait FilesystemPort: Send + Sync {
    /// The checked mod store for this host, when available.
    fn mod_store(&self) -> Option<&dyn crate::mod_store::ModStorePort> {
        None
    }

    #[cfg(target_os = "linux")]
    fn prune_cargo_targets(
        &self,
        _data_dir: &std::path::Path,
        _project: &str,
        _settings: CargoCacheSettings,
    ) -> Result<CargoTargetsPruneOutcome, wefton_foundation::core_error::WeftonError> {
        Ok(CargoTargetsPruneOutcome::default())
    }


    /// Total and available memory in MB; `None` where it cannot be read.
    fn memory_mb(&self) -> Option<(u64, u64)> {
        None
    }

    fn credential_file_metadata(
        &self,
        _path: &std::path::Path,
    ) -> Result<CredentialFileMetadata, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "credential file metadata unavailable".into(),
            details: Default::default(),
        })
    }

    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<crate::filesystem::EntryStat, wefton_foundation::core_error::WeftonError>;




    fn entry_stat_with_len(
        &self,
        _path: &std::path::Path,
    ) -> Result<
        (crate::filesystem::EntryStat, u64),
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "entry_stat_with_len is unsupported".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn bound_data_root(
        &self,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "bound data root identity is unavailable".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }



    fn current_host_scope(
        &self,
    ) -> Result<
        wefton_contracts::platform_records::PlatformScope,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "current host scope is unavailable".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    "host_scope_unavailable".to_string(),
                ),
            )]),
        })
    }
    fn real_path(
        &self,
        _path: &std::path::Path,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError>;
    fn probe_path(
        &self,
        _path: &std::path::Path,
    ) -> Result<Option<(std::path::PathBuf, bool)>, wefton_foundation::core_error::WeftonError>
    {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "host path probe unavailable".into(),
            details: Default::default(),
        })
    }

    fn readable_dir(
        &self,
        _path: &std::path::Path,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError>;
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn crate::filesystem::PinnedEntry>, wefton_foundation::core_error::WeftonError>;
    fn acquire(
        &self,
        _request: &crate::filesystem::AcquisitionRequest,
    ) -> Result<
        Box<dyn crate::filesystem::FilesystemBoundary>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn allocate_disposable_copy(
        &self,
        _source: &crate::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<crate::filesystem::DisposableCopy, wefton_foundation::core_error::WeftonError>;
    fn allocated_tree_bytes(
        &self,
        _path: &std::path::Path,
        _expected: &EntryIdentity,
        _timeout: std::time::Duration,
    ) -> Result<u64, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocated tree accounting is unavailable".into(),
            details: Default::default(),
        })
    }

    /// The host folders that a sandboxed check of `space` writes its build
    /// into: what has to have room before such a check starts.
    fn sandbox_write_folders(
        &self,
        _project: &str,
        _space: &str,
    ) -> Result<Vec<std::path::PathBuf>, wefton_foundation::core_error::WeftonError> {
        Ok(vec![self.bound_data_root()?])
    }

    fn disk_space(
        &self,
        _path: &std::path::Path,
    ) -> Result<(u64, u64), wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Disk space is unsupported".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(
                    "filesystem_disk_space_unavailable".to_string(),
                ),
            )]),
        })
    }
}

pub trait LocalFolderGuard: Send + Sync {
    fn assert_local_folder(
        &self,
        _folder: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedEntry {
    pub name: std::path::PathBuf,
    pub kind: crate::filesystem::ListedKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListedKind {
    File,
    Directory,
    Symlink,
    Other,
}

pub struct ListedFile {
    pub name: std::path::PathBuf,
    pub identity: crate::filesystem::EntryIdentity,
    pub modified: std::time::SystemTime,
    pub bytes: u64,
}

pub struct ListedFiles {
    pub files: Vec<ListedFile>,
    pub complete: bool,
}

pub struct EntryStat {
    pub link_count: u64,
    pub modified: std::time::SystemTime,
}
