use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};
use wefton_contracts::platform_records::{
    self as records, ClockEvidence, PlatformDeadline, PlatformScope,
};
use wefton_contracts::platform_tree_records::{
    self as tree, AssignmentStatus, SupervisionMechanism, TreeCloseStatus,
};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::isolation_backend::{
    BoundedExecResult, CheckExecutionRequest, CheckExecutionResult, CheckSandboxKind,
    IsolationBackend, NetworkApplyResult,
};
use wefton_execution_ports::process::ChildExit;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn request() -> CheckExecutionRequest {
    CheckExecutionRequest {
        project_id: "project-fixture".into(),
        space_id: "space-fixture".into(),
        task_id: "task-fixture".into(),
        run_id: "run-fixture".into(),
        limits: None,
        check_limits: None,
        kind: CheckSandboxKind::Native,
        sandbox: JsonValue::Object(BTreeMap::from([(
            "kind".into(),
            JsonValue::String("native".into()),
        )])),
        copy_path: "copy".into(),
        cwd: "subdir".into(),
        argv: vec!["check".into()],
        work_read_write: true,
        deadline: PlatformDeadline {
            operation_id: "verify-probe".into(),
            phase: "verify".into(),
            remaining_ms: 500,
            absolute_not_after_utc: Some(SystemTime::UNIX_EPOCH),
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: Some("cancel".into()),
        output_cap_bytes: 1024,
        cancel_slice_ms: 50,
        cleanup_timeout: Duration::from_secs(1),
    }
}

#[test]
fn check_kind_construction() {
    assert_eq!(
        [CheckSandboxKind::Native, CheckSandboxKind::Container],
        [CheckSandboxKind::Native, CheckSandboxKind::Container]
    );
}

struct ComparableRequest(CheckExecutionRequest);
impl std::fmt::Debug for ComparableRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CheckExecutionRequest")
    }
}
impl PartialEq for ComparableRequest {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
#[test]
fn check_request_construction() {
    let value = request();
    assert!(
        ComparableRequest(value)
            == ComparableRequest(CheckExecutionRequest {
                project_id: "project-fixture".into(),
                space_id: "space-fixture".into(),
                task_id: "task-fixture".into(),
                run_id: "run-fixture".into(),
                limits: None,
                check_limits: None,
                kind: CheckSandboxKind::Native,
                sandbox: JsonValue::Object(BTreeMap::from([(
                    "kind".into(),
                    JsonValue::String("native".into())
                )])),
                copy_path: "copy".into(),
                cwd: "subdir".into(),
                argv: vec!["check".into()],
                work_read_write: true,
                deadline: PlatformDeadline {
                    operation_id: "verify-probe".into(),
                    phase: "verify".into(),
                    remaining_ms: 500,
                    absolute_not_after_utc: Some(SystemTime::UNIX_EPOCH),
                    clock_evidence: ClockEvidence::Unconfirmed
                },
                cancel_ref: Some("cancel".into()),
                output_cap_bytes: 1024,
                cancel_slice_ms: 50,
                cleanup_timeout: Duration::from_secs(1),
            }),
        "check request keeps every specified field"
    );
}

fn scope() -> PlatformScope {
    PlatformScope {
        os: "test".into(),
        user_identity: "user".into(),
        data_dir_identity: "data".into(),
        project_id: Some("project".into()),
    }
}

fn result() -> CheckExecutionResult {
    CheckExecutionResult {
        facts: None,
        applied: None,
        kind: CheckSandboxKind::Container,
        started_at: Some(SystemTime::UNIX_EPOCH),
        tree: Some(tree::ProcessTreeIdentity {
            interface_revision: "revision".into(),
            schema_version: 1,
            request_id: "request".into(),
            scope: scope(),
            reason_code: "reason".into(),
            tree_id: "tree".into(),
            work_identity_ref: "work".into(),
            owner_epoch: 1,
            boot_identity: "boot".into(),
            root_pid: 1,
            root_start_identity: "start".into(),
            supervision_ref: "supervision".into(),
            supervision_mechanism: SupervisionMechanism::ProcessGroup,
            assignment_status: AssignmentStatus::Verified,
            mechanism_evidence_ref: "evidence".into(),
            lifecycle_claim_ref: "claim".into(),
            backend_invocation_id: "invocation".into(),
            launch_version_ref: "version".into(),
            created_at: SystemTime::UNIX_EPOCH,
            last_verified_at: SystemTime::UNIX_EPOCH,
        }),
        closure: Some(tree::TreeCloseResult {
            interface_revision: "revision".into(),
            schema_version: 1,
            request_id: "request".into(),
            scope: scope(),
            reason_code: "reason".into(),
            status: TreeCloseStatus::VerifiedDead,
            tree_id: "tree".into(),
            verified_scopes: vec!["scope".into()],
            unconfirmed_scopes: vec![],
            exit_code: Some(0),
            signal: Some("signal".into()),
            pending_operation_id: Some("pending".into()),
        }),
        exit: Some(ChildExit {
            exit_code: Some(0),
            signal: Some("signal".into()),
        }),
        timed_out: true,
        cancelled: true,
        error: Some(WeftonError {
            code: ErrorCode::Unsupported,
            message: "error".into(),
            details: BTreeMap::new(),
        }),
    }
}

struct ComparableResult(CheckExecutionResult);
impl std::fmt::Debug for ComparableResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CheckExecutionResult")
    }
}
impl PartialEq for ComparableResult {
    fn eq(&self, other: &Self) -> bool {
        let a = &self.0;
        let b = &other.0;
        a.kind == b.kind
            && a.started_at == b.started_at
            && a.tree == b.tree
            && a.closure == b.closure
            && a.exit.as_ref().map(|x| (&x.exit_code, &x.signal))
                == b.exit.as_ref().map(|x| (&x.exit_code, &x.signal))
            && a.timed_out == b.timed_out
            && a.cancelled == b.cancelled
            && a.error == b.error
    }
}
#[test]
fn check_result_construction() {
    assert!(
        ComparableResult(result())
            == ComparableResult(CheckExecutionResult {
                facts: None,
                applied: None,
                kind: CheckSandboxKind::Container,
                started_at: Some(SystemTime::UNIX_EPOCH),
                tree: Some(tree::ProcessTreeIdentity {
                    interface_revision: "revision".into(),
                    schema_version: 1,
                    request_id: "request".into(),
                    scope: scope(),
                    reason_code: "reason".into(),
                    tree_id: "tree".into(),
                    work_identity_ref: "work".into(),
                    owner_epoch: 1,
                    boot_identity: "boot".into(),
                    root_pid: 1,
                    root_start_identity: "start".into(),
                    supervision_ref: "supervision".into(),
                    supervision_mechanism: SupervisionMechanism::ProcessGroup,
                    assignment_status: AssignmentStatus::Verified,
                    mechanism_evidence_ref: "evidence".into(),
                    lifecycle_claim_ref: "claim".into(),
                    backend_invocation_id: "invocation".into(),
                    launch_version_ref: "version".into(),
                    created_at: SystemTime::UNIX_EPOCH,
                    last_verified_at: SystemTime::UNIX_EPOCH,
                }),
                closure: Some(tree::TreeCloseResult {
                    interface_revision: "revision".into(),
                    schema_version: 1,
                    request_id: "request".into(),
                    scope: scope(),
                    reason_code: "reason".into(),
                    status: TreeCloseStatus::VerifiedDead,
                    tree_id: "tree".into(),
                    verified_scopes: vec!["scope".into()],
                    unconfirmed_scopes: vec![],
                    exit_code: Some(0),
                    signal: Some("signal".into()),
                    pending_operation_id: Some("pending".into())
                }),
                exit: Some(ChildExit {
                    exit_code: Some(0),
                    signal: Some("signal".into())
                }),
                timed_out: true,
                cancelled: true,
                error: Some(WeftonError {
                    code: ErrorCode::Unsupported,
                    message: "error".into(),
                    details: BTreeMap::new()
                }),
            }),
        "check result keeps every specified field"
    );
}

struct Fake;
impl IsolationBackend for Fake {
    fn engine_command(
        &self,
        _: &[String],
        _: Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        panic!("unexpected engine command")
    }
    fn probe(
        &self,
        _: &records::BackendProbeRequest,
    ) -> Result<records::BackendProbeResult, WeftonError> {
        panic!("unexpected probe")
    }
    fn spawn(&self, _: &records::BackendSpawnRequest) -> records::BackendLaunchResult {
        panic!("unexpected spawn")
    }
    fn network_apply(
        &self,
        _: &records::NetworkApplyRequest,
    ) -> Result<NetworkApplyResult, WeftonError> {
        panic!("unexpected network")
    }
    fn exec_bounded(
        &self,
        _: &records::BoundedExecRequest,
    ) -> Result<BoundedExecResult, WeftonError> {
        panic!("unexpected exec")
    }
}
struct CountingClock(AtomicUsize);
impl ClockPort for CountingClock {
    fn now(&self) -> SystemTime {
        self.0.fetch_add(1, Ordering::SeqCst);
        SystemTime::UNIX_EPOCH
    }
    fn sleep(&self, _: u64) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected reconcile")
    }
}
#[test]
fn default_check_refuses_without_observation() {
    let clock = CountingClock(AtomicUsize::new(0));
    let cancel_calls = AtomicUsize::new(0);
    let output_calls = AtomicUsize::new(0);
    let cancel = || {
        cancel_calls.fetch_add(1, Ordering::SeqCst);
        Ok(false)
    };
    let mut output = |_: bool, _: &[u8]| {
        output_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    };
    let error = match Fake.run_check(&request(), &clock, &cancel, &mut output) {
        Err(error) => error,
        Ok(_) => panic!("unexpected success"),
    };
    assert!(
        error
            == WeftonError {
                code: ErrorCode::Unsupported,
                message: "sandboxed verification requires a disposable copy".into(),
                details: BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("sandbox_unavailable".into())
                )])
            },
        "default run_check returns the exact E6-CD3-8 refusal"
    );
    assert_eq!(
        (
            clock.0.load(Ordering::SeqCst),
            cancel_calls.load(Ordering::SeqCst),
            output_calls.load(Ordering::SeqCst)
        ),
        (0, 0, 0)
    );
}
