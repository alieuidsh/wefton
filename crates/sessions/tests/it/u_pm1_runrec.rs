#[path = "run_host_launch_support/mod.rs"]
mod run_host_launch_support;
use run_host_launch_support::{
    AllowAll, FixedClock, RecoveryBinding, bound_message_recovery,
    record_failing::{RecordFailingState, RecordFailingStore},
};
#[path = "run_host_launch_support/adapters.rs"]
mod adapters;
#[allow(dead_code, unused_imports)]
#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;
#[path = "run_host_launch_support/owners.rs"]
mod owners;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use wefton_contracts::turn_contract as tc;
use wefton_execution_ports::transport::{RuntimeOpenRequest, RuntimeWriteAccess, TransportPort};
use wefton_feature_ports::agents::{AgentLockHandle, AgentLockRequest, AgentService};
use wefton_feature_ports::compose::{
    BoundService, ServiceSlot, bind_service, bound_service, open_service_graph, service_graph,
    service_handles,
};
use wefton_feature_ports::messages::{MessageRecovery, ReplySettlement, SettlementResult};
use wefton_feature_ports::sessions::{SessionHostRequest, SessionService};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_sessions::session_command::host_run_record::COLLECTION as RECORDS;
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord};

fn failure(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("fixture: {reason}"),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

#[derive(Default)]
struct LockState {
    held: bool,
    acquired: usize,
    released: usize,
    lost: bool,
    requests: Vec<AgentLockRequest>,
}
type Locks = Arc<Mutex<LockState>>;

struct Handle(Locks);
impl AgentLockHandle for Handle {
    fn path(&self) -> std::path::PathBuf {
        "/fixture/locks/p1-a1".into()
    }
    fn token(&self) -> String {
        "fixture-token".into()
    }
    fn lost(&self) -> bool {
        self.0.lock().unwrap().lost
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

struct Agents {
    inner: owners::Owners,
    locks: Locks,
    status: Mutex<String>,
    retire_on_lock: AtomicBool,

    changed_after_lock: Mutex<Option<(String, Option<String>)>>,
}
macro_rules! unsupported_agent_ops {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => { $(fn $name(&self, $($arg:$ty),*) -> $ret { let _ = ($($arg,)*); Err(failure(ErrorCode::Unsupported, "unused agent operation")) })* };
}
use wefton_contracts::usage_records as ucr;
use wefton_feature_ports::{agents as ag, messages as me, sessions as se};
#[rustfmt::skip]
impl AgentService for Agents {
    unsupported_agent_ops! {
    fn roster(project_id: &str) -> Result<Vec<ag::AgentRosterEntry>, WeftonError>;
    fn current_leader(project_id: &str) -> Result<Option<String>, WeftonError>;
    fn admitted_work(project_id: &str) -> Result<Vec<ag::AdmittedWorkSummary>, WeftonError>;
    fn bindings(project_id: &str) -> Result<Vec<ucr::UsageBinding>, WeftonError>;
    fn capabilities(runtime_id: &str) -> Result<Vec<ucr::RuntimeCapabilityRecord>, WeftonError>;
    fn list_agent_rows(_project_id: &str, _status: Option<&str>, _role: Option<&str>, _all: bool) -> Result<Vec<JsonValue>, WeftonError>;
    fn spawn_agent(_request: &ag::SpawnRequest) -> Result<JsonValue, WeftonError>;
    fn retire_agent(_request: &ag::RetireRequest) -> Result<Vec<JsonValue>, WeftonError>;
    fn get_agent_refs(_agent_id: &str) -> Result<Vec<JsonValue>, WeftonError>;
    fn inspect_agent(_agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError>;
    fn leader_status(_project_id: &str) -> Result<JsonValue, WeftonError>;
    fn transfer_leadership(_project_id: &str, _actor: &str, _target_agent_id: &str, _expected_epoch: u64) -> Result<JsonValue, WeftonError>;
    fn insights_for(_project_id: &str, _actor: &str, _since: Option<&str>, _group_by: &[String], _min_sample: u64) -> Result<JsonValue, WeftonError>;
    fn say_agent(_request: &me::SayRequest) -> Result<JsonValue, WeftonError>;
    fn ask_agent(_request: &se::AskRequest) -> Result<JsonValue, WeftonError>;
    fn begin_ask(_request: &se::AskRequest) -> Result<JsonValue, WeftonError>;
    fn wait_run(_run_id: &str, _timeout: std::time::Duration) -> Result<JsonValue, WeftonError>;
    fn agent_runs(_agent: Option<&str>, _project_id: Option<&str>, _finalize: Option<&str>, _actor: Option<&str>, _force: bool, _reason: Option<&str>) -> Result<Vec<JsonValue>, WeftonError>;
    fn request_status(_project_id: &str, _request_message_id: &str) -> Result<JsonValue, WeftonError>;
    fn runner_status(_project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError>;
    fn active_worktree_count(project_id: &str) -> Result<usize, WeftonError>;
    }
    fn wait_agent_lock(&self, request: &AgentLockRequest, _wait: std::time::Duration) -> Result<Box<dyn AgentLockHandle>, WeftonError> {
        let mut state = self.locks.lock().unwrap();
        if state.held { return Err(failure(ErrorCode::Conflict, "agent_lock_held")); }
        state.held = true; state.acquired += 1; state.requests.push(request.clone());
        if self.retire_on_lock.load(Ordering::SeqCst) { *self.status.lock().unwrap() = "RETIRED".into(); }
        Ok(Box::new(Handle(self.locks.clone())))
    }
    fn get_agent(&self, id: &str) -> Result<JsonValue, WeftonError> {
        let JsonValue::Object(mut row) = self.inner.get_agent(id)? else { unreachable!() };
        row.insert("status".into(), JsonValue::String(self.status.lock().unwrap().clone()));
        row.insert("modelId".into(), JsonValue::String("m-a".into()));
        row.insert("effort".into(), JsonValue::String("medium".into()));
        let taken = self.locks.lock().unwrap().acquired > 0;
        let changed = self.changed_after_lock.lock().unwrap().clone();
        if let (true, Some((field, value))) = (taken, changed) {
            match value {
                Some(value) => { row.insert(field, JsonValue::String(value)); }
                None => { row.remove(&field); }
            }
        }
        Ok(JsonValue::Object(row))
    }
    fn resolve_agent_id(&self, name: &str, project: Option<&str>) -> Result<String, WeftonError> { self.inner.resolve_agent_id(name, project) }
}

#[derive(Default)]
struct Recovery {
    staged: Mutex<Vec<ReplySettlement>>,
    settled: Mutex<Vec<ReplySettlement>>,
    lose_on_stage: Mutex<Option<Locks>>,
}
impl MessageRecovery for Recovery {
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
        if let Some(locks) = self.lose_on_stage.lock().unwrap().as_ref() {
            locks.lock().unwrap().lost = true;
        }
        Ok(SettlementResult)
    }
    fn settle_reply(&self, reply: &ReplySettlement) -> Result<SettlementResult, WeftonError> {
        self.settled.lock().unwrap().push(reply.clone());
        Ok(SettlementResult)
    }
}

struct Transport {
    locks: Locks,
    opened: Mutex<Vec<RuntimeOpenRequest>>,
    sent: Mutex<Vec<tc::TurnRequest>>,
    lock_held_at_open: AtomicBool,
    lock_held_at_send: AtomicBool,
    lose_lock_in_turn: AtomicBool,
    interrupts: Mutex<Vec<tc::CancellationRequest>>,
    lose_lock_in_open: AtomicBool,
    lose_lock_before_registration: AtomicBool,
    interrupt_not_found: AtomicUsize,
    interrupt_attempts: AtomicUsize,
    end_after_interrupt_attempts: AtomicUsize,
    drained: Mutex<Vec<String>>,
    open_error: Mutex<Option<WeftonError>>,
}
const REPLY: &str = "fixture reply";
impl TransportPort for Transport {
    fn runtime_id(&self) -> Option<&str> {
        Some("openai.codex")
    }
    fn open_runtime(&self, request: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        self.lock_held_at_open
            .store(self.locks.lock().unwrap().held, Ordering::SeqCst);
        self.opened.lock().unwrap().push(request.clone());
        if let Some(error) = self.open_error.lock().unwrap().clone() {
            return Err(error);
        }
        if self.lose_lock_in_open.load(Ordering::SeqCst) {
            self.locks.lock().unwrap().lost = true;
        }
        Ok("fixture-runtime-session".into())
    }
    fn resume_runtime(
        &self,
        id: &str,
        request: &RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        self.opened.lock().unwrap().push(request.clone());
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
        self.lock_held_at_send
            .store(self.locks.lock().unwrap().held, Ordering::SeqCst);
        self.sent.lock().unwrap().push(request.clone());
        if self.lose_lock_before_registration.load(Ordering::SeqCst) {
            self.locks.lock().unwrap().lost = true;

            let start = std::time::Instant::now();
            loop {
                let interrupted = !self.interrupts.lock().unwrap().is_empty();
                let end_after = self.end_after_interrupt_attempts.load(Ordering::SeqCst);
                let finish_unregistered =
                    end_after > 0 && self.interrupt_attempts.load(Ordering::SeqCst) >= end_after;
                if interrupted || finish_unregistered {
                    break;
                }
                assert!(
                    start.elapsed() < std::time::Duration::from_secs(60),
                    "a lock lost before registration must still cancel the turn"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        on_accept("runtime-turn")?;
        if self.lose_lock_in_turn.load(Ordering::SeqCst) {
            self.locks.lock().unwrap().lost = true;
            let start = std::time::Instant::now();
            while self.interrupts.lock().unwrap().is_empty() {
                assert!(
                    start.elapsed() < std::time::Duration::from_secs(60),
                    "a lost lock must cancel the running turn"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            return Err(failure(ErrorCode::Unsupported, "turn cancelled"));
        }
        on_event(tc::TurnEvent {
            turn_id: request.turn_id.clone(),
            runtime_session_id: request.runtime_session_id.clone(),
            request_message_ids: vec![request.message_id.clone()],
            observed_at: std::time::UNIX_EPOCH,
            event: tc::TurnEventKind::Completed {
                reply: REPLY.into(),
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
            reply: Some(REPLY.into()),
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
        self.interrupt_attempts.fetch_add(1, Ordering::SeqCst);
        let pending = self.interrupt_not_found.load(Ordering::SeqCst);
        if pending > 0 {
            self.interrupt_not_found
                .store(pending - 1, Ordering::SeqCst);
            return Err(failure(ErrorCode::NotFound, "turn_not_registered"));
        }
        self.interrupts.lock().unwrap().push(request.clone());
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

struct Rig {
    _fixture: run_host_launch_support::fixture_data_dir::FixtureCleanup,
    session: Arc<dyn SessionService>,
    state: Arc<run_host_launch_support::State>,
    transport: Arc<Transport>,
    locks: Locks,
    agents: Arc<Agents>,
    recovery: Arc<Recovery>,
}

fn rig() -> Rig {
    build_rig(false)
}

fn build_rig(fail_records: bool) -> Rig {
    build_rig_with_binding(fail_records, RecoveryBinding::Fake)
}

fn build_rig_with_binding(fail_records: bool, binding: RecoveryBinding) -> Rig {
    let locks = Locks::default();
    let transport = Arc::new(Transport {
        locks: locks.clone(),
        opened: Mutex::default(),
        sent: Mutex::default(),
        lock_held_at_open: AtomicBool::new(false),
        lock_held_at_send: AtomicBool::new(false),
        lose_lock_in_turn: AtomicBool::new(false),
        interrupts: Mutex::default(),
        lose_lock_in_open: AtomicBool::new(false),
        lose_lock_before_registration: AtomicBool::new(false),
        interrupt_not_found: AtomicUsize::new(0),
        interrupt_attempts: AtomicUsize::new(0),
        end_after_interrupt_attempts: AtomicUsize::new(0),
        drained: Mutex::default(),
        open_error: Mutex::default(),
    });
    let clock = Arc::new(FixedClock::default());
    let (mut state_inputs, execution, state, _fs, fixture_cleanup) =
        adapters::inputs(clock.clone(), transport.clone());
    if fail_records {
        state_inputs.state = Arc::new(RecordFailingState {
            inner: state.clone(),
            project: RecordFailingStore(state.clone()),
        });
    }
    state
        .project
        .insert(
            "messages",
            &InsertRecord {
                id: "m1".into(),
                fields: [
                    ("project_id".into(), JsonValue::String("p1".into())),
                    (
                        "body".into(),
                        JsonValue::Object(
                            [("text".into(), JsonValue::String("assembled prompt".into()))].into(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    let mut graph = service_graph(1).unwrap();
    let services = Arc::new(service_handles(&graph));
    let limits = Arc::new(Mutex::new(JsonValue::Object(Default::default())));
    let owner = Arc::new(owners::Owners {
        runtime: "openai.codex".into(),
        limits: limits.clone(),
        routed: None,
        worktree: Mutex::new("/fixture/work".into()),
        repo: Mutex::new(Some("/repo".into())),
        sent: Mutex::default(),
    });
    let agents = Arc::new(Agents {
        inner: owners::Owners {
            runtime: "openai.codex".into(),
            limits,
            routed: None,
            worktree: Mutex::new("/fixture/work".into()),
            repo: Mutex::new(Some("/repo".into())),
            sent: Mutex::default(),
        },
        locks: locks.clone(),
        status: Mutex::new("IDLE".into()),
        retire_on_lock: AtomicBool::new(false),
        changed_after_lock: Mutex::new(None),
    });
    let recovery = Arc::new(Recovery::default());

    let (message_recovery, _production_recovery) = bound_message_recovery(
        binding,
        recovery.clone(),
        state_inputs.state.clone(),
        clock.clone(),
    );
    for service in [
        BoundService::MessageRecovery(message_recovery),
        BoundService::Agents(agents.clone()),
        BoundService::Projects(owner.clone()),
        BoundService::Messages(owner.clone()),
        BoundService::Plugins(owner),
        BoundService::Usage(Arc::new(run_host_launch_support::Usage)),
        BoundService::Lifecycle(Arc::new(run_host_launch_support::Lifecycle)),
        BoundService::LifecycleClocks(clock),
        BoundService::Effects(Arc::new(AllowAll)),
        BoundService::Models(Arc::new(TestModels)),
    ] {
        bind_service(&services, service).unwrap();
    }
    wefton_sessions::session_command::construct(&state_inputs, &execution, &services).unwrap();
    let unused = graph_support::owner();
    for (slot, bound) in graph_support::bindings(&unused) {
        if !matches!(
            slot,
            ServiceSlot::Models
                | ServiceSlot::Agents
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
    Rig {
        _fixture: fixture_cleanup,
        session,
        state,
        transport,
        locks,
        agents,
        recovery,
    }
}

fn step_request(actor: &str) -> SessionHostRequest {
    SessionHostRequest {
        agent: "a1".into(),
        project: Some("p1".into()),
        write: true,
        actor: Some(actor.into()),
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
        run_id: Some("run1".into()),
        data_dir: None,
    }
}

fn reason(error: &WeftonError) -> Option<&str> {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => Some(reason),
        _ => None,
    }
}

fn nothing_launched(rig: &Rig) {
    assert!(rig.transport.opened.lock().unwrap().is_empty());
    assert!(rig.transport.sent.lock().unwrap().is_empty());
    assert!(rig.recovery.settled.lock().unwrap().is_empty());
    for collection in ["runtime-session-bindings", "turn-dispatch-evidence"] {
        assert!(
            rig.state
                .project
                .list(collection, &|_| true)
                .unwrap()
                .is_empty(),
            "{collection} must be empty"
        );
    }
}

#[test]
fn r8_run_host_once_completes_turn() {
    let rig = rig();
    assert_eq!(*rig.agents.status.lock().unwrap(), "IDLE");
    let outcome = rig.session.run_host(&step_request("human:test"));
    assert!(outcome.is_ok(), "run_host refused: {outcome:?}");

    let opened = rig.transport.opened.lock().unwrap();
    assert_eq!(opened.len(), 1, "exactly one runtime launch");
    assert_eq!(opened[0].cwd, std::path::PathBuf::from("/fixture/work"));
    assert_eq!(opened[0].write_access, RuntimeWriteAccess::Write);
    assert_eq!(opened[0].cancellation_ref, "session.run/run1");
    assert_eq!(opened[0].scope.agent_id, "a1");
    drop(opened);

    let bindings = rig
        .state
        .project
        .list("runtime-session-bindings", &|_| true)
        .unwrap();
    assert_eq!(bindings.len(), 1);
    assert_eq!(
        bindings[0].fields.get("runtime_session_id"),
        Some(&JsonValue::String("fixture-runtime-session".into()))
    );
    let (saved, _) = wefton_sessions::continuity::get(&rig.state.project, "a1")
        .unwrap()
        .unwrap();
    assert_eq!(saved.runtime_session_id, "fixture-runtime-session");

    let sent = rig.transport.sent.lock().unwrap();
    assert_eq!(sent.len(), 1, "exactly one turn");
    assert_eq!(sent[0].message_id, "m1");
    assert_eq!(sent[0].runtime_session_id, "fixture-runtime-session");
    drop(sent);
    let evidence = rig
        .state
        .project
        .list("turn-dispatch-evidence", &|_| true)
        .unwrap();
    assert_eq!(evidence.len(), 1);
    assert_eq!(
        evidence[0].fields.get("state"),
        Some(&JsonValue::String("dispatched".into()))
    );
    assert_eq!(
        evidence[0].fields.get("runtime_turn_ref"),
        Some(&JsonValue::String("runtime-turn".into()))
    );

    let staged = rig.recovery.staged.lock().unwrap();
    let settled = rig.recovery.settled.lock().unwrap();
    assert_eq!((staged.len(), settled.len()), (1, 1));
    assert_eq!(settled[0].message_id, "m1");
    assert_eq!(settled[0].reply, REPLY);
    assert_eq!(settled[0].addressed_message_ids, ["m1"]);
    assert_eq!(settled[0].agent_id, "a1");
    assert_eq!(settled[0].runtime_session_id, "fixture-runtime-session");
    drop((staged, settled));

    assert!(rig.transport.lock_held_at_open.load(Ordering::SeqCst));
    assert!(rig.transport.lock_held_at_send.load(Ordering::SeqCst));
    let locks = rig.locks.lock().unwrap();
    assert_eq!((locks.acquired, locks.released, locks.held), (1, 1, false));
    assert_eq!(locks.requests[0].project_id, "p1");
    assert_eq!(locks.requests[0].agent_id, "a1");
    assert_eq!(
        locks.requests[0].pid, 4242,
        "the runner host supplies the pid"
    );
    drop(locks);

    assert_eq!(*rig.agents.status.lock().unwrap(), "IDLE");
}

#[test]
fn production_recovery_settles_reply_through_run_host() {
    let rig = build_rig_with_binding(false, RecoveryBinding::Production);
    let outcome = rig.session.run_host(&step_request("human:test"));
    assert!(outcome.is_ok(), "run_host refused: {outcome:?}");
    let staged = rig
        .state
        .project
        .list("reply-settlements", &|_| true)
        .unwrap();
    assert_eq!(
        staged.len(),
        1,
        "production stage_reply persists one staged reply"
    );
    assert_eq!(
        staged[0].fields.get("settled"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(
        staged[0].fields.get("reply"),
        Some(&JsonValue::String(REPLY.into()))
    );
    let settled = rig
        .state
        .project
        .list("settled-replies", &|_| true)
        .unwrap();
    assert_eq!(
        settled.len(),
        1,
        "production settle_reply persists one settled reply"
    );
    assert_eq!(
        settled[0].fields.get("reply"),
        Some(&JsonValue::String(REPLY.into()))
    );
}

#[test]
fn r8_run_host_lock_held_no_launch() {
    let rig = rig();
    rig.locks.lock().unwrap().held = true;
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .expect_err("a held lifecycle lock must refuse");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(reason(&error), Some("agent_busy"));
    nothing_launched(&rig);
    let locks = rig.locks.lock().unwrap();
    assert_eq!((locks.acquired, locks.released, locks.held), (0, 0, true));
    drop(locks);
    rig.locks.lock().unwrap().held = false;
    assert!(rig.session.run_host(&step_request("human:test")).is_ok());
    assert_eq!(rig.recovery.settled.lock().unwrap().len(), 1);
}

#[test]
fn r8_run_host_non_human_actor_refused() {
    let rig = rig();
    for actor in ["robot:cron", "service", "human:"] {
        let error = rig
            .session
            .run_host(&step_request(actor))
            .expect_err("a non-human actor without an agent identity must refuse");
        assert_eq!(error.code, ErrorCode::InvalidInput, "actor {actor}");
        nothing_launched(&rig);
        assert_eq!(rig.locks.lock().unwrap().acquired, 0, "actor {actor}");
    }
    let error = rig
        .session
        .run_host(&step_request("agent:ghost"))
        .expect_err("an unknown agent identity must refuse");
    assert_eq!(error.code, ErrorCode::Forbidden);
    nothing_launched(&rig);
    assert_eq!(rig.locks.lock().unwrap().acquired, 0);
    *rig.agents.status.lock().unwrap() = "RETIRED".into();
    let error = rig
        .session
        .run_host(&step_request("agent:a1"))
        .expect_err("a retired agent must not start a session");
    assert_eq!(error.code, ErrorCode::Forbidden);
    nothing_launched(&rig);
    assert_eq!(rig.locks.lock().unwrap().acquired, 0);
}

#[test]
fn r8_run_host_target_retired_after_resolve_no_launch() {
    let rig = rig();
    rig.agents.retire_on_lock.store(true, Ordering::SeqCst);
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .expect_err("a target retired between resolve and lock must refuse");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(reason(&error), Some("agent_retired"));
    nothing_launched(&rig);
    let locks = rig.locks.lock().unwrap();
    assert_eq!((locks.acquired, locks.released, locks.held), (1, 1, false));
}

#[test]
fn r8_run_host_target_busy_after_resolve_no_launch() {
    let rig = rig();
    use wefton_state_ports::store::{InsertRecord, StatePorts};
    rig.state
        .project_store("p1")
        .unwrap()
        .insert(
            "runs",
            &InsertRecord {
                id: "other-run".into(),
                fields: [
                    ("projectId", "p1"),
                    ("agentId", "a1"),
                    ("status", "running"),
                ]
                .into_iter()
                .map(|(key, value)| (key.into(), JsonValue::String(value.into())))
                .collect(),
            },
        )
        .unwrap();
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .expect_err("a busy target must refuse under the lock");
    assert_eq!(reason(&error), Some("agent_busy"));
    nothing_launched(&rig);
    assert_eq!(rig.locks.lock().unwrap().released, 1);
}

#[test]
fn r8_run_host_lock_lost_mid_turn_cancels_and_fences() {
    let rig = rig();
    rig.transport
        .lose_lock_in_turn
        .store(true, Ordering::SeqCst);
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .expect_err("a lock lost mid-turn must fail the run");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(reason(&error), Some("agent_lock_lost"));
    let interrupts = rig.transport.interrupts.lock().unwrap();
    assert_eq!(interrupts.len(), 1);
    assert_eq!(interrupts[0].reason.reason, "agent_lock_lost");
    drop(interrupts);
    assert!(rig.recovery.staged.lock().unwrap().is_empty());
    assert!(rig.recovery.settled.lock().unwrap().is_empty());
    let locks = rig.locks.lock().unwrap();
    assert_eq!((locks.acquired, locks.released), (1, 1));
}

fn assert_lock_lost(error: &WeftonError) {
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(reason(error), Some("agent_lock_lost"));
}

#[test]
fn r8_run_host_retarget_after_resolve_with_idle_status_no_launch() {
    let rig = rig();
    *rig.agents.changed_after_lock.lock().unwrap() =
        Some(("runtimePluginId".into(), Some("openai.other".into())));
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .expect_err("a re-pointed target must refuse under the lock");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(reason(&error), Some("agent_target_changed"));
    nothing_launched(&rig);
    let locks = rig.locks.lock().unwrap();
    assert_eq!((locks.acquired, locks.released, locks.held), (1, 1, false));
}

#[test]
fn r8_run_host_missing_or_unknown_status_under_lock_no_launch() {
    for value in [None, Some("STARTING"), Some("")] {
        let rig = rig();
        *rig.agents.changed_after_lock.lock().unwrap() =
            Some(("status".into(), value.map(String::from)));
        let error = rig
            .session
            .run_host(&step_request("human:test"))
            .expect_err("an invalid status must fail closed");
        assert_eq!(error.code, ErrorCode::IntegrityFailure, "{value:?}");
        assert_eq!(reason(&error), Some("agent_status_invalid"), "{value:?}");
        nothing_launched(&rig);
        assert_eq!(rig.locks.lock().unwrap().released, 1, "{value:?}");
    }
}

#[test]
fn r8_run_host_lock_lost_as_open_returns_commits_nothing() {
    let rig = rig();
    rig.transport
        .lose_lock_in_open
        .store(true, Ordering::SeqCst);
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .expect_err("a lock lost as the open returns must fail the run");
    assert_lock_lost(&error);
    assert_eq!(rig.transport.opened.lock().unwrap().len(), 1);
    assert_eq!(
        *rig.transport.drained.lock().unwrap(),
        ["fixture-runtime-session"]
    );
    assert!(rig.transport.sent.lock().unwrap().is_empty());
    assert!(
        wefton_sessions::continuity::get(&rig.state.project, "a1")
            .unwrap()
            .is_none(),
        "no continuity may commit under a lost lock"
    );
    assert!(
        rig.state
            .project
            .list("runtime-session-bindings", &|_| true)
            .unwrap()
            .is_empty()
    );
    assert!(rig.recovery.staged.lock().unwrap().is_empty());
    assert!(rig.recovery.settled.lock().unwrap().is_empty());
    let locks = rig.locks.lock().unwrap();
    assert_eq!((locks.acquired, locks.released), (1, 1));
}

#[test]
fn r8_run_host_lock_lost_while_staging_reply_does_not_settle() {
    let rig = rig();
    *rig.recovery.lose_on_stage.lock().unwrap() = Some(rig.locks.clone());
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .expect_err("a lock lost while staging must fail the run");
    assert_lock_lost(&error);
    assert_eq!(rig.recovery.staged.lock().unwrap().len(), 1);
    assert!(
        rig.recovery.settled.lock().unwrap().is_empty(),
        "the request must not settle after the loss"
    );
    let locks = rig.locks.lock().unwrap();
    assert_eq!((locks.acquired, locks.released), (1, 1));
}

fn assert_lock_lost_cancel_after_not_found_retries(not_found: usize) {
    wefton_sessions::session_command::set_lock_lost_retry_interval_for_test(
        std::time::Duration::ZERO,
    );
    let rig = rig();
    rig.transport
        .lose_lock_before_registration
        .store(true, Ordering::SeqCst);
    rig.transport
        .interrupt_not_found
        .store(not_found, Ordering::SeqCst);
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .expect_err("a lock lost before registration must fail the run");
    assert_lock_lost(&error);
    let interrupts = rig.transport.interrupts.lock().unwrap();
    assert_eq!(
        interrupts.len(),
        1,
        "the cancel landed once the turn registered"
    );
    assert_eq!(interrupts[0].reason.reason, "agent_lock_lost");
    drop(interrupts);
    assert_eq!(
        rig.transport.interrupt_attempts.load(Ordering::SeqCst),
        not_found + 1
    );
    assert!(rig.recovery.staged.lock().unwrap().is_empty());
    assert!(rig.recovery.settled.lock().unwrap().is_empty());
    let locks = rig.locks.lock().unwrap();
    assert_eq!((locks.acquired, locks.released), (1, 1));
}

#[test]
fn r8_run_host_lock_lost_before_turn_registers_does_not_settle() {
    assert_lock_lost_cancel_after_not_found_retries(3);
}

#[test]
fn r8_run_host_lock_lost_cancel_retries_past_old_cap() {
    assert_lock_lost_cancel_after_not_found_retries(2_001);
}

#[test]
fn r8_run_host_lock_lost_cancel_retries_stop_when_turn_is_over() {
    let rig = rig();
    rig.transport
        .lose_lock_before_registration
        .store(true, Ordering::SeqCst);
    rig.transport
        .interrupt_not_found
        .store(usize::MAX, Ordering::SeqCst);
    rig.transport
        .end_after_interrupt_attempts
        .store(3, Ordering::SeqCst);

    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .expect_err("the unregistered turn must still observe the lock loss");
    assert_lock_lost(&error);
    assert!(
        rig.transport.interrupt_attempts.load(Ordering::SeqCst) >= 3,
        "the cancel must retry before the turn ends"
    );

    std::thread::sleep(std::time::Duration::from_millis(30));
    let stopped_at = rig.transport.interrupt_attempts.load(Ordering::SeqCst);
    std::thread::sleep(std::time::Duration::from_millis(30));
    assert_eq!(
        rig.transport.interrupt_attempts.load(Ordering::SeqCst),
        stopped_at,
        "the retry thread must stop after turn_over()"
    );
}

fn run_rows(rig: &Rig) -> std::collections::BTreeMap<String, StoredRecord> {
    let rows = rig.state.project.list(RECORDS, &|_| true).unwrap();
    let mut by_kind = std::collections::BTreeMap::new();
    for row in rows {
        let Some(JsonValue::String(kind)) = row.fields.get("kind").cloned() else {
            panic!("a run record row without a kind: {row:?}")
        };
        assert!(
            by_kind.insert(kind.clone(), row).is_none(),
            "two {kind} rows for one attempt"
        );
    }
    by_kind
}

fn text_field<'a>(row: &'a StoredRecord, name: &str) -> &'a str {
    match row.fields.get(name) {
        Some(JsonValue::String(value)) => value,
        other => panic!("field {name} is not a string: {other:?}"),
    }
}

fn event_count(row: &StoredRecord, name: &str) -> u64 {
    let Some(JsonValue::Object(events)) = row.fields.get("events") else {
        panic!("no events object: {row:?}")
    };
    match events.get(name) {
        Some(JsonValue::Number(JsonNumber::Unsigned(count))) => *count,
        other => panic!("event count {name} is not unsigned: {other:?}"),
    }
}

#[test]
fn r8_run_record_once_run_writes_rows() {
    let rig = rig();
    assert!(rig.session.run_host(&step_request("human:test")).is_ok());
    let rows = run_rows(&rig);
    assert_eq!(rows.len(), 4, "one row per kind: {rows:?}");
    let isolation = &rows["isolation"];
    assert_eq!(text_field(isolation, "result"), "absent");
    assert_eq!(text_field(isolation, "reason"), "no_retained_binding");
    assert_eq!(text_field(isolation, "projectId"), "p1");
    assert_eq!(text_field(isolation, "agentId"), "a1");
    assert_eq!(text_field(isolation, "runId"), "run1");
    assert_eq!(text_field(&rows["owned-process-tree"], "result"), "absent");
    let rpc = &rows["native-rpc"];
    assert_eq!(text_field(rpc, "result"), "completed");
    let turn_id = rig.transport.sent.lock().unwrap()[0].turn_id.clone();
    assert_eq!(text_field(rpc, "turnId"), turn_id);
    assert!(event_count(rpc, "text") + event_count(rpc, "terminal") > 0);
    assert_eq!(
        text_field(rpc, "runtimeSessionId"),
        "fixture-runtime-session"
    );
    let cleanup = &rows["cleanup"];
    assert_eq!(text_field(cleanup, "result"), "not_closed");
    assert_eq!(text_field(cleanup, "reason"), "no_owned_tree");
    assert!(!format!("{rows:?}").contains(REPLY));
    assert!(rig.transport.drained.lock().unwrap().is_empty());
}

#[test]
fn r8_run_record_refused_open_writes_refused_rows() {
    let rig = rig();
    *rig.transport.open_error.lock().unwrap() =
        Some(failure(ErrorCode::Conflict, "retained_binding_required"));
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .expect_err("a refused open must fail the run");
    assert_eq!(reason(&error), Some("retained_binding_required"));
    assert!(rig.transport.sent.lock().unwrap().is_empty());
    let rows = run_rows(&rig);
    for kind in ["isolation", "owned-process-tree"] {
        assert_eq!(text_field(&rows[kind], "result"), "refused", "{kind}");
        assert_eq!(
            text_field(&rows[kind], "reason"),
            "retained_binding_required",
            "{kind}"
        );
    }
    assert!(
        !rows.contains_key("native-rpc"),
        "no turn was sent: {rows:?}"
    );
}

#[test]
fn r8_run_record_lock_lost_mid_turn_still_records() {
    let rig = rig();
    rig.transport
        .lose_lock_in_turn
        .store(true, Ordering::SeqCst);
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .expect_err("a lock lost mid-turn must fail the run");
    assert_lock_lost(&error);
    let rows = run_rows(&rig);
    let rpc = rows
        .get("native-rpc")
        .expect("a lost lock still leaves the rpc row");
    assert_ne!(text_field(rpc, "result"), "completed");
    assert!(rows.contains_key("cleanup"));
}

#[test]
fn r8_run_record_write_failure_prevents_reply_settlement() {
    let baseline = rig();
    let expected = baseline.session.run_host(&step_request("human:test"));
    assert!(expected.is_ok(), "baseline refused: {expected:?}");
    assert_eq!(run_rows(&baseline).len(), 4);

    let rig = build_rig(true);
    let outcome = rig.session.run_host(&step_request("human:test"));
    assert_eq!(
        reason(&outcome.unwrap_err()),
        Some("turn_answer_checkpoint_failed")
    );
    assert!(rig.recovery.settled.lock().unwrap().is_empty());
    assert!(run_rows(&rig).is_empty(), "no row can exist");
}

struct TestModels;
impl wefton_feature_ports::models::ModelService for TestModels {
    fn catalog(&self) -> Result<Vec<wefton_feature_ports::models::CatalogEntry>, WeftonError> {
        Ok(["m-a", "m-b"]
            .into_iter()
            .map(|id| wefton_feature_ports::models::CatalogEntry {
                id: id.into(),
                runtime: "openai.codex".into(),
                efforts: vec!["medium".into(), "low".into()],
                cost_tier: wefton_feature_ports::models::CostTier::Unknown,
            })
            .collect())
    }
    fn provider_identity(
        &self,
        _: &str,
    ) -> Result<wefton_feature_ports::models::CatalogEntry, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused"))
    }
    fn route(&self, _: &str) -> Result<wefton_feature_ports::models::RoutePolicy, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused"))
    }
    fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused"))
    }
    fn sync(
        &self,
        _: &wefton_feature_ports::models::SyncRequest,
    ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused"))
    }
    fn model_policy(&self, _: Option<&str>) -> Result<JsonValue, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused"))
    }
}

#[test]
fn runrec_resolved_settings_reach_run_and_host_rows() {
    for (model, effort, override_settings) in [("m-a", "medium", false), ("m-b", "low", true)] {
        let rig = rig();
        rig.state
            .project
            .insert(
                "runs",
                &InsertRecord {
                    id: "queued".into(),
                    fields: [
                        ("runId", "run1"),
                        ("projectId", "p1"),
                        ("agentId", "a1"),
                        ("status", "queued"),
                        ("requestMessageId", "m1"),
                    ]
                    .into_iter()
                    .map(|(k, v)| (k.into(), JsonValue::String(v.into())))
                    .collect(),
                },
            )
            .unwrap();
        let mut request = step_request("human:test");
        if override_settings {
            request.model = Some(model.into());
            request.effort = Some(effort.into());
        }
        rig.session.run_host(&request).unwrap();
        let run = rig.state.project.get("runs", "queued").unwrap().unwrap();
        let records = run_rows(&rig);
        for row in [&run, &records["isolation"], &records["native-rpc"]] {
            assert_eq!(text_field(row, "model"), model);
            assert_eq!(text_field(row, "effort"), effort);
        }
        let opened = rig.transport.opened.lock().unwrap();
        assert_eq!(opened[0].model.as_deref(), Some(model));
        assert_eq!(opened[0].effort.as_deref(), Some(effort));
    }
}
