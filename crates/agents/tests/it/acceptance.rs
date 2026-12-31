use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Default)]
struct Poison {
    calls: AtomicUsize,
}

impl wefton_state_ports::store::StatePorts for Poison {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, wefton_foundation::core_error::WeftonError>
    {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
}

impl wefton_execution_ports::clock::ClockPort for Poison {
    fn now(&self) -> std::time::SystemTime {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn sleep(&self, _ms: u64) {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
}

impl wefton_feature_ports::projects::ProjectService for Poison {
    fn projects(
        &self,
    ) -> Result<
        Vec<wefton_feature_ports::projects::ProjectRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn worktrees(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_feature_ports::projects::WorktreeRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn select_environment(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_feature_ports::projects::EnvironmentSelection,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn set_sandbox(
        &self,
        _request: &wefton_feature_ports::projects::SandboxSetRequest,
        _mutate: Option<&mut wefton_feature_ports::projects::SandboxMutation>,
    ) -> Result<
        wefton_feature_ports::projects::ProjectSandbox,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn active_worktree_count(
        &self,
        _project_id: &str,
    ) -> Result<usize, wefton_foundation::core_error::WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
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
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn get_project(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_feature_ports::projects::ProjectRecord,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn effective_project_limits(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
}

impl wefton_feature_ports::models::ModelService for Poison {
    fn catalog(
        &self,
    ) -> Result<
        Vec<wefton_feature_ports::models::CatalogEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn provider_identity(
        &self,
        _provider_id: &str,
    ) -> Result<
        wefton_feature_ports::models::CatalogEntry,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn route(
        &self,
        _model_id: &str,
    ) -> Result<wefton_feature_ports::models::RoutePolicy, wefton_foundation::core_error::WeftonError>
    {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn cost_policy(
        &self,
    ) -> Result<wefton_feature_ports::models::CostPolicy, wefton_foundation::core_error::WeftonError>
    {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn sync(
        &self,
        _request: &wefton_feature_ports::models::SyncRequest,
    ) -> Result<
        wefton_feature_ports::models::ModelSyncSummary,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn model_policy(
        &self,
        _project_id: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
}

impl wefton_feature_ports::plugins::PluginService for Poison {
    fn manifest_inventory(
        &self,
    ) -> Result<
        Vec<wefton_feature_ports::plugins::ManifestEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn approve(
        &self,
        _plugin_id: &str,
    ) -> Result<
        wefton_feature_ports::plugins::ManifestEntry,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn probe(
        &self,
        _plugin_id: &str,
    ) -> Result<
        wefton_feature_ports::plugins::ProbeReport,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
}

impl wefton_execution_ports::isolation_backend::IsolationBackend for Poison {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), wefton_foundation::core_error::WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn engine_command_tail(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
        _max_bytes: usize,
    ) -> Result<(i32, Vec<u8>, bool), wefton_foundation::core_error::WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn probe(
        &self,
        _request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<
        wefton_contracts::platform_records::BackendProbeResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn spawn(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn network_apply(
        &self,
        _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<
        wefton_execution_ports::isolation_backend::NetworkApplyResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn exec_bounded(
        &self,
        _request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<
        wefton_execution_ports::isolation_backend::BoundedExecResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn run_check(
        &self,
        _request: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
        _clock: &dyn wefton_execution_ports::clock::ClockPort,
        _cancel: &dyn Fn() -> Result<bool, wefton_foundation::core_error::WeftonError>,
        _on_output: &mut wefton_execution_ports::isolation_backend::CheckOutputCallback<'_>,
    ) -> Result<
        wefton_execution_ports::isolation_backend::CheckExecutionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
}

impl wefton_execution_ports::process::LocalProbePort for Poison {
    fn probe_local_executable(
        &self,
        _request: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<
        wefton_execution_ports::process::LocalProbeResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn is_pid_alive(&self, _pid: u32) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
}

impl wefton_execution_ports::process::ProcessPort for Poison {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<
        Option<wefton_execution_ports::process::ChildExit>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_execution_ports::process::ChildHandle,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeLivenessResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<
        wefton_contracts::activity_event::ProcessActivitySample,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn cancellation_requested(
        &self,
        _cancel_ref: &str,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
}

impl wefton_execution_ports::runner_host::RunnerHostPort for Poison {
    fn daemon_spawn_request(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_execution_ports::process::ProcessSpawnRequest,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn self_pid(&self) -> Result<u32, wefton_foundation::core_error::WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn process_start_identity(
        &self,
        _pid: u32,
        _timeout: std::time::Duration,
    ) -> Result<Option<std::time::SystemTime>, wefton_foundation::core_error::WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn terminate_tree(
        &self,
        _pid: u32,
        _expected_start: Option<std::time::SystemTime>,
        _policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _timeout: std::time::Duration,
    ) -> Result<
        wefton_execution_ports::runner_host::RunnerTerminationOutcome,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
}

impl wefton_feature_ports::sessions::SessionService for Poison {
    fn run_host(
        &self,
        _request: &wefton_feature_ports::sessions::SessionHostRequest,
    ) -> Result<
        wefton_feature_ports::sessions::SessionHostOutcome,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn session_command(
        &self,
        _command: &wefton_feature_ports::sessions::SessionCommand,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn start_turn(
        &self,
        _request: &wefton_contracts::turn_contract::TurnRequest,
        _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn cancel_turn(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<
        wefton_contracts::turn_contract::CloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn close_session(
        &self,
        _request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> Result<
        wefton_contracts::turn_contract::CloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn assemble_prompt(
        &self,
        _session_id: &str,
    ) -> Result<
        wefton_feature_ports::sessions::PromptAssembly,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn claim_work(
        &self,
        _identity: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<
        wefton_contracts::platform_tree_records::WorkClaimResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn latest_event(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_contracts::usage_outcome_records::UsageLifecycleEvent,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn run_durations(
        &self,
        _project_id: &str,
        _run_ids: &[String],
    ) -> Result<
        Vec<wefton_feature_ports::sessions::RunDuration>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, wefton_foundation::core_error::WeftonError>
    {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, wefton_foundation::core_error::WeftonError>
    {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn run_status(
        &self,
        _run_id: &str,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, wefton_foundation::core_error::WeftonError>
    {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, wefton_foundation::core_error::WeftonError>
    {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<
        Vec<wefton_feature_ports::sessions::RunListRow>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn stop_session(
        &self,
        _agent: &str,
        _actor: &str,
        _project: Option<&str>,
        _grace: Option<std::time::Duration>,
        _force_unconfirmed: bool,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn runner_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
    fn reconcile_runs(
        &self,
        _request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
    ) -> Result<
        Vec<wefton_contracts::platform_recovery_records::RecoveryItem>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected port call")
    }
}

fn constructor_counts() -> (usize, usize, usize, usize, usize, usize) {
    let state = Arc::new(Poison::default());
    let projects = Arc::new(Poison::default());
    let models = Arc::new(Poison::default());
    let plugins = Arc::new(Poison::default());
    let clock = Arc::new(Poison::default());
    let registry = Arc::new(wefton_agents::agent_registry::agent_registry(
        state.clone(),
        clock.clone(),
    ));
    let lifecycle = wefton_agents::agent_lifecycle::agent_lifecycle(
        state.clone(),
        projects.clone(),
        models.clone(),
        plugins.clone(),
        registry.clone(),
        clock.clone(),
    );
    let counts = (
        Arc::strong_count(&state),
        Arc::strong_count(&projects),
        Arc::strong_count(&models),
        Arc::strong_count(&plugins),
        Arc::strong_count(&registry),
        Arc::strong_count(&clock),
    );
    for port in [&state, &projects, &models, &plugins, &clock] {
        assert!(
            port.calls.load(Ordering::SeqCst) == 0,
            "no construction calls"
        );
    }
    drop(lifecycle);
    assert!(Arc::strong_count(&registry) == 1, "registry released");

    let backend = Arc::new(Poison::default());
    let sessions = Arc::new(Poison::default());
    let probe = Arc::new(Poison::default());
    let host = Arc::new(Poison::default());
    let process = Arc::new(Poison::default());
    let runner = wefton_agents::runner_svc::runner_service(
        state.clone(),
        backend.clone(),
        sessions.clone(),
        clock.clone(),
        probe.clone(),
        host.clone(),
        process.clone(),
    );
    for port in [&state, &backend, &sessions, &clock, &probe, &host, &process] {
        assert!(
            port.calls.load(Ordering::SeqCst) == 0,
            "runner construction makes no calls"
        );
    }
    assert!(Arc::strong_count(&process) == 2, "runner retains process");
    drop(runner);
    counts
}

#[test]
fn retains_state_without_calls() {
    assert!(constructor_counts().0 == 3, "same state retained");
}

#[test]
fn retains_projects_without_calls() {
    assert!(constructor_counts().1 == 2, "same projects retained");
}

#[test]
fn retains_models_without_calls() {
    assert!(constructor_counts().2 == 2, "same models retained");
}

#[test]
fn retains_plugins_without_calls() {
    assert!(constructor_counts().3 == 2, "same plugins retained");
}

#[test]
fn retains_registry_without_calls() {
    assert!(constructor_counts().4 == 2, "same registry retained");
}

#[test]
fn retains_clock_without_calls() {
    assert!(constructor_counts().5 == 3, "same clock retained");
}
