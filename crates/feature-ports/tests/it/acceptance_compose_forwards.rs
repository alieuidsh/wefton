use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::compose::{BoundService, ServiceHandles, bind_service, service_handles};
use wefton_feature_ports::policy::PolicyService;
use wefton_feature_ports::projects::ProjectService;
use wefton_feature_ports::{policy, projects};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

#[path = "u_n01_graph_owner_support/mod.rs"]
pub mod compose_fixture_support;

fn finish_open(
    graph: &mut wefton_feature_ports::compose::ServiceGraph,
    handles: &wefton_feature_ports::compose::ServiceHandles,
) {
    let owner = compose_fixture_support::owner();
    for (slot, service) in compose_fixture_support::bindings(&owner) {
        if let Err(error) = wefton_feature_ports::compose::bound_service(handles, slot) {
            assert_eq!(error.code, ErrorCode::NotFound);
            wefton_feature_ports::compose::bind_service(handles, service).expect("bind filler");
        }
    }
    wefton_feature_ports::compose::open_service_graph(graph, &compose_fixture_support::deadline())
        .expect("open graph");
}

type R<T> = Result<T, WeftonError>;

#[derive(Debug, Clone, PartialEq)]
enum Call {
    Active(String),
    Open(String, Option<String>, Option<JsonValue>, String),
    Get(String),
    Limits(String),
    Copy(projects::WorkerGitCopyRequest),
    Handback(projects::WorkerGitHandbackRequest),
    Release(projects::WorkerGitCopyReleaseRequest),
    Sync(projects::WorkerGitSyncRequest),
}

struct ProjectOwner {
    calls: Mutex<Vec<Call>>,
    error: Option<WeftonError>,
}

struct PolicyOwner {
    calls: Mutex<Vec<Call>>,
    error: Option<WeftonError>,
}

struct AgentOwner {
    calls: Mutex<Vec<Call>>,
    error: Option<WeftonError>,
}

fn owner_error(operation: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "operation".to_string(),
        JsonValue::String(operation.to_string()),
    );
    details.insert(
        "attempt".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(23)),
    );
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("owner failure for {operation}"),
        details,
    }
}

fn unused_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "unused test fixture method".to_string(),
        details: BTreeMap::new(),
    }
}

fn project_record() -> projects::ProjectRecord {
    projects::ProjectRecord {
        id: "project-owner-sentinel-17".to_string(),
        name: "  owner project Ω  ".to_string(),
        repo: Some("repo://opaque/路径?x=%2F".to_string()),
        policy: nested_policy(),
        created_at: std::time::UNIX_EPOCH,
    }
}

fn nested_policy() -> JsonValue {
    let mut inner = BTreeMap::new();
    inner.insert("enabled".to_string(), JsonValue::Bool(true));
    inner.insert(
        "label".to_string(),
        JsonValue::String("  keep Ω  ".to_string()),
    );
    let mut root = BTreeMap::new();
    root.insert("nested".to_string(), JsonValue::Object(inner));
    root.insert(
        "count".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(91)),
    );
    JsonValue::Object(root)
}

fn projects_limits() -> JsonValue {
    JsonValue::Object(BTreeMap::from([(
        "source".to_string(),
        JsonValue::String("Projects-slot-limits-51".to_string()),
    )]))
}

fn policy_limits() -> JsonValue {
    JsonValue::Object(BTreeMap::from([(
        "source".to_string(),
        JsonValue::String("Policy-slot-limits-82".to_string()),
    )]))
}

impl ProjectOwner {
    fn new(error: Option<WeftonError>) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            error,
        })
    }
    fn note(&self, call: Call) {
        self.calls.lock().expect("call lock poisoned").push(call);
    }
    fn calls(&self) -> Vec<Call> {
        self.calls.lock().expect("call lock poisoned").clone()
    }
    fn result<T>(&self, value: T) -> R<T> {
        match &self.error {
            Some(error) => Err(error.clone()),
            None => Ok(value),
        }
    }
}

impl AgentOwner {
    fn new(error: Option<WeftonError>) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            error,
        })
    }
    fn note(&self, call: Call) {
        self.calls.lock().expect("call lock poisoned").push(call);
    }
    fn calls(&self) -> Vec<Call> {
        self.calls.lock().expect("call lock poisoned").clone()
    }
    fn result<T>(&self, value: T) -> R<T> {
        match &self.error {
            Some(error) => Err(error.clone()),
            None => Ok(value),
        }
    }
}

impl PolicyOwner {
    fn new(error: Option<WeftonError>) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            error,
        })
    }
    fn note(&self, call: Call) {
        self.calls.lock().expect("call lock poisoned").push(call);
    }
    fn calls(&self) -> Vec<Call> {
        self.calls.lock().expect("call lock poisoned").clone()
    }
    fn result<T>(&self, value: T) -> R<T> {
        match &self.error {
            Some(error) => Err(error.clone()),
            None => Ok(value),
        }
    }
}

impl ProjectService for ProjectOwner {
    fn projects(&self) -> R<Vec<projects::ProjectRecord>> {
        Err(unused_error())
    }
    fn worktrees(&self, _: &str) -> R<Vec<projects::WorktreeRecord>> {
        Err(unused_error())
    }
    fn select_environment(&self, _: &str) -> R<projects::EnvironmentSelection> {
        Err(unused_error())
    }
    fn set_sandbox(
        &self,
        _: &projects::SandboxSetRequest,
        _: Option<&mut projects::SandboxMutation>,
    ) -> R<projects::ProjectSandbox> {
        Err(unused_error())
    }
    fn active_worktree_count(&self, project_id: &str) -> R<usize> {
        self.note(Call::Active(project_id.to_string()));
        self.result(7)
    }
    fn open_project(
        &self,
        name: &str,
        repo: Option<&str>,
        policy: Option<JsonValue>,
        actor: &str,
    ) -> R<projects::ProjectRecord> {
        self.note(Call::Open(
            name.to_string(),
            repo.map(str::to_string),
            policy,
            actor.to_string(),
        ));
        self.result(project_record())
    }
    fn get_project(&self, project_id: &str) -> R<projects::ProjectRecord> {
        self.note(Call::Get(project_id.to_string()));
        self.result(project_record())
    }
    fn effective_project_limits(&self, project_id: &str) -> R<JsonValue> {
        self.note(Call::Limits(project_id.to_string()));
        self.result(projects_limits())
    }
    fn prepare_worker_git_copy(
        &self,
        request: &projects::WorkerGitCopyRequest,
    ) -> R<projects::WorkerGitCopy> {
        self.note(Call::Copy(request.clone()));
        self.result(projects::WorkerGitCopy {
            created: true,
            path: "owner".into(),
            branch: None,
            authority: authority(),
        })
    }
    fn hand_back_worker_git(
        &self,
        request: &projects::WorkerGitHandbackRequest,
    ) -> R<wefton_contracts::platform_policy_records::GitMetadataAuthority> {
        self.note(Call::Handback(request.clone()));
        self.result(authority())
    }
    fn release_worker_git_copy(
        &self,
        request: &projects::WorkerGitCopyReleaseRequest,
    ) -> R<projects::WorkerGitCopyRelease> {
        self.note(Call::Release(request.clone()));
        self.result(projects::WorkerGitCopyRelease {
            removed: true,
            kept_reason: None,
            shared_peers: vec![],
        })
    }
    fn sync_worker_git(
        &self,
        request: &projects::WorkerGitSyncRequest,
    ) -> R<projects::WorkerGitSyncResult> {
        self.note(Call::Sync(request.clone()));
        self.result(projects::WorkerGitSyncResult {
            from_head: "from".into(),
            original_head: "old".into(),
            snapshot: None,
            to_head: "new".into(),
            status: projects::WorkerGitSyncStatus::Synced,
            files: vec![],
        })
    }
}

impl AgentService for AgentOwner {
    fn roster(&self, _: &str) -> R<Vec<wefton_feature_ports::agents::AgentRosterEntry>> {
        Err(unused_error())
    }
    fn current_leader(&self, _: &str) -> R<Option<String>> {
        Err(unused_error())
    }
    fn admitted_work(&self, _: &str) -> R<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>> {
        Err(unused_error())
    }
    fn bindings(&self, _: &str) -> R<Vec<wefton_contracts::usage_records::UsageBinding>> {
        Err(unused_error())
    }
    fn capabilities(
        &self,
        _: &str,
    ) -> R<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>> {
        Err(unused_error())
    }
    fn wait_agent_lock(
        &self,
        _: &wefton_feature_ports::agents::AgentLockRequest,
        _: std::time::Duration,
    ) -> R<Box<dyn wefton_feature_ports::agents::AgentLockHandle>> {
        Err(unused_error())
    }
    fn get_agent(&self, _: &str) -> R<JsonValue> {
        Err(unused_error())
    }
    fn resolve_agent_id(&self, _: &str, _: Option<&str>) -> R<String> {
        Err(unused_error())
    }
    fn list_agent_rows(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
        _: bool,
    ) -> R<Vec<JsonValue>> {
        Err(unused_error())
    }
    fn spawn_agent(&self, _: &wefton_feature_ports::agents::SpawnRequest) -> R<JsonValue> {
        Err(unused_error())
    }
    fn retire_agent(&self, _: &wefton_feature_ports::agents::RetireRequest) -> R<Vec<JsonValue>> {
        Err(unused_error())
    }
    fn get_agent_refs(&self, _: &str) -> R<Vec<JsonValue>> {
        Err(unused_error())
    }
    fn inspect_agent(&self, _: &str, _: u32) -> R<JsonValue> {
        Err(unused_error())
    }
    fn leader_status(&self, _: &str) -> R<JsonValue> {
        Err(unused_error())
    }
    fn transfer_leadership(&self, _: &str, _: &str, _: &str, _: u64) -> R<JsonValue> {
        Err(unused_error())
    }
    fn insights_for(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: &[String],
        _: u64,
    ) -> R<JsonValue> {
        Err(unused_error())
    }
    fn say_agent(&self, _: &wefton_feature_ports::messages::SayRequest) -> R<JsonValue> {
        Err(unused_error())
    }
    fn ask_agent(&self, _: &wefton_feature_ports::sessions::AskRequest) -> R<JsonValue> {
        Err(unused_error())
    }
    fn begin_ask(&self, _: &wefton_feature_ports::sessions::AskRequest) -> R<JsonValue> {
        Err(unused_error())
    }
    fn wait_run(&self, _: &str, _: std::time::Duration) -> R<JsonValue> {
        Err(unused_error())
    }
    fn agent_runs(
        &self,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<&str>,
        _: bool,
        _: Option<&str>,
    ) -> R<Vec<JsonValue>> {
        Err(unused_error())
    }
    fn request_status(&self, _: &str, _: &str) -> R<JsonValue> {
        Err(unused_error())
    }
    fn runner_status(&self, _: &str, _: &str) -> R<JsonValue> {
        Err(unused_error())
    }
    fn active_worktree_count(&self, project_id: &str) -> R<usize> {
        self.note(Call::Active(project_id.to_string()));
        self.result(11)
    }
}

impl PolicyService for PolicyOwner {
    fn approval(&self, _: &str) -> R<policy::ApprovalDecision> {
        Err(unused_error())
    }
    fn guard(&self, _: &str) -> R<policy::GuardDecision> {
        Err(unused_error())
    }
    fn presets(&self) -> R<Vec<policy::PolicyPreset>> {
        Err(unused_error())
    }
    fn call_policy(&self, _: &str) -> R<policy::PolicyPreset> {
        Err(unused_error())
    }
    fn request_approval(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: &str,
        _: u64,
    ) -> R<JsonValue> {
        Err(unused_error())
    }
    fn list_approvals(&self, _: &str) -> R<Vec<JsonValue>> {
        Err(unused_error())
    }
    fn decide_approval(&self, _: &str, _: &str, _: &str) -> R<JsonValue> {
        Err(unused_error())
    }
    fn effective_project_limits(&self, project_id: &str) -> R<JsonValue> {
        self.note(Call::Limits(project_id.to_string()));
        self.result(policy_limits())
    }
}

fn handles_with_projects(
    owner: &Arc<ProjectOwner>,
) -> (wefton_feature_ports::compose::ServiceGraph, ServiceHandles) {
    let graph_for_handles = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles);
    bind_service(&handles, BoundService::Projects(owner.clone())).expect("bind Projects");
    (graph_for_handles, handles)
}

fn handles_with_policy(
    owner: &Arc<PolicyOwner>,
) -> (wefton_feature_ports::compose::ServiceGraph, ServiceHandles) {
    let graph_for_handles = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles);
    bind_service(&handles, BoundService::Policy(owner.clone())).expect("bind Policy");
    (graph_for_handles, handles)
}

fn handles_with_agents(
    owner: &Arc<AgentOwner>,
) -> (wefton_feature_ports::compose::ServiceGraph, ServiceHandles) {
    let graph_for_handles = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = service_handles(&graph_for_handles);
    bind_service(&handles, BoundService::Agents(owner.clone())).expect("bind Agents");
    (graph_for_handles, handles)
}

fn expected_unbound(slot: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message: format!("service slot {slot} is not bound"),
        details: BTreeMap::new(),
    }
}

fn open_inputs() -> (&'static str, &'static str, JsonValue, &'static str) {
    (
        "  project Ω\n ",
        "repo://host/路径  ",
        nested_policy(),
        " actor:Δ ",
    )
}

#[test]
fn compose_agents_active_worktree_count_forward() {
    let owner = AgentOwner::new(None);
    let (mut _graph_for_handles, handles) = handles_with_agents(&owner);
    finish_open(&mut _graph_for_handles, &handles);
    let service: &dyn AgentService = &handles;
    assert_eq!(service.active_worktree_count(" proj/Ω  ").unwrap(), 11);
    assert_eq!(owner.calls(), vec![Call::Active(" proj/Ω  ".to_string())]);

    let projects = ProjectOwner::new(None);
    let (_graph_for_opposite, opposite) = handles_with_projects(&projects);
    let service: &dyn AgentService = &opposite;
    assert_eq!(
        service.active_worktree_count(" proj/Ω  ").unwrap_err(),
        expected_unbound("Agents")
    );
    assert!(projects.calls().is_empty());

    let graph_for_handles_4 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let fresh = service_handles(&graph_for_handles_4);
    let service: &dyn AgentService = &fresh;
    assert_eq!(
        service.active_worktree_count(" proj/Ω  ").unwrap_err(),
        expected_unbound("Agents")
    );
}

#[test]
fn r04_projects_active_count_success() {
    let owner = ProjectOwner::new(None);
    let (mut _graph_for_handles, handles) = handles_with_projects(&owner);
    finish_open(&mut _graph_for_handles, &handles);
    let service: &dyn ProjectService = &handles;
    assert_eq!(service.active_worktree_count(" proj/Ω  ").unwrap(), 7);
    assert_eq!(owner.calls(), vec![Call::Active(" proj/Ω  ".to_string())]);
}

#[test]
fn r04_projects_active_count_error() {
    let error = owner_error("Projects.active_worktree_count");
    let owner = ProjectOwner::new(Some(error.clone()));
    let (mut _graph_for_handles, handles) = handles_with_projects(&owner);
    finish_open(&mut _graph_for_handles, &handles);
    let service: &dyn ProjectService = &handles;
    assert_eq!(
        service.active_worktree_count(" proj/Ω  ").unwrap_err(),
        error
    );
    assert_eq!(owner.calls(), vec![Call::Active(" proj/Ω  ".to_string())]);
}

#[test]
fn r04_projects_active_count_unbound() {
    let graph_for_handles_5 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let fresh = service_handles(&graph_for_handles_5);
    let service: &dyn ProjectService = &fresh;
    assert_eq!(
        service.active_worktree_count(" proj/Ω  ").unwrap_err(),
        expected_unbound("Projects")
    );
    let policy = PolicyOwner::new(None);
    let (_graph_for_opposite, opposite) = handles_with_policy(&policy);
    let service: &dyn ProjectService = &opposite;
    assert_eq!(
        service.active_worktree_count(" proj/Ω  ").unwrap_err(),
        expected_unbound("Projects")
    );
    assert!(policy.calls().is_empty());
}

#[test]
fn r04_projects_open_success() {
    let owner = ProjectOwner::new(None);
    let (mut _graph_for_handles, handles) = handles_with_projects(&owner);
    finish_open(&mut _graph_for_handles, &handles);
    let service: &dyn ProjectService = &handles;
    let (name, repo, policy, actor) = open_inputs();
    assert_eq!(
        service
            .open_project(name, Some(repo), Some(policy.clone()), actor)
            .unwrap(),
        project_record()
    );
    assert_eq!(
        owner.calls(),
        vec![Call::Open(
            name.to_string(),
            Some(repo.to_string()),
            Some(policy),
            actor.to_string()
        )]
    );
}

#[test]
fn r04_projects_open_error() {
    let error = owner_error("Projects.open_project");
    let owner = ProjectOwner::new(Some(error.clone()));
    let (mut _graph_for_handles, handles) = handles_with_projects(&owner);
    finish_open(&mut _graph_for_handles, &handles);
    let service: &dyn ProjectService = &handles;
    let (name, repo, policy, actor) = open_inputs();
    assert_eq!(
        service
            .open_project(name, Some(repo), Some(policy.clone()), actor)
            .unwrap_err(),
        error
    );
    assert_eq!(
        owner.calls(),
        vec![Call::Open(
            name.to_string(),
            Some(repo.to_string()),
            Some(policy),
            actor.to_string()
        )]
    );
}

#[test]
fn r04_projects_open_unbound() {
    let graph_for_handles_6 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let fresh = service_handles(&graph_for_handles_6);
    let service: &dyn ProjectService = &fresh;
    let (name, repo, policy, actor) = open_inputs();
    assert_eq!(
        service
            .open_project(name, Some(repo), Some(policy), actor)
            .unwrap_err(),
        expected_unbound("Projects")
    );
    let policy_owner = PolicyOwner::new(None);
    let (_graph_for_opposite, opposite) = handles_with_policy(&policy_owner);
    let service: &dyn ProjectService = &opposite;
    let (name, repo, policy, actor) = open_inputs();
    assert_eq!(
        service
            .open_project(name, Some(repo), Some(policy), actor)
            .unwrap_err(),
        expected_unbound("Projects")
    );
    assert!(policy_owner.calls().is_empty());
}

#[test]
fn r04_projects_get_success() {
    let owner = ProjectOwner::new(None);
    let (mut _graph_for_handles, handles) = handles_with_projects(&owner);
    finish_open(&mut _graph_for_handles, &handles);
    let service: &dyn ProjectService = &handles;
    assert_eq!(service.get_project("  id/Ω  ").unwrap(), project_record());
    assert_eq!(owner.calls(), vec![Call::Get("  id/Ω  ".to_string())]);
}

#[test]
fn r04_projects_get_error() {
    let error = owner_error("Projects.get_project");
    let owner = ProjectOwner::new(Some(error.clone()));
    let (mut _graph_for_handles, handles) = handles_with_projects(&owner);
    finish_open(&mut _graph_for_handles, &handles);
    let service: &dyn ProjectService = &handles;
    assert_eq!(service.get_project("  id/Ω  ").unwrap_err(), error);
    assert_eq!(owner.calls(), vec![Call::Get("  id/Ω  ".to_string())]);
}

#[test]
fn r04_projects_get_unbound() {
    let graph_for_handles_8 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let fresh = service_handles(&graph_for_handles_8);
    let service: &dyn ProjectService = &fresh;
    assert_eq!(
        service.get_project("  id/Ω  ").unwrap_err(),
        expected_unbound("Projects")
    );
    let policy = PolicyOwner::new(None);
    let (_graph_for_opposite, opposite) = handles_with_policy(&policy);
    let service: &dyn ProjectService = &opposite;
    assert_eq!(
        service.get_project("  id/Ω  ").unwrap_err(),
        expected_unbound("Projects")
    );
    assert!(policy.calls().is_empty());
}

#[test]
fn r04_projects_limits_success() {
    let projects_owner = ProjectOwner::new(None);
    let policy_owner = PolicyOwner::new(None);
    let (mut _graph_for_handles, handles) = handles_with_projects(&projects_owner);
    bind_service(&handles, BoundService::Policy(policy_owner.clone())).expect("bind Policy");
    finish_open(&mut _graph_for_handles, &handles);
    let service: &dyn ProjectService = &handles;
    assert_eq!(
        service.effective_project_limits("limits/Ω").unwrap(),
        projects_limits()
    );
    assert_eq!(
        projects_owner.calls(),
        vec![Call::Limits("limits/Ω".to_string())]
    );
    assert!(policy_owner.calls().is_empty());
}

#[test]
fn r04_projects_limits_error() {
    let error = owner_error("Projects.effective_project_limits");
    let projects_owner = ProjectOwner::new(Some(error.clone()));
    let policy_owner = PolicyOwner::new(None);
    let (mut _graph_for_handles, handles) = handles_with_projects(&projects_owner);
    bind_service(&handles, BoundService::Policy(policy_owner.clone())).expect("bind Policy");
    finish_open(&mut _graph_for_handles, &handles);
    let service: &dyn ProjectService = &handles;
    assert_eq!(
        service.effective_project_limits("limits/Ω").unwrap_err(),
        error
    );
    assert_eq!(
        projects_owner.calls(),
        vec![Call::Limits("limits/Ω".to_string())]
    );
    assert!(policy_owner.calls().is_empty());
}

#[test]
fn r04_projects_limits_unbound() {
    let graph_for_handles_9 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let fresh = service_handles(&graph_for_handles_9);
    let service: &dyn ProjectService = &fresh;
    assert_eq!(
        service.effective_project_limits("limits/Ω").unwrap_err(),
        expected_unbound("Projects")
    );
    let policy = PolicyOwner::new(None);
    let (_graph_for_opposite, opposite) = handles_with_policy(&policy);
    let service: &dyn ProjectService = &opposite;
    assert_eq!(
        service.effective_project_limits("limits/Ω").unwrap_err(),
        expected_unbound("Projects")
    );
    assert!(policy.calls().is_empty());
}

#[test]
fn r04_policy_limits_success() {
    let projects_owner = ProjectOwner::new(None);
    let policy_owner = PolicyOwner::new(None);
    let (mut _graph_for_handles, handles) = handles_with_policy(&policy_owner);
    bind_service(&handles, BoundService::Projects(projects_owner.clone())).expect("bind Projects");
    finish_open(&mut _graph_for_handles, &handles);
    let service: &dyn PolicyService = &handles;
    assert_eq!(
        service.effective_project_limits("limits/Ω").unwrap(),
        policy_limits()
    );
    assert_eq!(
        policy_owner.calls(),
        vec![Call::Limits("limits/Ω".to_string())]
    );
    assert!(projects_owner.calls().is_empty());
}

#[test]
fn r04_policy_limits_error() {
    let error = owner_error("Policy.effective_project_limits");
    let projects_owner = ProjectOwner::new(None);
    let policy_owner = PolicyOwner::new(Some(error.clone()));
    let (mut _graph_for_handles, handles) = handles_with_policy(&policy_owner);
    bind_service(&handles, BoundService::Projects(projects_owner.clone())).expect("bind Projects");
    finish_open(&mut _graph_for_handles, &handles);
    let service: &dyn PolicyService = &handles;
    assert_eq!(
        service.effective_project_limits("limits/Ω").unwrap_err(),
        error
    );
    assert_eq!(
        policy_owner.calls(),
        vec![Call::Limits("limits/Ω".to_string())]
    );
    assert!(projects_owner.calls().is_empty());
}

#[test]
fn r04_policy_limits_unbound() {
    let graph_for_handles_10 = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let fresh = service_handles(&graph_for_handles_10);
    let service: &dyn PolicyService = &fresh;
    assert_eq!(
        service.effective_project_limits("limits/Ω").unwrap_err(),
        expected_unbound("Policy")
    );
    let projects = ProjectOwner::new(None);
    let (_graph_for_opposite, opposite) = handles_with_projects(&projects);
    let service: &dyn PolicyService = &opposite;
    assert_eq!(
        service.effective_project_limits("limits/Ω").unwrap_err(),
        expected_unbound("Policy")
    );
    assert!(projects.calls().is_empty());
}

fn test_policy() -> wefton_contracts::platform_policy_records::EffectivePolicy {
    wefton_contracts::platform_policy_records::EffectivePolicy {
        interface_revision: "test".to_string(),
        schema_version: 1,
        request_id: "test".to_string(),
        scope: wefton_contracts::platform_records::PlatformScope {
            os: "linux".to_string(),
            user_identity: "test".to_string(),
            data_dir_identity: "test".to_string(),
            project_id: None,
        },
        reason_code: "test".to_string(),
        actor_ref: "test".to_string(),
        authorization_revision: 0,
        policy_revision: 0,
        role: "worker".to_string(),
        work_access: "test".to_string(),
        approved_root_identities: vec![],
        reference_roots: vec![],
        review_roots: vec![],
        data_mounts: vec![],
        git_metadata_roots: vec![],
        git_metadata_authority: None,
        state_identity: "test".to_string(),
        version_evidence: None,
        sign_in_store_access_ref: "test".to_string(),
        install_identity: "test".to_string(),
        env_name_allowlist: vec![],
        secret_ref_names: vec![],
        network: wefton_contracts::platform_policy_records::NetworkPolicy {
            mode: wefton_contracts::platform_policy_records::NetworkMode::None,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: BTreeMap::new(),
        stop_intent_revision: 0,
    }
}
fn authority() -> wefton_contracts::platform_policy_records::GitMetadataAuthority {
    wefton_contracts::platform_policy_records::GitMetadataAuthority {
        authority_ref: "a".into(),
        owner_agent_id: "owner".into(),
        own_branch_ref: "branch".into(),
        expected_head: "head".into(),
        source_repository_identity: "source".into(),
        copy_worktree_identity: "worktree".into(),
        copy_metadata_identity: "metadata".into(),
    }
}
fn deadline() -> wefton_contracts::platform_records::PlatformDeadline {
    wefton_contracts::platform_records::PlatformDeadline {
        operation_id: "test".into(),
        phase: "test".into(),
        remaining_ms: 1,
        absolute_not_after_utc: None,
        clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
    }
}

#[test]
fn forwards_prepare_worker_git_copy() {
    let request = projects::WorkerGitCopyRequest {
        repo: None,
        worktree: "work".into(),
        name: None,
        project_id: "project".into(),
        owner_agent_id: "owner".into(),
        policy: test_policy(),
        max_bytes: 1,
        deadline: deadline(),
        verified_git_folder: None,
    };
    let owner = ProjectOwner::new(None);
    let (mut _graph, handles) = handles_with_projects(&owner);
    finish_open(&mut _graph, &handles);
    let expected = projects::WorkerGitCopy {
        created: true,
        path: "owner".into(),
        branch: None,
        authority: authority(),
    };
    assert!(
        handles.prepare_worker_git_copy(&request) == Ok(expected),
        "owner result"
    );
    assert!(
        owner.calls() == vec![Call::Copy(request.clone())],
        "owner arguments"
    );
    let error = owner_error("prepare_worker_git_copy");
    let failing = ProjectOwner::new(Some(error.clone()));
    let (mut _graph, handles) = handles_with_projects(&failing);
    finish_open(&mut _graph, &handles);
    assert!(
        handles.prepare_worker_git_copy(&request) == Err(error),
        "owner error"
    );
    assert!(
        failing.calls() == vec![Call::Copy(request.clone())],
        "error arguments"
    );
    let graph = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let unbound = service_handles(&graph);
    assert!(
        unbound.prepare_worker_git_copy(&request) == Err(expected_unbound("Projects")),
        "unbound refusal",
    );
}

#[test]
fn forwards_hand_back_worker_git() {
    let request = projects::WorkerGitHandbackRequest {
        authority: authority(),
        policy: test_policy(),
        target_ref: "ref".into(),
        proposed_head: "head".into(),
        max_object_bytes: 1,
        max_objects: 1,
        max_history_depth: 1,
        max_steps: 1,
        max_quarantine_bytes: 1,
        deadline: deadline(),
    };
    let owner = ProjectOwner::new(None);
    let (mut _graph, handles) = handles_with_projects(&owner);
    finish_open(&mut _graph, &handles);
    assert!(
        handles.hand_back_worker_git(&request) == Ok(authority()),
        "owner result"
    );
    assert!(
        owner.calls() == vec![Call::Handback(request.clone())],
        "owner arguments"
    );
    let error = owner_error("hand_back_worker_git");
    let failing = ProjectOwner::new(Some(error.clone()));
    let (mut _graph, handles) = handles_with_projects(&failing);
    finish_open(&mut _graph, &handles);
    assert!(
        handles.hand_back_worker_git(&request) == Err(error),
        "owner error"
    );
    assert!(
        failing.calls() == vec![Call::Handback(request.clone())],
        "error arguments"
    );
    let graph = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let unbound = service_handles(&graph);
    assert!(
        unbound.hand_back_worker_git(&request) == Err(expected_unbound("Projects")),
        "unbound refusal",
    );
}

#[test]
fn forwards_release_worker_git_copy() {
    let request = projects::WorkerGitCopyReleaseRequest {
        authority: authority(),
        policy: test_policy(),
        force: false,
        deadline: deadline(),
    };
    let owner = ProjectOwner::new(None);
    let (mut _graph, handles) = handles_with_projects(&owner);
    finish_open(&mut _graph, &handles);
    let expected = projects::WorkerGitCopyRelease {
        removed: true,
        kept_reason: None,
        shared_peers: vec![],
    };
    assert!(
        handles.release_worker_git_copy(&request) == Ok(expected),
        "owner result"
    );
    assert!(
        owner.calls() == vec![Call::Release(request.clone())],
        "owner arguments"
    );
    let error = owner_error("release_worker_git_copy");
    let failing = ProjectOwner::new(Some(error.clone()));
    let (mut _graph, handles) = handles_with_projects(&failing);
    finish_open(&mut _graph, &handles);
    assert!(
        handles.release_worker_git_copy(&request) == Err(error),
        "owner error"
    );
    assert!(
        failing.calls() == vec![Call::Release(request.clone())],
        "error arguments"
    );
    let graph = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let unbound = service_handles(&graph);
    assert!(
        unbound.release_worker_git_copy(&request) == Err(expected_unbound("Projects")),
        "unbound refusal",
    );
}

#[test]
fn forwards_sync_worker_git() {
    let request = projects::WorkerGitSyncRequest {
        repo: "repo".into(),
        worktree: "work".into(),
        from: "head".into(),
    };
    let owner = ProjectOwner::new(None);
    let (mut _graph, handles) = handles_with_projects(&owner);
    finish_open(&mut _graph, &handles);
    let expected = projects::WorkerGitSyncResult {
        from_head: "from".into(),
        original_head: "old".into(),
        snapshot: None,
        to_head: "new".into(),
        status: projects::WorkerGitSyncStatus::Synced,
        files: vec![],
    };
    assert!(
        handles.sync_worker_git(&request) == Ok(expected),
        "owner result"
    );
    assert!(
        owner.calls() == vec![Call::Sync(request.clone())],
        "owner arguments"
    );
    let error = owner_error("sync_worker_git");
    let failing = ProjectOwner::new(Some(error.clone()));
    let (mut _graph, handles) = handles_with_projects(&failing);
    finish_open(&mut _graph, &handles);
    assert!(
        handles.sync_worker_git(&request) == Err(error),
        "owner error"
    );
    assert!(
        failing.calls() == vec![Call::Sync(request.clone())],
        "error arguments"
    );
    let graph = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let unbound = service_handles(&graph);
    assert!(
        unbound.sync_worker_git(&request) == Err(expected_unbound("Projects")),
        "unbound refusal",
    );
}
