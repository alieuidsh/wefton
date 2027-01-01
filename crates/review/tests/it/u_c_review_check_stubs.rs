use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::{platform_records as pr, platform_tree_records as tr};
use wefton_execution_ports::{
    clock::ClockPort,
    isolation_backend::{self as ib, IsolationBackend},
    process::{self, ProcessPort},
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_review::{
    verify_checks::{CheckDefinition, CheckLimitsSpec},
    verify_exec::{self, CheckIsolation, RunChecksRequest},
};
use wefton_state_ports::filesystem as fs;

#[derive(Default)]
struct Backend(AtomicUsize);
impl IsolationBackend for Backend {
    fn engine_command(
        &self,
        _: &[String],
        _: Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        unreachable!()
    }
    fn probe(&self, _: &pr::BackendProbeRequest) -> Result<pr::BackendProbeResult, WeftonError> {
        unreachable!()
    }
    fn spawn(&self, _: &pr::BackendSpawnRequest) -> pr::BackendLaunchResult {
        unreachable!()
    }
    fn network_apply(
        &self,
        _: &pr::NetworkApplyRequest,
    ) -> Result<ib::NetworkApplyResult, WeftonError> {
        unreachable!()
    }
    fn exec_bounded(
        &self,
        _: &pr::BoundedExecRequest,
    ) -> Result<ib::BoundedExecResult, WeftonError> {
        unreachable!()
    }
    fn run_check(
        &self,
        _: &ib::CheckExecutionRequest,
        _: &dyn ClockPort,
        _: &dyn Fn() -> Result<bool, WeftonError>,
        _: &mut ib::CheckOutputCallback<'_>,
    ) -> Result<ib::CheckExecutionResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "sandboxed verification requires a disposable copy".into(),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("sandbox_unavailable".into()),
            )]),
        })
    }
}
#[derive(Default)]
struct Clock(AtomicUsize);
impl ClockPort for Clock {
    fn now(&self) -> SystemTime {
        self.0
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_add(1))
            .expect("clock count overflow");
        UNIX_EPOCH
    }
    fn sleep(&self, _: u64) {
        unreachable!()
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        unreachable!()
    }
}
fn scope() -> pr::PlatformScope {
    pr::PlatformScope {
        os: String::new(),
        user_identity: String::new(),
        data_dir_identity: String::new(),
        project_id: None,
    }
}
fn tree() -> tr::ProcessTreeIdentity {
    tr::ProcessTreeIdentity {
        interface_revision: String::new(),
        schema_version: 0,
        request_id: String::new(),
        scope: scope(),
        reason_code: String::new(),
        tree_id: String::new(),
        work_identity_ref: String::new(),
        owner_epoch: 0,
        boot_identity: String::new(),
        root_pid: 0,
        root_start_identity: String::new(),
        supervision_ref: String::new(),
        supervision_mechanism: tr::SupervisionMechanism::Job,
        assignment_status: tr::AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: String::new(),
        lifecycle_claim_ref: String::new(),
        backend_invocation_id: String::new(),
        launch_version_ref: String::new(),
        created_at: UNIX_EPOCH,
        last_verified_at: UNIX_EPOCH,
    }
}
struct Process;
impl ProcessPort for Process {
    fn wait_exit(
        &self,
        _: &tr::ProcessTreeIdentity,
        _: &pr::PlatformDeadline,
    ) -> Result<Option<process::ChildExit>, WeftonError> {
        unreachable!()
    }
    fn spawn_detached(
        &self,
        _: &process::ProcessSpawnRequest,
    ) -> Result<tr::ProcessTreeIdentity, WeftonError> {
        unreachable!()
    }
    fn spawn(&self, _: &process::ProcessSpawnRequest) -> Result<process::ChildHandle, WeftonError> {
        Ok(process::ChildHandle {
            tree: tree(),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(std::io::empty()),
            stderr: Box::new(std::io::empty()),
        })
    }
    fn check_fresh_identity(
        &self,
        _: &tr::TreeLivenessRequest,
    ) -> Result<tr::TreeLivenessResult, WeftonError> {
        unreachable!()
    }
    fn sample_activity(
        &self,
        _: &tr::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        unreachable!()
    }
    fn close_tree(
        &self,
        request: &tr::TreeCloseRequest,
    ) -> Result<tr::TreeCloseResult, WeftonError> {
        Ok(tr::TreeCloseResult {
            interface_revision: String::new(),
            schema_version: 0,
            request_id: String::new(),
            scope: request.scope.clone(),
            reason_code: String::new(),
            status: tr::TreeCloseStatus::VerifiedDead,
            tree_id: String::new(),
            verified_scopes: vec![],
            unconfirmed_scopes: vec![],
            exit_code: Some(0),
            signal: None,
            pending_operation_id: None,
        })
    }
}
struct Filesystem;
impl fs::FilesystemPort for Filesystem {
    fn bound_data_root(&self) -> Result<PathBuf, WeftonError> {
        Ok(PathBuf::from("/data"))
    }
    fn allocate_disposable_copy(
        &self,
        _: &fs::AcquisitionRequest,
        _: &Path,
        _: &Path,
    ) -> Result<fs::DisposableCopy, WeftonError> {
        unreachable!()
    }
    fn entry_stat(&self, _: &Path) -> Result<fs::EntryStat, WeftonError> {
        unreachable!()
    }
    fn real_path(&self, path: &Path) -> Result<PathBuf, WeftonError> {
        Ok(path.to_path_buf())
    }
    fn readable_dir(&self, _: &Path) -> Result<bool, WeftonError> {
        Ok(true)
    }
    fn checked_path(&self, _: &Path, _: bool) -> Result<Box<dyn fs::PinnedEntry>, WeftonError> {
        unreachable!()
    }
    fn acquire(
        &self,
        _: &fs::AcquisitionRequest,
    ) -> Result<Box<dyn fs::FilesystemBoundary>, WeftonError> {
        unreachable!()
    }
}
struct Entry;
impl fs::RenameDestination for Entry {}
impl fs::OwnedEntry for Entry {
    fn identity(&self) -> fs::EntryIdentity {
        unreachable!()
    }
    fn write(&mut self, _: &[u8], _: u32) -> Result<(), WeftonError> {
        Ok(())
    }
    fn rename(&mut self, _: &mut dyn fs::RenameDestination) -> Result<(), WeftonError> {
        unreachable!()
    }
    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}
struct Artifact;
impl fs::FilesystemBoundary for Artifact {
    fn identity(&self) -> fs::EntryIdentity {
        unreachable!()
    }
    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        unreachable!()
    }
    fn lease(
        &self,
        _: &Path,
        _: &fs::LeaseOptions,
    ) -> Result<Box<dyn fs::PinnedEntry>, WeftonError> {
        unreachable!()
    }
    fn stat(&self, _: &Path) -> Result<Option<fs::EntryIdentity>, WeftonError> {
        unreachable!()
    }
    fn list(&self, _: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        unreachable!()
    }
    fn read(&self, _: &Path) -> Result<Vec<u8>, WeftonError> {
        unreachable!()
    }
    fn create_file(
        &self,
        _: &Path,
        _: &[u8],
        _: u32,
    ) -> Result<Box<dyn fs::OwnedEntry>, WeftonError> {
        Ok(Box::new(Entry))
    }
    fn create_directory(&self, _: &Path) -> Result<Box<dyn fs::OwnedEntry>, WeftonError> {
        unreachable!()
    }
    fn read_link(&self, _: &Path) -> Result<Option<PathBuf>, WeftonError> {
        unreachable!()
    }
    fn create_symlink(&self, _: &Path, _: &Path, _: bool) -> Result<(), WeftonError> {
        unreachable!()
    }
    fn remove_link(&self, _: &Path) -> Result<(), WeftonError> {
        unreachable!()
    }
    fn remove_tree(&self, _: &Path) -> Result<(), WeftonError> {
        unreachable!()
    }
    fn acquire_owned(
        &self,
        _: &Path,
        _: &fs::EntryIdentity,
        _: &str,
    ) -> Result<Box<dyn fs::OwnedEntry>, WeftonError> {
        unreachable!()
    }
    fn new_child_destination(
        &self,
        _: &Path,
    ) -> Result<Box<dyn fs::RenameDestination>, WeftonError> {
        unreachable!()
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        unreachable!()
    }
}
fn absolute(leaf: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(format!("C:\\tmp\\{leaf}"))
    } else {
        PathBuf::from(format!("/tmp/{leaf}"))
    }
}
fn probe() -> pr::BackendProbeResult {
    pr::BackendProbeResult {
        interface_revision: String::new(),
        schema_version: 0,
        request_id: String::new(),
        scope: scope(),
        reason_code: String::new(),
        status: pr::BackendProbeStatus::Unconfirmed,
        backend_id: String::new(),
        observed_integration: None,
        os_version: None,
        interactive_session: pr::InteractiveSessionStatus::Unconfirmed,
        capabilities: vec![],
        observed_at: UNIX_EPOCH,
        fix_keys: vec![],
    }
}
#[test]
fn native_construction() {
    assert!(
        matches!(CheckIsolation::Native, CheckIsolation::Native),
        "native isolation constructs"
    );
}
#[test]
fn probe_does_not_change_process_evidence() {
    let request = RunChecksRequest {
        hidden: None,
        space_id: "space-fixture".into(),
        root: absolute("verify-root"),
        temp_parent: absolute("verify-temp"),
        cwd: ".".into(),
        commands: vec![CheckDefinition {
            name: "first".into(),
            argv: vec!["node".into(), "one".into()],
            sandbox: false,
            timeout_s: 1,
            limits: CheckLimitsSpec {
                wall_s: 1,
                cpu_s: 1,
                memory: None,
                processes: None,
                write: None,
                measured_ms: None,
            },
        }],
        timeout_ms: 1000,
        log_dir: "fixture-logs".into(),
        allowed_executables: vec!["node".into()],
        sandbox_work_read_write: false,
        data_dir: None,
        project_id: None,
        refs: vec![],
        cancel_ref: None,
        cancel_phase: wefton_review::verify_copy_holds::CheckTaskPhase::Reported,
    };
    let run = |evidence| {
        let executor = verify_exec::check_executor(
            Arc::new(Process),
            Arc::new(Backend::default()),
            Arc::new(Filesystem),
            evidence,
            Arc::new(Artifact),
            absolute("fixture-artifacts"),
            Arc::new(Clock::default()),
        );
        match verify_exec::run_checks(&executor, &request) {
            Ok(rows) => rows,
            Err(_) => panic!("process request refused"),
        }
    };
    let none = run(None);
    let mut some = run(Some(probe()));
    assert_ne!(none[0].run_id, some[0].run_id, "each run has its own id");
    // The probe must not alter the other evidence, while each real run keeps
    // its own identity for check-return deduplication.
    some[0].run_id.clone_from(&none[0].run_id);
    assert!(
        none == some,
        "process evidence matches with or without probe"
    );
    assert!(
        !none[0].run_id.is_empty(),
        "a process run carries its own run id"
    );
    let expected = vec![verify_exec::CheckRunEvidence {
        name: "first".into(),
        argv: vec!["node".into(), "one".into()],
        hidden: None,
        exit_code: Some(0),
        timed_out: false,
        duration_ms: 0,
        log_path: absolute("fixture-artifacts")
            .join("fixture-logs")
            .join("first.log")
            .to_str()
            .unwrap()
            .into(),
        log_sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into(),
        run_id: none[0].run_id.clone(),
        spawn_error: None,
        isolation: CheckIsolation::Process,
        infra_error: false,
        stdout_tail: None,
        stderr_tail: None,
        output_truncated: false,
        source_hash: None,
        applied: None,
        limit: None,
    }];
    assert!(
        none == expected,
        "process evidence matches existing fixture"
    );
}
#[test]
fn explicit_fake_refusal_has_no_effects() {
    let backend = Backend::default();
    let clock = Clock::default();
    let cancel_calls = AtomicUsize::new(0);
    let output_calls = AtomicUsize::new(0);
    let request = ib::CheckExecutionRequest {
        project_id: "project-fixture".into(),
        space_id: "space-fixture".into(),
        task_id: "task-fixture".into(),
        run_id: "run-fixture".into(),
        limits: None,
        check_limits: None,
        kind: ib::CheckSandboxKind::Native,
        sandbox: JsonValue::Null,
        copy_path: PathBuf::new(),
        cwd: PathBuf::new(),
        argv: vec![],
        work_read_write: false,
        deadline: pr::PlatformDeadline {
            operation_id: String::new(),
            phase: String::new(),
            remaining_ms: 1,
            absolute_not_after_utc: None,
            clock_evidence: pr::ClockEvidence::Unconfirmed,
        },
        cancel_ref: None,
        output_cap_bytes: 1,
        cancel_slice_ms: 1,
        cleanup_timeout: Duration::from_secs(1),
    };
    let cancel = || {
        cancel_calls
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_add(1))
            .expect("cancel count overflow");
        Ok(false)
    };
    let mut output = |_: bool, _: &[u8]| {
        output_calls
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_add(1))
            .expect("output count overflow");
        Ok(())
    };
    let error = match backend.run_check(&request, &clock, &cancel, &mut output) {
        Err(error) => error,
        Ok(_) => panic!("expected refusal"),
    };
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(
        error.message == "sandboxed verification requires a disposable copy",
        "refusal message matches"
    );
    assert!(
        error.details
            == BTreeMap::from([(
                "reason".into(),
                JsonValue::String("sandbox_unavailable".into())
            )]),
        "refusal details match"
    );
    assert_eq!(backend.0.load(Ordering::SeqCst), 0);
    assert_eq!(clock.0.load(Ordering::SeqCst), 0);
    assert_eq!(cancel_calls.load(Ordering::SeqCst), 0);
    assert_eq!(output_calls.load(Ordering::SeqCst), 0);
}
