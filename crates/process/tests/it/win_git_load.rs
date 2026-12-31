//! Windows: wefton's own Git runs finish promptly while every processor is busy with
//! normal-priority work, as plain Git does. Below normal priority, the scheduler runs a child only
//! through its starvation boost on such a machine, so a Git call that takes well under a second
//! ran into its 60 s deadline.
#![cfg(windows)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use wefton_process::worktree_git::run_git;

/// Two busy normal-priority threads per logical processor until dropped.
struct CpuLoad {
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl CpuLoad {
    fn start() -> Self {
        let count = std::thread::available_parallelism().map_or(8, |n| n.get()) * 2;
        let stop = Arc::new(AtomicBool::new(false));
        let threads = (0..count)
            .map(|_| {
                let stop = Arc::clone(&stop);
                std::thread::spawn(move || {
                    let mut value = 1u64;
                    while !stop.load(Ordering::Relaxed) {
                        value = value
                            .wrapping_mul(6_364_136_223_846_793_005)
                            .wrapping_add(1);
                        std::hint::black_box(value);
                    }
                })
            })
            .collect();
        Self { stop, threads }
    }
}

impl Drop for CpuLoad {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

fn git(
    repo: &std::path::Path,
    args: &[&str],
) -> Result<Vec<u8>, wefton_foundation::core_error::WeftonError> {
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    run_git(repo, &args, &std::env::vars().collect(), None, &fresh)
}

#[test]
fn git_runs_finish_promptly_while_every_processor_is_busy() {
    let root = tempfile::tempdir().unwrap();
    let repo = root.path();
    git(repo, &["init", "-q"]).unwrap();
    std::fs::write(repo.join("tracked.txt"), "tracked").unwrap();
    git(repo, &["add", "tracked.txt"]).unwrap();

    let load = CpuLoad::start();
    std::thread::sleep(Duration::from_secs(1));
    let mut times = Vec::new();
    for round in 0..5 {
        let started = Instant::now();
        let result = git(repo, &["status", "--porcelain"]);
        let ms = started.elapsed().as_millis();
        eprintln!(
            "git status under load, round {round}: {ms} ms, ok={}",
            result.is_ok()
        );
        let output =
            result.unwrap_or_else(|error| panic!("round {round} after {ms} ms: {error:?}"));
        assert!(
            String::from_utf8_lossy(&output).contains("tracked.txt"),
            "round {round}"
        );
        times.push(ms);
    }
    drop(load);
    times.sort_unstable();
    assert!(
        times[times.len() / 2] < 10_000,
        "median Git run under load must stay well inside its deadline: {times:?} ms"
    );
}
