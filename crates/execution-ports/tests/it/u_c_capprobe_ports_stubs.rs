use std::sync::Arc;
use wefton_execution_ports::transport::RuntimeProbeInputPort;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

struct RefusingInput;

impl RuntimeProbeInputPort for RefusingInput {
    fn context(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_contracts::usage_records::RuntimeProbeContextInput, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "service dependency unavailable".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
}

#[test]
fn runtime_probe_context_input_has_eleven_fields() {
    let input = wefton_contracts::usage_records::RuntimeProbeContextInput {
        runtime: "test-runtime".into(),
        version_hash: "vhash-1".into(),
        manifest_revision: "mrev-1".into(),
        mode: "exec".into(),
        protocol_version: None,
        os: "linux".into(),
        arch: "x86_64".into(),
        isolation_profile: "default".into(),
        auth_principal: "principal-1".into(),
        model: None,
        effort: None,
    };
    assert!(input.runtime == "test-runtime", "runtime");
    assert!(input.version_hash == "vhash-1", "version hash");
    assert!(input.manifest_revision == "mrev-1", "manifest revision");
    assert!(input.mode == "exec", "mode");
    assert!(input.protocol_version.is_none(), "protocol version");
    assert!(input.os == "linux", "os");
    assert!(input.arch == "x86_64", "arch");
    assert!(input.isolation_profile == "default", "isolation profile");
    assert!(input.auth_principal == "principal-1", "auth principal");
    assert!(input.model.is_none(), "model");
    assert!(input.effort.is_none(), "effort");
}

#[test]
fn runtime_probe_input_port_is_object_safe_and_refuses() {
    let port: Arc<dyn RuntimeProbeInputPort> = Arc::new(RefusingInput);
    let error = port.context("test-runtime").unwrap_err();
    assert!(error.code == ErrorCode::Unsupported, "error code");
    assert!(
        error.message == "service dependency unavailable",
        "error message"
    );
    assert!(error.details.is_empty(), "empty details");
}

struct UnusedPort;
use wefton_contracts::{
    activity_event, platform_policy_records as policy, platform_records as records,
    platform_recovery_records as recovery, platform_tree_records as tree, turn_contract,
};
use wefton_execution_ports::{
    clock, http, isolation_backend as backend, os_events, platform, process, runner_host,
};
type R<T> = Result<T, WeftonError>;
macro_rules! unused_port {
    ($trait:path { $(fn $name:ident ($($arg:ident: $ty:ty),*) $(-> $ret:ty)?;)* }) => {
        impl $trait for UnusedPort {
            $(fn $name(&self, $($arg: $ty),*) $(-> $ret)? { panic!("unused test port") })*
        }
    };
}
unused_port!(process::ProcessPort {
    fn wait_exit(_tree: &tree::ProcessTreeIdentity, _deadline: &records::PlatformDeadline) -> R<Option<process::ChildExit>>;
    fn spawn_detached(_request: &process::ProcessSpawnRequest) -> R<tree::ProcessTreeIdentity>;
    fn spawn(_request: &process::ProcessSpawnRequest) -> R<process::ChildHandle>;
    fn check_fresh_identity(_request: &tree::TreeLivenessRequest) -> R<tree::TreeLivenessResult>;
    fn sample_activity(_tree: &tree::ProcessTreeIdentity) -> R<activity_event::ProcessActivitySample>;
    fn close_tree(_request: &tree::TreeCloseRequest) -> R<tree::TreeCloseResult>;
});
unused_port!(process::LocalProbePort {
    fn probe_local_executable(_request: &process::LocalProbeRequest) -> R<process::LocalProbeResult>;
    fn is_pid_alive(_pid: u32) -> R<bool>;
});
unused_port!(process::StatusExclusionPort {
    fn exclude_from_status(_repo: &std::path::Path, _entry: &str, _git: &wefton_foundation::git_repo::GitRepo) -> process::StatusExcludeOutcome;
});
unused_port!(backend::IsolationBackend {
    fn engine_command(_argv: &[String], _timeout: std::time::Duration) -> R<(i32, Vec<u8>, Vec<u8>)>;
    fn probe(_request: &records::BackendProbeRequest) -> R<records::BackendProbeResult>;
    fn spawn(_request: &records::BackendSpawnRequest) -> records::BackendLaunchResult;
    fn network_apply(_request: &records::NetworkApplyRequest) -> R<backend::NetworkApplyResult>;
    fn exec_bounded(_request: &records::BoundedExecRequest) -> R<backend::BoundedExecResult>;
});
unused_port!(platform::RegistrationPort {
    fn plan(_request: &platform::RegistrationPlanRequest) -> R<recovery::RegistrationResult>;
    fn apply(_request: &platform::RegistrationApplyRequest, _claim: &tree::LifecycleClaim) -> R<recovery::RegistrationResult>;
    fn disable(_request: &platform::RegistrationDisableRequest, _claim: &tree::LifecycleClaim) -> R<recovery::RegistrationResult>;
    fn remove(_request: &platform::RegistrationRemoveRequest, _claim: &tree::LifecycleClaim) -> R<recovery::RegistrationResult>;
});
unused_port!(http::HttpPort {
    fn transfer_from_hosts(_request: &http::HttpTransferRequest, _hosts: &[String], _cancellation: Option<&dyn turn_contract::CancellationState>) -> R<http::HttpTransferResult>;
    fn transfer(_request: &http::HttpTransferRequest) -> R<http::HttpTransferResult>;
});
unused_port!(clock::ClockPort {
    fn now() -> std::time::SystemTime;
    fn sleep(_ms: u64);
    fn reconcile_clock(_clock: &policy::OperationClock) -> R<policy::ClockReconcileResult>;
});
unused_port!(runner_host::RunnerHostPort {
    fn daemon_spawn_request(_project_id: &str) -> R<process::ProcessSpawnRequest>;
    fn self_pid() -> R<u32>;
    fn process_start_identity(_pid: u32, _timeout: std::time::Duration) -> R<Option<std::time::SystemTime>>;
    fn terminate_tree(_pid: u32, _expected_start: Option<std::time::SystemTime>, _policy: runner_host::RunnerTerminationPolicy, _timeout: std::time::Duration) -> R<runner_host::RunnerTerminationOutcome>;
});
unused_port!(os_events::OsEventSource {
    fn observe_clock(_clock: &policy::OperationClock) -> R<policy::OperationClock>;
    fn run(_scope: &records::PlatformScope, _deadline: &records::PlatformDeadline, _on_event: &mut dyn FnMut(recovery::LifecycleEvent)) -> R<()>;
});

#[test]
fn execution_inputs_carries_runtime_probe_inputs() {
    let unused = Arc::new(UnusedPort);
    let inputs = wefton_execution_ports::compose::ExecutionInputs {
        process: unused.clone(),
        probe: unused.clone(),
        backend: unused.clone(),
        verification_probe: None,
        retained_backend: None,
        registration: unused.clone(),
        http: unused.clone(),
        clock: unused.clone(),
        platform_scope: records::PlatformScope {
            os: "test-os".into(),
            user_identity: "test-user".into(),
            data_dir_identity: "/fixture/root".into(),
            project_id: None,
        },
        transports: Vec::new(),
        status_exclusion: unused.clone(),
        child_environment: Default::default(),
        git_run: std::sync::Arc::new(FakeGitRun),
        runner_host: unused.clone(),
        os_events: unused,
        runtime_probe_inputs: Arc::new(RefusingInput),
    };
    let error = inputs
        .runtime_probe_inputs
        .context("test-runtime")
        .unwrap_err();
    assert!(error.code == ErrorCode::Unsupported, "error code");
    assert!(
        error.message == "service dependency unavailable",
        "error message"
    );
    assert!(error.details.is_empty(), "empty details");
}

struct FakeGitRun;
impl wefton_execution_ports::process::GitRunPort for FakeGitRun {
    fn run_git(
        &self,
        _cwd: &std::path::Path,
        _args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        _input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<
        wefton_execution_ports::process::GitRunOutput,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "unused Git runner".to_owned(),
            details: Default::default(),
        })
    }
}

#[test]
fn git_output_value_and_object_safety() {
    let output = wefton_execution_ports::process::GitRunOutput {
        exit_code: 1,
        stdout: vec![1],
        stderr: vec![2],
    };
    assert_eq!(output, output.clone());
    assert!(format!("{output:?}").contains("exit_code"));
    let _: std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort> =
        std::sync::Arc::new(FakeGitRun);
}
