use std::sync::Arc;
use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_feature_ports::compose::{service_graph, service_handles};
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::store::{StatePorts, StorePort};

struct State;
impl StatePorts for State {
    fn store(&self) -> &dyn StorePort {
        panic!("unexpected state call")
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        panic!("unexpected state call")
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        panic!("unexpected state call")
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        panic!("unexpected state call")
    }
    fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
        panic!("unexpected state call")
    }
}

struct Backend;

#[test]
fn og_coordinator_retains_seven_inputs_without_probe() {
    let graph = service_graph(64).expect("graph");
    let handles: Vec<_> = (0..5)
        .map(|_| {
            Arc::new(ObservedHandle {
                _handle: service_handles(&graph),
            })
        })
        .collect();
    let state: Arc<dyn StatePorts> = Arc::new(State);
    let backend: Arc<dyn IsolationBackend> = Arc::new(Backend);
    let owner = wefton_isolation::launch::isolation_coordinator(
        backend.clone(),
        state.clone(),
        handles[0].clone(),
        handles[1].clone(),
        handles[2].clone(),
        handles[3].clone(),
        handles[4].clone(),
    );
    assert_eq!(Arc::strong_count(&state), 2);
    assert_eq!(Arc::strong_count(&backend), 2);
    for handle in &handles {
        assert_eq!(Arc::strong_count(handle), 2);
    }
    drop(owner);
    assert_eq!(Arc::strong_count(&state), 1);
    assert_eq!(Arc::strong_count(&backend), 1);
    for handle in &handles {
        assert_eq!(Arc::strong_count(handle), 1);
    }
}

#[test]
fn og_authorization_surfaces_are_not_constructor_probes() {
    let graph = service_graph(64).expect("graph");
    let handles = Arc::new(service_handles(&graph));
    let state: Arc<dyn StatePorts> = Arc::new(State);
    let backend: Arc<dyn IsolationBackend> = Arc::new(Backend);
    let owner = Arc::new(wefton_isolation::launch::isolation_coordinator(
        backend.clone(),
        state.clone(),
        handles.clone(),
        handles.clone(),
        handles.clone(),
        handles.clone(),
        handles.clone(),
    ));
    let _: Arc<dyn wefton_feature_ports::isolation::IsolationService> = owner.clone();
    let _: Arc<dyn wefton_feature_ports::isolation::LaunchAuthorization> = owner.clone();
    assert_eq!(Arc::strong_count(&state), 2);
    assert_eq!(Arc::strong_count(&backend), 2);
    assert_eq!(Arc::strong_count(&handles), 6);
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
    ($target:ty, $trait:path { $(fn $name:ident ($($arg:ident: $ty:ty),*) $(-> $ret:ty)?;)* }) => {
        impl $trait for $target {
            $(fn $name(&self, $($arg: $ty),*) $(-> $ret)? { panic!("unused test port") })*
        }
    };
}
unused_port!(UnusedPort, process::ProcessPort {
    fn wait_exit(_tree: &tree::ProcessTreeIdentity, _deadline: &records::PlatformDeadline) -> R<Option<process::ChildExit>>;
    fn spawn_detached(_request: &process::ProcessSpawnRequest) -> R<tree::ProcessTreeIdentity>;
    fn spawn(_request: &process::ProcessSpawnRequest) -> R<process::ChildHandle>;
    fn check_fresh_identity(_request: &tree::TreeLivenessRequest) -> R<tree::TreeLivenessResult>;
    fn sample_activity(_tree: &tree::ProcessTreeIdentity) -> R<activity_event::ProcessActivitySample>;
    fn close_tree(_request: &tree::TreeCloseRequest) -> R<tree::TreeCloseResult>;
    fn cancellation_requested(_cancel_ref: &str) -> R<bool>;
});
unused_port!(UnusedPort, process::LocalProbePort {
    fn probe_local_executable(_request: &process::LocalProbeRequest) -> R<process::LocalProbeResult>;
    fn is_pid_alive(_pid: u32) -> R<bool>;
});
unused_port!(UnusedPort, process::StatusExclusionPort {
    fn exclude_from_status(_repo: &std::path::Path, _entry: &str,
_git: &wefton_foundation::git_repo::GitRepo) -> process::StatusExcludeOutcome;
});
unused_port!(Backend, backend::IsolationBackend {
    fn engine_command(_argv: &[String], _timeout: std::time::Duration) -> R<(i32, Vec<u8>, Vec<u8>)>;
    fn engine_command_tail(_argv: &[String], _timeout: std::time::Duration, _max_bytes: usize) -> R<(i32, Vec<u8>, bool)>;
    fn run_check(_request: &backend::CheckExecutionRequest, _clock: &dyn clock::ClockPort, _cancel: &dyn Fn() -> R<bool>, _on_output: &mut backend::CheckOutputCallback<'_>) -> R<backend::CheckExecutionResult>;
    fn probe(_request: &records::BackendProbeRequest) -> R<records::BackendProbeResult>;
    fn spawn(_request: &records::BackendSpawnRequest) -> records::BackendLaunchResult;
    fn network_apply(_request: &records::NetworkApplyRequest) -> R<backend::NetworkApplyResult>;
    fn exec_bounded(_request: &records::BoundedExecRequest) -> R<backend::BoundedExecResult>;
});
unused_port!(UnusedPort, platform::RegistrationPort {
    fn plan(_request: &platform::RegistrationPlanRequest) -> R<recovery::RegistrationResult>;
    fn apply(_request: &platform::RegistrationApplyRequest, _claim: &tree::LifecycleClaim) -> R<recovery::RegistrationResult>;
    fn disable(_request: &platform::RegistrationDisableRequest, _claim: &tree::LifecycleClaim) -> R<recovery::RegistrationResult>;
    fn remove(_request: &platform::RegistrationRemoveRequest, _claim: &tree::LifecycleClaim) -> R<recovery::RegistrationResult>;
});
unused_port!(UnusedPort, http::HttpPort {
    fn transfer_from_hosts(_request: &http::HttpTransferRequest, _hosts: &[String], _cancellation: Option<&dyn turn_contract::CancellationState>) -> R<http::HttpTransferResult>;
    fn transfer(_request: &http::HttpTransferRequest) -> R<http::HttpTransferResult>;
});
impl clock::ClockPort for UnusedPort {
    fn now(&self) -> std::time::SystemTime {
        panic!("unexpected clock call")
    }
    fn sleep(&self, _: u64) {
        panic!("unexpected clock call")
    }
    fn reconcile_clock(&self, _: &policy::OperationClock) -> R<policy::ClockReconcileResult> {
        panic!("unexpected clock call")
    }
    fn elapsed_origin(&self) -> Box<dyn Fn() -> std::time::Duration + Send + Sync> {
        panic!("unexpected clock call")
    }
}
unused_port!(UnusedPort, runner_host::RunnerHostPort {
    fn daemon_spawn_request(_project_id: &str) -> R<process::ProcessSpawnRequest>;
    fn self_pid() -> R<u32>;
    fn process_start_identity(_pid: u32, _timeout: std::time::Duration) -> R<Option<std::time::SystemTime>>;
    fn terminate_tree(_pid: u32, _expected_start: Option<std::time::SystemTime>, _policy: runner_host::RunnerTerminationPolicy, _timeout: std::time::Duration) -> R<runner_host::RunnerTerminationOutcome>;
});
unused_port!(UnusedPort, os_events::OsEventSource {
    fn observe_clock(_clock: &policy::OperationClock) -> R<policy::OperationClock>;
    fn run(_scope: &records::PlatformScope, _deadline: &records::PlatformDeadline, _on_event: &mut dyn FnMut(recovery::LifecycleEvent)) -> R<()>;
});
struct Recorder;
struct ObservedHandle {
    _handle: wefton_feature_ports::compose::ServiceHandles,
}

impl wefton_state_ports::filesystem::FilesystemPort for Recorder {
    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, wefton_foundation::core_error::WeftonError>
    {
        panic!("unexpected constructor call")
    }
    fn real_path(
        &self,
        _path: &std::path::Path,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
        panic!("unexpected constructor call")
    }
    fn readable_dir(
        &self,
        _path: &std::path::Path,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        panic!("unexpected constructor call")
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected constructor call")
    }
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected constructor call")
    }
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected constructor call")
    }
    fn disk_space(
        &self,
        _path: &std::path::Path,
    ) -> Result<(u64, u64), wefton_foundation::core_error::WeftonError> {
        panic!("unexpected constructor call")
    }
}

impl wefton_state_ports::filesystem::LocalFolderGuard for Recorder {
    fn assert_local_folder(
        &self,
        _folder: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        panic!("unexpected constructor call")
    }
}

impl wefton_state_ports::credentials::AgentTokenIssuer for Recorder {
    fn issue_agent_token(
        &self,
        _agent_id: &str,
        _project_id: &str,
        _ttl_seconds: u64,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        panic!("unexpected constructor call")
    }
}

impl wefton_state_ports::credentials::AgentTokenVerifier for Recorder {
    fn verify_agent_token(
        &self,
        _token: &str,
    ) -> Result<
        wefton_state_ports::credentials::AgentTokenClaims,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected constructor call")
    }
}

impl wefton_execution_ports::transport::RuntimeProbeInputPort for Recorder {
    fn context(
        &self,
        _runtime_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::RuntimeProbeContextInput,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unexpected constructor call")
    }
}

macro_rules! impl_signin_fake {
    ($target:ty) => {
        impl wefton_feature_ports::signin::SigninService for $target {
            fn plan_login(
                &self,
                _runtime_id: &str,
            ) -> Result<
                wefton_feature_ports::signin::LoginPlan,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn login_status(
                &self,
                _runtime_id: &str,
            ) -> Result<
                wefton_feature_ports::signin::LoginStatus,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn credential_reference(
                &self,
                _runtime_id: &str,
            ) -> Result<
                wefton_feature_ports::signin::CredentialReference,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn earlier_login_store(
                &self,
                _runtime_id: &str,
            ) -> Result<
                Option<wefton_feature_ports::signin::LoginStoreRecord>,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
        }
    };
}
impl_signin_fake!(Recorder);
impl_signin_fake!(ObservedHandle);

macro_rules! impl_policy_fake {
    ($target:ty) => {
        impl wefton_feature_ports::policy::PolicyService for $target {
            fn approval(
                &self,
                _action: &str,
            ) -> Result<
                wefton_feature_ports::policy::ApprovalDecision,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn guard(
                &self,
                _action: &str,
            ) -> Result<
                wefton_feature_ports::policy::GuardDecision,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn presets(
                &self,
            ) -> Result<
                Vec<wefton_feature_ports::policy::PolicyPreset>,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn call_policy(
                &self,
                _preset_id: &str,
            ) -> Result<
                wefton_feature_ports::policy::PolicyPreset,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn request_approval(
                &self,
                _project_id: &str,
                _actor: &str,
                _action: &str,
                _scope: Option<&str>,
                _rationale: &str,
                _expires_in_ms: u64,
            ) -> Result<
                wefton_foundation::core_error::JsonValue,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn list_approvals(
                &self,
                _project_id: &str,
            ) -> Result<
                Vec<wefton_foundation::core_error::JsonValue>,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn decide_approval(
                &self,
                _approval_id: &str,
                _principal: &str,
                _decision: &str,
            ) -> Result<
                wefton_foundation::core_error::JsonValue,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn effective_project_limits(
                &self,
                _project_id: &str,
            ) -> Result<
                wefton_foundation::core_error::JsonValue,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
        }
    };
}
impl_policy_fake!(Recorder);
impl_policy_fake!(ObservedHandle);

macro_rules! impl_projects_fake {
    ($target:ty) => {
        impl wefton_feature_ports::projects::ProjectService for $target {
            fn projects(
                &self,
            ) -> Result<
                Vec<wefton_feature_ports::projects::ProjectRecord>,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn worktrees(
                &self,
                _project_id: &str,
            ) -> Result<
                Vec<wefton_feature_ports::projects::WorktreeRecord>,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn select_environment(
                &self,
                _project_id: &str,
            ) -> Result<
                wefton_feature_ports::projects::EnvironmentSelection,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn set_sandbox(
                &self,
                _request: &wefton_feature_ports::projects::SandboxSetRequest,
                _mutate: Option<&mut wefton_feature_ports::projects::SandboxMutation>,
            ) -> Result<
                wefton_feature_ports::projects::ProjectSandbox,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn active_worktree_count(
                &self,
                _project_id: &str,
            ) -> Result<usize, wefton_foundation::core_error::WeftonError> {
                panic!("unexpected constructor call")
            }
            fn open_project(
                &self,
                _name: &str,
                _repo: Option<&str>,
                _policy: Option<wefton_foundation::core_error::JsonValue>,
                _actor: &str,
            ) -> Result<
                wefton_feature_ports::projects::ProjectRecord,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn get_project(
                &self,
                _project_id: &str,
            ) -> Result<
                wefton_feature_ports::projects::ProjectRecord,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn effective_project_limits(
                &self,
                _project_id: &str,
            ) -> Result<
                wefton_foundation::core_error::JsonValue,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn prepare_worker_git_copy(
                &self,
                _request: &wefton_feature_ports::projects::WorkerGitCopyRequest,
            ) -> Result<
                wefton_feature_ports::projects::WorkerGitCopy,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn hand_back_worker_git(
                &self,
                _request: &wefton_feature_ports::projects::WorkerGitHandbackRequest,
            ) -> Result<
                wefton_contracts::platform_policy_records::GitMetadataAuthority,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn release_worker_git_copy(
                &self,
                _request: &wefton_feature_ports::projects::WorkerGitCopyReleaseRequest,
            ) -> Result<
                wefton_feature_ports::projects::WorkerGitCopyRelease,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn sync_worker_git(
                &self,
                _request: &wefton_feature_ports::projects::WorkerGitSyncRequest,
            ) -> Result<
                wefton_feature_ports::projects::WorkerGitSyncResult,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
        }
    };
}
impl_projects_fake!(Recorder);
impl_projects_fake!(ObservedHandle);

macro_rules! impl_updates_fake {
    ($target:ty) => {
        impl wefton_feature_ports::updates::UpdateService for $target {
            fn select_version(
                &self,
                _runtime_id: &str,
            ) -> Result<
                wefton_contracts::platform_policy_records::VersionSelectionResult,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn stage(
                &self,
                _version: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
            ) -> Result<
                wefton_feature_ports::updates::StagedVersion,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn lease(
                &self,
                _request: &wefton_contracts::platform_policy_records::LeaseRequest,
            ) -> Result<
                wefton_contracts::platform_policy_records::LeaseResult,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn lease_for_launch(
                &self,
                _request: &wefton_contracts::platform_policy_records::LeaseRequest,
                _commit: &mut dyn wefton_feature_ports::updates::NativeLaunchCommit,
            ) -> Result<
                wefton_contracts::platform_policy_records::LeaseResult,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
        }
    };
}
impl_updates_fake!(Recorder);
impl_updates_fake!(ObservedHandle);

macro_rules! impl_lifecycle_fake {
    ($target:ty) => {
        impl wefton_feature_ports::lifecycle::LifecycleService for $target {
            fn register_tree(
                &self,
                _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            ) -> Result<
                wefton_contracts::platform_tree_records::TreeRegistrationResult,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn acquire_claim(
                &self,
                _request: &wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest,
            ) -> Result<
                wefton_contracts::platform_tree_records::LifecycleClaimResult,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn release_claim(
                &self,
                _request: &wefton_feature_ports::lifecycle::LifecycleClaimReleaseRequest,
            ) -> Result<
                wefton_contracts::platform_tree_records::LifecycleClaimResult,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn liveness(
                &self,
                _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
            ) -> Result<
                wefton_contracts::platform_tree_records::TreeLivenessResult,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
            fn close(
                &self,
                _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
            ) -> Result<
                wefton_contracts::platform_tree_records::TreeCloseResult,
                wefton_foundation::core_error::WeftonError,
            > {
                panic!("unexpected constructor call")
            }
        }
    };
}
impl_lifecycle_fake!(Recorder);
impl_lifecycle_fake!(ObservedHandle);

fn inputs() -> (
    wefton_state_ports::compose::StateInputs,
    wefton_execution_ports::compose::ExecutionInputs,
) {
    let unused = Arc::new(UnusedPort);
    let recorder = Arc::new(Recorder);
    let state = wefton_state_ports::compose::StateInputs {
        state: Arc::new(State),
        filesystem: recorder.clone(),
        folder_guard: recorder.clone(),
        token_issuer: recorder.clone(),
        token_verifier: recorder.clone(),
        held: Arc::new(wefton_foundation::redact::held_value_registry()),
        data_dir: "/fixture".into(),
    };
    struct NoGit;
    impl wefton_execution_ports::process::GitRunPort for NoGit {
        fn run_git(
            &self,
            _: &std::path::Path,
            _: &[String],
            _: &wefton_contracts::child_env::ChildEnvironment,
            _: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<
            wefton_execution_ports::process::GitRunOutput,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected Git call")
        }
    }
    let execution = wefton_execution_ports::compose::ExecutionInputs {
        child_environment: Default::default(),
        git_run: Arc::new(NoGit),
        process: unused.clone(),
        probe: unused.clone(),
        backend: Arc::new(Backend),
        verification_probe: None,
        retained_backend: None,
        registration: unused.clone(),
        http: unused.clone(),
        clock: unused.clone(),
        platform_scope: records::PlatformScope {
            os: "test".into(),
            user_identity: "user".into(),
            data_dir_identity: "fixture".into(),
            project_id: None,
        },
        transports: Vec::new(),
        status_exclusion: unused.clone(),
        runner_host: unused.clone(),
        os_events: unused,
        runtime_probe_inputs: recorder,
    };
    (state, execution)
}

fn assert_slots(handles: &wefton_feature_ports::compose::ServiceHandles) {
    use wefton_feature_ports::compose::{BoundService, ServiceSlot, bound_service};
    assert!(matches!(
        bound_service(handles, ServiceSlot::Isolation),
        Ok(BoundService::Isolation(_))
    ));
    assert!(matches!(
        bound_service(handles, ServiceSlot::Authorization),
        Ok(BoundService::Authorization(_))
    ));
}

#[test]
fn og_construct_all_siblings_unbound_is_ok() {
    let graph = service_graph(64).expect("graph");
    let handles = Arc::new(service_handles(&graph));
    let (state, execution) = inputs();
    assert!(matches!(
        wefton_isolation::launch::construct(&state, &execution, &handles),
        Ok(())
    ));
    assert_slots(&handles);
}

#[test]
fn og_construct_late_bind_each_sibling() {
    use wefton_feature_ports::compose::{BoundService, bind_service};
    for missing in 0..5 {
        let graph = service_graph(64).expect("graph");
        let handles = Arc::new(service_handles(&graph));
        let (state, execution) = inputs();
        let recorder = Arc::new(Recorder);
        let binding = |i| match i {
            0 => BoundService::Signin(recorder.clone()),
            1 => BoundService::Policy(recorder.clone()),
            2 => BoundService::Projects(recorder.clone()),
            3 => BoundService::Updates(recorder.clone()),
            _ => BoundService::Lifecycle(recorder.clone()),
        };
        for i in 0..5 {
            if i != missing {
                assert!(matches!(bind_service(&handles, binding(i)), Ok(())));
            }
        }
        assert!(matches!(
            wefton_isolation::launch::construct(&state, &execution, &handles),
            Ok(())
        ));
        assert!(matches!(bind_service(&handles, binding(missing)), Ok(())));
        assert_slots(&handles);
    }
}

#[test]
fn og_two_bindings_share_one_concrete_owner() {
    let graph = service_graph(64).expect("graph");
    let handles = Arc::new(service_handles(&graph));
    let (state, execution) = inputs();
    let base = (
        Arc::strong_count(&state.state),
        Arc::strong_count(&execution.backend),
        Arc::strong_count(&handles),
    );
    assert!(matches!(
        wefton_isolation::launch::construct(&state, &execution, &handles),
        Ok(())
    ));
    let counts = || {
        (
            Arc::strong_count(&state.state),
            Arc::strong_count(&execution.backend),
            Arc::strong_count(&handles),
        )
    };
    assert_eq!(counts(), (base.0 + 1, base.1 + 1, base.2 + 5));
    assert_slots(&handles);
    assert_eq!(counts(), (base.0 + 1, base.1 + 1, base.2 + 5));
    let extra = wefton_isolation::launch::isolation_coordinator(
        execution.backend.clone(),
        state.state.clone(),
        handles.clone(),
        handles.clone(),
        handles.clone(),
        handles.clone(),
        handles.clone(),
    );
    assert_eq!(counts(), (base.0 + 2, base.1 + 2, base.2 + 10));
    drop(extra);
    assert_eq!(counts(), (base.0 + 1, base.1 + 1, base.2 + 5));
    drop(graph);
    assert_eq!(counts(), base);
}

#[test]
fn og_duplicate_isolation_error_propagates() {
    use wefton_feature_ports::compose::{BoundService, ServiceSlot, bind_service, bound_service};
    let graph = service_graph(64).expect("graph");
    let handles = Arc::new(service_handles(&graph));
    let (state, execution) = inputs();
    let recorder = Arc::new(Recorder);
    assert!(matches!(
        bind_service(&handles, BoundService::Isolation(recorder.clone())),
        Ok(())
    ));
    let error = wefton_isolation::launch::construct(&state, &execution, &handles)
        .expect_err("duplicate isolation");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Conflict
    );
    assert!(
        error.message == "service slot Isolation is already bound",
        "message"
    );
    assert!(error.details.is_empty());
    match bound_service(&handles, ServiceSlot::Isolation) {
        Ok(BoundService::Isolation(_)) => {}
        _ => panic!("missing initial owner"),
    }
    let error = match bound_service(&handles, ServiceSlot::Authorization) {
        Err(error) => error,
        Ok(_) => panic!("authorization unexpectedly bound"),
    };
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::NotFound
    );
    assert!(
        error.message == "service slot Authorization is not bound",
        "message"
    );
    assert!(error.details.is_empty());
}

#[test]
fn og_duplicate_authorization_keeps_partial_graph_unpublished() {
    use wefton_feature_ports::compose::{BoundService, ServiceSlot, bind_service, bound_service};
    let graph = service_graph(64).expect("graph");
    let handles = Arc::new(service_handles(&graph));
    let (state, execution) = inputs();
    let recorder = Arc::new(Recorder);
    assert!(matches!(
        bind_service(&handles, BoundService::Authorization(recorder.clone())),
        Ok(())
    ));
    let error = wefton_isolation::launch::construct(&state, &execution, &handles)
        .expect_err("duplicate authorization");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Conflict
    );
    assert!(
        error.message == "service slot Authorization is already bound",
        "message"
    );
    assert!(error.details.is_empty());
    match bound_service(&handles, ServiceSlot::Authorization) {
        Ok(BoundService::Authorization(_)) => {}
        _ => panic!("missing initial owner"),
    }
}

#[test]
fn og_closed_graph_refuses_first_bind() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let graph = service_graph(64).expect("graph");
    let handles = Arc::new(service_handles(&graph));
    let (state, execution) = inputs();
    drop(graph);
    let error = wefton_isolation::launch::construct(&state, &execution, &handles)
        .expect_err("closed graph");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(error.message == "service graph is closed", "message");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("service_graph_closed".into()))
    );
    assert_eq!(error.details.len(), 1);
}

#[test]
fn edge_coordinator_retains_handles() {
    let graph = service_graph(64).expect("graph");
    let handles = Arc::new(service_handles(&graph));
    let state: Arc<dyn StatePorts> = Arc::new(State);
    let backend: Arc<dyn IsolationBackend> = Arc::new(Backend);
    let owner = wefton_isolation::launch::isolation_coordinator(
        backend.clone(),
        state.clone(),
        handles.clone(),
        handles.clone(),
        handles.clone(),
        handles.clone(),
        handles.clone(),
    );
    assert_eq!(Arc::strong_count(&handles), 6);
    drop(owner);
    assert_eq!(Arc::strong_count(&handles), 1);
}

#[test]
fn edge_construct_execution_inputs() {
    let graph = service_graph(64).expect("graph");
    let handles = Arc::new(service_handles(&graph));
    let (state, execution) = inputs();
    assert!(matches!(
        wefton_isolation::launch::construct(&state, &execution, &handles),
        Ok(())
    ));
    assert_slots(&handles);
}
unused_port!(Recorder, wefton_feature_ports::isolation::IsolationService {
    fn authorize_launch(_request: &wefton_contracts::platform_records::BackendSpawnRequest) -> Result< wefton_feature_ports::isolation::AuthorizedLaunch, WeftonError, >;
    fn prepare_mount(_plan: &wefton_feature_ports::isolation::MountPlan) -> Result< wefton_feature_ports::isolation::MountPlan, WeftonError, >;
    fn credential_context(_project_id: &str) -> Result< wefton_contracts::usage_records::UsageLaunchContext, WeftonError, >;
    fn egress_plan(_project_id: &str) -> Result< wefton_feature_ports::isolation::EgressPlan, WeftonError, >;
    fn launch_context(_project_id: &str) -> Result< wefton_contracts::usage_records::UsageLaunchContext, WeftonError, >;
});
unused_port!(Recorder, wefton_feature_ports::isolation::LaunchAuthorization {
    fn authorize(_policy: &wefton_contracts::platform_policy_records::EffectivePolicy) -> Result< wefton_contracts::platform_policy_records::PolicyDecisionResult, WeftonError, >;
    fn authorize_recovery(_request: &wefton_contracts::platform_policy_records::RecoveryPolicyRequest) -> Result< wefton_contracts::platform_policy_records::PolicyDecisionResult, WeftonError, >;
});
