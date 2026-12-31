#[cfg(windows)]
use crate::fs_boundary::win;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_state_ports::filesystem::{
    EntryIdentity, EntryKind, LeaseOptions, OwnedEntry, PinnedEntry, RenameDestination,
};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::DELETE;

#[cfg(not(windows))]
use crate::fs_boundary::io_error;
use crate::fs_boundary::{
    BoundaryLease, HostBoundary, existing_error, relative_parts, unsafe_path,
};

#[cfg(windows)]
#[path = "fs_boundary_owned_win.rs"]
mod win_acl;

mod creation;
mod owned_entry;
#[cfg(test)]
mod owned_tests;

#[cfg(not(windows))]
pub(crate) use creation::create_filled;
#[cfg(all(test, target_os = "linux"))]
use creation::tests_hook;
pub(crate) use creation::{
    acquire_owned, create_directory, create_file, create_private_directory,
    restrict_directory_to_owner, sync_boundary_directory,
};
use owned_entry::HostOwned;

#[derive(Clone)]
pub(crate) struct DestinationRecord {
    lease: BoundaryLease,
    relative: PathBuf,
}

pub(crate) type Registry = Arc<Mutex<std::collections::HashMap<usize, DestinationRecord>>>;

pub(crate) fn new_registry() -> Registry {
    Arc::new(Mutex::new(std::collections::HashMap::new()))
}

struct HostDestination {
    registry: Registry,
}

impl RenameDestination for HostDestination {}

impl Drop for HostDestination {
    fn drop(&mut self) {
        let key = std::ptr::from_ref(self).cast::<()>() as usize;
        if let Ok(mut entries) = self.registry.lock() {
            entries.remove(&key);
        }
    }
}

pub(crate) fn new_child_destination(
    boundary: &HostBoundary,
    relative: &Path,
) -> Result<Box<dyn RenameDestination>, WeftonError> {
    if relative_parts(relative)?.len() != 1 {
        return Err(unsafe_path());
    }
    new_rename_destination(boundary, relative)
}

pub(crate) fn new_rename_destination(
    boundary: &HostBoundary,
    relative: &Path,
) -> Result<Box<dyn RenameDestination>, WeftonError> {
    let (parent, name) = parent(boundary, relative)?;
    #[cfg(windows)]
    BoundaryLease::require_absent(parent.directory()?, name)?;
    #[cfg(not(windows))]
    match std::fs::symlink_metadata(parent.path.join(name)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Ok(_) => return Err(existing_error()),
        Err(error) => return Err(io_error(&error)),
    }
    let lease = boundary.make_lease(
        relative,
        &LeaseOptions {
            allow_missing: true,
            directory: false,
        },
    )?;
    if lease.identity().is_some() {
        return Err(existing_error());
    }
    let destination = Box::new(HostDestination {
        registry: boundary.registry.clone(),
    });
    let key = std::ptr::from_ref(destination.as_ref()).cast::<()>() as usize;
    boundary.registry.lock().map_err(|_| unsafe_path())?.insert(
        key,
        DestinationRecord {
            lease,
            relative: relative.to_path_buf(),
        },
    );
    Ok(destination)
}

#[cfg(not(windows))]
fn create_error(error: &std::io::Error, _path: &Path) -> WeftonError {
    if error.kind() == std::io::ErrorKind::AlreadyExists {
        existing_error()
    } else {
        io_error(error)
    }
}

#[cfg(unix)]
fn path_matches_file(path: &Path, expected: &EntryIdentity) -> Result<(), WeftonError> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::symlink_metadata(path).map_err(|_| unsafe_path())?;
    if !metadata.is_file()
        || crate::fs_boundary::is_link(&metadata)
        || metadata.nlink() != 1
        || metadata.dev() != expected.device
        || metadata.ino() != expected.inode
        || metadata.created().unwrap_or(std::time::UNIX_EPOCH) != expected.birth_time
    {
        return Err(unsafe_path());
    }
    Ok(())
}

pub(crate) fn restore_failed() -> WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("restore_failed".to_string()),
    );
    wefton_error(
        ErrorCode::IoError,
        "staged entry could not be restored",
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

pub(crate) fn restore_checked<F>(
    lease: &BoundaryLease,
    staged: &Path,
    expected: &EntryIdentity,
    rename: F,
) -> Result<(), WeftonError>
where
    F: FnOnce() -> std::io::Result<()>,
{
    lease.check_parents().map_err(|_| restore_failed())?;
    #[cfg(windows)]
    {
        BoundaryLease::require_absent(lease.parent()?, lease.name()?)
            .map_err(|_| restore_failed())?;
        let file = lease
            .sibling(staged.file_name().ok_or_else(restore_failed)?, DELETE)
            .map_err(|_| restore_failed())?;
        let (id, links) = crate::fs_identity::identity_of(&file).map_err(|_| restore_failed())?;
        if !crate::fs_identity::same_entry(&id, expected)
            || (id.kind == EntryKind::File && links != 1)
        {
            return Err(restore_failed());
        }
        rename().map_err(|_| restore_failed())
    }
    #[cfg(not(windows))]
    {
        match std::fs::symlink_metadata(&lease.path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(restore_failed()),
        }
        match crate::fs_identity::open_entry(staged) {
            Ok(Some((actual, links)))
                if crate::fs_identity::same_entry(expected, &actual)
                    && (actual.kind != EntryKind::File || links == 1) => {}
            _ => return Err(restore_failed()),
        }
        rename().map_err(|_| restore_failed())
    }
}

pub(crate) fn restore_stage(
    lease: &BoundaryLease,
    staged: &Path,
    expected: &EntryIdentity,
) -> Result<(), WeftonError> {
    #[cfg(windows)]
    {
        let file = lease
            .sibling(staged.file_name().ok_or_else(restore_failed)?, DELETE)
            .map_err(|_| restore_failed())?;
        if crate::fs_identity::identity_of(&file)
            .map_err(|_| restore_failed())?
            .0
            != *expected
        {
            return Err(restore_failed());
        }
        let parent = lease.parent()?;
        let name = lease.name()?;
        restore_checked(lease, staged, expected, || {
            win::rename(&file, parent, name, false)
        })
    }
    #[cfg(not(windows))]
    restore_checked(lease, staged, expected, || {
        #[cfg(target_os = "linux")]
        {
            let fd = lease
                ._handles
                .last()
                .ok_or_else(|| std::io::Error::other("missing pinned parent"))?;
            let staged_name = staged
                .file_name()
                .ok_or_else(|| std::io::Error::other("missing staged name"))?;
            let original_name = lease
                .path
                .file_name()
                .ok_or_else(|| std::io::Error::other("missing original name"))?;
            rustix::fs::renameat_with(
                fd.as_ref(),
                staged_name,
                fd.as_ref(),
                original_name,
                rustix::fs::RenameFlags::NOREPLACE,
            )
            .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))
        }
    })
}

pub(crate) fn parent<'a>(
    boundary: &HostBoundary,
    relative: &'a Path,
) -> Result<(BoundaryLease, &'a OsStr), WeftonError> {
    let parts = relative_parts(relative)?;
    let name = *parts.last().ok_or_else(unsafe_path)?;
    let parent = relative.parent().ok_or_else(unsafe_path)?;
    let lease = boundary.make_lease(
        parent,
        &LeaseOptions {
            allow_missing: false,
            directory: true,
        },
    )?;
    lease.check()?;
    Ok((lease, name))
}

fn owned(boundary: &HostBoundary, relative: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
    let lease = boundary.make_lease(
        relative,
        &LeaseOptions {
            allow_missing: false,
            directory: false,
        },
    )?;
    register_owned(boundary, relative, lease)
}

fn register_owned(
    boundary: &HostBoundary,
    relative: &Path,
    lease: BoundaryLease,
) -> Result<Box<dyn OwnedEntry>, WeftonError> {
    let identity = lease.identity().ok_or_else(unsafe_path)?;
    let entry = Box::new(HostOwned {
        lease: lease.clone(),
        identity,
        boundary: boundary.clone(),
        relative: relative.to_path_buf(),
    });
    let key = std::ptr::from_ref(entry.as_ref()).cast::<()>() as usize;
    boundary.registry.lock().map_err(|_| unsafe_path())?.insert(
        key,
        DestinationRecord {
            lease,
            relative: relative.to_path_buf(),
        },
    );
    Ok(entry)
}
#[cfg(not(windows))]
fn restore_link(
    lease: &BoundaryLease,
    original: &Path,
    staged: &Path,
    expected: (u64, u64),
) -> Result<(), WeftonError> {
    lease.check().map_err(|_| restore_failed())?;
    match std::fs::symlink_metadata(original) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        _ => return Err(restore_failed()),
    }
    if !matches!(crate::fs_boundary::link_identity(staged), Ok(Some(identity)) if identity == expected)
    {
        return Err(restore_failed());
    }
    #[cfg(target_os = "linux")]
    {
        let fd = lease._handles.last().ok_or_else(restore_failed)?;
        let from = staged.file_name().ok_or_else(restore_failed)?;
        let to = original.file_name().ok_or_else(restore_failed)?;
        rustix::fs::renameat_with(
            fd.as_ref(),
            from,
            fd.as_ref(),
            to,
            rustix::fs::RenameFlags::NOREPLACE,
        )
        .map_err(|_| restore_failed())
    }
}

pub(crate) fn remove_link(lease: &BoundaryLease, name: &OsStr) -> Result<(), WeftonError> {
    remove_link_with(lease, name, || {})
}

#[cfg(windows)]
fn remove_link_with<F: FnOnce()>(
    lease: &BoundaryLease,
    name: &OsStr,
    before_stage: F,
) -> Result<(), WeftonError> {
    lease.remove_link(name, before_stage)
}

#[cfg(not(windows))]
fn remove_link_with<F>(
    lease: &BoundaryLease,
    name: &OsStr,
    before_stage: F,
) -> Result<(), WeftonError>
where
    F: FnOnce(),
{
    let source = lease.path.join(name);
    let expected = crate::fs_boundary::link_identity(&source)?.ok_or_else(unsafe_path)?;
    let mut random = [0_u8; 16];
    getrandom::fill(&mut random).map_err(|_| unsafe_path())?;
    let mut temporary = String::from(".wefton-");
    for byte in random {
        use std::fmt::Write;
        write!(&mut temporary, "{byte:02x}").map_err(|_| unsafe_path())?;
    }
    let staged = lease.path.join(&temporary);
    lease.check()?;
    before_stage();
    #[cfg(target_os = "linux")]
    {
        let handle = lease._handles.last().ok_or_else(unsafe_path)?;
        rustix::fs::renameat_with(
            handle.as_ref(),
            name,
            handle.as_ref(),
            temporary.as_str(),
            rustix::fs::RenameFlags::NOREPLACE,
        )
        .map_err(|e| io_error(&std::io::Error::from_raw_os_error(e.raw_os_error())))?;
    }
    let staged_identity = match crate::fs_boundary::link_identity(&staged) {
        Ok(Some(identity)) => identity,
        _ => {
            crate::fs_boundary_tree::restore_unopened_at(lease, &source, &staged, true)?;
            return Err(unsafe_path());
        }
    };
    if staged_identity != expected {
        restore_link(lease, &source, &staged, staged_identity)?;
        return Err(unsafe_path());
    }
    #[cfg(target_os = "linux")]
    let result = {
        let handle = lease._handles.last().ok_or_else(unsafe_path)?;
        rustix::fs::unlinkat(
            handle.as_ref(),
            temporary.as_str(),
            rustix::fs::AtFlags::empty(),
        )
        .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))
    };
    if let Err(error) = result {
        restore_link(lease, &source, &staged, staged_identity)?;
        return Err(io_error(&error));
    }
    lease.check()
}
#[cfg(all(test, windows))]
use win::sync_directory;
