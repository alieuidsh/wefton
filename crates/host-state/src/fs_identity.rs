use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
pub(crate) use wefton_state_ports::filesystem::PathRefusal;
use wefton_state_ports::filesystem::{EntryIdentity, EntryKind, PinnedEntry};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedPathLease {
    _path: std::path::PathBuf,
    _lineage: Vec<wefton_state_ports::filesystem::EntryIdentity>,
    parents: Vec<PathBuf>,
    leaf: Option<EntryIdentity>,
}

impl CheckedPathLease {
    #[cfg(target_os = "linux")]
    pub(crate) fn path(&self) -> &Path {
        &self._path
    }
}

fn error(code: ErrorCode, reason: Option<&str>, message: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    if let Some(reason) = reason {
        details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    }
    wefton_error(
        code,
        message,
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

#[cfg(windows)]
pub(crate) fn with_check(mut error: WeftonError, check: &str) -> WeftonError {
    error
        .details
        .insert("check".into(), JsonValue::String(check.into()));
    error
}

pub(crate) fn unsafe_path() -> WeftonError {
    error(
        ErrorCode::Forbidden,
        Some("EUNSAFE"),
        "filesystem boundary changed or contains a link or special file / 檔案系統邊界已變更，或含有連結或特殊檔案",
    )
}

pub(crate) fn recheck_error(path: &Path, error: WeftonError) -> WeftonError {
    if error.code == ErrorCode::Forbidden && error.details.contains_key("path") {
        error
    } else {
        PathRefusal::Changed.at(path)
    }
}

pub(crate) fn hide_credential_path(error: WeftonError) -> WeftonError {
    if error.code != ErrorCode::Forbidden || !error.details.contains_key("path") {
        return error;
    }
    let mut hidden = unsafe_path();
    for key in ["cause", "check"] {
        if let Some(value) = error.details.get(key) {
            hidden.details.insert(key.into(), value.clone());
        }
    }
    hidden
}

pub(crate) fn io_error(err: &std::io::Error) -> WeftonError {
    if let Some(full) = wefton_foundation::disk_full::from_io(err) {
        return full;
    }
    let code = if err.kind() == std::io::ErrorKind::NotFound {
        ErrorCode::NotFound
    } else {
        ErrorCode::IoError
    };
    let mut failure = error(code, None, "checked path could not be opened");
    failure.details.insert(
        "cause".to_string(),
        JsonValue::String(io_cause(err).to_string()),
    );
    if let Some(number) = err.raw_os_error() {
        failure.details.insert(
            "os_error".to_string(),
            JsonValue::Number(JsonNumber::from_i64(number as i64)),
        );
    }
    failure
}

/// The same failure with the checked path attached, scrubbed like a refusal
/// path: no held secret and no control character survives in it. Only for
/// callers whose paths are safe to show (never credential files: those keep
/// the pathless [`io_error`] so [`hide_credential_path`] has nothing to add).
pub(crate) fn io_error_at(path: &Path, err: &std::io::Error) -> WeftonError {
    if let Some(full) = wefton_foundation::disk_full::from_io(err) {
        return full;
    }
    let mut failure = io_error(err);
    let shown = wefton_foundation::redact::scrub_path_for_error(path);
    failure.message = format!("checked path could not be opened: '{shown}'");
    failure
        .details
        .insert("path".to_string(), JsonValue::String(shown));
    failure
}

/// The operating-system cause of an I/O failure as one stable word.
fn io_cause(err: &std::io::Error) -> &'static str {
    use std::io::ErrorKind;
    #[cfg(unix)]
    if err.raw_os_error() == Some(libc::EMFILE) || err.raw_os_error() == Some(libc::ENFILE) {
        return "too_many_open_files";
    }
    match err.kind() {
        ErrorKind::NotFound => "not_found",
        ErrorKind::PermissionDenied => "permission_denied",
        ErrorKind::AlreadyExists => "already_exists",
        ErrorKind::WouldBlock => "would_block",
        ErrorKind::NotADirectory | ErrorKind::IsADirectory => "not_a_directory",
        ErrorKind::DirectoryNotEmpty => "directory_not_empty",
        ErrorKind::ReadOnlyFilesystem => "read_only_filesystem",
        ErrorKind::InvalidInput | ErrorKind::InvalidData => "invalid_data",
        ErrorKind::TimedOut => "timed_out",
        ErrorKind::WriteZero => "write_zero",
        ErrorKind::StorageFull => "storage_full",
        ErrorKind::QuotaExceeded => "quota_exceeded",
        ErrorKind::FileTooLarge => "file_too_large",
        ErrorKind::ResourceBusy | ErrorKind::ExecutableFileBusy | ErrorKind::Deadlock => {
            "resource_busy"
        }
        ErrorKind::CrossesDevices => "crosses_devices",
        ErrorKind::TooManyLinks => "too_many_links",
        ErrorKind::ArgumentListTooLong => "argument_list_too_long",
        ErrorKind::Interrupted => "interrupted",
        ErrorKind::Unsupported => "unsupported",
        ErrorKind::UnexpectedEof => "unexpected_eof",
        ErrorKind::OutOfMemory => "out_of_memory",
        _ => "io_error",
    }
}

pub fn identity_of(file: &File) -> Result<(EntryIdentity, u64), WeftonError> {
    let metadata = file.metadata().map_err(|e| io_error(&e))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(with_check(unsafe_path(), "reparse"));
        }
    }
    let kind = if metadata.is_dir() {
        EntryKind::Directory
    } else if metadata.is_file() {
        EntryKind::File
    } else {
        return Err(unsafe_path());
    };
    #[cfg(unix)]
    let (device, inode, links) = {
        use std::os::unix::fs::MetadataExt;
        (metadata.dev(), metadata.ino(), metadata.nlink())
    };
    #[cfg(windows)]
    let (device, inode, links) = {
        let info = winapi_util::file::information(file).map_err(|e| io_error(&e))?;
        (
            info.volume_serial_number(),
            info.file_index(),
            info.number_of_links(),
        )
    };
    Ok((
        EntryIdentity {
            device,
            inode,
            birth_time: metadata.created().unwrap_or(std::time::UNIX_EPOCH),
            kind,
        },
        links,
    ))
}

pub(crate) fn open_no_follow(path: &Path) -> std::io::Result<File> {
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
        use windows::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_BACKUP_SEMANTICS.0);
    }
    options.open(path)
}

pub(crate) fn open_entry(path: &Path) -> Result<Option<(EntryIdentity, u64)>, WeftonError> {
    open_entry_at(path, path)
}

pub(crate) fn open_entry_at(
    path: &Path,
    named: &Path,
) -> Result<Option<(EntryIdentity, u64)>, WeftonError> {
    #[cfg(unix)]
    let before = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(&e)),
    };
    #[cfg(unix)]
    if before.file_type().is_symlink() {
        return Err(PathRefusal::Link.at(named));
    }
    #[cfg(unix)]
    if !(before.is_file() || before.is_dir()) {
        return Err(PathRefusal::Special.at(named));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if std::fs::symlink_metadata(path)
            .is_ok_and(|metadata| metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0)
        {
            return Err(with_check(PathRefusal::Link.at(named), "reparse"));
        }
    }
    let file = match open_no_follow(path) {
        Ok(file) => file,
        #[cfg(unix)]
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => return Err(PathRefusal::Link.at(named)),
        #[cfg(unix)]
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(PathRefusal::Changed.at(named));
        }
        #[cfg(windows)]
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(&e)),
    };
    let (identity, links) = identity_of_at(&file, named)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.dev() != identity.device || before.ino() != identity.inode {
            return Err(PathRefusal::Changed.at(named));
        }
    }
    Ok(Some((identity, links)))
}

pub(crate) fn identity_of_at(
    file: &File,
    path: &Path,
) -> Result<(EntryIdentity, u64), WeftonError> {
    identity_of(file).map_err(|error| {
        if error.code != ErrorCode::Forbidden {
            return error;
        }
        #[cfg(windows)]
        if error.details.contains_key("check") {
            return with_check(PathRefusal::Link.at(path), "reparse");
        }
        PathRefusal::Special.at(path)
    })
}

fn eligible(identity: &EntryIdentity, links: u64) -> bool {
    identity.kind != EntryKind::File || links == 1
}

impl wefton_state_ports::filesystem::PinnedEntry for CheckedPathLease {
    fn identity(&self) -> Option<wefton_state_ports::filesystem::EntryIdentity> {
        self.leaf.clone()
    }
    fn check(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.check_parents()?;
        let current = open_entry(&self._path).map_err(|error| recheck_error(&self._path, error))?;
        match (&self.leaf, current) {
            (None, None) => Ok(()),
            (Some(expected), Some((actual, links))) if same_entry(expected, &actual) => {
                if eligible(&actual, links) {
                    Ok(())
                } else {
                    Err(PathRefusal::HardLink.at(&self._path))
                }
            }
            _ => Err(PathRefusal::Changed.at(&self._path)),
        }
    }
    fn check_parents(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        for (path, expected) in self.parents.iter().zip(&self._lineage) {
            let (actual, _) = open_entry(path)
                .map_err(|error| recheck_error(path, error))?
                .ok_or_else(|| PathRefusal::Changed.at(path))?;
            if actual.kind != EntryKind::Directory || !same_entry(expected, &actual) {
                return Err(PathRefusal::Changed.at(path));
            }
        }
        Ok(())
    }
    fn close(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
}

pub fn same_entry(
    _a: &wefton_state_ports::filesystem::EntryIdentity,
    _b: &wefton_state_ports::filesystem::EntryIdentity,
) -> bool {
    _a.device == _b.device
        && _a.inode == _b.inode
        && _a.birth_time == _b.birth_time
        && _a.kind == _b.kind
}

#[cfg(test)]
pub(crate) fn symlink_privilege_available() -> bool {
    #[cfg(not(windows))]
    {
        true
    }
    #[cfg(windows)]
    {
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *AVAILABLE.get_or_init(symlink_privilege_probe)
    }
}

#[cfg(all(test, windows))]
fn symlink_privilege_probe() -> bool {
    let base = std::env::temp_dir().join(format!("wefton-link-probe-{}", std::process::id()));
    std::fs::create_dir(&base).expect("create symlink probe directory");
    std::fs::write(base.join("target"), b"probe").expect("create symlink probe file");
    std::fs::create_dir(base.join("target-dir")).expect("create symlink probe target directory");
    let result = std::os::windows::fs::symlink_file("target", base.join("file-link"))
        .and_then(|()| std::os::windows::fs::symlink_dir("target-dir", base.join("dir-link")));
    std::fs::remove_dir_all(&base).expect("clean up symlink probe directory");
    match result {
        Ok(()) => true,
        Err(error) if error.raw_os_error() == Some(1314) => false,
        Err(error) => panic!("unexpected symlink probe failure: {error}"),
    }
}

pub fn checked_path(
    _path: &std::path::Path,
    _allow_missing: bool,
) -> Result<crate::fs_identity::CheckedPathLease, wefton_foundation::core_error::WeftonError> {
    if _path.as_os_str().is_empty() {
        return Err(io_error(&std::io::Error::from(
            std::io::ErrorKind::NotFound,
        )));
    }
    let stripped;
    let _path = if cfg!(windows) {
        stripped = crate::fs_boundary::strip_verbatim(_path.to_path_buf());
        &stripped
    } else {
        _path
    };
    let mut prefixes = Vec::new();
    let mut prefix = PathBuf::new();
    if !_path.is_absolute() {
        prefixes.push(PathBuf::from("."));
    }
    for component in _path.components() {
        prefix.push(component.as_os_str());
        if matches!(component, std::path::Component::Prefix(_)) {
            continue;
        }
        if prefix.as_os_str().is_empty() {
            continue;
        }
        if prefixes.last() != Some(&prefix) {
            prefixes.push(prefix.clone());
        }
    }
    let path = prefixes
        .pop()
        .ok_or_else(|| io_error(&std::io::Error::from(std::io::ErrorKind::NotFound)))?;
    let mut lineage = Vec::new();
    for parent in &prefixes {
        let (identity, _) = open_entry(parent)?
            .ok_or_else(|| io_error(&std::io::Error::from(std::io::ErrorKind::NotFound)))?;
        if identity.kind != EntryKind::Directory {
            return Err(PathRefusal::DirectoryRequired.at(parent));
        }
        lineage.push(identity);
    }
    let leaf = match open_entry(&path)? {
        Some((identity, links)) if eligible(&identity, links) => Some(identity),
        Some(_) => return Err(PathRefusal::HardLink.at(&path)),
        None if _allow_missing => None,
        None => {
            return Err(io_error(&std::io::Error::from(
                std::io::ErrorKind::NotFound,
            )));
        }
    };
    if let Some(identity) = &leaf {
        lineage.push(identity.clone());
    }
    Ok(CheckedPathLease {
        _path: path,
        _lineage: lineage,
        parents: prefixes,
        leaf,
    })
}

pub fn check_file(
    _lease: &crate::fs_identity::CheckedPathLease,
    _file: &std::fs::File,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    _lease.check_parents()?;
    let (identity, links) = identity_of_at(_file, &_lease._path)?;
    match &_lease.leaf {
        Some(expected) if identity.kind == EntryKind::File && same_entry(expected, &identity) => {
            if links == 1 {
                Ok(())
            } else {
                Err(PathRefusal::HardLink.at(&_lease._path))
            }
        }
        _ => Err(PathRefusal::Changed.at(&_lease._path)),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::open_no_follow;

    #[test]
    fn no_follow_open_rejects_link_and_accepts_file() {
        let dir = std::env::temp_dir().join(format!("wefton-fsid-nofollow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create fixture");
        let file = dir.join("file");
        let link = dir.join("link");
        std::fs::write(&file, b"fixture").expect("write fixture");
        crate::link_fixture::fixture_link(
            &file,
            &link,
            crate::fs_boundary::LinkKind::File(crate::fs_boundary::FileFallback::FailClosed),
        )
        .expect("create symlink");
        let opened = open_no_follow(&file).unwrap_or_else(|_| panic!("regular file must open"));
        assert!(opened.metadata().expect("file metadata").is_file());
        drop(opened);
        let error = match open_no_follow(&link) {
            Err(error) => error,
            Ok(_) => panic!("symlink must not open"),
        };
        assert_eq!(
            error.raw_os_error(),
            Some(libc::ELOOP),
            "symlink open must fail with ELOOP"
        );
        assert!(
            std::fs::read(&file).expect("read target").as_slice() == b"fixture",
            "target must remain unchanged"
        );
        std::fs::remove_dir_all(dir).expect("remove fixture");
    }
}
