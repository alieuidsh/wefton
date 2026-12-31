//! Disk usage walker for space budgets.
//!
//! One walk over the union of the caller-provided roots. Each file identity
//! counts once: roots are walked longest path first, so for nested kind roots
//! (a cache inside a home) the longest prefix wins. Links are never followed;
//! only the link entry itself is charged. Allocated bytes are charged (block
//! count), logical size is reported apart. Unreadable entries never read as
//! zero: they mark the result partial. An entry cap plus a deadline bound the
//! walk; exceeding either marks the result unconfirmed instead of a number.

use std::collections::{BTreeMap, HashSet};
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;

/// Fixed disk kinds, longest root prefix wins.
pub const KIND_INSTALL_ASSETS: &str = "install_assets";
pub const KIND_SHARED_DATA: &str = "shared_data";
pub const KIND_KEPT_VERSIONS: &str = "kept_versions";
pub const KIND_TEMP: &str = "temp";
pub const KIND_CACHE: &str = "cache";
pub const KIND_WORK: &str = "work";

/// Hard stop on the number of visited entries.
pub const ENTRY_CAP: usize = 100_000;

/// One measured root: every file under `path` counts toward `kind` unless a
/// longer root claims it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskRoot {
    pub kind: String,
    pub path: PathBuf,
}

/// How far the walk got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskStatus {
    /// Every entry was visited and read.
    Complete,
    /// Every entry was visited but some were unreadable; the total is a lower
    /// bound, never zero-filled.
    Partial,
    /// The entry cap or the deadline stopped the walk; no number is reported.
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KindUsage {
    pub allocated: u64,
    pub logical: u64,
    pub partial: bool,
}

/// The result of one walk. `total_allocated` is the enforcement number;
/// `total_logical` is shown apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskUsage {
    pub status: DiskStatus,
    pub total_allocated: u64,
    pub total_logical: u64,
    pub by_kind: BTreeMap<String, KindUsage>,
    pub unreadable_entries: u64,
    pub links_skipped: u64,
    pub capped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Identity {
    device: u64,
    index: u64,
}

#[cfg(windows)]
fn identity_of(_meta: &std::fs::Metadata) -> Option<Identity> {
    // Stable std exposes no file index on `Metadata` (the by-handle APIs
    // are unstable); the Linux half is this goal's scope, so Windows skips
    // hard-link dedupe and counts every link.
    None
}

#[cfg(not(any(unix, windows)))]
fn identity_of(_meta: &std::fs::Metadata) -> Option<Identity> {
    None
}

/// True when this entry's bytes should be charged: the first visit of an
#[cfg(not(unix))]
/// identity, or always when the platform reports no identity.
fn first_visit(seen: &mut HashSet<Identity>, meta: &std::fs::Metadata) -> bool {
    match identity_of(meta) {
        Some(identity) => seen.insert(identity),
        None => true,
    }
}

#[cfg(windows)]
fn allocated_of(meta: &std::fs::Metadata) -> u64 {
    // Stable std exposes no allocation size on Windows; the Linux half is
    // this goal's scope, so report the logical size there.
    meta.len()
}

#[cfg(not(any(unix, windows)))]
fn allocated_of(meta: &std::fs::Metadata) -> u64 {
    meta.len()
}

#[cfg(not(unix))]
/// True for entries the walk must never descend into or resolve.
fn is_link(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// An unreadable entry: counted, and the kind plus the whole walk marked
/// partial, so the total is a lower bound and never a clean zero.
fn mark_partial(usage: &mut DiskUsage, kind: &str) {
    usage.unreadable_entries += 1;
    usage.status = DiskStatus::Partial;
    usage.by_kind.entry(kind.to_string()).or_default().partial = true;
}

fn charge(usage: &mut DiskUsage, kind: &str, allocated: u64, logical: u64, partial: bool) {
    usage.total_allocated = usage.total_allocated.saturating_add(allocated);
    usage.total_logical = usage.total_logical.saturating_add(logical);
    let entry = usage.by_kind.entry(kind.to_string()).or_default();
    entry.allocated = entry.allocated.saturating_add(allocated);
    entry.logical = entry.logical.saturating_add(logical);
    entry.partial |= partial;
}

/// Walk `roots` until `deadline`. Roots are walked longest path first so the
/// longest prefix wins for nested roots; every other rule is documented on
/// the module.
pub fn walk_roots(roots: &[DiskRoot], deadline: std::time::Instant) -> DiskUsage {
    let mut ordered: Vec<&DiskRoot> = roots.iter().collect();
    ordered.sort_by(|a, b| {
        b.path
            .components()
            .count()
            .cmp(&a.path.components().count())
            .then_with(|| a.kind.cmp(&b.kind))
    });
    let mut usage = DiskUsage {
        status: DiskStatus::Complete,
        total_allocated: 0,
        total_logical: 0,
        by_kind: BTreeMap::new(),
        unreadable_entries: 0,
        links_skipped: 0,
        capped: false,
    };
    #[cfg(unix)]
    by_descriptor::count(&mut usage, &ordered, deadline);
    #[cfg(not(unix))]
    by_path(&mut usage, &ordered, deadline);
    usage
}

/// No number: drop the partial sums so a capped walk can never enforce or
/// display a half total.
fn unconfirmed(usage: &mut DiskUsage) {
    usage.status = DiskStatus::Unconfirmed;
    usage.capped = true;
    usage.total_allocated = 0;
    usage.total_logical = 0;
    usage.by_kind.clear();
}

/// The walk by folder descriptors: no depth is too great for it.
#[cfg(unix)]
// The fields of a file's status differ in width from system to system.
#[allow(clippy::unnecessary_cast)]
mod by_descriptor {
    use super::*;
    use rustix::fs::{FileType, Stat};
    use std::ffi::CStr;
    use std::os::fd::BorrowedFd;
    use wefton_foundation::dir_walk::{End, Left, Options, Visit, walk};

    struct Count<'a> {
        usage: &'a mut DiskUsage,
        kind: &'a str,
        seen: &'a mut HashSet<Identity>,
        visited: &'a mut usize,
    }

    fn identity(stat: &Stat) -> Identity {
        Identity {
            device: stat.st_dev as u64,
            index: stat.st_ino as u64,
        }
    }

    impl Visit for Count<'_> {
        fn file(&mut self, _: BorrowedFd<'_>, _: &CStr, stat: &Stat, _: &dyn Fn() -> PathBuf) {
            *self.visited += 1;
            let kind = FileType::from_raw_mode(stat.st_mode);
            // Never follow: a link is charged as the entry itself.
            if kind == FileType::Symlink {
                self.usage.links_skipped += 1;
            } else if kind != FileType::RegularFile {
                return;
            }
            if self.seen.insert(identity(stat)) {
                charge(
                    self.usage,
                    self.kind,
                    (stat.st_blocks as u64).saturating_mul(512),
                    stat.st_size as u64,
                    false,
                );
            }
        }

        fn enter(&mut self, stat: &Stat, _: &dyn Fn() -> PathBuf) -> bool {
            *self.visited += 1;
            // Roots walk longest first, so a directory seen before belongs to
            // an already-walked longer root.
            self.seen.insert(identity(stat))
        }

        fn leave(&mut self, _: BorrowedFd<'_>, _: &CStr, _: &dyn Fn() -> PathBuf) {}

        fn left(&mut self, _: &dyn Fn() -> PathBuf, _: Left) {
            mark_partial(self.usage, self.kind);
        }

        fn stop(&mut self) -> bool {
            *self.visited >= ENTRY_CAP
        }
    }

    pub(super) fn count(usage: &mut DiskUsage, roots: &[&DiskRoot], deadline: std::time::Instant) {
        let mut seen = HashSet::new();
        let mut visited = 0;
        for root in roots {
            let mut count = Count {
                usage,
                kind: &root.kind,
                seen: &mut seen,
                visited: &mut visited,
            };
            let options = Options {
                deadline: Some(deadline),
                ..Options::default()
            };
            if walk(&root.path, options, &mut count) == End::Stopped {
                return unconfirmed(usage);
            }
        }
    }
}

#[cfg(not(unix))]
fn by_path(usage: &mut DiskUsage, ordered: &[&DiskRoot], deadline: std::time::Instant) {
    let mut seen: HashSet<Identity> = HashSet::new();
    let mut visited: usize = 0;
    for root in ordered {
        let mut stack = vec![root.path.clone()];
        while let Some(path) = stack.pop() {
            if std::time::Instant::now() >= deadline || visited >= ENTRY_CAP {
                return unconfirmed(usage);
            }
            visited += 1;
            let meta = match std::fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(_) => {
                    mark_partial(usage, &root.kind);
                    continue;
                }
            };
            if is_link(&meta) {
                // Never follow: charge the link entry itself only.
                usage.links_skipped += 1;
                if first_visit(&mut seen, &meta) {
                    charge(usage, &root.kind, allocated_of(&meta), meta.len(), false);
                }
                continue;
            }
            if meta.is_dir() {
                // Roots walk longest first, so a directory seen before belongs
                // to an already-walked longer root: skipping it keeps nested
                // roots from double-walking the child subtree (bytes, links,
                // unreadable entries and the entry cap alike).
                if !first_visit(&mut seen, &meta) {
                    continue;
                }
                let entries = match std::fs::read_dir(&path) {
                    Ok(entries) => entries,
                    Err(_) => {
                        mark_partial(usage, &root.kind);
                        continue;
                    }
                };
                for entry in entries {
                    match entry {
                        Ok(entry) => stack.push(entry.path()),
                        Err(_) => {
                            mark_partial(usage, &root.kind);
                        }
                    }
                }
                continue;
            }
            if meta.is_file() && first_visit(&mut seen, &meta) {
                charge(usage, &root.kind, allocated_of(&meta), meta.len(), false);
            }
        }
    }
}

/// Enforcement reads the max of the last two samples, so one torn sample
/// (a file moved between kinds mid-scan) cannot stop a space.
pub fn enforcement_total(last_two: &[DiskUsage]) -> Option<u64> {
    let mut totals = last_two
        .iter()
        .filter(|usage| usage.status != DiskStatus::Unconfirmed)
        .map(|usage| usage.total_allocated);
    let first = totals.next()?;
    Some(totals.fold(first, u64::max))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "wefton-disk-{name}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn root(kind: &str, path: &Path) -> DiskRoot {
        DiskRoot {
            kind: kind.to_string(),
            path: path.to_path_buf(),
        }
    }

    fn open_deadline() -> std::time::Instant {
        std::time::Instant::now() + std::time::Duration::from_secs(60)
    }

    // Unix-only: hard-link identity dedupe needs file indexes, which stable
    // std does not expose on Windows (identity_of returns None there, so
    // every link counts and nested roots double-walk).
    #[cfg(unix)]
    #[test]
    fn hardlinks_and_nested_roots_count_once_under_longest_prefix() {
        let temp = TempDir::new("dedupe");
        let home = temp.path.join("home");
        let cache = home.join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        let file = home.join("file.bin");
        std::fs::write(&file, vec![7u8; 4096]).unwrap();
        std::fs::hard_link(&file, home.join("file-hardlink.bin")).unwrap();
        std::fs::hard_link(&file, cache.join("file-cache.bin")).unwrap();
        let usage = walk_roots(
            &[root(KIND_WORK, &home), root(KIND_CACHE, &cache)],
            open_deadline(),
        );
        assert_eq!(usage.status, DiskStatus::Complete);
        // One identity, claimed by the longer root (cache).
        assert_eq!(usage.by_kind.len(), 1, "{usage:?}");
        assert!(usage.by_kind.contains_key(KIND_CACHE), "{usage:?}");
        let kinds_sum: u64 = usage.by_kind.values().map(|k| k.allocated).sum();
        assert_eq!(kinds_sum, usage.total_allocated);
        // Independent total over the union, deduplicated the same way.
        let single = walk_roots(&[root(KIND_WORK, &home)], open_deadline());
        assert_eq!(single.total_allocated, usage.total_allocated);
        assert_eq!(single.total_logical, 4096);
        let _ = temp;
    }

    #[test]
    fn kinds_sum_to_total() {
        let temp = TempDir::new("sum");
        let work = temp.path.join("work");
        let cache = temp.path.join("cache");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(work.join("a"), vec![1u8; 1000]).unwrap();
        std::fs::write(cache.join("b"), vec![2u8; 2000]).unwrap();
        let usage = walk_roots(
            &[root(KIND_WORK, &work), root(KIND_CACHE, &cache)],
            open_deadline(),
        );
        assert_eq!(usage.status, DiskStatus::Complete);
        let kinds_alloc: u64 = usage.by_kind.values().map(|k| k.allocated).sum();
        let kinds_logic: u64 = usage.by_kind.values().map(|k| k.logical).sum();
        assert_eq!(kinds_alloc, usage.total_allocated);
        assert_eq!(kinds_logic, usage.total_logical);
        assert_eq!(kinds_logic, 3000);
        let _ = temp;
    }

    #[cfg(unix)]
    #[test]
    fn links_are_never_followed_and_never_stop_the_space() {
        use std::os::unix::fs::symlink;
        let temp = TempDir::new("links");
        let work = temp.path.join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("real"), vec![3u8; 512]).unwrap();
        symlink(work.join("real"), work.join("file-link")).unwrap();
        symlink(&work, work.join("dir-loop")).unwrap();
        symlink("/nonexistent-wefton-target", work.join("dangling")).unwrap();
        let usage = walk_roots(&[root(KIND_WORK, &work)], open_deadline());
        assert_eq!(usage.status, DiskStatus::Complete, "{usage:?}");
        assert_eq!(usage.links_skipped, 3, "{usage:?}");
        // The loop is not followed: the walk ends and the real file counts once.
        assert_eq!(usage.total_logical, 512 + symlink_entry_bytes(&work));
        let _ = temp;
    }

    #[cfg(unix)]
    fn symlink_entry_bytes(work: &Path) -> u64 {
        ["file-link", "dir-loop", "dangling"]
            .iter()
            .map(|name| std::fs::symlink_metadata(work.join(name)).unwrap().len())
            .sum()
    }

    #[cfg(unix)]
    #[test]
    fn sparse_files_charge_allocated_not_logical() {
        use std::io::{Seek, SeekFrom, Write};
        let temp = TempDir::new("sparse");
        let work = temp.path.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let path = work.join("sparse.bin");
        let mut file = std::fs::File::create(&path).unwrap();
        file.seek(SeekFrom::Start(10 * 1024 * 1024)).unwrap();
        file.write_all(&[9u8; 4096]).unwrap();
        file.sync_all().unwrap();
        let usage = walk_roots(&[root(KIND_WORK, &work)], open_deadline());
        assert_eq!(usage.status, DiskStatus::Complete, "{usage:?}");
        assert!(usage.total_logical >= 10 * 1024 * 1024, "{usage:?}");
        assert!(
            usage.total_allocated < usage.total_logical,
            "sparse holes must not be charged: {usage:?}"
        );
        assert!(usage.total_allocated > 0, "{usage:?}");
        let _ = temp;
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_entries_mark_partial_never_zero() {
        use std::os::unix::fs::PermissionsExt;
        let temp = TempDir::new("unreadable");
        let work = temp.path.join("work");
        let locked = work.join("locked");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::write(work.join("open.txt"), vec![1u8; 64]).unwrap();
        std::fs::write(locked.join("secret.txt"), vec![2u8; 64]).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads through permission bits; probe first so the test holds
        // for every user.
        let locked_readable = std::fs::read_dir(&locked).is_ok();
        let usage = walk_roots(&[root(KIND_WORK, &work)], open_deadline());
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
        if locked_readable {
            assert_eq!(usage.status, DiskStatus::Complete, "{usage:?}");
        } else {
            assert_eq!(usage.status, DiskStatus::Partial, "{usage:?}");
            assert!(usage.unreadable_entries > 0, "{usage:?}");
            assert!(
                usage
                    .by_kind
                    .get(KIND_WORK)
                    .is_some_and(|kind| kind.partial),
                "{usage:?}"
            );
            // The readable file still counts; the locked one is not a zero.
            assert!(usage.total_allocated > 0, "{usage:?}");
        }
        let _ = temp;
    }

    #[cfg(unix)]
    #[test]
    fn nested_roots_walk_the_child_subtree_once() {
        use std::os::unix::fs::symlink;
        let temp = TempDir::new("nested-once");
        let home = temp.path.join("home");
        let cache = home.join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(home.join("top.bin"), vec![1u8; 1024]).unwrap();
        symlink("/nonexistent-wefton-target", cache.join("link")).unwrap();
        let usage = walk_roots(
            &[root(KIND_WORK, &home), root(KIND_CACHE, &cache)],
            open_deadline(),
        );
        assert_eq!(usage.status, DiskStatus::Complete, "{usage:?}");
        // The child subtree walks once (under the longer root): one link,
        // and the same totals as a single walk over the union.
        assert_eq!(usage.links_skipped, 1, "{usage:?}");
        let single = walk_roots(&[root(KIND_WORK, &home)], open_deadline());
        assert_eq!(single.total_allocated, usage.total_allocated);
        assert_eq!(single.total_logical, usage.total_logical);
        assert_eq!(single.links_skipped, usage.links_skipped);
        assert_eq!(single.unreadable_entries, usage.unreadable_entries);
        let _ = temp;
    }

    #[test]
    fn deadline_marks_unconfirmed_with_no_number() {
        let temp = TempDir::new("deadline");
        let work = temp.path.join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("a"), vec![1u8; 64]).unwrap();
        let usage = walk_roots(&[root(KIND_WORK, &work)], std::time::Instant::now());
        assert_eq!(usage.status, DiskStatus::Unconfirmed);
        assert_eq!(usage.total_allocated, 0);
        assert!(usage.by_kind.is_empty());
        assert!(usage.capped);
        let _ = temp;
    }

    #[test]
    fn enforcement_uses_max_of_last_two_confirmed() {
        let usage = |total: u64| DiskUsage {
            status: DiskStatus::Complete,
            total_allocated: total,
            total_logical: total,
            by_kind: BTreeMap::new(),
            unreadable_entries: 0,
            links_skipped: 0,
            capped: false,
        };
        assert_eq!(enforcement_total(&[usage(5), usage(9)]), Some(9));
        assert_eq!(
            enforcement_total(&[
                DiskUsage {
                    status: DiskStatus::Unconfirmed,
                    ..usage(100)
                },
                usage(7)
            ]),
            Some(7)
        );
        assert_eq!(enforcement_total(&[]), None);
    }
}
