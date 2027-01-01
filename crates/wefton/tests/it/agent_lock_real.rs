#![cfg(target_os = "linux")]
#[allow(dead_code, unused_imports)]
#[path = "../../../lifecycle/tests/it/u_c4_n01_og_lifecycle_support/mod.rs"]
mod ports;

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Barrier, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};
use wefton_agents::{
    agent_lock::{
        AgentLocks, acquire_agent_lock, agent_lock_path, agent_locks, read_agent_lock,
        reap_stale_agent_lock, wait_agent_lock,
    },
    agent_registry,
};
use wefton_execution_ports::{
    clock::ClockPort,
    process::{LocalProbePort, LocalProbeRequest, LocalProbeResult},
};
use wefton_feature_ports::{
    agents::{AgentLockRequest, AgentService},
    compose::{self, BoundService, ServiceSlot},
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue as V, WeftonError};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, DisposableCopy, EntryIdentity, EntryStat, FilesystemBoundary,
    FilesystemPort, LeaseOptions, OwnedEntry, PinnedEntry, RenameDestination,
};

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";
const OTHER_PROJECT: &str = "project_fedcba9876543210fedcba9876543210";
const AGENT: &str = "agent_0123456789abcdef0123456789abcdef";
const OTHER_AGENT: &str = "agent_fedcba9876543210fedcba9876543210";
const LIVE_PID: u32 = 4242;

struct OffsetClock {
    offset_ms: AtomicU64,
}
impl ClockPort for OffsetClock {
    fn now(&self) -> SystemTime {
        SystemTime::now() + Duration::from_millis(self.offset_ms.load(Ordering::SeqCst))
    }
    fn sleep(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
    fn reconcile_clock(
        &self,
        clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        wefton_process::clock::NativeClock.reconcile_clock(clock)
    }
}

#[derive(Default)]
struct FakeProbe {
    dead: Mutex<Vec<u32>>,
    all_dead: AtomicBool,
    broken: AtomicBool,
}
impl LocalProbePort for FakeProbe {
    fn probe_local_executable(
        &self,
        _: &LocalProbeRequest,
    ) -> Result<LocalProbeResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "not used".into(),
            details: Default::default(),
        })
    }
    fn is_pid_alive(&self, pid: u32) -> Result<bool, WeftonError> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "probe unavailable".into(),
                details: Default::default(),
            });
        }
        let gone = self.all_dead.load(Ordering::SeqCst) || self.dead.lock().unwrap().contains(&pid);
        Ok(!gone)
    }
}

#[derive(Default)]
struct Faults {
    acquire_owned: Mutex<Option<WeftonError>>,
    remove: Mutex<Option<WeftonError>>,
}
fn io_failure() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "injected disk failure".into(),
        details: Default::default(),
    }
}
fn unsafe_race() -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message: "entry changed".into(),
        details: [("reason".to_string(), V::String("EUNSAFE".into()))].into(),
    }
}
fn gone() -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message: "entry is gone".into(),
        details: Default::default(),
    }
}

#[derive(Clone)]
struct FaultFs {
    inner: wefton_host_state::fs_boundary::HostFilesystemAdapter,
    faults: Arc<Faults>,
}
struct FaultBoundary {
    inner: Box<dyn FilesystemBoundary>,
    faults: Arc<Faults>,
}
struct FaultEntry {
    inner: Box<dyn OwnedEntry>,
    faults: Arc<Faults>,
}
impl RenameDestination for FaultEntry {}
impl OwnedEntry for FaultEntry {
    fn identity(&self) -> EntryIdentity {
        self.inner.identity()
    }
    fn write(&mut self, bytes: &[u8], permissions: u32) -> Result<(), WeftonError> {
        self.inner.write(bytes, permissions)
    }
    fn rename(&mut self, destination: &mut dyn RenameDestination) -> Result<(), WeftonError> {
        self.inner.rename(destination)
    }
    fn sync(&mut self) -> Result<(), WeftonError> {
        self.inner.sync()
    }
    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        if let Some(error) = self.faults.remove.lock().unwrap().clone() {
            return Err(error);
        }
        self.inner.remove()
    }
}
impl FilesystemBoundary for FaultBoundary {
    fn identity(&self) -> EntryIdentity {
        self.inner.identity()
    }
    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        self.inner.validate_for_launch()
    }
    fn lease(&self, p: &Path, o: &LeaseOptions) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        self.inner.lease(p, o)
    }
    fn stat(&self, p: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
        self.inner.stat(p)
    }
    fn list(&self, p: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        self.inner.list(p)
    }
    fn read(&self, p: &Path) -> Result<Vec<u8>, WeftonError> {
        self.inner.read(p)
    }
    fn read_bounded(&self, p: &Path, max: usize) -> Result<Vec<u8>, WeftonError> {
        self.inner.read_bounded(p, max)
    }
    fn create_file(
        &self,
        p: &Path,
        bytes: &[u8],
        permissions: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let inner = self.inner.create_file(p, bytes, permissions)?;
        Ok(Box::new(FaultEntry {
            inner,
            faults: self.faults.clone(),
        }))
    }
    fn create_directory(&self, p: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.inner.create_directory(p)
    }
    fn create_private_directory(&self, p: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.inner.create_private_directory(p)
    }
    fn read_link(&self, p: &Path) -> Result<Option<PathBuf>, WeftonError> {
        self.inner.read_link(p)
    }
    fn create_symlink(&self, p: &Path, t: &Path, d: bool) -> Result<(), WeftonError> {
        self.inner.create_symlink(p, t, d)
    }
    fn remove_link(&self, p: &Path) -> Result<(), WeftonError> {
        self.inner.remove_link(p)
    }
    fn remove_tree(&self, p: &Path) -> Result<(), WeftonError> {
        self.inner.remove_tree(p)
    }
    fn acquire_owned(
        &self,
        p: &Path,
        expected: &EntryIdentity,
        reference: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        if let Some(error) = self.faults.acquire_owned.lock().unwrap().clone() {
            return Err(error);
        }
        let inner = self.inner.acquire_owned(p, expected, reference)?;
        Ok(Box::new(FaultEntry {
            inner,
            faults: self.faults.clone(),
        }))
    }
    fn new_child_destination(&self, p: &Path) -> Result<Box<dyn RenameDestination>, WeftonError> {
        self.inner.new_child_destination(p)
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        self.inner.close()
    }
}
impl FilesystemPort for FaultFs {
    fn entry_stat(&self, p: &Path) -> Result<EntryStat, WeftonError> {
        self.inner.entry_stat(p)
    }
    fn bound_data_root(&self) -> Result<PathBuf, WeftonError> {
        self.inner.bound_data_root()
    }
    fn real_path(&self, p: &Path) -> Result<PathBuf, WeftonError> {
        self.inner.real_path(p)
    }
    fn readable_dir(&self, p: &Path) -> Result<bool, WeftonError> {
        self.inner.readable_dir(p)
    }
    fn checked_path(
        &self,
        p: &Path,
        allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        self.inner.checked_path(p, allow_missing)
    }
    fn acquire(
        &self,
        request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Ok(Box::new(FaultBoundary {
            inner: self.inner.acquire(request)?,
            faults: self.faults.clone(),
        }))
    }
    fn allocate_disposable_copy(
        &self,
        source: &AcquisitionRequest,
        cwd: &Path,
        parent: &Path,
    ) -> Result<DisposableCopy, WeftonError> {
        self.inner.allocate_disposable_copy(source, cwd, parent)
    }
}

struct Env {
    _temp: tempfile::TempDir,
    root: PathBuf,
    state: Arc<wefton_storage::st_store::StorageStatePorts>,
    fs: Arc<wefton_host_state::fs_boundary::HostFilesystemAdapter>,
    clock: Arc<OffsetClock>,
    probe: Arc<FakeProbe>,
    faults: Arc<Faults>,
    locks: AgentLocks,
}

impl Env {
    fn new() -> Self {
        use wefton_storage::{
            st_audit_log::{AuditLogOptions, open_audit_log},
            st_store::{FileStoreOptions, open_file_store, storage_state_ports},
        };
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("locks")).unwrap();
        let store = open_file_store(FileStoreOptions {
            dir: root.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        let audit = open_audit_log(AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: Duration::from_secs(2),
            max_segment_bytes: 5_000_000,
        });
        let fs = Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap());
        let creds = wefton_host_state::signin_store::host_credential_store(&root, vec![]).unwrap();
        let faults = Arc::new(Faults::default());
        let state = Arc::new(storage_state_ports(
            store,
            audit,
            Box::new(FaultFs {
                inner: fs.as_ref().clone(),
                faults: faults.clone(),
            }),
            Box::new(creds),
        ));
        let clock = Arc::new(OffsetClock {
            offset_ms: AtomicU64::new(0),
        });
        let probe = Arc::new(FakeProbe::default());
        let locks = agent_locks(state.clone(), clock.clone(), probe.clone());
        Self {
            _temp: temp,
            root,
            state,
            fs,
            clock,
            probe,
            faults,
            locks,
        }
    }

    fn forward(&self, ms: u64) {
        self.clock.offset_ms.store(ms, Ordering::SeqCst);
    }

    fn file(&self, project: &str, agent: &str) -> PathBuf {
        self.root.join(agent_lock_path(project, agent))
    }

    fn service(&self) -> (compose::ServiceGraph, Arc<dyn AgentService>) {
        let unused = Arc::new(ports::RecordingExecution::default());
        let inputs = wefton_state_ports::compose::StateInputs {
            state: self.state.clone(),
            filesystem: self.fs.clone(),
            folder_guard: unused.clone(),
            token_issuer: unused.clone(),
            token_verifier: unused.clone(),
            held: Arc::new(wefton_foundation::redact::held_value_registry()),
            data_dir: self.root.clone(),
        };
        let execution = wefton_execution_ports::compose::ExecutionInputs {
            retained_backend: None,
            process: Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
                false,
            )),
            probe: self.probe.clone(),
            backend: Arc::new(wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend),
            verification_probe: None,
            registration: unused.clone(),
            http: unused.clone(),
            clock: self.clock.clone(),
            platform_scope: wefton_contracts::platform_records::PlatformScope {
                os: "linux".into(),
                user_identity: "user".into(),
                data_dir_identity: self.root.to_string_lossy().into_owned(),
                project_id: None,
            },
            transports: vec![],
            status_exclusion: Arc::new(wefton_process::worktree_git::StatusExclusionAdapter),
            child_environment: std::env::vars().collect(),
            git_run: Arc::new(wefton_process::worktree_git::GitRunAdapter),
            runner_host: unused.clone(),
            os_events: unused.clone(),
            runtime_probe_inputs: unused,
        };
        let mut graph = compose::service_graph(2).unwrap();
        let handles = Arc::new(compose::service_handles(&graph));
        let owner = ports::graph_fixtures::owner();
        for (slot, service) in ports::graph_fixtures::bindings(&owner) {
            if !matches!(slot, ServiceSlot::Agents) {
                compose::bind_service(&handles, service).unwrap();
            }
        }
        agent_registry::construct(&inputs, &execution, &handles).unwrap();
        compose::open_service_graph(&mut graph, &ports::graph_fixtures::deadline()).unwrap();
        match compose::bound_service(&handles, ServiceSlot::Agents).unwrap() {
            BoundService::Agents(agents) => (graph, agents),
            _ => panic!("agents"),
        }
    }
}

fn request(project: &str, agent: &str, kind: &str, pid: u32, stale_ms: u64) -> AgentLockRequest {
    AgentLockRequest {
        project_id: project.into(),
        agent_id: agent.into(),
        kind: kind.into(),
        pid,
        heartbeat_ms: 5_000,
        stale_ms,
    }
}
fn session(pid: u32) -> AgentLockRequest {
    request(PROJECT, AGENT, "session", pid, 120_000)
}
fn cleanup() -> AgentLockRequest {
    request(PROJECT, AGENT, "cleanup", 0, 5_000)
}
fn reason(error: &WeftonError) -> Option<&V> {
    error.details.get("reason")
}
fn is_reason(error: &WeftonError, wanted: &str) -> bool {
    reason(error) == Some(&V::String(wanted.into()))
}
fn conflict(
    result: Result<Box<dyn wefton_feature_ports::agents::AgentLockHandle>, WeftonError>,
) -> WeftonError {
    match result {
        Ok(_) => panic!("expected a conflict, got a lock"),
        Err(error) => {
            assert_eq!(error.code, ErrorCode::Conflict, "{error:?}");
            error
        }
    }
}
fn write_record(path: &Path, pid: u32, token: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let body = format!(
        "{{\"agentId\":\"{AGENT}\",\"projectId\":\"{PROJECT}\",\"kind\":\"session\",\"pid\":{pid},\"token\":\"{token}\",\"startedAt\":1000,\"heartbeatAt\":1000}}"
    );
    std::fs::write(path, body).unwrap();
}

#[test]
fn two_handles_same_agent_second_conflicts() {
    let env = Env::new();
    let first = acquire_agent_lock(&env.locks, &session(LIVE_PID)).unwrap();
    assert!(first.is_held() && !first.lost());
    assert_eq!(first.token().len(), 32);
    let error = conflict(acquire_agent_lock(&env.locks, &session(LIVE_PID + 1)));
    assert!(is_reason(&error, "agent_session_already_running"));
    assert_eq!(
        error.details.get("ownerKind"),
        Some(&V::String("session".into()))
    );
    assert_eq!(
        error.details.get("ownerPid"),
        Some(&V::Number(JsonNumber::Unsigned(u64::from(LIVE_PID))))
    );
    assert!(error.details.contains_key("ownerStartedAt"));
    assert!(!format!("{error:?}").contains(&first.token()));
    assert!(first.is_held());
}

#[test]
fn release_then_reacquire() {
    let env = Env::new();
    let first = acquire_agent_lock(&env.locks, &session(LIVE_PID)).unwrap();
    let path = first.path();
    assert!(path.is_file());
    first.release().unwrap();
    assert!(!path.exists());
    let second = acquire_agent_lock(&env.locks, &session(LIVE_PID)).unwrap();
    assert!(second.is_held());
    drop(second);
    assert!(!path.exists());
    acquire_agent_lock(&env.locks, &session(LIVE_PID)).unwrap();
}

#[test]
fn different_agents_and_projects_do_not_conflict() {
    let env = Env::new();
    let a = acquire_agent_lock(&env.locks, &session(LIVE_PID)).unwrap();
    let b = acquire_agent_lock(
        &env.locks,
        &request(PROJECT, OTHER_AGENT, "session", LIVE_PID, 120_000),
    )
    .unwrap();
    let c = acquire_agent_lock(
        &env.locks,
        &request(OTHER_PROJECT, AGENT, "session", LIVE_PID, 120_000),
    )
    .unwrap();
    assert!(a.is_held() && b.is_held() && c.is_held());
    assert_ne!(a.path(), b.path());
    assert_ne!(a.path(), c.path());
}

#[test]
fn lock_path_is_inside_data_dir() {
    let env = Env::new();
    let handle = acquire_agent_lock(&env.locks, &session(LIVE_PID)).unwrap();
    let expected = env
        .root
        .join("runner")
        .join(PROJECT)
        .join("locks")
        .join(format!("{AGENT}.lock"));
    assert_eq!(handle.path(), expected);
    assert!(handle.path().starts_with(&env.root));
    assert!(expected.is_file());
    assert!(agent_lock_path(PROJECT, AGENT).is_relative());
    for bad in ["..", "a/b", "", "a\\b"] {
        let error = acquire_agent_lock(&env.locks, &request(PROJECT, bad, "session", 1, 1))
            .map(|_| ())
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "{bad}");
        let error = acquire_agent_lock(&env.locks, &request(bad, AGENT, "session", 1, 1))
            .map(|_| ())
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput, "{bad}");
    }
    assert!(!env.root.join("a").exists());
}

#[test]
fn stale_dead_pid_is_reaped() {
    let env = Env::new();
    let path = env.file(PROJECT, AGENT);
    write_record(&path, 31_337, "dead-owner-token");
    env.probe.dead.lock().unwrap().push(31_337);
    let record = read_agent_lock(&env.locks, PROJECT, AGENT)
        .unwrap()
        .unwrap();
    assert_eq!(record.pid, 31_337);
    assert_eq!(record.kind, "session");
    assert!(reap_stale_agent_lock(&env.locks, PROJECT, AGENT).unwrap());
    assert!(!path.exists());
    assert!(!reap_stale_agent_lock(&env.locks, PROJECT, AGENT).unwrap());
    write_record(&path, 31_337, "dead-owner-token");
    let handle = acquire_agent_lock(&env.locks, &session(LIVE_PID)).unwrap();
    assert_ne!(handle.token(), "dead-owner-token");
}

#[test]
fn stale_old_heartbeat_is_reaped() {
    let env = Env::new();
    let first = acquire_agent_lock(&env.locks, &session(LIVE_PID)).unwrap();
    assert!(!reap_stale_agent_lock(&env.locks, PROJECT, AGENT).unwrap());
    assert!(first.path().exists());
    env.forward(121_000);
    assert!(reap_stale_agent_lock(&env.locks, PROJECT, AGENT).unwrap());
    assert!(!first.path().exists());
    let error = first.heartbeat().unwrap_err();
    assert!(is_reason(&error, "agent_lock_lost"));
    assert!(first.lost() && !first.is_held());
    env.forward(0);
    let next = acquire_agent_lock(&env.locks, &session(LIVE_PID)).unwrap();
    drop(first);
    assert!(next.path().exists());
}

#[test]
fn pid_zero_is_not_dead_and_probe_error_falls_back_to_age() {
    let env = Env::new();
    env.probe.all_dead.store(true, Ordering::SeqCst);
    let held = acquire_agent_lock(&env.locks, &cleanup()).unwrap();
    assert!(!reap_stale_agent_lock(&env.locks, PROJECT, AGENT).unwrap());
    let error = conflict(acquire_agent_lock(&env.locks, &session(LIVE_PID)));
    assert!(is_reason(&error, "agent_session_already_running"));
    drop(held);

    env.probe.all_dead.store(false, Ordering::SeqCst);
    env.probe.broken.store(true, Ordering::SeqCst);
    let held = acquire_agent_lock(&env.locks, &session(LIVE_PID)).unwrap();
    assert!(!reap_stale_agent_lock(&env.locks, PROJECT, AGENT).unwrap());
    env.forward(121_000);
    assert!(reap_stale_agent_lock(&env.locks, PROJECT, AGENT).unwrap());
    drop(held);
}

#[test]
fn bounded_wait_times_out_with_lock_busy_naming_holder() {
    let env = Env::new();
    let _held = acquire_agent_lock(&env.locks, &session(LIVE_PID)).unwrap();
    let error = conflict(wait_agent_lock(&env.locks, &session(7), Duration::ZERO));
    assert!(is_reason(&error, "agent_session_already_running"));
    let started = Instant::now();
    let error = conflict(wait_agent_lock(
        &env.locks,
        &session(7),
        Duration::from_millis(400),
    ));
    assert!(started.elapsed() >= Duration::from_millis(350));
    assert!(started.elapsed() < Duration::from_secs(60));
    assert!(is_reason(&error, "lock_busy"));
    assert_eq!(
        error.details.get("ownerPid"),
        Some(&V::Number(JsonNumber::Unsigned(u64::from(LIVE_PID))))
    );
}

#[test]
fn wait_admits_once_the_holder_releases() {
    let env = Env::new();
    let held = acquire_agent_lock(&env.locks, &session(LIVE_PID)).unwrap();
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(250));
        held.release().unwrap();
    });
    let got = wait_agent_lock(&env.locks, &session(7), Duration::from_secs(60)).unwrap();
    assert!(got.is_held());
    releaser.join().unwrap();
}

#[test]
fn heartbeat_moves_mtime_and_detects_loss() {
    let env = Env::new();
    let handle = acquire_agent_lock(&env.locks, &session(LIVE_PID)).unwrap();
    let path = handle.path();
    let old = SystemTime::now() - Duration::from_secs(60);
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(old)
        .unwrap();
    handle.heartbeat().unwrap();
    let after = std::fs::metadata(&path).unwrap().modified().unwrap();
    assert!(after > old + Duration::from_secs(30));
    assert_eq!(
        read_agent_lock(&env.locks, PROJECT, AGENT)
            .unwrap()
            .unwrap()
            .token,
        handle.token()
    );
    assert!(handle.is_held());

    write_record(&path, 99, "someone-else");
    let error = handle.heartbeat().unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(is_reason(&error, "agent_lock_lost"));
    assert!(handle.lost() && !handle.is_held());
    handle.release().unwrap();
    assert!(path.exists());
    assert_eq!(
        read_agent_lock(&env.locks, PROJECT, AGENT)
            .unwrap()
            .unwrap()
            .token,
        "someone-else"
    );
}

#[test]
fn heartbeat_after_the_file_vanishes_is_lost() {
    let env = Env::new();
    let handle = acquire_agent_lock(&env.locks, &session(LIVE_PID)).unwrap();
    std::fs::remove_file(handle.path()).unwrap();
    let error = handle.heartbeat().unwrap_err();
    assert!(is_reason(&error, "agent_lock_lost"));
    assert!(handle.lost());
}

#[test]
fn session_host_path_through_real_service() {
    let env = Env::new();
    let (_graph, agents) = env.service();
    let held = agents
        .wait_agent_lock(&session(LIVE_PID), Duration::ZERO)
        .unwrap();
    assert!(held.is_held());
    assert!(env.file(PROJECT, AGENT).is_file());
    let error = conflict(agents.wait_agent_lock(&session(LIVE_PID + 1), Duration::ZERO));
    assert!(is_reason(&error, "agent_session_already_running"));
    let error = conflict(acquire_agent_lock(&env.locks, &session(7)));
    assert!(is_reason(&error, "agent_session_already_running"));
    held.heartbeat().unwrap();
    held.release().unwrap();
    assert!(!env.file(PROJECT, AGENT).exists());
    agents
        .wait_agent_lock(&session(LIVE_PID), Duration::ZERO)
        .unwrap();
}

#[test]
fn cleanup_lock_is_eligible_and_conflicts_with_a_session() {
    let env = Env::new();
    let sweep = acquire_agent_lock(&env.locks, &cleanup()).unwrap();
    let error = conflict(wait_agent_lock(
        &env.locks,
        &session(LIVE_PID),
        Duration::ZERO,
    ));
    assert!(is_reason(&error, "agent_session_already_running"));
    assert_eq!(
        error.details.get("ownerKind"),
        Some(&V::String("cleanup".into()))
    );
    drop(sweep);
    let live = acquire_agent_lock(&env.locks, &session(LIVE_PID)).unwrap();
    let error = conflict(wait_agent_lock(&env.locks, &cleanup(), Duration::ZERO));
    assert!(is_reason(&error, "agent_session_already_running"));
    drop(live);
    acquire_agent_lock(&env.locks, &cleanup()).unwrap();
}

#[test]
fn aglock_request_threshold_wins() {
    let env = Env::new();
    let holder = acquire_agent_lock(&env.locks, &session(LIVE_PID)).unwrap();
    env.forward(6_000);
    assert!(!reap_stale_agent_lock(&env.locks, PROJECT, AGENT).unwrap());
    let error = conflict(acquire_agent_lock(&env.locks, &session(7)));
    assert!(is_reason(&error, "agent_session_already_running"));
    assert!(holder.path().exists());
    let taken = acquire_agent_lock(&env.locks, &cleanup()).unwrap();
    assert_ne!(taken.token(), holder.token());
    let error = holder.heartbeat().unwrap_err();
    assert!(is_reason(&error, "agent_lock_lost"));
    assert_eq!(
        read_agent_lock(&env.locks, PROJECT, AGENT)
            .unwrap()
            .unwrap()
            .kind,
        "cleanup"
    );
}

#[test]
fn two_reapers_race_and_exactly_one_wins() {
    // Only the record changes between races. Each round joins all three
    // reapers and verifies removal before the next token is published.
    let env = Env::new();
    env.probe.dead.lock().unwrap().push(31_337);
    for round in 0..80 {
        write_record(&env.file(PROJECT, AGENT), 31_337, &format!("dead-{round}"));
        let barrier = Arc::new(Barrier::new(3));
        let workers: Vec<_> = (0..3)
            .map(|_| {
                let locks = env.locks.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    reap_stale_agent_lock(&locks, PROJECT, AGENT).unwrap()
                })
            })
            .collect();
        let wins = workers
            .into_iter()
            .map(|w| w.join().unwrap())
            .filter(|won| *won)
            .count();
        assert_eq!(wins, 1, "round {round}");
        assert!(!env.file(PROJECT, AGENT).exists());
    }
}

fn dead_record(env: &Env) {
    write_record(&env.file(PROJECT, AGENT), 31_337, "dead-token");
    env.probe.dead.lock().unwrap().push(31_337);
}

#[test]
fn reap_propagates_real_io_errors_and_only_the_race_is_false() {
    let env = Env::new();
    dead_record(&env);
    *env.faults.acquire_owned.lock().unwrap() = Some(io_failure());
    let error = reap_stale_agent_lock(&env.locks, PROJECT, AGENT).unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert!(env.file(PROJECT, AGENT).exists());
    let error = acquire_agent_lock(&env.locks, &session(LIVE_PID))
        .err()
        .unwrap();
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    *env.faults.acquire_owned.lock().unwrap() = Some(gone());
    assert!(!reap_stale_agent_lock(&env.locks, PROJECT, AGENT).unwrap());
    assert!(env.file(PROJECT, AGENT).exists());
    *env.faults.acquire_owned.lock().unwrap() = None;

    *env.faults.remove.lock().unwrap() = Some(io_failure());
    let error = reap_stale_agent_lock(&env.locks, PROJECT, AGENT).unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert!(env.file(PROJECT, AGENT).exists());
    let error = acquire_agent_lock(&env.locks, &session(LIVE_PID))
        .err()
        .unwrap();
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    *env.faults.remove.lock().unwrap() = Some(gone());
    assert!(!reap_stale_agent_lock(&env.locks, PROJECT, AGENT).unwrap());
    *env.faults.remove.lock().unwrap() = None;
    assert!(reap_stale_agent_lock(&env.locks, PROJECT, AGENT).unwrap());
    assert!(!env.file(PROJECT, AGENT).exists());
}

#[test]
fn permission_eunsafe_during_reap_and_acquire_preserves_the_lock() {
    let env = Env::new();
    dead_record(&env);
    let path = env.file(PROJECT, AGENT);

    *env.faults.acquire_owned.lock().unwrap() = Some(unsafe_race());
    let reap_error = reap_stale_agent_lock(&env.locks, PROJECT, AGENT).unwrap_err();
    assert!(is_reason(&reap_error, "EUNSAFE"), "{reap_error:?}");
    assert!(path.exists());
    let acquire_error = acquire_agent_lock(&env.locks, &session(LIVE_PID))
        .err()
        .unwrap();
    assert!(is_reason(&acquire_error, "EUNSAFE"), "{acquire_error:?}");
    assert!(path.exists());
    *env.faults.acquire_owned.lock().unwrap() = None;

    *env.faults.remove.lock().unwrap() = Some(unsafe_race());
    let remove_error = reap_stale_agent_lock(&env.locks, PROJECT, AGENT).unwrap_err();
    assert!(is_reason(&remove_error, "EUNSAFE"), "{remove_error:?}");
    assert!(path.exists());
}

#[test]
fn two_acquirers_race_and_exactly_one_holds() {
    for round in 0..10 {
        let env = Env::new();
        let barrier = Arc::new(Barrier::new(4));
        let workers: Vec<_> = (0..4u32)
            .map(|n| {
                let locks = env.locks.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    acquire_agent_lock(&locks, &session(LIVE_PID + n))
                })
            })
            .collect();
        let results: Vec<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
        let held = results.iter().filter(|r| r.is_ok()).count();
        assert_eq!(held, 1, "round {round}");
        for error in results.iter().filter_map(|r| r.as_ref().err()) {
            assert_eq!(error.code, ErrorCode::Conflict, "{error:?}");
        }
    }
}

#[test]
fn an_empty_young_file_is_a_live_unnamed_holder() {
    let env = Env::new();
    let path = env.file(PROJECT, AGENT);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"").unwrap();
    let error = conflict(acquire_agent_lock(&env.locks, &cleanup()));
    assert!(is_reason(&error, "agent_session_already_running"));
    assert!(!error.details.contains_key("ownerPid"));
    assert!(!reap_stale_agent_lock(&env.locks, PROJECT, AGENT).unwrap());
    assert!(path.exists());
    assert!(read_agent_lock(&env.locks, PROJECT, AGENT).is_err());
    env.forward(10_000);
    let taken = acquire_agent_lock(&env.locks, &cleanup()).unwrap();
    assert!(taken.is_held());
}

#[test]
fn read_without_a_lock_is_none() {
    let env = Env::new();
    assert!(
        read_agent_lock(&env.locks, PROJECT, AGENT)
            .unwrap()
            .is_none()
    );
    assert!(!reap_stale_agent_lock(&env.locks, PROJECT, AGENT).unwrap());
    assert!(!env.root.join("runner").exists());
}

/// The wall clock moves by `step_secs`; the boot and the awake time are what
/// the test says they are.
#[derive(Default)]
struct SteppedClock {
    step_secs: std::sync::atomic::AtomicI64,
    awake_ms: AtomicU64,
    next_boot: AtomicBool,
}
impl ClockPort for SteppedClock {
    fn now(&self) -> SystemTime {
        let step = self.step_secs.load(Ordering::SeqCst);
        let by = Duration::from_secs(step.unsigned_abs());
        if step < 0 {
            SystemTime::now() - by
        } else {
            SystemTime::now() + by
        }
    }
    fn awake_beat(&self) -> Option<(String, u64)> {
        let boot = if self.next_boot.load(Ordering::SeqCst) {
            "boot-b"
        } else {
            "boot-a"
        };
        Some((boot.into(), self.awake_ms.load(Ordering::SeqCst)))
    }
    fn sleep(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
    fn reconcile_clock(
        &self,
        clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        wefton_process::clock::NativeClock.reconcile_clock(clock)
    }
}

#[test]
fn a_clock_step_does_not_take_a_living_holders_lock() {
    let env = Env::new();
    let clock = Arc::new(SteppedClock::default());
    let locks = agent_locks(env.state.clone(), clock.clone(), env.probe.clone());
    let held = acquire_agent_lock(&locks, &session(LIVE_PID)).unwrap();
    for step in [3, -3, 8 * 3600, -8 * 3600] {
        clock.step_secs.store(step, Ordering::SeqCst);
        assert!(
            !reap_stale_agent_lock(&locks, PROJECT, AGENT).unwrap(),
            "step {step}"
        );
        let error = conflict(acquire_agent_lock(&locks, &session(LIVE_PID + 1)));
        assert!(is_reason(&error, "agent_session_already_running"));
    }
    // A holder that stopped beating for the awake time goes, the clock set back.
    clock.awake_ms.store(121_000, Ordering::SeqCst);
    assert!(reap_stale_agent_lock(&locks, PROJECT, AGENT).unwrap());
    drop(held);
}

#[test]
fn a_lock_from_another_boot_is_stale_whatever_has_its_pid_now() {
    let env = Env::new();
    let clock = Arc::new(SteppedClock::default());
    let locks = agent_locks(env.state.clone(), clock.clone(), env.probe.clone());
    let held = acquire_agent_lock(&locks, &session(LIVE_PID)).unwrap();
    clock.next_boot.store(true, Ordering::SeqCst);
    assert!(reap_stale_agent_lock(&locks, PROJECT, AGENT).unwrap());
    drop(held);
}
