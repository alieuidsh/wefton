use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct WalkBudget {
    pub max_entries: u64,
    pub max_time: Duration,
}

impl Default for WalkBudget {
    fn default() -> Self {
        WalkBudget {
            max_entries: 10_000,
            max_time: Duration::from_secs(2),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreeSize {
    pub bytes: u64,
    pub entries: u64,
    pub bound_reached: bool,
}

pub fn measure_tree(path: &Path, budget: WalkBudget) -> TreeSize {
    let mut size = TreeSize {
        bytes: 0,
        entries: 0,
        bound_reached: false,
    };
    let mut stack = vec![path.to_path_buf()];
    let start = Instant::now();
    while let Some(dir) = stack.pop() {
        if size.entries >= budget.max_entries || start.elapsed() >= budget.max_time {
            size.bound_reached = true;
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if size.entries >= budget.max_entries || start.elapsed() >= budget.max_time {
                size.bound_reached = true;
                break;
            }
            size.entries = size.entries.saturating_add(1);
            let entry_path: PathBuf = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&entry_path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            } else if meta.is_dir() {
                stack.push(entry_path);
            } else if meta.is_file() {
                size.bytes = size.bytes.saturating_add(meta.len());
            }
        }
    }
    size
}

#[cfg(test)]
mod tree_size_tests {
    use super::*;

    fn unique_root(tag: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "dg-size-{tag}-{id}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn tiny_budget_reports_a_lower_bound() {
        let root = unique_root("unit");
        std::fs::create_dir_all(&root).unwrap();
        for name in ["a", "b", "c"] {
            std::fs::write(root.join(name), "12345678").unwrap();
        }
        let full = measure_tree(
            &root,
            WalkBudget {
                max_entries: 1_000,
                max_time: Duration::from_secs(5),
            },
        );
        assert_eq!(full.bytes, 24, "three 8-byte files measure exact");
        assert!(!full.bound_reached, "a small tree stays within budget");
        let partial = measure_tree(
            &root,
            WalkBudget {
                max_entries: 2,
                max_time: Duration::from_secs(5),
            },
        );
        assert!(partial.bound_reached, "the entry cap stops the walk");
        assert!(
            partial.bytes <= full.bytes,
            "a stopped walk reports a lower bound"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn missing_tree_measures_zero_without_bound() {
        let missing = unique_root("missing");
        let size = measure_tree(&missing, WalkBudget::default());
        assert_eq!(size.bytes, 0, "a missing tree measures zero");
        assert!(
            !size.bound_reached,
            "a missing tree does not reach the bound"
        );
    }
}
