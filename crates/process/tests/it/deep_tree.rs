//! Deep-tree walker tests: too deep, wide folders, concurrent
//! looks under few files, and folders swapped mid-pass.
#![cfg(target_os = "linux")]

use rustix::fs::{Mode, OFlags, fchmod, mkdirat, openat, symlinkat};
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};
use wefton_host_state::safe_remove::{Stayed, current_owner, remove_own_tree};
use wefton_process::space_disk::{DiskRoot, DiskStatus, KIND_TEMP, walk_roots};

const LEVELS: usize = 5000;
const PAYLOAD: usize = 10 << 20;

/// Removes the tree also when a test fails: nothing may stay behind.
struct Gone(std::path::PathBuf);

impl Drop for Gone {
    fn drop(&mut self) {
        remove(&self.0);
    }
}

fn remove(top: &Path) -> Vec<Stayed> {
    remove_own_tree(top, current_owner(), None).stayed
}

/// `LEVELS` folders below `top`, made with relative steps, every hundredth
/// read-only, the payload at the bottom; `link` is put in the middle. A
/// security module may bound the depth of a path: then as deep as it allows,
/// which is still past every system call's path limit.
fn chain(top: &Path, link: Option<&Path>) {
    std::fs::create_dir(top).unwrap();
    let mut here = File::open(top).unwrap();
    for level in 0..LEVELS {
        if let Err(error) = mkdirat(&here, "d", Mode::RWXU) {
            assert_eq!(error, rustix::io::Errno::NAMETOOLONG);
            assert!(level > 2500, "only {level} folders could be made");
            eprintln!("this host bounds paths: {level} folders made");
            // Room for the names that follow.
            for _ in 0..8 {
                here = File::from(openat(&here, "..", OFlags::DIRECTORY, Mode::empty()).unwrap());
            }
            break;
        }
        let next = File::from(openat(&here, "d", OFlags::DIRECTORY, Mode::empty()).unwrap());
        if level == LEVELS / 2
            && let Some(outside) = link
        {
            symlinkat(outside, &here, "out").unwrap();
        }
        if level % 100 == 99 {
            fchmod(&here, Mode::RUSR | Mode::XUSR).unwrap();
        }
        here = next;
    }
    let file = openat(
        &here,
        "payload",
        OFlags::CREATE | OFlags::WRONLY,
        Mode::RUSR,
    )
    .unwrap();
    File::from(file).write_all(&vec![7; PAYLOAD]).unwrap();
}

fn count(top: &Path) -> wefton_process::space_disk::DiskUsage {
    let root = DiskRoot {
        kind: KIND_TEMP.to_owned(),
        path: top.to_path_buf(),
    };
    walk_roots(&[root], Instant::now() + Duration::from_secs(60))
}

/// Keep an already lower cap, never raise it for the test.
struct NarrowedSoft {
    restore: rustix::process::Rlimit,
}

impl NarrowedSoft {
    fn to(soft: u64) -> Option<Self> {
        use rustix::process::{Resource, getrlimit, setrlimit};
        let current = getrlimit(Resource::Nofile);
        if current.current.is_some_and(|now| now <= soft) {
            return Some(Self { restore: current });
        }
        let lowered = rustix::process::Rlimit {
            current: Some(soft),
            maximum: current.maximum,
        };
        if setrlimit(Resource::Nofile, lowered).is_err() {
            return None;
        }
        Some(Self { restore: current })
    }
}

impl Drop for NarrowedSoft {
    fn drop(&mut self) {
        let _ = rustix::process::setrlimit(rustix::process::Resource::Nofile, self.restore);
    }
}

/// Narrow the soft cap to 64 for the test named `full_name`, in a
/// child process running only that test: lowering is process-global,
/// so the suite process itself never narrows, and no runner (plain
/// `cargo test` included) can interleave another test into the
/// lowered window. In the suite process, runs the child and returns
/// `None` after it passed. In the marked child, return the guard.
fn narrowed_64(full_name: &str) -> Option<NarrowedSoft> {
    use wefton_process::bounded::{BoundedSpec, BoundedStdin, run_bounded};
    const MARKER: &str = "WEFTON_DEEP_TREE_NARROWED";
    if std::env::var(MARKER).is_ok() {
        return Some(NarrowedSoft::to(64).expect("narrow the test process"));
    }
    let result = run_bounded(BoundedSpec {
        program: std::env::current_exe()
            .unwrap()
            .into_os_string()
            .into_string()
            .unwrap(),
        args: vec![full_name.into(), "--exact".into(), "--quiet".into()],
        env: [(MARKER.into(), "1".into())].into(),
        cwd: std::env::current_dir().unwrap(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(45),
        cleanup: Duration::from_secs(2),
        max_output: 65536,
        stdout_cap: 32768,
        stderr_cap: 32768,
        appcontainer_sid: None,
    });
    assert_eq!(result.exit_code(), Some(0), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stdout).contains("1 passed"),
        "{result:?}"
    );
    None
}

fn roots_of(top: &Path) -> [DiskRoot; 1] {
    [DiskRoot {
        kind: KIND_TEMP.to_owned(),
        path: top.to_path_buf(),
    }]
}

/// Count to the end over several looks, like the spaces view does.
fn count_over_looks(
    walker: &mut wefton_process::space_disk::DiskWalker,
    roots: &[DiskRoot],
    cap: usize,
) -> wefton_process::space_disk::DiskUsage {
    let mut looks = 0;
    loop {
        looks += 1;
        assert!(looks < 500, "the pass must end");
        let usage = walker.look_capped(roots, Instant::now() + Duration::from_secs(60), cap);
        if usage.status != DiskStatus::Unconfirmed {
            return usage;
        }
    }
}

/// Empty files made with relative steps: fast, no path re-resolution.
fn wide_files(top: &Path, files: usize) {
    let here = File::open(top).unwrap();
    for index in 0..files {
        let name = format!("f{index:06}");
        drop(
            openat(
                &here,
                name.as_str(),
                OFlags::CREATE | OFlags::WRONLY | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )
            .unwrap(),
        );
    }
}

/// `levels` of folders with `files` empty files each, made stepwise.
fn deep_wide_tree(top: &Path, levels: usize, files: usize) {
    let mut here = File::open(top).unwrap();
    for level in 0..levels {
        for index in 0..files {
            let name = format!("f{index:05}");
            drop(
                openat(
                    &here,
                    name.as_str(),
                    OFlags::CREATE | OFlags::WRONLY | OFlags::CLOEXEC,
                    Mode::RUSR | Mode::WUSR,
                )
                .unwrap(),
            );
        }
        let sub = format!("l{level:02}");
        mkdirat(&here, sub.as_str(), Mode::from_bits_truncate(0o755)).unwrap();
        here = File::from(
            openat(
                &here,
                sub.as_str(),
                OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .unwrap(),
        );
    }
}

fn peak_rss_kb() -> u64 {
    use std::io::Read;
    let mut status = String::new();
    File::open("/proc/self/status")
        .unwrap()
        .take(65536)
        .read_to_string(&mut status)
        .unwrap();
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|kb| kb.parse().ok())
        .unwrap()
}

fn ino_of(path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path).unwrap().ino()
}

#[test]
fn chain_5000_levels_is_too_deep_fast() {
    let folder = tempfile::tempdir().unwrap();
    let top = folder.path().join("top");
    let _gone = Gone(top.clone());
    chain(&top, None);
    let start = Instant::now();
    let usage = count(&top);
    eprintln!("counting the too-deep tree took {:?}", start.elapsed());
    assert_eq!(usage.status, DiskStatus::Partial, "{usage:?}");
    assert_eq!(usage.note, "too deep", "{usage:?}");
    assert!(usage.unreadable_entries > 0, "{usage:?}");
    assert_eq!(usage.entries, 258, "{usage:?}");
    assert_eq!(usage.total_logical, 0, "{usage:?}");
    let stayed = remove(&top);
    assert!(
        stayed.is_empty(),
        "{} stayed, first {:?}",
        stayed.len(),
        stayed.first()
    );
    assert!(!top.exists());
}

#[test]
fn wide_folder_counts_300k_entries() {
    let folder = tempfile::tempdir().unwrap();
    let top = folder.path().join("wide");
    std::fs::create_dir(&top).unwrap();
    wide_files(&top, 300_000);
    let roots = roots_of(&top);
    let mut walker = wefton_process::space_disk::DiskWalker::new();
    let usage = count_over_looks(&mut walker, &roots, 100_000);
    assert_eq!(usage.status, DiskStatus::Complete, "{usage:?}");
    assert_eq!(usage.entries, 300_000 + 1, "{usage:?}");
}

#[test]
fn deep_and_wide_tree_stays_under_64mb_more() {
    let folder = tempfile::tempdir().unwrap();
    let top = folder.path().join("deepwide");
    std::fs::create_dir(&top).unwrap();
    deep_wide_tree(&top, 20, 20_000);
    let before_kb = peak_rss_kb();
    let roots = roots_of(&top);
    let mut walker = wefton_process::space_disk::DiskWalker::new();
    let usage = count_over_looks(&mut walker, &roots, 100_000);
    let growth_kb = peak_rss_kb().saturating_sub(before_kb);
    assert_eq!(usage.status, DiskStatus::Complete, "{usage:?}");
    // The root's self-charge plus every dirent: 400,000 files and 20 subs.
    assert_eq!(usage.entries, 400_021, "{usage:?}");
    assert!(
        growth_kb < 64 * 1024,
        "the walk grew by {growth_kb} KiB, past 64 MiB"
    );
}

#[test]
fn two_looks_share_a_narrowed_process() {
    const FULL: &str = "deep_tree::two_looks_share_a_narrowed_process";
    let Some(_lowered) = narrowed_64(FULL) else {
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let top = folder.path().join("wide");
    std::fs::create_dir(&top).unwrap();
    deep_wide_tree(&top, 100, 200);
    let roots = roots_of(&top);
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let peer_roots = roots.clone();
    let peer_barrier = std::sync::Arc::clone(&barrier);
    let peer = std::thread::spawn(move || {
        peer_barrier.wait();
        let mut walker = wefton_process::space_disk::DiskWalker::new();
        count_over_looks(&mut walker, &peer_roots, 100_000)
    });
    barrier.wait();
    let mut walker = wefton_process::space_disk::DiskWalker::new();
    let here = count_over_looks(&mut walker, &roots, 100_000);
    let there = peer.join().unwrap();
    assert_eq!(here.status, DiskStatus::Complete, "{here:?}");
    assert_eq!(there.status, DiskStatus::Complete, "{there:?}");
    assert_eq!(here.total_allocated, there.total_allocated);
    assert_eq!(here.entries, 20_101);
    assert_eq!(there.entries, 20_101);
}

#[test]
fn folder_replaced_by_link_between_looks_is_left_alone() {
    let folder = tempfile::tempdir().unwrap();
    let work = folder.path().join("work");
    let target = folder.path().join("target");
    std::fs::create_dir_all(work.join("sub")).unwrap();
    std::fs::create_dir(&target).unwrap();
    for index in 0..10 {
        std::fs::write(work.join(format!("f{index}")), vec![1u8; 64]).unwrap();
    }
    for index in 0..5 {
        std::fs::write(work.join("sub").join(format!("g{index}")), vec![2u8; 64]).unwrap();
    }
    std::fs::write(target.join("marker"), vec![3u8; 1024 * 1024]).unwrap();
    let roots = roots_of(&work);
    let mut walker = wefton_process::space_disk::DiskWalker::new();
    let first = walker.look_capped(&roots, Instant::now() + Duration::from_secs(60), 5);
    assert_eq!(first.status, DiskStatus::Unconfirmed, "{first:?}");
    assert_eq!(first.entries, 12, "{first:?}");
    std::fs::remove_dir_all(work.join("sub")).unwrap();
    std::os::unix::fs::symlink(&target, work.join("sub")).unwrap();
    let done = count_over_looks(&mut walker, &roots, 100_000);
    assert_eq!(done.status, DiskStatus::Partial, "{done:?}");
    assert_eq!(done.unreadable_entries, 1, "{done:?}");
    assert_eq!(done.entries, 12, "{done:?}");
    assert_eq!(done.total_logical, 640, "{done:?}");
}

#[test]
fn folder_replaced_by_another_folder_between_looks_is_left_alone() {
    let folder = tempfile::tempdir().unwrap();
    let work = folder.path().join("work");
    std::fs::create_dir_all(work.join("sub")).unwrap();
    for index in 0..10 {
        std::fs::write(work.join(format!("f{index}")), vec![1u8; 64]).unwrap();
    }
    for index in 0..5 {
        std::fs::write(work.join("sub").join(format!("g{index}")), vec![2u8; 64]).unwrap();
    }
    let roots = roots_of(&work);
    let mut walker = wefton_process::space_disk::DiskWalker::new();
    let first = walker.look_capped(&roots, Instant::now() + Duration::from_secs(60), 5);
    assert_eq!(first.status, DiskStatus::Unconfirmed, "{first:?}");
    assert_eq!(first.entries, 12, "{first:?}");
    let old_ino = ino_of(&work.join("sub"));
    // The walker tells folders apart by inode, so the replacement
    // needs another one. Rename the old folder away instead of
    // removing it: it stays alive outside the walk root, so its inode
    // cannot be handed to the new folder again (a freed inode may be
    // reused at once).
    std::fs::rename(work.join("sub"), folder.path().join("sub_old")).unwrap();
    std::fs::create_dir(work.join("sub")).unwrap();
    std::fs::write(work.join("sub").join("n0"), vec![4u8; 111]).unwrap();
    std::fs::write(work.join("sub").join("n1"), vec![5u8; 222]).unwrap();
    std::fs::write(work.join("sub").join("n2"), vec![6u8; 333]).unwrap();
    assert_ne!(
        ino_of(&work.join("sub")),
        old_ino,
        "a live inode cannot be given again"
    );
    let done = count_over_looks(&mut walker, &roots, 100_000);
    assert_eq!(done.status, DiskStatus::Partial, "{done:?}");
    assert_eq!(done.unreadable_entries, 1, "{done:?}");
    assert_eq!(done.entries, 12, "{done:?}");
    assert_eq!(done.total_logical, 640, "{done:?}");
}
