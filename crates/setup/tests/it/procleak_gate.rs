use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::process::{
    ChildHandle, ProcessPort, ProcessSpawnRequest, SpawnControls, SpawnOutcome,
};
use wefton_setup::backend::{ProvisioningPlan, ProvisioningStep, execute_provisioning_plan};
use wefton_setup::front::{PackageContextStatus, detect_package_context};
use wefton_setup::install::request_elevation;

fn deadline(phase: &str, remaining_ms: u64) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: format!("setup-{phase}"),
        phase: phase.to_string(),
        remaining_ms,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}

// Every stub dir is owned by a drop guard (a panicking attempt still cleans up,
// so no fixed names are left under TMPDIR), and the stub writes both pid files
// before the grandchild execs, so only a fork (no binary load) sits between
// shell start and the writes.
struct StubFixture {
    _guard: tempfile::TempDir,
}

impl StubFixture {
    fn create(name: &str, file: &str, tail: &str) -> Self {
        let guard = tempfile::Builder::new()
            .prefix(&format!("wefton-setup-{name}-"))
            .tempdir()
            .unwrap();
        let dir = guard.path();
        let stub = dir.join(file);
        let script = format!(
            "#!/bin/sh\necho $$ > '{}'\n( exec sleep 3600 ) & echo $! > '{}'\necho ready > '{}'\n{tail}\n",
            dir.join("root").display(),
            dir.join("grandchild").display(),
            dir.join("ready").display()
        );
        std::fs::write(&stub, script).unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { _guard: guard }
    }

    fn path(&self) -> &Path {
        self._guard.path()
    }
}

fn pid_dead(pid: u32) -> bool {
    let stat = PathBuf::from(format!("/proc/{pid}/stat"));
    match std::fs::read_to_string(&stat) {
        Err(_) => !stat.try_exists().expect("process stat probe runs"),
        Ok(text) => match text.rsplit_once(')') {
            Some((_, rest)) => matches!(rest.split_whitespace().next(), Some("Z" | "X" | "x")),
            None => false,
        },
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

fn assert_both_dead(dir: &Path) {
    for name in ["root", "grandchild"] {
        let pid = read_pid(&dir.join(name));
        let deadline = Instant::now() + POLL_DEADLINE;
        while !pid_dead(pid) {
            assert!(Instant::now() < deadline, "{name} pid {pid} survived");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn request(dir: &Path, file: &str, phase: &str) -> ProcessSpawnRequest {
    ProcessSpawnRequest {
        controls: SpawnControls::none(),
        command: dir.join(file).to_string_lossy().into_owned(),
        argv: Vec::new(),
        cwd: dir.to_path_buf(),
        environment: Default::default(),
        deadline: deadline(phase, TIMEOUT_MS),
    }
}

const TIMEOUT_MS: u64 = 300;
const CLEANUP_MS: u64 = 30_000;
/// Launch grant forwarded to the inner supervisor: the native 10 s cap from
/// `process_group::deadline`, held outside the 300 ms work budget.
const NATIVE_SPAWN_CAP_MS: u64 = 10_000;
const READY_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_DEADLINE: Duration = Duration::from_secs(30);

// Flake fix: the bounded run starts its elapsed clock before spawn and
// derives both the wait deadline and the cleanup deadline from it, so under
// load the 300 ms timeout killed the tree before the stub shell had written
// its pid files. The stub now writes a `ready` file only after both pid
// files, and this wrapper waits (bounded) for that signal after the real
// spawn returns, before the production wait/close deadlines are applied:
// `wait_exit` and `close_tree` receive fresh TIMEOUT_MS/CLEANUP_MS budgets
// counted from ready. Spawning, waiting and killing are still performed by
// the real native supervisor, and the timeout still flows through the
// production timed-out -> Cancel path; only the startup synchronisation is
// held out of the timeout budget, so the grandchild provably exists before
// any kill can happen.
//
// Startup itself runs outside the 300 ms work budget: spawn and spawn_owned
// forward the native 10 s launch cap (the same bound the native supervisor
// enforces in `process_group::deadline`), while the original request keeps
// its work deadline for wait and close. A slow host therefore delays the
// timeout instead of refusing the launch.
struct ReadyGatedProcess<P = wefton_process::tree_supervision::NativeTreeSupervisor> {
    inner: P,
    dir: PathBuf,
}

impl ReadyGatedProcess {
    fn new(dir: PathBuf) -> Self {
        Self {
            inner: wefton_process::tree_supervision::native_tree_supervisor(false),
            dir,
        }
    }
}

impl<P: ProcessPort> ReadyGatedProcess<P> {
    fn startup_request(request: &ProcessSpawnRequest) -> ProcessSpawnRequest {
        // The launch grant is separate from the work budget and matches the
        // native supervisor cap, so a slow startup cannot consume the work
        // timeout before it starts.
        let mut forwarded = request.clone();
        forwarded.deadline.remaining_ms = NATIVE_SPAWN_CAP_MS;
        forwarded
    }

    fn ready(&self) -> bool {
        self.dir.join("ready").is_file()
            && ["root", "grandchild"].iter().all(|name| {
                std::fs::read_to_string(self.dir.join(name))
                    .is_ok_and(|text| text.trim().parse::<u32>().is_ok_and(|pid| pid > 0))
            })
    }

    fn wait_ready(&self) -> bool {
        let end = Instant::now() + READY_TIMEOUT;
        while !self.ready() {
            if Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    fn panic_if_not_ready(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) {
        if self.wait_ready() {
            return;
        }
        let close = wefton_contracts::platform_tree_records::TreeCloseRequest {
            interface_revision: tree.interface_revision.clone(),
            schema_version: tree.schema_version,
            request_id: tree.request_id.clone(),
            scope: tree.scope.clone(),
            reason_code: tree.reason_code.clone(),
            tree: tree.clone(),
            mode: wefton_contracts::platform_tree_records::TreeCloseMode::Cancel,
            reason: "procleak ready timeout".into(),
            deadline: deadline("procleak-cleanup", CLEANUP_MS),
            cancel_ref: String::new(),
        };
        let _ = self.inner.close_tree(&close);
        panic!(
            "stub in {} never wrote root/grandchild pid files and the ready file",
            self.dir.display()
        );
    }
}

impl<P: ProcessPort> ProcessPort for ReadyGatedProcess<P> {
    fn wait_exit(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        deadline: &PlatformDeadline,
    ) -> Result<
        Option<wefton_execution_ports::process::ChildExit>,
        wefton_foundation::core_error::WeftonError,
    > {
        let mut fresh = deadline.clone();
        fresh.remaining_ms = TIMEOUT_MS;
        self.inner.wait_exit(tree, &fresh)
    }

    fn spawn_detached(
        &self,
        request: &ProcessSpawnRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.spawn_detached(request)
    }

    fn spawn(
        &self,
        request: &ProcessSpawnRequest,
    ) -> Result<ChildHandle, wefton_foundation::core_error::WeftonError> {
        let handle = self.inner.spawn(&Self::startup_request(request))?;
        self.panic_if_not_ready(&handle.tree);
        Ok(handle)
    }

    fn spawn_owned(&self, request: &ProcessSpawnRequest) -> SpawnOutcome {
        match self.inner.spawn_owned(&Self::startup_request(request)) {
            SpawnOutcome::Started(handle) => {
                self.panic_if_not_ready(&handle.tree);
                SpawnOutcome::Started(handle)
            }
            other => other,
        }
    }

    fn reconcile_uncertain(
        &self,
        token: &wefton_execution_ports::process::SpawnReconcileToken,
    ) -> Result<
        wefton_execution_ports::process::Reconciled,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.reconcile_uncertain(token)
    }

    fn spawn_owned_scoped(
        &self,
        request: &ProcessSpawnRequest,
        work: &wefton_contracts::platform_tree_records::WorkIdentity,
        work_ref: &str,
    ) -> SpawnOutcome {
        self.inner.spawn_owned_scoped(request, work, work_ref)
    }

    fn check_fresh_identity(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeLivenessResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.check_fresh_identity(request)
    }

    fn sample_activity(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<
        wefton_contracts::activity_event::ProcessActivitySample,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.sample_activity(tree)
    }

    fn stop_for_stream_drain(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        self.inner.stop_for_stream_drain(request)
    }

    fn close_tree(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        let mut fresh = request.clone();
        fresh.deadline.remaining_ms = CLEANUP_MS;
        self.inner.close_tree(&fresh)
    }

    fn probe_owner_process(
        &self,
        pid: u32,
        start_identity: &str,
        deadline: &PlatformDeadline,
    ) -> Result<
        wefton_execution_ports::owner_process::OwnerProcessStatus,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner
            .probe_owner_process(pid, start_identity, deadline)
    }

    fn signal_process(
        &self,
        target: &wefton_execution_ports::process::SignalTarget,
        force: bool,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        self.inner.signal_process(target, force)
    }

    fn process_zombie(&self, pid: u32) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        self.inner.process_zombie(pid)
    }

    fn signal_tree(
        &self,
        target: &wefton_execution_ports::process::SignalTarget,
        force: bool,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        self.inner.signal_tree(target, force)
    }

    fn tree_members(
        &self,
        pid: u32,
    ) -> Result<Vec<u32>, wefton_foundation::core_error::WeftonError> {
        self.inner.tree_members(pid)
    }

    fn with_launch_cancellation(
        &self,
        reference: &str,
        cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Option<std::sync::Arc<dyn ProcessPort>> {
        self.inner.with_launch_cancellation(reference, cancelled)
    }

    fn cancellation_requested(
        &self,
        cancel_ref: &str,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        self.inner.cancellation_requested(cancel_ref)
    }
}

#[test]
fn provision_step_timeout_kills_grandchild() {
    let fixture = StubFixture::create("step", "stub", "wait");
    let dir = fixture.path();
    let process = ReadyGatedProcess::new(dir.to_path_buf());
    let plan = ProvisioningPlan {
        backend_id: "procleak".into(),
        steps: vec![ProvisioningStep {
            label: "stub".into(),
            spawn: Some(request(dir, "stub", "procleak-step")),
        }],
        refusals: Vec::new(),
    };
    let error = execute_provisioning_plan(&plan, &process, &mut |_| {})
        .expect_err("timed-out step must fail");
    assert!(error.message.contains("timed out"), "{error:?}");
    assert_both_dead(dir);
}

#[test]
fn elevation_timeout_kills_grandchild() {
    let fixture = StubFixture::create("install", "stub", "wait");
    let dir = fixture.path();
    let process = ReadyGatedProcess::new(dir.to_path_buf());
    let error = request_elevation(&process, &request(dir, "stub", "procleak"))
        .expect_err("timed-out elevation must fail");
    assert!(error.message.contains("timed out"), "{error:?}");
    assert_both_dead(dir);
}

#[test]
fn query_exit_kills_grandchild() {
    let fixture = StubFixture::create("front", "powershell.exe", "exit 3");
    let dir = fixture.path();
    let process = wefton_process::tree_supervision::native_tree_supervisor(false);
    let previous = std::env::var("PATH").unwrap_or_default();
    let environment = std::collections::BTreeMap::from([(
        "PATH".to_string(),
        format!("{}:{previous}", dir.display()),
    )]);
    let context =
        detect_package_context(&process, "win32", dir.to_path_buf(), environment).unwrap();
    assert_eq!(context.status, PackageContextStatus::Unknown);
    assert_eq!(context.pid, 0);
    assert_both_dead(dir);
}

#[test]
fn stub_temp_removed_when_attempt_panics() {
    use std::cell::RefCell;
    let observed = RefCell::new(None);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let fixture = StubFixture::create("panic", "stub", "wait");
        observed.borrow_mut().replace(fixture.path().to_path_buf());
        panic!("injected setup procleak attempt failure");
    }));
    assert!(result.is_err(), "injected panic must unwind");
    let dir = observed
        .borrow_mut()
        .take()
        .expect("fixture ran before panic");
    assert!(!dir.exists(), "panicking attempt left {}", dir.display());
}

#[test]
fn pmg41_startup_precedes_work_timeout() {
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    let dir = tempfile::tempdir().unwrap();
    let input = request(dir.path(), "stub", "procleak");
    let original = input.clone();
    let inner = wefton_testkit::FakeProcess::new();
    inner.on_spawn(move |forwarded| {
        // A 301 ms virtual launch cost exhausts the 300 ms work budget, so
        // the launch must arrive with the separate startup grant instead.
        let startup_ms = 301;
        if forwarded.deadline.remaining_ms <= startup_ms {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "startup expired".into(),
                details: Default::default(),
            });
        }
        assert_eq!(forwarded.deadline.remaining_ms, NATIVE_SPAWN_CAP_MS);
        let mut expected = original.clone();
        expected.deadline.remaining_ms = NATIVE_SPAWN_CAP_MS;
        assert!(expected == *forwarded);
        for (name, value) in [("root", "1\n"), ("grandchild", "2\n"), ("ready", "ready\n")] {
            std::fs::write(forwarded.cwd.join(name), value).unwrap();
        }
        Ok(ChildHandle {
            tree: super::u_c4_setup_e_front::fixture_tree(),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(std::io::empty()),
            stderr: Box::new(std::io::empty()),
        })
    });
    inner.set_wait_exit(Ok((Some(0), None)));
    let port = ReadyGatedProcess {
        inner,
        dir: dir.path().to_path_buf(),
    };
    // Drive the production bounded run: spawn must succeed on the startup
    // grant, readiness must hold before the 300 ms work wait, and the wait
    // and close must follow through the wrapper.
    let frozen: wefton_execution_ports::bounded_run::Elapsed =
        std::sync::Arc::new(|| std::time::Duration::ZERO);
    let outcome =
        wefton_execution_ports::bounded_run::run_port_or_none_with_elapsed(&port, &input, &frozen)
            .expect("bounded run succeeds")
            .expect("301 ms startup still starts instead of refusing");
    assert_eq!(outcome.exit_code, Some(0));
    assert!(port.ready());
    assert_eq!(
        port.inner.take_seen(),
        [
            "ProcessPort::spawn",
            "ProcessPort::wait_exit",
            "ProcessPort::close_tree",
            "ProcessPort::close_tree"
        ],
        "one launch, one work wait, then drain plus cancel fallback",
    );
    assert_eq!(input.deadline.remaining_ms, 300);
}
