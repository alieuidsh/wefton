use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
pub struct FailState {
    pub calls: AtomicUsize,
}

impl wefton_state_ports::store::StatePorts for FailState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state store call");
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state audit call");
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state filesystem call");
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state credentials call");
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, wefton_foundation::core_error::WeftonError>
    {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state project_store call");
    }
}

#[derive(Default)]
pub struct FailProcess {
    pub calls: AtomicUsize,
}

impl wefton_execution_ports::process::ProcessPort for FailProcess {
    fn git_runner(&self) -> &dyn wefton_execution_ports::process::GitRunPort {
        &crate::plain_git::PlainGit
    }

    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<
        Option<wefton_execution_ports::process::ChildExit>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected process wait_exit call");
    }
    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected process spawn_detached call");
    }
    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_execution_ports::process::ChildHandle,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected process spawn call");
    }
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeLivenessResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected process check_fresh_identity call");
    }
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<
        wefton_contracts::activity_event::ProcessActivitySample,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected process sample_activity call");
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected process close_tree call");
    }
}

#[derive(Default)]
pub struct FailBackend {
    pub calls: AtomicUsize,
}

impl wefton_execution_ports::isolation_backend::IsolationBackend for FailBackend {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), wefton_foundation::core_error::WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected backend engine_command call");
    }
    fn probe(
        &self,
        _request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<
        wefton_contracts::platform_records::BackendProbeResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected backend probe call");
    }
    fn spawn(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected backend spawn call");
    }
    fn network_apply(
        &self,
        _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<
        wefton_execution_ports::isolation_backend::NetworkApplyResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected backend network_apply call");
    }
    fn exec_bounded(
        &self,
        _request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<
        wefton_execution_ports::isolation_backend::BoundedExecResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.calls.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected backend exec_bounded call");
    }
}

#[derive(Default)]
pub struct FailAgents {
    pub calls: AtomicUsize,
}

fn fail_agents(calls: &AtomicUsize, what: &str) -> ! {
    calls.fetch_add(1, Ordering::SeqCst);
    panic!("unexpected agents {what} call");
}

impl wefton_feature_ports::agents::AgentService for FailAgents {
    fn roster(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_feature_ports::agents::AgentRosterEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        fail_agents(&self.calls, "roster")
    }
    fn current_leader(
        &self,
        _project_id: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        fail_agents(&self.calls, "current_leader")
    }
    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_feature_ports::agents::AdmittedWorkSummary>,
        wefton_foundation::core_error::WeftonError,
    > {
        fail_agents(&self.calls, "admitted_work")
    }
    fn bindings(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_contracts::usage_records::UsageBinding>,
        wefton_foundation::core_error::WeftonError,
    > {
        fail_agents(&self.calls, "bindings")
    }
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<
        Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        fail_agents(&self.calls, "capabilities")
    }
    fn wait_agent_lock(
        &self,
        _request: &wefton_feature_ports::agents::AgentLockRequest,
        _wait: std::time::Duration,
    ) -> Result<
        Box<dyn wefton_feature_ports::agents::AgentLockHandle>,
        wefton_foundation::core_error::WeftonError,
    > {
        fail_agents(&self.calls, "wait_agent_lock")
    }
    fn get_agent(
        &self,
        _agent_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "get_agent")
    }
    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        fail_agents(&self.calls, "resolve_agent_id")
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
        fail_agents(&self.calls, "list_agent_rows")
    }
    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "spawn_agent")
    }
    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        fail_agents(&self.calls, "retire_agent")
    }
    fn get_agent_refs(
        &self,
        _agent_id: &str,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        fail_agents(&self.calls, "get_agent_refs")
    }
    fn inspect_agent(
        &self,
        _agent_id: &str,
        _limit: u32,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "inspect_agent")
    }
    fn leader_status(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "leader_status")
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "transfer_leadership")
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
        fail_agents(&self.calls, "insights_for")
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "say_agent")
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "ask_agent")
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "begin_ask")
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "wait_run")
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
        fail_agents(&self.calls, "agent_runs")
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "request_status")
    }
    fn runner_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "runner_status")
    }
    fn active_worktree_count(
        &self,
        _project_id: &str,
    ) -> Result<usize, wefton_foundation::core_error::WeftonError> {
        fail_agents(&self.calls, "active_worktree_count")
    }
}

pub struct TempDir {
    pub path: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let dir = tempfile::Builder::new()
            .prefix(&format!("f-maintenance-77 {tag} 空間 CJK-"))
            .tempdir()
            .unwrap();
        let path = dir.path().to_path_buf();
        println!("temp dir: {}", path.display());
        Self { path, _dir: dir }
    }

    pub fn seed(&self) -> Vec<(std::path::PathBuf, Vec<u8>)> {
        let files = vec![
            ("claim-token.sentinel", b"claim-sentinel-bytes".to_vec()),
            (
                "retention-marker.sentinel",
                b"marker-sentinel-bytes".to_vec(),
            ),
            (
                "retention-warning.sentinel",
                b"warning-sentinel-bytes".to_vec(),
            ),
        ];
        let mut seeded = Vec::new();
        for (name, bytes) in files {
            let path = self.path.join(name);
            std::fs::write(&path, &bytes).unwrap();
            seeded.push((path, bytes));
        }
        seeded
    }

    pub fn assert_unchanged(&self, seeded: &[(std::path::PathBuf, Vec<u8>)]) {
        for (path, bytes) in seeded {
            let current = std::fs::read(path).unwrap();
            assert_eq!(
                &current,
                bytes,
                "sentinel bytes changed: {}",
                path.display()
            );
            assert!(
                path.starts_with(&self.path),
                "sentinel left temp dir: {}",
                path.display()
            );
        }
        let mut names: Vec<String> = std::fs::read_dir(&self.path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            // Fixture artifacts of the real credential store bound by
            // MemState::new (not writes by the code under test):
            // `credentials.lock` at top level on Unix, the `credentials/`
            // directory on Windows (FileCredentialStore::open ensures it).
            .filter(|name| name != "credentials.lock" && name != "credentials")
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                "claim-token.sentinel".to_string(),
                "retention-marker.sentinel".to_string(),
                "retention-warning.sentinel".to_string(),
            ],
            "temp dir membership changed"
        );
    }
}

pub fn make_project(data_dir: &std::path::Path) -> wefton_feature_ports::projects::ProjectRecord {
    let _ = data_dir;
    wefton_feature_ports::projects::ProjectRecord {
        id: "p-77".to_string(),
        name: "p-77".to_string(),
        repo: Some("https://example.invalid/p-77.git".to_string()),
        policy: wefton_foundation::core_error::JsonValue::Null,
        created_at: std::time::SystemTime::UNIX_EPOCH,
    }
}

pub fn process_calls(process: &FailProcess) -> usize {
    process.calls.load(Ordering::SeqCst)
}

pub fn backend_calls(backend: &FailBackend) -> usize {
    backend.calls.load(Ordering::SeqCst)
}

pub fn agent_calls(agents: &FailAgents) -> usize {
    agents.calls.load(Ordering::SeqCst)
}

mod memory;
pub use memory::*;
#[derive(Default)]
pub struct EmptyAgents {
    pub calls: AtomicUsize,
}

impl wefton_feature_ports::agents::AgentService for EmptyAgents {
    fn roster(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_feature_ports::agents::AgentRosterEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        fail_agents(&self.calls, "roster")
    }
    fn current_leader(
        &self,
        _project_id: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        fail_agents(&self.calls, "current_leader")
    }
    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_feature_ports::agents::AdmittedWorkSummary>,
        wefton_foundation::core_error::WeftonError,
    > {
        fail_agents(&self.calls, "admitted_work")
    }
    fn bindings(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_contracts::usage_records::UsageBinding>,
        wefton_foundation::core_error::WeftonError,
    > {
        fail_agents(&self.calls, "bindings")
    }
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<
        Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        fail_agents(&self.calls, "capabilities")
    }
    fn wait_agent_lock(
        &self,
        _request: &wefton_feature_ports::agents::AgentLockRequest,
        _wait: std::time::Duration,
    ) -> Result<
        Box<dyn wefton_feature_ports::agents::AgentLockHandle>,
        wefton_foundation::core_error::WeftonError,
    > {
        fail_agents(&self.calls, "wait_agent_lock")
    }
    fn get_agent(
        &self,
        _agent_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "get_agent")
    }
    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        fail_agents(&self.calls, "resolve_agent_id")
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
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(Vec::new())
    }
    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "spawn_agent")
    }
    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        fail_agents(&self.calls, "retire_agent")
    }
    fn get_agent_refs(
        &self,
        _agent_id: &str,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        fail_agents(&self.calls, "get_agent_refs")
    }
    fn inspect_agent(
        &self,
        _agent_id: &str,
        _limit: u32,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "inspect_agent")
    }
    fn leader_status(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "leader_status")
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "transfer_leadership")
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
        fail_agents(&self.calls, "insights_for")
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "say_agent")
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "ask_agent")
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "begin_ask")
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "wait_run")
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
        fail_agents(&self.calls, "agent_runs")
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "request_status")
    }
    fn runner_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        fail_agents(&self.calls, "runner_status")
    }
    fn active_worktree_count(
        &self,
        _project_id: &str,
    ) -> Result<usize, wefton_foundation::core_error::WeftonError> {
        fail_agents(&self.calls, "active_worktree_count")
    }
}
