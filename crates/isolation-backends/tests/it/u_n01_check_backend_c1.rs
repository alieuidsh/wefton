#[path = "../../src/check_supervision.rs"]
mod check_supervision;
#[path = "../../src/check_tree_close_linux.rs"]
mod check_tree_close_linux;

use check_tree_close_linux::{TreeCloseOutcome, close_started_tree};
use std::sync::atomic::{AtomicUsize, Ordering};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_tree_records::*;
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_foundation::core_error::WeftonError;

#[rustfmt::skip]
fn tree() -> ProcessTreeIdentity {
    ProcessTreeIdentity { interface_revision: "r".into(), schema_version: 1, request_id: "q".into(), scope: PlatformScope { os: "linux".into(), user_identity: "u".into(), data_dir_identity: "d".into(), project_id: None }, reason_code: "verify".into(), tree_id: "tree".into(), work_identity_ref: "w".into(), owner_epoch: 1, boot_identity: "boot".into(), root_pid: 42, root_start_identity: "start".into(), supervision_ref: "scope".into(), supervision_mechanism: SupervisionMechanism::ProcessGroup, assignment_status: AssignmentStatus::Verified, mechanism_evidence_ref: "proof".into(), lifecycle_claim_ref: "claim".into(), backend_invocation_id: "invocation".into(), launch_version_ref: "v".into(), created_at: std::time::UNIX_EPOCH, last_verified_at: std::time::UNIX_EPOCH }
}
fn deadline(ms: u64) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "op".into(),
        phase: "close".into(),
        remaining_ms: ms,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}
struct Fake {
    stale: bool,
    closes: AtomicUsize,
}
#[rustfmt::skip]
impl ProcessPort for Fake {
    fn wait_exit(&self, _: &ProcessTreeIdentity, _: &PlatformDeadline) -> Result<Option<ChildExit>, WeftonError> { unreachable!() }
    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, WeftonError> { unreachable!() }
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> { unreachable!() }
    fn sample_activity(&self, _: &ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> { unreachable!() }
    fn check_fresh_identity(&self, request: &TreeLivenessRequest) -> Result<TreeLivenessResult, WeftonError> {
        assert!(request.fresh);
        Ok(TreeLivenessResult { interface_revision: request.interface_revision.clone(), schema_version: request.schema_version, request_id: request.request_id.clone(), scope: request.scope.clone(), reason_code: request.reason_code.clone(), status: if self.stale { TreeLivenessStatus::IdentityMismatch } else { TreeLivenessStatus::AliveMatch }, evidence: vec![OwnedScopeEvidence { owned_scope: "scope".into(), evidence_ref: "proof".into(), observed_at: std::time::UNIX_EPOCH }], cause: None })
    }
    fn close_tree(&self, request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        Ok(TreeCloseResult { interface_revision: request.interface_revision.clone(), schema_version: request.schema_version, request_id: request.request_id.clone(), scope: request.scope.clone(), reason_code: request.reason_code.clone(), status: TreeCloseStatus::VerifiedDead, tree_id: request.tree.tree_id.clone(), verified_scopes: vec![request.tree.supervision_ref.clone()], unconfirmed_scopes: vec![], exit_code: None, signal: None, pending_operation_id: None })
    }
}
#[test]
fn matching_identity_closes_tree_but_does_not_claim_sandbox_cleanup() {
    let fake = Fake {
        stale: false,
        closes: AtomicUsize::new(0),
    };
    let result = close_started_tree(&fake, &tree(), TreeCloseMode::Cancel, &deadline(1000), "");
    assert!(matches!(result, TreeCloseOutcome::Closed(_)));
    assert_eq!(fake.closes.load(Ordering::SeqCst), 1);
}
#[test]
fn stale_identity_and_expired_budget_do_not_close() {
    let fake = Fake {
        stale: true,
        closes: AtomicUsize::new(0),
    };
    assert!(matches!(
        close_started_tree(&fake, &tree(), TreeCloseMode::Cancel, &deadline(1000), ""),
        TreeCloseOutcome::Unconfirmed
    ));
    assert!(matches!(
        close_started_tree(&fake, &tree(), TreeCloseMode::Cancel, &deadline(0), ""),
        TreeCloseOutcome::Unconfirmed
    ));
    assert_eq!(fake.closes.load(Ordering::SeqCst), 0);
}

#[test]
fn expired_absolute_deadline_does_not_close() {
    let fake = Fake {
        stale: false,
        closes: AtomicUsize::new(0),
    };
    let mut expired = deadline(1000);
    expired.absolute_not_after_utc = Some(std::time::UNIX_EPOCH);
    assert!(matches!(
        close_started_tree(&fake, &tree(), TreeCloseMode::Cancel, &expired, ""),
        TreeCloseOutcome::Unconfirmed
    ));
    assert_eq!(fake.closes.load(Ordering::SeqCst), 0);
}

struct StartedFake {
    inner: Fake,
    close_error: bool,
    descendant_alive: std::sync::atomic::AtomicBool,
}

#[rustfmt::skip]
impl ProcessPort for StartedFake {
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        Ok(ChildHandle { tree: tree(), stdin: Box::new(std::io::sink()), stdout: Box::new(std::io::empty()), stderr: Box::new(std::io::empty()) })
    }
    fn wait_exit(&self, _: &ProcessTreeIdentity, _: &PlatformDeadline) -> Result<Option<ChildExit>, WeftonError> {
        Ok(Some(ChildExit { exit_code: Some(0), signal: None }))
    }
    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, WeftonError> { unreachable!() }
    fn sample_activity(&self, _: &ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> { unreachable!() }
    fn check_fresh_identity(&self, request: &TreeLivenessRequest) -> Result<TreeLivenessResult, WeftonError> { self.inner.check_fresh_identity(request) }
    fn close_tree(&self, request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        if self.close_error {
            return Err(WeftonError { code: wefton_foundation::core_error::ErrorCode::IoError, message: "close failed".into(), details: Default::default() });
        }
        let result = self.inner.close_tree(request)?;
        self.descendant_alive.store(false, Ordering::SeqCst);
        Ok(result)
    }
}

#[rustfmt::skip]
fn started_fake(stale: bool, close_error: bool) -> StartedFake {
    StartedFake { inner: Fake { stale, closes: AtomicUsize::new(0) }, close_error, descendant_alive: std::sync::atomic::AtomicBool::new(true) }
}

#[rustfmt::skip]
fn started_child(fake: &StartedFake) -> ChildHandle {
    let request = ProcessSpawnRequest { controls: wefton_execution_ports::process::SpawnControls::none(), command: "fake".into(), argv: vec![], cwd: Default::default(), environment: Default::default(), deadline: deadline(1000) };
    fake.spawn(&request).expect("scripted spawn")
}

#[test]
#[rustfmt::skip]
fn started_tree_closes_owned_scope() {
    let fake = started_fake(false, false);
    let child = started_child(&fake);
    match check_tree_close_linux::close_after_started(&fake, &child, &deadline(1000), "") {
        TreeCloseOutcome::Closed(result) => {
            assert_eq!(result.tree_id, "tree");
            assert_eq!(result.verified_scopes, vec!["scope"]);
        }
        TreeCloseOutcome::Unconfirmed => panic!("expected verified tree closure"),
    }
    assert_eq!(fake.inner.closes.load(Ordering::SeqCst), 1);
    assert!(!fake.descendant_alive.load(Ordering::SeqCst));
}

#[test]
#[rustfmt::skip]
fn started_tree_stale_identity_is_unconfirmed() {
    let fake = started_fake(true, false);
    let child = started_child(&fake);
    assert!(matches!(check_tree_close_linux::close_after_started(&fake, &child, &deadline(1000), ""), TreeCloseOutcome::Unconfirmed));
    assert_eq!(fake.inner.closes.load(Ordering::SeqCst), 0);
}

#[test]
#[rustfmt::skip]
fn started_tree_close_error_is_unconfirmed() {
    let fake = started_fake(false, true);
    let child = started_child(&fake);
    assert!(matches!(check_tree_close_linux::close_after_started(&fake, &child, &deadline(1000), ""), TreeCloseOutcome::Unconfirmed));
}

#[test]
#[rustfmt::skip]
fn started_tree_expired_deadline_is_unconfirmed() {
    let fake = started_fake(false, false);
    let child = started_child(&fake);
    let mut expired = deadline(1000);
    expired.absolute_not_after_utc = Some(std::time::UNIX_EPOCH);
    assert!(matches!(check_tree_close_linux::close_after_started(&fake, &child, &expired, ""), TreeCloseOutcome::Unconfirmed));
    assert_eq!(fake.inner.closes.load(Ordering::SeqCst), 0);
}

struct UnconfirmedStart {
    inner: StartedFake,
    close_attempts: AtomicUsize,
    spawn_error: bool,
}

#[rustfmt::skip]
impl ProcessPort for UnconfirmedStart {
    fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        if self.spawn_error { return Err(WeftonError { code: wefton_foundation::core_error::ErrorCode::IoError, message: "spawn failed".into(), details: Default::default() }); }
        self.inner.spawn(request)
    }
    fn wait_exit(&self, _: &ProcessTreeIdentity, _: &PlatformDeadline) -> Result<Option<ChildExit>, WeftonError> { Ok(None) }
    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, WeftonError> { unreachable!() }
    fn sample_activity(&self, _: &ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> { unreachable!() }
    fn check_fresh_identity(&self, request: &TreeLivenessRequest) -> Result<TreeLivenessResult, WeftonError> { self.inner.check_fresh_identity(request) }
    fn close_tree(&self, request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        self.close_attempts.fetch_add(1, Ordering::SeqCst);
        self.inner.close_tree(request)
    }
}

#[test]
#[rustfmt::skip]
fn spawn_error_is_cleanup_unconfirmed_without_claimed_closure() {
    use wefton_execution_ports::isolation_backend::CheckSandboxKind;
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let fake = UnconfirmedStart { inner: started_fake(false, false), close_attempts: AtomicUsize::new(0), spawn_error: true };
    let request = ProcessSpawnRequest { controls: wefton_execution_ports::process::SpawnControls::none(), command: "fake".into(), argv: vec![], cwd: Default::default(), environment: Default::default(), deadline: deadline(1000) };
    let result = check_tree_close_linux::spawn_unverified_check(&fake, &request, CheckSandboxKind::Native, "");
    assert!(result.tree.is_none());
    assert!(result.closure.is_none());
    assert!(result.started_at.is_none());
    let error = result.error.expect("uncertain spawn must fail");
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(error.message, "verification cleanup unconfirmed");
    assert_eq!(error.details.get("reason"), Some(&JsonValue::String("verification_cleanup_unconfirmed".into())));
    assert_eq!(fake.close_attempts.load(Ordering::SeqCst), 0);
}

#[test]
#[rustfmt::skip]
fn unconfirmed_start_attempts_closure_but_remains_unconfirmed() {
    let fake = UnconfirmedStart { inner: started_fake(false, false), close_attempts: AtomicUsize::new(0), spawn_error: false };
    let request = ProcessSpawnRequest { controls: wefton_execution_ports::process::SpawnControls::none(), command: "fake".into(), argv: vec![], cwd: Default::default(), environment: Default::default(), deadline: deadline(1000) };
    let result = check_tree_close_linux::spawn_unverified_check(&fake, &request, wefton_execution_ports::isolation_backend::CheckSandboxKind::Native, "");
    assert_eq!(result.error.unwrap().message, "verification cleanup unconfirmed");
    assert_eq!(result.tree.unwrap().tree_id, "tree");
    assert!(result.closure.is_none());
    assert_eq!(fake.close_attempts.load(Ordering::SeqCst), 1);
    assert!(!fake.inner.descendant_alive.load(Ordering::SeqCst));
}

#[test]
#[rustfmt::skip]
fn unconfirmed_start_with_failed_close_stays_unconfirmed() {
    let fake = UnconfirmedStart { inner: started_fake(false, true), close_attempts: AtomicUsize::new(0), spawn_error: false };
    let request = ProcessSpawnRequest { controls: wefton_execution_ports::process::SpawnControls::none(), command: "fake".into(), argv: vec![], cwd: Default::default(), environment: Default::default(), deadline: deadline(1000) };
    let result = check_tree_close_linux::spawn_unverified_check(&fake, &request, wefton_execution_ports::isolation_backend::CheckSandboxKind::Native, "");
    assert_eq!(result.error.unwrap().message, "verification cleanup unconfirmed");
    assert_eq!(result.tree.unwrap().tree_id, "tree");
    assert!(result.closure.is_none());
    assert_eq!(fake.close_attempts.load(Ordering::SeqCst), 1);
    assert!(fake.inner.descendant_alive.load(Ordering::SeqCst));
}

#[test]
#[rustfmt::skip]
fn bounded_delivery_rejects_combined_output_over_cap() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let mut chunks = Vec::new();
    let mut sink = |stderr: bool, bytes: &[u8]| { chunks.push((stderr, bytes.to_vec())); Ok(()) };
    {
        let mut bounded = check_supervision::bounded_delivery(&mut sink, 3);
        bounded(false, b"ab").unwrap();
        bounded(true, b"c").unwrap();
        let error = bounded(false, b"d").expect_err("overflow must fail closed");
        assert_eq!(error.code, ErrorCode::IoError);
        assert_eq!(error.message, "verification backend failed");
        assert_eq!(error.details.get("reason"), Some(&JsonValue::String("verification_backend_failed".into())));
        assert_eq!(bounded(false, b"").unwrap_err().message, "verification backend failed");
    }
    assert_eq!(chunks, vec![(false, b"ab".to_vec()), (true, b"c".to_vec())]);
}

#[derive(Default)]
struct ReadClock(std::sync::Arc<std::sync::atomic::AtomicU64>);
#[rustfmt::skip]
impl wefton_execution_ports::clock::ClockPort for ReadClock {
    fn now(&self) -> std::time::SystemTime { std::time::UNIX_EPOCH + std::time::Duration::from_millis(self.0.load(Ordering::SeqCst)) }
    fn sleep(&self, ms: u64) { self.0.fetch_add(ms, Ordering::SeqCst); }
    fn elapsed_origin(&self) -> Box<dyn Fn() -> std::time::Duration + Send + Sync> { let time = self.0.clone(); let start = time.load(Ordering::SeqCst); Box::new(move || std::time::Duration::from_millis(time.load(Ordering::SeqCst) - start)) }
    fn reconcile_clock(&self, _: &wefton_contracts::platform_policy_records::OperationClock) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> { unreachable!() }
}

struct ReadScript {
    clock: ReadClock,
    process: Fake,
}
#[rustfmt::skip]
impl check_supervision::CheckLaunch for ReadScript {
    fn launch(&mut self, _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest) -> Result<check_supervision::Launch, WeftonError> { Ok(check_supervision::Launch::Started { kind: wefton_execution_ports::isolation_backend::CheckSandboxKind::Native, tree: tree() }) }
    fn poll_output(&mut self, slice: std::time::Duration) -> Result<check_supervision::Event, WeftonError> { wefton_execution_ports::clock::ClockPort::sleep(&self.clock, slice.as_millis() as u64); Ok(check_supervision::Event::Idle) }
    fn poll_close(&mut self, tree: &ProcessTreeIdentity, mode: TreeCloseMode, _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest, _: std::time::Duration) -> Option<TreeCloseResult> {
        match close_started_tree(&self.process, tree, mode, &deadline(1000), "") {
            TreeCloseOutcome::Closed(mut result) => { result.verified_scopes.push(tree.tree_id.clone()); Some(*result) },
            TreeCloseOutcome::Unconfirmed => Some(self.pending_close(tree)),
        }
    }
    fn pending_close(&mut self, tree: &ProcessTreeIdentity) -> TreeCloseResult {
        TreeCloseResult { interface_revision: tree.interface_revision.clone(), schema_version: tree.schema_version, request_id: tree.request_id.clone(), scope: tree.scope.clone(), reason_code: tree.reason_code.clone(), status: TreeCloseStatus::CleanupUnconfirmed, tree_id: tree.tree_id.clone(), verified_scopes: vec![], unconfirmed_scopes: vec![tree.supervision_ref.clone()], exit_code: None, signal: None, pending_operation_id: Some("pending".into()) }
    }
}
#[rustfmt::skip]
fn read_request() -> wefton_execution_ports::isolation_backend::CheckExecutionRequest {
    wefton_execution_ports::isolation_backend::CheckExecutionRequest { project_id: "project-fixture".into(), space_id: "space-fixture".into(), task_id: "task-fixture".into(), run_id: "run-fixture".into(), limits: Some(wefton_execution_ports::isolation_backend::CheckScopeBudget { memory: "2g".into(), processes: 256, cpu_cores: 1.0, cpu_shared: true, cpu_pool_required: false, launch_timeout_ms: 10_000, data_dir: "/data-test".into(), cpu_pool_bp: 60000, cpu_scope_cap_bp: None, cpu_weight: 17, cpu_seconds: 300, scratch_bytes: 536870912, wall_ms: 300000, raise: wefton_execution_ports::isolation_backend::CheckLimitRaises { wall: wefton_execution_ports::isolation_backend::CheckLimitRaise { own: true, key: "wall_s" }, cpu: wefton_execution_ports::isolation_backend::CheckLimitRaise { own: true, key: "cpu_s" }, memory: wefton_execution_ports::isolation_backend::CheckLimitRaise { own: true, key: "memory" }, processes: wefton_execution_ports::isolation_backend::CheckLimitRaise { own: true, key: "processes" }, write: wefton_execution_ports::isolation_backend::CheckLimitRaise { own: true, key: "write" }, cores: wefton_execution_ports::isolation_backend::CheckLimitRaise { own: false, key: "cpu.total" } }, role: "worker".into() }), check_limits: None, kind: wefton_execution_ports::isolation_backend::CheckSandboxKind::Native, sandbox: wefton_foundation::core_error::JsonValue::Null, copy_path: "/copy".into(), cwd: ".".into(), argv: vec!["fake".into()], work_read_write: false, deadline: PlatformDeadline { absolute_not_after_utc: Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(10)), ..deadline(1000) }, cancel_ref: Some("cancel".into()), output_cap_bytes: 8, cancel_slice_ms: 10, cleanup_timeout: std::time::Duration::from_millis(100) }
}
#[rustfmt::skip]
fn read_script(stale: bool) -> ReadScript { ReadScript { clock: ReadClock::default(), process: Fake { stale, closes: AtomicUsize::new(0) } } }

#[test]
#[rustfmt::skip]
fn scripted_deadline_during_read_attempts_tree_close() {
    let mut fake = read_script(false);
    let clock = ReadClock(fake.clock.0.clone());
    let result = check_supervision::supervise(&mut fake, &read_request(), &clock, &|| Ok(false), &mut |_, _| Ok(())).unwrap();
    assert!(result.timed_out);
    assert!(!result.cancelled);
    assert_eq!(fake.process.closes.load(Ordering::SeqCst), 1);
    assert_eq!(result.closure.unwrap().status, TreeCloseStatus::VerifiedDead);
}

#[test]
#[rustfmt::skip]
fn scripted_cancel_attempts_tree_close_and_reports_unconfirmed_failure() {
    for stale in [false, true] {
        let mut fake = read_script(stale);
        let clock = ReadClock(fake.clock.0.clone());
        let calls = std::cell::Cell::new(0);
        let cancel = || { calls.set(calls.get() + 1); Ok(calls.get() > 1) };
        let result = check_supervision::supervise(&mut fake, &read_request(), &clock, &cancel, &mut |_, _| Ok(())).unwrap();
        assert!(result.cancelled);
        assert!(!result.timed_out);
        if stale {
            assert_eq!(fake.process.closes.load(Ordering::SeqCst), 0);
            assert_eq!(result.closure.unwrap().status, TreeCloseStatus::CleanupUnconfirmed);
            assert_eq!(result.error.unwrap().message, "verification cleanup unconfirmed");
        } else {
            assert_eq!(fake.process.closes.load(Ordering::SeqCst), 1);
            assert_eq!(result.closure.unwrap().status, TreeCloseStatus::VerifiedDead);
            assert!(result.error.is_none());
        }
    }
}

#[rustfmt::skip]
struct AdapterReader { started: std::sync::Arc<std::sync::atomic::AtomicBool>, clock: ReadClock, expire: bool, release: std::sync::mpsc::Receiver<()> }
#[rustfmt::skip]
impl std::io::Read for AdapterReader {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        self.started.store(true, Ordering::SeqCst);
        if self.expire { self.clock.0.store(20, Ordering::SeqCst); }
        let _ = self.release.recv(); Ok(0)
    }
}
#[rustfmt::skip]
struct AdapterProcess { base: StartedFake, reader: std::sync::Mutex<Option<AdapterReader>>, release: std::sync::mpsc::Sender<()>, attempts: AtomicUsize }
#[rustfmt::skip]
impl ProcessPort for AdapterProcess {
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        let stdout: Box<dyn std::io::Read + Send> = match self.reader.lock().unwrap().take() { Some(reader) => Box::new(reader), None => Box::new(std::io::Cursor::new(vec![b'x'; 9])) };
        Ok(ChildHandle { tree: tree(), stdin: Box::new(std::io::sink()), stdout, stderr: Box::new(std::io::empty()) })
    }
    fn wait_exit(&self, t: &ProcessTreeIdentity, d: &PlatformDeadline) -> Result<Option<ChildExit>, WeftonError> { self.base.wait_exit(t, d) }
    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, WeftonError> { unreachable!() }
    fn sample_activity(&self, _: &ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> { unreachable!() }
    fn check_fresh_identity(&self, r: &TreeLivenessRequest) -> Result<TreeLivenessResult, WeftonError> { self.base.check_fresh_identity(r) }
    fn close_tree(&self, r: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> { self.attempts.fetch_add(1, Ordering::SeqCst); let _ = self.release.send(()); self.base.close_tree(r) }
}
#[rustfmt::skip]
fn adapter_result(mode: u8, failed_close: bool) -> wefton_execution_ports::isolation_backend::CheckExecutionResult {
    let (tx, rx) = std::sync::mpsc::channel();
    let clock = ReadClock::default(); let started = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = (mode != 0).then(|| AdapterReader { started: started.clone(), clock: ReadClock(clock.0.clone()), expire: mode == 1, release: rx });
    let process = AdapterProcess { base: started_fake(false, failed_close), reader: std::sync::Mutex::new(reader), release: tx, attempts: AtomicUsize::new(0) };
    let request = read_request();
    let spawn = ProcessSpawnRequest { controls: wefton_execution_ports::process::SpawnControls::none(), command: "fake".into(), argv: vec![], cwd: ".".into(), environment: Default::default(), deadline: request.deadline.clone() };
    let mut delivered = 0;
    let result = check_tree_close_linux::spawn_check_with_io(&process, &spawn, &request, &clock, &|| Ok(mode == 2 && started.load(Ordering::SeqCst)), &mut |_, bytes| { delivered += bytes.len(); Ok(()) });
    assert_eq!(process.attempts.load(Ordering::SeqCst), 1);
    assert!(result.closure.is_none());
    assert_eq!(result.tree.as_ref().unwrap().tree_id, "tree");
    assert_eq!(delivered, 0);
    result
}
#[test]
#[rustfmt::skip]
fn adapter_cap_deadline_cancel_and_unconfirmed_cleanup() {
    let result = adapter_result(0, false); let error = result.error.unwrap();
    assert_eq!(error.code, wefton_foundation::core_error::ErrorCode::IoError);
    assert_eq!(error.message, "verification backend failed");
    assert_eq!(error.details["reason"], wefton_foundation::core_error::JsonValue::String("verification_backend_failed".into()));
    let timed = adapter_result(1, false); assert!(timed.timed_out); assert!(!timed.cancelled);
    let cancelled = adapter_result(2, false); assert!(cancelled.cancelled); assert!(!cancelled.timed_out);
    let unconfirmed = adapter_result(2, true); assert!(unconfirmed.cancelled);
    let error = unconfirmed.error.unwrap(); assert_eq!(error.message, "verification cleanup unconfirmed");
    assert_eq!(error.details["reason"], wefton_foundation::core_error::JsonValue::String("verification_cleanup_unconfirmed".into()));
}

#[test]
#[rustfmt::skip]
fn owned_uncertain_spawn_fails_closed_without_claiming_a_tree() {
    struct Uncertain;
    impl ProcessPort for Uncertain {
        fn spawn_owned(&self, _: &ProcessSpawnRequest) -> wefton_execution_ports::process::SpawnOutcome {
            wefton_execution_ports::process::SpawnOutcome::Uncertain { token: wefton_execution_ports::process::SpawnReconcileToken("token".into()), root_pid: Some(42) }
        }
        fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> { panic!("must use owned spawn") }
        fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, WeftonError> { unreachable!() }
        fn wait_exit(&self, _: &ProcessTreeIdentity, _: &PlatformDeadline) -> Result<Option<ChildExit>, WeftonError> { unreachable!() }
        fn sample_activity(&self, _: &ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> { unreachable!() }
        fn check_fresh_identity(&self, _: &TreeLivenessRequest) -> Result<TreeLivenessResult, WeftonError> { unreachable!() }
        fn close_tree(&self, _: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> { unreachable!() }
    }
    let request = ProcessSpawnRequest { controls: wefton_execution_ports::process::SpawnControls::none(), command: "fake".into(), argv: vec![], cwd: Default::default(), environment: Default::default(), deadline: deadline(1000) };
    let result = check_tree_close_linux::spawn_unverified_check(&Uncertain, &request, wefton_execution_ports::isolation_backend::CheckSandboxKind::Native, "");
    assert_eq!(result.error.unwrap().message, "verification cleanup unconfirmed");
    assert!(result.tree.is_none());
    assert!(result.closure.is_none());
}

#[test]
fn unresolved_spawn_preserves_token_for_recovery() {
    use wefton_execution_ports::process::{SpawnOutcome, SpawnReconcileToken};
    use wefton_foundation::core_error::JsonValue;
    let result = check_tree_close_linux::unresolved_spawn(
        wefton_execution_ports::isolation_backend::CheckSandboxKind::Native,
        SpawnOutcome::Uncertain {
            token: SpawnReconcileToken("retained".into()),
            root_pid: Some(42),
        },
    );
    let error = result.error.unwrap();
    assert_eq!(
        error.details.get("spawn_reconcile_token"),
        Some(&JsonValue::String("retained".into()))
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "verification_cleanup_unconfirmed".into()
        ))
    );
    assert!(result.tree.is_none());
}
