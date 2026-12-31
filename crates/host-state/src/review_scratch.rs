#[cfg(target_os = "linux")]
use crate::fs_boundary::{HostBoundary, io_error};
#[cfg(target_os = "linux")]
use crate::fs_identity::PathRefusal;
#[cfg(target_os = "linux")]
use std::path::Path;
use wefton_foundation::core_error::WeftonError;

pub(crate) struct ScratchBudget {
    deadline: std::time::Instant,
    entries: usize,
}

impl ScratchBudget {
    pub(crate) fn new(deadline: std::time::Instant) -> Self {
        Self {
            deadline,
            entries: 65_536,
        }
    }

    pub(crate) fn visit(&mut self, depth: usize) -> Result<(), WeftonError> {
        if depth > 256 || self.entries == 0 || std::time::Instant::now() >= self.deadline {
            return Err(crate::fs_boundary_tree::tree_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                Some("review_scratch_limit"),
                "review scratch cleanup reached its time, depth or entry limit",
            ));
        }
        self.entries -= 1;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn clear_review_scratch(
    boundary: &HostBoundary,
    deadline: std::time::Instant,
) -> Result<std::fs::File, WeftonError> {
    use rustix::fs::{Mode, fchmod, fstat};
    let lock = lock_review_scratch(boundary, true)?;
    let path = boundary.root.as_path();
    let root = boundary
        .handles
        .last()
        .ok_or_else(|| PathRefusal::Mount.at(path))?;
    let mut budget = ScratchBudget::new(deadline);
    budget.visit(0)?;
    let mode = Mode::from_raw_mode(fstat(root).map_err(scratch_io)?.st_mode);
    if !mode.contains(Mode::RWXU) {
        fchmod(root, mode | Mode::RWXU).map_err(scratch_io)?;
    }
    clear_scratch_children(root, path, &mut budget, 0)?;
    Ok(lock)
}

#[cfg(target_os = "linux")]
pub(crate) fn lock_review_scratch(
    boundary: &HostBoundary,
    create: bool,
) -> Result<std::fs::File, WeftonError> {
    use rustix::fs::{AtFlags, FlockOperation, StatxFlags, flock, statx};
    let path = boundary.root.as_path();
    let [.., envelope, parent, root] = boundary.handles.as_slice() else {
        return Err(PathRefusal::Mount.at(path));
    };
    let mount = |file: &std::fs::File| {
        let info = statx(file, c"", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID).map_err(scratch_io)?;
        StatxFlags::from_bits_retain(info.stx_mask)
            .contains(StatxFlags::MNT_ID)
            .then_some(info.stx_mnt_id)
            .ok_or_else(|| PathRefusal::Mount.at(path))
    };
    let mount_id = mount(root)?;
    if mount_id != mount(parent)? || mount_id != mount(envelope)? {
        return Err(PathRefusal::Mount.at(path));
    }
    let lock = turn_lock(parent, &path.with_file_name("turn.lock"), create)?;
    flock(&lock, FlockOperation::NonBlockingLockExclusive).map_err(|error| {
        if error == rustix::io::Errno::WOULDBLOCK {
            crate::fs_boundary_tree::tree_error(
                wefton_foundation::core_error::ErrorCode::Conflict,
                Some("review_scratch_busy"),
                "a review sandbox is still using this directory",
            )
        } else {
            scratch_io(error)
        }
    })?;
    Ok(lock)
}

/// The lock of a reviewer's turn: a file beside the scratch folder, which the
/// sandbox does not mount. The sandbox keeps this handle open, and what runs
/// inside reaches every handle through /proc, so it must never be a folder:
/// `/proc/1/fd/N/..` would walk out into the host. Its length and mode are not
/// checked, because the sandbox can change them and must not block the retry.
#[cfg(target_os = "linux")]
fn turn_lock(
    parent: &std::fs::File,
    path: &Path,
    create: bool,
) -> Result<std::fs::File, WeftonError> {
    use rustix::fs::{Mode, OFlags, openat};
    use std::os::unix::fs::MetadataExt;
    let mut flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    flags.set(OFlags::CREATE, create);
    let lock = std::fs::File::from(openat(parent, c"turn.lock", flags, Mode::RUSR).map_err(
        |error| {
            if error == rustix::io::Errno::LOOP {
                PathRefusal::Link.at(path)
            } else {
                scratch_io(error)
            }
        },
    )?);
    let meta = lock.metadata().map_err(|error| io_error(&error))?;
    if !meta.is_file() {
        return Err(PathRefusal::FileRequired.at(path));
    }
    if meta.uid() != rustix::process::geteuid().as_raw() {
        return Err(PathRefusal::Owner.at(path));
    }
    Ok(lock)
}

#[cfg(target_os = "linux")]
fn scratch_io(error: rustix::io::Errno) -> WeftonError {
    use wefton_foundation::core_error::ErrorCode;
    crate::fs_boundary_tree::tree_error(
        ErrorCode::IoError,
        None,
        &std::io::Error::from(error).to_string(),
    )
}

#[cfg(target_os = "linux")]
fn clear_scratch_children(
    directory: &std::fs::File,
    path: &Path,
    budget: &mut ScratchBudget,
    depth: usize,
) -> Result<(), WeftonError> {
    use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags, ResolveFlags};
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    let mut entries = Dir::read_from(directory).map_err(scratch_io)?;
    while let Some(entry) = entries.read() {
        let entry = entry.map_err(scratch_io)?;
        let name = entry.file_name();
        if name == c"." || name == c".." {
            continue;
        }
        budget.visit(depth)?;
        let child_path = path.join(std::ffi::OsStr::from_bytes(name.to_bytes()));
        // O_PATH opens even an unreadable directory or a socket without I/O.
        // NO_XDEV also rejects bind mounts whose device number is unchanged.
        let pin = fs::openat2(
            directory,
            name,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )
        .map_err(scratch_io)?;
        let stat = fs::fstat(&pin).map_err(scratch_io)?;
        let flags = if FileType::from_raw_mode(stat.st_mode) == FileType::Directory {
            let mode = Mode::from_raw_mode(stat.st_mode);
            if !mode.contains(Mode::RWXU) {
                // Change permissions through the mount-checked handle only.
                fs::chmod(
                    format!("/proc/self/fd/{}", pin.as_raw_fd()),
                    mode | Mode::RWXU,
                )
                .map_err(scratch_io)?;
            }
            let child = fs::openat(
                &pin,
                c".",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(scratch_io)?;
            clear_scratch_children(&std::fs::File::from(child), &child_path, budget, depth + 1)?;
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        let named = fs::statat(directory, name, AtFlags::SYMLINK_NOFOLLOW).map_err(scratch_io)?;
        if (named.st_dev, named.st_ino) != (stat.st_dev, stat.st_ino) {
            return Err(PathRefusal::Changed.at(&child_path));
        }
        fs::unlinkat(directory, name, flags).map_err(scratch_io)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::fs_boundary::host_filesystem_adapter;
    use std::{
        fs,
        time::{Duration, Instant},
    };
    use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemPort};

    #[test]
    fn review_scratch_reset_unlinks_leaves_and_preserves_outside_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let scratch = root.join("scratch/files");
        let deep = (0..80).fold(scratch.clone(), |path, _| path.join("deep"));
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("nested"), b"left").unwrap();
        let outside = root.join("outside");
        fs::write(&outside, b"outside").unwrap();
        fs::hard_link(&outside, scratch.join("hardlink")).unwrap();
        #[cfg(target_os = "linux")]
        std::os::unix::fs::symlink(&root, scratch.join("symlink")).unwrap();
        let host = host_filesystem_adapter(&root).unwrap();
        let pin = host.checked_path(&scratch, false).unwrap();
        let original = pin.identity().unwrap();
        let boundary = host
            .acquire(&AcquisitionRequest {
                registered_source: scratch.clone(),
                authorized_identity: original.clone(),
            })
            .unwrap();
        assert!(boundary.clear_review_scratch(Instant::now()).is_err());
        assert!(deep.is_dir());
        let _lock = boundary
            .clear_review_scratch(Instant::now() + Duration::from_secs(10))
            .unwrap();
        assert!(fs::read_dir(scratch).unwrap().next().is_none());
        assert_eq!(fs::read(outside).unwrap(), b"outside");
        pin.check().unwrap();
        assert_eq!(boundary.identity(), original);
    }
}
