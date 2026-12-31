#[allow(dead_code)]
#[path = "dispatch_support/fixture.rs"]
mod fixture;
use fixture::{
    FakeAgentLock, FakeClock, FakeState, HUMAN, LEAD_ID, PROJECT, WORKER_ID, WORKER2_ID,
    fake_error, put, req,
};

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_contracts::usage_records::UsageBinding;
use wefton_feature_ports::agents::{AgentLockHandle, AgentLockRequest, AgentService};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_messages::task_lifecycle::TaskCreateRequest;
use wefton_messages::task_lifecycle::TaskLifecycle;
use wefton_messages::task_lifecycle::TaskRecord;
use wefton_messages::task_lifecycle::create_task;
use wefton_messages::task_lifecycle::task_lifecycle;
use wefton_state_ports::store::{InsertRecord, StatePorts};

#[derive(Default)]
pub struct FakeAgents {
    leaders: Mutex<BTreeMap<String, String>>,
    members: Mutex<BTreeMap<String, Vec<String>>>,
}

impl FakeAgents {
    fn set_leader(&self, project: &str, agent: &str) {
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
            "lead-1" => (PROJECT, "leader", "IDLE"),
            "worker-1" | "worker-2" => (PROJECT, "worker", "IDLE"),
            "r1" => (PROJECT, "reviewer", "IDLE"),
            "retired" => (PROJECT, "worker", "RETIRED"),
            "foreign" => ("other", "worker", "IDLE"),
            _ => return Err(fake_error(ErrorCode::NotFound, "unknown")),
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

pub struct Fx {
    pub(crate) state: Arc<FakeState>,
    pub agents: Arc<FakeAgents>,
    pub tasks: TaskLifecycle,
    pub clock: Arc<FakeClock>,
    _review_graph: wefton_feature_ports::compose::ServiceGraph,
}

pub fn fx() -> Fx {
    fx_custom(Some(LEAD_ID), &[LEAD_ID, WORKER_ID, WORKER2_ID, "other-1"])
}

pub fn fx_custom(leader: Option<&str>, members: &[&str]) -> Fx {
    let state = Arc::new(FakeState::with_dispatch_reply_lock(false));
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

pub fn must_create(fx: &Fx, request: &TaskCreateRequest) -> TaskRecord {
    create_task(&fx.tasks, request).unwrap()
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

use wefton_messages::task_lifecycle::{
    DispatchPlan, delegate_task, dispatch_task, return_task, seats_needed,
};

fn setup() -> (Fx, String) {
    let f = fx_custom(
        Some(LEAD_ID),
        &[LEAD_ID, WORKER_ID, WORKER2_ID, "d1", "d2", "r1", "retired"],
    );
    let mut request = req("human:lead");
    request.assignee_agent_id = Some("d1".into());
    let id = must_create(&f, &request).id;
    (f, id)
}
fn plan() -> DispatchPlan {
    DispatchPlan {
        seat: "worker-name".into(),
        tier: "T2".into(),
        review: "full".into(),
        reviewer: "r1".into(),
        skills: vec!["rust".into()],
    }
}
fn event(f: &Fx, action: &str) {
    assert!(audit_events(f).iter().any(|e| matches!(e, JsonValue::Object(m) if m.get("action") == Some(&JsonValue::String(action.into())) && m.get("actor") == Some(&JsonValue::String("agent:d1".into())))));
}
#[test]
fn dispatcher_dispatches_to_idle_worker() {
    let (f, id) = setup();
    f.state
        .store()
        .insert(
            "skills",
            &InsertRecord {
                id: "rust".into(),
                fields: BTreeMap::from([("hash".into(), JsonValue::String("h".into()))]),
            },
        )
        .unwrap();
    let task = dispatch_task(&f.tasks, &id, "agent:d1", plan()).unwrap();
    assert_eq!(task.assignee.as_deref(), Some(WORKER_ID));
    assert_eq!(
        stored_field(&f, &id, "tier"),
        JsonValue::String("T2".into())
    );
    assert_eq!(
        stored_field(&f, &id, "reviewPlan"),
        JsonValue::Object(BTreeMap::from([
            ("review".into(), JsonValue::String("full".into())),
            ("reviewer".into(), JsonValue::String("r1".into()))
        ]))
    );
    assert_eq!(
        stored_field(&f, &id, "dispatchedBy"),
        JsonValue::String("d1".into())
    );
    assert_eq!(
        stored_field(&f, &id, "skills"),
        JsonValue::Array(vec![JsonValue::String("rust".into())])
    );
    event(&f, "task.dispatched");
}
#[test]
fn dispatch_refusals() {
    let (f, id) = setup();
    let before = f.state.store().get("tasks", &id).unwrap().unwrap();
    let mut cases = vec![
        ("agent:worker-1", plan(), "dispatch_role_refused"),
        ("agent:d2", plan(), "dispatch_not_holder"),
    ];
    for seat in ["lead-1", "d2", "retired", "foreign", "unknown"] {
        let mut p = plan();
        p.seat = seat.into();
        cases.push(("agent:d1", p, "dispatch_seat_invalid"));
    }
    for reviewer in ["worker-2", "r1"] {
        let mut p = plan();
        p.reviewer = reviewer.into();
        if reviewer == "r1" {
            p.seat = "r1".into();
        }
        cases.push(("agent:d1", p, "dispatch_reviewer_invalid"));
    }
    for (actor, p, reason) in cases {
        let err = dispatch_task(&f.tasks, &id, actor, p).unwrap_err();
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String(reason.into()))
        );
        let after = f.state.store().get("tasks", &id).unwrap().unwrap();
        assert_eq!(after.version, before.version);
        assert_eq!(after.fields, before.fields);
    }
}
#[test]
fn dispatcher_returns_to_creator() {
    let (f, id) = setup();
    let result = return_task(&f.tasks, &id, "agent:d1", "Needs work").unwrap();
    assert_eq!(result.assignee.as_deref(), Some("human:lead"));
    assert_eq!(
        stored_field(&f, &id, "returnReasons"),
        JsonValue::String("Needs work".into())
    );
    event(&f, "task.returned");
}
#[test]
fn seats_needed_records_and_spawns_nothing() {
    let (f, id) = setup();
    let count = f.agents.roster(PROJECT).unwrap().len();
    let task = seats_needed(&f.tasks, &id, "agent:d1", vec![("worker".into(), 2)]).unwrap();
    assert_eq!(task.assignee.as_deref(), Some("d1"));
    assert_eq!(
        stored_field(&f, &id, "seatsNeeded"),
        JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([
            ("role".into(), JsonValue::String("worker".into())),
            ("count".into(), JsonValue::Number(JsonNumber::Unsigned(2)))
        ]))])
    );
    assert_eq!(f.agents.roster(PROJECT).unwrap().len(), count);
    event(&f, "task.seats_needed");
}
#[test]
fn leader_overrides_dispatch() {
    let (f, id) = setup();
    dispatch_task(&f.tasks, &id, "agent:d1", plan()).unwrap();
    let task = delegate_task(&f.tasks, &id, "human:lead", WORKER2_ID, None).unwrap();
    assert_eq!(task.assignee.as_deref(), Some(WORKER2_ID));
    let err = dispatch_task(&f.tasks, &id, "agent:d1", plan()).unwrap_err();
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("dispatch_not_holder".into()))
    );
}

#[test]
fn return_reason_bounds_and_holder_checks() {
    let (f, id) = setup();
    let before = f.state.store().get("tasks", &id).unwrap().unwrap();
    assert!(return_task(&f.tasks, &id, "agent:d1", " ").is_err());
    assert_eq!(
        return_task(&f.tasks, &id, "agent:d2", "reason")
            .unwrap_err()
            .details
            .get("reason"),
        Some(&JsonValue::String("dispatch_not_holder".into()))
    );
    assert_eq!(
        seats_needed(&f.tasks, &id, "agent:worker-1", vec![])
            .unwrap_err()
            .details
            .get("reason"),
        Some(&JsonValue::String("dispatch_role_refused".into()))
    );
    let after = f.state.store().get("tasks", &id).unwrap().unwrap();
    assert_eq!(before.fields, after.fields);
    assert_eq!(before.version, after.version);
    return_task(&f.tasks, &id, "agent:d1", &"界".repeat(2001)).unwrap();
    assert_eq!(
        stored_field(&f, &id, "returnReasons"),
        JsonValue::String("界".repeat(2001))
    );
    let reassigned = delegate_task(&f.tasks, &id, "human:lead", WORKER2_ID, None).unwrap();
    assert_eq!(reassigned.assignee.as_deref(), Some(WORKER2_ID));
}

fn dispatch_facade(f: &Fx) -> wefton_messages::message_service::MessageServiceFacade {
    f.state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    let graph = wefton_feature_ports::compose::service_graph(1).unwrap();
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let sender = wefton_messages::msg_send::message_sender(
        f.state.clone(),
        f.agents.clone(),
        f.tasks.clone(),
        f.clock.clone(),
    );
    let query =
        wefton_messages::msg_query::message_query(f.state.clone(), f.agents.clone(), handles);
    let waiter = wefton_messages::wait_events::event_waiter(
        f.state.clone(),
        f.agents.clone(),
        query.clone(),
        f.clock.clone(),
    );
    let settlement = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
        f.state.clone(),
        f.clock.clone(),
    );
    wefton_messages::message_service::message_service_facade(
        sender,
        query,
        f.tasks.clone(),
        waiter,
        settlement,
        f.agents.clone(),
    )
}

#[test]
fn dispatcher_action_port_assigns_task() {
    use wefton_feature_ports::messages::{DispatchAction, MessageService};
    let (f, id) = setup();
    let facade = dispatch_facade(&f);
    facade
        .dispatch_action(
            &id,
            "agent:d1",
            &DispatchAction::Assign {
                seat: WORKER_ID.into(),
                tier: "T2".into(),
                review: "full".into(),
                reviewer: "r1".into(),
                skills: Vec::new(),
            },
        )
        .unwrap();
    assert_eq!(
        stored_field(&f, &id, "assignee"),
        JsonValue::String(WORKER_ID.into())
    );
    event(&f, "task.dispatched");
}

#[test]
fn dispatcher_action_port_returns_task() {
    use wefton_feature_ports::messages::{DispatchAction, MessageService};
    let (f, id) = setup();
    let facade = dispatch_facade(&f);
    facade
        .dispatch_action(
            &id,
            "agent:d1",
            &DispatchAction::Return {
                reasons: "Needs work".into(),
            },
        )
        .unwrap();
    assert_eq!(
        stored_field(&f, &id, "assignee"),
        JsonValue::String("human:lead".into())
    );
    event(&f, "task.returned");
}

#[test]
fn dispatcher_action_port_records_seat_needs() {
    use wefton_feature_ports::messages::{DispatchAction, MessageService};
    let (f, id) = setup();
    let facade = dispatch_facade(&f);
    facade
        .dispatch_action(
            &id,
            "agent:d1",
            &DispatchAction::SeatsNeeded {
                seats: vec![("worker".into(), 2)],
                tier: None,
                proposals: Vec::new(),
            },
        )
        .unwrap();
    assert_eq!(
        stored_field(&f, &id, "assignee"),
        JsonValue::String("d1".into())
    );
    event(&f, "task.seats_needed");
}
