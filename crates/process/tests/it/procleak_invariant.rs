#![cfg(target_os = "linux")]
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// Load-hardened procleak invariants: every attempt owns its temp dir through a
// drop guard (a panicking attempt still cleans up, so no fixed names are left
// under TMPDIR), and every wait is a deadline-based poll of an observed state
// instead of a fixed sleep, so CPU load cannot change the outcome. The property
// under test is unchanged: grandchildren must be dead after timeout, cancel
// and drop.
const WORK_TIMEOUT: Duration = Duration::from_millis(750);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_DEADLINE: Duration = Duration::from_secs(30);

struct Fixture {
    _guard: tempfile::TempDir,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let guard = tempfile::Builder::new()
            .prefix(&format!("wefton-procleak-{name}-"))
            .tempdir()
            .unwrap();
        Self { _guard: guard }
    }

    fn path(&self) -> &Path {
        self._guard.path()
    }
}

fn pid_dead(pid: u32) -> bool {
    let stat = PathBuf::from(format!("/proc/{pid}/stat"));
    match std::fs::read_to_string(&stat) {
        Err(_) => !stat.try_exists().unwrap_or(false),
        Ok(text) => match text.rsplit_once(')') {
            Some((_, rest)) => {
                matches!(rest.split_whitespace().next(), Some("Z" | "X" | "x"))
            }
            None => false,
        },
    }
}

fn assert_dead(pid: u32) {
    let deadline = Instant::now() + POLL_DEADLINE;
    while !pid_dead(pid) {
        assert!(Instant::now() < deadline, "pid {pid} survived");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn read_pid(path: &Path) -> u32 {
    let deadline = Instant::now() + POLL_DEADLINE;
    loop {
        let pid = std::fs::read_to_string(path)
            .ok()
            .filter(|contents| contents.ends_with('\n'))
            .and_then(|contents| contents.trim().parse::<u32>().ok());
        if let Some(pid) = pid {
            return pid;
        }
        assert!(
            Instant::now() < deadline,
            "pid file {} never held a complete pid",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

// The fixture writes both pid files before the grandchild execs, so even a
// timeout that fires right after spawn still finds complete pid files: only a
// fork (no binary load) sits between shell start and the writes.
fn script(dir: &Path) -> String {
    format!(
        "echo $$ > '{}'; ( exec sleep 3600 ) & echo $! > '{}'; wait",
        dir.join("root").display(),
        dir.join("grandchild").display()
    )
}

// Wait for both pid files to hold complete pids without asserting liveness:
// helpers that exit at once may already be gone.
fn wait_files(dir: &Path) {
    read_pid(&dir.join("root"));
    read_pid(&dir.join("grandchild"));
}

// Poll until the tree is observably formed (both pid files complete, both pids
// live); startup synchronisation stays out of every kill budget.
fn wait_ready(dir: &Path) {
    for name in ["root", "grandchild"] {
        let pid = read_pid(&dir.join(name));
        assert!(
            Path::new(&format!("/proc/{pid}")).exists() && !pid_dead(pid),
            "{name} pid {pid} vanished before the kill path ran"
        );
    }
}

#[test]
fn tree_timeout_close_kills_grandchild() {
    tree_timeout_close("tree");
}

fn tree_timeout_close(name: &str) {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_contracts::platform_tree_records::{
        TreeCloseMode, TreeCloseRequest, TreeCloseStatus,
    };
    use wefton_execution_ports::process::{
        ProcessPort, ProcessSpawnRequest, SpawnControls, SpawnOutcome,
    };
    use wefton_process::tree_supervision::native_tree_supervisor;
    let fixture = Fixture::new(name);
    let dir = fixture.path();
    let process = native_tree_supervisor(false);
    let request = ProcessSpawnRequest {
        command: "/bin/sh".into(),
        argv: vec!["-c".into(), script(dir)],
        cwd: dir.to_path_buf(),
        environment: Default::default(),
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "procleak-tree".into(),
            phase: "spawn".into(),
            remaining_ms: 30_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    };
    let handle = match process.spawn_owned(&request) {
        SpawnOutcome::Started(handle) => handle,
        _ => panic!("spawn did not start"),
    };
    let tree = handle.tree.clone();
    drop(handle);
    wait_ready(dir);
    let deadline = PlatformDeadline {
        remaining_ms: 500,
        ..request.deadline.clone()
    };
    let started = Instant::now();
    assert!(process.wait_exit(&tree, &deadline).unwrap().is_none());
    assert!(
        started.elapsed() >= Duration::from_millis(deadline.remaining_ms),
        "wait returned before the armed deadline"
    );
    let close = TreeCloseRequest {
        interface_revision: tree.interface_revision.clone(),
        schema_version: tree.schema_version,
        request_id: tree.request_id.clone(),
        scope: tree.scope.clone(),
        reason_code: "procleak".into(),
        tree: tree.clone(),
        mode: TreeCloseMode::Cancel,
        reason: "procleak".into(),
        deadline: PlatformDeadline {
            remaining_ms: 30_000,
            ..request.deadline.clone()
        },
        cancel_ref: String::new(),
    };
    let grandchild = read_pid(&dir.join("grandchild"));
    assert!(
        !pid_dead(grandchild),
        "grandchild {grandchild} died before cancel"
    );
    let result = process.close_tree(&close).unwrap();
    assert!(matches!(
        result.status,
        TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone
    ));
    assert_dead(read_pid(&dir.join("root")));
    assert_dead(read_pid(&dir.join("grandchild")));
}

#[test]
fn probe_timeout_kills_grandchild() {
    probe_timeout_attempt("probe");
}

fn probe_timeout_attempt(name: &str) {
    use wefton_execution_ports::process::{
        LocalProbePort, LocalProbeRequest, LocalProbeStatus, ProbeLaunch,
    };
    use wefton_process::runtime_probe::LocalExecutableProbe;
    let fixture = Fixture::new(name);
    let dir = fixture.path();
    let request = LocalProbeRequest {
        name: "fixture".into(),
        version_args: vec![],
        help_args: vec![],
        documented_flags: vec![],
        env: Default::default(),
        timeout: WORK_TIMEOUT,
        cleanup_timeout: CLEANUP_TIMEOUT,
        launch: Some(ProbeLaunch {
            command: "/bin/sh".into(),
            args: vec!["-c".into(), script(dir)],
        }),
    };
    let result = LocalExecutableProbe
        .probe_local_executable(&request)
        .unwrap();
    assert_eq!(result.status, LocalProbeStatus::ProbeTimeout);
    assert_dead(read_pid(&dir.join("root")));
    assert_dead(read_pid(&dir.join("grandchild")));
}

#[test]
fn git_timeout_kills_grandchild() {
    fake_git_timeout("git", "wait");
}

#[test]
fn git_timeout_kills_grandchild_after_root_exit() {
    fake_git_timeout("git-root-exited", "exit 0");
}

fn fake_git_timeout(name: &str, tail: &str) {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use wefton_foundation::core_error::JsonValue;
    let fixture = Fixture::new(name);
    // Reproduce TMPDIR inside a checkout. Stop discovery at the parent so
    // the fake git runs in our PID namespace. A repository sandbox tears
    // down the sleeper on root exit and closes its pipes before the deadline.
    std::fs::create_dir(fixture.path().join(".git")).unwrap();
    let dir = fixture.path().join("work");
    let bin = dir.join("bin");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&bin)
        .unwrap();
    let fake = bin.join("git");
    std::fs::write(
        &fake,
        format!("#!/bin/sh\necho $$ > root\n( exec sleep 3600 ) & echo $! > grandchild\n{tail}\n"),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let env: wefton_contracts::child_env::ChildEnvironment = [
        (
            "PATH".to_string(),
            format!("{}:/usr/bin:/bin", bin.display()),
        ),
        ("HOME".to_string(), dir.to_string_lossy().into_owned()),
        (
            "GIT_CEILING_DIRECTORIES".into(),
            fixture.path().to_string_lossy().into_owned(),
        ),
    ]
    .into_iter()
    .collect();
    let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
    let started = Instant::now();
    let result = wefton_process::worktree_git::run_git_output_with_timeout(
        &dir,
        &["--version".to_string()],
        &env,
        None,
        WORK_TIMEOUT,
        &fresh,
    );
    let error = result.expect_err("hanging git must time out");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("deadline".into())),
        "{error:?}"
    );
    assert!(started.elapsed() >= WORK_TIMEOUT, "git returned too early");
    assert_dead(read_pid(&dir.join("root")));
    assert_dead(read_pid(&dir.join("grandchild")));
}

#[test]
fn guard_drop_kills_grandchild() {
    guard_drop_attempt("guard");
}

fn guard_drop_attempt(name: &str) {
    let fixture = Fixture::new(name);
    let dir = fixture.path();
    let mut cmd = std::process::Command::new("/bin/sh");
    cmd.args(["-c", &script(dir)]);
    cmd.current_dir(dir);
    let guard = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
    wait_ready(dir);
    let root = guard.id();
    drop(guard);
    assert_dead(root);
    assert_dead(read_pid(&dir.join("grandchild")));
}

#[test]
fn seeded_interleaved_timeout_cancel_drop_kills_grandchildren() {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for round in 0..7 {
        let name = format!("seeded-{round}");
        match next() % 4 {
            0 => probe_timeout_attempt(&name),
            1 => fake_git_timeout(&name, "wait"),
            2 => guard_drop_attempt(&name),
            _ => tree_timeout_close(&name),
        }
    }
}

#[test]
fn fixture_temp_removed_when_attempt_panics() {
    use std::cell::RefCell;
    let observed = RefCell::new(None);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let fixture = Fixture::new("panic");
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args(["-c", &script(fixture.path())]);
        cmd.current_dir(fixture.path());
        let guard = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
        let root = read_pid(&fixture.path().join("root"));
        assert_eq!(root, guard.id());
        let grandchild = read_pid(&fixture.path().join("grandchild"));
        observed
            .borrow_mut()
            .replace((fixture.path().to_path_buf(), root, grandchild));
        panic!("injected procleak attempt failure");
    }));
    assert!(result.is_err(), "injected panic must unwind");
    let (dir, root, grandchild) = observed
        .borrow_mut()
        .take()
        .expect("fixture ran before panic");
    assert!(!dir.exists(), "panicking attempt left {}", dir.display());
    assert_dead(root);
    assert_dead(grandchild);
}

#[test]
fn zzz_procleak_zero_children() {
    wefton_process::test_guard::assert_no_leftover_children();
}

// The helper exits at once but leaves a live grandchild in its group: every
// drop path must still kill and reap both identities.
fn exiting_script(dir: &Path) -> String {
    format!(
        "echo $$ > '{}'; ( exec sleep 3600 ) & echo $! > '{}'",
        dir.join("root").display(),
        dir.join("grandchild").display()
    )
}

/// D38: a successful wait of the helper, then drop — the reaped root must not
/// strand its orphaned grandchild.
#[test]
fn crprocess_10_close_wait_drop() {
    let fixture = Fixture::new("close-wait-drop");
    let dir = fixture.path();
    let mut cmd = std::process::Command::new("/bin/sh");
    cmd.args(["-c", &exiting_script(dir)]);
    cmd.current_dir(dir);
    let mut guard = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
    wait_files(dir);
    guard.wait().unwrap();
    drop(guard);
    assert_dead(read_pid(&dir.join("root")));
    assert_dead(read_pid(&dir.join("grandchild")));
}

/// D38 control: external SIGKILL without wait, then drop — the group kill
/// must still reach the grandchild and the root must be reaped.
#[test]
fn crprocess_10_close_kill_drop() {
    use rustix::process::{Signal, kill_process};
    let fixture = Fixture::new("close-kill-drop");
    let dir = fixture.path();
    let mut cmd = std::process::Command::new("/bin/sh");
    cmd.args(["-c", &script(dir)]);
    cmd.current_dir(dir);
    let guard = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
    wait_ready(dir);
    let root = read_pid(&dir.join("root"));
    let raw = rustix::process::Pid::from_raw(root as i32).unwrap();
    kill_process(raw, Signal::KILL).unwrap();
    drop(guard);
    assert_dead(root);
    assert_dead(read_pid(&dir.join("grandchild")));
}

/// D38: externally signalled root waited on before drop — waiting must not
/// excuse the orphaned grandchild either.
#[test]
fn crprocess_10_close_signal_wait_drop() {
    use rustix::process::{Signal, kill_process};
    let fixture = Fixture::new("close-signal-wait-drop");
    let dir = fixture.path();
    let mut cmd = std::process::Command::new("/bin/sh");
    cmd.args(["-c", &script(dir)]);
    cmd.current_dir(dir);
    let mut guard = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
    wait_ready(dir);
    let root = read_pid(&dir.join("root"));
    let raw = rustix::process::Pid::from_raw(root as i32).unwrap();
    kill_process(raw, Signal::KILL).unwrap();
    guard.wait().unwrap();
    drop(guard);
    assert_dead(root);
    assert_dead(read_pid(&dir.join("grandchild")));
}

/// D38 control: an owned supervisor tree whose root was killed closes
/// cleanly — the registry retires, the leader is reaped and the verified
/// death stands.
#[test]
fn crprocess_10_close_supervisor_killed() {
    use rustix::process::{Signal, kill_process};
    {
        use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
        use wefton_contracts::platform_tree_records::{
            TreeCloseMode, TreeCloseRequest, TreeCloseStatus,
        };
        use wefton_execution_ports::process::{
            ProcessPort, ProcessSpawnRequest, SpawnControls, SpawnOutcome,
        };
        use wefton_process::tree_supervision::native_tree_supervisor;
        let fixture = Fixture::new("close-supervisor-killed");
        let dir = fixture.path();
        let process = native_tree_supervisor(false);
        let request = ProcessSpawnRequest {
            command: "/bin/sh".into(),
            argv: vec!["-c".into(), exiting_script(dir)],
            cwd: dir.to_path_buf(),
            environment: Default::default(),
            controls: SpawnControls::none(),
            deadline: PlatformDeadline {
                operation_id: "procleak-close".into(),
                phase: "spawn".into(),
                remaining_ms: 30_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        };
        let handle = match process.spawn_owned(&request) {
            SpawnOutcome::Started(handle) => handle,
            _ => panic!("spawn did not start"),
        };
        let tree = handle.tree.clone();
        drop(handle);
        wait_files(dir);
        let root = read_pid(&dir.join("root"));
        let raw = rustix::process::Pid::from_raw(root as i32).unwrap();
        kill_process(raw, Signal::KILL).unwrap();
        let close = TreeCloseRequest {
            interface_revision: tree.interface_revision.clone(),
            schema_version: tree.schema_version,
            request_id: tree.request_id.clone(),
            scope: tree.scope.clone(),
            reason_code: "procleak".into(),
            tree: tree.clone(),
            mode: TreeCloseMode::Cancel,
            reason: "procleak".into(),
            deadline: PlatformDeadline {
                remaining_ms: 30_000,
                ..request.deadline.clone()
            },
            cancel_ref: String::new(),
        };
        let result = process.close_tree(&close).unwrap();
        assert_eq!(result.status, TreeCloseStatus::VerifiedDead);
        assert_dead(root);
        assert_dead(read_pid(&dir.join("grandchild")));
    }
}
