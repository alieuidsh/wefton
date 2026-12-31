#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
pub mod graph_fixtures;

use std::sync::Arc;
use wefton_state_ports::store::{StatePorts, StorePort};

struct State;

impl StatePorts for State {
    fn store(&self) -> &dyn StorePort {
        panic!("unexpected state access")
    }

    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        panic!("unexpected audit access")
    }

    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        panic!("unexpected filesystem access")
    }

    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        panic!("unexpected credentials access")
    }

    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn StorePort, wefton_foundation::core_error::WeftonError> {
        panic!("unexpected project store access")
    }
}

#[test]
fn og_registry_retains_state_without_reading() {
    let state = Arc::new(State);
    assert_eq!(Arc::strong_count(&state), 1);
    let registry = wefton_plugins::registry::plugin_registry(state.clone());
    assert_eq!(Arc::strong_count(&state), 2);
    let cloned = registry.clone();
    assert_eq!(Arc::strong_count(&state), 3);
    drop(cloned);
    assert_eq!(Arc::strong_count(&state), 2);
    drop(registry);
    assert_eq!(Arc::strong_count(&state), 1);
}

use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
struct Recorder(AtomicUsize);

macro_rules! recording_impl {
    (impl $($trait:ident)::+ for Recorder { $(fn $name:ident (&$this:ident $(, $arg:ident: $ty:ty)* $(,)?) $(-> $ret:ty)?;)* }) => {
        impl $($trait)::+ for Recorder {
            $(fn $name(&$this, $($arg: $ty),*) $(-> $ret)? {
                $this.0.fetch_add(1, Ordering::SeqCst);
                panic!("unexpected recorder call")
            })*
        }
    };
}

recording_impl! {
impl wefton_execution_ports::process::ProcessPort for Recorder {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<
        Option<wefton_execution_ports::process::ChildExit>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    >;
    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_execution_ports::process::ChildHandle,
        wefton_foundation::core_error::WeftonError,
    >;
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeLivenessResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<
        wefton_contracts::activity_event::ProcessActivitySample,
        wefton_foundation::core_error::WeftonError,
    >;
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn cancellation_requested(
        &self,
        _cancel_ref: &str,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError>;
}
}

recording_impl! {
impl wefton_execution_ports::process::LocalProbePort for Recorder {
    fn probe_local_executable(
        &self,
        _request: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<
        wefton_execution_ports::process::LocalProbeResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn is_pid_alive(&self, _pid: u32) -> Result<bool, wefton_foundation::core_error::WeftonError>;
}
}

recording_impl! {
impl wefton_feature_ports::commands::CommandRegistry for Recorder {
    fn register(
        &self,
        _spec: wefton_feature_ports::commands::CommandSpec,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn commands(&self) -> Vec<wefton_feature_ports::commands::CommandSpec>;
    fn global_context(&self) -> wefton_feature_ports::commands::GlobalContext;
    fn sanitized_output(&self, _text: &str) -> wefton_feature_ports::commands::SanitizedOutput;
    fn help_schema(
        &self,
        _area: &str,
        _element: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn batch_result(
        &self,
        _request: &wefton_feature_ports::commands::BatchRequest,
    ) -> Result<
        Vec<wefton_feature_ports::commands::BatchOperationResult>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn register_schema(
        &self,
        _area: &str,
        _element: &str,
        _schema: wefton_foundation::core_error::JsonValue,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
}
}

recording_impl! {
impl wefton_state_ports::store::StatePorts for Recorder {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort;
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort;
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort;
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort;
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, wefton_foundation::core_error::WeftonError>;
}
}
recording_impl! {
impl wefton_state_ports::filesystem::FilesystemPort for Recorder {
    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, wefton_foundation::core_error::WeftonError>;
    fn real_path(
        &self,
        _path: &std::path::Path,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError>;
    fn readable_dir(
        &self,
        _path: &std::path::Path,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError>;
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    >;
    fn disk_space(
        &self,
        _path: &std::path::Path,
    ) -> Result<(u64, u64), wefton_foundation::core_error::WeftonError>;
}
}
recording_impl! {
impl wefton_state_ports::filesystem::LocalFolderGuard for Recorder {
    fn assert_local_folder(
        &self,
        _folder: &std::path::Path,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
}
}
recording_impl! {
impl wefton_state_ports::credentials::AgentTokenIssuer for Recorder {
    fn issue_agent_token(
        &self,
        _agent_id: &str,
        _project_id: &str,
        _ttl_seconds: u64,
    ) -> Result<String, wefton_foundation::core_error::WeftonError>;
}
}
recording_impl! {
impl wefton_state_ports::credentials::AgentTokenVerifier for Recorder {
    fn verify_agent_token(
        &self,
        _token: &str,
    ) -> Result<
        wefton_state_ports::credentials::AgentTokenClaims,
        wefton_foundation::core_error::WeftonError,
    >;
}
}
recording_impl! {
impl wefton_execution_ports::isolation_backend::IsolationBackend for Recorder {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), wefton_foundation::core_error::WeftonError>;
    fn engine_command_tail(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
        _max_bytes: usize,
    ) -> Result<(i32, Vec<u8>, bool), wefton_foundation::core_error::WeftonError>;
    fn probe(
        &self,
        _request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<
        wefton_contracts::platform_records::BackendProbeResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn spawn(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult;
    fn network_apply(
        &self,
        _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<
        wefton_execution_ports::isolation_backend::NetworkApplyResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn exec_bounded(
        &self,
        _request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<
        wefton_execution_ports::isolation_backend::BoundedExecResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn run_check(
        &self,
        _request: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
        _clock: &dyn wefton_execution_ports::clock::ClockPort,
        _cancel: &dyn Fn() -> Result<bool, wefton_foundation::core_error::WeftonError>,
        _on_output: &mut wefton_execution_ports::isolation_backend::CheckOutputCallback<'_>,
    ) -> Result<
        wefton_execution_ports::isolation_backend::CheckExecutionResult,
        wefton_foundation::core_error::WeftonError,
    >;
}
}
recording_impl! {
impl wefton_execution_ports::platform::RegistrationPort for Recorder {
    fn plan(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationPlanRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn apply(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationApplyRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn disable(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationDisableRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn remove(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationRemoveRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    >;
}
}
recording_impl! {
impl wefton_execution_ports::http::HttpPort for Recorder {
    fn transfer_from_hosts(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
        _hosts: &[String],
        _cancellation: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
    ) -> Result<
        wefton_execution_ports::http::HttpTransferResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn transfer(
        &self,
        _request: &wefton_execution_ports::http::HttpTransferRequest,
    ) -> Result<
        wefton_execution_ports::http::HttpTransferResult,
        wefton_foundation::core_error::WeftonError,
    >;
}
}
recording_impl! {
impl wefton_execution_ports::clock::ClockPort for Recorder {
    fn now(&self) -> std::time::SystemTime;
    fn sleep(&self, _ms: u64);
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn elapsed_origin(&self) -> Box<dyn Fn() -> std::time::Duration + Send + Sync>;
}
}
recording_impl! {
impl wefton_execution_ports::process::StatusExclusionPort for Recorder {
    fn exclude_from_status(
        &self,
        _repo: &std::path::Path,
        _entry: &str,
        _git: &wefton_foundation::git_repo::GitRepo,
    ) -> wefton_execution_ports::process::StatusExcludeOutcome;
}
}
recording_impl! {
impl wefton_execution_ports::runner_host::RunnerHostPort for Recorder {
    fn daemon_spawn_request(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_execution_ports::process::ProcessSpawnRequest,
        wefton_foundation::core_error::WeftonError,
    >;
    fn self_pid(&self) -> Result<u32, wefton_foundation::core_error::WeftonError>;
    fn process_start_identity(
        &self,
        _pid: u32,
        _timeout: std::time::Duration,
    ) -> Result<Option<std::time::SystemTime>, wefton_foundation::core_error::WeftonError>;
    fn terminate_tree(
        &self,
        _pid: u32,
        _expected_start: Option<std::time::SystemTime>,
        _policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _timeout: std::time::Duration,
    ) -> Result<
        wefton_execution_ports::runner_host::RunnerTerminationOutcome,
        wefton_foundation::core_error::WeftonError,
    >;
}
}
recording_impl! {
impl wefton_execution_ports::os_events::OsEventSource for Recorder {
    fn observe_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::OperationClock,
        wefton_foundation::core_error::WeftonError,
    >;
    fn run(
        &self,
        _scope: &wefton_contracts::platform_records::PlatformScope,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
        _on_event: &mut dyn FnMut(wefton_contracts::platform_recovery_records::LifecycleEvent),
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
}
}
recording_impl! {
impl wefton_execution_ports::transport::RuntimeProbeInputPort for Recorder {
    fn context(
        &self,
        _runtime_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::RuntimeProbeContextInput,
        wefton_foundation::core_error::WeftonError,
    >;
}
}

fn inputs(
    recorder: &Arc<Recorder>,
) -> (
    wefton_state_ports::compose::StateInputs,
    wefton_execution_ports::compose::ExecutionInputs,
) {
    let state = wefton_state_ports::compose::StateInputs {
        state: recorder.clone(),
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
        process: recorder.clone(),
        probe: recorder.clone(),
        backend: recorder.clone(),
        verification_probe: None,
        retained_backend: None,
        registration: recorder.clone(),
        http: recorder.clone(),
        clock: recorder.clone(),
        platform_scope: wefton_contracts::platform_records::PlatformScope {
            os: "test".into(),
            user_identity: "test".into(),
            data_dir_identity: "/fixture".into(),
            project_id: None,
        },
        transports: vec![],
        status_exclusion: recorder.clone(),
        runner_host: recorder.clone(),
        os_events: recorder.clone(),
        runtime_probe_inputs: recorder.clone(),
    };
    (state, execution)
}

#[test]
fn og_construct_binds_plugins_without_scan() {
    use wefton_feature_ports::compose::{
        BoundService, ServiceSlot, bound_service, service_graph, service_handles,
    };
    let recorder = Arc::new(Recorder::default());
    let (state, execution) = inputs(&recorder);
    let graph = service_graph(64).unwrap();
    let handles = Arc::new(service_handles(&graph));
    assert_eq!(
        wefton_plugins::registry::construct(&state, &execution, &handles),
        Ok(())
    );
    assert!(matches!(
        bound_service(&handles, ServiceSlot::Plugins),
        Ok(BoundService::Plugins(_))
    ));
    assert_eq!(recorder.0.load(Ordering::SeqCst), 0);
}

recording_impl! {
impl wefton_feature_ports::isolation::IsolationService for Recorder {
    fn authorize_launch(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> Result<
        wefton_feature_ports::isolation::AuthorizedLaunch,
        wefton_foundation::core_error::WeftonError,
    >;
    fn prepare_mount(
        &self,
        _plan: &wefton_feature_ports::isolation::MountPlan,
    ) -> Result<
        wefton_feature_ports::isolation::MountPlan,
        wefton_foundation::core_error::WeftonError,
    >;
    fn credential_context(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::UsageLaunchContext,
        wefton_foundation::core_error::WeftonError,
    >;
    fn egress_plan(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_feature_ports::isolation::EgressPlan,
        wefton_foundation::core_error::WeftonError,
    >;
    fn launch_context(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::UsageLaunchContext,
        wefton_foundation::core_error::WeftonError,
    >;
}
}
recording_impl! {
impl wefton_feature_ports::signin::SigninService for Recorder {
    fn plan_login(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_feature_ports::signin::LoginPlan, wefton_foundation::core_error::WeftonError>;
    fn login_status(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_feature_ports::signin::LoginStatus, wefton_foundation::core_error::WeftonError>;
    fn credential_reference(
        &self,
        _runtime_id: &str,
    ) -> Result<
        wefton_feature_ports::signin::CredentialReference,
        wefton_foundation::core_error::WeftonError,
    >;
    fn earlier_login_store(
        &self,
        _runtime_id: &str,
    ) -> Result<
        Option<wefton_feature_ports::signin::LoginStoreRecord>,
        wefton_foundation::core_error::WeftonError,
    >;
}
}
recording_impl! {
impl wefton_feature_ports::updates::UpdateService for Recorder {
    fn select_version(
        &self,
        _runtime_id: &str,
    ) -> Result<
        wefton_contracts::platform_policy_records::VersionSelectionResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn stage(
        &self,
        _version: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
    ) -> Result<
        wefton_feature_ports::updates::StagedVersion,
        wefton_foundation::core_error::WeftonError,
    >;
    fn lease(
        &self,
        _request: &wefton_contracts::platform_policy_records::LeaseRequest,
    ) -> Result<
        wefton_contracts::platform_policy_records::LeaseResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn lease_for_launch(
        &self,
        _request: &wefton_contracts::platform_policy_records::LeaseRequest,
        _commit: &mut dyn wefton_feature_ports::updates::NativeLaunchCommit,
    ) -> Result<
        wefton_contracts::platform_policy_records::LeaseResult,
        wefton_foundation::core_error::WeftonError,
    >;
}
}

#[test]
fn og_construct_order_does_not_require_isolation() {
    use wefton_feature_ports::compose::{
        BoundService, ServiceSlot, bind_service, bound_service, service_graph, service_handles,
    };
    for siblings_first in [false, true] {
        let recorder = Arc::new(Recorder::default());
        let (state, execution) = inputs(&recorder);
        let graph = service_graph(64).unwrap();
        let handles = Arc::new(service_handles(&graph));
        if !siblings_first {
            assert_eq!(
                wefton_plugins::registry::construct(&state, &execution, &handles),
                Ok(())
            );
        }
        assert_eq!(
            bind_service(&handles, BoundService::Isolation(recorder.clone())),
            Ok(())
        );
        assert_eq!(
            bind_service(&handles, BoundService::Signin(recorder.clone())),
            Ok(())
        );
        assert_eq!(
            bind_service(&handles, BoundService::Updates(recorder.clone())),
            Ok(())
        );
        if siblings_first {
            assert_eq!(
                wefton_plugins::registry::construct(&state, &execution, &handles),
                Ok(())
            );
        }
        assert!(matches!(
            bound_service(&handles, ServiceSlot::Plugins),
            Ok(BoundService::Plugins(_))
        ));
        assert_eq!(recorder.0.load(Ordering::SeqCst), 0);
    }
}

recording_impl! {
impl wefton_feature_ports::plugins::PluginService for Recorder {
    fn manifest_inventory(
        &self,
    ) -> Result<
        Vec<wefton_feature_ports::plugins::ManifestEntry>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn approve(
        &self,
        _plugin_id: &str,
    ) -> Result<
        wefton_feature_ports::plugins::ManifestEntry,
        wefton_foundation::core_error::WeftonError,
    >;
    fn probe(
        &self,
        _plugin_id: &str,
    ) -> Result<
        wefton_feature_ports::plugins::ProbeReport,
        wefton_foundation::core_error::WeftonError,
    >;
}
}
#[test]
fn og_duplicate_plugins_preserves_first() {
    use wefton_feature_ports::compose::{
        BoundService, ServiceSlot, bind_service, bound_service, service_graph, service_handles,
    };
    use wefton_feature_ports::plugins::PluginService;
    use wefton_foundation::core_error::ErrorCode;
    let recorder = Arc::new(Recorder::default());
    let (state, execution) = inputs(&recorder);
    let original: Arc<dyn PluginService> = recorder.clone();
    let mut graph = service_graph(64).unwrap();
    let handles = Arc::new(service_handles(&graph));
    assert_eq!(
        bind_service(&handles, BoundService::Plugins(original.clone())),
        Ok(())
    );
    let error = wefton_plugins::registry::construct(&state, &execution, &handles).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(
        error.message == "service slot Plugins is already bound",
        "duplicate binding message mismatch"
    );
    assert!(
        error.details.is_empty(),
        "duplicate binding details mismatch"
    );
    let proxy = match bound_service(&handles, ServiceSlot::Plugins) {
        Ok(BoundService::Plugins(bound)) => bound,
        _ => panic!("original Plugins binding missing"),
    };
    assert_eq!(recorder.0.load(Ordering::SeqCst), 0);
    let siblings = graph_fixtures::owner();
    let bindings = graph_fixtures::bindings(&siblings);
    assert_eq!(bindings.len(), 28, "all graph slots");
    for (slot, service) in bindings {
        if slot != ServiceSlot::Plugins {
            bind_service(&handles, service).unwrap();
        }
    }
    graph_fixtures::open_service_graph(&mut graph, &graph_fixtures::deadline()).unwrap();
    let forwarded =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| proxy.manifest_inventory()));
    assert!(
        forwarded.is_err(),
        "original recorder must receive the call"
    );
    assert_eq!(recorder.0.load(Ordering::SeqCst), 1);
    assert_eq!(siblings.0.load(Ordering::SeqCst), 0);
}

#[test]
fn og_closed_graph_refusal_is_effect_free() {
    use wefton_feature_ports::compose::{
        ServiceSlot, bound_service, service_graph, service_handles,
    };
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let recorder = Arc::new(Recorder::default());
    let (state, execution) = inputs(&recorder);
    let graph = service_graph(64).unwrap();
    let handles = Arc::new(service_handles(&graph));
    drop(graph);
    let error = wefton_plugins::registry::construct(&state, &execution, &handles).unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(
        error.message == "service graph is closed",
        "closed graph message mismatch"
    );
    assert!(
        error.details
            == std::collections::BTreeMap::from([(
                "reason".to_string(),
                JsonValue::String("service_graph_closed".to_string())
            )]),
        "closed graph details mismatch"
    );
    match bound_service(&handles, ServiceSlot::Plugins) {
        Err(error) => {
            assert_eq!(error.code, ErrorCode::Forbidden);
            assert!(
                error.message == "service graph is closed",
                "closed graph message mismatch"
            );
            assert!(
                error.details
                    == std::collections::BTreeMap::from([(
                        "reason".to_string(),
                        JsonValue::String("service_graph_closed".to_string())
                    )]),
                "closed graph details mismatch"
            );
        }
        Ok(_) => panic!("closed graph exposed a binding"),
    }
    assert_eq!(recorder.0.load(Ordering::SeqCst), 0);
}
