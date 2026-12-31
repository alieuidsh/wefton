use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct Poison(AtomicUsize);
impl Poison {
    fn called(&self) -> ! {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected construction call")
    }
}

impl wefton_state_ports::store::StatePorts for Poison {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self.called()
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.called()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.called()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.called()
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, wefton_foundation::core_error::WeftonError>
    {
        self.called()
    }
}

impl wefton_feature_ports::agents::AgentService for Poison {
    fn roster(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_feature_ports::agents::AgentRosterEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn current_leader(
        &self,
        _project_id: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        self.called()
    }
    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_feature_ports::agents::AdmittedWorkSummary>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn bindings(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_contracts::usage_records::UsageBinding>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<
        Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn wait_agent_lock(
        &self,
        _request: &wefton_feature_ports::agents::AgentLockRequest,
        _wait: std::time::Duration,
    ) -> Result<
        Box<dyn wefton_feature_ports::agents::AgentLockHandle>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn get_agent(
        &self,
        _agent_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.called()
    }
    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        self.called()
    }
    fn list_agent_rows(
        &self,
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.called()
    }
    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn get_agent_refs(
        &self,
        _agent_id: &str,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn inspect_agent(
        &self,
        _agent_id: &str,
        _limit: u32,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.called()
    }
    fn leader_status(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.called()
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.called()
    }
    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.called()
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.called()
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.called()
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.called()
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.called()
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
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.called()
    }
    fn runner_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.called()
    }
    fn active_worktree_count(
        &self,
        _project_id: &str,
    ) -> Result<usize, wefton_foundation::core_error::WeftonError> {
        self.called()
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
        self.called()
    }
    fn session_command(
        &self,
        _command: &wefton_feature_ports::sessions::SessionCommand,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.called()
    }
    fn start_turn(
        &self,
        _request: &wefton_contracts::turn_contract::TurnRequest,
        _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn cancel_turn(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<
        wefton_contracts::turn_contract::CloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn close_session(
        &self,
        _request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> Result<
        wefton_contracts::turn_contract::CloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn assemble_prompt(
        &self,
        _session_id: &str,
    ) -> Result<
        wefton_feature_ports::sessions::PromptAssembly,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn claim_work(
        &self,
        _identity: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<
        wefton_contracts::platform_tree_records::WorkClaimResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn latest_event(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_contracts::usage_outcome_records::UsageLifecycleEvent,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn run_durations(
        &self,
        _project_id: &str,
        _run_ids: &[String],
    ) -> Result<
        Vec<wefton_feature_ports::sessions::RunDuration>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, wefton_foundation::core_error::WeftonError>
    {
        self.called()
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, wefton_foundation::core_error::WeftonError>
    {
        self.called()
    }
    fn run_status(
        &self,
        _run_id: &str,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, wefton_foundation::core_error::WeftonError>
    {
        self.called()
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, wefton_foundation::core_error::WeftonError>
    {
        self.called()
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
        self.called()
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.called()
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
        self.called()
    }
    fn runner_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.called()
    }
    fn reconcile_runs(
        &self,
        _request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
    ) -> Result<
        Vec<wefton_contracts::platform_recovery_records::RecoveryItem>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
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
        self.called()
    }
    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_execution_ports::process::ChildHandle,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeLivenessResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<
        wefton_contracts::activity_event::ProcessActivitySample,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn cancellation_requested(
        &self,
        _cancel_ref: &str,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        self.called()
    }
}

impl wefton_state_ports::filesystem::FilesystemPort for Poison {
    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, wefton_foundation::core_error::WeftonError>
    {
        self.called()
    }
    fn real_path(
        &self,
        _path: &std::path::Path,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
        self.called()
    }
    fn readable_dir(
        &self,
        _path: &std::path::Path,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        self.called()
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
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
        self.called()
    }
    fn disk_space(
        &self,
        _path: &std::path::Path,
    ) -> Result<(u64, u64), wefton_foundation::core_error::WeftonError> {
        self.called()
    }
}

impl wefton_execution_ports::clock::ClockPort for Poison {
    fn now(&self) -> std::time::SystemTime {
        self.called()
    }
    fn sleep(&self, _ms: u64) {
        self.called()
    }
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.called()
    }
}

#[test]
fn constructors_retain_inputs_without_calls() {
    let state = Arc::new(Poison(AtomicUsize::new(0)));
    let agents = Arc::new(Poison(AtomicUsize::new(0)));
    let sessions = Arc::new(Poison(AtomicUsize::new(0)));
    let clock = Arc::new(Poison(AtomicUsize::new(0)));
    let process = Arc::new(Poison(AtomicUsize::new(0)));
    let fs = Arc::new(Poison(AtomicUsize::new(0)));
    let copies = Arc::new(wefton_review::review_copy::review_copies(
        state.clone(),
        "project".to_string(),
        clock.clone(),
    ));
    let history = Arc::new(wefton_review::review_history::review_history(
        process.clone(),
        fs.clone(),
    ));
    let recorder = wefton_review::review_record::review_recorder(
        state.clone(),
        agents.clone(),
        copies.clone(),
    );
    assert!(state.0.load(Ordering::SeqCst) == 0, "state called");
    assert!(agents.0.load(Ordering::SeqCst) == 0, "agents called");
    assert!(clock.0.load(Ordering::SeqCst) == 0, "clock called");
    assert!(sessions.0.load(Ordering::SeqCst) == 0, "sessions called");
    assert!(process.0.load(Ordering::SeqCst) == 0, "process called");
    assert!(fs.0.load(Ordering::SeqCst) == 0, "filesystem called");
    assert!(Arc::strong_count(&state) == 3, "recorder state identity");
    assert!(Arc::strong_count(&agents) == 2, "recorder agents identity");
    assert!(Arc::strong_count(&copies) == 2, "recorder copies identity");
    let cli = wefton_review::review_verify_cli::review_cli(
        state.clone(),
        agents.clone(),
        sessions.clone(),
        history.clone(),
        copies.clone(),
    );
    assert!(state.0.load(Ordering::SeqCst) == 0, "state called");
    assert!(agents.0.load(Ordering::SeqCst) == 0, "agents called");
    assert!(sessions.0.load(Ordering::SeqCst) == 0, "sessions called");
    assert!(clock.0.load(Ordering::SeqCst) == 0, "clock called");
    assert!(process.0.load(Ordering::SeqCst) == 0, "process called");
    assert!(fs.0.load(Ordering::SeqCst) == 0, "filesystem called");
    assert!(Arc::strong_count(&state) == 4, "cli state identity");
    assert!(Arc::strong_count(&agents) == 3, "cli agents identity");
    assert!(Arc::strong_count(&sessions) == 2, "cli sessions identity");
    assert!(Arc::strong_count(&copies) == 3, "cli copies identity");
    assert!(Arc::strong_count(&history) == 2, "cli history identity");
    drop((recorder, cli));
    assert!(Arc::strong_count(&state) == 2, "state ownership released");
    assert!(Arc::strong_count(&agents) == 1, "agents ownership released");
    assert!(
        Arc::strong_count(&sessions) == 1,
        "sessions ownership released"
    );
    assert!(Arc::strong_count(&copies) == 1, "copies ownership released");
    assert!(
        Arc::strong_count(&history) == 1,
        "history ownership released"
    );
}
