use std::path::Path;

use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::filesystem::{LeaseOptions, PinnedEntry};

use crate::fs_boundary::{HostBoundary, io_error, relative_parts, unsafe_path};

pub(crate) fn set_read_only(
    boundary: &HostBoundary,
    relative: &Path,
    readonly: bool,
) -> Result<(), WeftonError> {
    let parts = relative_parts(relative)?;
    if parts.is_empty() {
        let lease = boundary.make_lease(
            Path::new(""),
            &LeaseOptions {
                allow_missing: false,
                directory: true,
            },
        )?;
        lease.check()?;
        flip_root(&lease, readonly)?;
        return lease.check().map_err(|_| unsafe_path());
    }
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
    flip_child(&lease, name, readonly)?;
    lease.check().map_err(|_| unsafe_path())
}

/// See [`wefton_state_ports::filesystem::FilesystemBoundary::empty_disposable_tree`].
/// Deeper folders are moved up into the top one before they are opened, so the
/// walk holds two folders at most and has no depth to run out of.
#[cfg(target_os = "linux")]
pub(crate) fn empty_disposable_tree(
    boundary: &HostBoundary,
    relative: &Path,
    expected: &wefton_state_ports::filesystem::EntryIdentity,
) -> Result<(), WeftonError> {
    use rustix::fs::{AtFlags, Mode, OFlags};
    use std::ffi::OsStr;
    use std::os::fd::{AsFd, AsRawFd, OwnedFd};
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    let fail =
        |e: rustix::io::Errno| io_error(&std::io::Error::from_raw_os_error(e.raw_os_error()));
    let at = |fd: &dyn AsRawFd| format!("/proc/self/fd/{}", fd.as_raw_fd());
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut entries_left = 2_000_000usize;
    let mut spend = || {
        entries_left = entries_left.checked_sub(1).ok_or_else(unsafe_path)?;
        (Instant::now() < deadline)
            .then_some(())
            .ok_or_else(unsafe_path)
    };
    let names = |fd: &dyn AsRawFd| std::fs::read_dir(at(fd)).map_err(|e| io_error(&e));
    let is_folder = |parent: &OwnedFd, name: &OsStr| -> Result<bool, WeftonError> {
        let stat = rustix::fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(fail)?;
        Ok(stat.st_mode & libc::S_IFMT == libc::S_IFDIR)
    };
    let lease = boundary.make_lease(
        relative,
        &LeaseOptions {
            allow_missing: false,
            directory: true,
        },
    )?;
    lease.check()?;
    if lease.identity().as_ref() != Some(expected) {
        return Err(unsafe_path());
    }
    let [.., parent, handle] = lease._handles.as_slice() else {
        return Err(unsafe_path());
    };
    let mount = crate::fs_boundary::mount_id(parent.as_ref())?;
    let stays = |fd: rustix::fd::BorrowedFd<'_>| {
        (crate::fs_boundary::mount_id(fd)? == mount)
            .then_some(())
            .ok_or_else(unsafe_path)
    };
    stays(handle.as_ref().as_fd())?;
    // Check the mount before touching permissions. The same pinned folder
    // is then opened for enumeration, even if its old name has changed.
    let open_folder = |parent: &OwnedFd, name: &OsStr| -> Result<OwnedFd, WeftonError> {
        let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let pin =
            rustix::fs::openat(parent, name, flags | OFlags::PATH, Mode::empty()).map_err(fail)?;
        stays(pin.as_fd())?;
        std::fs::set_permissions(at(&pin), std::fs::Permissions::from_mode(0o700))
            .map_err(|e| io_error(&e))?;
        rustix::fs::openat(&pin, ".", flags | OFlags::RDONLY, Mode::empty()).map_err(fail)
    };
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let top = rustix::fs::openat(handle.as_ref(), ".", flags, Mode::empty()).map_err(fail)?;
    rustix::fs::fchmod(&top, Mode::from_bits_truncate(0o700)).map_err(fail)?;
    let mut moved = 0_u64;
    loop {
        spend()?;
        let mut entries = names(&top)?.peekable();
        if entries.peek().is_none() {
            return lease.check().map_err(|_| unsafe_path());
        }
        for entry in entries {
            spend()?;
            let name = entry.map_err(|e| io_error(&e))?.file_name();
            if !is_folder(&top, &name)? {
                rustix::fs::unlinkat(&top, &name, AtFlags::empty()).map_err(fail)?;
                continue;
            }
            let folder = open_folder(&top, &name)?;
            for entry in names(&folder)? {
                spend()?;
                let child = entry.map_err(|e| io_error(&e))?.file_name();
                if !is_folder(&folder, &child)? {
                    rustix::fs::unlinkat(&folder, &child, AtFlags::empty()).map_err(fail)?;
                    continue;
                }
                open_folder(&folder, &child)?;
                loop {
                    spend()?;
                    moved += 1;
                    let fresh = format!("moved-{moved}");
                    match rustix::fs::renameat(&folder, &child, &top, fresh.as_str()) {
                        Ok(()) => break,
                        Err(rustix::io::Errno::NOTEMPTY | rustix::io::Errno::NOTDIR) => {}
                        Err(error) => return Err(fail(error)),
                    }
                }
            }
            rustix::fs::unlinkat(&top, &name, AtFlags::REMOVEDIR).map_err(fail)?;
        }
    }
}

#[cfg(target_os = "linux")]
fn flip_root(lease: &crate::fs_boundary::BoundaryLease, readonly: bool) -> Result<(), WeftonError> {
    let handle = lease._handles.last().ok_or_else(unsafe_path)?;
    chmod_handle(handle, readonly)
}
#[cfg(target_os = "linux")]
fn flip_child(
    lease: &crate::fs_boundary::BoundaryLease,
    name: &std::ffi::OsStr,
    readonly: bool,
) -> Result<(), WeftonError> {
    use rustix::fs::OFlags;
    let fail = |e: rustix::io::Errno| {
        if e.raw_os_error() == libc::ELOOP {
            unsafe_path()
        } else {
            io_error(&std::io::Error::from_raw_os_error(e.raw_os_error()))
        }
    };
    let parent = lease._handles.last().ok_or_else(unsafe_path)?;
    let file = rustix::fs::openat(
        parent.as_ref(),
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        rustix::fs::Mode::empty(),
    )
    .map_err(fail)?;
    chmod_handle(&file, readonly)
}

#[cfg(target_os = "linux")]
fn chmod_handle(file: impl rustix::fd::AsFd, readonly: bool) -> Result<(), WeftonError> {
    use rustix::fs::Mode;
    let fail =
        |e: rustix::io::Errno| io_error(&std::io::Error::from_raw_os_error(e.raw_os_error()));
    let before = rustix::fs::fstat(&file).map_err(fail)?;
    let wanted = if readonly {
        before.st_mode & !0o222
    } else {
        before.st_mode | 0o200
    };
    rustix::fs::fchmod(&file, Mode::from_bits_truncate(wanted)).map_err(fail)?;
    let after = rustix::fs::fstat(&file).map_err(fail)?;
    let mode_ok = if readonly {
        after.st_mode & 0o222 == 0
    } else {
        after.st_mode & 0o200 != 0
    };
    if !mode_ok || after.st_dev != before.st_dev || after.st_ino != before.st_ino {
        return Err(unsafe_path());
    }
    Ok(())
}
