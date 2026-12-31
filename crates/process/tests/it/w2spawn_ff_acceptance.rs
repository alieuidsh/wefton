//! ACCEPTANCE:

#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Command;
#[cfg(unix)]
fn fixture(name: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("wefton-w2spawn-ff-acc-{name}-"))
        .tempdir()
        .expect("create fixture")
}

#[cfg(unix)]
fn git(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(unix)]
fn outer_repo(name: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let guard = fixture(name);
    let repo = guard.path().join("repo");
    std::fs::create_dir_all(&repo).expect("create outer");
    git(&repo, &["init"]);
    let exclude = repo.join(".git").join("info").join("exclude");
    (guard, repo, exclude)
}

#[cfg(unix)]
#[test]
fn acc_nested_plain_directory_is_outside_repository() {
    let (_guard, repo, exclude) = outer_repo("plainouter");
    let before = std::fs::read(&exclude).expect("read outer exclude");
    let inner = repo.join("nested").join("plain");
    std::fs::create_dir_all(&inner).expect("create nested");
    assert_eq!(
        wefton_process::worktree_git::exclude_from_status(
            &inner,
            ".wefton-data/",
            &wefton_foundation::git_repo::GitRepo::wefton_made()
        ),
        wefton_execution_ports::process::StatusExcludeOutcome::Skipped {
            reason: wefton_execution_ports::process::StatusExcludeSkipReason::GitFailed
        }
    );
    assert_eq!(std::fs::read(&exclude).expect("read outer exclude"), before);
}

#[cfg(unix)]
#[test]
fn acc_nested_colon_directory_is_outside_repository() {
    let (_guard, repo, exclude) = outer_repo("colonouter");
    let before = std::fs::read(&exclude).expect("read outer exclude");
    let inner = repo.join("a:b").join("plain");
    std::fs::create_dir_all(&inner).expect("create nested");
    assert_eq!(
        wefton_process::worktree_git::exclude_from_status(
            &inner,
            ".wefton-data/",
            &wefton_foundation::git_repo::GitRepo::wefton_made()
        ),
        wefton_execution_ports::process::StatusExcludeOutcome::Skipped {
            reason: wefton_execution_ports::process::StatusExcludeSkipReason::GitFailed
        }
    );
    assert_eq!(std::fs::read(&exclude).expect("read outer exclude"), before);
    assert!(!inner.join(".git").exists());
}

#[cfg(unix)]
#[test]
fn acc_nested_semicolon_directory_is_outside_repository() {
    let (_guard, repo, exclude) = outer_repo("semicolonouter");
    let before = std::fs::read(&exclude).expect("read outer exclude");
    let inner = repo.join("a;b").join("plain");
    std::fs::create_dir_all(&inner).expect("create nested");
    assert_eq!(
        wefton_process::worktree_git::exclude_from_status(
            &inner,
            ".wefton-data/",
            &wefton_foundation::git_repo::GitRepo::wefton_made()
        ),
        wefton_execution_ports::process::StatusExcludeOutcome::Skipped {
            reason: wefton_execution_ports::process::StatusExcludeSkipReason::GitFailed
        }
    );
    assert_eq!(std::fs::read(&exclude).expect("read outer exclude"), before);
    assert!(!inner.join(".git").exists());
}

#[cfg(unix)]
#[test]
fn acc_colon_repo_root_still_applies() {
    let guard = fixture("colonroot");
    let repo = guard.path().join("a:b");
    std::fs::create_dir_all(&repo).expect("create repo");
    git(&repo, &["init"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "fixture",
        ],
    );
    assert_eq!(
        wefton_process::worktree_git::exclude_from_status(
            &repo,
            ".wefton-data/",
            &wefton_foundation::git_repo::GitRepo::wefton_made()
        ),
        wefton_execution_ports::process::StatusExcludeOutcome::Applied
    );
    assert_eq!(
        wefton_process::worktree_git::exclude_from_status(
            &repo,
            ".wefton-data/",
            &wefton_foundation::git_repo::GitRepo::wefton_made()
        ),
        wefton_execution_ports::process::StatusExcludeOutcome::AlreadyPresent
    );
}

#[cfg(windows)]
mod win {
    use std::io::Read as _;
    use std::time::{Duration, Instant};
    use wefton_contracts::child_env::ChildEnvironment;
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
    use wefton_process::win_process::{
        JobObject, JobVerification, OwnedProcessHandle, create_job, spawn_in_job_checked,
        terminate_job, verify_job, wait_process_bounded,
    };

    const NAMES: [&str; 7] = [
        "SystemRoot",
        "ComSpec",
        "PATH",
        "PATHEXT",
        "windir",
        "TEMP",
        "TMP",
    ];

    struct Guard {
        job: Option<JobObject>,
    }

    impl Guard {
        fn create() -> Self {
            match create_job() {
                Ok(job) => Self { job: Some(job) },
                Err(e) => panic!("create_job failed: {e:?}"),
            }
        }
        fn job(&self) -> &JobObject {
            self.job.as_ref().expect("job disarmed")
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            if let Some(job) = self.job.take() {
                let _ = terminate_job(&job, Instant::now() + Duration::from_secs(60));
            }
        }
    }

    fn request(argv: &[&str]) -> ProcessSpawnRequest {
        let mut environment = ChildEnvironment::new();
        for name in NAMES {
            if let Ok(v) = std::env::var(name) {
                environment.insert(name.to_string(), v);
            }
        }
        ProcessSpawnRequest {
            command: std::env::var("ComSpec").expect("ComSpec set"),
            argv: argv.iter().map(|a| (*a).to_string()).collect(),
            cwd: std::env::temp_dir(),
            environment,
            controls: SpawnControls::none(),
            deadline: PlatformDeadline {
                operation_id: "w2spawn-ff-acc".into(),
                phase: "spawn".into(),
                remaining_ms: 60_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        }
    }

    fn spawn(guard: &Guard, argv: &[&str]) -> OwnedProcessHandle {
        spawn_in_job_checked(guard.job(), &request(argv), None).expect("spawn_in_job_checked")
    }

    fn spawn_piped(guard: &Guard, argv: &[&str]) -> OwnedProcessHandle {
        spawn_in_job_checked(guard.job(), &request(argv), None).expect("spawn_in_job_checked")
    }

    fn read_all(stream: Option<std::fs::File>) -> Vec<u8> {
        let mut s = stream.expect("stream present");
        let mut kept = Vec::new();
        s.read_to_end(&mut kept).expect("read stream");
        kept
    }

    fn assert_empty(guard: &Guard) {
        assert_eq!(
            verify_job(guard.job()).expect("verify_job"),
            JobVerification::ActiveProcesses(0)
        );
    }

    fn wait_zero(handle: &OwnedProcessHandle) {
        assert_eq!(
            wait_process_bounded(handle, Instant::now() + Duration::from_secs(60)).expect("wait"),
            0
        );
    }

    #[test]
    fn acc_piped_stdin_echoes_line_on_stdout() {
        let guard = Guard::create();
        let deadline = Instant::now() + Duration::from_secs(60);
        let handle = spawn_piped(&guard, &["/C", "findstr ."]);
        crate::winsw_stdin_acceptance::assert_echo(
            guard.job(),
            &handle,
            deadline,
            b"piped-stdin-line\r\n",
        );
        assert_empty(&guard);
    }

    #[test]
    #[allow(unsafe_code)]
    fn acc_parent_stdin_writer_is_not_inheritable_after_spawn() {
        use std::os::windows::io::AsRawHandle as _;
        use windows::Win32::Foundation::{GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};
        let guard = Guard::create();
        let handle = spawn_piped(&guard, &["/C", "ping -n 3600 127.0.0.1 >NUL"]);
        let stdin = handle.take_stdin().expect("stdin writer");
        let mut flags = 0u32;
        let queried = unsafe { GetHandleInformation(HANDLE(stdin.as_raw_handle()), &mut flags) };
        assert!(queried.is_ok(), "handle flags readable");
        assert_eq!(
            flags & HANDLE_FLAG_INHERIT.0,
            0,
            "parent stdin write end is still inheritable"
        );
        drop(stdin);
        assert_eq!(
            terminate_job(guard.job(), Instant::now() + Duration::from_secs(60))
                .expect("terminate"),
            JobVerification::ActiveProcesses(0)
        );
        assert_empty(&guard);
    }

    #[test]
    fn acc_concurrent_spawns_do_not_share_pipe_writers() {
        use std::sync::{Barrier, mpsc};
        for round in 0..3 {
            let barrier = Barrier::new(2);
            let barrier_ref = &barrier;
            let (done_tx, done_rx) = mpsc::channel::<()>();
            std::thread::scope(|scope| {
                scope.spawn(move || {
                    let guard_long = Guard::create();
                    barrier_ref.wait();
                    let handle = spawn(&guard_long, &["/C", "ping -n 3600 127.0.0.1 >NUL"]);
                    let _ = done_rx.recv_timeout(Duration::from_secs(120));
                    drop(handle);
                    assert_eq!(
                        terminate_job(guard_long.job(), Instant::now() + Duration::from_secs(60))
                            .expect("terminate"),
                        JobVerification::ActiveProcesses(0)
                    );
                    assert_empty(&guard_long);
                });
                scope.spawn(|| {
                    let guard_quick = Guard::create();
                    barrier_ref.wait();
                    let handle = spawn(&guard_quick, &["/C", "(echo quick-line)"]);
                    let stdout = handle.take_stdout();
                    let _ = handle.take_stderr();
                    let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>();
                    std::thread::spawn(move || {
                        let _ = out_tx.send(read_all(stdout));
                    });
                    let out_text = match out_rx.recv_timeout(Duration::from_secs(60)) {
                        Ok(text) => text,
                        Err(_) => {
                            let _ = done_tx.send(());
                            panic!(
                                "round {round}: quick stdout never reached EOF while the long child lived"
                            );
                        }
                    };
                    assert_eq!(out_text, b"quick-line\r\n", "round {round}");
                    let _ = done_tx.send(());
                    wait_zero(&handle);
                    assert_empty(&guard_quick);
                });
            });
        }
    }

    #[test]
    fn acc_verify_job_settles_to_zero_after_child_exit() {
        let guard = Guard::create();
        let handle = spawn(&guard, &["/C", "echo settle-line"]);
        let stdout = handle.take_stdout();
        let stderr = handle.take_stderr();
        let out = std::thread::spawn(move || read_all(stdout));
        let err = std::thread::spawn(move || read_all(stderr));
        let _ = out.join().expect("stdout thread");
        let _ = err.join().expect("stderr thread");
        wait_zero(&handle);
        assert_eq!(
            verify_job(guard.job()).expect("verify_job"),
            JobVerification::ActiveProcesses(0),
            "job did not settle to zero after child exit"
        );
        assert_empty(&guard);
    }
}
