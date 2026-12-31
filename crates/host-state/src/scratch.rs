//! The scratch folder of one turn or check: a private folder on the disk of
//! the data folder, one per start, below a folder of its space.
//!
//! The host holds a lock on the folder while the sandbox runs. A folder that
//! nothing locks and no process has mounted is a leftover, removed by the
//! next start of any sandbox and by the cache cleanup.

use crate::cargo_targets::{open_dir, owned_dir};
use crate::safe_remove::{Removed, current_owner, remove_own_tree};
use rustix::fs::{FlockOperation, Mode, flock, mkdirat};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use wefton_foundation::redact::scrub_bytes;
use wefton_foundation::sha256_hex;

/// The folder of the data folder that holds every scratch folder.
pub const ROOT: &str = "scratch";

/// The longest a start waits for the leftovers of earlier ones.
pub const SWEEP_BEFORE_START: Duration = Duration::from_secs(2);

/// The folder that holds the scratch folders of one space: what that space's
/// disk budget counts.
pub fn space_root(data: &Path, project: &str, space: &str) -> PathBuf {
    let key = sha256_hex(format!("{project}\0{space}").as_bytes());
    data.join(ROOT).join(&key[..24])
}

/// Private build scratch has its own place and is measured as build cache.
pub fn build_space_root(data: &Path, project: &str, space: &str) -> PathBuf {
    space_root(data, project, &build_space(space))
}

pub fn create_build(data: &Path, project: &str, space: &str) -> io::Result<Scratch> {
    create(data, project, &build_space(space))
}

fn build_space(space: &str) -> String {
    format!("build:{space}")
}

/// One scratch folder, removed when dropped. Keep it until the sandbox that
/// has it mounted is closed.
#[derive(Debug)]
pub struct Scratch {
    path: PathBuf,
    _lock: File,
}

impl Scratch {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // A sandbox whose end is not proven keeps its folder for a later start.
        if mounted(&self.path) {
            return;
        }
        let gone = remove(&self.path, None);
        if let Some(space) = self.path.parent()
            && let Some(root) = space.parent()
        {
            note_left(root, &gone);
            if let Ok(_held) = lock_root(root) {
                let _ = fs::remove_dir(space);
            }
        }
    }
}

/// A new, empty, private folder for one start of `space`. Leftovers of
/// earlier starts are removed first, for at most [`SWEEP_BEFORE_START`];
/// what is left of them goes on in the background.
pub fn create(data: &Path, project: &str, space: &str) -> io::Result<Scratch> {
    // By its real place: a link must not put the folder below a system folder,
    // which would show it in every sandbox.
    let data = fs::canonicalize(data)?;
    if ["/usr", "/lib", "/lib64", "/etc", "/bin", "/sbin"]
        .iter()
        .any(|shown| data.starts_with(shown))
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    if sweep_for(&data, Some(SWEEP_BEFORE_START)).unfinished {
        sweep_in_background(data.clone());
    }
    let parent = open_dir(&data)?;
    let root = owned_dir(&parent, ROOT, true)?;
    flock(&root, FlockOperation::LockExclusive)?;
    let space = space_root(&data, project, space);
    let key = space
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(io::ErrorKind::InvalidInput)?;
    let space_dir = owned_dir(&root, key, true)?;
    let name = fresh_folder(&space_dir, run_name)?;
    let dir = owned_dir(&space_dir, &name, false)?;
    flock(&dir, FlockOperation::NonBlockingLockExclusive)?;
    Ok(Scratch {
        path: space.join(name),
        _lock: dir,
    })
}

fn run_name() -> io::Result<String> {
    static SALT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    Ok(format!(
        "{}-{nanos}-{}",
        std::process::id(),
        SALT.fetch_add(1, Ordering::Relaxed)
    ))
}

/// Make a folder that was not there before; a name already taken is never
/// used again.
fn fresh_folder(space: &File, mut name: impl FnMut() -> io::Result<String>) -> io::Result<String> {
    for _ in 0..16 {
        let name = name()?;
        match mkdirat(space, name.as_str(), Mode::RWXU) {
            Ok(()) => return Ok(name),
            Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// What one pass over the leftovers did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Swept {
    /// Leftover folders that are gone.
    pub removed: usize,
    /// Entries that could not be removed, and the first of them.
    pub stayed: usize,
    pub first: Option<PathBuf>,
    /// The time ran out.
    pub unfinished: bool,
}

/// Remove every leftover below `data`, however long it takes.
pub fn sweep(data: &Path) -> Swept {
    sweep_for(data, None)
}

/// Remove leftovers below `data` for at most `limit`.
pub fn sweep_for(data: &Path, limit: Option<Duration>) -> Swept {
    let deadline = limit.map(|limit| Instant::now() + limit);
    let root = data.join(ROOT);
    let mut swept = Swept::default();
    let mut stale = Vec::new();
    {
        let Ok(_held) = lock_root(&root) else {
            return swept;
        };
        for space in folders(&root) {
            let runs = folders(&space);
            if runs.is_empty() {
                let _ = fs::remove_dir(&space);
            }
            for run in runs {
                if let Ok(dir) = open_dir(&run)
                    && flock(&dir, FlockOperation::NonBlockingLockExclusive).is_ok()
                {
                    stale.push((run, dir));
                }
            }
        }
    }
    for (run, _lock) in stale {
        if deadline.is_some_and(|at| Instant::now() >= at) {
            swept.unfinished = true;
            break;
        }
        if mounted(&run) {
            continue;
        }
        let gone = remove(&run, deadline);
        if gone.unfinished {
            swept.unfinished = true;
        } else if gone.count == 0 {
            swept.removed += 1;
        }
        note_left(&root, &gone);
        swept.stayed += gone.count;
        swept.first = swept
            .first
            .or_else(|| gone.stayed.into_iter().next().map(|item| item.path));
    }
    swept
}

struct SweepFlagReset<'a>(&'a AtomicBool);

impl Drop for SweepFlagReset<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Finish a sweep that ran out of time, one at a time in this process.
fn sweep_in_background(data: PathBuf) {
    static RUNNING: AtomicBool = AtomicBool::new(false);
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let started = std::thread::Builder::new()
        .name("scratch-sweep".into())
        .spawn(move || {
            let _reset = SweepFlagReset(&RUNNING);
            sweep(&data);
        });
    if started.is_err() {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

/// Keep what a removal left behind in the data folder: how many entries, and
/// the first of them.
fn note_left(root: &Path, gone: &Removed) {
    let Some(first) = gone.stayed.first() else {
        return;
    };
    let path = root.join(LEFT_LOG);
    if fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_LOG) {
        let _ = fs::rename(&path, root.join(format!("{LEFT_LOG}.1")));
    }
    // A name below a build folder is foreign text: cut, and no line breaks.
    let shown: String = first
        .path
        .to_string_lossy()
        .chars()
        .filter(|c| !c.is_control())
        .take(512)
        .collect();
    if let Ok(mut file) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
    {
        let line = format!("stayed={} first={shown} why={}\n", gone.count, first.why);
        let _ = file.write_all(&scrub_bytes(line.as_bytes()));
    }
}

/// The record of [`note_left`], below [`ROOT`].
pub const LEFT_LOG: &str = "left.log";
const MAX_LOG: u64 = 64 * 1024;

fn lock_root(root: &Path) -> io::Result<File> {
    let dir = open_dir(root)?;
    flock(&dir, FlockOperation::LockExclusive)?;
    Ok(dir)
}

fn folders(of: &Path) -> Vec<PathBuf> {
    fs::read_dir(of)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect()
}

fn remove(folder: &Path, deadline: Option<Instant>) -> Removed {
    remove_own_tree(folder, current_owner(), deadline)
}

/// Whether any process has this folder mounted, as a sandbox does that still
/// runs after the process that started it is gone.
fn mounted(folder: &Path) -> bool {
    let mut tail = PathBuf::new();
    let mut parts: Vec<_> = folder.components().rev().take(3).collect();
    parts.reverse();
    tail.extend(parts);
    let Some(tail) = tail.to_str().map(|tail| format!("/{tail}")) else {
        return true;
    };
    mounted_in(Path::new("/proc"), &tail)
}

/// Whether a mount table below `proc` shows a folder ending in `tail`. With
/// no table read at all nothing is known, and that counts as mounted.
fn mounted_in(proc: &Path, tail: &str) -> bool {
    let mut read = false;
    let found = fs::read_dir(proc)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|process| fs::read_to_string(process.path().join("mountinfo")).ok())
        .any(|info| {
            read = true;
            info.lines().any(|line| {
                line.split(' ')
                    .nth(3)
                    .is_some_and(|source| source.ends_with(tail))
            })
        });
    found || !read
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_dropped_folder_is_gone_with_its_read_only_parts() {
        let data = tempfile::tempdir().unwrap();
        let scratch = create(data.path(), "p", "a").unwrap();
        let path = scratch.path().to_path_buf();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let closed = path.join("module/src");
        fs::create_dir_all(&closed).unwrap();
        fs::write(closed.join("file"), "x").unwrap();
        for folder in [&closed, &path.join("module")] {
            fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
        }
        let outside = data.path().join("outside");
        fs::write(&outside, "kept").unwrap();
        std::os::unix::fs::symlink(&outside, path.join("link")).unwrap();
        drop(scratch);
        assert!(!path.exists());
        assert!(!space_root(data.path(), "p", "a").exists());
        assert_eq!(fs::read_to_string(outside).unwrap(), "kept");
    }

    #[test]
    fn a_leftover_goes_at_the_next_start_and_a_held_folder_stays() {
        let data = tempfile::tempdir().unwrap();
        let held = create(data.path(), "p", "a").unwrap();
        // What a killed host leaves: a folder that nothing locks.
        let left = space_root(data.path(), "p", "b").join("left");
        fs::create_dir_all(left.parent().unwrap()).unwrap();
        fs::create_dir(&left).unwrap();
        fs::set_permissions(left.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(left.join("big"), vec![1; 4096]).unwrap();
        let next = create(data.path(), "p", "a").unwrap();
        assert!(!left.exists());
        assert!(held.path().is_dir() && next.path().is_dir());
        assert_ne!(held.path(), next.path());
    }

    #[test]
    fn two_spaces_have_folders_apart() {
        let data = tempfile::tempdir().unwrap();
        let one = create(data.path(), "p", "a").unwrap();
        let two = create(data.path(), "p", "b").unwrap();
        assert_ne!(one.path().parent(), two.path().parent());
    }

    /// A chain of folders far past the longest path, made step by step.
    fn chain(top: &Path, levels: usize, name: &str, payload: usize) {
        let mut here = open_dir(top).unwrap();
        for _ in 0..levels {
            mkdirat(&here, name, Mode::RWXU).unwrap();
            here = File::from(
                rustix::fs::openat(&here, name, rustix::fs::OFlags::DIRECTORY, Mode::empty())
                    .unwrap(),
            );
        }
        let file = rustix::fs::openat(
            &here,
            "payload",
            rustix::fs::OFlags::CREATE | rustix::fs::OFlags::WRONLY,
            Mode::RUSR,
        )
        .unwrap();
        File::from(file).write_all(&vec![7; payload]).unwrap();
    }

    #[test]
    fn a_tree_deeper_than_any_path_is_removed_with_its_folder() {
        let data = tempfile::tempdir().unwrap();
        let scratch = create(data.path(), "p", "a").unwrap();
        let path = scratch.path().to_path_buf();
        let step = "d".repeat(200);
        chain(&path, 30, &step, 1 << 20);
        drop(scratch);
        assert!(!path.exists(), "deep scratch tree removed after drop");
    }

    #[test]
    fn a_long_sweep_ends_in_time_and_the_rest_goes_later() {
        let data = tempfile::tempdir().unwrap();
        drop(create(data.path(), "p", "a").unwrap());
        let space = space_root(data.path(), "p", "a");
        let left = space.join("left");
        fs::create_dir_all(&left).unwrap();
        for part in 0..200 {
            let folder = left.join(part.to_string());
            fs::create_dir(&folder).unwrap();
            for file in 0..100 {
                fs::write(folder.join(file.to_string()), "x").unwrap();
            }
        }
        let started = Instant::now();
        let first = sweep_for(data.path(), Some(Duration::from_millis(5)));
        assert!(started.elapsed() < Duration::from_secs(60), "{first:?}");
        assert!(first.unfinished && left.exists(), "{first:?}");
        let rest = sweep(data.path());
        assert!(!rest.unfinished && rest.removed == 1, "{rest:?}");
        assert!(!left.exists());
    }

    #[test]
    fn with_no_mount_table_read_a_folder_counts_as_mounted() {
        let proc = tempfile::tempdir().unwrap();
        assert!(mounted_in(proc.path(), "/scratch/k/n"));
        assert!(mounted_in(&proc.path().join("none"), "/scratch/k/n"));
        fs::create_dir(proc.path().join("1")).unwrap();
        fs::write(proc.path().join("1/mountinfo"), "1 2 0:1 / / rw - x x rw\n").unwrap();
        assert!(!mounted_in(proc.path(), "/scratch/k/n"));
    }

    #[test]
    fn a_data_folder_that_is_a_system_folder_through_a_link_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let link = folder.path().join("data");
        std::os::unix::fs::symlink("/usr/share", &link).unwrap();
        let refused = create(&link, "p", "a").unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn a_name_that_is_taken_is_never_used_again() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("taken")).unwrap();
        let space = open_dir(&folder.path().canonicalize().unwrap()).unwrap();
        let mut names = ["taken", "fresh"].into_iter();
        let used = fresh_folder(&space, || Ok(names.next().unwrap().to_owned())).unwrap();
        assert_eq!(used, "fresh");
    }

    #[test]
    fn what_stays_is_written_down() {
        let root = tempfile::tempdir().unwrap();
        let gone = Removed {
            stayed: vec![crate::safe_remove::Stayed {
                path: PathBuf::from("/d/first\nname"),
                why: "why".into(),
            }],
            count: 3,
            unfinished: false,
        };
        note_left(root.path(), &gone);
        let log = fs::read_to_string(root.path().join(LEFT_LOG)).unwrap();
        assert_eq!(log, "stayed=3 first=/d/firstname why=why\n");
    }
}

#[cfg(test)]
mod sweep_panic_regression {
    use super::*;

    #[test]
    fn background_sweep_flag_resets_after_panic() {
        let running = AtomicBool::new(true);
        let _ = std::panic::catch_unwind(|| {
            let _reset = SweepFlagReset(&running);
            panic!("injected sweep panic");
        });
        assert!(!running.load(Ordering::SeqCst));
    }
}
