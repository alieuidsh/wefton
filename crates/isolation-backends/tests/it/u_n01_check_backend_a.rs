#[path = "../../src/check_supervision.rs"]
mod check_supervision;
use check_supervision::*;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, SystemTime};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseMode, TreeCloseResult,
    TreeCloseStatus,
};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::isolation_backend::{CheckExecutionRequest, CheckSandboxKind};
use wefton_execution_ports::process::ChildExit;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[derive(Default)]
struct Clock(Arc<AtomicU64>);
#[rustfmt::skip]
impl ClockPort for Clock {
    fn now(&self) -> SystemTime { SystemTime::UNIX_EPOCH + Duration::from_millis(self.0.load(Ordering::SeqCst)) }
    fn sleep(&self, ms: u64) { self.0.fetch_add(ms, Ordering::SeqCst); }
    fn elapsed_origin(&self) -> Box<dyn Fn() -> Duration + Send + Sync> {
        let time = self.0.clone(); let start = time.load(Ordering::SeqCst);
        Box::new(move || Duration::from_millis(time.load(Ordering::SeqCst) - start))
    }
    fn reconcile_clock(&self, _: &wefton_contracts::platform_policy_records::OperationClock) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> { unreachable!() }
}
#[rustfmt::skip]
fn scope() -> PlatformScope { PlatformScope { os: "test".into(), user_identity: "u".into(), data_dir_identity: "d".into(), project_id: None } }
#[rustfmt::skip]
fn tree() -> ProcessTreeIdentity {
    ProcessTreeIdentity { interface_revision: "r".into(), schema_version: 1, request_id: "q".into(), scope: scope(), reason_code: "verify".into(), tree_id: "t".into(), work_identity_ref: "w".into(), owner_epoch: 1, boot_identity: "b".into(), root_pid: 1, root_start_identity: "s".into(), supervision_ref: "v".into(), supervision_mechanism: SupervisionMechanism::ProcessGroup, assignment_status: AssignmentStatus::Verified, mechanism_evidence_ref: "e".into(), lifecycle_claim_ref: "c".into(), backend_invocation_id: "i".into(), launch_version_ref: "l".into(), created_at: SystemTime::UNIX_EPOCH, last_verified_at: SystemTime::UNIX_EPOCH }
}
#[rustfmt::skip]
fn closure(status: TreeCloseStatus) -> TreeCloseResult {
    TreeCloseResult { interface_revision: "r".into(), schema_version: 1, request_id: "q".into(), scope: scope(), reason_code: "verify".into(), status, tree_id: "t".into(), verified_scopes: vec!["t".into()], unconfirmed_scopes: vec![], exit_code: None, signal: None, pending_operation_id: Some("pending".into()) }
}
#[rustfmt::skip]
fn request() -> CheckExecutionRequest {
    CheckExecutionRequest { project_id: "project-fixture".into(), space_id: "space-fixture".into(), task_id: "task-fixture".into(), run_id: "run-fixture".into(), limits: None, check_limits: None, kind: CheckSandboxKind::Native, sandbox: JsonValue::Null, copy_path: "/copy".into(), cwd: ".".into(), argv: vec!["node".into(), "verify.js".into(), "--label".into(), "space value".into()], work_read_write: false, deadline: PlatformDeadline { operation_id: "verify-probe".into(), phase: "verify".into(), remaining_ms: 10_000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed }, cancel_ref: Some("cancel-a".into()), output_cap_bytes: 1_048_576, cancel_slice_ms: 50, cleanup_timeout: Duration::from_millis(1_000) }
}
fn error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "observer".into(),
        details: Default::default(),
    }
}
#[derive(Default)]
#[rustfmt::skip]
struct Fake {
    clock: Clock, argv: Vec<String>, cwd: std::path::PathBuf, launches: usize,
    bytes_left: usize, offset: usize, ends: usize, max_chunk: usize, max_queue: usize,
    silent: bool, read_error: bool, refusals: usize, holds: bool, launch_ms: u64, uncertain: bool, mismatch: bool, drain_blocked: bool, modes: Vec<TreeCloseMode>,
}
#[rustfmt::skip]
impl CheckLaunch for Fake {
    fn refuse_unstarted(&mut self, _: Option<WeftonError>) -> Option<WeftonError> {
        self.refusals += 1;
        self.holds.then(error)
    }
    fn launch(&mut self, r: &CheckExecutionRequest) -> Result<Launch, WeftonError> {
        self.launches += 1; self.clock.sleep(self.launch_ms); self.argv = r.argv.clone(); self.cwd = r.cwd.clone();
        if self.uncertain { Ok(Launch::Uncertain { kind: CheckSandboxKind::Native, tree: tree(), closure: Box::new(closure(TreeCloseStatus::CleanupUnconfirmed)), error: error() }) }
        else { Ok(Launch::Started { kind: if self.mismatch { CheckSandboxKind::Container } else { CheckSandboxKind::Native }, tree: tree() }) }
    }
    fn poll_output(&mut self, slice: Duration) -> Result<Event, WeftonError> {
        if self.read_error { return Err(error()); }
        if self.silent { self.clock.sleep(slice.as_millis() as u64); return Ok(Event::Idle); }
        if self.bytes_left > 0 {
            let len = self.bytes_left.min(CHECK_CHUNK_BYTES); self.bytes_left -= len;
            let stderr = self.offset % 2 == 1; self.offset += 1;
            self.max_chunk = self.max_chunk.max(len); self.max_queue = self.max_queue.max(1);
            return Ok(Event::Data { stderr, bytes: Box::new([b'x'; CHECK_CHUNK_BYTES]), len });
        }
        if self.ends == 2 { return Ok(Event::Exit(ChildExit { exit_code: Some(0), signal: None })); }
        self.ends += 1;
        Ok(Event::Eof(self.ends == 2))
    }
    fn poll_close(&mut self, _: &ProcessTreeIdentity, mode: TreeCloseMode, _: &CheckExecutionRequest, slice: Duration) -> Option<TreeCloseResult> {
        self.modes.push(mode.clone());
        if self.drain_blocked && mode == TreeCloseMode::Drain { self.clock.sleep(slice.as_millis() as u64); None }
        else { Some(closure(TreeCloseStatus::VerifiedDead)) }
    }
    fn pending_close(&mut self, _: &ProcessTreeIdentity) -> TreeCloseResult { closure(TreeCloseStatus::CleanupUnconfirmed) }
}

#[test]
fn argv_cwd_and_ordered_chunks() {
    let mut fake = Fake {
        bytes_left: CHECK_CHUNK_BYTES * 2 + 1,
        ..Default::default()
    };
    let mut chunks = Vec::new();
    let result = supervise(
        &mut fake,
        &request(),
        &Clock::default(),
        &|| Ok(false),
        &mut |e, b| {
            chunks.push((e, b.len(), b[0]));
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(fake.launches, 1);
    assert_eq!(fake.argv, request().argv);
    assert_eq!(fake.cwd, request().cwd);
    assert_eq!(
        chunks,
        vec![(false, 4096, b'x'), (true, 4096, b'x'), (false, 1, b'x')]
    );
    assert_eq!(fake.ends, 2);
    assert!(result.error.is_none());
    assert_eq!(
        result.exit.as_ref().and_then(|exit| exit.exit_code),
        Some(0)
    );
    assert_eq!(
        result.closure.unwrap().status,
        TreeCloseStatus::VerifiedDead
    );
}
#[test]
fn cap_and_queue_bounds() {
    for n in [1_048_576, 1_048_577] {
        let mut fake = Fake {
            bytes_left: n,
            ..Default::default()
        };
        let mut received = 0;
        let result = supervise(
            &mut fake,
            &request(),
            &Clock::default(),
            &|| Ok(false),
            &mut |_, b| {
                received += b.len();
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(received, n);
        assert_eq!(fake.ends, 2);
        assert_eq!(fake.max_chunk, CHECK_CHUNK_BYTES);
        assert_eq!(fake.max_queue, CHECK_QUEUE_SLOTS);
        assert!(!result.cancelled);
        assert!(!result.timed_out);
        assert!(result.error.is_none());
    }
}
#[test]
fn deadline_and_cancel_during_read_and_drain() {
    let mut fake = Fake {
        silent: true,
        ..Default::default()
    };
    let mut r = request();
    r.deadline.remaining_ms = 120;
    let clock = Clock(fake.clock.0.clone());
    let result = supervise(&mut fake, &r, &clock, &|| Ok(false), &mut |_, _| Ok(())).unwrap();
    assert!(result.timed_out);
    assert_eq!(
        clock.now(),
        SystemTime::UNIX_EPOCH + Duration::from_millis(120)
    );
    assert_eq!(fake.modes, vec![TreeCloseMode::Cancel]);
    for drain in [false, true] {
        let mut fake = Fake {
            silent: !drain,
            drain_blocked: drain,
            ..Default::default()
        };
        let clock = Clock(fake.clock.0.clone());
        let result = supervise(
            &mut fake,
            &request(),
            &clock,
            &|| Ok(clock.0.load(Ordering::SeqCst) >= 20),
            &mut |_, _| Ok(()),
        )
        .unwrap();
        assert!(result.cancelled);
        assert!(!result.timed_out);
        assert_eq!(
            clock.now(),
            SystemTime::UNIX_EPOCH + Duration::from_millis(50)
        );
        assert_eq!(fake.modes.last(), Some(&TreeCloseMode::Cancel));
    }
}
#[test]
fn observer_and_read_errors_close_tree() {
    for read in [false, true] {
        let mut fake = Fake {
            read_error: read,
            ..Default::default()
        };
        let calls = std::cell::Cell::new(0);
        let result = supervise(
            &mut fake,
            &request(),
            &Clock::default(),
            &|| {
                calls.set(calls.get() + 1);
                if !read && calls.get() > 1 {
                    Err(error())
                } else {
                    Ok(false)
                }
            },
            &mut |_, _| Ok(()),
        )
        .unwrap();
        assert_eq!(fake.modes, vec![TreeCloseMode::Cancel]);
        let error = result.error.unwrap();
        assert_eq!(error.code, ErrorCode::IoError);
        assert_eq!(error.message, "observer");
        assert!(!result.timed_out);
        assert_eq!(
            result.closure.unwrap().status,
            TreeCloseStatus::VerifiedDead
        );
        assert!(result.tree.is_some());
    }
}
#[test]
fn result_shapes_preserve_uncertain_ownership() {
    let mut fake = Fake::default();
    let cancelled = supervise(
        &mut fake,
        &request(),
        &Clock::default(),
        &|| Ok(true),
        &mut |_, _| Ok(()),
    )
    .unwrap();
    assert!(cancelled.cancelled);
    assert!(cancelled.started_at.is_none());
    assert!(cancelled.tree.is_none());
    assert!(cancelled.closure.is_none());
    assert!(cancelled.exit.is_none());
    assert!(cancelled.error.is_none());
    assert_eq!(fake.launches, 0);
    fake.uncertain = true;
    let uncertain = supervise(
        &mut fake,
        &request(),
        &Clock::default(),
        &|| Ok(false),
        &mut |_, _| Ok(()),
    )
    .unwrap();
    assert!(uncertain.started_at.is_none());
    assert_eq!(uncertain.tree.unwrap().tree_id, "t");
    assert_eq!(
        uncertain.closure.unwrap().pending_operation_id.as_deref(),
        Some("pending")
    );
    assert!(uncertain.error.is_some());
    assert!(!uncertain.cancelled);
    assert!(!uncertain.timed_out);
    assert_eq!(fake.launches, 1);
    let mut wrong = Fake {
        mismatch: true,
        ..Default::default()
    };
    let result = supervise(
        &mut wrong,
        &request(),
        &Clock::default(),
        &|| Ok(false),
        &mut |_, _| Ok(()),
    )
    .unwrap();
    assert_eq!(result.kind, CheckSandboxKind::Container);
    assert_eq!(result.error.unwrap().code, ErrorCode::IoError);
    assert_eq!(wrong.modes, vec![TreeCloseMode::Cancel]);
}

#[test]
fn a_cancel_before_launch_is_refused_through_the_launch() {
    let mut fake = Fake {
        holds: true,
        ..Default::default()
    };
    let result = supervise(
        &mut fake,
        &request(),
        &Clock::default(),
        &|| Ok(true),
        &mut |_, _| Ok(()),
    );
    assert!(result.is_err());
    assert_eq!((fake.refusals, fake.launches), (1, 0));
}

/// A supervised run on a clock that the fake moves.
fn timed(mut fake: Fake) -> wefton_execution_ports::isolation_backend::CheckExecutionResult {
    let clock = Clock(fake.clock.0.clone());
    supervise(&mut fake, &request(), &clock, &|| Ok(false), &mut |_, _| {
        Ok(())
    })
    .unwrap()
}

#[test]
fn starting_the_sandbox_does_not_use_up_the_checks_limit() {
    let result = timed(Fake {
        launch_ms: request().deadline.remaining_ms * 2,
        ..Default::default()
    });
    assert!(!result.timed_out);
    assert_eq!(result.exit.and_then(|exit| exit.exit_code), Some(0));
}

#[test]
fn a_command_that_ended_in_time_is_not_timed_out_by_a_slow_close() {
    let result = timed(Fake {
        drain_blocked: true,
        ..Default::default()
    });
    assert!(!result.timed_out);
    assert_eq!(result.exit.and_then(|exit| exit.exit_code), Some(0));
    assert!(result.error.is_none(), "{:?}", result.error);
}
