//! ACCEPTANCE:
//! Regression tests for the host service over its local socket: ownership,
//! readiness, cleanup and refusals.
#![cfg(target_os = "linux")]

use crate::harness;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use wefton::app_entry::host_service_ipc::{
    HostServiceClient, ServeOptions, WireResponse, serve, socket_path, verify_peer_credentials,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::compose::StateInputs;
use wefton_state_ports::credentials::CredentialPort;
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StatePorts, StorePort, StoredRecord, VersionedPatch, default_lock_options,
};

const PROJ_A: &str = "project_a3170000112233445566778899aabb01";
const PROJ_B: &str = "project_a3170000112233445566778899aabb02";
const LEADER: &str = "agent_a3170000112233445566778899aabb01";
const WORKER: &str = "agent_a3170000112233445566778899aabb02";

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_wefton")
}

fn fnv1a_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn wait_ready(ready: &Path) -> u32 {
    let end = Instant::now() + Duration::from_secs(60);
    while Instant::now() < end {
        if let Ok(text) = fs::read_to_string(ready)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return pid;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    panic!("ready file {ready:?} did not appear in time");
}

struct ChildGuard(Option<Child>);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn seed_two_projects(h: &harness::Prod) {
    h.seed_session_host(PROJ_A, LEADER, WORKER);
    h.state_inputs()
        .state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJ_B.into(),
                fields: Default::default(),
            },
        )
        .expect("seed PROJ_B");
    let _ = h
        .state_inputs()
        .state
        .project_store(PROJ_B)
        .expect("store B");
}

#[test]
fn part4_p1_1_exiting_server_never_unlinks_successor_project_socket() {
    let h = harness::Prod::new();
    seed_two_projects(&h);
    let data_dir = h.state_inputs().data_dir.clone();
    let sock = socket_path(&data_dir);
    let ready_a = data_dir.join("ready-a.pid");
    let ready_b = data_dir.join("ready-b.pid");

    let child_a = crate::harness::ext::wefton_command_from(bin())
        .args([
            "host-service",
            "serve",
            "--project",
            PROJ_A,
            "--data-dir",
            data_dir.to_str().unwrap(),
            "--idle-ms",
            "500",
            "--ready-file",
            ready_a.to_str().unwrap(),
        ])
        .env_remove("META_API_KEY")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn serve A");
    let mut guard_a = ChildGuard(Some(child_a));
    let _pid_a = wait_ready(&ready_a);

    // Hold PROJ_A's registry advisory lock so A pauses inside deregister_self AFTER unlinking socket.
    let reg_lock_path =
        Path::new(&format!("lifecycle-trees-{}.lock", fnv1a_hex(PROJ_A))).to_owned();
    let held_reg_lock = h
        .state_inputs()
        .state
        .store()
        .acquire_file_lock(
            &reg_lock_path,
            &LockOptions {
                timeout: Duration::from_secs(2),
                ..default_lock_options()
            },
        )
        .expect("hold PROJ_A registry lock");

    // Wait for A's idle timeout to fire and unlink the socket path.
    let wait_end = Instant::now() + Duration::from_secs(60);
    while sock.exists() && Instant::now() < wait_end {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(
        !sock.exists(),
        "server A should have unlinked its socket on idle exit"
    );

    // Now start Server B for PROJ_B on the same data directory and confirm B is healthy.
    let child_b = crate::harness::ext::wefton_command_from(bin())
        .args([
            "host-service",
            "serve",
            "--project",
            PROJ_B,
            "--data-dir",
            data_dir.to_str().unwrap(),
            "--idle-ms",
            "10000",
            "--ready-file",
            ready_b.to_str().unwrap(),
        ])
        .env_remove("META_API_KEY")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn serve B");
    let mut guard_b = ChildGuard(Some(child_b));
    let pid_b = wait_ready(&ready_b);
    let client = HostServiceClient::new(&data_dir);
    match client.health().expect("B healthy before A exits") {
        WireResponse::Health { server_pid, .. } => assert_eq!(server_pid, pid_b),
        other => panic!("unexpected health: {other:?}"),
    }

    // Release PROJ_A's registry lock and wait for A to finish exiting (including Drop!).
    held_reg_lock
        .release()
        .expect("release PROJ_A registry lock");
    let _ = guard_a.0.take().unwrap().wait();

    // Server B MUST STILL BE REACHABLE via the shared socket path!
    assert!(
        sock.exists(),
        "exiting server A must NEVER unlink successor server B's live socket"
    );
    match client
        .health()
        .expect("B must remain reachable after A exits")
    {
        WireResponse::Health { server_pid, .. } => assert_eq!(server_pid, pid_b),
        other => panic!("unexpected health after A exit: {other:?}"),
    }
    let _ = client.stop(PROJ_B);
    let _ = guard_b.0.take().unwrap().wait();
}

struct FailingReleaseLock {
    inner: Box<dyn AdvisoryLock>,
    state: Arc<dyn StatePorts>,
    arm: Arc<AtomicBool>,
}

impl AdvisoryLock for FailingReleaseLock {
    fn touch(&self) -> Result<(), WeftonError> {
        self.inner.touch()
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        let res = self.inner.release();
        // A quiesce snapshot also takes the registry lock. Inject only
        // after the serving tree has actually been removed.
        if self.arm.load(Ordering::SeqCst)
            && self
                .state
                .project_store(PROJ_A)?
                .list("lifecycle-trees", &|_| true)?
                .is_empty()
            && self.arm.swap(false, Ordering::SeqCst)
        {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "injected registry lock release failure".into(),
                details: [("reason".into(), JsonValue::String("lock_release_io".into()))].into(),
            });
        }
        res
    }
}

struct FaultStoreWrapper {
    inner: Arc<dyn StatePorts>,
    fail_trees_release_once: Arc<AtomicBool>,
}

impl StorePort for FaultStoreWrapper {
    fn get(&self, c: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.inner.store().get(c, id)
    }
    fn list(
        &self,
        c: &str,
        p: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.inner.store().list(c, p)
    }
    fn insert(
        &self,
        c: &str,
        r: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.inner.store().insert(c, r)
    }
    fn update(
        &self,
        c: &str,
        id: &str,
        v: Option<u64>,
        m: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.inner.store().update(c, id, v, m)
    }
    fn update_many(
        &self,
        c: &str,
        p: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.inner.store().update_many(c, p)
    }
    fn delete(
        &self,
        c: &str,
        id: &str,
        v: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.inner.store().delete(c, id, v)
    }
    fn prune(
        &self,
        c: &str,
        p: &dyn Fn(&StoredRecord) -> bool,
        d: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.inner.store().prune(c, p, d)
    }
    fn archive_and_prune(
        &self,
        c: &str,
        a: &str,
        p: &dyn Fn(&StoredRecord) -> bool,
        m: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        self.inner.store().archive_and_prune(c, a, p, m)
    }
    fn commit_audited(
        &self,
        ch: &[AuditedChange],
        ob: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.inner.store().commit_audited(ch, ob)
    }
    fn acquire_file_lock(
        &self,
        path: &Path,
        options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        let lock = self.inner.store().acquire_file_lock(path, options)?;
        // Only wrap registry locks. Claims must retain their native handoff.
        if !path.to_string_lossy().starts_with("lifecycle-trees-") {
            return Ok(lock);
        }
        Ok(Box::new(FailingReleaseLock {
            inner: lock,
            state: self.inner.clone(),
            arm: self.fail_trees_release_once.clone(),
        }))
    }
}

struct FaultStatePorts {
    store_wrapper: FaultStoreWrapper,
}

impl StatePorts for FaultStatePorts {
    fn store(&self) -> &dyn StorePort {
        &self.store_wrapper
    }
    fn audit(&self) -> &dyn AuditPort {
        self.store_wrapper.inner.audit()
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        self.store_wrapper.inner.filesystem()
    }
    fn credentials(&self) -> &dyn CredentialPort {
        self.store_wrapper.inner.credentials()
    }
    fn project_store(&self, project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        self.store_wrapper.inner.project_store(project_id)
    }
}

#[test]
fn part4_p1_2_stop_partial_deregister_failure_shuts_down_server_cleanly() {
    let h = harness::Prod::new();
    h.seed_session_host(PROJ_A, LEADER, WORKER);
    let data_dir = h.state_inputs().data_dir.clone();
    let ready = data_dir.join("ready-p1-2.pid");
    let fail_release_once = Arc::new(AtomicBool::new(false));
    let wrapped_state = StateInputs {
        state: Arc::new(FaultStatePorts {
            store_wrapper: FaultStoreWrapper {
                inner: h.state_inputs().state.clone(),
                fail_trees_release_once: fail_release_once.clone(),
            },
        }),
        ..h.state_inputs().clone()
    };
    let execution = h.execution_inputs();
    let handles = h.handles();
    let shutdown = Arc::new(AtomicBool::new(false));

    std::thread::scope(|sc| {
        let ready_c = ready.clone();
        let shutdown_c = shutdown.clone();
        let handles_c = handles.clone();
        let state_ref = &wrapped_state;
        let server_thread = sc.spawn(move || {
            serve(
                state_ref,
                execution,
                &handles_c,
                ServeOptions {
                    project_id: PROJ_A.into(),
                    idle_timeout: Some(Duration::from_secs(10)),
                    ready_file: Some(ready_c),
                    shutdown: shutdown_c,
                    parent_binding: None,
                    resume_stop_intent: false,
                },
            )
        });

        let _pid = wait_ready(&ready);
        let client = HostServiceClient::new(&data_dir);

        // First: failure BEFORE delete commits (hold PROJ_A registry lock so deregister_tree hits
        // lock_timeout while our tree row survives in SQLite) -> server stays up for retry!
        let reg_lock_path =
            Path::new(&format!("lifecycle-trees-{}.lock", fnv1a_hex(PROJ_A))).to_owned();
        let pre_lock = h
            .state_inputs()
            .state
            .store()
            .acquire_file_lock(
                &reg_lock_path,
                &LockOptions {
                    timeout: Duration::from_secs(2),
                    ..default_lock_options()
                },
            )
            .expect("hold PROJ_A registry lock before delete");
        let resp_pre = client.stop(PROJ_A).expect("stop wire error before delete");
        match resp_pre {
            WireResponse::Error { reason, .. } => assert_eq!(reason, "lock_timeout"),
            other => panic!("expected lock_timeout wire error before delete, got {other:?}"),
        }
        pre_lock.release().expect("release pre-delete lock");
        assert!(
            !shutdown.load(Ordering::SeqCst),
            "server must stay listening for retry when tree is confirmed still registered"
        );
        match client.trees(PROJ_A).expect("server still serving trees") {
            WireResponse::Trees { trees, .. } => assert_eq!(trees.len(), 1),
            other => panic!("expected server tree still registered, got {other:?}"),
        }

        // Second: arm lock-release failure AFTER store.delete commits inside deregister_tree!
        fail_release_once.store(true, Ordering::SeqCst);
        let resp = client.stop(PROJ_A).expect("stop wire response");
        match resp {
            WireResponse::Error { reason, .. } => assert_eq!(reason, "lock_release_io"),
            other => panic!("expected lock_release_io wire error, got {other:?}"),
        }

        // Durable store now has 0 registered trees. Server MUST fail closed and shut down
        // promptly instead of continuing to listen without a registered tree!
        let end = Instant::now() + Duration::from_secs(60);
        while !shutdown.load(Ordering::SeqCst) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(
            shutdown.load(Ordering::SeqCst),
            "server must shut down when deregister committed delete before failing lock release"
        );
        let _ = server_thread.join().expect("server thread joined");
    });

    assert!(
        !socket_path(&data_dir).exists(),
        "socket must be unlinked after fail-closed shutdown"
    );
    let rows = h
        .state_inputs()
        .state
        .project_store(PROJ_A)
        .unwrap()
        .list("lifecycle-trees", &|_| true)
        .unwrap();
    assert!(rows.is_empty());
}

#[test]
fn overall_p1_1_sigkill_supervisor_terminates_child_cleanly_with_no_orphan_pmg17_ipc_deadline() {
    let h = harness::Prod::new();
    h.seed_session_host(PROJ_A, LEADER, WORKER);
    let data_dir = h.state_inputs().data_dir.clone();
    let ready = data_dir.join("ready-sup-kill.pid");

    // Start supervise WITHOUT --idle-ms so an orphaned child would otherwise live forever.
    let mut sup = crate::harness::ext::wefton_command_from(bin())
        .args([
            "host-service",
            "supervise",
            "--project",
            PROJ_A,
            "--data-dir",
            data_dir.to_str().unwrap(),
            "--ready-file",
            ready.to_str().unwrap(),
        ])
        .env_remove("META_API_KEY")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn supervise");
    let child_pid = wait_ready(&ready);
    let client = HostServiceClient::new(&data_dir);
    match client.health().expect("supervised child healthy") {
        WireResponse::Health { server_pid, .. } => assert_eq!(server_pid, child_pid),
        other => panic!("unexpected health: {other:?}"),
    }

    use std::io::Write;
    let mut partial = std::os::unix::net::UnixStream::connect(socket_path(&data_dir)).unwrap();
    partial.write_all(&[0]).unwrap();
    std::thread::sleep(Duration::from_millis(40));
    // SIGKILL ONLY the supervisor parent process!
    let _ = sup.kill();
    let _ = sup.wait();

    // Supervised child MUST detect parent death promptly and exit without manual intervention!
    let end = Instant::now() + Duration::from_secs(60);
    let mut child_exited = false;
    while Instant::now() < end {
        let alive = match fs::read_to_string(format!("/proc/{child_pid}/stat")) {
            Ok(text) => !matches!(
                text.rsplit_once(')')
                    .and_then(|(_, r)| r.split_whitespace().next()),
                Some("Z" | "X")
            ),
            Err(_) => false,
        };
        if !alive {
            child_exited = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    if !child_exited {
        // Clean up orphan before panicking so the test leaves no stray process.
        if let Some(pid) = rustix::process::Pid::from_raw(child_pid as i32) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
    }
    assert!(
        child_exited,
        "child serve PID {child_pid} must exit promptly when supervisor receives SIGKILL"
    );
    assert!(
        !socket_path(&data_dir).exists(),
        "child must unlink socket when unwinding on parent death"
    );
    let rows = h
        .state_inputs()
        .state
        .project_store(PROJ_A)
        .unwrap()
        .list("lifecycle-trees", &|_| true)
        .unwrap();
    assert!(
        rows.is_empty(),
        "child must deregister tree on parent death"
    );
}

#[test]
fn overall_p1_2_refused_startup_does_not_spend_budget_mutate_stop_intent_or_exit_zero_pmg17_ready_ownership()
 {
    let h = harness::Prod::new();
    h.seed_session_host(PROJ_A, LEADER, WORKER);
    let data_dir = h.state_inputs().data_dir.clone();
    let ready = data_dir.join("ready-standalone.pid");

    let standalone = crate::harness::ext::wefton_command_from(bin())
        .args([
            "host-service",
            "serve",
            "--project",
            PROJ_A,
            "--data-dir",
            data_dir.to_str().unwrap(),
            "--idle-ms",
            "15000",
            "--ready-file",
            ready.to_str().unwrap(),
        ])
        .env_remove("META_API_KEY")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn standalone serve");
    let mut guard = ChildGuard(Some(standalone));
    let standalone_pid = wait_ready(&ready);
    let client = HostServiceClient::new(&data_dir);

    // Run supervise while standalone serve is already running.
    let sup_out = crate::harness::ext::wefton_command_from(bin())
        .args([
            "host-service",
            "supervise",
            "--project",
            PROJ_A,
            "--data-dir",
            data_dir.to_str().unwrap(),
            "--max-restarts",
            "1",
            "--spacing-ms",
            "50",
            "--ready-file",
            ready.to_str().unwrap(),
        ])
        .env_remove("META_API_KEY")
        .output()
        .expect("run conflicting supervise");

    assert!(
        !sup_out.status.success(),
        "supervise must return non-zero failure when child startup is refused (stdout={} stderr={})",
        String::from_utf8_lossy(&sup_out.stdout),
        String::from_utf8_lossy(&sup_out.stderr)
    );

    assert_eq!(
        fs::read_to_string(&ready).unwrap().trim(),
        standalone_pid.to_string()
    );
    // Standalone serve must remain untouched: same PID, stop_intent_revision == 0,
    // coordinator_admission == Admitted, and 0 relaunch attempts consumed!
    match client.status(PROJ_A).expect("standalone still serving") {
        WireResponse::Status {
            server_pid,
            stop_intent_revision,
            coordinator_admission,
            relaunch_summary,
            ..
        } => {
            assert_eq!(server_pid, standalone_pid);
            assert_eq!(
                stop_intent_revision, 0,
                "conflicting supervise must not mutate project stop intent"
            );
            assert_eq!(
                coordinator_admission, "Admitted",
                "conflicting supervise must not flip coordinator admission"
            );
            assert_eq!(
                relaunch_summary.total_attempts, 0,
                "conflicting supervise must not spend relaunch budget"
            );
        }
        other => panic!("unexpected status: {other:?}"),
    }

    let _ = client.stop(PROJ_A);
    let _ = guard.0.take().unwrap().wait();
}

#[test]
fn part4_p2_1_and_p2_2_socket_cleanup_io_error_and_ready_file_error_propagate() {
    // Subcase A: --ready-file under nonexistent parent must fail closed and unwind.
    {
        let h = harness::Prod::new();
        h.seed_session_host(PROJ_A, LEADER, WORKER);
        let data_dir = h.state_inputs().data_dir.clone();
        let bad_ready = data_dir.join("no-such-dir-g17").join("ready.pid");
        let err = serve(
            h.state_inputs(),
            h.execution_inputs(),
            &h.handles(),
            ServeOptions {
                project_id: PROJ_A.into(),
                idle_timeout: Some(Duration::from_millis(100)),
                ready_file: Some(bad_ready),
                shutdown: Arc::new(AtomicBool::new(false)),
                parent_binding: None,
                resume_stop_intent: false,
            },
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::IoError);
        assert!(!socket_path(&data_dir).exists());
        let rows = h
            .state_inputs()
            .state
            .project_store(PROJ_A)
            .unwrap()
            .list("lifecycle-trees", &|_| true)
            .unwrap();
        assert!(rows.is_empty());
    }

    // Subcase B: chmod 0500 socket dir prevents unlink -> serve must propagate IoError
    // instead of exiting 0, while still deregistering tree & releasing claim.
    {
        let h = harness::Prod::new();
        h.seed_session_host(PROJ_A, LEADER, WORKER);
        let data_dir = h.state_inputs().data_dir.clone();
        let sock = socket_path(&data_dir);
        let sock_dir = sock.parent().unwrap().to_path_buf();
        let ready = data_dir.join("ready-chmod.pid");
        let res = std::thread::scope(|sc| {
            let ready_c = ready.clone();
            let handles = h.handles();
            let state = h.state_inputs();
            let exec = h.execution_inputs();
            let t = sc.spawn(move || {
                serve(
                    state,
                    exec,
                    &handles,
                    ServeOptions {
                        project_id: PROJ_A.into(),
                        idle_timeout: Some(Duration::from_millis(250)),
                        ready_file: Some(ready_c),
                        shutdown: Arc::new(AtomicBool::new(false)),
                        parent_binding: None,
                        resume_stop_intent: false,
                    },
                )
            });
            let _pid = wait_ready(&ready);
            fs::set_permissions(&sock_dir, fs::Permissions::from_mode(0o500)).unwrap();
            t.join().expect("serve thread joined")
        });
        // Restore permissions before asserting so TempDir cleanup always succeeds.
        let _ = fs::set_permissions(&sock_dir, fs::Permissions::from_mode(0o700));
        let err = res.expect_err("socket unlink failure on 0500 dir must propagate Err");
        assert_eq!(err.code, ErrorCode::IoError);
        let rows = h
            .state_inputs()
            .state
            .project_store(PROJ_A)
            .unwrap()
            .list("lifecycle-trees", &|_| true)
            .unwrap();
        assert!(
            rows.is_empty(),
            "tree deregistration must still complete even when socket unlink fails"
        );
    }
}

#[test]
fn part5_p2_2_peer_credential_verification_rejects_mismatched_uid_and_pidfd_pid() {
    let uid_err = verify_peer_credentials(1000, 1001, 4242, Some(4242)).unwrap_err();
    assert_eq!(uid_err.code, ErrorCode::Forbidden);
    assert_eq!(
        uid_err.details.get("reason"),
        Some(&JsonValue::String("host_service_peer_uid_mismatch".into()))
    );

    let pidfd_err = verify_peer_credentials(1000, 1000, 4242, Some(9999)).unwrap_err();
    assert_eq!(pidfd_err.code, ErrorCode::Forbidden);
    assert_eq!(
        pidfd_err.details.get("reason"),
        Some(&JsonValue::String("host_service_peer_auth_failed".into()))
    );

    let ok_pid = verify_peer_credentials(1000, 1000, 4242, Some(4242)).unwrap();
    assert_eq!(ok_pid, 4242);
}

#[test]
fn pmg17_ready_rollback() {
    use wefton::app_entry::host_service_ipc::build_supervisor;
    use wefton_feature_ports::lifecycle::LifecycleService;
    use wefton_lifecycle::supervisor::{
        StopIntentReason, is_stop_intent_active, persist_stop_intent,
    };
    let h = harness::Prod::new();
    h.seed_session_host(PROJ_A, LEADER, WORKER);
    let state = h.state_inputs();
    let execution = h.execution_inputs();
    let (s, _) = build_supervisor(state, execution, &h.handles());
    let mut scope = execution.platform_scope.clone();
    scope.project_id = Some(PROJ_A.into());
    let rev = persist_stop_intent(&s, &scope, StopIntentReason::AppExit).unwrap();
    let err = serve(
        state,
        execution,
        &h.handles(),
        ServeOptions {
            project_id: PROJ_A.into(),
            idle_timeout: Some(Duration::from_millis(100)),
            ready_file: Some(state.data_dir.join("missing/ready")),
            shutdown: Arc::new(AtomicBool::new(false)),
            parent_binding: None,
            resume_stop_intent: true,
        },
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::IoError);
    assert!(is_stop_intent_active(&s, &scope).unwrap());
    assert_eq!(s.stop_intent_revision(&scope).unwrap(), rev);
    assert!(s.list_registered_trees(&scope).unwrap().is_empty());
}
