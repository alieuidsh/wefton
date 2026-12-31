//! A private copy of a worktree's git index that `git status` may refresh.
//!
//! When the stat data in an index is out of date (a fresh or copied checkout), git reads
//! file contents at every `status`, and a query may not write the person's index. The copy
//! is refreshed once and then serves the following queries: git still looks at the stat
//! data of every file, so no change is missed. It is taken again when the index changes.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

/// Copies kept in one index folder; the least recently used beyond this are removed.
const MAX_COPIES: usize = 8;
/// Larger indexes use the ordinary Git status path instead of a kept copy.
const MAX_INDEX_BYTES: u64 = 512 * 1024 * 1024;
const MAX_GITDIR_BYTES: u64 = 64 * 1024;
const MAX_STAMP_BYTES: u64 = 256;
const MAX_SCAN_ENTRIES: usize = 4096;
/// Keep abandoned temporary copies for a grace period before pruning them.
const ORPHAN_GRACE: std::time::Duration = std::time::Duration::from_secs(3600);

/// Move `temp` onto `dst`, replacing it. `rename` alone refuses to replace on
/// Windows, so the destination goes first there; readers that miss the moment
/// simply take the copy again.
fn replace(temp: &Path, dst: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    let _ = fs::remove_file(dst);
    fs::rename(temp, dst)
}

fn git_index(worktree: &Path) -> Option<PathBuf> {
    let dot_git = worktree.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git.join("index"));
    }
    let mut link = String::new();
    fs::File::open(dot_git)
        .ok()?
        .take(MAX_GITDIR_BYTES + 1)
        .read_to_string(&mut link)
        .ok()?;
    if link.len() as u64 > MAX_GITDIR_BYTES {
        return None;
    }
    let dir = worktree.join(link.strip_prefix("gitdir:")?.trim());
    Some(dir.join("index"))
}

/// The copy to use for `worktree`, kept in `dir`; `None` when none can be made.
/// The returned path is absolute: git runs with the worktree as its folder,
/// so a relative keep folder would misplace it.
#[derive(Debug)]
pub(crate) struct KeptIndex {
    path: PathBuf,
    _guard: fs::File,
}

impl KeptIndex {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

pub(crate) fn prepare(worktree: &Path, dir: &Path) -> Option<KeptIndex> {
    let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    let source = git_index(worktree)?;
    let mut source = fs::File::open(source).ok()?;
    let meta = source.metadata().ok()?;
    if meta.len() > MAX_INDEX_BYTES {
        return None;
    }
    // A single kernel-held lock serializes publishing the copy and stamp.
    // A competing query falls back to ordinary Git status, then can retry.
    let cache_guard = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(".kept-index.lock"))
        .ok()?;
    cache_guard.try_lock().ok()?;
    let written = meta.modified().ok()?;
    let stamp = format!(
        "{} {}",
        meta.len(),
        written.duration_since(UNIX_EPOCH).ok()?.as_nanos()
    );
    let key: String = Sha256::digest(worktree.as_os_str().as_encoded_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect();
    let copy = dir.join(format!("status-{key}.index"));
    let stamp_file = dir.join(format!("status-{key}.stamp"));
    let stamp_handle = fs::File::options()
        .read(true)
        .write(true)
        .open(&stamp_file)
        .ok();
    if copy.is_file()
        && stamp_handle.as_ref().is_some_and(|mut handle| {
            let mut contents = String::new();
            Read::by_ref(&mut handle)
                .take(MAX_STAMP_BYTES + 1)
                .read_to_string(&mut contents)
                .is_ok()
                && contents == stamp
        })
    {
        // The copy's own time is the source index's (git trusts it so); the
        // stamp's time records the use, which eviction orders by. The stamp
        // is touched, never rewritten: a concurrent reader must not see it
        // empty.
        if let Some(handle) = stamp_handle {
            let _ = handle.set_modified(std::time::SystemTime::now());
        }
        return Some(KeptIndex {
            path: copy,
            _guard: cache_guard,
        });
    }
    drop(stamp_handle);
    // A writer owns both temporary files through exclusive creation. Other
    // threads and stale files cannot make it truncate or remove their work.
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    let mut files = None;
    for _ in 0..16 {
        let seq = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temp = dir.join(format!("status-{key}.{pid}.{seq}.tmp"));
        let stamp_temp = dir.join(format!("status-{key}.stamp.{pid}.{seq}.tmp"));
        let Ok(file) = fs::File::options().write(true).create_new(true).open(&temp) else {
            continue;
        };
        match fs::File::options()
            .write(true)
            .create_new(true)
            .open(&stamp_temp)
        {
            Ok(stamp_handle) => {
                files = Some((temp, stamp_temp, file, stamp_handle));
                break;
            }
            Err(_) => {
                let _ = fs::remove_file(temp);
            }
        }
    }
    let (temp, stamp_temp, mut file, mut stamp_handle) = files?;
    let taken = std::io::copy(&mut (&mut source).take(MAX_INDEX_BYTES + 1), &mut file)
        .and_then(|copied| {
            let after = source.metadata()?;
            if copied != meta.len() || after.len() != meta.len() || after.modified()? != written {
                return Err(std::io::Error::other("source index changed while copying"));
            }
            Ok(())
        })
        .and_then(|()| file.set_permissions(meta.permissions()))
        // Git trusts stat data only for files older than the index: keep its time.
        .and_then(|()| file.set_modified(written))
        .and_then(|()| stamp_handle.write_all(stamp.as_bytes()))
        .and_then(|()| {
            drop(file);
            drop(stamp_handle);
            replace(&temp, &copy)
        })
        .and_then(|()| replace(&stamp_temp, &stamp_file));
    if taken.is_err() {
        let _ = fs::remove_file(&temp);
        let _ = fs::remove_file(&stamp_temp);
        return None;
    }
    prune(&dir);
    Some(KeptIndex {
        path: copy,
        _guard: cache_guard,
    })
}

fn prune(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let names: Vec<PathBuf> = entries
        .take(MAX_SCAN_ENTRIES + 1)
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    if names.len() > MAX_SCAN_ENTRIES {
        return;
    }
    // The cache lock excludes every live publisher; old temporary copies
    // may be pruned. Git owns `*.lock` files separately, and their age does
    // not establish whether Git still uses them, so leave those alone.
    for temp in names.iter().filter(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("status-") && n.ends_with(".tmp"))
    }) {
        let orphan = fs::metadata(temp)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|mtime| std::time::SystemTime::now().duration_since(mtime).ok())
            .is_some_and(|age| age > ORPHAN_GRACE);
        if orphan {
            let _ = fs::remove_file(temp);
        }
    }
    // Eviction orders by use (the stamp's time), not by the copy's time: the
    // copy carries the source index's time for git, so a still-used copy of
    // an old index would otherwise go first. A copy without a stamp is
    // oldest: it never served.
    let mut copies: Vec<_> = names
        .into_iter()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("status-") && n.ends_with(".index"))
        })
        .map(|p| {
            let used = p
                .with_extension("stamp")
                .metadata()
                .and_then(|meta| meta.modified())
                .unwrap_or(UNIX_EPOCH);
            (used, p)
        })
        .collect();
    copies.sort_by(|a, b| b.cmp(a));
    for (_, old) in copies.into_iter().skip(MAX_COPIES) {
        let _ = fs::remove_file(old.with_extension("stamp"));
        let _ = fs::remove_file(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("wefton-kept-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn worktree(&self, source: &[u8]) -> PathBuf {
            let root = self.path.join("work");
            fs::create_dir_all(root.join(".git")).unwrap();
            fs::write(root.join(".git/index"), source).unwrap();
            root
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn set_mtime(path: &Path, when: SystemTime) {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    #[test]
    fn an_existing_temp_from_another_writer_does_not_block_taking_a_copy() {
        let scratch = Scratch::new("collision");
        let keep = scratch.path.join("keep");
        fs::create_dir_all(&keep).unwrap();
        let work = scratch.worktree(b"index");
        let key: String = Sha256::digest(work.as_os_str().as_encoded_bytes())
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect();
        let busy = keep.join(format!("status-{key}.{}.tmp", std::process::id()));
        fs::create_dir(&busy).unwrap();
        let copy = prepare(&work, &keep).expect("another writer's temp must not block a copy");
        assert_eq!(fs::read(copy.path()).unwrap(), b"index");
        assert!(busy.is_dir());
    }

    #[test]
    fn a_busy_cache_lock_falls_back_then_allows_a_retry() {
        let scratch = Scratch::new("busy-cache");
        let keep = scratch.path.join("keep");
        fs::create_dir_all(&keep).unwrap();
        let work = scratch.worktree(b"index");
        let guard = fs::File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(keep.join(".kept-index.lock"))
            .unwrap();
        guard.try_lock().unwrap();
        assert!(
            prepare(&work, &keep).is_none(),
            "a live writer owns the cache"
        );
        drop(guard);
        let copy = prepare(&work, &keep).expect("the next query can retry");
        assert_eq!(fs::read(copy.path()).unwrap(), b"index");
    }

    #[test]
    fn a_prepared_cache_stays_locked_while_its_copy_is_in_use() {
        let scratch = Scratch::new("in-use");
        let keep = scratch.path.join("keep");
        fs::create_dir_all(&keep).unwrap();
        let work = scratch.worktree(b"index");
        let copy = prepare(&work, &keep).expect("first query takes a copy");
        assert!(
            prepare(&work, &keep).is_none(),
            "the first query still owns the copy"
        );
        drop(copy);
        assert!(prepare(&work, &keep).is_some(), "a later query can retry");
    }

    #[test]
    fn oversized_gitdir_link_uses_the_plain_status_path() {
        let scratch = Scratch::new("long-gitdir");
        let keep = scratch.path.join("keep");
        let work = scratch.path.join("work");
        let gitdir = scratch.path.join("gitdir");
        fs::create_dir_all(&keep).unwrap();
        fs::create_dir_all(&work).unwrap();
        fs::create_dir_all(&gitdir).unwrap();
        fs::write(gitdir.join("index"), b"index").unwrap();
        fs::write(
            work.join(".git"),
            format!("gitdir: {}{}", gitdir.display(), " ".repeat(65537)),
        )
        .unwrap();
        assert!(prepare(&work, &keep).is_none());
    }

    #[test]
    fn old_git_index_lock_is_never_removed_by_age() {
        let scratch = Scratch::new("git-lock");
        let keep = scratch.path.join("keep");
        fs::create_dir_all(&keep).unwrap();
        let git_lock = keep.join("status-aaa.index.lock");
        fs::write(&git_lock, b"owned by git").unwrap();
        set_mtime(&git_lock, SystemTime::now() - Duration::from_secs(7200));
        let work = scratch.worktree(b"index");
        prepare(&work, &keep).unwrap();
        assert!(git_lock.is_file(), "age cannot prove a Git lock is unused");
    }

    #[cfg(unix)]
    #[test]
    fn oversized_index_falls_back_without_creating_a_copy() {
        let scratch = Scratch::new("too-large");
        let keep = scratch.path.join("keep");
        fs::create_dir_all(&keep).unwrap();
        let work = scratch.worktree(b"index");
        fs::OpenOptions::new()
            .write(true)
            .open(work.join(".git/index"))
            .unwrap()
            .set_len(MAX_INDEX_BYTES + 1)
            .unwrap();
        assert!(prepare(&work, &keep).is_none());
        assert_eq!(fs::read_dir(&keep).unwrap().count(), 0);
    }

    #[test]
    fn retake_replaces_an_existing_copy_and_stamp() {
        let scratch = Scratch::new("retake");
        let keep = scratch.path.join("keep");
        fs::create_dir_all(&keep).unwrap();
        let work = scratch.worktree(b"index-one");
        let first = prepare(&work, &keep).expect("take");
        assert_eq!(fs::read(first.path()).unwrap(), b"index-one");
        let stamp = keep
            .join(first.path().file_name().unwrap())
            .with_extension("stamp");
        let stamped = fs::read_to_string(&stamp).unwrap();
        assert!(stamped.starts_with("9 "), "{stamped}");
        let first_path = first.path().to_path_buf();
        drop(first);

        fs::write(work.join(".git/index"), b"index-two!").unwrap();
        let second = prepare(&work, &keep).expect("re-take over the copy");
        assert_eq!(second.path(), first_path);
        assert_eq!(fs::read(second.path()).unwrap(), b"index-two!");
        assert_ne!(fs::read_to_string(&stamp).unwrap(), stamped);
        // No temp files survive a take.
        assert!(
            fs::read_dir(&keep)
                .unwrap()
                .filter_map(Result::ok)
                .all(|e| !e.file_name().to_str().is_some_and(|n| n.ends_with(".tmp"))),
            "temp files left behind"
        );
    }

    struct RelativeKeep {
        path: PathBuf,
    }

    impl Drop for RelativeKeep {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn returned_copy_is_absolute_for_a_relative_keep_dir() {
        let scratch = Scratch::new("relative");
        let work = scratch.worktree(b"index");
        // Relative to the test runner's folder; removed again below.
        let keep = RelativeKeep {
            path: PathBuf::from(format!("keep-rel-{}", std::process::id())),
        };
        fs::create_dir_all(&keep.path).unwrap();
        let copy = prepare(&work, &keep.path).expect("take into a relative dir");
        assert!(copy.path().is_absolute(), "{copy:?}");
        assert!(copy.path().is_file());
    }

    #[test]
    fn stale_temps_go_but_git_locks_and_young_temps_stay() {
        let scratch = Scratch::new("orphans");
        let keep = scratch.path.join("keep");
        fs::create_dir_all(&keep).unwrap();
        let old = SystemTime::now() - Duration::from_secs(7200);
        for name in ["status-aaa.11.tmp", "status-bbb.lock"] {
            let path = keep.join(name);
            fs::write(&path, b"orphan").unwrap();
            set_mtime(&path, old);
        }
        let fresh = keep.join("status-ccc.22.tmp");
        fs::write(&fresh, b"live").unwrap();
        let work = scratch.worktree(b"index");
        prepare(&work, &keep).expect("take");
        assert!(!keep.join("status-aaa.11.tmp").exists());
        assert!(keep.join("status-bbb.lock").exists());
        assert!(fresh.is_file(), "a live temp must survive pruning");
    }

    #[test]
    fn eviction_orders_by_use_not_by_copy_time() {
        let scratch = Scratch::new("lru");
        let keep = scratch.path.join("keep");
        fs::create_dir_all(&keep).unwrap();
        let now = SystemTime::now();
        // K1 used longest ago but copied most recently; K8 the reverse.
        for (n, key) in ["01", "02", "03", "04", "05", "06", "07", "08"]
            .iter()
            .enumerate()
        {
            let index = keep.join(format!("status-00000000000000{key}.index"));
            let stamp = keep.join(format!("status-00000000000000{key}.stamp"));
            fs::write(&index, b"copy").unwrap();
            fs::write(&stamp, b"stamp").unwrap();
            set_mtime(&stamp, now - Duration::from_secs(8 - n as u64) * 3600);
            set_mtime(&index, now - Duration::from_secs(n as u64 + 1) * 3600);
        }
        let work = scratch.worktree(b"index");
        prepare(&work, &keep).expect("take");
        assert!(
            !keep.join("status-0000000000000001.index").exists(),
            "the least recently used copy must go first"
        );
        assert!(
            keep.join("status-0000000000000008.index").exists(),
            "a recently used copy of an old index must survive"
        );
    }
}
