//! One walk over a folder tree by folder descriptors, for counting and for
//! removing. A sandboxed build can nest folders past any path length limit,
//! so no step here depends on a whole path: the walk holds the folder it is
//! in, goes down by name and comes back through `..`, checked against the
//! folder it came from. However deep the tree, at most three descriptors are
//! open. No link is followed and no mount below the top is entered.

// The fields of a file's status differ in width from system to system.
#![allow(clippy::unnecessary_cast)]

use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, Stat, fchmod, openat, statat};
use std::ffi::{CStr, CString, OsStr};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Why the walk left something alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Left {
    /// Another device, or something mounted there.
    Mounted,
    /// A folder that has to be opened up, but is another user's.
    Foreign,
    /// It could not be read; the system's error number.
    Failed(i32),
}

/// What a caller does with the entries.
pub trait Visit {
    /// A file, a link or anything else that is not a folder. `folder` holds it.
    fn file(
        &mut self,
        folder: BorrowedFd<'_>,
        name: &CStr,
        stat: &Stat,
        path: &dyn Fn() -> PathBuf,
    );
    /// A folder that is about to be read; `false` leaves it out.
    fn enter(&mut self, stat: &Stat, path: &dyn Fn() -> PathBuf) -> bool;
    /// After everything in a folder; `folder` holds that folder.
    fn leave(&mut self, folder: BorrowedFd<'_>, name: &CStr, path: &dyn Fn() -> PathBuf);
    /// Something the walk does not see into.
    fn left(&mut self, path: &dyn Fn() -> PathBuf, why: Left);
    /// Asked before every entry: `true` ends the walk.
    fn stop(&mut self) -> bool {
        false
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// Give folders of this user the owner's rights before reading them, so a
    /// read-only folder does not stop a removal.
    pub open_up: Option<u32>,
    /// A mount or another device at the top itself is left alone too.
    pub keep_top_mount: bool,
    pub deadline: Option<Instant>,
}

/// Whether the walk saw the whole tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Done,
    /// The deadline or the caller ended it.
    Stopped,
}

struct Frame {
    name: CString,
    device: u64,
    inode: u64,
    mount: Option<u64>,
    entries: Vec<CString>,
}

const FOLDER: OFlags = OFlags::DIRECTORY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// The mount a folder is on, where the system says it.
pub fn mount_id(folder: BorrowedFd<'_>) -> Option<u64> {
    mount_of(folder)
}

/// Walk one entry below an already open folder, without reopening
/// anything by path: `parent` is held by the caller, `name` is judged
/// below it, and `display` is the holding folder's path, used only to
/// name what stays. A swap of any path above or at `name` cannot steer
/// this walk outside the held folder.
pub fn walk_at(
    parent: BorrowedFd<'_>,
    name: &CStr,
    display: &Path,
    options: Options,
    visit: &mut dyn Visit,
) -> End {
    let current = match parent.try_clone_to_owned() {
        Ok(folder) => folder,
        Err(error) => {
            let whole = || display.join(name.to_string_lossy().into_owned());
            visit.left(&whole, Left::Failed(error.raw_os_error().unwrap_or(-1)));
            return End::Done;
        }
    };
    walk_from(current, display, name.to_owned(), options, visit)
}

/// Walk `top`, which may also be a single file.
pub fn walk(top: &Path, options: Options, visit: &mut dyn Visit) -> End {
    let whole = || top.to_path_buf();
    let failed = |error: rustix::io::Errno| Left::Failed(error.raw_os_error());
    let (Some(parent), Some(name)) = (top.parent(), top.file_name()) else {
        visit.left(
            &whole,
            Left::Failed(rustix::io::Errno::INVAL.raw_os_error()),
        );
        return End::Done;
    };
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let Ok(name) = CString::new(name.as_bytes()) else {
        visit.left(
            &whole,
            Left::Failed(rustix::io::Errno::INVAL.raw_os_error()),
        );
        return End::Done;
    };
    let current = match openat(
        CWD,
        parent,
        FOLDER.difference(OFlags::NOFOLLOW),
        Mode::empty(),
    ) {
        Ok(folder) => folder,
        Err(error) => {
            visit.left(&whole, failed(error));
            return End::Done;
        }
    };
    walk_from(current, parent, name, options, visit)
}

fn walk_from(
    mut current: OwnedFd,
    parent: &Path,
    name: CString,
    options: Options,
    visit: &mut dyn Visit,
) -> End {
    let failed = |error: rustix::io::Errno| Left::Failed(error.raw_os_error());
    let held = match rustix::fs::fstat(&current) {
        Ok(stat) => stat,
        Err(error) => {
            let whole = || parent.join(name.to_string_lossy().into_owned());
            visit.left(&whole, failed(error));
            return End::Done;
        }
    };
    // The first frame is the folder that holds the top.
    let mut stack = vec![Frame {
        name: CString::default(),
        device: held.st_dev as u64,
        inode: held.st_ino as u64,
        mount: mount_of(current.as_fd()),
        entries: vec![name],
    }];
    let mut device = None;
    loop {
        if visit.stop() || options.deadline.is_some_and(|at| Instant::now() >= at) {
            return End::Stopped;
        }
        let Some(frame) = stack.last_mut() else {
            return End::Done;
        };
        if let Some(name) = frame.entries.pop() {
            let mount = frame.mount;
            let path = || path_of(parent, &stack, Some(&name));
            let stat = match statat(&current, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => stat,
                Err(error) => {
                    visit.left(&path, failed(error));
                    continue;
                }
            };
            let top_entry = stack.len() == 1;
            let guarded = !top_entry || options.keep_top_mount;
            let device = *device.get_or_insert(if options.keep_top_mount {
                stack[0].device
            } else {
                stat.st_dev as u64
            });
            if stat.st_dev as u64 != device {
                visit.left(&path, Left::Mounted);
                continue;
            }
            if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
                visit.file(current.as_fd(), &name, &stat, &path);
                continue;
            }
            if !visit.enter(&stat, &path) {
                continue;
            }
            let child = match open_child(
                current.as_fd(),
                &name,
                &stat,
                options.open_up,
                mount,
                guarded,
            ) {
                Ok(child) => child,
                Err(why) => {
                    visit.left(&path, why);
                    continue;
                }
            };
            // What mount the child is on, for its own children to be held
            // to. The child's own mount was already checked inside
            // `open_child`, before any change of mode; a refused mount is
            // untouched, byte for byte and bit for bit.
            let child_mount = mount_of(child.as_fd());
            // A folder that cannot be left again is not gone into.
            if let Err(error) = statat(&child, c"..", AtFlags::SYMLINK_NOFOLLOW) {
                visit.left(&path, failed(error));
                continue;
            }
            let entries = match names(child.as_fd()) {
                Ok(entries) => entries,
                Err((entries, error)) => {
                    visit.left(&path, failed(error));
                    entries
                }
            };
            stack.push(Frame {
                name,
                device: stat.st_dev as u64,
                inode: stat.st_ino as u64,
                mount: child_mount,
                entries,
            });
            current = child;
            continue;
        }
        // Everything in this folder is done: back up to the one that holds it.
        let Some(done) = stack.pop() else {
            return End::Done;
        };
        let Some(above) = stack.last() else {
            return End::Done;
        };
        let path = || path_of(parent, &stack, Some(&done.name));
        let up = openat(&current, c"..", FOLDER, Mode::empty()).and_then(|folder| {
            let stat = rustix::fs::fstat(&folder)?;
            if (stat.st_dev as u64, stat.st_ino as u64) == (above.device, above.inode) {
                Ok(folder)
            } else {
                // Moved away under the walk: nothing above it is touched.
                Err(rustix::io::Errno::STALE)
            }
        });
        current = match up {
            Ok(folder) => folder,
            Err(error) => {
                visit.left(&path, failed(error));
                return End::Done;
            }
        };
        visit.leave(current.as_fd(), &done.name, &path);
    }
}

fn path_of(parent: &Path, stack: &[Frame], name: Option<&CStr>) -> PathBuf {
    let mut path = parent.as_os_str().as_bytes().to_vec();
    let parts = stack.iter().skip(1).map(|frame| frame.name.as_c_str());
    for part in parts.chain(name) {
        path.push(b'/');
        path.extend_from_slice(part.to_bytes());
    }
    PathBuf::from(OsStr::from_bytes(&path))
}

/// Open a child folder, opening it up when asked. The identity is proven
/// on the open descriptor before any change of mode on that same
/// descriptor: the same device and file the walk looked at, a folder, ours
/// when it would be opened up, and on the same mount. Whatever is refused
/// is untouched, byte for byte and bit for bit.
fn open_child(
    folder: BorrowedFd<'_>,
    name: &CStr,
    stat: &Stat,
    open_up: Option<u32>,
    parent_mount: Option<u64>,
    guarded: bool,
) -> Result<OwnedFd, Left> {
    let failed = |error: rustix::io::Errno| Left::Failed(error.raw_os_error());
    let closed = stat.st_mode as u32 & 0o700 != 0o700;
    if open_up.is_some_and(|owner| closed && owner != stat.st_uid) {
        return Err(Left::Foreign);
    }
    let child = match openat(folder, name, FOLDER, Mode::empty()) {
        Ok(child) => child,
        Err(rustix::io::Errno::ACCESS) => {
            let Some(owner) = open_up else {
                return Err(failed(rustix::io::Errno::ACCESS));
            };
            unlock(folder, name, stat, owner, parent_mount, guarded)?;
            openat(folder, name, FOLDER, Mode::empty()).map_err(failed)?
        }
        Err(error) => return Err(failed(error)),
    };
    let now = rustix::fs::fstat(&child).map_err(failed)?;
    if (now.st_dev, now.st_ino) != (stat.st_dev, stat.st_ino) {
        return Err(failed(rustix::io::Errno::STALE));
    }
    if FileType::from_raw_mode(now.st_mode) != FileType::Directory {
        return Err(failed(rustix::io::Errno::NOTDIR));
    }
    let closed = now.st_mode as u32 & 0o700 != 0o700;
    if open_up.is_some_and(|owner| closed && owner != now.st_uid) {
        return Err(Left::Foreign);
    }
    if guarded && mount_of(child.as_fd()) != parent_mount {
        return Err(Left::Mounted);
    }
    if closed && open_up.is_some() {
        let rights = Mode::from_raw_mode(now.st_mode & 0o7777) | Mode::RWXU;
        fchmod(&child, rights).map_err(failed)?;
    }
    Ok(child)
}

/// Give a folder that cannot be opened its owner's rights: through a
/// descriptor of the folder itself, so nothing else can be hit, and only
/// after the identity on that descriptor is proven: the same file, ours,
/// and on the same mount.
#[cfg(target_os = "linux")]
fn unlock(
    folder: BorrowedFd<'_>,
    name: &CStr,
    stat: &Stat,
    owner: u32,
    parent_mount: Option<u64>,
    guarded: bool,
) -> Result<(), Left> {
    use std::os::fd::AsRawFd;
    let failed = |error: rustix::io::Errno| Left::Failed(error.raw_os_error());
    let held = openat(folder, name, FOLDER | OFlags::PATH, Mode::empty()).map_err(failed)?;
    let now = rustix::fs::fstat(&held).map_err(failed)?;
    if (now.st_dev, now.st_ino) != (stat.st_dev, stat.st_ino) {
        return Err(failed(rustix::io::Errno::STALE));
    }
    if owner != now.st_uid {
        return Err(Left::Foreign);
    }
    if guarded && mount_of(held.as_fd()) != parent_mount {
        return Err(Left::Mounted);
    }
    let rights = Mode::from_raw_mode(now.st_mode & 0o7777) | Mode::RWXU;
    let path = format!("/proc/self/fd/{}", held.as_raw_fd());
    rustix::fs::chmod(path.as_str(), rights).map_err(failed)
}

#[cfg(not(target_os = "linux"))]
fn unlock(
    folder: BorrowedFd<'_>,
    name: &CStr,
    stat: &Stat,
    owner: u32,
    _parent_mount: Option<u64>,
    _guarded: bool,
) -> Result<(), Left> {
    let failed = |error: rustix::io::Errno| Left::Failed(error.raw_os_error());
    // No descriptor chmod off Linux: re-read by name and refuse a swapped
    // or foreign file. The mount check is vacuous here (`mount_of` has no
    // fdinfo to read), as it is for the rest of the walk.
    let now = statat(folder, name, AtFlags::SYMLINK_NOFOLLOW).map_err(failed)?;
    if (now.st_dev, now.st_ino) != (stat.st_dev, stat.st_ino) {
        return Err(failed(rustix::io::Errno::STALE));
    }
    if owner != now.st_uid {
        return Err(Left::Foreign);
    }
    let rights = Mode::from_raw_mode(now.st_mode & 0o7777) | Mode::RWXU;
    rustix::fs::chmodat(folder, name, rights, AtFlags::SYMLINK_NOFOLLOW).map_err(failed)
}

/// The mount a folder is on, where the system says it.
fn mount_of(folder: BorrowedFd<'_>) -> Option<u64> {
    use std::os::fd::AsRawFd;
    std::fs::read_to_string(format!("/proc/self/fdinfo/{}", folder.as_raw_fd()))
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("mnt_id:")?.trim().parse().ok())
}

/// The names in a folder; with an error, the ones read before it.
fn names(folder: BorrowedFd<'_>) -> Result<Vec<CString>, (Vec<CString>, rustix::io::Errno)> {
    let mut names = Vec::new();
    let entries = match Dir::read_from(folder) {
        Ok(entries) => entries,
        Err(error) => return Err((names, error)),
    };
    for entry in entries {
        match entry {
            Ok(entry) => {
                let name = entry.file_name();
                if name != c"." && name != c".." {
                    names.push(name.to_owned());
                }
            }
            Err(error) => return Err((names, error)),
        }
    }
    Ok(names)
}
