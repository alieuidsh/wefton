//! The one way the mod store reaches a file: from an open folder, one name at
//! a time.
//!
//! A [`Folder`] is an open folder handle. Every level below it is opened
//! relative to that handle and refused when it is a link, so no part of a
//! relative path can lead outside. A relative path is checked before anything
//! is opened: `/`-separated names only, no empty name, no `.` or `..`, no
//! backslash, and no `:` (which would start a drive prefix or a stream name on
//! Windows). Files and folders are created private to the current user from
//! the start.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::time::Duration;
use std::time::SystemTime;
#[cfg(target_os = "linux")]
use wefton_foundation::retention_dir::{RetentionDir, remove_identified};

use wefton_state_ports::mod_store::{PackEntry, PackEntryKind};

#[cfg(unix)]
#[path = "mod_store_beneath_unix.rs"]
mod os;
#[cfg(windows)]
#[path = "mod_store_beneath_windows.rs"]
mod os;

/// Why a folder could not be entered or a name could not be used.
#[derive(Debug)]
pub(super) enum Fault {
    /// A link stands where a folder or file was expected.
    Link,
    /// Nothing of the expected kind is there.
    Missing,
    /// Something of another kind is there.
    Other,
    /// The operating system refused.
    Io,
}

impl From<io::Error> for Fault {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Fault::Missing,
            _ => Fault::Io,
        }
    }
}

/// The names of a pack-relative path, or `None` when it is not one.
pub(super) fn parts(rel: &str) -> Option<Vec<&str>> {
    if rel.contains(['\\', ':', '\0']) {
        return None;
    }
    let parts: Vec<&str> = rel.split('/').collect();
    parts
        .iter()
        .all(|part| !part.is_empty() && *part != "." && *part != "..")
        .then_some(parts)
}

pub(super) struct Folder {
    handle: File,
    path: PathBuf,
}

impl Folder {
    /// Opens a folder the user named (a pack folder): a link there is refused.
    pub(super) fn root(path: &Path) -> Result<Folder, Fault> {
        // Dropping a trailing separator keeps a link from being followed.
        let path: PathBuf = path.components().collect();
        let handle = os::open_root(&path, false)?;
        Ok(Folder { handle, path })
    }

    /// Opens wefton's own data folder, which the user may have placed behind
    /// a link.
    pub(super) fn trusted(path: &Path) -> Result<Folder, Fault> {
        let handle = os::open_root(path, true)?;
        Ok(Folder {
            handle,
            path: path.to_owned(),
        })
    }

    /// The folder `name` directly below this one.
    pub(super) fn folder(&self, name: &str) -> Result<Folder, Fault> {
        Ok(Folder {
            handle: os::open_folder(&self.handle, name)?,
            path: self.path.join(name),
        })
    }

    /// The folder `name`, created private when it does not exist yet.
    pub(super) fn ensure_folder(&self, name: &str) -> Result<Folder, Fault> {
        match os::create_folder(&self.handle, name) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        self.folder(name)
    }

    /// A new private folder `name`; fails when the name is taken.
    pub(super) fn new_folder(&self, name: &str) -> io::Result<()> {
        os::create_folder(&self.handle, name)
    }

    /// Creates `rel` below this folder as a new private file holding `bytes`.
    pub(super) fn create(&self, rel: &str, bytes: &[u8]) -> Result<(), Fault> {
        let parts = parts(rel).ok_or(Fault::Other)?;
        let (name, above) = parts.split_last().ok_or(Fault::Other)?;
        let mut held: Option<Folder> = None;
        for part in above {
            held = Some(held.as_ref().unwrap_or(self).ensure_folder(part)?);
        }
        let parent = held.as_ref().unwrap_or(self);
        os::create_file(&parent.handle, name)?.write_all(bytes)?;
        Ok(())
    }

    /// Reads `rel` below this folder, never more than one byte past `limit`.
    pub(super) fn read(&self, rel: &str, limit: u64) -> PackEntry {
        let Some(parts) = parts(rel) else {
            return PackEntry::status(PackEntryKind::Other);
        };
        let Some((name, above)) = parts.split_last() else {
            return PackEntry::status(PackEntryKind::Other);
        };
        let mut held: Option<Folder> = None;
        for part in above {
            held = match held.as_ref().unwrap_or(self).folder(part) {
                Ok(folder) => Some(folder),
                Err(fault) => return PackEntry::status(kind_of(fault, PackEntryKind::Missing)),
            };
        }
        let parent = held.as_ref().unwrap_or(self);
        let file = match os::open_file(&parent.handle, name) {
            Ok(file) => file,
            Err(fault) => {
                return PackEntry::status(kind_of(fault, PackEntryKind::Other));
            }
        };
        // The exact length, so the refusal can name what was found.
        let actual = file
            .metadata()
            .map(|meta| meta.len())
            .unwrap_or(limit.saturating_add(1));
        let mut bytes = Vec::new();
        if file
            .take(limit.saturating_add(1))
            .read_to_end(&mut bytes)
            .is_err()
        {
            return PackEntry::status(PackEntryKind::Unreadable);
        }
        if bytes.len() as u64 > limit {
            // Prefer the filesystem length; fall back to what was read past
            // the limit when the length is unknown or the file grew mid-read.
            let size = actual.max(bytes.len() as u64);
            return PackEntry::status(PackEntryKind::TooLarge { size });
        }
        PackEntry::regular(bytes)
    }

    /// The names directly below this folder.
    pub(super) fn names(&self) -> io::Result<Vec<String>> {
        os::names(&self.handle, &self.path)
    }

    /// When `name` was last changed, not following a link.
    pub(super) fn modified(&self, name: &str) -> Option<SystemTime> {
        std::fs::symlink_metadata(self.path.join(name))
            .and_then(|meta| meta.modified())
            .ok()
    }

    /// Renames `from` to `to`, both directly below this folder.
    pub(super) fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        os::rename(&self.handle, &self.path, from, to)
    }

    /// Removes `name` and everything below it; a link is removed itself and
    /// never followed.
    pub(super) fn remove(&self, name: &str) -> io::Result<()> {
        os::remove(&self.handle, &self.path, name)
    }
}

fn kind_of(fault: Fault, other: PackEntryKind) -> PackEntryKind {
    match fault {
        Fault::Link => PackEntryKind::Symlink,
        Fault::Missing => PackEntryKind::Missing,
        Fault::Other => other,
        Fault::Io => PackEntryKind::Unreadable,
    }
}

/// One pinned sweep over wefton's own crash-leftover folders (SOAK B).
///
/// The data folder is opened once (`O_DIRECTORY | O_NOFOLLOW`, owned by us)
/// and every branch below it is reached only through file descriptors:
/// `openat2` with `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS |
/// RESOLVE_NO_MAGICLINKS | RESOLVE_NO_XDEV` where the kernel has it,
/// otherwise component by component with `O_NOFOLLOW` and the device
/// compared. A link in ANY component leaves that branch alone and names it
/// once. Every entry is judged on the opened file (`fstat`: regular file
/// or folder, our owner, our device, link count 1 for files, old enough),
/// and removed with `unlinkat` on the parent descriptor only after
/// `fstatat(parent, name, NOFOLLOW)` still shows the same device and inode.
/// A file or folder of a live run stays whatever its age: its lock is held
/// (an exclusive non-blocking lock fails), it is open in a live run
/// process, or the caller names it through `live`. Never by a path string.
#[cfg(target_os = "linux")]
#[derive(Debug, Default)]
pub struct SweepCounts {
    pub removed: u64,
    pub kept: u64,
    pub foreign: u64,
    pub failed: u64,
    pub skipped: Vec<String>,
}

#[cfg(target_os = "linux")]
pub struct SweepRules<'a> {
    /// Which entry names wefton itself writes (`(name, is_dir)`).
    /// Everything else stays and is not even counted as ours.
    pub allow: &'a dyn Fn(&str, bool) -> bool,
    /// Entries changed after this stay. `None` removes nothing by age.
    pub older_than: Option<SystemTime>,
    /// Branch-relative paths (`tmp/x`, `logs/verify/y.log`) that belong to
    /// live runs and stay whatever their age.
    pub live: &'a dyn Fn(&str) -> bool,
}

/// Sweep the named branches of a pinned data directory.
#[cfg(target_os = "linux")]
pub fn sweep_pinned(
    root: &RetentionDir,
    branches: &[&str],
    rules: &SweepRules<'_>,
    dry_run: bool,
) -> SweepCounts {
    let mut counts = SweepCounts::default();
    let Ok(stat) = rustix::fs::fstat(root.file()) else {
        counts.failed += 1;
        return counts;
    };
    if stat.st_uid != rustix::process::geteuid().as_raw() {
        counts.failed += 1;
        counts.skipped.push("the data folder is not ours".into());
        return counts;
    }
    let sweep = LinuxSweep {
        root,
        dev: stat.st_dev,
        uid: stat.st_uid,
    };
    for branch in branches {
        sweep.sweep_branch(branch, rules, dry_run, &mut counts);
    }
    counts
}

#[cfg(target_os = "linux")]
struct LinuxSweep<'a> {
    root: &'a RetentionDir,
    dev: u64,
    uid: u32,
}

#[cfg(target_os = "linux")]
struct EntryStat {
    identity: rustix::fs::Stat,
    mtime: SystemTime,
}

#[cfg(target_os = "linux")]
impl LinuxSweep<'_> {
    fn sweep_branch(
        &self,
        branch: &str,
        rules: &SweepRules<'_>,
        dry_run: bool,
        counts: &mut SweepCounts,
    ) {
        let dir = match self.root.dir(branch) {
            Ok(dir) => dir,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return,
            Err(error) => {
                let note = if error.to_string().contains("is a symlink") {
                    format!("{branch} is a symlink")
                } else {
                    format!("{branch}: {error}")
                };
                counts.skipped.push(note);
                return;
            }
        };
        let mut names = match dir.names() {
            Ok(names) => names,
            Err(_) => {
                counts.failed += 1;
                return;
            }
        };
        names.sort();
        for name in names {
            let rel = format!("{branch}/{name}");
            self.sweep_entry(dir.file(), &rel, &name, rules, dry_run, true, counts);
        }
    }

    /// Judge one opened entry and quarantine its name before removal.
    #[allow(clippy::too_many_arguments)]
    fn sweep_entry(
        &self,
        parent: &File,
        rel: &str,
        name: &str,
        rules: &SweepRules<'_>,
        dry_run: bool,
        top: bool,
        counts: &mut SweepCounts,
    ) -> bool {
        use rustix::fs::{AtFlags, FileType, statat};
        let kind = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)
            .map(|stat| FileType::from_raw_mode(stat.st_mode));
        if kind == Ok(FileType::Symlink) {
            counts.kept += 1;
            counts.skipped.push(format!("{rel} is a symlink"));
            return false;
        }
        let is_dir_hint = kind == Ok(FileType::Directory);
        if top && !(rules.allow)(name, is_dir_hint) {
            counts.foreign += 1;
            return false;
        }
        let file = match self.open_entry(parent, name, is_dir_hint) {
            Ok(file) => file,
            Err(kept) => {
                if kept {
                    counts.kept += 1;
                } else {
                    counts.failed += 1;
                }
                return false;
            }
        };
        let entry = match self.judge_opened(&file) {
            Ok(entry) => entry,
            Err(()) => {
                counts.kept += 1;
                return false;
            }
        };
        if top
            && !is_dir_hint
            && FileType::from_raw_mode(entry.identity.st_mode) == FileType::Directory
        {
            // The kind changed from file to folder under us: not ours to judge.
            counts.kept += 1;
            return false;
        }
        // Only the top entry answers for age: a stale folder goes with
        // everything below it. Below the top, liveness (a held lock or an
        // open run record) is what keeps an entry, never its own age — a
        // dead run's folder may hold freshly touched files.
        if top && rules.older_than.is_some_and(|cutoff| entry.mtime > cutoff) {
            counts.kept += 1;
            return false;
        }
        if (rules.live)(rel) {
            counts.kept += 1;
            return false;
        }
        if flock_locked(&file) || open_in_live_process(entry.identity.st_dev, entry.identity.st_ino)
        {
            counts.kept += 1;
            return false;
        }
        if FileType::from_raw_mode(entry.identity.st_mode) == FileType::Directory {
            return self.sweep_tree(parent, &file, rel, name, &entry, rules, dry_run, counts);
        }
        if dry_run {
            counts.removed += 1;
            return true;
        }
        match remove_identified(parent, name, &entry.identity) {
            Ok(()) => {
                counts.removed += 1;
                true
            }
            Err(_) => {
                counts.failed += 1;
                false
            }
        }
    }

    /// Open one entry without following anything. `Ok` is the opened file;
    /// `Err(true)` means it stays (a link or another kind), `Err(false)` a
    /// sweep failure.
    fn open_entry(&self, parent: &File, name: &str, want_dir: bool) -> Result<File, bool> {
        let folder = parent
            .try_clone()
            .and_then(RetentionDir::from_file)
            .map_err(|_| false)?;
        if want_dir {
            folder
                .dir(name)
                .map(RetentionDir::into_file)
                .map_err(|_| true)
        } else {
            folder.regular(name).map_err(|_| true)
        }
    }

    /// Decide on the opened file: regular file or folder, our owner, our
    /// device, link count 1 for files.
    fn judge_opened(&self, file: &File) -> Result<EntryStat, ()> {
        use rustix::fs::FileType;
        let stat = rustix::fs::fstat(file).map_err(|_| ())?;
        let kind = FileType::from_raw_mode(stat.st_mode);
        if kind != FileType::RegularFile && kind != FileType::Directory {
            return Err(());
        }
        if stat.st_uid != self.uid || stat.st_dev != self.dev {
            return Err(());
        }
        if kind == FileType::RegularFile && stat.st_nlink != 1 {
            return Err(());
        }
        Ok(EntryStat {
            identity: stat,
            mtime: SystemTime::UNIX_EPOCH + Duration::from_secs(stat.st_mtime.max(0) as u64),
        })
    }

    /// A folder wefton made: every level below is judged the same way on
    /// its own opened file (no links, our owner and device, old enough, no
    /// live run), then the folder itself goes only when nothing below it
    /// stayed.
    #[allow(clippy::too_many_arguments)]
    fn sweep_tree(
        &self,
        parent: &File,
        dir: &File,
        rel: &str,
        name: &str,
        entry: &EntryStat,
        rules: &SweepRules<'_>,
        dry_run: bool,
        counts: &mut SweepCounts,
    ) -> bool {
        if rustix::fs::fstat(dir).is_ok_and(|stat| {
            stat.st_dev != entry.identity.st_dev || stat.st_ino != entry.identity.st_ino
        }) {
            counts.failed += 1;
            return false;
        }
        let mut names = match os::names(dir, Path::new(rel)) {
            Ok(names) => names,
            Err(_) => {
                counts.failed += 1;
                return false;
            }
        };
        names.sort();
        // Removals below a swept folder are tallied locally and folded
        // away: one removal per swept folder, like a single recursive
        // delete. What stayed (kept, foreign, failed) still blocks the
        // folder itself and is reported upward.
        let mut inner = SweepCounts::default();
        for child in names {
            let child_rel = format!("{rel}/{child}");
            self.sweep_entry(dir, &child_rel, &child, rules, dry_run, false, &mut inner);
        }
        counts.kept += inner.kept;
        counts.foreign += inner.foreign;
        counts.failed += inner.failed;
        counts.skipped.extend(inner.skipped);
        let stayed = inner.kept + inner.foreign + inner.failed > 0;
        if stayed {
            counts.kept += 1;
            return false;
        }
        if dry_run {
            counts.removed += 1;
            return true;
        }
        match remove_identified(parent, name, &entry.identity) {
            Ok(()) => {
                counts.removed += 1;
                true
            }
            Err(_) => {
                // Something below stayed or raced us: the folder stays too.
                counts.kept += 1;
                false
            }
        }
    }
}

/// Try an exclusive non-blocking lock on the opened file. `true` means a
/// live run holds it; our own attempt never blocks and releases on close.
#[cfg(target_os = "linux")]
fn flock_locked(file: &File) -> bool {
    use rustix::fs::{FlockOperation, flock};
    match flock(file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => false,
        Err(_) => true,
    }
}

/// An accessible process can keep an entry alive via an open descriptor,
/// working directory, or root directory.
#[cfg(target_os = "linux")]
fn open_in_live_process(dev: u64, ino: u64) -> bool {
    use std::os::unix::fs::MetadataExt;
    let me = std::process::id();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return true;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if pid == me {
            continue;
        }
        if ["cwd", "root"].iter().any(|name| {
            std::fs::metadata(format!("/proc/{pid}/{name}"))
                .is_ok_and(|meta| meta.dev() == dev && meta.ino() == ino)
        }) {
            return true;
        }
        let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            let meta = std::fs::metadata(fd.path());
            if meta.is_ok_and(|meta| meta.dev() == dev && meta.ino() == ino) {
                return true;
            }
        }
    }
    false
}
