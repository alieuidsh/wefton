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

pub(crate) fn fake_error(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

#[derive(Default)]
pub(crate) struct FakeStore {
    records: Arc<Mutex<BTreeMap<(String, String), StoredRecord>>>,
    dispatch_lock: Arc<(Mutex<bool>, std::sync::Condvar)>,
    serialize_dispatch_replies: bool,
    lock_active: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) operations: Arc<Mutex<Vec<(String, bool)>>>,
    events: Arc<Mutex<Vec<JsonValue>>>,
    /// Set on the project-store view: with `strict` on, it refuses machine-wide collections the
    /// way the real per-project store does.
    project_view: bool,
    strict: Arc<std::sync::atomic::AtomicBool>,
}

impl FakeStore {
    /// The real store keeps these collections in the machine-wide store only; a project store
    /// refuses them with this message.
    fn scope(&self, collection: &str) -> Result<(), WeftonError> {
        if self.project_view
            && self.strict.load(std::sync::atomic::Ordering::SeqCst)
            && matches!(collection, "projects" | "libraries" | "plugins")
        {
            return Err(fake_error(
                ErrorCode::InvalidInput,
                "collection requires a different store scope",
            ));
        }
        Ok(())
    }

    fn project_view(&self) -> FakeStore {
        FakeStore {
            records: self.records.clone(),
            dispatch_lock: self.dispatch_lock.clone(),
            serialize_dispatch_replies: self.serialize_dispatch_replies,
            lock_active: self.lock_active.clone(),
            operations: self.operations.clone(),
            events: self.events.clone(),
            project_view: true,
            strict: self.strict.clone(),
        }
    }
}

#[path = "fixture_store.rs"]
mod fixture_store;

pub(crate) struct FakeLock {
    pub(crate) active: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for FakeLock {
    fn drop(&mut self) {
        self.active
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

impl wefton_state_ports::store::AdvisoryLock for FakeLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct FakeAudit {
    pub(crate) events: Arc<Mutex<Vec<JsonValue>>>,
}

#[derive(Default)]
pub(crate) struct FakeFs;

#[derive(Default)]
pub(crate) struct FakeCreds;

pub(crate) struct FakeState {
    pub(crate) store: FakeStore,
    project: FakeStore,
    pub(crate) audit: FakeAudit,
    filesystem: FakeFs,
    credentials: FakeCreds,
}

impl Default for FakeState {
    fn default() -> Self {
        Self::with_dispatch_reply_lock(true)
    }
}

impl FakeState {
    pub(crate) fn with_dispatch_reply_lock(serialize_dispatch_replies: bool) -> Self {
        let events = Arc::new(Mutex::new(Vec::new()));
        let store = FakeStore {
            events: events.clone(),
            serialize_dispatch_replies,
            ..Default::default()
        };
        Self {
            project: store.project_view(),
            store,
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
        Ok(&self.project)
    }
}

impl FakeState {
    /// From now on the project store refuses machine-wide collections, as the real store does.
    pub(crate) fn strict_project_scope(&self) {
        self.store
            .strict
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

type QueuedAsk = (String, String, String, String, Option<String>, bool);

#[derive(Default)]
pub struct FakeAgents {
    leaders: Mutex<BTreeMap<String, String>>,
    members: Mutex<BTreeMap<String, Vec<String>>>,
    busy: Mutex<Vec<String>>,
    pub queue: Mutex<Vec<QueuedAsk>>,
}

impl FakeAgents {
    pub fn set_busy(&self, agent: &str) {
        self.busy.lock().unwrap().push(agent.to_owned());
    }
    pub fn remove_member(&self, project: &str, agent: &str) {
        if let Some(members) = self.members.lock().unwrap().get_mut(project) {
            members.retain(|id| id != agent);
        }
    }
    pub(super) fn set_leader(&self, project: &str, agent: &str) {
        self.leaders
            .lock()
            .unwrap()
            .insert(project.to_string(), agent.to_string());
    }
    fn add_member(&self, project: &str, agent: &str) {
        let mut members = self.members.lock().unwrap();
        members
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

pub(crate) struct FakeAgentLock;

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
        Ok(ids
            .iter()
            .map(|agent| Self::binding(project_id, agent))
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
    fn get_agent(&self, id: &str) -> Result<JsonValue, WeftonError> {
        let (project, role, status) = match id {
            "d1" | "d2" => (PROJECT, "dispatcher", "IDLE"),
            "d-retired" => (PROJECT, "dispatcher", "RETIRED"),
            "lead-1" => (PROJECT, "leader", "IDLE"),
            "worker-1" | "worker-2" => (PROJECT, "worker", "IDLE"),
            "researcher-1" => (PROJECT, "researcher", "IDLE"),
            "r1" | "r2" | "r3" => (PROJECT, "reviewer", "IDLE"),
            "retired" => (PROJECT, "worker", "RETIRED"),
            "foreign" => ("other", "worker", "IDLE"),
            _ => return Err(fake_error(ErrorCode::NotFound, "unknown")),
        };
        let status = if self.busy.lock().unwrap().iter().any(|busy| busy == id) {
            "BUSY"
        } else {
            status
        };
        Ok(JsonValue::Object(BTreeMap::from([
            ("projectId".into(), JsonValue::String(project.into())),
            ("role".into(), JsonValue::String(role.into())),
            ("status".into(), JsonValue::String(status.into())),
        ])))
    }
    fn resolve_agent_id(
        &self,
        reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, WeftonError> {
        let id = if reference == "worker-name" {
            "worker-1"
        } else {
            reference
        };
        self.get_agent(id)?;
        Ok(id.to_string())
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
        self.queue.lock().unwrap().push((
            _request.agent.clone(),
            _request.actor.clone(),
            _request.task.clone().unwrap_or_default(),
            _request.text.clone(),
            _request.from.clone(),
            _request.task_assign,
        ));
        Ok(JsonValue::Null)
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
    pub(crate) millis: std::sync::atomic::AtomicU64,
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

    fn deadline_after(&self, remaining: std::time::Duration) -> Option<std::time::Instant> {
        std::time::Instant::now().checked_add(remaining)
    }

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
}

/// Review port of the fixture task lifecycle. Fixture projects configure no
/// checks, so the report-time precheck answers "not checked" (the port
/// default). The task lifecycle makes no other review call.
struct NoCheckReview;

fn unused_review_call() -> WeftonError {
    fake_error(
        ErrorCode::Unsupported,
        "the fixture task lifecycle makes no review call",
    )
}

impl wefton_feature_ports::review::ReviewService for NoCheckReview {
    fn assign(
        &self,
        _target_ref: &str,
    ) -> Result<wefton_feature_ports::review::ReviewAssignment, WeftonError> {
        Err(unused_review_call())
    }
    fn evidence(
        &self,
        _review_id: &str,
    ) -> Result<Vec<wefton_feature_ports::review::EvidenceRef>, WeftonError> {
        Err(unused_review_call())
    }
    fn packet(
        &self,
        _review_id: &str,
    ) -> Result<wefton_feature_ports::review::ReviewPacket, WeftonError> {
        Err(unused_review_call())
    }
    fn verdict(
        &self,
        _review_id: &str,
    ) -> Result<wefton_feature_ports::review::Verdict, WeftonError> {
        Err(unused_review_call())
    }
    fn assign_review(
        &self,
        _task_id: &str,
        _actor: &str,
        _reviewer_agent_id: &str,
        _focus: Option<&str>,
        _override_diversity: bool,
        _audit_of: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused_review_call())
    }
    fn record_review(
        &self,
        _task_id: &str,
        _actor: &str,
        _reviewer_agent_id: &str,
        _verdict: &str,
        _summary: Option<&str>,
        _request_message_id: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused_review_call())
    }
    fn run_task_checks(
        &self,
        _task_id: &str,
        _report_revision: Option<u64>,
        _log_dir: &std::path::Path,
        _check_names: &[String],
        _worktree_path: &std::path::Path,
    ) -> Result<JsonValue, WeftonError> {
        Err(unused_review_call())
    }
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
    let tasks = task_lifecycle(
        state.clone(),
        agents.clone(),
        Arc::new(NoCheckReview),
        clock.clone(),
    );
    Fx {
        state,
        agents,
        tasks,
        clock,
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

pub(crate) fn put(fields: &mut BTreeMap<String, JsonValue>, key: &str, value: JsonValue) {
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

pub(crate) struct Tokens;
impl wefton_feature_ports::usage_reading::TokenSource for Tokens {
    fn snapshot(
        &self,
        project: &str,
    ) -> Result<
        wefton_contracts::usage_records::TokenSnapshot,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(wefton_contracts::usage_records::TokenSnapshot {
            project_id: project.into(),
            contributions: vec![],
            earliest_retained_cursor: None,
            current_cursor: None,
            coverage: wefton_contracts::usage_records::TokenIntervalCoverage::Complete,
            reasons: vec![],
            observed_at_utc: std::time::UNIX_EPOCH,
        })
    }
}
