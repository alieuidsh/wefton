use crate::common::{
    CallCounter, FakeAudit, FakeEngine, FakeFilesystem, FakeState, FakeStore, FixedClock,
    fresh_creds, start_lease_at_data_dir, state_over,
};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use wefton_contracts::platform_records::BackendProbeStatus;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

#[test]
fn e_host_lease_path_names_record() {
    let data_dir = PathBuf::from("/srv/wefton-data");
    let state = state_over(Arc::new(FakeFilesystem::new(data_dir.clone())));
    let lease = wefton_isolation::launch::start_host_lease(
        &state,
        &data_dir,
        "host-lease",
        4242,
        &FixedClock,
    )
    .unwrap();
    assert_eq!(lease.path(), data_dir.join("sandbox-hosts/adcd58d7.json"));
}

#[test]
fn e_start_lease_state_checked_path_refused() {
    let data_dir = PathBuf::from("/srv/wefton-data");
    let fs = Arc::new(FakeFilesystem::refusing(data_dir.clone()));
    let state = state_over(Arc::clone(&fs));
    let err = wefton_isolation::launch::start_host_lease(
        &state,
        &data_dir,
        "host-lease",
        4242,
        &FixedClock,
    )
    .err()
    .unwrap();
    assert_eq!(err.code, ErrorCode::NotFound);
    assert_eq!(err.message, "missing");
    assert!(!fs.has(Path::new("sandbox-hosts/adcd58d7.json")));
}

#[test]
fn e_start_lease_state_writes_record() {
    let data_dir = PathBuf::from("/srv/wefton-data");
    let fs = Arc::new(FakeFilesystem::new(data_dir.clone()));
    let state = state_over(Arc::clone(&fs));
    let lease = wefton_isolation::launch::start_host_lease(
        &state,
        &data_dir,
        "host-lease",
        4242,
        &FixedClock,
    )
    .unwrap();
    assert_eq!(lease.path(), data_dir.join("sandbox-hosts/adcd58d7.json"));
    assert!(fs.has(Path::new("sandbox-hosts/adcd58d7.json")));
}

#[test]
fn e_start_lease_data_dir_valid() {
    let data_dir = PathBuf::from("/srv/other");
    let fs = Arc::new(FakeFilesystem::new(data_dir.clone()));
    let state = state_over(Arc::clone(&fs));
    let lease = wefton_isolation::launch::start_host_lease(
        &state,
        &data_dir,
        "host-lease",
        4242,
        &FixedClock,
    )
    .unwrap();
    assert_eq!(
        lease.path(),
        PathBuf::from("/srv/other/sandbox-hosts/adcd58d7.json")
    );
    assert!(fs.has(Path::new("sandbox-hosts/adcd58d7.json")));
}

#[test]
fn e_start_lease_data_dir_non_ascii() {
    let data_dir = PathBuf::from("/srv/données");
    let (lease, fs) = start_lease_at_data_dir(data_dir.clone());
    assert_eq!(lease.path(), data_dir.join("sandbox-hosts/adcd58d7.json"));
    assert!(fs.has(Path::new("sandbox-hosts/adcd58d7.json")));
}

#[test]
fn e_start_lease_data_dir_missing() {
    let data_dir = PathBuf::from("/srv/other");
    let fs = Arc::new(FakeFilesystem::refusing(data_dir.clone()));
    let state = state_over(fs);
    let err = wefton_isolation::launch::start_host_lease(
        &state,
        &data_dir,
        "host-lease",
        4242,
        &FixedClock,
    )
    .err()
    .unwrap();
    assert_eq!(err.code, ErrorCode::NotFound);
    assert_eq!(err.message, "missing");
}

#[test]
fn e_start_lease_host_id_empty() {
    let data_dir = PathBuf::from("/srv/wefton-data");
    let fs = Arc::new(FakeFilesystem::new(data_dir.clone()));
    let state = state_over(Arc::clone(&fs));
    let lease =
        wefton_isolation::launch::start_host_lease(&state, &data_dir, "", 4242, &FixedClock)
            .unwrap();
    assert_eq!(lease.path(), data_dir.join("sandbox-hosts/e3b0c442.json"));
    assert!(fs.has(Path::new("sandbox-hosts/e3b0c442.json")));
}

struct UnusedPort;

impl wefton_state_ports::filesystem::LocalFolderGuard for UnusedPort {
    fn assert_local_folder(
        &self,
        _folder: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        unreachable!("assert_local_folder: not used by this unit")
    }
}

impl wefton_state_ports::credentials::AgentTokenIssuer for UnusedPort {
    fn issue_agent_token(
        &self,
        _agent_id: &str,
        _project_id: &str,
        _ttl_seconds: u64,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        unreachable!("issue_agent_token: not used by this unit")
    }
}

impl wefton_state_ports::credentials::AgentTokenVerifier for UnusedPort {
    fn verify_agent_token(
        &self,
        _token: &str,
    ) -> Result<
        wefton_state_ports::credentials::AgentTokenClaims,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("verify_agent_token: not used by this unit")
    }
}

impl wefton_execution_ports::process::ProcessPort for UnusedPort {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<
        Option<wefton_execution_ports::process::ChildExit>,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("wait_exit: not used by this unit")
    }
    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("spawn_detached: not used by this unit")
    }
    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_execution_ports::process::ChildHandle,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("spawn: not used by this unit")
    }
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeLivenessResult,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("check_fresh_identity: not used by this unit")
    }
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<
        wefton_contracts::activity_event::ProcessActivitySample,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("sample_activity: not used by this unit")
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("close_tree: not used by this unit")
    }
}

impl wefton_execution_ports::process::LocalProbePort for UnusedPort {
    fn probe_local_executable(
        &self,
        _request: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<
        wefton_execution_ports::process::LocalProbeResult,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("probe_local_executable: not used by this unit")
    }
    fn is_pid_alive(&self, _pid: u32) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        unreachable!("is_pid_alive: not used by this unit")
    }
}

impl wefton_execution_ports::platform::RegistrationPort for UnusedPort {
    fn plan(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationPlanRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("plan: not used by this unit")
    }
    fn apply(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationApplyRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("apply: not used by this unit")
    }
    fn disable(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationDisableRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("disable: not used by this unit")
    }
    fn remove(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationRemoveRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("remove: not used by this unit")
    }
}

impl wefton_execution_ports::http::HttpPort for UnusedPort {
    fn transfer_from_hosts(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
        _hosts: &[String],
        _cancellation: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
    ) -> Result<
        wefton_execution_ports::http::HttpTransferResult,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("transfer_from_hosts: not used by this unit")
    }
    fn transfer(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
    ) -> Result<
        wefton_execution_ports::http::HttpTransferResult,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("transfer: not used by this unit")
    }
}

impl wefton_execution_ports::os_events::OsEventSource for UnusedPort {
    fn observe_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::OperationClock,
        wefton_foundation::core_error::WeftonError,
    > {
        unreachable!("observe_clock: not used by this unit")
    }
    fn run(
        &self,
        _scope: &wefton_contracts::platform_records::PlatformScope,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
        _on_event: &mut dyn FnMut(wefton_contracts::platform_recovery_records::LifecycleEvent),
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        unreachable!("run: not used by this unit")
    }
}

fn construct_fixture() -> (
    wefton_state_ports::compose::StateInputs,
    wefton_execution_ports::compose::ExecutionInputs,
    Arc<wefton_feature_ports::compose::ServiceHandles>,
    wefton_feature_ports::compose::ServiceGraph,
) {
    use wefton_feature_ports::compose::{BoundService, bind_service, service_handles};
    let fs = Arc::new(FakeFilesystem::new(PathBuf::from("/d")));
    let state = wefton_state_ports::compose::StateInputs {
        state: Arc::new(FakeState {
            store: FakeStore::new(),
            audit: FakeAudit::new(),
            fs: Arc::clone(&fs),
            credentials: fresh_creds(),
        }),
        filesystem: fs,
        folder_guard: Arc::new(UnusedPort),
        token_issuer: Arc::new(UnusedPort),
        token_verifier: Arc::new(UnusedPort),
        held: Arc::new(wefton_foundation::redact::held_value_registry()),
        data_dir: std::env::temp_dir().join("isolation-launch-state-inputs"),
    };
    let execution = wefton_execution_ports::compose::ExecutionInputs {
        process: Arc::new(UnusedPort),
        probe: Arc::new(UnusedPort),
        backend: Arc::new(FakeEngine {
            probe_calls: CallCounter(Arc::new(Mutex::new(0))),
            spawn_calls: CallCounter(Arc::new(Mutex::new(0))),
            probe_status: Arc::new(Mutex::new(BackendProbeStatus::Supported)),
        }),
        verification_probe: None,
        retained_backend: None,
        registration: Arc::new(UnusedPort),
        http: Arc::new(UnusedPort),
        clock: Arc::new(FixedClock),
        platform_scope: wefton_contracts::platform_records::PlatformScope {
            os: "test-os".into(),
            user_identity: "test-user".into(),
            data_dir_identity: "/d".into(),
            project_id: None,
        },
        transports: Vec::new(),
        status_exclusion: std::sync::Arc::new(FakeStatusExclusion),
        child_environment: Default::default(),
        git_run: std::sync::Arc::new(FakeGitRun),
        runner_host: std::sync::Arc::new(TestRunnerHost),
        runtime_probe_inputs: std::sync::Arc::new(RefusingRuntimeProbeInput),
        os_events: Arc::new(UnusedPort),
    };
    let graph_for_handles_1 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let services = Arc::new(service_handles(&graph_for_handles_1));
    bind_service(&services, BoundService::Signin(services.clone())).unwrap();
    bind_service(&services, BoundService::Policy(services.clone())).unwrap();
    bind_service(&services, BoundService::Projects(services.clone())).unwrap();
    bind_service(&services, BoundService::Updates(services.clone())).unwrap();
    bind_service(&services, BoundService::Lifecycle(services.clone())).unwrap();
    (state, execution, services, graph_for_handles_1)
}

fn assert_constructed_services(services: &wefton_feature_ports::compose::ServiceHandles) -> bool {
    use wefton_feature_ports::compose::{BoundService, ServiceSlot, bound_service};
    let isolation = bound_service(services, ServiceSlot::Isolation).unwrap();
    let authorization = bound_service(services, ServiceSlot::Authorization).unwrap();
    matches!(
        (isolation, authorization),
        (BoundService::Isolation(_), BoundService::Authorization(_))
    )
}

#[test]
fn construct_valid_cases() {
    struct Case {
        name: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "i18_construct_binds_isolation_and_authorization",
        },
        Case {
            name: "e_construct_state_valid",
        },
        Case {
            name: "e_construct_execution_valid",
        },
    ];
    for case in CASES {
        let (state, execution, services, _graph_for_services) = construct_fixture();
        assert!(
            wefton_isolation::launch::construct(&state, &execution, &services).is_ok(),
            "case {}",
            case.name
        );
        assert!(assert_constructed_services(&services), "case {}", case.name);
    }
}

#[test]
fn e_construct_services_siblings_unbound() {
    use wefton_feature_ports::compose::{ServiceSlot, bound_service, service_handles};
    let (state, execution, _, _graph_for_services) = construct_fixture();
    let graph_for_handles_2 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let services = Arc::new(service_handles(&graph_for_handles_2));
    assert!(matches!(
        wefton_isolation::launch::construct(&state, &execution, &services),
        Ok(())
    ));
    assert!(assert_constructed_services(&services));
    let error = bound_service(&services, ServiceSlot::Signin).err().unwrap();
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::NotFound
    );
    assert!(
        error.message == "service slot Signin is not bound",
        "message"
    );
}

struct FakeStatusExclusion;

impl wefton_execution_ports::process::StatusExclusionPort for FakeStatusExclusion {
    fn exclude_from_status(
        &self,
        _repo: &std::path::Path,
        _entry: &str,
        _git: &wefton_foundation::git_repo::GitRepo,
    ) -> wefton_execution_ports::process::StatusExcludeOutcome {
        wefton_execution_ports::process::StatusExcludeOutcome::Applied
    }
}

#[test]
fn configure_connector_mcp_refuses_without_touching_files() {
    use wefton_foundation::core_error::JsonValue;

    let dir = wefton_testkit::TempDir::new("wefton-mcp-stub");
    let missing = dir.join("missing.json");
    let existing = dir.join("existing.json");
    let bytes = b"unchanged config bytes";
    std::fs::write(&existing, bytes).unwrap();
    assert!(!missing.exists());
    let expected = WeftonError {
        code: ErrorCode::Unsupported,
        message: "connector MCP configuration is unavailable".into(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("connector_mcp_unavailable".into()),
        )]),
    };
    for path in [&missing, &existing] {
        assert_eq!(
            wefton_isolation::launch::configure_connector_mcp(&JsonValue::Null, path).unwrap_err(),
            expected
        );
    }
    assert!(!missing.exists());
    assert_eq!(std::fs::read(&existing).unwrap(), bytes);
}

struct TestRunnerHost;
impl wefton_execution_ports::runner_host::RunnerHostPort for TestRunnerHost {
    fn daemon_spawn_request(
        &self,
        _: &str,
    ) -> Result<
        wefton_execution_ports::process::ProcessSpawnRequest,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unused test host")
    }
    fn self_pid(&self) -> Result<u32, wefton_foundation::core_error::WeftonError> {
        panic!("unused test host")
    }
    fn process_start_identity(
        &self,
        _: u32,
        _: std::time::Duration,
    ) -> Result<Option<std::time::SystemTime>, wefton_foundation::core_error::WeftonError> {
        panic!("unused test host")
    }
    fn terminate_tree(
        &self,
        _: u32,
        _: Option<std::time::SystemTime>,
        _: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _: std::time::Duration,
    ) -> Result<
        wefton_execution_ports::runner_host::RunnerTerminationOutcome,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unused test host")
    }
}

struct RefusingRuntimeProbeInput;

impl wefton_execution_ports::transport::RuntimeProbeInputPort for RefusingRuntimeProbeInput {
    fn context(
        &self,
        _runtime_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::RuntimeProbeContextInput,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "service dependency unavailable".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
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
