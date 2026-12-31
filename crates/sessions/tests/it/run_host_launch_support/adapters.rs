use wefton_foundation::core_error::{ErrorCode, WeftonError};
fn fake_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "unused fixture adapter".into(),
        details: Default::default(),
    }
}
#[derive(Default)]
pub struct InputFake {
    // Dispatch turn files use the real, fixture-owned data directory.
    data_root: std::sync::OnceLock<std::path::PathBuf>,
    pub real_prompt_dirs: std::sync::atomic::AtomicBool,
    pub probe_paths: std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, bool>>,
    pub probe_errors: std::sync::Mutex<std::collections::HashSet<std::path::PathBuf>>,

    pub files: std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, Vec<u8>>>,
    pub acquire_error: std::sync::Mutex<Option<wefton_foundation::core_error::ErrorCode>>,
}

impl InputFake {
    fn uses_real_fs(&self, path: &std::path::Path) -> bool {
        self.data_root.get().is_some_and(|root| {
            path == root
                || (self
                    .real_prompt_dirs
                    .load(std::sync::atomic::Ordering::Relaxed)
                    && path.starts_with(root))
        })
    }
}

fn fake_identity() -> wefton_state_ports::filesystem::EntryIdentity {
    wefton_state_ports::filesystem::EntryIdentity {
        device: 0,
        inode: 7,
        birth_time: std::time::UNIX_EPOCH,
        kind: wefton_state_ports::filesystem::EntryKind::Directory,
    }
}

struct FakePinned {
    identity: wefton_state_ports::filesystem::EntryIdentity,
}

impl wefton_state_ports::filesystem::PinnedEntry for FakePinned {
    fn identity(&self) -> Option<wefton_state_ports::filesystem::EntryIdentity> {
        Some(self.identity.clone())
    }
    fn check(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
    fn check_parents(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
    fn close(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
}

struct FakeBoundary {
    dir: std::path::PathBuf,
    identity: wefton_state_ports::filesystem::EntryIdentity,
    files: std::collections::HashMap<std::path::PathBuf, Vec<u8>>,
}

impl wefton_state_ports::filesystem::FilesystemBoundary for FakeBoundary {
    fn identity(&self) -> wefton_state_ports::filesystem::EntryIdentity {
        self.identity.clone()
    }
    fn validate_for_launch(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(fake_error())
    }
    fn lease(
        &self,
        _relative: &std::path::Path,
        _options: &wefton_state_ports::filesystem::LeaseOptions,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn stat(
        &self,
        _relative: &std::path::Path,
    ) -> Result<
        Option<wefton_state_ports::filesystem::EntryIdentity>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(fake_error())
    }
    fn list(&self, _relative: &std::path::Path) -> Result<Vec<std::path::PathBuf>, WeftonError> {
        Err(fake_error())
    }
    fn read(&self, _relative: &std::path::Path) -> Result<Vec<u8>, WeftonError> {
        Err(fake_error())
    }
    fn read_bounded(
        &self,
        relative: &std::path::Path,
        max_bytes: usize,
    ) -> Result<Vec<u8>, WeftonError> {
        match self.files.get(&self.dir.join(relative)) {
            Some(bytes) => Ok(bytes[..bytes.len().min(max_bytes)].to_vec()),
            None => Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::NotFound,
                message: "fixture file not found".into(),
                details: Default::default(),
            }),
        }
    }
    fn create_file(
        &self,
        _relative: &std::path::Path,
        _bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        Err(fake_error())
    }
    fn create_directory(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        Err(fake_error())
    }
    fn read_link(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Option<std::path::PathBuf>, WeftonError> {
        Err(fake_error())
    }
    fn create_symlink(
        &self,
        _relative: &std::path::Path,
        _target: &std::path::Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        Err(fake_error())
    }
    fn remove_link(&self, _relative: &std::path::Path) -> Result<(), WeftonError> {
        Err(fake_error())
    }
    fn remove_tree(&self, _relative: &std::path::Path) -> Result<(), WeftonError> {
        Err(fake_error())
    }
    fn acquire_owned(
        &self,
        _relative: &std::path::Path,
        _expected: &wefton_state_ports::filesystem::EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::OwnedEntry>, WeftonError> {
        Err(fake_error())
    }
    fn new_child_destination(
        &self,
        _relative: &std::path::Path,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::RenameDestination>, WeftonError> {
        Err(fake_error())
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

pub struct ScopedInputFake {
    reference: String,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
fn cancellation_refused() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "invalid cancellation reference".into(),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(
                "cancellation_reference_invalid".into(),
            ),
        )]
        .into(),
    }
}
#[rustfmt::skip]
impl wefton_state_ports::filesystem::FilesystemPort for InputFake {
    fn allocate_disposable_copy( &self, _source: &wefton_state_ports::filesystem::AcquisitionRequest, _cwd: &std::path::Path, _parent: &std::path::Path, ) -> Result< wefton_state_ports::filesystem::DisposableCopy, wefton_foundation::core_error::WeftonError, > { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "allocate_disposable_copy is unsupported here".to_string(), details: std::collections::BTreeMap::new(), }) }
    fn probe_path( &self, path: &std::path::Path, ) -> Result<Option<(std::path::PathBuf, bool)>, wefton_foundation::core_error::WeftonError> { if self.probe_errors.lock().unwrap().contains(path) { return Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::IoError, message: "fixture probe error".to_string(), details: std::collections::BTreeMap::new(), }); } Ok(self.probe_paths.lock().unwrap().get(path).map(|is_dir| (path.to_path_buf(), *is_dir))) }
    fn entry_stat( &self, _path: &std::path::Path, ) -> Result<wefton_state_ports::filesystem::EntryStat, wefton_foundation::core_error::WeftonError> { Err(fake_error()) }
    fn real_path( &self, path: &std::path::Path, ) -> Result<std::path::PathBuf, WeftonError> {
        if self.real_prompt_dirs.load(std::sync::atomic::Ordering::Relaxed) && self.uses_real_fs(path) {
            return wefton_host_state::fs_boundary::host_filesystem_adapter(path)?.real_path(path);
        }
        Err(fake_error())
    }
    fn readable_dir( &self, _path: &std::path::Path, ) -> Result<bool, wefton_foundation::core_error::WeftonError> { Err(fake_error()) }
    fn checked_path( &self, _path: &std::path::Path, _allow_missing: bool, ) -> Result< Box<dyn wefton_state_ports::filesystem::PinnedEntry>, wefton_foundation::core_error::WeftonError, > {
        if self.uses_real_fs(_path) {
            return wefton_host_state::fs_boundary::host_filesystem_adapter(_path)?.checked_path(_path, _allow_missing);
        }
        Ok(Box::new(FakePinned { identity: fake_identity() }))
    }
    fn acquire( &self, request: &wefton_state_ports::filesystem::AcquisitionRequest, ) -> Result< Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, wefton_foundation::core_error::WeftonError, > {
        if let Some(code) = *self.acquire_error.lock().unwrap() {
            return Err(wefton_foundation::core_error::WeftonError { code, message: "fixture acquire refused".into(), details: Default::default() });
        }
        if self.uses_real_fs(&request.registered_source) {
            return wefton_host_state::fs_boundary::host_filesystem_adapter(&request.registered_source)?.acquire(request);
        }
        Ok(Box::new(FakeBoundary { dir: request.registered_source.clone(), identity: request.authorized_identity.clone(), files: self.files.lock().unwrap().clone() }))
    }
}
#[rustfmt::skip]
impl wefton_state_ports::filesystem::LocalFolderGuard for InputFake {
    fn assert_local_folder( &self, _folder: &std::path::Path, ) -> Result<(), wefton_foundation::core_error::WeftonError> { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_state_ports::credentials::CredentialPort for InputFake {
    fn save( &self, _context: &wefton_contracts::usage_records::UsageLaunchContext, _value: &[u8], ) -> Result< wefton_state_ports::store::DurableCommit< wefton_state_ports::credentials::CredentialReference, >, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn acquire( &self, _reference: &wefton_state_ports::credentials::CredentialReference, _context: &wefton_contracts::usage_records::UsageLaunchContext, ) -> Result< Box<dyn wefton_state_ports::credentials::CredentialLease>, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_state_ports::credentials::AgentTokenIssuer for InputFake {
    fn issue_agent_token( &self, _agent_id: &str, _project_id: &str, _ttl_seconds: u64, ) -> Result<String, wefton_foundation::core_error::WeftonError> { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_state_ports::credentials::AgentTokenVerifier for InputFake {
    fn verify_agent_token( &self, _token: &str, ) -> Result< wefton_state_ports::credentials::AgentTokenClaims, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_execution_ports::process::ProcessPort for InputFake {
    fn with_launch_cancellation( &self, reference: &str, cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>, ) -> Option<std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>> { if reference.is_empty() { return None; } Some(std::sync::Arc::new(ScopedInputFake { reference: reference.into(), cancelled })) }
    fn cancellation_requested( &self, _cancel_ref: &str, ) -> Result<bool, wefton_foundation::core_error::WeftonError> { Err(cancellation_refused()) }
    fn wait_exit( &self, _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity, _deadline: &wefton_contracts::platform_records::PlatformDeadline, ) -> Result< Option<wefton_execution_ports::process::ChildExit>, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn spawn_detached( &self, _request: &wefton_execution_ports::process::ProcessSpawnRequest, ) -> Result< wefton_contracts::platform_tree_records::ProcessTreeIdentity, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn spawn( &self, _request: &wefton_execution_ports::process::ProcessSpawnRequest, ) -> Result< wefton_execution_ports::process::ChildHandle, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn check_fresh_identity( &self, _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest, ) -> Result< wefton_contracts::platform_tree_records::TreeLivenessResult, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn sample_activity( &self, _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity, ) -> Result< wefton_contracts::activity_event::ProcessActivitySample, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn close_tree( &self, _request: &wefton_contracts::platform_tree_records::TreeCloseRequest, ) -> Result< wefton_contracts::platform_tree_records::TreeCloseResult, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_execution_ports::process::ProcessPort for ScopedInputFake {
    fn with_launch_cancellation( &self, _reference: &str, _cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>, ) -> Option<std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>> { None }
    fn cancellation_requested( &self, cancel_ref: &str, ) -> Result<bool, wefton_foundation::core_error::WeftonError> { if cancel_ref == self.reference { Ok(self.cancelled.load(std::sync::atomic::Ordering::Acquire)) } else { Err(cancellation_refused()) } }
    fn wait_exit( &self, _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity, _deadline: &wefton_contracts::platform_records::PlatformDeadline, ) -> Result< Option<wefton_execution_ports::process::ChildExit>, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn spawn_detached( &self, _request: &wefton_execution_ports::process::ProcessSpawnRequest, ) -> Result< wefton_contracts::platform_tree_records::ProcessTreeIdentity, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn spawn( &self, _request: &wefton_execution_ports::process::ProcessSpawnRequest, ) -> Result< wefton_execution_ports::process::ChildHandle, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn check_fresh_identity( &self, _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest, ) -> Result< wefton_contracts::platform_tree_records::TreeLivenessResult, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn sample_activity( &self, _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity, ) -> Result< wefton_contracts::activity_event::ProcessActivitySample, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn close_tree( &self, _request: &wefton_contracts::platform_tree_records::TreeCloseRequest, ) -> Result< wefton_contracts::platform_tree_records::TreeCloseResult, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_execution_ports::process::LocalProbePort for InputFake {
    fn probe_local_executable( &self, _request: &wefton_execution_ports::process::LocalProbeRequest, ) -> Result< wefton_execution_ports::process::LocalProbeResult, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn is_pid_alive(&self, _pid: u32) -> Result<bool, wefton_foundation::core_error::WeftonError> { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_execution_ports::isolation_backend::IsolationBackend for InputFake {
    fn engine_command( &self, _argv: &[String], _timeout: std::time::Duration, ) -> Result<(i32, Vec<u8>, Vec<u8>), wefton_foundation::core_error::WeftonError> { Err(fake_error()) }
    fn probe( &self, _request: &wefton_contracts::platform_records::BackendProbeRequest, ) -> Result< wefton_contracts::platform_records::BackendProbeResult, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn spawn( &self, request: &wefton_contracts::platform_records::BackendSpawnRequest, ) -> wefton_contracts::platform_records::BackendLaunchResult { wefton_contracts::platform_records::BackendLaunchResult::Refused(Box::new( wefton_contracts::platform_records::PlatformError { interface_revision: request.interface_revision.clone(), schema_version: request.schema_version, request_id: request.request_id.clone(), scope: request.scope.clone(), class: wefton_contracts::platform_records::PlatformErrorClass::Unsupported, reason_code: "fixture".into(), retryable: false, phase: "fixture".into(), deadline_exceeded: false, owned_identity: None, message_key: "fixture".into(), message_args: std::collections::BTreeMap::new(), remedy_key: "fixture".into(), }, )) }
    fn network_apply( &self, _request: &wefton_contracts::platform_records::NetworkApplyRequest, ) -> Result< wefton_execution_ports::isolation_backend::NetworkApplyResult, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn exec_bounded( &self, _request: &wefton_contracts::platform_records::BoundedExecRequest, ) -> Result< wefton_execution_ports::isolation_backend::BoundedExecResult, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_execution_ports::platform::RegistrationPort for InputFake {
    fn plan( &self, _request: &wefton_execution_ports::platform::RegistrationPlanRequest, ) -> Result< wefton_contracts::platform_recovery_records::RegistrationResult, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn apply( &self, _request: &wefton_execution_ports::platform::RegistrationApplyRequest, _claim: &wefton_contracts::platform_tree_records::LifecycleClaim, ) -> Result< wefton_contracts::platform_recovery_records::RegistrationResult, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn disable( &self, _request: &wefton_execution_ports::platform::RegistrationDisableRequest, _claim: &wefton_contracts::platform_tree_records::LifecycleClaim, ) -> Result< wefton_contracts::platform_recovery_records::RegistrationResult, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn remove( &self, _request: &wefton_execution_ports::platform::RegistrationRemoveRequest, _claim: &wefton_contracts::platform_tree_records::LifecycleClaim, ) -> Result< wefton_contracts::platform_recovery_records::RegistrationResult, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_execution_ports::http::HttpPort for InputFake {
    fn transfer_from_hosts( &self, _request: &wefton_execution_ports::http::HttpTransferRequest, _hosts: &[String], _cancellation: Option<&dyn wefton_contracts::turn_contract::CancellationState>, ) -> Result< wefton_execution_ports::http::HttpTransferResult, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn transfer( &self, _request: &wefton_execution_ports::http::HttpTransferRequest, ) -> Result< wefton_execution_ports::http::HttpTransferResult, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
}
#[rustfmt::skip]
impl wefton_execution_ports::os_events::OsEventSource for InputFake {
    fn observe_clock( &self, _clock: &wefton_contracts::platform_policy_records::OperationClock, ) -> Result< wefton_contracts::platform_policy_records::OperationClock, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn run( &self, _scope: &wefton_contracts::platform_records::PlatformScope, _deadline: &wefton_contracts::platform_records::PlatformDeadline, _on_event: &mut dyn FnMut(wefton_contracts::platform_recovery_records::LifecycleEvent), ) -> Result<(), wefton_foundation::core_error::WeftonError> { Err(fake_error()) }
}
pub struct FakeStatusExclusion;
#[rustfmt::skip]
impl wefton_execution_ports::process::StatusExclusionPort for FakeStatusExclusion {
    fn exclude_from_status( &self, _repo: &std::path::Path, _entry: &str, 
_git: &wefton_foundation::git_repo::GitRepo) -> wefton_execution_ports::process::StatusExcludeOutcome { wefton_execution_ports::process::StatusExcludeOutcome::Skipped { reason: wefton_execution_ports::process::StatusExcludeSkipReason::ReadFailed } }
}
pub struct TestRunnerHost;
#[rustfmt::skip]
impl wefton_execution_ports::runner_host::RunnerHostPort for TestRunnerHost {
    fn daemon_spawn_request( &self, _: &str, ) -> Result< wefton_execution_ports::process::ProcessSpawnRequest, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn self_pid(&self) -> Result<u32, wefton_foundation::core_error::WeftonError> { Ok(4242) }
    fn process_start_identity( &self, _: u32, _: std::time::Duration, ) -> Result<Option<std::time::SystemTime>, wefton_foundation::core_error::WeftonError> { Err(fake_error()) }
    fn terminate_tree( &self, _: u32, _: Option<std::time::SystemTime>, _: wefton_execution_ports::runner_host::RunnerTerminationPolicy, _: std::time::Duration, ) -> Result< wefton_execution_ports::runner_host::RunnerTerminationOutcome, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
}
pub struct RefusingRuntimeProbeInput;
#[rustfmt::skip]
impl wefton_execution_ports::transport::RuntimeProbeInputPort for RefusingRuntimeProbeInput {
    fn context( &self, _runtime_id: &str, ) -> Result< wefton_contracts::usage_records::RuntimeProbeContextInput, wefton_foundation::core_error::WeftonError, > { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "service dependency unavailable".to_string(), details: std::collections::BTreeMap::new(), }) }
}
pub struct FakeGitRun;
#[rustfmt::skip]
impl wefton_execution_ports::process::GitRunPort for FakeGitRun {
    fn run_git( &self, _cwd: &std::path::Path, _args: &[String], _env: &wefton_contracts::child_env::ChildEnvironment, _input: Option<&[u8]>, 
_repo: &wefton_foundation::git_repo::GitRepo) -> Result< wefton_execution_ports::process::GitRunOutput, wefton_foundation::core_error::WeftonError, > { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "unused Git runner".to_owned(), details: Default::default(), }) }
}

#[allow(dead_code)]
pub struct RealFs;
#[rustfmt::skip]
impl wefton_state_ports::filesystem::FilesystemPort for RealFs {
    fn allocate_disposable_copy( &self, _source: &wefton_state_ports::filesystem::AcquisitionRequest, _cwd: &std::path::Path, _parent: &std::path::Path, ) -> Result< wefton_state_ports::filesystem::DisposableCopy, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn entry_stat( &self, path: &std::path::Path, ) -> Result<wefton_state_ports::filesystem::EntryStat, wefton_foundation::core_error::WeftonError> {
        let metadata = std::fs::metadata(path).map_err(|err| WeftonError { code: ErrorCode::IoError, message: err.to_string(), details: Default::default() })?;
        Ok(wefton_state_ports::filesystem::EntryStat { link_count: 1, modified: metadata.modified().map_err(|err| WeftonError { code: ErrorCode::IoError, message: err.to_string(), details: Default::default() })? })
    }
    fn real_path( &self, path: &std::path::Path, ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
        std::fs::canonicalize(path).map_err(|err| WeftonError { code: ErrorCode::IoError, message: err.to_string(), details: Default::default() })
    }
    fn readable_dir( &self, _path: &std::path::Path, ) -> Result<bool, wefton_foundation::core_error::WeftonError> { Err(fake_error()) }
    fn checked_path( &self, _path: &std::path::Path, _allow_missing: bool, ) -> Result< Box<dyn wefton_state_ports::filesystem::PinnedEntry>, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
    fn acquire( &self, _request: &wefton_state_ports::filesystem::AcquisitionRequest, ) -> Result< Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, wefton_foundation::core_error::WeftonError, > { Err(fake_error()) }
}

#[allow(dead_code)]
pub struct RealGitRun;
#[rustfmt::skip]
impl wefton_execution_ports::process::GitRunPort for RealGitRun {
    fn run_git( &self, cwd: &std::path::Path, args: &[String], _env: &wefton_contracts::child_env::ChildEnvironment, input: Option<&[u8]>, 
_repo: &wefton_foundation::git_repo::GitRepo) -> Result< wefton_execution_ports::process::GitRunOutput, wefton_foundation::core_error::WeftonError, > {
        let mut command = std::process::Command::new("git");
        command.args(args).current_dir(cwd);
        let output = fed(command, input).map_err(|err| WeftonError { code: ErrorCode::IoError, message: err.to_string(), details: Default::default() })?;
        Ok(wefton_execution_ports::process::GitRunOutput { exit_code: output.status.code().unwrap_or(128), stdout: output.stdout, stderr: output.stderr })
    }
}

/// Runs a command with its input given.
#[allow(dead_code)]
fn fed(
    mut command: std::process::Command,
    input: Option<&[u8]>,
) -> std::io::Result<std::process::Output> {
    use std::io::Write;
    let Some(input) = input else {
        return command.output();
    };
    let mut child = command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().expect("git stdin");
    let given = input.to_vec();
    let feed = std::thread::spawn(move || {
        let _ = stdin.write_all(&given);
    });
    let out = child.wait_with_output();
    let _ = feed.join();
    out
}

pub fn inputs(
    clock: std::sync::Arc<super::FixedClock>,
    transport: std::sync::Arc<dyn wefton_execution_ports::transport::TransportPort>,
) -> (
    wefton_state_ports::compose::StateInputs,
    wefton_execution_ports::compose::ExecutionInputs,
    std::sync::Arc<super::run_host_launch_support::State>,
    std::sync::Arc<InputFake>,
    super::run_host_launch_support::fixture_data_dir::FixtureCleanup,
) {
    use std::sync::Arc;
    let fs = Arc::new(InputFake::default());
    let (state_inputs, execution_inputs, state, cleanup) =
        inputs_with_ports(clock, transport, fs.clone(), Arc::new(FakeGitRun));
    fs.data_root.set(state_inputs.data_dir.clone()).unwrap();
    (state_inputs, execution_inputs, state, fs, cleanup)
}

pub fn inputs_with_ports(
    clock: std::sync::Arc<super::FixedClock>,
    transport: std::sync::Arc<dyn wefton_execution_ports::transport::TransportPort>,
    filesystem: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    git_run: std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>,
) -> (
    wefton_state_ports::compose::StateInputs,
    wefton_execution_ports::compose::ExecutionInputs,
    std::sync::Arc<super::run_host_launch_support::State>,
    super::run_host_launch_support::fixture_data_dir::FixtureCleanup,
) {
    use std::sync::Arc;
    let f = Arc::new(InputFake::default());
    let data_dir_owner = super::run_host_launch_support::fixture_data_dir::FixtureDataDir::new();
    let data_dir = data_dir_owner.path().canonicalize().unwrap();
    let cleanup =
        super::run_host_launch_support::fixture_data_dir::FixtureCleanup::new(data_dir.clone());
    let data_dir_identity = data_dir.to_string_lossy().into_owned();
    let state = Arc::new(super::run_host_launch_support::State {
        global: super::run_host_launch_support::Store::default(),
        project: super::run_host_launch_support::Store::default(),
        project_b: super::run_host_launch_support::Store::default(),
        project_id: "p1".into(),
        audit: super::run_host_launch_support::Audit::default(),
        filesystem: filesystem.clone(),
        credentials: f.clone(),
        data_dir: data_dir_owner,
    });
    let state_inputs = wefton_state_ports::compose::StateInputs {
        state: state.clone(),
        filesystem,
        folder_guard: f.clone(),
        token_issuer: f.clone(),
        token_verifier: f.clone(),
        held: Arc::new(wefton_foundation::redact::held_value_registry()),
        data_dir,
    };
    let execution_inputs = wefton_execution_ports::compose::ExecutionInputs {
        process: f.clone(),
        probe: f.clone(),
        backend: f.clone(),
        retained_backend: None,
        verification_probe: None,
        registration: f.clone(),
        http: f.clone(),
        clock,
        platform_scope: wefton_contracts::platform_records::PlatformScope {
            os: "linux".into(),
            user_identity: "fixture".into(),
            data_dir_identity,
            project_id: None,
        },
        transports: vec![transport],
        status_exclusion: Arc::new(FakeStatusExclusion),
        child_environment: Default::default(),
        git_run,
        runner_host: Arc::new(TestRunnerHost),
        runtime_probe_inputs: Arc::new(RefusingRuntimeProbeInput),
        os_events: f,
    };
    (state_inputs, execution_inputs, state, cleanup)
}
