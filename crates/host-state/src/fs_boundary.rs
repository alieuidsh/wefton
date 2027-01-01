#[derive(Clone)]
pub struct HostFilesystemAdapter {
    _data_root: std::path::PathBuf,
    #[allow(clippy::type_complexity)]
    _root_pin: std::sync::Arc<
        std::sync::Mutex<
            Option<(
                std::path::PathBuf,
                Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
            )>,
        >,
    >,
}

impl std::fmt::Debug for HostFilesystemAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostFilesystemAdapter")
            .field("_data_root", &self._data_root)
            .finish_non_exhaustive()
    }
}
impl PartialEq for HostFilesystemAdapter {
    fn eq(&self, other: &Self) -> bool {
        self._data_root == other._data_root
    }
}
impl Eq for HostFilesystemAdapter {}

pub fn host_filesystem_adapter(
    _data_root: &std::path::Path,
) -> Result<crate::fs_boundary::HostFilesystemAdapter, wefton_foundation::core_error::WeftonError> {
    if !_data_root.is_absolute() {
        return Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::InvalidInput,
            message: "invalid data root".to_string(),
            details: std::collections::BTreeMap::new(),
        });
    }
    Ok(HostFilesystemAdapter {
        _data_root: _data_root.to_path_buf(),
        _root_pin: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
}

impl HostFilesystemAdapter {
    fn bound_root_with<F>(
        &self,
        acquire: F,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError>
    where
        F: FnOnce(
            &std::path::Path,
        ) -> Result<
            Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
            wefton_foundation::core_error::WeftonError,
        >,
    {
        use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
        let unavailable = || WeftonError {
            code: ErrorCode::Unsupported,
            message: "filesystem boundary is unavailable".to_string(),
            details: [(
                "reason".to_string(),
                JsonValue::String("filesystem_boundary_unavailable".to_string()),
            )]
            .into_iter()
            .collect(),
        };
        let mut guard = self._root_pin.lock().map_err(|_| unavailable())?;
        if let Some((path, pin)) = guard.as_ref() {
            pin.check_parents()?;
            pin.check()?;
            let current =
                crate::fs_real_path::real_path(&self._data_root, std::path::Path::new("."))
                    .map_err(|error| match std::fs::metadata(&self._data_root) {
                        Ok(meta) if !meta.is_dir() => PathRefusal::Changed.at(&self._data_root),
                        Err(ref io) if io.kind() == std::io::ErrorKind::NotFound => {
                            PathRefusal::Changed.at(&self._data_root)
                        }
                        _ => error,
                    })?;
            if &current != path {
                return Err(PathRefusal::Changed.at(&self._data_root));
            }
            pin.check()?;
            return Ok(path.clone());
        }
        let path = crate::fs_real_path::real_path(&self._data_root, std::path::Path::new("."))?;
        let pin = acquire(&path)?;
        if !matches!(pin.identity(), Some(identity) if identity.kind == EntryKind::Directory) {
            return Err(crate::fs_identity::io_error(&std::io::Error::other(
                "not a directory",
            )));
        }
        pin.check_parents()?;
        pin.check()?;
        let current = crate::fs_real_path::real_path(&self._data_root, std::path::Path::new("."))?;
        if current != path {
            return Err(PathRefusal::Changed.at(&self._data_root));
        }
        pin.check()?;
        *guard = Some((path.clone(), pin));
        Ok(path)
    }
}

impl wefton_state_ports::filesystem::FilesystemPort for HostFilesystemAdapter {
    fn mod_store(&self) -> Option<&dyn wefton_state_ports::mod_store::ModStorePort> {
        Some(&crate::mod_store::FileModStore)
    }

    #[cfg(target_os = "linux")]
    fn prune_cargo_targets(
        &self,
        data_dir: &std::path::Path,
        project: &str,
        settings: wefton_state_ports::filesystem::CargoCacheSettings,
    ) -> Result<
        wefton_state_ports::filesystem::CargoTargetsPruneOutcome,
        wefton_foundation::core_error::WeftonError,
    > {
        use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
        let refused = || WeftonError {
            code: ErrorCode::IoError,
            message: "Cargo target maintenance refused / 已拒絕維護 Cargo 建置目錄".into(),
            details: [(
                "reason".into(),
                JsonValue::String("cargo_target_prune_refused".into()),
            )]
            .into(),
        };
        let root = self.bound_data_root().map_err(|_| refused())?;
        if std::fs::canonicalize(data_dir).is_ok_and(|dir| dir == root) && !project.is_empty() {
            crate::scratch::sweep(&root);
            crate::cargo_targets::prune(&root, project, settings)
                .map(|(removed, deferred_bytes)| {
                    wefton_state_ports::filesystem::CargoTargetsPruneOutcome {
                        removed,
                        deferred_bytes,
                    }
                })
                .map_err(|_| refused())
        } else {
            Err(refused())
        }
    }

    fn credential_file_metadata(
        &self,
        path: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::CredentialFileMetadata,
        wefton_foundation::core_error::WeftonError,
    > {
        #[cfg(any(target_os = "linux", windows))]
        {
            (|| {
                use wefton_state_ports::filesystem::EntryKind;
                let pin = crate::fs_identity::checked_path(path, false)?;
                pin.check_parents()?;
                pin.check()?;
                let file = crate::fs_identity::open_no_follow(path)
                    .map_err(|e| crate::fs_identity::io_error(&e))?;
                let (identity, links) = crate::fs_identity::identity_of_at(&file, path)?;
                if pin.identity().as_ref() != Some(&identity)
                    || identity.kind != EntryKind::File
                    || links != 1
                {
                    return Err(if identity.kind == EntryKind::File && links != 1 {
                        PathRefusal::HardLink
                    } else {
                        PathRefusal::Changed
                    }
                    .at(path));
                }
                let metadata = file
                    .metadata()
                    .map_err(|e| crate::fs_identity::io_error(&e))?;
                let modified = metadata
                    .modified()
                    .map_err(|e| crate::fs_identity::io_error(&e))?;
                #[cfg(target_os = "linux")]
                let (mode, owner_uid, effective_uid) = {
                    use std::os::unix::fs::MetadataExt;
                    (
                        metadata.mode(),
                        metadata.uid(),
                        rustix::process::geteuid().as_raw(),
                    )
                };
                #[cfg(windows)]
                let (mode, owner_uid, effective_uid) = {
                    crate::fs_login_windows::verify_owner_only(&file)?;
                    (0o100600, 0, 0)
                };
                pin.check()?;
                pin.check_parents()?;
                Ok(wefton_state_ports::filesystem::CredentialFileMetadata {
                    size: metadata.len(),
                    mode,
                    owner_uid,
                    effective_uid,
                    modified,
                })
            })()
            .map_err(crate::fs_identity::hide_credential_path)
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            let _ = path;
            Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Unsupported,
                message: "credential file metadata unavailable".into(),
                details: Default::default(),
            })
        }
    }

    fn bound_data_root(
        &self,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
        self.bound_root_with(|path| {
            crate::fs_identity::checked_path(path, false)
                .map(|pin| Box::new(pin) as Box<dyn wefton_state_ports::filesystem::PinnedEntry>)
        })
    }
    fn current_host_scope(
        &self,
    ) -> Result<
        wefton_contracts::platform_records::PlatformScope,
        wefton_foundation::core_error::WeftonError,
    > {
        crate::platform_scope::platform_scope(&self._data_root)
    }
    #[cfg(windows)]
    fn allocated_tree_bytes(
        &self,
        path: &std::path::Path,
        expected: &wefton_state_ports::filesystem::EntryIdentity,
        timeout: std::time::Duration,
    ) -> Result<u64, WeftonError> {
        crate::fs_disk_space::allocated_tree_bytes(path, expected, timeout)
    }

    fn memory_mb(&self) -> Option<(u64, u64)> {
        let now = crate::host_resources::host_resources(std::path::Path::new("."));
        Some((now.mem_total_mb?, now.mem_available_mb?))
    }
    #[cfg(target_os = "linux")]
    fn sandbox_write_folders(
        &self,
        project: &str,
        space: &str,
    ) -> Result<Vec<std::path::PathBuf>, wefton_foundation::core_error::WeftonError> {
        let root = self.bound_data_root()?;
        Ok(vec![
            crate::scratch::space_root(&root, project, space),
            crate::cargo_targets::root_of(&root),
        ])
    }

    fn disk_space(
        &self,
        path: &std::path::Path,
    ) -> Result<(u64, u64), wefton_foundation::core_error::WeftonError> {
        crate::fs_disk_space::disk_space(path)
    }
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        #[cfg(target_os = "linux")]
        {
            let acquired = acquire_copy_inputs(_source, _cwd, _parent)?;
            crate::fs_boundary_copy::materialize(acquired, _parent)
        }
        #[cfg(not(target_os = "linux"))]
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn entry_stat(&self, path: &Path) -> Result<EntryStat, WeftonError> {
        crate::fs_boundary_len::entry_stat(path)
    }
    fn entry_stat_with_len(&self, path: &Path) -> Result<(EntryStat, u64), WeftonError> {
        crate::fs_boundary_len::entry_stat_with_len(path)
    }
    fn real_path(
        &self,
        path: &std::path::Path,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
        crate::fs_real_path::real_path(&self._data_root, path)
    }
    fn probe_path(
        &self,
        path: &std::path::Path,
    ) -> Result<Option<(std::path::PathBuf, bool)>, wefton_foundation::core_error::WeftonError>
    {
        let resolved = match std::fs::canonicalize(path) {
            Ok(resolved) => resolved,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(crate::fs_identity::io_error(&error)),
        };
        let metadata =
            std::fs::metadata(&resolved).map_err(|error| crate::fs_identity::io_error(&error))?;
        let resolved = if cfg!(windows) {
            strip_verbatim(resolved)
        } else {
            resolved
        };
        Ok(Some((resolved, metadata.is_dir())))
    }
    fn readable_dir(
        &self,
        _path: &std::path::Path,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        crate::fs_readable::readable_dir(&self._data_root, _path)
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        crate::fs_identity::checked_path(_path, _allow_missing)
            .map(|lease| Box::new(lease) as Box<dyn wefton_state_ports::filesystem::PinnedEntry>)
    }
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
        wefton_foundation::core_error::WeftonError,
    > {
        acquire_filesystem_boundary(_request)
    }
}

pub fn acquire_filesystem_boundary(
    _request: &wefton_state_ports::filesystem::AcquisitionRequest,
) -> Result<
    Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
    wefton_foundation::core_error::WeftonError,
> {
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Err(unavailable())
    }
    #[cfg(any(windows, target_os = "linux"))]
    acquire_boundary(_request).map(|boundary| {
        Box::new(boundary) as Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>
    })
}

pub struct CreatedFilesystemBoundary {
    pub boundary: Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
    pub created: Vec<(
        std::path::PathBuf,
        wefton_state_ports::filesystem::EntryIdentity,
    )>,
}

pub fn create_filesystem_boundary(
    _root: &std::path::Path,
) -> Result<crate::fs_boundary::CreatedFilesystemBoundary, wefton_foundation::core_error::WeftonError>
{
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Err(unavailable())
    }
    #[cfg(windows)]
    {
        win::create_boundary(_root)
    }
    #[cfg(target_os = "linux")]
    crate::fs_boundary_tree::create_filesystem_boundary(_root)
}

pub fn cleanup_created_boundary(
    _created: crate::fs_boundary::CreatedFilesystemBoundary,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Err(unavailable())
    }
    #[cfg(windows)]
    {
        win::cleanup_boundary(_created)
    }
    #[cfg(target_os = "linux")]
    crate::fs_boundary_tree::cleanup_created_boundary(_created)
}

pub fn filesystem_boundary_available(
    _root: &std::path::Path,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    Ok(boundary_available(_root))
}

mod link;
#[cfg(any(windows, target_os = "linux"))]
mod streamed;
#[cfg(windows)]
pub(crate) mod win;
#[cfg(windows)]
pub use win::DiskEntry;
#[cfg(windows)]
pub(crate) use win::{BoundaryLease, acquire_boundary};
#[cfg(all(test, windows))]
pub(crate) mod swap_tests;
pub use link::{CreatedLink, FileFallback, LinkKind, create_link, is_link, read_link};

use crate::fs_identity::PathRefusal;
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::sync::Arc;
use wefton_foundation::core_error::wefton_error;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
#[cfg(any(windows, target_os = "linux"))]
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, FilesystemBoundary, LeaseOptions, ListedEntry, ListedFile,
    ListedFiles, ListedKind, PinnedEntry,
};
use wefton_state_ports::filesystem::{EntryKind, EntryStat};

#[cfg(not(windows))]
fn unavailable() -> WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("filesystem_boundary_unavailable".to_string()),
    );
    wefton_error(
        ErrorCode::Unsupported,
        "filesystem boundary is unavailable",
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}
pub(crate) fn unsafe_path() -> WeftonError {
    crate::fs_identity::unsafe_path()
}
pub(crate) fn io_error(error: &std::io::Error) -> WeftonError {
    crate::fs_identity::io_error(error)
}

pub(crate) fn io_error_at(path: &Path, error: &std::io::Error) -> WeftonError {
    crate::fs_identity::io_error_at(path, error)
}

/// Whether an I/O failure means the disk, an inode table or a quota is full:
/// checked while the failure still says so, before any partial file is
/// removed again.
pub(crate) fn is_no_space(error: &std::io::Error) -> bool {
    if error.kind() == std::io::ErrorKind::StorageFull {
        return true;
    }
    let Some(code) = error.raw_os_error() else {
        return false;
    };
    if code == libc::ENOSPC {
        return true;
    }
    #[cfg(unix)]
    {
        code == libc::EDQUOT
    }
    #[cfg(windows)]
    {
        // ERROR_DISK_FULL (112) and ERROR_HANDLE_DISK_FULL (39): raw
        // GetLastError codes, not CRT errnos, so they are named outright
        // instead of trusting the kind mapping.
        code == 112 || code == 39
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

/// A write failed for a full disk or quota: the partial file is already
/// removed, but the reason stays, so the caller need not guess from the free
/// space left afterwards.
pub(crate) fn no_space_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::LimitExceeded,
        message: "the disk is full (no space left) / 磁碟已滿".into(),
        details: [("reason".into(), JsonValue::String("disk_full".into()))].into(),
    }
}

pub(crate) fn existing_error() -> WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("EEXIST".to_string()),
    );
    wefton_error(
        ErrorCode::Conflict,
        "entry already exists",
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

#[cfg(target_os = "linux")]
pub(crate) fn link_identity(path: &Path) -> Result<Option<(u64, u64)>, WeftonError> {
    let metadata = std::fs::symlink_metadata(path).map_err(|e| io_error(&e))?;
    if !is_link(&metadata) {
        return Ok(None);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(Some((metadata.dev(), metadata.ino())))
    }
}

#[cfg(target_os = "linux")]
fn copy_error(
    code: wefton_foundation::core_error::ErrorCode,
    message: &str,
    reason: &str,
) -> WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_string(),
        wefton_foundation::core_error::JsonValue::String(reason.to_string()),
    );
    WeftonError {
        code,
        message: message.to_string(),
        details,
    }
}

#[cfg(target_os = "linux")]
pub(crate) struct CopyInputs {
    source: HostBoundary,
    original: crate::fs_identity::CheckedPathLease,
    original_fd: std::fs::File,
    original_identity: EntryIdentity,
    source_mount: u64,
    pub(crate) cwd: BoundaryLease,
    parent: crate::fs_identity::CheckedPathLease,
    pub(crate) _parent_handles: Vec<Arc<std::fs::File>>,
}

#[cfg(target_os = "linux")]
impl CopyInputs {
    pub(crate) fn check(&self) -> Result<(), WeftonError> {
        self.original.check()?;
        let (actual, _) = crate::fs_identity::identity_of(&self.original_fd)?;
        if !crate::fs_identity::same_entry(&actual, &self.original_identity)
            || mount_id(&self.original_fd)? != self.source_mount
        {
            return Err(PathRefusal::Changed.at(&self.source.root));
        }
        self.source.validate_for_launch()?;
        self.cwd.check()?;
        self.parent.check()
    }
}

#[cfg(target_os = "linux")]
fn copy_acquisition_error(error: WeftonError) -> WeftonError {
    match error.code {
        ErrorCode::Forbidden => error,
        ErrorCode::Unsupported => copy_error(
            ErrorCode::Unsupported,
            "disposable copy acquisition unavailable",
            "verification_copy_unavailable",
        ),
        _ => copy_error(
            ErrorCode::IoError,
            "disposable copy acquisition failed",
            "verification_copy_failed",
        ),
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn mount_id(file: impl rustix::fd::AsFd) -> Result<u64, WeftonError> {
    let stat = rustix::fs::statx(
        file,
        "",
        rustix::fs::AtFlags::EMPTY_PATH,
        rustix::fs::StatxFlags::MNT_ID,
    )
    .map_err(|_| copy_acquisition_error(unavailable()))?;
    if stat.stx_mask & rustix::fs::StatxFlags::MNT_ID.bits() == 0 {
        return Err(copy_acquisition_error(unavailable()));
    }
    Ok(stat.stx_mnt_id)
}

#[cfg(target_os = "linux")]
fn acquire_registered_source(
    request: &AcquisitionRequest,
) -> Result<(std::fs::File, EntryIdentity, u64), WeftonError> {
    let fd = rustix::fs::open(
        &request.registered_source,
        rustix::fs::OFlags::PATH
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::DIRECTORY
            | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .map_err(|_| PathRefusal::Changed.at(&request.registered_source))?;
    let file = std::fs::File::from(fd);
    let (identity, _) = crate::fs_identity::identity_of(&file).map_err(copy_acquisition_error)?;
    if !crate::fs_identity::same_entry(&identity, &request.authorized_identity) {
        return Err(PathRefusal::Changed.at(&request.registered_source));
    }
    let mount = mount_id(&file)?;
    Ok((file, identity, mount))
}

#[cfg(all(test, target_os = "linux"))]
thread_local! { static FAIL_COPY_BOUNDARY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

#[cfg(target_os = "linux")]
fn copy_boundary(request: &AcquisitionRequest) -> Result<HostBoundary, WeftonError> {
    #[cfg(test)]
    if FAIL_COPY_BOUNDARY.with(|flag| flag.get()) {
        return Err(unavailable());
    }
    acquire_boundary(request)
}

#[cfg(target_os = "linux")]
fn acquire_copy_inputs(
    request: &AcquisitionRequest,
    cwd: &Path,
    parent: &Path,
) -> Result<CopyInputs, WeftonError> {
    let original = crate::fs_identity::checked_path(&request.registered_source, false)
        .map_err(copy_acquisition_error)?;
    let (original_fd, original_identity, source_mount) = acquire_registered_source(request)?;
    let source = copy_boundary(request).map_err(copy_acquisition_error)?;
    let (after, _) =
        crate::fs_identity::identity_of(&original_fd).map_err(copy_acquisition_error)?;
    let source_handle = source
        .handles
        .last()
        .ok_or_else(|| copy_acquisition_error(unavailable()))?;
    if !crate::fs_identity::same_entry(&after, &original_identity)
        || mount_id(&original_fd)? != source_mount
        || mount_id(source_handle)? != source_mount
    {
        return Err(PathRefusal::Mount.at(&request.registered_source));
    }
    original.check()?;
    if !matches!(original.identity(), Some(ref identity) if crate::fs_identity::same_entry(identity, &source.root_identity))
    {
        return Err(PathRefusal::Changed.at(&request.registered_source));
    }
    let cwd = source
        .make_lease(
            cwd,
            &LeaseOptions {
                allow_missing: false,
                directory: true,
            },
        )
        .map_err(copy_acquisition_error)?;
    if !parent.is_absolute()
        || parent.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    {
        return Err(copy_error(
            ErrorCode::InvalidInput,
            "invalid verification temp parent",
            "verification_temp_parent_invalid",
        ));
    }
    let parent_lease = crate::fs_identity::checked_path(parent, false).map_err(|e| {
        if e.code == ErrorCode::Forbidden {
            e
        } else {
            copy_error(
                ErrorCode::InvalidInput,
                "invalid verification temp parent",
                "verification_temp_parent_invalid",
            )
        }
    })?;
    if !matches!(
        parent_lease.identity(),
        Some(EntryIdentity {
            kind: EntryKind::Directory,
            ..
        })
    ) {
        return Err(copy_error(
            ErrorCode::InvalidInput,
            "invalid verification temp parent",
            "verification_temp_parent_invalid",
        ));
    }
    let source_mounts = source
        .handles
        .iter()
        .map(mount_id)
        .collect::<Result<Vec<_>, _>>()?;
    let (first, mut anchor, identity) =
        pin_directory(Path::new("/"), Path::new("/")).map_err(copy_acquisition_error)?;
    if crate::fs_identity::same_entry(&identity, &source.root_identity) {
        return Err(copy_error(
            ErrorCode::InvalidInput,
            "invalid verification temp parent",
            "verification_temp_parent_invalid",
        ));
    }
    if !source_mounts.contains(&mount_id(&first)?) {
        return Err(PathRefusal::Mount.at(parent));
    }
    let mut handles = vec![first];
    let mut named = PathBuf::from("/");
    for part in parent.components() {
        if let std::path::Component::Normal(name) = part {
            named.push(name);
            let (handle, next, identity) =
                pin_directory(&anchor.join(name), &named).map_err(copy_acquisition_error)?;
            if crate::fs_identity::same_entry(&identity, &source.root_identity) {
                return Err(copy_error(
                    ErrorCode::InvalidInput,
                    "invalid verification temp parent",
                    "verification_temp_parent_invalid",
                ));
            }
            if !source_mounts.contains(&mount_id(&handle)?) {
                return Err(PathRefusal::Mount.at(&named));
            }
            handles.push(handle);
            anchor = next;
        }
    }
    let actual = crate::fs_identity::identity_of(handles.last().ok_or_else(unavailable)?)
        .map_err(copy_acquisition_error)?
        .0;
    if !matches!(parent_lease.identity(), Some(ref expected) if crate::fs_identity::same_entry(expected, &actual))
    {
        return Err(PathRefusal::Changed.at(parent));
    }
    let result = CopyInputs {
        source,
        original,
        original_fd,
        original_identity,
        source_mount,
        cwd,
        parent: parent_lease,
        _parent_handles: handles,
    };
    result.check()?;
    Ok(result)
}

#[cfg(any(windows, target_os = "linux"))]
#[derive(Clone)]
pub(crate) struct HostBoundary {
    #[cfg(not(windows))]
    pub(crate) root: PathBuf,
    #[cfg(windows)]
    root_lease: BoundaryLease,
    root_identity: EntryIdentity,
    #[cfg(not(windows))]
    root_lease: crate::fs_identity::CheckedPathLease,
    pub(crate) registry: crate::fs_boundary_owned::Registry,
    #[cfg(target_os = "linux")]
    pub(crate) handles: Vec<Arc<std::fs::File>>,
    #[cfg(target_os = "linux")]
    anchor: PathBuf,
}

#[cfg(target_os = "linux")]
fn pin_directory(
    path: &Path,
    named: &Path,
) -> Result<(Arc<std::fs::File>, PathBuf, EntryIdentity), WeftonError> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let before = std::fs::symlink_metadata(path).map_err(|e| io_error(&e))?;
    if before.file_type().is_symlink() {
        return Err(PathRefusal::Link.at(named));
    }
    if !before.is_dir() {
        return Err(if before.is_file() {
            PathRefusal::DirectoryRequired
        } else {
            PathRefusal::Special
        }
        .at(named));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| {
            if e.raw_os_error() == Some(libc::ELOOP) {
                PathRefusal::Link.at(named)
            } else if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) {
                PathRefusal::Changed.at(named)
            } else {
                io_error(&e)
            }
        })?;
    let (identity, _) = crate::fs_identity::identity_of_at(&file, named)?;
    if identity.kind != EntryKind::Directory
        || identity.device != before.dev()
        || identity.inode != before.ino()
        || identity.birth_time != before.created().unwrap_or(std::time::UNIX_EPOCH)
    {
        return Err(PathRefusal::Changed.at(named));
    }
    let anchor = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
    let anchored = std::fs::symlink_metadata(anchor.join(".")).map_err(|_| unavailable())?;
    if anchored.dev() != identity.device || anchored.ino() != identity.inode {
        return Err(unavailable());
    }
    Ok((Arc::new(file), anchor, identity))
}

pub(crate) fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy().to_string();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return PathBuf::from(rest);
        }
    }
    path
}

#[cfg(target_os = "linux")]
pub(crate) fn acquire_boundary(request: &AcquisitionRequest) -> Result<HostBoundary, WeftonError> {
    let root = strip_verbatim(
        std::fs::canonicalize(&request.registered_source).map_err(|e| io_error(&e))?,
    );
    let root_lease = crate::fs_identity::checked_path(&root, false)?;
    let identity = root_lease
        .identity()
        .ok_or_else(|| PathRefusal::Changed.at(&root))?;
    if identity.kind != EntryKind::Directory
        || !crate::fs_identity::same_entry(&identity, &request.authorized_identity)
    {
        return Err(PathRefusal::Changed.at(&root));
    }
    #[cfg(target_os = "linux")]
    {
        let (first, mut anchor, _) = pin_directory(Path::new("/"), Path::new("/"))?;
        let mut handles = vec![first];
        let mut named = PathBuf::from("/");
        for part in root.components() {
            if let std::path::Component::Normal(name) = part {
                named.push(name);
                let (handle, next, _) = pin_directory(&anchor.join(name), &named)?;
                handles.push(handle);
                anchor = next;
            }
        }
        let last = handles.last().ok_or_else(unavailable)?;
        let (actual, _) = crate::fs_identity::identity_of(last)?;
        if !crate::fs_identity::same_entry(&actual, &identity) {
            return Err(PathRefusal::Changed.at(&root));
        }
        root_lease.check()?;
        Ok(HostBoundary {
            root,
            root_identity: identity,
            root_lease,
            registry: crate::fs_boundary_owned::new_registry(),
            handles,
            anchor,
        })
    }
}

fn boundary_available(root: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        let _ = root;
        pin_directory(Path::new("/"), Path::new("/")).is_ok()
    }
    #[cfg(windows)]
    {
        win::boundary_available(root)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = root;
        false
    }
}

pub(crate) fn relative_parts(path: &Path) -> Result<Vec<&std::ffi::OsStr>, WeftonError> {
    let invalid = || PathRefusal::Invalid.at(path);
    let text = path.to_str().ok_or_else(invalid)?;
    if path.is_absolute() || text.contains('\0') {
        return Err(invalid());
    }
    // `:` starts an alternate data stream on Windows only; `\` is a separator
    // on Windows only. On Linux both are ordinary file-name characters (a
    // review copy holds them as they are), with no traversal power: only `/`
    // and NUL are special there.
    if cfg!(windows) && text.contains(':') {
        return Err(invalid());
    }
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    #[cfg(windows)]
    let parts = text.split(['/', '\\']);
    #[cfg(not(windows))]
    let parts = text.split('/');
    for part in parts {
        if part.is_empty() || part == "." || part == ".." {
            return Err(invalid());
        }
        #[cfg(windows)]
        {
            if part.ends_with('.')
                || part.trim() != part
                || part
                    .chars()
                    .any(|c| c < ' ' || matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
            {
                return Err(invalid());
            }
            let base = part.split('.').next().unwrap_or("").to_ascii_uppercase();
            if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                || (base.len() == 4
                    && (base.starts_with("COM") || base.starts_with("LPT"))
                    && matches!(base.as_bytes()[3], b'1'..=b'9'))
            {
                return Err(invalid());
            }
        }
        result.push(std::ffi::OsStr::new(part));
    }
    Ok(result)
}

#[cfg(target_os = "linux")]
#[derive(Clone)]
pub(crate) struct BoundaryLease {
    root: crate::fs_identity::CheckedPathLease,
    checked: crate::fs_identity::CheckedPathLease,
    pub(crate) path: PathBuf,
    #[cfg(target_os = "linux")]
    pub(crate) _handles: Vec<Arc<std::fs::File>>,
}
#[cfg(any(windows, target_os = "linux"))]
impl BoundaryLease {
    fn named_path(&self) -> &Path {
        #[cfg(windows)]
        {
            &self.path
        }
        #[cfg(target_os = "linux")]
        {
            self.checked.path()
        }
    }
}
#[cfg(target_os = "linux")]
impl PinnedEntry for BoundaryLease {
    fn identity(&self) -> Option<EntryIdentity> {
        self.checked.identity()
    }
    fn check(&self) -> Result<(), WeftonError> {
        self.root.check()?;
        self.checked.check()?;
        let named = self.checked.path();
        let actual = crate::fs_identity::open_entry_at(&self.path, named)
            .map_err(|error| crate::fs_identity::recheck_error(named, error))?;
        match (self.checked.identity(), actual) {
            (None, None) => Ok(()),
            (Some(expected), Some((actual, links)))
                if crate::fs_identity::same_entry(&expected, &actual)
                    && (actual.kind != EntryKind::File || links == 1) =>
            {
                Ok(())
            }
            (Some(_), Some((actual, links))) if actual.kind == EntryKind::File && links != 1 => {
                Err(PathRefusal::HardLink.at(named))
            }
            _ => Err(PathRefusal::Changed.at(named)),
        }
    }
    fn check_parents(&self) -> Result<(), WeftonError> {
        self.root.check()?;
        self.checked.check_parents()
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

#[cfg(any(windows, target_os = "linux"))]
impl HostBoundary {
    #[cfg(not(windows))]
    pub(crate) fn make_lease(
        &self,
        relative: &Path,
        options: &LeaseOptions,
    ) -> Result<BoundaryLease, WeftonError> {
        let parts = relative_parts(relative)?;
        self.validate_for_launch()?;
        let named = self.root.join(relative);
        let checked = crate::fs_identity::checked_path(&named, options.allow_missing)?;
        if options.directory
            && !matches!(
                checked.identity(),
                Some(EntryIdentity {
                    kind: EntryKind::Directory,
                    ..
                })
            )
        {
            return Err(PathRefusal::DirectoryRequired.at(&named));
        }
        #[cfg(target_os = "linux")]
        let (path, handles) = {
            let mut handles = self.handles.clone();
            let mut anchor = self.anchor.clone();
            let mut current = self.root.clone();
            let parent_count = if options.directory {
                parts.len()
            } else {
                parts.len().saturating_sub(1)
            };
            for part in parts.iter().take(parent_count) {
                current.push(part);
                let (handle, next, _) = pin_directory(&anchor.join(part), &current)?;
                handles.push(handle);
                anchor = next;
            }
            let path = if options.directory || parts.is_empty() {
                anchor.join(".")
            } else {
                anchor.join(parts[parts.len() - 1])
            };
            (path, handles)
        };
        let lease = BoundaryLease {
            root: self.root_lease.clone(),
            checked,
            path,
            #[cfg(target_os = "linux")]
            _handles: handles,
        };
        lease.check()?;
        Ok(lease)
    }
    fn read_up_to(&self, relative: &Path, max: u64) -> Result<Vec<u8>, WeftonError> {
        use std::io::Read;
        self.checked_read(relative, |file| {
            let mut bytes = Vec::new();
            file.take(max)
                .read_to_end(&mut bytes)
                .map_err(|e| io_error_at(relative, &e))?;
            Ok(bytes)
        })
    }
}

#[cfg(any(windows, target_os = "linux"))]
impl FilesystemBoundary for HostBoundary {
    fn identity(&self) -> EntryIdentity {
        self.root_identity.clone()
    }
    #[cfg(target_os = "linux")]
    fn verify_private_root(&self) -> Result<(), WeftonError> {
        let handle = self.handles.last().ok_or_else(unavailable)?;
        let stat = rustix::fs::fstat(handle.as_ref())
            .map_err(|error| io_error(&std::io::Error::from(error)))?;
        if stat.st_uid != rustix::process::geteuid().as_raw() {
            return Err(PathRefusal::Owner.at(&self.root));
        }
        if stat.st_mode & 0o7777 != 0o700 {
            return Err(PathRefusal::Mode.at(&self.root));
        }
        self.validate_for_launch()
    }
    #[cfg(not(windows))]
    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        self.root_lease.check()?;
        let current = crate::fs_identity::checked_path(&self.root, false)
            .map_err(|error| crate::fs_identity::recheck_error(&self.root, error))?;
        match current.identity() {
            Some(ref identity) if crate::fs_identity::same_entry(identity, &self.root_identity) => {
                Ok(())
            }
            _ => Err(PathRefusal::Changed.at(&self.root)),
        }
    }
    fn lease(
        &self,
        relative: &Path,
        options: &LeaseOptions,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        self.make_lease(relative, options)
            .map(|lease| Box::new(lease) as Box<dyn PinnedEntry>)
    }
    fn stat(&self, relative: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
        let lease = self.make_lease(
            relative,
            &LeaseOptions {
                allow_missing: true,
                directory: false,
            },
        )?;
        lease.check()?;
        Ok(lease.identity())
    }
    fn file_mode(&self, relative: &Path, expected: &EntryIdentity) -> Result<u32, WeftonError> {
        #[cfg(windows)]
        {
            let current = self.stat(relative)?;
            if matches!(current, Some(ref identity) if identity.kind == EntryKind::File && crate::fs_identity::same_entry(identity, expected))
            {
                Ok(0o600)
            } else {
                Err(PathRefusal::Changed.at(&self.root_lease.path.join(relative)))
            }
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = self.root.join(relative);
            self.checked_read(relative, |file| {
                let (identity, _) = crate::fs_identity::identity_of_at(file, &path)?;
                if !crate::fs_identity::same_entry(&identity, expected) {
                    return Err(PathRefusal::Changed.at(&path));
                }
                let metadata = file.metadata().map_err(|error| io_error(&error))?;
                Ok(metadata.permissions().mode() & 0o7777)
            })
        }
    }
    #[cfg(not(windows))]
    fn list(&self, relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        let lease = self.make_lease(
            relative,
            &LeaseOptions {
                allow_missing: false,
                directory: true,
            },
        )?;
        let mut entries = Vec::new();
        for entry in
            std::fs::read_dir(&lease.path).map_err(|e| io_error_at(lease.named_path(), &e))?
        {
            entries.push(PathBuf::from(
                entry
                    .map_err(|e| io_error_at(lease.named_path(), &e))?
                    .file_name(),
            ));
        }
        entries.sort();
        lease.check()?;
        Ok(entries)
    }
    #[cfg(windows)]
    fn list(&self, relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        self.list_entries(relative)
            .map(|list| list.into_iter().map(|item| item.name).collect())
    }
    #[cfg(windows)]
    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        self.root_lease.check()
    }
    fn list_entries(&self, relative: &Path) -> Result<Vec<ListedEntry>, WeftonError> {
        self.list_entries_bounded(relative, usize::MAX, usize::MAX)
    }
    fn visit_names(
        &self,
        relative: &Path,
        after: u64,
        limit: usize,
        visit: &mut dyn FnMut(&std::ffi::OsStr) -> Result<bool, WeftonError>,
    ) -> Result<u64, WeftonError> {
        let directory = self.make_lease(
            relative,
            &LeaseOptions {
                allow_missing: false,
                directory: true,
            },
        )?;
        let mut left = limit;
        #[cfg(target_os = "linux")]
        {
            use rustix::fs::{Dir, Mode, OFlags, openat};
            use std::os::unix::ffi::OsStrExt;
            let fail = |err: rustix::io::Errno| {
                io_error(&std::io::Error::from_raw_os_error(err.raw_os_error()))
            };
            let parent = directory._handles.last().ok_or_else(unsafe_path)?;
            let fd = openat(
                parent.as_ref(),
                ".",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(fail)?;
            let mut entries = Dir::new(fd).map_err(fail)?;
            // A filesystem cookie, never an index in a sorted prefix.
            #[cfg(target_pointer_width = "64")]
            entries
                .seek(i64::try_from(after).map_err(|_| unsafe_path())?)
                .map_err(fail)?;
            #[cfg(not(target_pointer_width = "64"))]
            let mut index = 0u64;
            for entry in entries.by_ref() {
                let entry = entry.map_err(fail)?;
                let name = entry.file_name().to_bytes();
                if name == b"." || name == b".." {
                    continue;
                }
                #[cfg(target_pointer_width = "64")]
                let cursor = u64::try_from(entry.offset()).map_err(|_| unsafe_path())?;
                #[cfg(not(target_pointer_width = "64"))]
                let cursor = {
                    index += 1;
                    if index > 1_048_576 {
                        return Err(unsafe_path());
                    }
                    if index <= after {
                        continue;
                    }
                    index
                };
                left = left.checked_sub(1).ok_or_else(unsafe_path)?;
                if !visit(std::ffi::OsStr::from_bytes(name))? || left == 0 {
                    directory.check()?;
                    return Ok(cursor);
                }
            }
        }
        #[cfg(windows)]
        {
            // The Windows cursor belongs to one open directory. Replay
            // the ordinal within a fixed bound, using the pinned handle.
            let mut index = 0u64;
            let mut stopped = false;
            let result = directory.visit(|name, _| {
                index += 1;
                if index > 1_048_576 {
                    return Err(unsafe_path());
                }
                if index <= after {
                    return Ok(());
                }
                left = left.checked_sub(1).ok_or_else(unsafe_path)?;
                if !visit(&name)? || left == 0 {
                    stopped = true;
                    return Err(unsafe_path());
                }
                Ok(())
            });
            if stopped {
                directory.check()?;
                return Ok(index);
            }
            result?;
        }
        directory.check()?;
        Ok(0)
    }

    fn list_entries_bounded(
        &self,
        relative: &Path,
        max_entries: usize,
        max_name_bytes: usize,
    ) -> Result<Vec<ListedEntry>, WeftonError> {
        let lease = self.make_lease(
            relative,
            &LeaseOptions {
                allow_missing: false,
                directory: true,
            },
        )?;
        let mut entries = Vec::new();
        let mut remaining_name_bytes = max_name_bytes;
        let limit = || WeftonError {
            code: ErrorCode::LimitExceeded,
            message: "Directory inventory exceeded its limit / 目錄清單超出限制".into(),
            details: [(
                "reason".into(),
                JsonValue::String("patch_inventory_limit".into()),
            )]
            .into(),
        };
        #[cfg(windows)]
        lease.visit(|name, kind| {
            if entries.len() >= max_entries {
                return Err(limit());
            }
            remaining_name_bytes = remaining_name_bytes
                .checked_sub(name.as_encoded_bytes().len())
                .ok_or_else(limit)?;
            entries.push(ListedEntry {
                name: PathBuf::from(name),
                kind,
            });
            Ok(())
        })?;
        #[cfg(not(windows))]
        for entry in
            std::fs::read_dir(&lease.path).map_err(|e| io_error_at(lease.named_path(), &e))?
        {
            let entry = entry.map_err(|e| io_error_at(lease.named_path(), &e))?;
            if entries.len() >= max_entries {
                return Err(limit());
            }
            let name = entry.file_name();
            remaining_name_bytes = remaining_name_bytes
                .checked_sub(name.as_encoded_bytes().len())
                .ok_or_else(limit)?;
            #[cfg(unix)]
            let (file_type, linked) = {
                let file_type = entry
                    .file_type()
                    .map_err(|e| io_error_at(&lease.named_path().join(&name), &e))?;
                (file_type, file_type.is_symlink())
            };
            let kind = if linked {
                ListedKind::Symlink
            } else if file_type.is_dir() {
                ListedKind::Directory
            } else if file_type.is_file() {
                ListedKind::File
            } else {
                ListedKind::Other
            };
            entries.push(ListedEntry {
                name: PathBuf::from(name),
                kind,
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        lease.check()?;
        Ok(entries)
    }
    fn list_file_metadata_bounded(
        &self,
        relative: &Path,
        max_entries: usize,
        max_name_bytes: usize,
        time_budget: std::time::Duration,
    ) -> Result<ListedFiles, WeftonError> {
        let started = std::time::Instant::now();
        let directory = self.make_lease(
            relative,
            &LeaseOptions {
                allow_missing: false,
                directory: true,
            },
        )?;
        let mut files = Vec::new();
        let mut name_bytes = max_name_bytes;
        let mut complete = true;
        for (index, entry) in std::fs::read_dir(&directory.path)
            .map_err(|e| io_error(&e))?
            .enumerate()
        {
            if index == max_entries || started.elapsed() >= time_budget {
                complete = false;
                break;
            }
            let entry = entry.map_err(|e| io_error(&e))?;
            let name = entry.file_name();
            let Some(remaining) = name_bytes.checked_sub(name.as_encoded_bytes().len()) else {
                complete = false;
                break;
            };
            name_bytes = remaining;
            let metadata = match entry.metadata() {
                Ok(metadata) if metadata.is_file() => metadata,
                Ok(_) => continue,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(io_error(&error)),
            };
            #[cfg(unix)]
            let identity = {
                use std::os::unix::fs::MetadataExt;
                EntryIdentity {
                    device: metadata.dev(),
                    inode: metadata.ino(),
                    birth_time: metadata.created().unwrap_or(std::time::UNIX_EPOCH),
                    kind: EntryKind::File,
                }
            };
            #[cfg(windows)]
            let (identity, metadata) = {
                use std::os::windows::fs::MetadataExt;
                use windows_sys::Win32::Storage::FileSystem::{
                    FILE_ATTRIBUTE_REPARSE_POINT, FILE_READ_ATTRIBUTES,
                };
                if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    continue;
                }
                let file = match directory.open_child(&name, FILE_READ_ATTRIBUTES) {
                    Ok(file) => file,
                    Err(error) if error.code == ErrorCode::NotFound => continue,
                    Err(error) => return Err(error),
                };
                let (identity, _) = crate::fs_identity::identity_of(&file)?;
                if identity.kind != EntryKind::File {
                    continue;
                }
                (identity, file.metadata().map_err(|e| io_error(&e))?)
            };
            files.push(ListedFile {
                name: name.into(),
                identity,
                modified: metadata.modified().map_err(|e| io_error(&e))?,
                bytes: metadata.len(),
            });
        }
        directory.check()?;
        Ok(ListedFiles { files, complete })
    }
    fn read(&self, relative: &Path) -> Result<Vec<u8>, WeftonError> {
        self.read_up_to(relative, u64::MAX)
    }
    fn read_bounded(&self, relative: &Path, max_bytes: usize) -> Result<Vec<u8>, WeftonError> {
        self.read_up_to(relative, max_bytes as u64)
    }
    fn open_read(&self, relative: &Path) -> Result<Box<dyn std::io::Read>, WeftonError> {
        Ok(Box::new(self.open_read_checked(relative)?))
    }
    fn create_file(
        &self,
        relative: &Path,
        bytes: &[u8],
        permissions: u32,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        crate::fs_boundary_owned::create_file(self, relative, bytes, permissions)
    }
    #[cfg(not(windows))]
    fn create_file_from(
        &self,
        relative: &Path,
        source: &mut dyn std::io::Read,
        permissions: u32,
    ) -> Result<(Box<dyn wefton_state_ports::filesystem::OwnedEntry>, u64), WeftonError> {
        self.create_from(relative, source, permissions)
    }
    fn digest_file(&self, relative: &Path, max_bytes: u64) -> Result<(u64, String), WeftonError> {
        self.digest_checked(relative, max_bytes)
    }
    fn create_directory(
        &self,
        relative: &Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        crate::fs_boundary_owned::create_directory(self, relative)
    }
    fn create_private_directory(
        &self,
        relative: &Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        crate::fs_boundary_owned::create_private_directory(self, relative)
    }
    fn restrict_directory_to_owner(&self, relative: &Path) -> Result<(), WeftonError> {
        crate::fs_boundary_owned::restrict_directory_to_owner(self, relative)
    }
    fn sync_directory(&self, relative: &Path) -> Result<(), WeftonError> {
        crate::fs_boundary_owned::sync_boundary_directory(self, relative)
    }
    fn set_read_only(&self, relative: &Path, readonly: bool) -> Result<(), WeftonError> {
        #[cfg(windows)]
        {
            win::readonly(self, relative, readonly)
        }
        #[cfg(not(windows))]
        {
            crate::fs_boundary_perms::set_read_only(self, relative, readonly)
        }
    }
    #[cfg(not(windows))]
    fn read_link(&self, relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        let parts = relative_parts(relative)?;
        let invalid = || PathRefusal::Invalid.at(relative);
        let name = parts.last().ok_or_else(invalid)?;
        let parent = relative.parent().ok_or_else(invalid)?;
        let lease = self.make_lease(
            parent,
            &LeaseOptions {
                allow_missing: false,
                directory: true,
            },
        )?;
        lease.check()?;
        let path = lease.path.join(*name);
        let Some(before) = link_identity(&path)? else {
            lease.check()?;
            return Ok(None);
        };
        let target = read_link(&path).map_err(|e| io_error(&e))?;
        if link_identity(&path)? != Some(before) {
            return Err(PathRefusal::Changed.at(&self.root.join(relative)));
        }
        lease.check()?;
        Ok(Some(target))
    }
    #[cfg(not(windows))]
    fn create_symlink(
        &self,
        relative: &Path,
        target: &Path,
        directory: bool,
    ) -> Result<(), WeftonError> {
        if target.as_os_str().is_empty() {
            return Err(PathRefusal::Invalid.at(relative));
        }
        let parts = relative_parts(relative)?;
        let invalid = || PathRefusal::Invalid.at(relative);
        let name = parts.last().ok_or_else(invalid)?;
        let parent = relative.parent().ok_or_else(invalid)?;
        let lease = self.make_lease(
            parent,
            &LeaseOptions {
                allow_missing: false,
                directory: true,
            },
        )?;
        lease.check()?;
        let kind = if directory {
            LinkKind::Directory
        } else {
            LinkKind::File(FileFallback::FailClosed)
        };
        create_link(target, &lease.path.join(name), kind)?;
        lease.check()
    }
    #[cfg(windows)]
    fn read_link(&self, relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        let (parent, name) = crate::fs_boundary_owned::parent(self, relative)?;
        parent.read_link(name)
    }
    #[cfg(windows)]
    fn create_symlink(
        &self,
        relative: &Path,
        target: &Path,
        directory: bool,
    ) -> Result<(), WeftonError> {
        let (parent, name) = crate::fs_boundary_owned::parent(self, relative)?;
        parent.create_link(name, target, directory)
    }
    fn remove_link(&self, relative: &Path) -> Result<(), WeftonError> {
        let parts = relative_parts(relative)?;
        let invalid = || PathRefusal::Invalid.at(relative);
        let name = *parts.last().ok_or_else(invalid)?;
        let parent = relative.parent().ok_or_else(invalid)?;
        let lease = self.make_lease(
            parent,
            &LeaseOptions {
                allow_missing: false,
                directory: true,
            },
        )?;
        crate::fs_boundary_owned::remove_link(&lease, name)
    }
    // Elsewhere the removal needs no help (Windows clears the read-only
    // attribute before it): the default does nothing.
    #[cfg(target_os = "linux")]
    fn empty_disposable_tree(
        &self,
        relative: &Path,
        expected: &EntryIdentity,
    ) -> Result<(), WeftonError> {
        crate::fs_boundary_perms::empty_disposable_tree(self, relative, expected)
    }
    fn clear_review_scratch(
        &self,
        deadline: std::time::Instant,
    ) -> Result<Option<wefton_state_ports::filesystem::ScratchLock>, WeftonError> {
        self.validate_for_launch()?;
        #[cfg(target_os = "linux")]
        let lock = Some(
            Box::new(crate::review_scratch::clear_review_scratch(self, deadline)?)
                as wefton_state_ports::filesystem::ScratchLock,
        );
        #[cfg(windows)]
        let lock = {
            self.root_lease.clear_review_scratch(deadline)?;
            None
        };
        self.validate_for_launch()?;
        Ok(lock)
    }
    #[cfg(target_os = "linux")]
    fn lock_review_scratch(
        &self,
    ) -> Result<wefton_state_ports::filesystem::ScratchLock, WeftonError> {
        self.validate_for_launch()?;
        let lock = crate::review_scratch::lock_review_scratch(self, false)?;
        self.validate_for_launch()?;
        Ok(Box::new(lock))
    }
    fn remove_tree(&self, relative: &Path) -> Result<(), WeftonError> {
        crate::fs_boundary_tree::remove_tree(self, relative)
    }
    fn retire_entry(
        &self,
        source: Option<&Path>,
        stage: &Path,
        expected: &EntryIdentity,
        modified: Option<std::time::SystemTime>,
        owner: &str,
    ) -> Result<(), WeftonError> {
        // The caller has durably recorded the identity and the one private
        // name. Never introduce a second, undiscoverable rename on retry.
        if relative_parts(stage)?.len() != 1
            || !stage
                .to_str()
                .is_some_and(|s| s.starts_with(".wefton-removing-"))
        {
            return Err(unsafe_path());
        }
        if let Some(path) = source {
            let mut target = self.new_rename_destination(stage)?;
            let mut entry = self.acquire_owned(path, expected, owner)?;
            if let Some(at) = modified
                && entry.file_metadata()?.0 != at
            {
                return Err(PathRefusal::Changed.at(path));
            }
            entry.rename(target.as_mut())?;
            #[cfg(target_os = "linux")]
            {
                self.sync_directory(Path::new(""))?;
                self.sync_directory(path.parent().ok_or_else(unsafe_path)?)?;
            }
        }
        let directory = expected.kind == EntryKind::Directory;
        let lease = self.make_lease(
            stage,
            &LeaseOptions {
                allow_missing: false,
                directory: false,
            },
        )?;
        if lease.identity().as_ref() != Some(expected) {
            return Err(unsafe_path());
        }
        lease.check()?;
        if directory {
            #[cfg(target_os = "linux")]
            self.empty_disposable_tree(stage, expected)?;
            #[cfg(windows)]
            {
                let folder = self.make_lease(
                    stage,
                    &LeaseOptions {
                        allow_missing: false,
                        directory: true,
                    },
                )?;
                if folder.identity().as_ref() != Some(expected) {
                    return Err(unsafe_path());
                }
                folder.clear_review_scratch(
                    std::time::Instant::now() + std::time::Duration::from_secs(30),
                )?;
            }
        }
        lease.check()?;
        #[cfg(target_os = "linux")]
        {
            use rustix::fs::AtFlags;
            let fd = lease._handles.last().ok_or_else(unsafe_path)?;
            let flags = if directory {
                AtFlags::REMOVEDIR
            } else {
                AtFlags::empty()
            };
            rustix::fs::unlinkat(fd.as_ref(), stage, flags)
                .map_err(|e| io_error(&std::io::Error::from_raw_os_error(e.raw_os_error())))?;
            rustix::fs::fsync(fd.as_ref())
                .map_err(|e| io_error(&std::io::Error::from_raw_os_error(e.raw_os_error())))?;
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::Storage::FileSystem::DELETE;
            win::remove(&lease.reopen(DELETE)?)?;
            lease.sync_parent()?;
        }
        lease.check_parents()
    }
    fn remove_tree_expect(
        &self,
        relative: &Path,
        expected: &EntryIdentity,
    ) -> Result<bool, WeftonError> {
        crate::fs_boundary_tree::remove_tree_expect(self, relative, expected)
    }
    fn acquire_owned(
        &self,
        relative: &Path,
        expected: &EntryIdentity,
        ownership_ref: &str,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        crate::fs_boundary_owned::acquire_owned(self, relative, expected, ownership_ref)
    }
    fn new_child_destination(
        &self,
        relative: &Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::RenameDestination>, WeftonError> {
        crate::fs_boundary_owned::new_child_destination(self, relative)
    }
    fn new_rename_destination(
        &self,
        relative: &Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::RenameDestination>, WeftonError> {
        crate::fs_boundary_owned::new_rename_destination(self, relative)
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

pub fn authorized_filesystem_boundary(
    _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    _principal: &str,
    _scope: &wefton_feature_ports::intake::EffectScope,
    _effects: std::sync::Arc<dyn wefton_feature_ports::intake::EffectAuthorization>,
) -> Result<
    Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
    wefton_foundation::core_error::WeftonError,
> {
    authorized::acquire(_request, _principal, _scope, _effects)
}

mod authorized;

#[cfg(test)]
mod verbatim_tests {
    use super::strip_verbatim;
    use std::path::PathBuf;

    #[test]
    fn strip_verbatim_disk_unc_and_plain() {
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\C:\root")),
            PathBuf::from(r"C:\root")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\UNC\server\share\root")),
            PathBuf::from(r"\\server\share\root")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from(r"C:\root")),
            PathBuf::from(r"C:\root")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from("/tmp/root")),
            PathBuf::from("/tmp/root")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\Volume{x}\root")),
            PathBuf::from(r"\\?\Volume{x}\root")
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod copy_acquisition_tests {
    use super::*;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path();
            std::fs::create_dir(path.join("source")).unwrap();
            std::fs::create_dir(path.join("parent")).unwrap();
            Self(dir.keep())
        }
        fn request(&self) -> AcquisitionRequest {
            let source = self.0.join("source");
            AcquisitionRequest {
                authorized_identity: crate::fs_identity::checked_path(&source, false)
                    .unwrap()
                    .identity()
                    .unwrap(),
                registered_source: source,
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }
    fn assert_error(error: WeftonError, code: ErrorCode, message: &str, reason: &str) {
        assert_eq!(error.code, code);
        assert_eq!(error.message, message);
        assert_eq!(
            error.details,
            [("reason".to_string(), JsonValue::String(reason.to_string()))]
                .into_iter()
                .collect()
        );
    }
    fn unsafe_error(error: WeftonError) {
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(error.details["reason"], JsonValue::String("EUNSAFE".into()));
        let JsonValue::String(path) = &error.details["path"] else {
            panic!("path is missing")
        };
        assert!(error.message.contains(path));
    }
    #[test]
    fn safe_parent() {
        let f = Fixture::new();
        let inputs = acquire_copy_inputs(&f.request(), Path::new(""), &f.0.join("parent")).unwrap();
        inputs.check().unwrap();
    }
    #[test]
    fn public_refusal_after_acquisition() {
        use wefton_state_ports::filesystem::FilesystemPort;
        let f = Fixture::new();
        let adapter = host_filesystem_adapter(&f.0).unwrap();
        let mut copy = adapter
            .allocate_disposable_copy(&f.request(), Path::new(""), &f.0.join("parent"))
            .unwrap();
        assert_eq!(std::fs::read_dir(f.0.join("parent")).unwrap().count(), 1);
        wefton_state_ports::filesystem::release_disposable_copy(&mut copy).unwrap();
        assert_eq!(std::fs::read_dir(f.0.join("parent")).unwrap().count(), 0);
        let socket_path = f.0.join("source/socket");
        let socket = std::os::unix::net::UnixListener::bind(&socket_path).unwrap();
        assert!(
            adapter
                .allocate_disposable_copy(&f.request(), Path::new(""), &f.0.join("parent"))
                .is_err()
        );
        assert_eq!(std::fs::read_dir(f.0.join("parent")).unwrap().count(), 0);
        drop(socket);
    }
    #[test]
    fn boundary_unavailable() {
        let f = Fixture::new();
        FAIL_COPY_BOUNDARY.with(|flag| flag.set(true));
        let error = acquire_copy_inputs(&f.request(), Path::new(""), &f.0.join("parent"))
            .err()
            .unwrap();
        FAIL_COPY_BOUNDARY.with(|flag| flag.set(false));
        assert_error(
            error,
            ErrorCode::Unsupported,
            "disposable copy acquisition unavailable",
            "verification_copy_unavailable",
        );
    }
    #[test]
    fn bind_alias() {
        const CHILD: &str = "WEFTON_COPY_BIND_ALIAS_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let f = Fixture::new();
            std::fs::create_dir(f.0.join("source/child")).unwrap();
            let status = std::process::Command::new("mount")
                .args(["--bind"])
                .arg(f.0.join("source/child"))
                .arg(f.0.join("parent"))
                .status()
                .unwrap();
            assert!(status.success());
            let result = acquire_copy_inputs(&f.request(), Path::new(""), &f.0.join("parent"));
            let status = std::process::Command::new("umount")
                .arg(f.0.join("parent"))
                .status()
                .unwrap();
            assert!(status.success());
            unsafe_error(result.err().unwrap());
            return;
        }
        let probe = std::process::Command::new("unshare")
            .args(["--user", "--map-root-user", "--mount", "true"])
            .output();
        if !matches!(probe, Ok(ref output) if output.status.success()) {
            eprintln!("bind_alias skipped: cannot create user/mount namespace");
            return;
        }
        let status = std::process::Command::new("unshare")
            .args(["--user", "--map-root-user", "--mount"])
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "fs_boundary::copy_acquisition_tests::bind_alias",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
    }
    #[test]
    fn root_swap() {
        let f = Fixture::new();
        let inputs = acquire_copy_inputs(&f.request(), Path::new(""), &f.0.join("parent")).unwrap();
        std::fs::rename(f.0.join("source"), f.0.join("old")).unwrap();
        std::fs::create_dir(f.0.join("source")).unwrap();
        unsafe_error(inputs.check().unwrap_err());
    }
    #[test]
    fn parent_swap() {
        let f = Fixture::new();
        let inputs = acquire_copy_inputs(&f.request(), Path::new(""), &f.0.join("parent")).unwrap();
        std::fs::rename(f.0.join("parent"), f.0.join("old")).unwrap();
        std::fs::create_dir(f.0.join("parent")).unwrap();
        unsafe_error(inputs.check().unwrap_err());
    }
    #[test]
    fn source_alias() {
        let f = Fixture::new();
        let mut request = f.request();
        crate::link_fixture::fixture_link(
            &request.registered_source,
            f.0.join("alias"),
            crate::fs_boundary::LinkKind::Directory,
        )
        .unwrap();
        request.registered_source = f.0.join("alias");
        unsafe_error(
            acquire_copy_inputs(&request, Path::new(""), &f.0.join("parent"))
                .err()
                .unwrap(),
        );
    }
    #[test]
    fn symlink_component() {
        let f = Fixture::new();
        crate::link_fixture::fixture_link(
            f.0.join("parent"),
            f.0.join("link"),
            crate::fs_boundary::LinkKind::Directory,
        )
        .unwrap();
        unsafe_error(
            acquire_copy_inputs(&f.request(), Path::new(""), &f.0.join("link"))
                .err()
                .unwrap(),
        );
    }
    #[test]
    fn error_mapping() {
        assert_error(
            copy_acquisition_error(unavailable()),
            ErrorCode::Unsupported,
            "disposable copy acquisition unavailable",
            "verification_copy_unavailable",
        );
        assert_error(
            copy_acquisition_error(io_error(&std::io::Error::other("fixture"))),
            ErrorCode::IoError,
            "disposable copy acquisition failed",
            "verification_copy_failed",
        );
        let f = Fixture::new();
        assert_error(
            acquire_copy_inputs(&f.request(), Path::new(""), &f.0.join("source"))
                .err()
                .unwrap(),
            ErrorCode::InvalidInput,
            "invalid verification temp parent",
            "verification_temp_parent_invalid",
        );
    }
}

#[cfg(test)]
#[path = "../tests/it/support/c5_bound_root_injected.rs"]
mod c5_bound_root_injected;

#[cfg(test)]
mod no_space_tests {
    use super::{is_no_space, no_space_error};
    use wefton_foundation::core_error::{ErrorCode, JsonValue};

    #[test]
    fn full_disk_kinds_and_codes_count_as_no_space() {
        assert!(is_no_space(&std::io::Error::new(
            std::io::ErrorKind::StorageFull,
            "full"
        )));
        assert!(is_no_space(&std::io::Error::from_raw_os_error(
            libc::ENOSPC
        )));
        #[cfg(unix)]
        assert!(is_no_space(&std::io::Error::from_raw_os_error(
            libc::EDQUOT
        )));
        #[cfg(windows)]
        for code in [112, 39] {
            assert!(
                is_no_space(&std::io::Error::from_raw_os_error(code)),
                "windows disk full: {code}"
            );
        }
    }

    #[test]
    fn other_failures_are_not_no_space() {
        assert!(!is_no_space(&std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied"
        )));
        assert!(!is_no_space(&std::io::Error::from_raw_os_error(libc::EIO)));
        // ERROR_ACCESS_DENIED is not a full disk.
        #[cfg(windows)]
        assert!(!is_no_space(&std::io::Error::from_raw_os_error(5)));
        assert!(!is_no_space(&std::io::Error::other("plain")));
    }

    #[test]
    fn no_space_error_keeps_the_reason() {
        let error = no_space_error();
        assert_eq!(error.code, ErrorCode::LimitExceeded);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("disk_full".to_string()))
        );
    }
}
