use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_contracts::usage_records::UsageBinding;
use wefton_feature_ports::agents::{AgentLockHandle, AgentLockRequest, AgentService};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_messages::task_lifecycle::TaskCreateRequest;
use wefton_messages::task_lifecycle::TaskLifecycle;
use wefton_messages::task_lifecycle::TaskRecord;
use wefton_messages::task_lifecycle::TaskReportRequest;
use wefton_messages::task_lifecycle::create_task;
use wefton_messages::task_lifecycle::task_lifecycle;
use wefton_state_ports::store::{DurableCommit, InsertRecord, StatePorts, StoredRecord};

fn fake_error(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

#[derive(Default)]
pub(crate) struct FakeStore {
    records: Mutex<BTreeMap<(String, String), StoredRecord>>,
    lock_active: Arc<std::sync::atomic::AtomicBool>,
    operations: Mutex<Vec<(String, bool)>>,
    events: Arc<Mutex<Vec<JsonValue>>>,
}

#[path = "task_store.rs"]
mod task_store;
#[derive(Default)]
pub(crate) struct FakeAudit {
    events: Arc<Mutex<Vec<JsonValue>>>,
}

impl wefton_state_ports::audit::AuditPort for FakeAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn append(
        &self,
        event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
        self.events
            .lock()
            .unwrap()
            .push(wefton_state_ports::audit::sanitized_audit_event_value(event).clone());
        Ok(wefton_state_ports::audit::AuditRecord {
            seq: 0,
            ts: std::time::SystemTime::UNIX_EPOCH,
            actor: String::new(),
            action: String::new(),
            scope: JsonValue::Null,
            correlation_id: JsonValue::Null,
            data: JsonValue::Null,
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_foundation::core_error::JsonValue::Null,
        })
    }
    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        Ok(wefton_state_ports::audit::AuditVerification {
            ok: true,
            count: 0,
            broken_at: None,
            file: None,
            seq: None,
            reason: None,
        })
    }
    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        Ok(wefton_state_ports::audit::AuditArchiveResult { moved: Vec::new() })
    }
}

#[derive(Default)]
pub(crate) struct FakeFs;

impl wefton_state_ports::filesystem::FilesystemPort for FakeFs {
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
    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake filesystem unavailable",
        ))
    }
    fn real_path(&self, _path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake filesystem unavailable",
        ))
    }
    fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
        Ok(false)
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake filesystem unavailable",
        ))
    }
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake filesystem unavailable",
        ))
    }
}

#[derive(Default)]
pub(crate) struct FakeCreds;

impl wefton_state_ports::credentials::CredentialPort for FakeCreds {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<
            wefton_state_ports::credentials::CredentialReference,
        >,
        WeftonError,
    > {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake credentials unavailable",
        ))
    }
    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn wefton_state_ports::credentials::CredentialLease>, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake credentials unavailable",
        ))
    }
}

pub(crate) struct FakeState {
    store: FakeStore,
    audit: FakeAudit,
    filesystem: FakeFs,
    credentials: FakeCreds,
}

impl Default for FakeState {
    fn default() -> Self {
        let events = Arc::new(Mutex::new(Vec::new()));
        Self {
            store: FakeStore {
                events: events.clone(),
                ..Default::default()
            },
            audit: FakeAudit { events },
            filesystem: FakeFs,
            credentials: FakeCreds,
        }
    }
}

impl wefton_state_ports::store::StatePorts for FakeState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        &self.filesystem
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        &self.credentials
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        Ok(&self.store)
    }
}

#[derive(Default)]
pub struct FakeAgents {
    leaders: Mutex<BTreeMap<String, String>>,
    members: Mutex<BTreeMap<String, Vec<String>>>,
    retired: Mutex<BTreeMap<String, Vec<String>>>,
}

impl FakeAgents {
    fn set_leader(&self, project: &str, agent: &str) {
        self.leaders
            .lock()
            .unwrap()
            .insert(project.to_string(), agent.to_string());
    }
    pub fn add_member(&self, project: &str, agent: &str) {
        let mut members = self.members.lock().unwrap();
        members
            .entry(project.to_string())
            .or_default()
            .push(agent.to_string());
    }
    pub fn retire_member(&self, project: &str, agent: &str) {
        let mut retired = self.retired.lock().unwrap();
        retired
            .entry(project.to_string())
            .or_default()
            .push(agent.to_string());
    }
    fn binding(project: &str, agent: &str) -> UsageBinding {
        UsageBinding {
            project_id: project.to_string(),
            runtime_or_route_id: agent.to_string(),
            opaque_source_binding: "fake-binding".to_string(),
            pool_model_associations: Vec::new(),
            selected_at: std::time::SystemTime::UNIX_EPOCH,
            assigned_at: None,
            statuses: BTreeMap::new(),
            agent_id: Some(agent.to_string()),
            current_turn: None,
            latest_admitted_turn_start: None,
            configured: true,
        }
    }
}

struct FakeAgentLock;

impl AgentLockHandle for FakeAgentLock {
    fn path(&self) -> std::path::PathBuf {
        std::path::PathBuf::from("/fake/agent.lock")
    }
    fn token(&self) -> String {
        "fake-token".to_string()
    }
    fn lost(&self) -> bool {
        false
    }
    fn is_held(&self) -> bool {
        true
    }
    fn heartbeat(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

impl AgentService for FakeAgents {
    fn roster(&self, project_id: &str) -> Result<Vec<UsageBinding>, WeftonError> {
        let members = self.members.lock().unwrap();
        let ids = members.get(project_id).cloned().unwrap_or_default();
        let retired = self.retired.lock().unwrap();
        let gone = retired.get(project_id).cloned().unwrap_or_default();
        Ok(ids
            .iter()
            .map(|agent| {
                let mut entry = Self::binding(project_id, agent);
                if gone.iter().any(|name| name == agent) {
                    entry
                        .statuses
                        .insert("status".to_string(), "retired".to_string());
                }
                entry
            })
            .collect())
    }
    fn current_leader(&self, project_id: &str) -> Result<Option<String>, WeftonError> {
        Ok(self.leaders.lock().unwrap().get(project_id).cloned())
    }
    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>, WeftonError> {
        Ok(Vec::new())
    }
    fn bindings(&self, _project_id: &str) -> Result<Vec<UsageBinding>, WeftonError> {
        Ok(Vec::new())
    }
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn wait_agent_lock(
        &self,
        _request: &AgentLockRequest,
        _wait: std::time::Duration,
    ) -> Result<Box<dyn AgentLockHandle>, WeftonError> {
        let lock: Box<dyn AgentLockHandle> = Box::new(FakeAgentLock);
        Ok(lock)
    }
    fn get_agent(&self, _agent_id: &str) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn list_agent_rows(
        &self,
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn leader_status(&self, _project_id: &str) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake agent operation unavailable",
        ))
    }
}

pub struct FakeClock {
    millis: std::sync::atomic::AtomicU64,
}

impl Default for FakeClock {
    fn default() -> Self {
        Self {
            millis: std::sync::atomic::AtomicU64::new(1_760_000_000_000),
        }
    }
}

impl wefton_execution_ports::clock::ClockPort for FakeClock {
    fn now(&self) -> std::time::SystemTime {
        let sentinel = std::time::UNIX_EPOCH
            .checked_add(std::time::Duration::from_millis(253_402_300_800_000))
            .expect("fixed year 10000 sentinel is representable");
        std::time::UNIX_EPOCH
            .checked_add(std::time::Duration::from_millis(
                self.millis.load(std::sync::atomic::Ordering::SeqCst),
            ))
            .unwrap_or(sentinel)
    }

    fn sleep(&self, _ms: u64) {}

    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake clock reconciliation unavailable",
        ))
    }
}

pub struct Fx {
    pub(crate) state: Arc<FakeState>,
    pub agents: Arc<FakeAgents>,
    pub tasks: TaskLifecycle,
    pub clock: Arc<FakeClock>,
    _review_graph: wefton_feature_ports::compose::ServiceGraph,
}

pub const PROJECT: &str = "proj-demo";
pub const LEAD: &str = "agent:lead-1";
pub const LEAD_ID: &str = "lead-1";
pub const WORKER: &str = "agent:worker-1";
pub const WORKER_ID: &str = "worker-1";
pub const WORKER2_ID: &str = "worker-2";
pub const OTHER: &str = "agent:other-1";
pub const HUMAN: &str = "human:op";

pub fn fx() -> Fx {
    fx_custom(Some(LEAD_ID), &[LEAD_ID, WORKER_ID, WORKER2_ID, "other-1"])
}

pub fn fx_custom(leader: Option<&str>, members: &[&str]) -> Fx {
    let state = Arc::new(FakeState::default());
    let agents = Arc::new(FakeAgents::default());
    if let Some(name) = leader {
        agents.set_leader(PROJECT, name);
    }
    for member in members {
        agents.add_member(PROJECT, member);
    }
    let clock = Arc::new(FakeClock::default());
    let graph_for_review = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let tasks = task_lifecycle(
        state.clone(),
        agents.clone(),
        std::sync::Arc::new(wefton_feature_ports::compose::service_handles(
            &graph_for_review,
        )),
        clock.clone(),
    );
    Fx {
        state,
        agents,
        tasks,
        clock,
        _review_graph: graph_for_review,
    }
}

pub fn req(actor: &str) -> TaskCreateRequest {
    TaskCreateRequest {
        tier: None,
        project_id: PROJECT.to_string(),
        actor: actor.to_string(),
        description: "Implement the requested change".to_string(),
        acceptance_criteria: vec!["Result verified".to_string()],
        dependencies: Vec::new(),
        assignee_agent_id: None,
        directive_source: None,
        meta: None,
        hops_max: None,
        mod_snapshot: None,
    }
}

pub fn must_create(fx: &Fx, request: &TaskCreateRequest) -> TaskRecord {
    create_task(&fx.tasks, request).unwrap()
}

pub fn report_req(actor: &str, summary: &str) -> TaskReportRequest {
    TaskReportRequest {
        actor: actor.to_string(),
        artifacts: Vec::new(),
        checks: Vec::new(),
        summary: Some(summary.to_string()),
        written_label: None,
    }
}

fn put(fields: &mut BTreeMap<String, JsonValue>, key: &str, value: JsonValue) {
    fields.insert(key.to_string(), value);
}

pub fn set_state(fx: &Fx, id: &str, state: &str) {
    fx.state
        .store()
        .update("tasks", id, None, &mut |record| {
            put(
                &mut record.fields,
                "state",
                JsonValue::String(state.to_string()),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();
}

pub fn raw_set(fx: &Fx, id: &str, key: &str, value: JsonValue) {
    fx.state
        .store()
        .update("tasks", id, None, &mut |record| {
            put(&mut record.fields, key, value.clone());
            Ok(Some(record.clone()))
        })
        .unwrap();
}

/// Records a fresh PASS verdict bound to the task's recorded tip, so a
/// REPORTED close meets the review gate without a live worktree.
pub const PASS_TIP: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

pub fn must_pass(fx: &Fx, id: &str) {
    // The fake project has just one landed commit. Never admit a different tip.
    wefton_messages::task_lifecycle::install_landing_check(|_, _, _, project, tip, _| {
        assert_eq!(project, PROJECT);
        assert_eq!(tip, PASS_TIP);
        Ok(wefton_messages::task_lifecycle::Landing::Landed)
    });
    let revision = stored_field(fx, id, "reportRevision");
    let mut row = BTreeMap::new();
    row.insert("id".to_string(), JsonValue::String("review-1".to_string()));
    row.insert("verdict".to_string(), JsonValue::String("PASS".to_string()));
    row.insert("reportRevision".to_string(), revision);
    row.insert(
        "reviewedOid".to_string(),
        JsonValue::String(PASS_TIP.to_string()),
    );
    raw_set(
        fx,
        id,
        "reviews",
        JsonValue::Array(vec![JsonValue::Object(row)]),
    );
    raw_set(fx, id, "tip", JsonValue::String(PASS_TIP.to_string()));
}

pub fn stored_field(fx: &Fx, id: &str, key: &str) -> JsonValue {
    fx.state
        .store()
        .get("tasks", id)
        .unwrap()
        .unwrap()
        .fields
        .get(key)
        .cloned()
        .unwrap()
}

pub fn stored_has_field(fx: &Fx, id: &str, key: &str) -> bool {
    fx.state
        .store()
        .get("tasks", id)
        .unwrap()
        .unwrap()
        .fields
        .contains_key(key)
}

pub fn raw_task(fx: &Fx, id: &str, state: &str, assignee: Option<&str>, deps: &[String]) {
    let mut fields = BTreeMap::new();
    put(
        &mut fields,
        "projectId",
        JsonValue::String(PROJECT.to_string()),
    );
    put(&mut fields, "creator", JsonValue::String(HUMAN.to_string()));
    put(
        &mut fields,
        "assignee",
        match assignee {
            Some(name) => JsonValue::String(name.to_string()),
            None => JsonValue::Null,
        },
    );
    put(&mut fields, "directiveSource", JsonValue::Null);
    put(&mut fields, "meta", JsonValue::Null);
    put(&mut fields, "role", JsonValue::Null);
    put(
        &mut fields,
        "description",
        JsonValue::String("Implement the requested change".to_string()),
    );
    put(
        &mut fields,
        "acceptanceCriteria",
        JsonValue::Array(vec![JsonValue::String("Result verified".to_string())]),
    );
    put(
        &mut fields,
        "dependencies",
        JsonValue::Array(
            deps.iter()
                .map(|dep| JsonValue::String(dep.clone()))
                .collect(),
        ),
    );
    put(&mut fields, "state", JsonValue::String(state.to_string()));
    put(&mut fields, "cancelReason", JsonValue::Null);
    put(
        &mut fields,
        "attempt",
        JsonValue::Number(JsonNumber::Unsigned(0)),
    );
    put(
        &mut fields,
        "maxAttempt",
        JsonValue::Number(JsonNumber::Unsigned(3)),
    );
    put(
        &mut fields,
        "reportedArtifacts",
        JsonValue::Array(Vec::new()),
    );
    put(&mut fields, "reportedChecks", JsonValue::Array(Vec::new()));
    put(&mut fields, "checks", JsonValue::Array(Vec::new()));
    put(&mut fields, "runnerEvidence", JsonValue::Null);
    put(&mut fields, "summary", JsonValue::Null);
    put(
        &mut fields,
        "createdAt",
        JsonValue::String("1970-01-01T00:00:01.000Z".into()),
    );
    put(
        &mut fields,
        "updatedAt",
        JsonValue::String("1970-01-01T00:00:01.000Z".into()),
    );
    put(
        &mut fields,
        "reportRevision",
        JsonValue::Number(JsonNumber::Unsigned(0)),
    );
    put(&mut fields, "blocked", JsonValue::Bool(false));
    put(&mut fields, "closeNote", JsonValue::Null);
    put(&mut fields, "reviews", JsonValue::Array(Vec::new()));
    put(&mut fields, "reviewerAgentId", JsonValue::Null);
    put(
        &mut fields,
        "reworkRound",
        JsonValue::Number(JsonNumber::Unsigned(0)),
    );
    put(&mut fields, "reworkLimitReached", JsonValue::Bool(false));
    put(&mut fields, "lastReworkFindings", JsonValue::Null);
    put(&mut fields, "lastReworkReviewer", JsonValue::Null);
    put(&mut fields, "reviewCopy", JsonValue::Null);
    fx.state
        .store()
        .insert(
            "tasks",
            &InsertRecord {
                id: id.to_string(),
                fields,
            },
        )
        .unwrap();
}

pub fn audit_events(fx: &Fx) -> Vec<JsonValue> {
    fx.state.audit.events.lock().unwrap().clone()
}

pub fn store_operations(fx: &Fx) -> Vec<(String, bool)> {
    fx.state.store.operations.lock().unwrap().clone()
}

pub fn advance_clock(fx: &Fx, millis: u64) {
    let current = fx.clock.millis.load(std::sync::atomic::Ordering::SeqCst);
    fx.clock.millis.store(
        current.saturating_add(millis),
        std::sync::atomic::Ordering::SeqCst,
    );
}

pub fn insert_task_fields(fx: &Fx, id: &str, fields: BTreeMap<String, JsonValue>) {
    fx.state
        .store()
        .insert(
            "tasks",
            &InsertRecord {
                id: id.to_string(),
                fields,
            },
        )
        .unwrap();
}
