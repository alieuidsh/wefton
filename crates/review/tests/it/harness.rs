use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use wefton_contracts::platform_records as pr;
use wefton_contracts::platform_tree_records as tr;
use wefton_execution_ports::isolation_backend::{
    BoundedExecResult, IsolationBackend, NetworkApplyResult,
};
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_foundation::core_error::WeftonError;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_review::verify_checks::{CheckDefinition, CheckLimitsSpec};
use wefton_review::verify_exec::RunChecksRequest;
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryStat, FilesystemBoundary, FilesystemPort, PinnedEntry,
};

pub struct CaseOnPanic(pub &'static str);

impl Drop for CaseOnPanic {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("failed case {}", self.0);
        }
    }
}

pub fn check_map(name: &str, argv: &[&str]) -> JsonValue {
    let mut def = BTreeMap::new();
    def.insert(
        "argv".into(),
        JsonValue::Array(
            argv.iter()
                .map(|a| JsonValue::String((*a).into()))
                .collect(),
        ),
    );
    let mut checks = BTreeMap::new();
    checks.insert(name.into(), JsonValue::Object(def));
    JsonValue::Object(checks)
}

pub fn abs_host_dir(leaf: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(format!("C:\\tmp\\{leaf}"))
    } else {
        PathBuf::from(format!("/tmp/{leaf}"))
    }
}

pub fn allowed() -> Vec<String> {
    vec!["node".to_string(), "npm".to_string()]
}

#[derive(Default)]
pub struct RecordingProcess {
    pub spawns: AtomicUsize,
    pub closes: AtomicUsize,
    pub fail_read: AtomicBool,
    pub fail_spawn: AtomicBool,
    pub requests: Mutex<Vec<ProcessSpawnRequest>>,
}

struct FaultyOutput;
impl std::io::Read for FaultyOutput {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("fake read failure"))
    }
}

pub fn tree() -> tr::ProcessTreeIdentity {
    tr::ProcessTreeIdentity {
        interface_revision: String::new(),
        schema_version: 0,
        request_id: String::new(),
        scope: pr::PlatformScope {
            os: String::new(),
            user_identity: String::new(),
            data_dir_identity: String::new(),
            project_id: None,
        },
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
        created_at: std::time::UNIX_EPOCH,
        last_verified_at: std::time::UNIX_EPOCH,
    }
}

impl ProcessPort for RecordingProcess {
    fn wait_exit(
        &self,
        _: &tr::ProcessTreeIdentity,
        _: &pr::PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        panic!("unexpected wait")
    }
    fn spawn_detached(
        &self,
        _: &ProcessSpawnRequest,
    ) -> Result<tr::ProcessTreeIdentity, WeftonError> {
        panic!("unexpected detached spawn")
    }
    fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.requests.lock().unwrap().push(request.clone());
        self.spawns.fetch_add(1, Ordering::SeqCst);
        if self.fail_spawn.load(Ordering::SeqCst) {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "fake spawn failure".into(),
                details: BTreeMap::new(),
            });
        }
        Ok(ChildHandle {
            tree: tree(),
            stdin: Box::new(std::io::sink()),
            stdout: if self.fail_read.load(Ordering::SeqCst) {
                Box::new(FaultyOutput)
            } else {
                Box::new(std::io::empty())
            },
            stderr: Box::new(std::io::empty()),
        })
    }
    fn check_fresh_identity(
        &self,
        _: &tr::TreeLivenessRequest,
    ) -> Result<tr::TreeLivenessResult, WeftonError> {
        panic!("unexpected liveness check")
    }
    fn sample_activity(
        &self,
        _: &tr::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        panic!("unexpected activity sample")
    }
    fn close_tree(
        &self,
        request: &tr::TreeCloseRequest,
    ) -> Result<tr::TreeCloseResult, WeftonError> {
        self.closes.fetch_add(1, Ordering::SeqCst);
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

#[derive(Default)]
pub struct RecordingBackend {
    pub calls: AtomicUsize,
}
impl RecordingBackend {
    fn unexpected(&self) -> ! {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected backend call")
    }
}
impl IsolationBackend for RecordingBackend {
    fn run_check(
        &self,
        _: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
        _: &dyn wefton_execution_ports::clock::ClockPort,
        _: &dyn Fn() -> Result<bool, wefton_foundation::core_error::WeftonError>,
        _: &mut wefton_execution_ports::isolation_backend::CheckOutputCallback<'_>,
    ) -> Result<
        wefton_execution_ports::isolation_backend::CheckExecutionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "sandboxed verification requires a disposable copy".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String("sandbox_unavailable".to_string()),
            )]),
        })
    }
    fn engine_command(
        &self,
        _: &[String],
        _: Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        self.unexpected()
    }
    fn probe(&self, _: &pr::BackendProbeRequest) -> Result<pr::BackendProbeResult, WeftonError> {
        self.unexpected()
    }
    fn spawn(&self, _: &pr::BackendSpawnRequest) -> pr::BackendLaunchResult {
        self.unexpected()
    }
    fn network_apply(
        &self,
        _: &pr::NetworkApplyRequest,
    ) -> Result<NetworkApplyResult, WeftonError> {
        self.unexpected()
    }
    fn exec_bounded(&self, _: &pr::BoundedExecRequest) -> Result<BoundedExecResult, WeftonError> {
        self.unexpected()
    }
}

#[derive(Default)]
pub struct RecordingFilesystem {
    pub calls: AtomicUsize,
    pub fail_resolve: AtomicBool,
}
impl RecordingFilesystem {
    fn unexpected(&self) -> ! {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected filesystem call")
    }
}
impl FilesystemPort for RecordingFilesystem {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn entry_stat(&self, _: &Path) -> Result<EntryStat, WeftonError> {
        self.unexpected()
    }
    fn real_path(&self, path: &Path) -> Result<PathBuf, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail_resolve.load(Ordering::SeqCst) {
            return Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "unavailable".into(),
                details: BTreeMap::new(),
            });
        }
        if path.ends_with("missing-dir") {
            return Err(WeftonError {
                code: ErrorCode::NotFound,
                message: "missing".into(),
                details: BTreeMap::new(),
            });
        }
        if path.ends_with("escape-link") {
            return Ok(abs_host_dir("outside"));
        }
        Ok(path.to_path_buf())
    }
    fn readable_dir(&self, path: &Path) -> Result<bool, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(!path.ends_with(" "))
    }
    fn checked_path(&self, _: &Path, _: bool) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        self.unexpected()
    }
    fn acquire(&self, _: &AcquisitionRequest) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        self.unexpected()
    }
}

pub fn run_request() -> RunChecksRequest {
    RunChecksRequest {
        hidden: None,
        space_id: "space-fixture".into(),
        root: abs_host_dir("verify-root"),
        temp_parent: abs_host_dir("verify-temp"),
        cwd: ".".into(),
        commands: vec![
            CheckDefinition {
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
            },
            CheckDefinition {
                name: "second".into(),
                argv: vec!["npm".into(), "test".into()],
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
            },
        ],
        timeout_ms: 1000,
        log_dir: "fixture-logs".into(),
        allowed_executables: allowed(),
        sandbox_work_read_write: false,
        data_dir: None,
        project_id: None,
        refs: vec![],
        cancel_ref: None,
        cancel_phase: wefton_review::verify_copy_holds::CheckTaskPhase::Reported,
    }
}

#[derive(Default)]
pub struct ArtifactEntry(std::sync::Mutex<Vec<Vec<u8>>>);
impl wefton_state_ports::filesystem::RenameDestination for ArtifactEntry {}
impl wefton_state_ports::filesystem::OwnedEntry for ArtifactEntry {
    fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
        unreachable!()
    }
    fn write(&mut self, bytes: &[u8], _: u32) -> Result<(), WeftonError> {
        self.0.lock().unwrap().push(bytes.to_vec());
        Ok(())
    }
    fn rename(
        &mut self,
        _: &mut dyn wefton_state_ports::filesystem::RenameDestination,
    ) -> Result<(), WeftonError> {
        unreachable!()
    }
    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

pub struct ArtifactFake;
impl wefton_state_ports::filesystem::FilesystemBoundary for ArtifactFake {
    fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
        unreachable!()
    }
    fn validate_for_launch(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        unreachable!()
    }
    fn lease(
        &self,
        _: &std::path::Path,
        _: &wefton_state_ports::filesystem::LeaseOptions,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!()
    }
    fn stat(
        &self,
        _: &std::path::Path,
    ) -> Result<
        Option<wefton_state_ports::filesystem::EntryIdentity>,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!()
    }
    fn list(
        &self,
        _: &std::path::Path,
    ) -> Result<Vec<std::path::PathBuf>, wefton_foundation::core_error::WeftonError> {
        unreachable!()
    }
    fn read(
        &self,
        _: &std::path::Path,
    ) -> Result<Vec<u8>, wefton_foundation::core_error::WeftonError> {
        unreachable!()
    }
    fn create_file(
        &self,
        _: &std::path::Path,
        _: &[u8],
        _: u32,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(Box::new(ArtifactEntry::default()))
    }
    fn create_directory(
        &self,
        _: &std::path::Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!()
    }
    fn read_link(
        &self,
        _: &std::path::Path,
    ) -> Result<Option<std::path::PathBuf>, wefton_foundation::core_error::WeftonError> {
        unreachable!()
    }
    fn create_symlink(
        &self,
        _: &std::path::Path,
        _: &std::path::Path,
        _: bool,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        unreachable!()
    }
    fn remove_link(
        &self,
        _: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        unreachable!()
    }
    fn remove_tree(
        &self,
        _: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        unreachable!()
    }
    fn acquire_owned(
        &self,
        _: &std::path::Path,
        _: &wefton_state_ports::filesystem::EntryIdentity,
        _: &str,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!()
    }
    fn new_child_destination(
        &self,
        _: &std::path::Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::RenameDestination>,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!()
    }
    fn close(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
        unreachable!()
    }
}

pub struct ClockFake;
impl wefton_execution_ports::clock::ClockPort for ClockFake {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH
    }
    fn sleep(&self, _: u64) {
        unreachable!()
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!()
    }
}

pub(crate) use crate::review_copy_fakes::{FakeClock, git, make_state, mkreq, rm, setup_tree};

pub fn fixture_executor(
    p: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    b: std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    f: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
) -> wefton_review::verify_exec::CheckExecutor {
    wefton_review::verify_exec::check_executor(
        p,
        b,
        f,
        None,
        std::sync::Arc::new(ArtifactFake),
        if cfg!(windows) {
            std::path::PathBuf::from(r"C:\fixture-artifacts")
        } else {
            std::path::PathBuf::from("/fixture-artifacts")
        },
        std::sync::Arc::new(ClockFake),
    )
}
