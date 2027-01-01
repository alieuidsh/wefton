#![cfg(target_os = "linux")]
use std::path::PathBuf;
use std::time::{Duration, Instant};
use wefton_process::bounded::{
    BoundedCleanup, BoundedSpec, BoundedStdin, run_bounded, spawn_bounded,
};

fn assert_dead(pid: u32) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while std::path::Path::new(&format!("/proc/{pid}")).exists() {
        assert!(Instant::now() < deadline, "pid {pid} survived");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn read_pid(path: &std::path::Path) -> u32 {
    std::fs::read_to_string(path)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

fn fixture_dir(name: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("wefton-bounded-{name}-"))
        .tempdir()
        .unwrap()
}

#[test]
fn bounded_fixture_is_removed_if_a_check_panics() {
    let mut marker = PathBuf::new();
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let fixture = fixture_dir("failed-check");
        let dir: &std::path::Path = fixture.as_ref();
        marker = dir.join("root");
        std::fs::write(&marker, b"fixture").unwrap();
        panic!("injected failure after the child has finished");
    }));
    assert!(panic.is_err());
    let path = marker.parent().unwrap();
    let remained = path.try_exists().unwrap();
    if remained {
        std::fs::remove_dir_all(path).unwrap();
    }
    assert!(!remained, "fixture survived a failed check");
}

fn spec(dir: &std::path::Path, body: &str, timeout_ms: u64) -> BoundedSpec {
    BoundedSpec {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), body.into()],
        env: [("PATH".to_string(), "/usr/bin:/bin".to_string())]
            .into_iter()
            .collect(),
        cwd: dir.to_path_buf(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_millis(timeout_ms),
        cleanup: Duration::from_secs(1),
        appcontainer_sid: None,
        max_output: 1 << 20,
        stdout_cap: 1 << 20,
        stderr_cap: 1 << 20,
    }
}

fn wait_started(dir: &std::path::Path) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !dir.join("grandchild").exists() {
        assert!(Instant::now() < deadline, "grandchild never started");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn success_with_lingering_descendant_kills_it() {
    let fixture = fixture_dir("lingering");
    let dir = fixture.path();
    let body = format!(
        "sleep 3600 </dev/null >/dev/null 2>&1 & echo $! > '{}'; echo $$ > '{}'; printf hello",
        dir.join("grandchild").display(),
        dir.join("root").display()
    );
    let outcome = run_bounded(spec(dir, &body, 5000));
    assert_eq!(outcome.exit_code(), Some(0));
    assert_eq!(outcome.stdout, b"hello");
    assert!(!outcome.timed_out);
    assert_eq!(outcome.cleanup, BoundedCleanup::VerifiedDead);
    assert_dead(read_pid(&dir.join("root")));
    assert_dead(read_pid(&dir.join("grandchild")));
}

#[test]
fn timeout_kills_root_and_grandchild() {
    let fixture = fixture_dir("timeout");
    let dir = fixture.path();
    let body = format!(
        "sleep 3600 & echo $! > '{}'; echo $$ > '{}'; wait",
        dir.join("grandchild").display(),
        dir.join("root").display()
    );
    let outcome = run_bounded(spec(dir, &body, 200));
    assert!(outcome.timed_out);
    assert_eq!(outcome.cleanup, BoundedCleanup::VerifiedDead);
    assert_dead(read_pid(&dir.join("root")));
    assert_dead(read_pid(&dir.join("grandchild")));
}

#[test]
fn pipe_held_by_grandchild_after_root_exit() {
    let fixture = fixture_dir("pipeheld");
    let dir = fixture.path();
    let body = format!(
        "sleep 3600 & echo $! > '{}'; echo $$ > '{}'; printf partial; exit 0",
        dir.join("grandchild").display(),
        dir.join("root").display()
    );
    let outcome = run_bounded(spec(dir, &body, 300));
    assert!(outcome.timed_out);
    assert_eq!(outcome.cleanup, BoundedCleanup::VerifiedDead);
    assert_dead(read_pid(&dir.join("root")));
    assert_dead(read_pid(&dir.join("grandchild")));
}

#[test]
fn spawn_error_and_closed_stdout() {
    let fixture = fixture_dir("spawnerror");
    let dir = fixture.path();
    let mut missing = spec(dir, "exit 0", 1000);
    missing.program = "/nonexistent-wefton-bounded".into();
    missing.args = Vec::new();
    let outcome = run_bounded(missing);
    assert_eq!(outcome.spawn_error.as_deref(), Some("ENOENT"));
    assert_eq!(outcome.cleanup, BoundedCleanup::VerifiedDead);
    assert_eq!(outcome.exit_code(), None);
    let outcome = run_bounded(spec(dir, "exec 1>&-; exit 0", 5000));
    assert_eq!(outcome.exit_code(), Some(0));
    assert!(outcome.stdout.is_empty());
    assert_eq!(outcome.cleanup, BoundedCleanup::VerifiedDead);
}

#[test]
fn drop_mid_run_kills_tree() {
    let fixture = fixture_dir("drop");
    let dir = fixture.path();
    let body = format!(
        "sleep 3600 & echo $! > '{}'; echo $$ > '{}'; wait",
        dir.join("grandchild").display(),
        dir.join("root").display()
    );
    let child = spawn_bounded(spec(dir, &body, 60_000)).unwrap();
    wait_started(dir);
    drop(child);
    assert_dead(read_pid(&dir.join("root")));
    assert_dead(read_pid(&dir.join("grandchild")));
}

#[test]
fn panic_mid_run_kills_tree() {
    let fixture = fixture_dir("panic");
    let dir = fixture.path();
    let body = format!(
        "sleep 3600 & echo $! > '{}'; echo $$ > '{}'; wait",
        dir.join("grandchild").display(),
        dir.join("root").display()
    );
    let thread_dir = dir.to_path_buf();
    let thread = std::thread::spawn(move || {
        let _child = spawn_bounded(spec(&thread_dir, &body, 60_000)).unwrap();
        wait_started(&thread_dir);
        panic!("mid-run panic");
    });
    assert!(thread.join().is_err());
    assert_dead(read_pid(&dir.join("root")));
    assert_dead(read_pid(&dir.join("grandchild")));
}

fn alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

#[test]
fn crprocess_05_late_drop() {
    // A waiting root with a sleeping grandchild in the original group. The
    // child is held past both deadlines, then dropped with zero cleanup
    // budget left: the group must still be cancelled and the root reaped.
    let fixture = fixture_dir("late-drop");
    let dir = fixture.path();
    let body = format!(
        "echo $$ > '{}'; sleep 3600 & echo $! > '{}'; wait",
        dir.join("root").display(),
        dir.join("grandchild").display()
    );
    let mut late = spec(dir, &body, 300);
    late.cleanup = Duration::ZERO;
    let child = spawn_bounded(late).unwrap();
    wait_started(dir);
    let root = read_pid(&dir.join("root"));
    let grandchild = read_pid(&dir.join("grandchild"));
    assert!(alive(root) && alive(grandchild), "fixture must be running");
    std::thread::sleep(Duration::from_millis(600));
    drop(child);
    assert_dead(root);
    assert_dead(grandchild);
}

#[test]
fn crprocess_05_late_drop_timeout_zero_cleanup() {
    // The wait budget is already exhausted when cleanup starts and no
    // cleanup time remains: the group must still be cancelled, not left
    // behind as unconfirmed.
    let fixture = fixture_dir("late-timeout");
    let dir = fixture.path();
    let body = format!(
        "echo $$ > '{}'; sleep 3600 & echo $! > '{}'; wait",
        dir.join("root").display(),
        dir.join("grandchild").display()
    );
    let mut timed = spec(dir, &body, 300);
    timed.cleanup = Duration::ZERO;
    let outcome = run_bounded(timed);
    assert!(outcome.timed_out, "work must time out");
    assert_eq!(
        outcome.cleanup,
        BoundedCleanup::VerifiedDead,
        "exhausted budgets must still cancel the group"
    );
    assert_dead(read_pid(&dir.join("root")));
    assert_dead(read_pid(&dir.join("grandchild")));
}

#[test]
fn crprocess_05_late_drop_unwind_zero_cleanup() {
    // Unwinding past both deadlines drops the child with nothing left: the
    // group must still be cancelled and the root reaped.
    let fixture = fixture_dir("late-unwind");
    let dir = fixture.path();
    let body = format!(
        "echo $$ > '{}'; sleep 3600 & echo $! > '{}'; wait",
        dir.join("root").display(),
        dir.join("grandchild").display()
    );
    let mut unwound = spec(dir, &body, 300);
    unwound.cleanup = Duration::ZERO;
    let thread_dir = dir.to_path_buf();
    let thread = std::thread::spawn(move || {
        let _child = spawn_bounded(unwound).unwrap();
        wait_started(&thread_dir);
        std::thread::sleep(Duration::from_millis(600));
        panic!("late unwind");
    });
    assert!(thread.join().is_err());
    assert_dead(read_pid(&dir.join("root")));
    assert_dead(read_pid(&dir.join("grandchild")));
}

struct EscapedHelper {
    pid: u32,
    pgid: u32,
}

fn parse_ready(stdout: &[u8]) -> EscapedHelper {
    let text = String::from_utf8_lossy(stdout);
    for line in text.lines() {
        let rest = match line.strip_prefix("READY pid=") {
            Some(rest) => rest,
            None => continue,
        };
        let mut parts = rest.split_whitespace();
        let pid: u32 = parts.next().unwrap().parse().unwrap();
        let pgid: u32 = parts
            .next()
            .unwrap()
            .strip_prefix("pgid=")
            .unwrap()
            .parse()
            .unwrap();
        return EscapedHelper { pid, pgid };
    }
    panic!("helper never reported its identity: {text:?}");
}

struct HelperGuard {
    pids: Vec<u32>,
}

impl Drop for HelperGuard {
    fn drop(&mut self) {
        for pid in &self.pids {
            if let Some(raw) = i32::try_from(*pid)
                .ok()
                .and_then(rustix::process::Pid::from_raw)
            {
                let _ = rustix::process::kill_process(raw, rustix::process::Signal::KILL);
            }
        }
        let deadline = Instant::now() + Duration::from_secs(60);
        for pid in &self.pids {
            while std::path::Path::new(&format!("/proc/{pid}")).exists()
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

fn escaping_fixture(dir: &std::path::Path, mode: &str) -> BoundedSpec {
    // inner: the middle shell backgrounds a setsid leader (a true grandchild
    // of the bounded root) that reports its new process group and touches the
    // ready file, then waits so the parent chain stays intact for
    // verification.
    let _ = std::fs::remove_file(dir.join("ready-seen"));
    let inner = dir.join("inner.sh");
    std::fs::write(
        &inner,
        concat!(
            // The leader inherits the capture pipe, reports through it, then
            // lets go so readers can see EOF while it keeps sleeping.
            "setsid sh -c 'stat=$(cat /proc/$$/stat); rest=${stat##*)}; set -- $rest; ",
            "echo \"READY pid=$$ pgid=$4\"; touch \"$READY_SEEN\"; ",
            "exec sleep 60 </dev/null >/dev/null 2>&1' &\n",
            // The middle shell keeps no pipe either, but stays alive waiting
            // so the parent chain remains intact for verification.
            "exec </dev/null >/dev/null 2>&1\n",
            "wait\n",
        ),
    )
    .unwrap();
    // outer: case `exit` leaves as soon as the helper is born (the wait
    // below makes that ordering deterministic); case `linger` keeps a
    // long-lived root so the wait times out first.
    let outer = dir.join(format!("outer-{mode}.sh"));
    let seen = dir.join("ready-seen");
    if mode == "exit" {
        std::fs::write(
            &outer,
            format!(
                "echo $$ > '{}'; sh \"{}\" & while [ ! -e \"{}\" ]; do sleep 0.02; done\n",
                dir.join("root").display(),
                inner.display(),
                seen.display()
            ),
        )
        .unwrap();
    } else {
        std::fs::write(
            &outer,
            format!(
                "echo $$ > '{}'; sh \"{}\" & sleep 30\n",
                dir.join("root").display(),
                inner.display()
            ),
        )
        .unwrap();
    }
    let env = [
        ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        (
            "READY_SEEN".to_string(),
            seen.to_string_lossy().into_owned(),
        ),
    ]
    .into_iter()
    .collect();
    BoundedSpec {
        program: "/bin/sh".into(),
        args: vec![outer.to_string_lossy().into_owned()],
        env,
        cwd: dir.to_path_buf(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_millis(if mode == "exit" { 10_000 } else { 500 }),
        cleanup: Duration::from_secs(5),
        appcontainer_sid: None,
        max_output: 1 << 20,
        stdout_cap: 1 << 20,
        stderr_cap: 1 << 20,
    }
}

#[test]
fn crprocess_05_changed_pgid() {
    for mode in ["exit", "linger"] {
        let fixture = fixture_dir(&format!("changed-pgid-{mode}"));
        let dir = fixture.path();
        let spec = escaping_fixture(dir, mode);
        // Unrelated control process in the test's own group: never touched.
        let mut control = std::process::Command::new("/bin/sleep")
            .arg("60")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let control_pid = control.id();
        let outcome = run_bounded(spec);
        if mode == "linger" {
            assert!(outcome.timed_out, "lingering root must time out");
        } else {
            assert!(!outcome.timed_out, "exited root must not time out");
        }
        let helper = parse_ready(&outcome.stdout);
        let mut guard = HelperGuard {
            pids: vec![helper.pid, control_pid],
        };
        // The helper really left the original group into its own: setsid
        // makes it a group leader, and its group differs from the root's
        // (the bounded group id always equals the root pid).
        let root = read_pid(&dir.join("root"));
        assert_eq!(
            helper.pgid, helper.pid,
            "setsid must place the helper in its own group"
        );
        assert_ne!(
            helper.pgid, root,
            "helper group must differ from the root group"
        );
        // Cleanup is available, so no verified death may leave it alive.
        if outcome.cleanup == BoundedCleanup::VerifiedDead {
            assert!(
                !alive(helper.pid),
                "verified death must not leave the escaped helper alive"
            );
        }
        assert_eq!(
            outcome.cleanup,
            BoundedCleanup::VerifiedDead,
            "escaped descendants must be cleaned up, not merely reported"
        );
        assert_dead(helper.pid);
        assert!(
            control.try_wait().unwrap().is_none(),
            "unrelated control process must survive"
        );
        guard.pids.retain(|_| false);
        let _ = control.kill();
        let _ = control.wait();
    }
}

#[test]
fn expired_work_budget_does_not_start_a_child() {
    let fixture = fixture_dir("expired");
    let dir = fixture.path();
    let outcome = run_bounded(spec(dir, "touch started", 0));
    assert!(outcome.timed_out);
    assert!(outcome.spawn_error.is_none());
    assert_eq!(outcome.cleanup, BoundedCleanup::VerifiedDead);
    assert!(!dir.join("started").exists());
}

#[test]
fn stdin_bytes_reach_child() {
    let fixture = fixture_dir("stdin");
    let dir = fixture.path();
    let mut input = spec(dir, "cat", 5000);
    input.stdin = BoundedStdin::Bytes(b"bounded-input".to_vec());
    let outcome = run_bounded(input);
    assert_eq!(outcome.exit_code(), Some(0));
    assert_eq!(outcome.stdout, b"bounded-input");
}

use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseMode, TreeCloseRequest, TreeCloseResult, TreeLivenessRequest,
    TreeLivenessResult,
};
use wefton_execution_ports::process::{
    ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest, SpawnControls,
};
use wefton_foundation::core_error::WeftonError;
use wefton_process::bounded::{PortResult, run_port_bounded};
use wefton_process::tree_supervision::{NativeTreeSupervisor, native_tree_supervisor};

fn port_request(dir: &std::path::Path, body: &str, remaining_ms: u64) -> ProcessSpawnRequest {
    ProcessSpawnRequest {
        command: "/bin/sh".into(),
        argv: vec!["-c".into(), body.into()],
        cwd: dir.to_path_buf(),
        environment: [("PATH".to_string(), "/usr/bin:/bin".to_string())]
            .into_iter()
            .collect(),
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "port-matrix".into(),
            phase: "test".into(),
            remaining_ms,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    }
}

struct DelegatePort {
    inner: NativeTreeSupervisor,
    closed: std::sync::Arc<AtomicBool>,
    panic_on_wait: bool,
    panic_on_stdin_drop: bool,
    close_calls: std::sync::Mutex<Vec<(TreeCloseMode, u64)>>,
    fail_stdout: bool,
    block_stdout: bool,
    unsupported_wait: bool,
    holds: std::sync::Arc<std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>>,
}

struct BlockedReader {
    release: std::sync::mpsc::Receiver<()>,
}
impl std::io::Read for BlockedReader {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        let _ = self.release.recv();
        Ok(0)
    }
}

struct PanicOnDrop;

impl std::io::Write for PanicOnDrop {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for PanicOnDrop {
    fn drop(&mut self) {
        panic!("injected stdin drop panic");
    }
}

struct FailRead;
impl std::io::Read for FailRead {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("injected read failure"))
    }
}

impl ProcessPort for DelegatePort {
    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        if self.panic_on_wait {
            panic!("injected wait panic");
        }
        if self.unsupported_wait {
            return Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Unsupported,
                message: "injected unsupported wait".into(),
                details: Default::default(),
            });
        }
        self.inner.wait_exit(_tree, _deadline)
    }
    fn spawn_detached(
        &self,
        request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        self.inner.spawn_detached(request)
    }
    fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.inner.spawn(request)
    }
    fn spawn_owned(
        &self,
        request: &ProcessSpawnRequest,
    ) -> wefton_execution_ports::process::SpawnOutcome {
        let mut outcome = self.inner.spawn_owned(request);
        if let wefton_execution_ports::process::SpawnOutcome::Started(handle) = &mut outcome {
            if self.panic_on_wait || self.panic_on_stdin_drop {
                wait_started(&request.cwd);
            }
            if self.panic_on_stdin_drop {
                handle.stdin = Box::new(PanicOnDrop);
            }
        }
        if self.fail_stdout
            && let wefton_execution_ports::process::SpawnOutcome::Started(handle) = &mut outcome
        {
            handle.stdout = Box::new(FailRead);
        }
        if self.block_stdout
            && let wefton_execution_ports::process::SpawnOutcome::Started(handle) = &mut outcome
        {
            let (hold, release) = std::sync::mpsc::channel::<()>();
            *self.holds.lock().unwrap() = Some(hold);
            handle.stdout = Box::new(BlockedReader { release });
        }
        outcome
    }
    fn check_fresh_identity(
        &self,
        request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        self.inner.check_fresh_identity(request)
    }
    fn sample_activity(
        &self,
        tree: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        self.inner.sample_activity(tree)
    }
    fn close_tree(&self, request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        self.closed.store(true, AtomicOrdering::SeqCst);
        self.close_calls
            .lock()
            .unwrap()
            .push((request.mode.clone(), request.deadline.remaining_ms));
        self.inner.close_tree(request)
    }
}

fn delegate_port(panic_on_wait: bool, fail_stdout: bool) -> DelegatePort {
    DelegatePort {
        inner: native_tree_supervisor(false),
        closed: std::sync::Arc::new(AtomicBool::new(false)),
        panic_on_wait,
        panic_on_stdin_drop: false,
        close_calls: std::sync::Mutex::new(Vec::new()),
        fail_stdout,
        block_stdout: false,
        unsupported_wait: false,
        holds: std::sync::Arc::new(std::sync::Mutex::new(None)),
    }
}

#[test]
fn port_wait_panic_closes_tree_on_unwind() {
    assert_port_panic_closes_tree(delegate_port(true, false), "portpanic");
}

#[test]
fn port_panic_before_readers_closes_tree() {
    let mut port = delegate_port(false, false);
    port.panic_on_stdin_drop = true;
    assert_port_panic_closes_tree(port, "portinitpanic");
}

fn assert_port_panic_closes_tree(port: DelegatePort, name: &str) {
    let fixture = fixture_dir(name);
    let dir = fixture.path();
    let body = "sleep 30 & echo $$ > root; echo $! > pending; mv pending grandchild; wait";
    let closed = port.closed.clone();
    let request = port_request(dir, body, 60_000);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_port_bounded(&port, &request)
    }));
    assert!(result.is_err(), "injected wait panic must unwind");
    assert!(
        closed.load(AtomicOrdering::SeqCst),
        "drop guard must close the tree"
    );
    let calls = port.close_calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, TreeCloseMode::Cancel);
    assert!(
        (1..=1000).contains(&calls[0].1),
        "cleanup grant: {:?}",
        calls[0]
    );
    assert_dead(read_pid(&dir.join("root")));
    assert_dead(read_pid(&dir.join("grandchild")));
}

#[test]
fn port_read_error_is_surfaced() {
    let fixture = fixture_dir("portreaderror");
    let dir = fixture.path();
    let port = delegate_port(false, true);
    let request = port_request(dir, "printf hello; exit 0", 5000);
    let outcome = match run_port_bounded(&port, &request) {
        PortResult::Completed(outcome) => outcome,
        _ => panic!("read error fixture must complete"),
    };
    assert!(outcome.output_error);
    assert_eq!(
        outcome.cleanup,
        BoundedCleanup::Unconfirmed("output_unconfirmed".into())
    );
}

#[test]
fn port_success_collects_output() {
    let fixture = fixture_dir("portsuccess");
    let dir = fixture.path();
    let port = delegate_port(false, false);
    let request = port_request(dir, "printf hello; exit 0", 5000);
    let outcome = match run_port_bounded(&port, &request) {
        PortResult::Completed(outcome) => outcome,
        _ => panic!("success fixture must complete"),
    };
    assert_eq!(outcome.exit_code, Some(0));
    assert_eq!(outcome.stdout, b"hello");
    let calls = port.close_calls.lock().unwrap();
    assert_eq!(calls[0].0, TreeCloseMode::Drain);
    assert!(
        calls[0].1 <= request.deadline.remaining_ms,
        "Drain grant: {:?}",
        calls[0]
    );
    assert!(!outcome.output_error);
    assert_eq!(outcome.cleanup, BoundedCleanup::VerifiedDead);
}

#[test]
fn panic_before_wait_kills_tree() {
    let fixture = fixture_dir("panicbeforewait");
    let dir = fixture.path();
    let body = format!(
        "sleep 3600 & echo $! > '{}'; echo $$ > '{}'; wait",
        dir.join("grandchild").display(),
        dir.join("root").display()
    );
    let thread_dir = dir.to_path_buf();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _child = spawn_bounded(spec(&thread_dir, &body, 60_000)).unwrap();
        wait_started(&thread_dir);
        panic!("injected panic before wait");
    }));
    assert!(result.is_err(), "injected panic must unwind");
    assert_dead(read_pid(&dir.join("root")));
    assert_dead(read_pid(&dir.join("grandchild")));
}

#[test]
fn port_blocked_output_is_timed_out_not_success() {
    let fixture = fixture_dir("portblocked");
    let dir = fixture.path();
    let mut port = delegate_port(false, false);
    port.block_stdout = true;
    port.unsupported_wait = true;
    let request = port_request(dir, "printf hello; exit 0", 1000);
    let outcome = match run_port_bounded(&port, &request) {
        PortResult::Completed(outcome) => outcome,
        _ => panic!("blocked fixture must complete"),
    };
    assert!(outcome.timed_out);
    assert!(!outcome.output_error);
    assert_eq!(outcome.cleanup, BoundedCleanup::VerifiedDead);
    assert!(outcome.stdout.is_empty());
    let calls = port.close_calls.lock().unwrap();
    assert_eq!(calls[0].0, TreeCloseMode::Drain);
    assert!(calls[0].1 > 0, "Drain must run before waiting on the pipe");
    let _ = port.holds.lock().unwrap().take();
}

#[test]
fn port_caps_both_streams_without_blocking_child() {
    let fixture = fixture_dir("portcaps");
    let dir = fixture.path();
    let port = delegate_port(false, false);
    let request = port_request(
        dir,
        "head -c 16777217 /dev/zero && head -c 16777217 /dev/zero >&2",
        5000,
    );
    let PortResult::Completed(outcome) = run_port_bounded(&port, &request) else {
        panic!("large-output fixture must complete");
    };
    assert_eq!(outcome.exit_code, Some(0));
    assert_eq!(outcome.cleanup, BoundedCleanup::VerifiedDead);
    assert!(!outcome.timed_out);
    assert!(!outcome.output_error);
    assert_eq!(outcome.stdout.len(), 16 << 20);
    assert_eq!(outcome.stderr.len(), 16 << 20);
}

#[test]
fn port_wait_failure_is_not_success_from_close_exit_code() {
    let fixture = fixture_dir("portwaitfail");
    let dir = fixture.path();
    let mut port = delegate_port(false, false);
    port.unsupported_wait = true;
    let request = port_request(dir, "printf hello; exit 0", 5000);
    let outcome = match run_port_bounded(&port, &request) {
        PortResult::Completed(outcome) => outcome,
        _ => panic!("wait-failure fixture must complete"),
    };
    assert!(outcome.wait_failed);
    assert!(outcome.timed_out);
    assert_eq!(outcome.exit_code, None);
    assert_eq!(outcome.stdout, b"hello");
    assert_eq!(outcome.cleanup, BoundedCleanup::VerifiedDead);
}

#[test]
fn streamed_deadline_escalates_if_root_closes_pipes_but_stays_alive() {
    let fixture = fixture_dir("streamescalate");
    let dir = fixture.path();
    let request = port_request(
        dir,
        "echo $$ > root; exec 1>&- 2>&-; exec /bin/sleep 30",
        250,
    );
    let process = std::sync::Arc::new(native_tree_supervisor(false));
    let PortResult::Completed(outcome) =
        wefton_process::bounded::run_port_streamed(process, &request, &mut |_, _| {})
    else {
        panic!("streamed fixture must complete");
    };
    assert!(outcome.timed_out);
    assert_eq!(outcome.exit_code, None);
    assert_dead(read_pid(&dir.join("root")));
}
