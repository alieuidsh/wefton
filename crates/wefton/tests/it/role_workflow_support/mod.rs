use super::{adapters, dispatch_owners, graph_support, owners, retained, run_host_launch_support};
use run_host_launch_support::{AllowAll, FixedClock};
#[path = "../../../../messages/tests/it/dispatch_support/fixture.rs"]
pub(crate) mod dispatch_fixture;
#[path = "../../../../testkit/src/slot_fixture.rs"]
pub(crate) mod full_slot_fixture;
#[path = "../../../../review/tests/it/review_copy_fakes.rs"]
mod review_copy_fakes;
#[cfg(windows)]
mod windows_candidate_fixture;

use std::collections::BTreeMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use wefton_contracts::turn_contract as tc;
use wefton_execution_ports::transport::{RuntimeOpenRequest, TransportPort};
use wefton_feature_ports::agents::{AgentLockHandle, AgentLockRequest, AgentService};
use wefton_feature_ports::compose::{
    BoundService, ServiceSlot, bind_service, bound_service, open_service_graph, service_graph,
    service_handles,
};
use wefton_feature_ports::messages::{MessageRecovery, ReplySettlement, SettlementResult};
use wefton_feature_ports::sessions::{SessionHostRequest, SessionService};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, DurableCommit, InsertRecord, StatePorts, StorePort,
    StoredRecord, VersionedPatch, validate_audited_batch,
};

pub(crate) fn failure(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("fixture: {reason}"),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

pub(crate) fn s(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

pub(crate) fn u(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

#[derive(Default)]
struct E2eLockState {
    held: bool,
    acquired: usize,
    released: usize,
    requests: Vec<AgentLockRequest>,
}
type E2eLocks = Arc<Mutex<E2eLockState>>;

struct E2eHandle(E2eLocks);
impl AgentLockHandle for E2eHandle {
    fn path(&self) -> std::path::PathBuf {
        "/fixture/locks/p1-a1".into()
    }
    fn token(&self) -> String {
        "fixture-token".into()
    }
    fn lost(&self) -> bool {
        false
    }
    fn is_held(&self) -> bool {
        self.0.lock().unwrap().held
    }
    fn heartbeat(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        let mut state = self.0.lock().unwrap();
        state.held = false;
        state.released += 1;
        Ok(())
    }
}

type E2eQueuedAsk = (
    String,
    Option<String>,
    Option<String>,
    bool,
    bool,
    Option<String>,
);

pub(crate) struct E2eAgents {
    inner: owners::Owners,
    locks: E2eLocks,
    status: Mutex<String>,
    pub(crate) role: Mutex<String>,
    pub(crate) seats: Mutex<Vec<JsonValue>>,
    pub(crate) bindings: Mutex<Vec<wefton_contracts::usage_records::UsageBinding>>,
    pub(crate) queue: Mutex<Vec<E2eQueuedAsk>>,
    pub(crate) leader: Mutex<Option<String>>,
    pub(crate) roster: Mutex<Vec<wefton_contracts::usage_records::UsageBinding>>,
}
macro_rules! e2e_unsupported_agent_ops {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => { $(fn $name(&self, $($arg:$ty),*) -> $ret { let _ = ($($arg,)*); Err(failure(ErrorCode::Unsupported, "unused agent operation")) })* };
}
use wefton_contracts::usage_records as ucr;
use wefton_feature_ports::{agents as ag, messages as me, sessions as se};
#[rustfmt::skip]
impl AgentService for E2eAgents {
    e2e_unsupported_agent_ops! {
    fn admitted_work(project_id: &str) -> Result<Vec<ag::AdmittedWorkSummary>, WeftonError>;
    fn capabilities(runtime_id: &str) -> Result<Vec<ucr::RuntimeCapabilityRecord>, WeftonError>;
    fn spawn_agent(_request: &ag::SpawnRequest) -> Result<JsonValue, WeftonError>;
    fn retire_agent(_request: &ag::RetireRequest) -> Result<Vec<JsonValue>, WeftonError>;
    fn get_agent_refs(_agent_id: &str) -> Result<Vec<JsonValue>, WeftonError>;
    fn inspect_agent(_agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError>;
    fn leader_status(_project_id: &str) -> Result<JsonValue, WeftonError>;
    fn transfer_leadership(_project_id: &str, _actor: &str, _target_agent_id: &str, _expected_epoch: u64) -> Result<JsonValue, WeftonError>;
    fn insights_for(_project_id: &str, _actor: &str, _since: Option<&str>, _group_by: &[String], _min_sample: u64) -> Result<JsonValue, WeftonError>;
    fn say_agent(_request: &me::SayRequest) -> Result<JsonValue, WeftonError>;
    fn ask_agent(_request: &se::AskRequest) -> Result<JsonValue, WeftonError>;
    fn wait_run(_run_id: &str, _timeout: std::time::Duration) -> Result<JsonValue, WeftonError>;
    fn agent_runs(_agent: Option<&str>, _project_id: Option<&str>, _finalize: Option<&str>, _actor: Option<&str>, _force: bool, _reason: Option<&str>) -> Result<Vec<JsonValue>, WeftonError>;
    fn request_status(_project_id: &str, _request_message_id: &str) -> Result<JsonValue, WeftonError>;
    fn runner_status(_project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError>;
    fn active_worktree_count(project_id: &str) -> Result<usize, WeftonError>;
    }
    fn wait_agent_lock(&self, request: &AgentLockRequest, _wait: std::time::Duration) -> Result<Box<dyn AgentLockHandle>, WeftonError> {
        let mut state = self.locks.lock().unwrap();
        if state.held {
            return Err(failure(ErrorCode::Conflict, "agent_lock_held"));
        }
        state.held = true;
        state.acquired += 1;
        state.requests.push(request.clone());
        Ok(Box::new(E2eHandle(self.locks.clone())))
    }
    fn get_agent(&self, id: &str) -> Result<JsonValue, WeftonError> {
        let JsonValue::Object(mut row) = self.inner.get_agent(id)? else {
            unreachable!()
        };
        row.insert("status".into(), s(&self.status.lock().unwrap()));
        row.insert("role".into(), s(&self.role.lock().unwrap()));
        row.insert("name".into(), s("fixture-name"));
        if id == "engineer1" {
            row.insert("modelId".into(), s("model1"));
        }
        Ok(JsonValue::Object(row))
    }
    fn resolve_agent_id(&self, name: &str, _: Option<&str>) -> Result<String, WeftonError> {
        if name == "a1" || name == "w1" {
            Ok(name.into())
        } else {
            Err(failure(ErrorCode::NotFound, "seat missing"))
        }
    }
    fn list_agent_rows(&self, _: &str, _: Option<&str>, _: Option<&str>, _: bool) -> Result<Vec<JsonValue>, WeftonError> {
        Ok(self.seats.lock().unwrap().clone())
    }
    fn bindings(&self, _: &str) -> Result<Vec<ucr::UsageBinding>, WeftonError> {
        Ok(self.bindings.lock().unwrap().clone())
    }
    fn roster(&self, _: &str) -> Result<Vec<ag::AgentRosterEntry>, WeftonError> {
        Ok(self.roster.lock().unwrap().clone())
    }
    fn current_leader(&self, _: &str) -> Result<Option<String>, WeftonError> {
        Ok(self.leader.lock().unwrap().clone())
    }
    fn begin_ask(&self, request: &se::AskRequest) -> Result<JsonValue, WeftonError> {
        self.queue.lock().unwrap().push((
            request.agent.clone(),
            request.from.clone(),
            request.task.clone(),
            request.task_assign,
            request.write,
            request.request_id.clone(),
        ));
        Ok(JsonValue::Null)
    }
}

#[derive(Default)]
pub(crate) struct E2eRecovery {
    pub(crate) staged: Mutex<Vec<ReplySettlement>>,
    pub(crate) settled: Mutex<Vec<ReplySettlement>>,
}
impl MessageRecovery for E2eRecovery {
    fn flush_journal(
        &self,
        _: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
    ) -> Result<wefton_contracts::platform_recovery_records::RecoveryFlushResult, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused"))
    }
    fn settle_message(&self, _: &str) -> Result<SettlementResult, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused"))
    }
    fn stage_reply(&self, reply: &ReplySettlement) -> Result<SettlementResult, WeftonError> {
        self.staged.lock().unwrap().push(reply.clone());
        Ok(SettlementResult)
    }
    fn settle_reply(&self, reply: &ReplySettlement) -> Result<SettlementResult, WeftonError> {
        self.settled.lock().unwrap().push(reply.clone());
        Ok(SettlementResult)
    }
}

pub(crate) struct E2eTransport {
    pub(crate) reply: Mutex<String>,
    pub(crate) opened: Mutex<Vec<RuntimeOpenRequest>>,
    pub(crate) launched: Mutex<Vec<String>>,
    pub(crate) resumed: Mutex<Vec<RuntimeOpenRequest>>,
    pub(crate) sent: Mutex<Vec<tc::TurnRequest>>,
    pub(crate) drained: Mutex<Vec<String>>,
    open_count: AtomicUsize,
}
impl TransportPort for E2eTransport {
    fn runtime_id(&self) -> Option<&str> {
        Some("openai.codex")
    }
    fn open_runtime(&self, request: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        self.opened.lock().unwrap().push(request.clone());
        let count = self.open_count.fetch_add(1, Ordering::SeqCst);
        let id = if count == 0 {
            "fixture-runtime-session".into()
        } else {
            format!("fixture-runtime-session-{count}")
        };
        self.launched.lock().unwrap().push(id.clone());
        Ok(id)
    }
    fn resume_runtime(
        &self,
        id: &str,
        request: &RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        self.resumed.lock().unwrap().push(request.clone());
        Ok(id.into())
    }
    fn send_turn(
        &self,
        _: &tc::TurnRequest,
        _: &mut dyn FnMut(tc::TurnEvent),
    ) -> Result<tc::TurnResult, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unguarded send is unused"))
    }
    fn send_turn_with_acceptance(
        &self,
        request: &tc::TurnRequest,
        on_accept: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
        on_event: &mut dyn FnMut(tc::TurnEvent),
    ) -> Result<tc::TurnResult, WeftonError> {
        let reply = self.reply.lock().unwrap().clone();
        self.sent.lock().unwrap().push(request.clone());
        on_accept("runtime-turn")?;
        on_event(tc::TurnEvent {
            turn_id: request.turn_id.clone(),
            runtime_session_id: request.runtime_session_id.clone(),
            request_message_ids: vec![request.message_id.clone()],
            observed_at: std::time::UNIX_EPOCH,
            event: tc::TurnEventKind::Completed {
                reply: reply.clone(),
            },
        });
        Ok(tc::TurnResult {
            failure_class: None,
            failure_detail: None,
            failure_retry_after_ms: None,
            quota_windows: Vec::new(),
            refusals: Vec::new(),
            ok: true,
            status: tc::TurnStatus::Completed,
            reply: Some(reply),
            reason: None,
            turn_id: request.turn_id.clone(),
            runtime_session_id: request.runtime_session_id.clone(),
            request_message_ids: vec![request.message_id.clone()],
            addressed_message_ids: vec![request.message_id.clone()],
            duration_ms: 1,
            exit_code: Some(0),
            os_error_code: None,
            cleanup: tc::CleanupStatus::VerifiedStopped,
            usage: None,
        })
    }
    fn steer(
        &self,
        _: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "steer is unused"))
    }
    fn interrupt(&self, request: &tc::CancellationRequest) -> Result<tc::TurnResult, WeftonError> {
        Ok(tc::TurnResult {
            failure_class: None,
            failure_detail: None,
            failure_retry_after_ms: None,
            quota_windows: Vec::new(),
            refusals: Vec::new(),
            ok: false,
            status: tc::TurnStatus::Cancelled,
            reply: None,
            reason: None,
            turn_id: request.turn_id.clone(),
            runtime_session_id: "fixture-runtime-session".into(),
            request_message_ids: vec![],
            addressed_message_ids: vec![],
            duration_ms: 1,
            exit_code: None,
            os_error_code: None,
            cleanup: tc::CleanupStatus::VerifiedStopped,
            usage: None,
        })
    }
    fn drain(&self, request: &tc::CloseRequest) -> tc::CloseResult {
        self.drained
            .lock()
            .unwrap()
            .push(request.runtime_session_id.clone());
        tc::CloseResult {
            runtime_session_id: request.runtime_session_id.clone(),
            cleanup: tc::CleanupStatus::VerifiedStopped,
            reason: None,
        }
    }
}

use run_host_launch_support::fixture_data_dir::FixtureCleanup;

pub(crate) struct E2eRig {
    pub(crate) session: Arc<dyn SessionService>,
    pub(crate) state: Arc<run_host_launch_support::State>,
    pub(crate) transport: Arc<E2eTransport>,
    pub(crate) agents: Arc<E2eAgents>,
    pub(crate) recovery: Arc<E2eRecovery>,
    _shared_cleanup: Arc<FixtureCleanup>,
    _fixture_cleanup: FixtureCleanup,
}

impl E2eAgents {
    pub(crate) fn set_agent_worktree(&self, worktree: &str) {
        *self.inner.worktree.lock().unwrap() = worktree.to_string();
    }
}

fn e2e_transport() -> Arc<E2eTransport> {
    Arc::new(E2eTransport {
        reply: Mutex::new("fixture reply".into()),
        opened: Mutex::default(),
        launched: Mutex::default(),
        resumed: Mutex::default(),
        sent: Mutex::default(),
        drained: Mutex::default(),
        open_count: AtomicUsize::new(0),
    })
}

pub(crate) struct E2eState {
    pub(crate) state: Arc<run_host_launch_support::State>,
    cleanup: Arc<FixtureCleanup>,
}

pub(crate) fn e2e_shared_state() -> E2eState {
    let clock = Arc::new(FixedClock::default());
    let (_, _, state, _, fixture_cleanup) = adapters::inputs(clock, e2e_transport());
    state
        .project
        .insert(
            "messages",
            &InsertRecord {
                id: "m1".into(),
                fields: [
                    ("project_id".into(), s("p1")),
                    (
                        "body".into(),
                        JsonValue::Object([("text".into(), s("assembled prompt"))].into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    E2eState {
        state,
        cleanup: Arc::new(fixture_cleanup),
    }
}

pub(crate) fn e2e_rig(retained: bool, resources: Arc<dyn Fn() -> String + Send + Sync>) -> E2eRig {
    e2e_rig_on(&e2e_shared_state(), retained, resources)
}

pub(crate) fn e2e_rig_on(
    shared: &E2eState,
    retained: bool,
    resources: Arc<dyn Fn() -> String + Send + Sync>,
) -> E2eRig {
    e2e_rig_on_with_transport(shared, retained, resources, e2e_transport())
}

pub(crate) fn e2e_rig_on_with_transport(
    shared: &E2eState,
    retained: bool,
    resources: Arc<dyn Fn() -> String + Send + Sync>,
    transport: Arc<E2eTransport>,
) -> E2eRig {
    let locks = E2eLocks::default();
    let clock = Arc::new(FixedClock::default());
    let (mut state_inputs, mut execution, _, _, fixture_cleanup) =
        adapters::inputs(clock.clone(), transport.clone());
    let state = shared.state.clone();
    state_inputs.data_dir = state.data_dir.path().canonicalize().unwrap();
    state_inputs.state = state.clone() as Arc<dyn wefton_state_ports::store::StatePorts>;
    let mut graph = service_graph(1).unwrap();
    let services = Arc::new(service_handles(&graph));
    let limits = Arc::new(Mutex::new(JsonValue::Object(Default::default())));
    let owner = Arc::new(dispatch_owners::Owners {
        runtime: "openai.codex".into(),
        limits: limits.clone(),
        state: state.clone(),
        report_sink: Mutex::new(None),
        queue_from_store: AtomicBool::new(false),
    });
    let agents = Arc::new(E2eAgents {
        inner: owners::Owners {
            runtime: "openai.codex".into(),
            limits: limits.clone(),
            routed: None,
            worktree: Mutex::new("/fixture/work".into()),
            repo: Mutex::new(Some("/repo".into())),
            sent: Mutex::default(),
        },
        locks,
        status: Mutex::new("IDLE".into()),
        role: Mutex::new("worker".into()),
        seats: Mutex::new(vec![]),
        bindings: Mutex::new(vec![]),
        queue: Mutex::new(vec![]),
        leader: Mutex::new(None),
        roster: Mutex::new(vec![]),
    });
    let recovery = Arc::new(E2eRecovery::default());
    for service in [
        BoundService::MessageRecovery(recovery.clone()),
        BoundService::Agents(agents.clone()),
        BoundService::Projects(owner.clone()),
        BoundService::Messages(owner.clone()),
        BoundService::Plugins(owner),
        BoundService::Usage(Arc::new(run_host_launch_support::Usage)),
        BoundService::Lifecycle(Arc::new(run_host_launch_support::Lifecycle)),
        BoundService::LifecycleClocks(clock),
        BoundService::Effects(Arc::new(AllowAll)),
    ] {
        bind_service(&services, service).unwrap();
    }
    if retained {
        let records = Arc::new(retained::Records::default());
        execution.retained_backend =
            Some(Arc::new(retained::Factory::with_records(records.clone())));
        wefton_sessions::session_command::construct_with_resources(
            &state_inputs,
            &execution,
            &services,
            Some(Arc::new(retained::Planner(records, state.clone()))),
            resources,
        )
        .unwrap();
    } else {
        wefton_sessions::session_command::construct_with_resources(
            &state_inputs,
            &execution,
            &services,
            None,
            resources,
        )
        .unwrap();
    }
    let unused = graph_support::owner();
    for (slot, bound) in graph_support::bindings(&unused) {
        if !matches!(
            slot,
            ServiceSlot::Agents
                | ServiceSlot::Projects
                | ServiceSlot::Messages
                | ServiceSlot::MessageRecovery
                | ServiceSlot::Plugins
                | ServiceSlot::Usage
                | ServiceSlot::Lifecycle
                | ServiceSlot::Effects
                | ServiceSlot::Sessions
                | ServiceSlot::Recovery
        ) {
            bind_service(&services, bound).unwrap();
        }
    }
    open_service_graph(&mut graph, &graph_support::deadline()).unwrap();
    let BoundService::Sessions(session) = bound_service(&services, ServiceSlot::Sessions).unwrap()
    else {
        panic!("missing session service")
    };
    std::mem::forget(graph);
    E2eRig {
        _shared_cleanup: shared.cleanup.clone(),
        _fixture_cleanup: fixture_cleanup,
        session,
        state,
        transport,
        agents,
        recovery,
    }
}

pub(crate) fn e2e_request(run: &str, write: bool) -> SessionHostRequest {
    SessionHostRequest {
        agent: "a1".into(),
        project: Some("p1".into()),
        write,
        actor: Some("human:test".into()),
        model: None,
        effort: None,
        poll_ms: None,
        max_hops: None,
        idle_exit_ms: None,
        instructions: None,
        no_instructions: false,
        once: true,
        fresh: false,
        context: None,
        ignore_quota: false,
        operation_budget_ms: Some(1_234),
        run_id: Some(run.into()),
        data_dir: None,
    }
}

pub(crate) fn e2e_resources() -> Arc<dyn Fn() -> String + Send + Sync> {
    Arc::new(|| "cpu 16 cores, load 1.2; ram 12034/32000 MB free; disk 210000 MB free".into())
}

pub(crate) struct E2eTokens;
impl wefton_feature_ports::usage_reading::TokenSource for E2eTokens {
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

fn stub_port(operation: &str) -> WeftonError {
    failure(ErrorCode::Unsupported, operation)
}

struct StubModels;
#[rustfmt::skip]
impl wefton_feature_ports::models::ModelService for StubModels {
    fn catalog(&self) -> Result<Vec<wefton_feature_ports::models::CatalogEntry>, WeftonError> { Ok(Vec::new()) }
    fn spawn_model_policy(&self) -> Result<wefton_feature_ports::models::SpawnModelPolicy, WeftonError> {
        Ok(wefton_feature_ports::models::SpawnModelPolicy { catalog: Vec::new(), assignments: BTreeMap::new() })
    }
    fn provider_identity(&self, _p: &str) -> Result<wefton_feature_ports::models::CatalogEntry, WeftonError> { Err(stub_port("stub models")) }
    fn route(&self, _m: &str) -> Result<wefton_feature_ports::models::RoutePolicy, WeftonError> { Err(stub_port("stub models")) }
    fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> { Err(stub_port("stub models")) }
    fn sync(&self, _r: &wefton_feature_ports::models::SyncRequest) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> { Err(stub_port("stub models")) }
    fn model_policy(&self, _p: Option<&str>) -> Result<JsonValue, WeftonError> { Err(stub_port("stub models")) }
}

struct StubPlugins;
#[rustfmt::skip]
impl wefton_feature_ports::plugins::PluginService for StubPlugins {
    fn manifest_inventory(&self) -> Result<Vec<wefton_feature_ports::plugins::ManifestEntry>, WeftonError> { Ok(Vec::new()) }
    fn approve(&self, _p: &str) -> Result<wefton_feature_ports::plugins::ManifestEntry, WeftonError> { Err(stub_port("stub plugins")) }
    fn probe(&self, _p: &str) -> Result<wefton_feature_ports::plugins::ProbeReport, WeftonError> { Err(stub_port("stub plugins")) }
}

struct BatchStore {
    rows: Arc<dispatch_fixture::FakeState>,
}
type Records = Vec<StoredRecord>;
impl StorePort for BatchStore {
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.rows.store().get(collection, id)
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Records, WeftonError> {
        self.rows.store().list(collection, predicate)
    }
    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.rows.store().insert(collection, record)
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if collection == "review_copy_bindings" {
            return self
                .rows
                .store()
                .update(collection, id, expected_version, &mut |row| {
                    Ok(Some(mutator(row)?.unwrap_or_else(|| row.clone())))
                });
        }
        self.rows
            .store()
            .update(collection, id, expected_version, mutator)
    }
    fn update_many(
        &self,
        collection: &str,
        patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Records>, WeftonError> {
        self.rows.store().update_many(collection, patches)
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.rows.store().delete(collection, id, expected_version)
    }
    fn prune(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.rows.store().prune(collection, predicate, dry_run)
    }
    fn archive_and_prune(
        &self,
        collection: &str,
        archive_collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        self.rows
            .store()
            .archive_and_prune(collection, archive_collection, predicate, summarize)
    }
    fn commit_batch(&self, changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        self.rows.store().commit_batch(changes)
    }
    fn commit_audited(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.rows.store().commit_audited(changes, obligations)
    }
    fn commit_audited_at_head(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        if let [AuditedChange::Replace { .. }] = changes {
            return self
                .rows
                .store()
                .commit_audited_at_head(changes, obligations);
        }
        validate_audited_batch(changes, obligations)?;
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    self.rows.store().insert(collection, record)?;
                }
                AuditedChange::Replace { collection, record } => {
                    self.rows.store().update(
                        collection,
                        &record.id,
                        Some(record.version),
                        &mut |row| {
                            row.fields = record.fields.clone();
                            Ok(Some(row.clone()))
                        },
                    )?;
                }
                AuditedChange::Delete {
                    collection,
                    id,
                    version,
                } => {
                    self.rows.store().delete(collection, id, Some(*version))?;
                }
                AuditedChange::Fence { .. } => {
                    return Err(failure(ErrorCode::Unsupported, "fence unsupported here"));
                }
            }
        }
        for obligation in obligations {
            self.rows.audit().append(&obligation.event, &mut |_| {})?;
        }
        Ok(DurableCommit { value: () })
    }
    fn acquire_file_lock(
        &self,
        lock_file: &std::path::Path,
        options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        self.rows.store().acquire_file_lock(lock_file, options)
    }
}

struct ReviewPorts {
    store: BatchStore,
    rows: Arc<dispatch_fixture::FakeState>,
    fs_state: Arc<review_copy_fakes::FakeState>,
}
impl StatePorts for ReviewPorts {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.rows.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.fs_state.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.rows.credentials()
    }
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(&self.store)
    }
}

fn remove_tree(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut stack = vec![path.to_path_buf()];
        while let Some(cur) = stack.pop() {
            let Ok(meta) = std::fs::symlink_metadata(&cur) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                let _ = std::fs::set_permissions(&cur, std::fs::Permissions::from_mode(0o755));
                if let Ok(rd) = std::fs::read_dir(&cur) {
                    for e in rd.flatten() {
                        stack.push(e.path());
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(path);
}

pub(crate) struct TempWork {
    _temp: tempfile::TempDir,
    pub(crate) data: std::path::PathBuf,
    pub(crate) work: std::path::PathBuf,
}
impl Drop for TempWork {
    fn drop(&mut self) {
        remove_tree(self._temp.path());
    }
}
pub(crate) fn temp_work() -> TempWork {
    let temp = tempfile::tempdir().expect("temp dir");
    let data = temp.path().join("data");
    let work = temp.path().join("worker");
    std::fs::create_dir_all(&work).expect("work dir");
    std::fs::write(work.join("a.txt"), "x").expect("work file");

    let branch = crate::harness::git_repo::worker_branch(dispatch_fixture::PROJECT, "worker-1");
    for args in [
        ["init", "-b", &branch].as_slice(),
        ["add", "a.txt"].as_slice(),
    ] {
        let status = wefton_testkit::git::command()
            .args(args)
            .current_dir(&work)
            .status()
            .expect("git command runs");
        assert!(status.success(), "git {args:?} in E2E temp worktree");
    }
    let commit = wefton_testkit::git::command()
        .args([
            "-c",
            "user.email=e2e@wefton.local",
            "-c",
            "user.name=e2e",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "e2e fixture",
        ])
        .current_dir(&work)
        .status()
        .expect("git commit runs");
    assert!(commit.success(), "git commit in E2E temp worktree");
    review_copy_fakes::pin_data_root(&data);
    TempWork {
        _temp: temp,
        data,
        work,
    }
}

fn agent_row(
    name: &str,
    role: &str,
    vendor: &str,
    worktree: Option<String>,
) -> BTreeMap<String, JsonValue> {
    // The vendor comes from (runtime, model): the row-less fixture
    // runtimes count by their model, which names the same vendor the
    // retired "vendor" field below used to claim. (The field stays so
    // historical rows keep their shape; nothing reads it.)
    let model = match vendor {
        "anthropic" => "claude-opus-4-6",
        _ => "gpt-5.6-terra",
    };
    let mut fields = BTreeMap::from([
        ("projectId".into(), s(dispatch_fixture::PROJECT)),
        ("role".into(), s(role)),
        ("status".into(), s("IDLE")),
        ("name".into(), s(name)),
        ("runtimePluginId".into(), s(&format!("{vendor}.cli"))),
        ("vendor".into(), s(vendor)),
        ("modelId".into(), s(model)),
    ]);
    if let Some(tree) = worktree {
        fields.insert("worktree".into(), s(&tree));
    }
    fields
}

pub(crate) fn e2e_dispatch_graph(
    actor: &str,
) -> (
    dispatch_fixture::Fx,
    String,
    wefton_feature_ports::compose::ServiceGraph,
    wefton_feature_ports::compose::ServiceHandles,
    TempWork,
) {
    use dispatch_fixture::{LEAD_ID, PROJECT, WORKER_ID, WORKER2_ID, fx_custom, must_create, req};
    use wefton_feature_ports::compose;
    let f = fx_custom(
        Some(LEAD_ID),
        &[LEAD_ID, WORKER_ID, WORKER2_ID, "d1", "r1", "r2", "r3"],
    );
    let mut request = req(actor);
    request.assignee_agent_id = Some("d1".into());
    let id = must_create(&f, &request).id;
    let temp = temp_work();
    f.state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [("repo".into(), s(&temp.work.to_string_lossy()))].into(),
            },
        )
        .unwrap();
    f.state
        .store()
        .insert(
            "leases",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [
                    ("holderId".into(), s(LEAD_ID)),
                    ("expiresAt".into(), s("2099-01-01T00:00:00Z")),
                ]
                .into(),
            },
        )
        .unwrap();
    for (agent, role, vendor, tree) in [
        ("d1", "dispatcher", "openai", None),
        (
            "worker-1",
            "worker",
            "openai",
            Some(temp.work.to_string_lossy().into_owned()),
        ),
        ("r1", "reviewer", "openai", None),
        ("r2", "reviewer", "anthropic", None),
        ("r3", "reviewer", "anthropic", None),
        ("lead-1", "leader", "openai", None),
    ] {
        let row = InsertRecord {
            id: agent.into(),
            fields: agent_row(agent, role, vendor, tree),
        };
        f.state.store().insert("agents", &row).unwrap();
    }
    let review_state = Arc::new(ReviewPorts {
        store: BatchStore {
            rows: f.state.clone(),
        },
        rows: f.state.clone(),
        fs_state: review_copy_fakes::make_state(),
    });
    let mut graph = compose::service_graph(1).unwrap();
    let h = compose::service_handles(&graph);
    let git = Arc::new(wefton_process::worktree_git::GitRunAdapter);
    let tasks = wefton_messages::task_lifecycle::task_lifecycle(
        review_state.clone(),
        f.agents.clone(),
        Arc::new(h.clone()),
        f.clock.clone(),
    )
    .with_git(git.clone());
    #[cfg(windows)]
    let tasks = tasks.with_native_report_git(Arc::new(windows_candidate_fixture::Collector));
    let sender = wefton_messages::msg_send::message_sender(
        review_state.clone(),
        f.agents.clone(),
        tasks.clone(),
        f.clock.clone(),
    );
    let query = wefton_messages::msg_query::message_query(
        f.state.clone(),
        f.agents.clone(),
        Arc::new(E2eTokens),
    );
    let waiter = wefton_messages::wait_events::event_waiter(
        f.state.clone(),
        f.agents.clone(),
        query.clone(),
        f.clock.clone(),
    );
    let journal =
        wefton_messages::tasks_messages::recovery_journal::recovery_journal(f.state.clone());
    let failures =
        wefton_messages::msg_failures::message_failures_store(f.state.clone(), f.clock.clone());
    let settlement = wefton_messages::tasks_messages::recovery_settlement::recovery_settlement(
        f.state.clone(),
        journal,
        failures,
    );
    let messages = Arc::new(wefton_messages::message_service::message_service_facade(
        sender,
        query,
        tasks,
        waiter,
        settlement,
        f.agents.clone(),
    ));
    // On Windows the installed review owner reads Git only through the sealed
    // candidate of the reviewed task; mirror that instead of the live checkout.
    #[cfg(windows)]
    let git: Arc<dyn wefton_execution_ports::process::GitRunPort> =
        Arc::new(windows_candidate_fixture::ReviewGit {
            state: review_state.clone(),
            project: PROJECT.to_string(),
            task: id.clone(),
        });
    let copies = wefton_review::review_copy::archive_copy::review_copies_with_git(
        review_state.clone(),
        PROJECT.to_string(),
        f.clock.clone(),
        git.clone(),
    );
    #[cfg(windows)]
    let copies = copies.with_windows_candidate_opener(windows_candidate_fixture::open_candidate);
    let copies = Arc::new(copies);
    let coordinator = Arc::new(wefton_review::review_assign::review_coordinator(
        review_state,
        f.agents.clone(),
        messages.clone(),
        copies,
        Arc::new(StubModels),
        Arc::new(StubPlugins),
        f.clock.clone(),
        git,
        std::sync::Arc::new(wefton_testkit::sign_in::NobodySignedOut),
    ));
    compose::bind_service(&h, BoundService::Agents(f.agents.clone())).unwrap();
    compose::bind_service(&h, BoundService::Messages(messages)).unwrap();
    compose::bind_service(&h, BoundService::Review(coordinator)).unwrap();
    for (slot, svc) in full_slot_fixture::services_of(&full_slot_fixture::new_mock()) {
        if slot != ServiceSlot::Agents
            && slot != ServiceSlot::Messages
            && slot != ServiceSlot::Review
        {
            compose::bind_service(&h, svc).unwrap();
        }
    }
    let hook: wefton_feature_ports::compose::ServiceOpenRecoveryAction = Arc::new(|_| Ok(()));
    compose::register_service_open_recovery(&h, &hook).unwrap();
    let deadline = wefton_contracts::platform_records::PlatformDeadline {
        operation_id: "test".into(),
        phase: "open".into(),
        remaining_ms: 1,
        absolute_not_after_utc: None,
        clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
    };
    compose::open_service_graph(&mut graph, &deadline).unwrap();
    (f, id, graph, h, temp)
}
