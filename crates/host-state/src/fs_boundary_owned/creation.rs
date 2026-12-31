//! Exclusive creation for the native filesystem boundary.
#[cfg(not(windows))]
use super::create_error;
#[cfg(unix)]
use super::path_matches_file;
#[cfg(windows)]
use super::register_owned;
#[cfg(windows)]
use super::win_acl;
use super::{owned, parent};
use crate::fs_boundary::{
    BoundaryLease, HostBoundary, io_error, is_no_space, no_space_error, relative_parts, unsafe_path,
};
use std::ffi::OsStr;
use std::io::Write;
use std::path::Path;
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::filesystem::{
    EntryIdentity, EntryKind, LeaseOptions, OwnedEntry, PinnedEntry,
};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_WRITE;

#[cfg(windows)]
pub(crate) fn create_file(
    boundary: &HostBoundary,
    relative: &Path,
    bytes: &[u8],
    permissions: u32,
) -> Result<Box<dyn OwnedEntry>, WeftonError> {
    create_windows(boundary, relative, Some(bytes), permissions & 0o077 == 0)
}

#[cfg(windows)]
fn create_windows(
    boundary: &HostBoundary,
    relative: &Path,
    bytes: Option<&[u8]>,
    owner_only: bool,
) -> Result<Box<dyn OwnedEntry>, WeftonError> {
    let (parent, name) = parent(boundary, relative)?;
    let create = |descriptor| {
        parent.create_with_security(name, bytes.is_none(), descriptor, |file| {
            let lease = parent.created_child(name, file)?;
            if let Some(bytes) = bytes {
                file.write_all(bytes).map_err(|error| {
                    if is_no_space(&error) {
                        no_space_error()
                    } else {
                        io_error(&error)
                    }
                })?;
                lease.check()?;
            }
            register_owned(boundary, relative, lease)
        })
    };
    if owner_only && bytes.is_some() {
        crate::file_credential_store::with_owner_only_attributes(0, |attributes| {
            create(attributes.lpSecurityDescriptor)
        })
    } else if owner_only {
        win_acl::with_private_descriptor(create)
    } else {
        create(std::ptr::null_mut())
    }
}

#[cfg(not(windows))]
pub(crate) fn create_file(
    boundary: &HostBoundary,
    relative: &Path,
    bytes: &[u8],
    permissions: u32,
) -> Result<Box<dyn OwnedEntry>, WeftonError> {
    create_filled(boundary, relative, permissions, |file| {
        file.write_all(bytes)
    })
}

/// A new file that `fill` writes; it is removed again when `fill` fails.
#[cfg(not(windows))]
pub(crate) fn create_filled(
    boundary: &HostBoundary,
    relative: &Path,
    permissions: u32,
    fill: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> Result<Box<dyn OwnedEntry>, WeftonError> {
    let (parent, name) = parent(boundary, relative)?;
    let path = parent.path.join(name);
    #[cfg(target_os = "linux")]
    let mut file = {
        let fd = parent._handles.last().ok_or_else(unsafe_path)?;
        let flags = rustix::fs::OFlags::WRONLY
            | rustix::fs::OFlags::CREATE
            | rustix::fs::OFlags::EXCL
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::CLOEXEC;
        let mode = rustix::fs::Mode::from_bits_truncate(permissions | 0o400);
        let fd = rustix::fs::openat(fd.as_ref(), name, flags, mode).map_err(|e| {
            create_error(&std::io::Error::from_raw_os_error(e.raw_os_error()), &path)
        })?;
        std::fs::File::from(fd)
    };
    let (created, links) = crate::fs_identity::identity_of(&file)?;
    if created.kind != EntryKind::File || links != 1 {
        return Err(unsafe_path());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(permissions | 0o400))
            .map_err(|e| io_error(&e))?;
    }
    parent.check()?;
    let entry = owned(boundary, relative)?;
    if !crate::fs_identity::same_entry(&entry.identity(), &created) {
        return Err(unsafe_path());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(error) = file.set_permissions(std::fs::Permissions::from_mode(permissions)) {
            drop(file);
            let _ = entry.remove();
            return Err(io_error(&error));
        }
    }
    if let Err(error) = fill(&mut file) {
        // Read the failure before the partial file is removed: afterwards
        // the freed space hides that the disk was full.
        let no_space = is_no_space(&error);
        drop(file);
        let _ = entry.remove();
        if no_space {
            return Err(no_space_error());
        }
        return Err(io_error(&error));
    }
    parent.check()?;
    let (after, links) = crate::fs_identity::identity_of(&file)?;
    if links != 1 || !crate::fs_identity::same_entry(&created, &after) {
        return Err(unsafe_path());
    }
    #[cfg(unix)]
    path_matches_file(&path, &created)?;
    Ok(entry)
}

pub(crate) fn create_directory(
    boundary: &HostBoundary,
    relative: &Path,
) -> Result<Box<dyn OwnedEntry>, WeftonError> {
    create_directory_with_mode(boundary, relative, 0o777, false)
}

pub(crate) fn create_private_directory(
    boundary: &HostBoundary,
    relative: &Path,
) -> Result<Box<dyn OwnedEntry>, WeftonError> {
    create_directory_with_mode(boundary, relative, 0o700, true)
}

pub(crate) fn restrict_directory_to_owner(
    boundary: &HostBoundary,
    relative: &Path,
) -> Result<(), WeftonError> {
    let (parent, name) = parent(boundary, relative)?;
    let path = parent.path.join(name);
    let recorded = restrict_and_record(&parent, name, &path)?;
    parent.check()?;
    let entry = owned(boundary, relative)?;
    if !is_recorded_directory(&entry.identity(), recorded) {
        return Err(unsafe_path());
    }
    Ok(())
}

type Recorded = Option<(u64, u64)>;

fn restrict_and_record(
    parent: &BoundaryLease,
    name: &OsStr,
    path: &Path,
) -> Result<Recorded, WeftonError> {
    #[cfg(unix)]
    let recorded = Some(restrict_owner_only(parent, name, path)?);
    #[cfg(windows)]
    let recorded = {
        let _ = path;
        let file = parent.open_child(name, 0x0002_0000 | 0x0004_0000)?;
        Some(win_acl::restrict_owner_only(&file, path)?)
    };
    #[cfg(not(any(unix, windows)))]
    let recorded = {
        let _ = (parent, name, path);
        None
    };
    #[cfg(test)]
    tests_hook::run();
    Ok(recorded)
}

/// Fsync a directory pinned through the boundary, so entries created below
/// it are durable. Only directories are accepted; file entries keep using
/// `HostOwned::sync`, which refuses directories.
pub(crate) fn sync_boundary_directory(
    boundary: &HostBoundary,
    relative: &Path,
) -> Result<(), WeftonError> {
    let lease = boundary.make_lease(
        relative,
        &LeaseOptions {
            allow_missing: false,
            directory: true,
        },
    )?;
    lease.check()?;
    let identity = lease.identity().ok_or_else(unsafe_path)?;
    if identity.kind != EntryKind::Directory {
        return Err(unsafe_path());
    }
    #[cfg(target_os = "linux")]
    {
        // A directory lease pins every component including the target
        // itself, so the last handle IS the directory: verify it still
        // names the leased entry and flush it directly.
        let dir = lease._handles.last().ok_or_else(unsafe_path)?;
        let (actual, _) = crate::fs_identity::identity_of(dir)?;
        if !crate::fs_identity::same_entry(&identity, &actual) {
            return Err(unsafe_path());
        }
        dir.sync_all().map_err(|e| io_error(&e))?;
    }
    #[cfg(windows)]
    {
        lease
            .reopen(FILE_GENERIC_WRITE)?
            .sync_all()
            .map_err(|e| io_error(&e))?;
    }
    lease.check()
}

fn is_recorded_directory(found: &EntryIdentity, recorded: Recorded) -> bool {
    found.kind == EntryKind::Directory
        && recorded.is_none_or(|(device, inode)| found.device == device && found.inode == inode)
}

#[cfg(unix)]
fn restrict_owner_only(
    parent: &BoundaryLease,
    name: &OsStr,
    path: &Path,
) -> Result<(u64, u64), WeftonError> {
    #[cfg(target_os = "linux")]
    {
        use crate::fs_identity::PathRefusal;
        use rustix::fs::{Mode, OFlags};
        let fail =
            |e: rustix::io::Errno| io_error(&std::io::Error::from_raw_os_error(e.raw_os_error()));
        let parent_fd = parent._handles.last().ok_or_else(unsafe_path)?;
        let dir = rustix::fs::openat(
            parent_fd.as_ref(),
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(fail)?;
        let me = rustix::process::geteuid().as_raw();
        let before = rustix::fs::fstat(&dir).map_err(fail)?;
        if before.st_uid != me {
            return Err(PathRefusal::Owner.at(path));
        }
        rustix::fs::fchmod(&dir, Mode::from_bits_truncate(0o700)).map_err(fail)?;
        let after = rustix::fs::fstat(&dir).map_err(fail)?;
        if after.st_dev != before.st_dev || after.st_ino != before.st_ino {
            return Err(PathRefusal::Changed.at(path));
        }
        if after.st_uid != me {
            return Err(PathRefusal::Owner.at(path));
        }
        if after.st_mode & 0o7777 != 0o700 {
            return Err(PathRefusal::Mode.at(path));
        }
        Ok((after.st_dev, after.st_ino))
    }
}

#[cfg(windows)]
fn create_directory_with_mode(
    boundary: &HostBoundary,
    relative: &Path,
    _mode: u32,
    owner_only: bool,
) -> Result<Box<dyn OwnedEntry>, WeftonError> {
    create_windows(boundary, relative, None, owner_only)
}

#[cfg(not(windows))]
fn create_directory_with_mode(
    boundary: &HostBoundary,
    relative: &Path,
    mode: u32,
    owner_only: bool,
) -> Result<Box<dyn OwnedEntry>, WeftonError> {
    let (parent, name) = parent(boundary, relative)?;
    let path = parent.path.join(name);
    #[cfg(target_os = "linux")]
    {
        let fd = parent._handles.last().ok_or_else(unsafe_path)?;
        rustix::fs::mkdirat(
            fd.as_ref(),
            name,
            rustix::fs::Mode::from_bits_truncate(mode),
        )
        .map_err(|e| create_error(&std::io::Error::from_raw_os_error(e.raw_os_error()), &path))?;
    }
    let recorded = if owner_only {
        restrict_and_record(&parent, name, &path)?
    } else {
        None
    };
    parent.check()?;
    let entry = owned(boundary, relative)?;
    if !is_recorded_directory(&entry.identity(), recorded) {
        return Err(unsafe_path());
    }
    Ok(entry)
}

pub(crate) fn acquire_owned(
    boundary: &HostBoundary,
    relative: &Path,
    expected: &EntryIdentity,
    ownership_ref: &str,
) -> Result<Box<dyn OwnedEntry>, WeftonError> {
    if ownership_ref.is_empty() || relative_parts(relative)?.is_empty() {
        return Err(unsafe_path());
    }
    let entry = owned(boundary, relative)?;
    if !crate::fs_identity::same_entry(&entry.identity(), expected) {
        return Err(unsafe_path());
    }
    Ok(entry)
}

#[cfg(test)]
pub(super) mod tests_hook {
    thread_local! {
        pub static AFTER_RESTRICT: std::cell::RefCell<Option<Box<dyn Fn()>>> =
            const { std::cell::RefCell::new(None) };
    }
    pub fn run() {
        AFTER_RESTRICT.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook();
            }
        });
    }
}
