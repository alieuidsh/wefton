//! Removing a folder of ours without going anywhere else: not across a device border, not
//! through anything mounted inside it (a bind mount too), not through a link, and not what
//! belongs to another user. What stays is named; the rest goes.

// The fields of a file's status differ in width from system to system.
#![allow(clippy::unnecessary_cast)]

use rustix::fs::{AtFlags, Stat, unlinkat};
use std::ffi::CStr;
use std::os::fd::BorrowedFd;
use std::path::{Path, PathBuf};
use std::time::Instant;
use wefton_foundation::dir_walk::{End, Left, Options, Visit, walk};

/// Something that was not removed, and why, in English and Traditional Chinese.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stayed {
    pub path: PathBuf,
    pub why: String,
}

const MOUNTED: &str =
    "something is mounted there, or it is on another device / 那裡掛載了其他東西，或位於另一個裝置";
const FOREIGN: &str = "it belongs to another user / 屬於其他使用者";

/// Every folder or file something is mounted on.
pub fn mount_points() -> Vec<PathBuf> {
    std::fs::read_to_string("/proc/self/mountinfo")
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.split(' ').nth(4))
        .map(|path| {
            PathBuf::from(
                path.replace("\\040", " ")
                    .replace("\\011", "\t")
                    .replace("\\134", "\\"),
            )
        })
        .collect()
}

struct Removal {
    owner: u32,
    stayed: Vec<Stayed>,
    /// How many had stayed when each open folder was entered.
    before: Vec<usize>,
    /// How many more than are named.
    unnamed: usize,
    deadline_hit: bool,
}

/// Names kept of what stayed; the rest is counted.
const NAMED: usize = 1000;

impl Removal {
    fn stay(&mut self, path: PathBuf, why: impl Into<String>) {
        if self.stayed.len() < NAMED {
            self.stayed.push(Stayed {
                path,
                why: why.into(),
            });
        } else {
            self.unnamed += 1;
        }
    }

    fn total(&self) -> usize {
        self.stayed.len() + self.unnamed
    }

    fn unlink(
        &mut self,
        folder: BorrowedFd<'_>,
        name: &CStr,
        flags: AtFlags,
        path: &dyn Fn() -> PathBuf,
    ) {
        match unlinkat(folder, name, flags) {
            Ok(()) | Err(rustix::io::Errno::NOENT) => {}
            Err(rustix::io::Errno::BUSY) => self.stay(path(), MOUNTED),
            Err(error) => self.stay(path(), std::io::Error::from(error).to_string()),
        }
    }
}

impl Visit for Removal {
    fn file(
        &mut self,
        folder: BorrowedFd<'_>,
        name: &CStr,
        stat: &Stat,
        path: &dyn Fn() -> PathBuf,
    ) {
        if stat.st_uid != self.owner {
            return self.stay(path(), FOREIGN);
        }
        self.unlink(folder, name, AtFlags::empty(), path);
    }

    fn enter(&mut self, stat: &Stat, path: &dyn Fn() -> PathBuf) -> bool {
        if stat.st_uid != self.owner {
            self.stay(path(), FOREIGN);
            return false;
        }
        self.before.push(self.total());
        true
    }

    fn leave(&mut self, folder: BorrowedFd<'_>, name: &CStr, path: &dyn Fn() -> PathBuf) {
        // A folder that still holds a named item stays without being named again.
        if self.before.pop() == Some(self.total()) {
            self.unlink(folder, name, AtFlags::REMOVEDIR, path);
        }
    }

    fn left(&mut self, path: &dyn Fn() -> PathBuf, why: Left) {
        match why {
            Left::Mounted => self.stay(path(), MOUNTED),
            Left::Foreign => self.stay(path(), FOREIGN),
            Left::Failed(code) if code == rustix::io::Errno::NOENT.raw_os_error() => {}
            Left::Failed(code) => {
                self.stay(path(), std::io::Error::from_raw_os_error(code).to_string());
            }
        }
    }
}

/// What a removal left.
#[derive(Debug, Default)]
pub struct Removed {
    pub stayed: Vec<Stayed>,
    /// All that stayed, named or not.
    pub count: usize,
    /// The deadline ended the removal: call again to go on.
    pub unfinished: bool,
}

/// Removes a folder of our own making: like [`remove_tree_within`], and a
/// folder in it that was made read-only is opened up first. Ends at
/// `deadline`.
pub fn remove_own_tree(path: &Path, owner: u32, deadline: Option<Instant>) -> Removed {
    remove(path, owner, Some(owner), deadline)
}

/// Removes `path` and what is below it, as far as it belongs to `owner` and lies on the same
/// device and mount as the folder that holds it, however deep it goes.
fn remove(path: &Path, owner: u32, open_up: Option<u32>, deadline: Option<Instant>) -> Removed {
    let mut removal = Removal {
        owner,
        stayed: Vec::new(),
        before: Vec::new(),
        unnamed: 0,
        deadline_hit: false,
    };
    let options = Options {
        open_up,
        keep_top_mount: true,
        deadline,
    };
    // Named by the real path of the folder that holds it.
    let real = path
        .parent()
        .zip(path.file_name())
        .and_then(|(parent, name)| Some(std::fs::canonicalize(parent).ok()?.join(name)));
    if let Some(real) = real {
        removal.deadline_hit = walk(&real, options, &mut removal) == End::Stopped;
    }
    Removed {
        count: removal.total(),
        unfinished: removal.deadline_hit,
        stayed: removal.stayed,
    }
}

/// Removes `path` and what is below it, as far as it belongs to `owner` and lies on the same
/// device and mount as the folder that holds it, however deep it goes. Returns what stayed;
/// empty means all of it is gone.
pub fn remove_tree_within(path: &Path, owner: u32) -> Vec<Stayed> {
    remove(path, owner, None, None).stayed
}

/// The user this process acts as.
pub fn current_owner() -> u32 {
    rustix::process::geteuid().as_raw()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn what_another_user_owns_stays_and_is_named() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = tmp.path().join("tree");
        std::fs::create_dir(&tree).unwrap();
        std::fs::write(tree.join("a"), "a").unwrap();
        // Asked to remove only another user's things, ours stay.
        let stayed = remove_tree_within(&tree, current_owner() + 1);
        assert_eq!(stayed.len(), 1);
        assert_eq!(stayed[0].why, FOREIGN);
        assert!(tree.join("a").is_file());
        assert!(remove_tree_within(&tree, current_owner()).is_empty());
        assert!(!tree.exists());
    }

    fn read_only_tree(root: &Path) -> PathBuf {
        let tree = root.join("tree");
        let bin = tree.join("bin");
        let lib = tree.join("lib");
        let deep = lib.join("deep");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(bin.join("demo"), "x").unwrap();
        std::fs::write(lib.join("helper.dat"), "x").unwrap();
        std::fs::write(deep.join("deep.dat"), "x").unwrap();
        std::fs::set_permissions(bin.join("demo"), std::fs::Permissions::from_mode(0o500)).unwrap();
        std::fs::set_permissions(
            lib.join("helper.dat"),
            std::fs::Permissions::from_mode(0o400),
        )
        .unwrap();
        std::fs::set_permissions(
            deep.join("deep.dat"),
            std::fs::Permissions::from_mode(0o000),
        )
        .unwrap();
        for dir in [&bin, &lib, &tree] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        }
        std::fs::set_permissions(&deep, std::fs::Permissions::from_mode(0o000)).unwrap();
        tree
    }

    #[test]
    fn our_own_read_only_tree_goes_whatever_its_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = read_only_tree(tmp.path());
        let removed = remove_own_tree(&tree, current_owner(), None);
        assert!(removed.stayed.is_empty(), "{:?}", removed.stayed);
        assert!(!removed.unfinished);
        assert!(!tree.exists());
    }

    #[test]
    fn opening_up_never_touches_what_belongs_to_another_user() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = read_only_tree(tmp.path());
        // Asked to remove only another user's things: every folder stays
        // named, and not one of them is opened up.
        let removed = remove_own_tree(&tree, current_owner() + 1, None);
        assert!(!removed.stayed.is_empty());
        assert!(
            removed.stayed.iter().all(|one| one.why == FOREIGN),
            "{:?}",
            removed.stayed
        );
        assert_eq!(
            std::fs::symlink_metadata(&tree)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o500,
            "a foreign folder keeps its mode"
        );
        assert!(tree.join("bin").join("demo").is_file());
        // And ours still goes afterwards.
        let removed = remove_own_tree(&tree, current_owner(), None);
        assert!(removed.stayed.is_empty(), "{:?}", removed.stayed);
        assert!(!tree.exists());
    }

    #[test]
    fn a_link_inside_is_removed_itself_and_never_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = tmp.path().join("tree");
        std::fs::create_dir(&tree).unwrap();
        let outside = tmp.path().join("outside.txt");
        std::fs::write(&outside, "mine").unwrap();
        std::os::unix::fs::symlink(&outside, tree.join("link")).unwrap();
        std::os::unix::fs::symlink(tmp.path(), tree.join("dir-link")).unwrap();
        let removed = remove_own_tree(&tree, current_owner(), None);
        assert!(removed.stayed.is_empty(), "{:?}", removed.stayed);
        assert!(!tree.exists());
        assert_eq!(std::fs::read(&outside).unwrap(), b"mine");
        assert!(tmp.path().join("outside.txt").is_file());
    }
}
