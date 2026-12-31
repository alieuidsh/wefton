use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub struct WalkBudget {
    pub max_entries: u64,
    pub max_time: Duration,
}
impl Default for WalkBudget {
    fn default() -> Self {
        Self {
            max_entries: 200_000,
            max_time: Duration::from_secs(5),
        }
    }
}
pub struct StoreSize {
    pub name: &'static str,
    pub rel_path: String,
    pub bytes: u64,
    pub entries: u64,
    pub skipped: u64,
    pub partial: bool,
}
pub struct VolumeSpace {
    pub total_bytes: u64,
    pub free_bytes: u64,
}
pub struct StorageReport {
    pub stores: Vec<StoreSize>,
    pub other_bytes: u64,
    pub total_bytes: u64,
    pub partial: bool,
    pub volume: Option<VolumeSpace>,
}

const STORES: [(&str, &str); 10] = [
    ("database", "wefton.db*, projects/*/wefton.db*"),
    (
        "audit",
        "audit.log, audit-*.log, audit-index.db*, audit-segments.json, audit-segments/, audit-archive/",
    ),
    ("worktrees", "worktrees/"),
    ("review_copies", "review-copies/, review-copies-retained/"),
    ("check_tmp", "tmp/"),
    ("temp", "temp/, runs/, replies/"),
    ("agent_state", "agent-state/, plugin-state/, seat-skills/"),
    ("sandbox", "sandbox-hosts/"),
    ("runtimes", "runtimes/"),
    ("logs", "logs/"),
];

fn store(path: &Path) -> Option<usize> {
    let parts: Vec<_> = path.iter().collect();
    let first = parts.first()?.to_str()?;
    if (parts.len() == 1 && first.starts_with("wefton.db"))
        || (parts.len() == 3
            && first == "projects"
            && parts[2]
                .to_str()
                .is_some_and(|s| s.starts_with("wefton.db")))
    {
        return Some(0);
    }
    if first == "audit-archive"
        || first == "audit-segments"
        || (parts.len() == 1
            && (first == "audit.log"
                || first == "audit-segments.json"
                || first.starts_with("audit-index.db")
                || (first.starts_with("audit-") && first.ends_with(".log"))))
    {
        return Some(1);
    }
    if wefton_foundation::core_path_key::is_worktree_store_path(path) {
        return Some(2);
    }
    match first {
        "review-copies" | "review-copies-retained" => Some(3),
        "tmp" | "scratch" => Some(4),
        "temp" | "runs" | "replies" => Some(5),
        "agent-state" | "plugin-state" | "seat-skills" => Some(6),
        "sandbox-hosts" => Some(7),
        "runtimes" => Some(8),
        "logs" => Some(9),
        _ => None,
    }
}

/// Free bytes on the volume holding `path`: the host-floor pass reads only
/// this, never the full store walk. `None` when unreadable.
pub fn volume_free_bytes(path: &Path) -> Option<u64> {
    crate::fs_disk_space::disk_space(path)
        .ok()
        .map(|(_, free)| free)
}

pub fn storage_report(data_dir: &Path, budget: WalkBudget) -> StorageReport {
    let mut report = StorageReport {
        stores: STORES
            .iter()
            .map(|(name, path)| StoreSize {
                name,
                rel_path: (*path).into(),
                bytes: 0,
                entries: 0,
                skipped: 0,
                partial: false,
            })
            .collect(),
        other_bytes: 0,
        total_bytes: 0,
        partial: false,
        volume: crate::fs_disk_space::disk_space(data_dir)
            .ok()
            .map(|(total_bytes, free_bytes)| VolumeSpace {
                total_bytes,
                free_bytes,
            }),
    };
    let start = Instant::now();
    let mut count = 0u64;
    #[cfg(target_os = "linux")]
    let mut stack = {
        use std::os::unix::fs::OpenOptionsExt;
        match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(data_dir)
        {
            Ok(file) => vec![(PathBuf::new(), file)],
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    report.partial = true;
                }
                Vec::new()
            }
        }
    };
    #[cfg(not(target_os = "linux"))]
    let mut stack: Vec<PathBuf> = vec![PathBuf::new()];
    #[cfg(target_os = "linux")]
    while let Some((dir, handle)) = stack.pop() {
        use std::os::fd::AsRawFd;
        let dir_path = PathBuf::from(format!("/proc/self/fd/{}", handle.as_raw_fd()));
        if count >= budget.max_entries || start.elapsed() >= budget.max_time {
            report.partial = true;
            break;
        }
        let entries = match std::fs::read_dir(&dir_path) {
            Ok(entries) => entries,
            Err(_) => {
                report.partial = true;
                if let Some(i) = store(&dir) {
                    report.stores[i].skipped += 1;
                    report.stores[i].partial = true;
                }
                continue;
            }
        };
        for entry in entries {
            if count >= budget.max_entries || start.elapsed() >= budget.max_time {
                report.partial = true;
                break;
            }
            count += 1;
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    report.partial = true;
                    if let Some(i) = store(&dir) {
                        report.stores[i].skipped += 1;
                        report.stores[i].partial = true;
                    }
                    continue;
                }
            };
            let name = entry.file_name();
            let rel = dir.join(&name);
            let idx = store(&rel);
            if let Some(i) = idx {
                report.stores[i].entries += 1;
            }
            let meta = match std::fs::symlink_metadata(dir_path.join(&name)) {
                Ok(m) => m,
                Err(_) => {
                    report.partial = true;
                    if let Some(i) = idx {
                        report.stores[i].skipped += 1;
                        report.stores[i].partial = true;
                    }
                    continue;
                }
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                use rustix::fs::{Mode, OFlags, openat};
                match openat(
                    &handle,
                    name.as_os_str(),
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                ) {
                    Ok(fd) => stack.push((rel, std::fs::File::from(fd))),
                    Err(_) => {
                        report.partial = true;
                        if let Some(i) = idx {
                            report.stores[i].skipped += 1;
                            report.stores[i].partial = true;
                        }
                    }
                }
            } else if meta.is_file() {
                let bytes = meta.len();
                report.total_bytes = report.total_bytes.saturating_add(bytes);
                if let Some(i) = idx {
                    report.stores[i].bytes = report.stores[i].bytes.saturating_add(bytes);
                } else {
                    report.other_bytes = report.other_bytes.saturating_add(bytes);
                }
            }
        }
        if report.partial && (count >= budget.max_entries || start.elapsed() >= budget.max_time) {
            break;
        }
    }
    #[cfg(not(target_os = "linux"))]
    while let Some(dir) = stack.pop() {
        if count >= budget.max_entries || start.elapsed() >= budget.max_time {
            report.partial = true;
            break;
        }
        let entries = match std::fs::read_dir(data_dir.join(&dir)) {
            Ok(entries) => entries,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound || !dir.as_os_str().is_empty() {
                    report.partial = true;
                    if let Some(i) = store(&dir) {
                        report.stores[i].skipped += 1;
                        report.stores[i].partial = true;
                    }
                }
                continue;
            }
        };
        for entry in entries {
            if count >= budget.max_entries || start.elapsed() >= budget.max_time {
                report.partial = true;
                break;
            }
            count += 1;
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    report.partial = true;
                    if let Some(i) = store(&dir) {
                        report.stores[i].skipped += 1;
                        report.stores[i].partial = true;
                    }
                    continue;
                }
            };
            let rel = dir.join(entry.file_name());
            let idx = store(&rel);
            if let Some(i) = idx {
                report.stores[i].entries += 1;
            }
            let meta = match std::fs::symlink_metadata(entry.path()) {
                Ok(m) => m,
                Err(_) => {
                    report.partial = true;
                    if let Some(i) = idx {
                        report.stores[i].skipped += 1;
                        report.stores[i].partial = true;
                    }
                    continue;
                }
            };
            let link = meta.file_type().is_symlink();
            #[cfg(windows)]
            let link = {
                use std::os::windows::fs::MetadataExt;
                link || meta.file_attributes() & 0x400 != 0
            };
            if link {
                continue;
            }
            if meta.is_dir() {
                stack.push(rel);
            } else if meta.is_file() {
                let bytes = meta.len();
                report.total_bytes = report.total_bytes.saturating_add(bytes);
                if let Some(i) = idx {
                    report.stores[i].bytes = report.stores[i].bytes.saturating_add(bytes);
                } else {
                    report.other_bytes = report.other_bytes.saturating_add(bytes);
                }
            }
        }
        if report.partial && (count >= budget.max_entries || start.elapsed() >= budget.max_time) {
            break;
        }
    }
    if count >= budget.max_entries || start.elapsed() >= budget.max_time {
        report.partial = true;
        for item in &mut report.stores {
            item.partial = true;
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    fn put(root: &Path, path: &str, size: usize) {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, vec![0; size]).unwrap();
    }
    #[test]
    fn dg_size_a1_inventory_and_unicode() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data 空間");
        put(&root, "wefton.db", 1000);
        put(&root, "projects/p1/wefton.db-wal", 500);
        put(&root, "worktrees/a/f", 2000);
        put(&root, "tmp/x", 10);
        put(&root, "misc/y", 7);
        let r = storage_report(&root, WalkBudget::default());
        assert_eq!(
            (
                r.stores[0].bytes,
                r.stores[2].bytes,
                r.stores[4].bytes,
                r.other_bytes,
                r.total_bytes
            ),
            (1500, 2000, 10, 7, 3517)
        );
        assert!(!r.partial);
    }
    #[test]
    fn worktrees_store_counts_legacy_project_dir() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        put(&root, "worktrees/p1/new/f", 100);
        put(&root, "proj_0123456789abcdef0123456789abcdef/legacy/f", 777);
        put(&root, "evidence/p1/x", 50);
        put(&root, "misc/y", 7);
        let r = storage_report(&root, WalkBudget::default());
        assert_eq!(r.stores[2].bytes, 877);
        assert_eq!(r.other_bytes, 57);
    }
    #[test]
    fn dg_size_a1_budget() {
        let temp = tempfile::tempdir().unwrap();
        for n in 0..10 {
            put(temp.path(), &format!("tmp/{n}"), 10);
        }
        let r = storage_report(
            temp.path(),
            WalkBudget {
                max_entries: 3,
                max_time: Duration::from_secs(5),
            },
        );
        assert!(r.partial);
        assert!(r.total_bytes <= 100);
    }
    #[test]
    fn dg_size_a1_time_budget() {
        let temp = tempfile::tempdir().unwrap();
        put(temp.path(), "tmp/file", 10);
        let report = storage_report(
            temp.path(),
            WalkBudget {
                max_entries: 100,
                max_time: Duration::ZERO,
            },
        );
        assert!(report.partial);
        assert_eq!(report.total_bytes, 0);
    }
    #[test]
    fn dg_size_a8_audit_segments_dir() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data 空間");
        put(&root, "audit-segments/segment.jsonl", 123);
        put(&root, "audit-segments/nested/segment.jsonl", 45);
        put(&root, "audit-segments.json", 7);
        put(&root, "audit-index.db-wal", 5);
        put(&root, "audit-segments-other/unrelated", 9);
        let report = storage_report(&root, WalkBudget::default());
        assert_eq!(report.stores[1].bytes, 180);
        assert_eq!(report.other_bytes, 9);
        assert_eq!(report.total_bytes, 189);
        assert!(!report.partial);
    }
    #[test]
    fn dg_size_a8_missing_data_dir() {
        let temp = tempfile::tempdir().unwrap();
        let report = storage_report(&temp.path().join("missing"), WalkBudget::default());
        assert!(!report.partial);
        assert!(report.volume.is_none());
        assert_eq!(report.total_bytes, 0);
        assert!(report.stores.iter().all(|store| store.bytes == 0));
    }
    #[cfg(unix)]
    #[test]
    fn dg_size_a1_links_and_metadata_only() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        put(&root, "agent-state/a1/codex/auth.json", 23);
        std::fs::set_permissions(
            root.join("agent-state/a1/codex/auth.json"),
            std::fs::Permissions::from_mode(0o0),
        )
        .unwrap();
        put(temp.path(), "outside", 1_000_000);
        std::fs::create_dir_all(root.join("worktrees")).unwrap();
        crate::link_fixture::fixture_link(
            temp.path().join("outside"),
            root.join("worktrees/link"),
            crate::fs_boundary::LinkKind::File(crate::fs_boundary::FileFallback::FailClosed),
        )
        .unwrap();
        let r = storage_report(&root, WalkBudget::default());
        assert_eq!(r.stores[2].bytes, 0);
        assert_eq!(r.stores[6].bytes, 23);
        assert_eq!(r.stores[6].skipped, 0);
    }
}
