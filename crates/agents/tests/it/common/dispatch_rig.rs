#![allow(unused_imports, dead_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_agents::agent_dispatch::{
    AgentDispatch, AskRequest, RequestSend, RequestSender, RequestTask, agent_dispatch, begin_ask,
};
use wefton_agents::agent_registry::{
    AgentRecord, AgentStatus, CurrentTurn, ModelSelection, ModelSelectionSource,
};
use wefton_contracts::proto_envelope::{Envelope, EnvelopeInput};
use wefton_contracts::proto_vocab::{DeliveryState, MessagePriority, MessageType};
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::compose::{
    BoundService, ServiceGraph, bind_service, service_graph, service_handles,
};
use wefton_feature_ports::messages::{
    MessageService, SayRequest, SettlementResult, TaskSummary, WaitRequest,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_policy_rules::rbac::AgentRole;
use wefton_state_ports::store::{StatePorts, StorePort, StoredRecord};

#[path = "../agent_registry/fakes.rs"]
pub(crate) mod agent_registry_fakes;
pub(crate) use agent_registry_fakes::{FakePorts, base_agent, put_agent, put_project, registry_of};

pub(crate) const LEAD: &str = "agent_00000000000000000000000000000001";
pub(crate) const WORKER: &str = "agent_00000000000000000000000000000002";
pub(crate) const OTHER: &str = "agent_00000000000000000000000000000003";
pub(crate) const PROJECT: &str = "proj_00000000000000000000000000000001";

pub(crate) fn unsupported() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "r5 fake does not support this call".to_string(),
        details: BTreeMap::new(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TaskCall {
    pub(crate) project_id: String,
    pub(crate) actor: String,
    pub(crate) description: String,
    pub(crate) assignee: Option<String>,
}

#[derive(Default)]
pub(crate) struct Messages;

#[cfg(feature = "stall-zero-a")]
pub(crate) struct RigClock;

#[cfg(feature = "stall-zero-a")]
impl wefton_execution_ports::clock::ClockPort for RigClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)
    }

    fn sleep(&self, _ms: u64) {}

    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "reconcile clock is unsupported in this rig".into(),
            details: Default::default(),
        })
    }
}

#[derive(Default)]
pub(crate) struct Sender {
    pub(crate) sent: Mutex<Vec<RequestSend>>,
    pub(crate) window: Mutex<Vec<RequestSend>>,
    pub(crate) tasks: Mutex<Vec<(String, TaskCall)>>,
    pub(crate) attempts: Mutex<u32>,
    pub(crate) fail_next: Mutex<u32>,
    pub(crate) fail_task: Mutex<bool>,
    pub(crate) before_task: Mutex<Option<Hook>>,
    pub(crate) before_send: Mutex<Option<Hook>>,
    #[cfg(feature = "stall-zero-a")]
    pub(crate) clock: std::sync::OnceLock<RigClock>,
}

#[cfg(feature = "stall-zero-a")]
impl Sender {
    pub(crate) fn with_clock(&self) {
        let _ = self.clock.set(RigClock);
    }
}

pub(crate) type Hook = Box<dyn FnOnce() + Send>;

impl Sender {
    pub(crate) fn run_hook(slot: &Mutex<Option<Hook>>) {
        let hook = slot.lock().expect("hook lock").take();
        if let Some(hook) = hook {
            hook();
        }
    }
    pub(crate) fn stored(&self) -> Vec<RequestSend> {
        self.sent.lock().expect("sent lock").clone()
    }
    pub(crate) fn attempts(&self) -> u32 {
        *self.attempts.lock().expect("attempts lock")
    }
    pub(crate) fn fail_next(&self, count: u32) {
        *self.fail_next.lock().expect("fail lock") = count;
    }
    pub(crate) fn forget_keys(&self) {
        self.window.lock().expect("window lock").clear();
    }
    pub(crate) fn tasks_created(&self) -> Vec<TaskCall> {
        self.tasks
            .lock()
            .expect("tasks lock")
            .iter()
            .map(|(_, call)| call.clone())
            .collect()
    }
}

impl RequestSender for Sender {
    #[cfg(feature = "stall-zero-a")]
    fn dispatch_clock(&self) -> Option<&dyn wefton_execution_ports::clock::ClockPort> {
        self.clock
            .get()
            .map(|clock| clock as &dyn wefton_execution_ports::clock::ClockPort)
    }

    fn ensure_task(&self, request: &RequestTask) -> Result<String, WeftonError> {
        if *self.fail_task.lock().expect("task failure lock") {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: "task rejected".to_string(),
                details: BTreeMap::new(),
            });
        }
        Sender::run_hook(&self.before_task);
        let mut tasks = self.tasks.lock().expect("tasks lock");
        if let Some(index) = tasks
            .iter()
            .position(|(source, _)| *source == request.source_id)
        {
            return Ok(format!("task-{}", index + 1));
        }
        tasks.push((
            request.source_id.clone(),
            TaskCall {
                project_id: request.project_id.clone(),
                actor: request.actor.clone(),
                description: request.description.clone(),
                assignee: Some(request.assignee.clone()),
            },
        ));
        Ok(format!("task-{}", tasks.len()))
    }

    fn message_exists(&self, project_id: &str, message_id: &str) -> Result<bool, WeftonError> {
        Ok(self
            .sent
            .lock()
            .expect("sent lock")
            .iter()
            .any(|item| item.message_id == message_id && item.project_id == project_id))
    }

    fn send(&self, request: &RequestSend) -> Result<String, WeftonError> {
        *self.attempts.lock().expect("attempts lock") += 1;
        Sender::run_hook(&self.before_send);
        {
            let mut fail = self.fail_next.lock().expect("fail lock");
            if *fail > 0 {
                *fail -= 1;
                return Err(WeftonError {
                    code: ErrorCode::IoError,
                    message: "r5 fake sender failed".to_string(),
                    details: BTreeMap::new(),
                });
            }
        }

        {
            let sent = self.sent.lock().expect("sent lock");
            let stored = sent.iter().find(|item| {
                item.message_id == request.message_id && item.project_id == request.project_id
            });
            if let Some(stored) = stored {
                if stored != request {
                    return Err(WeftonError {
                        code: ErrorCode::Conflict,
                        message: "message id reused with other content".to_string(),
                        details: BTreeMap::new(),
                    });
                }
                return Ok(stored.message_id.clone());
            }
        }
        let mut window = self.window.lock().expect("window lock");
        let previous = window
            .iter()
            .find(|item| item.idempotency_key == request.idempotency_key)
            .cloned();
        if let Some(previous) = previous {
            if previous != *request {
                return Err(WeftonError {
                    code: ErrorCode::Conflict,
                    message: "idempotency key reused with other content".to_string(),
                    details: BTreeMap::new(),
                });
            }
            return Ok(previous.message_id);
        }
        window.push(request.clone());
        self.sent.lock().expect("sent lock").push(request.clone());
        Ok(request.message_id.clone())
    }
}

impl MessageService for Messages {
    fn send(&self, _input: &EnvelopeInput) -> Result<Envelope, WeftonError> {
        Err(unsupported())
    }
    fn tasks(&self, _project_id: &str) -> Result<Vec<TaskSummary>, WeftonError> {
        Err(unsupported())
    }
    fn queued_tasks(&self, _project_id: &str) -> Result<Vec<TaskSummary>, WeftonError> {
        Err(unsupported())
    }
    fn eligibility(
        &self,
        _project_id: &str,
        _evaluated_bindings: &[String],
        _evaluation_id: &str,
    ) -> Result<wefton_contracts::usage_records::EligibilitySnapshot, WeftonError> {
        Err(unsupported())
    }
    fn accept_notice(
        &self,
        _candidate: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        Err(unsupported())
    }
    fn receipt(
        &self,
        _key: &wefton_contracts::usage_outcome_records::UsageNoticeKey,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        Err(unsupported())
    }
    fn escalate_wake(
        &self,
        _intent: &wefton_contracts::usage_outcome_records::WakeEscalationIntent,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        Err(unsupported())
    }
    fn settle(&self, _task_id: &str) -> Result<SettlementResult, WeftonError> {
        Err(unsupported())
    }
    fn get_task(&self, _task_id: &str) -> Result<JsonValue, WeftonError> {
        Err(unsupported())
    }
    fn create_task(
        &self,
        _project_id: &str,
        _actor: &str,
        _description: &str,
        _acceptance_criteria: &[String],
        _dependencies: &[String],
        _assignee_agent_id: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        Err(unsupported())
    }
    fn delegate_task(
        &self,
        _task_id: &str,
        _actor: &str,
        _agent_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        Err(unsupported())
    }
    fn report_task(
        &self,
        _task_id: &str,
        _actor: &str,
        _artifacts: &[JsonValue],
        _checks: &[JsonValue],
        _summary: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        Err(unsupported())
    }
    fn cancel_task(&self, _task_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        Err(unsupported())
    }
    fn list_tasks(&self, _project_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
        Err(unsupported())
    }
    fn inbox(&self, _agent_id: &str, _cursor: u64, _limit: u32) -> Result<JsonValue, WeftonError> {
        Err(unsupported())
    }
    fn queue(
        &self,
        _agent_id: &str,
        _actor: &str,
        _cursor: u64,
        _limit: u32,
    ) -> Result<JsonValue, WeftonError> {
        Err(unsupported())
    }
    fn advance_delivery(
        &self,
        _message_id: &str,
        _actor: &str,
        _to: DeliveryState,
        _outcome: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        Err(unsupported())
    }
    fn withdraw_message(
        &self,
        _message_id: &str,
        _actor: &str,
        _reason: &str,
    ) -> Result<JsonValue, WeftonError> {
        Err(unsupported())
    }
    fn say_agent(&self, _request: &SayRequest) -> Result<JsonValue, WeftonError> {
        Err(unsupported())
    }
    fn wait_for_events(&self, _request: &WaitRequest) -> Result<JsonValue, WeftonError> {
        Err(unsupported())
    }
}

pub(crate) struct Rig {
    pub(crate) ports: Arc<FakePorts>,
    pub(crate) messages: Arc<Messages>,
    pub(crate) sender: Arc<Sender>,
    pub(crate) dispatch: AgentDispatch,
    pub(crate) _graph: ServiceGraph,
}

pub(crate) fn rig_with(wired: bool) -> Rig {
    let ports = Arc::new(FakePorts::new());
    put_project(&ports, PROJECT, "alpha");
    put_agent(&ports, &base_agent(LEAD, PROJECT, 10));
    put_agent(&ports, &base_agent(WORKER, PROJECT, 20));
    put_agent(&ports, &base_agent(OTHER, PROJECT, 30));
    let graph = service_graph(1).expect("service graph");
    let handles = Arc::new(service_handles(&graph));
    let messages = Arc::new(Messages);
    bind_service(&handles, BoundService::Messages(messages.clone())).expect("bind messages");
    let state: Arc<dyn StatePorts> = ports.clone();
    let registry = Arc::new(registry_of(ports.clone()));
    let sender = Arc::new(Sender::default());
    let dispatch = agent_dispatch(
        state,
        registry,
        messages.clone(),
        handles.clone(),
        handles.clone(),
        handles,
    );
    let dispatch = if wired {
        dispatch.with_request_sender(sender.clone())
    } else {
        dispatch
    };
    Rig {
        ports,
        messages,
        sender,
        dispatch,
        _graph: graph,
    }
}

pub(crate) fn rig() -> Rig {
    rig_with(true)
}

pub(crate) fn ask(agent: &str, text: &str, request_id: &str) -> AskRequest {
    AskRequest {
        routing: None,
        agent: agent.to_string(),
        text: text.to_string(),
        actor: "human:tester".to_string(),
        project_id: Some(PROJECT.to_string()),
        from: Some(LEAD.to_string()),
        request_id: Some(request_id.to_string()),
        task: None,
        task_assign: false,
        task_tier: None,
        write: false,
        model: None,
        effort: None,
        named_choice: Default::default(),
        timeout_min: None,
        context: None,
        ignore_quota: false,
        kind: None,
        files: Vec::new(),
    }
}

pub(crate) fn rows(rig: &Rig, collection: &str) -> Vec<StoredRecord> {
    rig.ports
        .store
        .list(collection, &|_| true)
        .expect("list collection")
}

pub(crate) fn text(record: &StoredRecord, key: &str) -> Option<String> {
    match record.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    }
}

pub(crate) fn key_of(request_id: &str) -> String {
    format!("ask:{PROJECT}:{request_id}")
}

pub(crate) fn assert_untouched(rig: &Rig) {
    assert!(rows(rig, "runs").is_empty(), "no run row");
    assert!(rig.sender.tasks_created().is_empty(), "no task");
    assert_eq!(rig.sender.attempts(), 0, "no send attempt");
}

pub(crate) fn seed_reserved(
    rig: &Rig,
    request_id: &str,
    task_assign: bool,
    extra: &[(&str, &str)],
) {
    let mut fields = BTreeMap::new();
    for (key, value) in [
        ("runId", "run-seeded"),
        ("agentId", WORKER),
        ("projectId", PROJECT),
        ("requestId", request_id),
        ("actor", "human:tester"),
        ("from", LEAD),
        ("status", "reserved"),
        ("step", "reserved"),
    ]
    .into_iter()
    .chain(extra.iter().copied())
    {
        fields.insert(key.to_string(), JsonValue::String(value.to_string()));
    }
    fields.insert("write".to_string(), JsonValue::Bool(false));
    fields.insert("taskAssign".to_string(), JsonValue::Bool(task_assign));
    rig.ports.store.seed(
        "runs",
        StoredRecord {
            id: format!("ask-{}-{PROJECT}-{request_id}", PROJECT.len()),
            version: 1,
            fields,
        },
    );
}

pub(crate) fn stored_request(rig: &Rig, request_id: &str, message_id: &str, task_id: Option<&str>) {
    rig.sender
        .send(&RequestSend {
            named_choice: Default::default(),
            use_task_brief: false,
            dispatch_decision: false,
            owner_epoch: 0,
            routing: None,
            project_id: PROJECT.to_string(),
            from: LEAD.to_string(),
            to: WORKER.to_string(),
            task_id: task_id.map(str::to_string),
            task_assign: task_id.is_some(),
            text: "write the report".to_string(),
            idempotency_key: key_of(request_id),
            message_id: message_id.to_string(),
            context: None,
            actor: "human:tester".to_string(),
        })
        .expect("the earlier attempt stored its message");
}

pub(crate) fn seed_leader(rig: &Rig, leader: &str) {
    let mut fields = BTreeMap::new();
    fields.insert(
        "leaderId".to_string(),
        JsonValue::String(leader.to_string()),
    );
    fields.insert(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(1)),
    );
    fields.insert(
        "expiresAt".to_string(),
        JsonValue::String("1970-01-01T00:00:10.000Z".to_string()),
    );
    fields.insert(
        "actor".to_string(),
        JsonValue::String(format!("agent:{leader}")),
    );
    fields.insert(
        "acquiredAt".to_string(),
        JsonValue::String("1970-01-01T00:00:00.000Z".to_string()),
    );
    rig.ports.store.seed(
        "leases",
        StoredRecord {
            id: PROJECT.to_string(),
            version: 1,
            fields,
        },
    );
}

pub(crate) fn bump_row(ports: &FakePorts, request_id: &str, patch: &[(&str, &str)]) {
    let id = format!("ask-{}-{PROJECT}-{request_id}", PROJECT.len());
    let mut row = ports
        .store
        .get("runs", &id)
        .expect("get row")
        .expect("row exists");
    for (key, value) in patch {
        row.fields
            .insert((*key).to_string(), JsonValue::String((*value).to_string()));
    }
    row.version += 1;
    ports.store.seed("runs", row);
}

pub(crate) struct FlakyPorts {
    pub(crate) inner: Arc<FakePorts>,
    pub(crate) calls: std::sync::atomic::AtomicUsize,
    pub(crate) good_calls: usize,
}

impl StatePorts for FlakyPorts {
    fn store(&self) -> &dyn StorePort {
        self.inner.store()
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.inner.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.inner.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.inner.credentials()
    }
    fn project_store(&self, project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if call >= self.good_calls {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "project store lookup failed".to_string(),
                details: BTreeMap::new(),
            });
        }
        self.inner.project_store(project_id)
    }
}
