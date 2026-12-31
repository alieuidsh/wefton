use super::lock_loss_support::{
    AllowAll, FixedClock, InputFake, Lifecycle, Owners, State, Usage, inputs,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use wefton_contracts::turn_contract as tc;
use wefton_execution_ports::transport::{RuntimeOpenRequest, TransportPort};
use wefton_feature_ports::agents::{AgentLockHandle, AgentLockRequest, AgentService};
use wefton_feature_ports::compose::{
    BoundService, ServiceSlot, bind_service, bound_service, open_service_graph, service_graph,
    service_handles,
};
use wefton_feature_ports::messages::{MessageRecovery, ReplySettlement, SettlementResult};
use wefton_feature_ports::sessions::{SessionHostRequest, SessionService};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::StorePort;

#[allow(dead_code, unused_imports)]
#[path = "../../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;

fn failure(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("fixture: {reason}"),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

#[derive(Default)]
pub struct RetrySync {
    seen: Mutex<u8>,
    signal: Condvar,
}

impl RetrySync {
    pub fn set(&self, phase: u8) {
        *self.seen.lock().unwrap() |= 1 << phase;
        self.signal.notify_all();
    }

    pub fn wait_for(&self, phase: u8, what: &str) {
        let mask = 1 << phase;
        let (guard, outcome) = self
            .signal
            .wait_timeout_while(
                self.seen.lock().unwrap(),
                std::time::Duration::from_secs(10),
                |seen| *seen & mask == 0,
            )
            .unwrap();
        assert!(
            *guard & mask != 0 && !outcome.timed_out(),
            "the retry thread must signal {what} within the bound"
        );
    }
}

#[derive(Default)]
pub struct LockState {
    pub held: bool,
    pub acquired: usize,
    pub released: usize,
    pub lost: bool,
    pub requests: Vec<AgentLockRequest>,
}
pub type Locks = Arc<Mutex<LockState>>;

pub struct Handle(Locks);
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

pub struct Agents {
    inner: Owners,
    locks: Locks,
    status: Mutex<String>,
    pub role: Mutex<String>,
    seats: Mutex<Vec<JsonValue>>,
    bindings: Mutex<Vec<wefton_contracts::usage_records::UsageBinding>>,
    leader: Mutex<Option<String>>,
    worktree: Mutex<Option<String>>,
    retire_on_lock: AtomicBool,

    changed_after_lock: Mutex<Option<(String, Option<String>)>>,
}
macro_rules! unsupported_agent_ops {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => { $(fn $name(&self, $($arg:$ty),*) -> $ret { let _ = ($($arg,)*); Err(failure(ErrorCode::Unsupported, "unused agent operation")) })* };
}
use wefton_feature_ports::{agents as ag, messages as me, sessions as se};
#[rustfmt::skip]
impl AgentService for Agents {
    unsupported_agent_ops! {
    fn roster(project_id: &str) -> Result<Vec<ag::AgentRosterEntry>, WeftonError>;
    fn admitted_work(project_id: &str) -> Result<Vec<ag::AdmittedWorkSummary>, WeftonError>;
    fn capabilities(runtime_id: &str) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError>;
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
    fn list_agent_rows(&self, _: &str, _: Option<&str>, _: Option<&str>, _: bool) -> Result<Vec<JsonValue>, WeftonError> { Ok(self.seats.lock().unwrap().clone()) }
    fn bindings(&self, _: &str) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError> { Ok(self.bindings.lock().unwrap().clone()) }
    fn current_leader(&self, _: &str) -> Result<Option<String>, WeftonError> { Ok(self.leader.lock().unwrap().clone()) }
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
        row.insert("role".into(), JsonValue::String(self.role.lock().unwrap().clone()));
        row.insert("name".into(), JsonValue::String("fixture-name".into()));
        if let Some(worktree) = self.worktree.lock().unwrap().clone() {
            row.insert("worktree".into(), JsonValue::String(worktree));
        }
        if id == "engineer1" { row.insert("modelId".into(), JsonValue::String("model1".into())); }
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
pub struct Recovery {
    pub staged: Mutex<Vec<ReplySettlement>>,
    pub settled: Mutex<Vec<ReplySettlement>>,
    pub lose_on_stage: Mutex<Option<Locks>>,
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

pub struct Transport {
    locks: Locks,
    opened: Mutex<Vec<RuntimeOpenRequest>>,
    sent: Mutex<Vec<tc::TurnRequest>>,
    lock_held_at_open: AtomicBool,
    lock_held_at_send: AtomicBool,
    lose_lock_in_turn: AtomicBool,
    interrupts: Mutex<Vec<tc::CancellationRequest>>,
    lose_lock_in_open: AtomicBool,
    pub lose_lock_before_registration: AtomicBool,
    pub interrupt_not_found: AtomicUsize,
    pub interrupt_attempts: AtomicUsize,
    pub retry_sync: RetrySync,
    pub end_after_interrupt_attempts: AtomicUsize,
    drained: Mutex<Vec<String>>,
    open_error: Mutex<Option<WeftonError>>,
    fail_before_accept: AtomicBool,
    open_count: AtomicUsize,
    fail_process: AtomicBool,
    fail_rate: AtomicBool,
    rate_text: Mutex<String>,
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
        let count = self.open_count.fetch_add(1, Ordering::SeqCst);
        Ok(if count == 0 {
            "fixture-runtime-session".into()
        } else {
            format!("fixture-runtime-session-{count}")
        })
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
        if self.fail_before_accept.swap(false, Ordering::SeqCst) {
            return Err(failure(ErrorCode::Unsupported, "before acceptance"));
        }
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
            return Err(failure(
                ErrorCode::Unsupported,
                if self.fail_rate.load(Ordering::SeqCst) {
                    "HTTP 429"
                } else {
                    "turn cancelled"
                },
            ));
        }
        if self.fail_process.load(Ordering::SeqCst) || self.fail_rate.load(Ordering::SeqCst) {
            on_event(tc::TurnEvent {
                turn_id: request.turn_id.clone(),
                runtime_session_id: request.runtime_session_id.clone(),
                request_message_ids: vec![request.message_id.clone()],
                observed_at: std::time::UNIX_EPOCH,
                event: tc::TurnEventKind::Progress {
                    detail: JsonValue::Object(
                        [
                            (
                                "kind".into(),
                                JsonValue::String("native_rpc_terminal".into()),
                            ),
                            ("method".into(), JsonValue::String("turn/completed".into())),
                            (
                                "error_message".into(),
                                JsonValue::String(if self.fail_rate.load(Ordering::SeqCst) {
                                    self.rate_text.lock().unwrap().clone()
                                } else {
                                    "usage limit reached HTTP 429 Retry-After: 30".into()
                                }),
                            ),
                        ]
                        .into(),
                    ),
                },
            });
            return Ok(tc::TurnResult {
                failure_class: None,
                failure_detail: None,
                failure_retry_after_ms: None,
                quota_windows: Vec::new(),
                refusals: Vec::new(),
                ok: false,
                status: tc::TurnStatus::Failed,
                reply: None,
                reason: Some("failed".into()),
                turn_id: request.turn_id.clone(),
                runtime_session_id: request.runtime_session_id.clone(),
                request_message_ids: vec![request.message_id.clone()],
                addressed_message_ids: vec![],
                duration_ms: 1,
                exit_code: Some(1),
                os_error_code: None,
                cleanup: tc::CleanupStatus::VerifiedStopped,
                usage: None,
            });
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
    fn lock_loss_retry_observed_turn_over(&self) {
        self.retry_sync.set(1);
    }
    fn lock_loss_retry_thread_exited(&self) {
        self.retry_sync.set(2);
    }
}

pub struct Rig {
    pub session: Arc<dyn SessionService>,
    pub state: Arc<State>,
    pub transport: Arc<Transport>,
    pub locks: Locks,
    pub agents: Arc<Agents>,
    pub owner: Arc<Owners>,
    pub recovery: Arc<Recovery>,
    pub limits: Arc<Mutex<JsonValue>>,
    pub routed: Arc<AtomicBool>,
    pub clock: Arc<FixedClock>,
    pub fs: Arc<InputFake>,
    _data: tempfile::TempDir,
}

pub fn rig() -> Rig {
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
        retry_sync: RetrySync::default(),
        end_after_interrupt_attempts: AtomicUsize::new(0),
        drained: Mutex::default(),
        open_error: Mutex::default(),
        fail_before_accept: AtomicBool::new(false),
        open_count: AtomicUsize::new(0),
        fail_process: AtomicBool::new(false),
        fail_rate: AtomicBool::new(false),
        rate_text: Mutex::new("HTTP 429 Retry-After: 30".into()),
    });
    let clock = Arc::new(FixedClock::default());
    let (state_inputs, execution, state, fs, data) = inputs(clock.clone(), transport.clone());
    state
        .project
        .insert(
            "messages",
            &wefton_state_ports::store::InsertRecord {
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
    let routed = Arc::new(AtomicBool::new(false));
    let owner = Arc::new(Owners {
        runtime: "openai.codex".into(),
        limits: limits.clone(),
        routed: Some(routed.clone()),
        worktree: Mutex::new("/fixture/work".into()),
        repo: Mutex::new(Some("/repo".into())),
        sent: Mutex::default(),
    });
    let agents = Arc::new(Agents {
        inner: Owners {
            runtime: "openai.codex".into(),
            limits: limits.clone(),
            routed: None,
            worktree: Mutex::new("/fixture/work".into()),
            repo: Mutex::new(Some("/repo".into())),
            sent: Mutex::default(),
        },
        locks: locks.clone(),
        status: Mutex::new("IDLE".into()),
        role: Mutex::new("worker".into()),
        seats: Mutex::new(vec![]),
        bindings: Mutex::new(vec![]),
        leader: Mutex::new(None),
        worktree: Mutex::new(None),
        retire_on_lock: AtomicBool::new(false),
        changed_after_lock: Mutex::new(None),
    });
    let recovery = Arc::new(Recovery::default());
    for service in [
        BoundService::MessageRecovery(recovery.clone()),
        BoundService::Agents(agents.clone()),
        BoundService::Projects(owner.clone()),
        BoundService::Messages(owner.clone()),
        BoundService::Plugins(owner.clone()),
        BoundService::Usage(Arc::new(Usage)),
        BoundService::Lifecycle(Arc::new(Lifecycle)),
        BoundService::LifecycleClocks(clock.clone()),
        BoundService::Effects(Arc::new(AllowAll)),
    ] {
        bind_service(&services, service).unwrap();
    }
    wefton_sessions::session_command::construct_with_resources(
        &state_inputs,
        &execution,
        &services,
        None,
        Arc::new(|| {
            format!(
                "cpu {} cores",
                std::thread::available_parallelism().unwrap().get()
            )
        }),
    )
    .unwrap();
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
    Rig {
        session,
        state,
        transport,
        locks,
        agents,
        owner,
        recovery,
        limits,
        routed,
        clock,
        fs,
        _data: data,
    }
}

pub fn step_request(actor: &str) -> SessionHostRequest {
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

pub fn assert_lock_lost(error: &WeftonError) {
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(reason(error), Some("agent_lock_lost"));
}
