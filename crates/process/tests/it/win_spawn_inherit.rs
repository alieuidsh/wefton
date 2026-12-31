//! A child's output closes when that child exits, even when the program starts other processes
//! while the child is being created or is suspended: no other process may hold its pipe ends.
//!
//! The processes these tests start beside the launches go through the spawn gate, as the
//! product's own spawns do, so they cannot take another test's pipe ends either.
#![cfg(windows)]

use std::io::Read as _;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
use wefton_process::win_process::{
    create_job, spawn_in_job_suspended_checked, terminate_job, wait_process_bounded,
};
use wefton_process::worktree_git::run_git_output_with_timeout;

struct StopOnDrop<'a>(&'a AtomicBool);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn join_runners<T>(runners: Vec<std::thread::JoinHandle<Vec<T>>>, done: &AtomicBool) -> Vec<T> {
    let _stop = StopOnDrop(done);
    let mut results = Vec::new();
    for runner in runners {
        results.extend(runner.join().expect("a Git runner thread panicked"));
    }
    results
}

#[test]
fn runner_panic_stops_unrelated_spawners() {
    let done = AtomicBool::new(false);
    let runner = std::thread::spawn(|| -> Vec<()> { panic!("runner failed") });
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        join_runners(vec![runner], &done)
    }));
    assert!(result.is_err());
    assert!(done.load(Ordering::SeqCst));
}

fn git_exe() -> String {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("git.exe"))
        .find(|candidate| candidate.is_file())
        .expect("git.exe must be on PATH on the Windows test host")
        .to_string_lossy()
        .into_owned()
}

/// A directory inside this repository.
fn repo_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn toplevel() -> String {
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    let output = run_git_output_with_timeout(
        &repo_dir(),
        &["rev-parse".to_owned(), "--show-toplevel".to_owned()],
        &std::env::vars().collect(),
        None,
        Duration::from_secs(60),
        &fresh,
    )
    .expect("the repository top level must be readable");
    assert_eq!(output.exit_code, 0, "rev-parse must succeed: {output:?}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// A process that has nothing to do with the child under test and lives about `seconds`.
fn unrelated(seconds: u32) -> Command {
    let root = std::env::var("SystemRoot").expect("SystemRoot must be set");
    let mut command = Command::new(PathBuf::from(root).join(r"System32\PING.EXE"));
    command
        .args(["-n", &(seconds + 1).to_string(), "127.0.0.1"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// Ends the unrelated processes this test started.
#[derive(Default)]
struct Started(Mutex<Vec<Child>>);

impl Started {
    fn push(&self, child: Child) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(child);
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        let children = self
            .0
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for child in children.iter_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

// The other process starts after Git was created and before it resumes: from then on nothing but
// Git may hold its output.
#[test]
fn win_spawn_inherit_output_closes_at_exit_when_a_process_starts_during_suspension() {
    let expected = toplevel();
    let job = create_job().expect("job creation must succeed");
    let request = ProcessSpawnRequest {
        command: git_exe(),
        argv: vec!["rev-parse".into(), "--show-toplevel".into()],
        cwd: repo_dir(),
        environment: std::env::vars().collect(),
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "spawn-inherit".into(),
            phase: "run".into(),
            remaining_ms: 60_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    let suspended =
        spawn_in_job_suspended_checked(&job, &request, None).expect("suspended git must start");
    let started = Started::default();
    started.push(
        wefton_foundation::spawn_gate::exclusive(|| unrelated(30).spawn())
            .expect("the unrelated process must start"),
    );
    let handle = suspended.resume().expect("git must resume");
    let mut stdout = handle.take_stdout().expect("git stdout must be piped");
    let clock = Instant::now();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = stdout.read_to_end(&mut bytes);
        let _ = sender.send((read.is_ok(), bytes, clock.elapsed()));
    });
    let code = wait_process_bounded(&handle, Instant::now() + Duration::from_secs(60))
        .expect("git must exit");
    let exited = clock.elapsed();
    let closed = receiver.recv_timeout(Duration::from_secs(60));
    let _ = terminate_job(&job, Instant::now() + Duration::from_secs(60));
    let (read_ok, bytes, closed_at) = closed.unwrap_or_else(|_| {
        panic!(
            "git exited after {exited:?} but its output was still open 10 s later: \
             another process holds its pipe"
        )
    });
    assert_eq!(code, 0, "git must succeed");
    assert!(read_ok, "reading git output must succeed");
    assert_eq!(String::from_utf8_lossy(&bytes).trim(), expected);
    assert!(
        closed_at <= exited + Duration::from_secs(2),
        "output closed {closed_at:?} after start but git exited at {exited:?}"
    );
}

#[test]
fn win_spawn_inherit_parallel_git_runs_close_with_unrelated_spawns() {
    const RUNNERS: usize = 32;
    const RUNS: usize = 4;
    let expected = toplevel();
    let started = Arc::new(Started::default());
    let done = Arc::new(AtomicBool::new(false));
    // Unrelated processes keep starting during the whole run and each outlives every Git run's
    // deadline, so one that copied a Git pipe end would turn that run into a failure.
    let spawners: Vec<_> = (0..4)
        .map(|_| {
            let started = Arc::clone(&started);
            let done = Arc::clone(&done);
            std::thread::spawn(move || {
                let mut count = 0_usize;
                while !done.load(Ordering::SeqCst) && count < 40 {
                    let child = wefton_foundation::spawn_gate::exclusive(|| unrelated(20).spawn())
                        .expect("the unrelated process must start");
                    started.push(child);
                    count += 1;
                    std::thread::sleep(Duration::from_millis(150));
                }
                count
            })
        })
        .collect();
    let runners: Vec<_> = (0..RUNNERS)
        .map(|_| {
            std::thread::spawn(move || {
                (0..RUNS)
                    .map(|_| {
                        let clock = Instant::now();
                        let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
                        let result = run_git_output_with_timeout(
                            &repo_dir(),
                            &["rev-parse".to_owned(), "--show-toplevel".to_owned()],
                            &std::env::vars().collect(),
                            None,
                            Duration::from_secs(15),
                            &fresh,
                        );
                        (result, clock.elapsed())
                    })
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    let results = join_runners(runners, &done);
    let unrelated_count: usize = spawners
        .into_iter()
        .map(|spawner| spawner.join().expect("a spawner thread panicked"))
        .sum();
    let failures: Vec<String> = results
        .iter()
        .filter_map(|(result, elapsed)| match result {
            Ok(output)
                if output.exit_code == 0
                    && String::from_utf8_lossy(&output.stdout).trim() == expected =>
            {
                None
            }
            Ok(output) => Some(format!("{elapsed:?} unexpected output {output:?}")),
            Err(error) => Some(format!("{elapsed:?} {:?}", error.details.get("reason"))),
        })
        .collect();
    let slowest = results.iter().map(|(_, elapsed)| *elapsed).max();
    eprintln!(
        "{} Git runs, {} failed, {unrelated_count} unrelated processes started, slowest {slowest:?}",
        results.len(),
        failures.len()
    );
    assert!(
        unrelated_count > 0,
        "unrelated processes must have been started"
    );
    assert!(
        failures.is_empty(),
        "{} of {} Git runs failed with {unrelated_count} unrelated processes started \
         (slowest {slowest:?}), first ones: {:?}",
        failures.len(),
        RUNNERS * RUNS,
        &failures[..failures.len().min(8)]
    );
}
