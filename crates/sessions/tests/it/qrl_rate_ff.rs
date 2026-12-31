#[path = "run_host_launch_support/mod.rs"]
mod run_host_launch_support;
use run_host_launch_support::{AllowAll, FixedClock};
#[path = "run_host_launch_support/adapters.rs"]
mod adapters;
#[allow(dead_code, unused_imports)]
#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;
#[path = "run_host_launch_support/owners.rs"]
mod owners;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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
use wefton_state_ports::store::{InsertRecord, StorePort};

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

struct Agents {
    inner: owners::Owners,
    locks: Locks,
    status: Mutex<String>,
    role: Mutex<String>,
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
        Ok(Box::new(Handle(self.locks.clone())))
    }
    fn get_agent(&self, id: &str) -> Result<JsonValue, WeftonError> {
        let JsonValue::Object(mut row) = self.inner.get_agent(id)? else { unreachable!() };
        row.insert("status".into(), JsonValue::String(self.status.lock().unwrap().clone()));
        row.insert("role".into(), JsonValue::String(self.role.lock().unwrap().clone()));
        row.insert("name".into(), JsonValue::String("fixture-name".into()));
        Ok(JsonValue::Object(row))
    }
    fn resolve_agent_id(&self, name: &str, project: Option<&str>) -> Result<String, WeftonError> { self.inner.resolve_agent_id(name, project) }
}

#[derive(Default)]
struct Recovery {
    staged: Mutex<Vec<ReplySettlement>>,
    settled: Mutex<Vec<ReplySettlement>>,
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
        Ok(SettlementResult)
    }
    fn settle_reply(&self, reply: &ReplySettlement) -> Result<SettlementResult, WeftonError> {
        self.settled.lock().unwrap().push(reply.clone());
        Ok(SettlementResult)
    }
}

struct Transport {
    opened: Mutex<Vec<RuntimeOpenRequest>>,
    sent: Mutex<Vec<tc::TurnRequest>>,
    open_count: Mutex<usize>,
    fail_rate: AtomicBool,
    rate_text: Mutex<String>,
}
const REPLY: &str = "fixture reply";
impl TransportPort for Transport {
    fn runtime_id(&self) -> Option<&str> {
        Some("openai.codex")
    }
    fn open_runtime(&self, request: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        self.opened.lock().unwrap().push(request.clone());
        let mut count = self.open_count.lock().unwrap();
        let id = if *count == 0 {
            "fixture-runtime-session".into()
        } else {
            format!("fixture-runtime-session-{count}")
        };
        *count += 1;
        Ok(id)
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
        self.sent.lock().unwrap().push(request.clone());
        on_accept("runtime-turn")?;
        if self.fail_rate.load(Ordering::SeqCst) {
            // Shaped as a real transport shapes it: the vendor words ride
            // the result's masked detail; the host reads only the result.
            let words = self.rate_text.lock().unwrap().clone();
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
                            ("error_message".into(), JsonValue::String(words.clone())),
                        ]
                        .into(),
                    ),
                },
            });
            return Ok(tc::TurnResult {
                failure_class: Some(tc::FailureClass::RateLimited),
                failure_detail: Some(words),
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
    limits: Arc<Mutex<JsonValue>>,
    routed: Arc<AtomicBool>,
    clock: Arc<FixedClock>,
}

fn rig() -> Rig {
    let locks = Locks::default();
    let transport = Arc::new(Transport {
        opened: Mutex::default(),
        sent: Mutex::default(),
        open_count: Mutex::default(),
        fail_rate: AtomicBool::new(false),
        rate_text: Mutex::new("HTTP 429".into()),
    });
    let clock = Arc::new(FixedClock::default());
    let (state_inputs, execution, state, _fs, fixture_cleanup) =
        adapters::inputs(clock.clone(), transport.clone());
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
    let routed = Arc::new(AtomicBool::new(false));
    let owner = Arc::new(owners::Owners {
        runtime: "openai.codex".into(),
        limits: limits.clone(),
        routed: Some(routed.clone()),
        worktree: Mutex::new("/fixture/work".into()),
        repo: Mutex::new(Some("/repo".into())),
        sent: Mutex::default(),
    });
    let agents = Arc::new(Agents {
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
    });
    let recovery = Arc::new(Recovery::default());
    for service in [
        BoundService::MessageRecovery(recovery),
        BoundService::Agents(agents),
        BoundService::Projects(owner.clone()),
        BoundService::Messages(owner.clone()),
        BoundService::Plugins(owner),
        BoundService::Usage(Arc::new(run_host_launch_support::Usage)),
        BoundService::Lifecycle(Arc::new(run_host_launch_support::Lifecycle)),
        BoundService::LifecycleClocks(clock.clone()),
        BoundService::Effects(Arc::new(AllowAll)),
    ] {
        bind_service(&services, service).unwrap();
    }
    wefton_sessions::session_command::construct(&state_inputs, &execution, &services).unwrap();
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
        _fixture: fixture_cleanup,
        session,
        state,
        transport,
        limits,
        routed,
        clock,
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

fn hold_next(store: &run_host_launch_support::Store) -> (u64, u64) {
    let row = store
        .list("runtime-holds", &|_| true)
        .unwrap()
        .pop()
        .expect("session run must leave a pool hold row");
    let attempt = match row.fields.get("attempt") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
        other => panic!("missing attempt: {other:?}"),
    };
    let next = match row.fields.get("next") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
        other => panic!("missing next: {other:?}"),
    };
    (attempt, next)
}

#[test]
fn consecutive_429s_past_message_cap_keep_capped_pool_delay_and_success_resets() {
    let rig = rig();
    *rig.limits.lock().unwrap() = JsonValue::Object(
        [(
            "runner".into(),
            JsonValue::Object(
                [(
                    "rate_limit_backoff_max_minutes".into(),
                    JsonValue::Number(JsonNumber::Unsigned(1)),
                )]
                .into(),
            ),
        )]
        .into(),
    );
    rig.transport.fail_rate.store(true, Ordering::SeqCst);
    *rig.transport.rate_text.lock().unwrap() = "HTTP 429".into();
    let cap_ms = 60_000u64;
    let mut now = 1_000_000u64;
    let mut delays = Vec::new();
    for turn in 1..=10u32 {
        rig.clock.millis.store(now, Ordering::SeqCst);
        assert!(
            rig.session.run_host(&step_request("human:test")).is_err(),
            "consecutive 429 #{turn} through the session run must fail"
        );
        let (attempt, next) = hold_next(&rig.state.global);
        assert_eq!(attempt, turn as u64, "streak must count past the cap");
        delays.push(next.saturating_sub(now));
        now = next;
        rig.routed.store(false, Ordering::SeqCst);
    }
    for (index, delay) in delays.iter().enumerate().skip(3) {
        assert!(
            *delay > 0 && *delay <= cap_ms,
            "consecutive 429 #{} delay {delay} outside (0, {cap_ms}]",
            index + 1
        );
    }
    rig.clock.millis.store(now + 1, Ordering::SeqCst);
    rig.transport.fail_rate.store(false, Ordering::SeqCst);
    rig.session
        .run_host(&step_request("human:test"))
        .expect("completed turn through the session run must succeed");
    rig.routed.store(false, Ordering::SeqCst);
    rig.transport.fail_rate.store(true, Ordering::SeqCst);
    rig.clock.millis.store(now + 1, Ordering::SeqCst);
    assert!(
        rig.session.run_host(&step_request("human:test")).is_err(),
        "429 after the reset must fail again"
    );
    let (attempt, _) = hold_next(&rig.state.global);
    assert_eq!(
        attempt, 1,
        "success through the session run must reset the streak"
    );
}
