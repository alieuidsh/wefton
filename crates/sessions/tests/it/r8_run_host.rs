#[cfg(test)]
#[allow(dead_code)]
#[path = "run_host_launch_support/fixture_data_dir.rs"]
mod fixture_copy_a;
#[cfg(test)]
#[allow(dead_code)]
#[path = "run_host_launch_support/fixture_data_dir.rs"]
mod fixture_copy_b;
#[path = "run_host_launch_support/mod.rs"]
pub(crate) mod run_host_launch_support;

#[test]
fn fixture_names_identify_each_module_copy() {
    let first = fixture_copy_a::FixtureDataDir::new();
    let second = fixture_copy_b::FixtureDataDir::new();
    let parts = |path: &std::path::Path| {
        path.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .split('-')
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let first = parts(first.path());
    let second = parts(second.path());
    assert_eq!(first.len(), 4);
    assert_eq!(second.len(), 4);
    assert_ne!(first[2], second[2]);
}
use run_host_launch_support::{
    AllowAll, FixedClock, RecoveryBinding, RecoveryBinding::Fake, RetrySync, bound_message_recovery,
};
#[path = "run_host_launch_support/adapters.rs"]
mod adapters;
#[path = "run_host_launch_support/d30_stale_budget_tests.rs"]
mod d30_stale_budget_tests;
#[allow(dead_code, unused_imports)]
#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;
#[path = "run_host_launch_support/mod_texts_host_tests.rs"]
mod mod_texts_host_tests;
#[path = "r8_run_host/noisy_turn.rs"]
mod noisy_turn;
#[path = "run_host_launch_support/opt_o21_content_is_data_tests.rs"]
mod opt_o21_content_is_data_tests;
#[path = "run_host_launch_support/owners.rs"]
mod owners;
#[path = "r8_run_host/poll.rs"]
mod poll;
#[path = "run_host_launch_support/review_run_bind_tests.rs"]
mod review_run_bind_tests;
#[path = "run_host_launch_support/rig_recovery.rs"]
mod rig_recovery;
#[path = "run_host_launch_support/role_pack_dead_ends_tests.rs"]
mod role_pack_dead_ends_tests;
#[path = "run_host_launch_support/role_pack_host_tests.rs"]
pub(crate) mod role_pack_host_tests;
#[path = "run_host_launch_support/role_pack_retained.rs"]
mod role_pack_retained;
#[path = "run_host_launch_support/role_prompt_host_tests.rs"]
mod role_prompt_host_tests;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use wefton_contracts::turn_contract as tc;
use wefton_execution_ports::transport::{
    EffortSwitch, RuntimeOpenRequest, RuntimeWriteAccess, TransportPort,
};
use wefton_feature_ports::agents::{AgentLockHandle, AgentLockRequest, AgentService};
use wefton_feature_ports::compose::{
    BoundService, ServiceSlot, bind_service, bound_service, open_service_graph, service_graph,
    service_handles,
};
use wefton_feature_ports::messages::{MessageRecovery, ReplySettlement, SettlementResult};
use wefton_feature_ports::sessions::{SessionHostRequest, SessionService};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_sessions::session_command::host_run_record::COLLECTION as RECORDS;
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StatePorts, StorePort, StoredRecord, VersionedPatch,
};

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
    acquire_limit: Option<usize>,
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

pub(crate) struct Agents {
    state: Arc<run_host_launch_support::State>,
    inner: owners::Owners,
    locks: Locks,
    status: Mutex<String>,
    pub(crate) role: Mutex<String>,
    pub(crate) project_id: Mutex<String>,
    pub(crate) agent_id: Mutex<String>,
    seats: Mutex<Vec<JsonValue>>,
    bindings: Mutex<Vec<ucr::UsageBinding>>,
    leader: Mutex<Option<String>>,
    worktree: Mutex<Option<String>>,
    stored_worktree: bool,
    retire_on_lock: AtomicBool,

    changed_after_lock: Mutex<Option<(String, Option<String>)>>,
    stored_model: Mutex<Option<String>>,
}
macro_rules! unsupported_agent_ops {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => { $(fn $name(&self, $($arg:$ty),*) -> $ret { let _ = ($($arg,)*); Err(failure(ErrorCode::Unsupported, "unused agent operation")) })* };
}
use wefton_contracts::usage_records as ucr;
use wefton_feature_ports::{agents as ag, messages as me, sessions as se};
#[rustfmt::skip]
impl AgentService for Agents {
    fn roster(&self, _: &str) -> Result<Vec<ag::AgentRosterEntry>, WeftonError> { Ok(vec![]) }
    fn queue_review_request(&self, project: &str, task: &str, reviewer: &str, request: &str, _: &str) -> Result<String, WeftonError> {
        let id = format!("run-{request}");
        let text = |s: &str| JsonValue::String(s.into());
        let fields = [
            ("projectId".into(), text(project)), ("taskId".into(), text(task)),
            ("agentId".into(), text(reviewer)), ("requestMessageId".into(), text(request)),
            ("runId".into(), text(&id)), ("status".into(), text("queued")),
        ].into();
        if let Some(run) = self.state.project.get("runs", &id)? {
            assert_eq!(run.fields, fields);
        } else {
            self.state.project.insert("runs", &wefton_state_ports::store::InsertRecord { id: id.clone(), fields })?;
        }
        Ok(id)
    }
    unsupported_agent_ops! {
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
    fn begin_ask(_request: &se::AskRequest) -> Result<JsonValue, WeftonError>;
    fn wait_run(_run_id: &str, _timeout: std::time::Duration) -> Result<JsonValue, WeftonError>;
    fn agent_runs(_agent: Option<&str>, _project_id: Option<&str>, _finalize: Option<&str>, _actor: Option<&str>, _force: bool, _reason: Option<&str>) -> Result<Vec<JsonValue>, WeftonError>;
    fn request_status(_project_id: &str, _request_message_id: &str) -> Result<JsonValue, WeftonError>;
    fn runner_status(_project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError>;
    fn active_worktree_count(project_id: &str) -> Result<usize, WeftonError>;
    }
    fn list_agent_rows(&self, _: &str, _: Option<&str>, _: Option<&str>, _: bool) -> Result<Vec<JsonValue>, WeftonError> { Ok(self.seats.lock().unwrap().clone()) }
    fn bindings(&self, _: &str) -> Result<Vec<ucr::UsageBinding>, WeftonError> { Ok(self.bindings.lock().unwrap().clone()) }
    fn current_leader(&self, _: &str) -> Result<Option<String>, WeftonError> { Ok(self.leader.lock().unwrap().clone()) }
    fn wait_agent_lock(&self, request: &AgentLockRequest, _wait: std::time::Duration) -> Result<Box<dyn AgentLockHandle>, WeftonError> {
        let mut state = self.locks.lock().unwrap();
        if state.acquire_limit.is_some_and(|limit| state.acquired >= limit) {
            return Err(failure(ErrorCode::IoError, "too_many_poll_attempts"));
        }
        if state.held { return Err(failure(ErrorCode::Conflict, "agent_lock_held")); }
        state.held = true; state.acquired += 1; state.requests.push(request.clone());
        if self.retire_on_lock.load(Ordering::SeqCst) { *self.status.lock().unwrap() = "RETIRED".into(); }
        Ok(Box::new(Handle(self.locks.clone())))
    }
    fn get_agent(&self, id: &str) -> Result<JsonValue, WeftonError> {
        let JsonValue::Object(mut row) = self.inner.get_agent(id)? else { unreachable!() };
        row.insert("id".into(), JsonValue::String(self.agent_id.lock().unwrap().clone()));
        row.insert("projectId".into(), JsonValue::String(self.project_id.lock().unwrap().clone()));
        row.insert("status".into(), JsonValue::String(self.status.lock().unwrap().clone()));
        row.insert("role".into(), JsonValue::String(self.role.lock().unwrap().clone()));
        row.insert("name".into(), JsonValue::String("fixture-name".into()));
        if self.stored_worktree {
            let seat = self.state.project.get("agents", id)?.expect("fresh seat");
            row.insert("worktree".into(), seat.fields["worktree"].clone());
        } else if let Some(worktree) = self.worktree.lock().unwrap().clone() {
            row.insert("worktree".into(), JsonValue::String(worktree));
        }
        if id == "engineer1" { row.insert("modelId".into(), JsonValue::String("model1".into())); }
        if let Some(model) = self.stored_model.lock().unwrap().clone() { row.insert("modelId".into(), JsonValue::String(model)); }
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
    fn resolve_agent_id(&self, _name: &str, _project: Option<&str>) -> Result<String, WeftonError> {
        Ok(self.agent_id.lock().unwrap().clone())
    }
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
    runtime_id: &'static str,
    locks: Locks,
    opened: Mutex<Vec<RuntimeOpenRequest>>,
    sent: Mutex<Vec<tc::TurnRequest>>,
    reply: Mutex<String>,
    lock_held_at_open: AtomicBool,
    lock_held_at_send: AtomicBool,
    lose_lock_in_turn: AtomicBool,
    interrupts: Mutex<Vec<tc::CancellationRequest>>,
    lose_lock_in_open: AtomicBool,
    lose_lock_before_registration: AtomicBool,
    interrupt_not_found: AtomicUsize,
    interrupt_attempts: AtomicUsize,
    retry_sync: RetrySync,
    end_after_interrupt_attempts: AtomicUsize,
    drained: Mutex<Vec<String>>,
    open_error: Mutex<Option<WeftonError>>,
    resume_error: Mutex<Option<WeftonError>>,
    fail_before_accept: AtomicBool,
    open_count: AtomicUsize,
    fail_process: AtomicBool,
    fail_rate: AtomicBool,
    rate_retry_ms: AtomicU64,
    rate_text: Mutex<String>,
    reported_model: Mutex<Option<String>>,
    /// A caller-scripted turn result, returned after acceptance. Shapes
    /// the result as a vendor's transport would (typed class, masked
    /// detail, windows), so host tests assert settlement, not transports.
    scripted: Mutex<Option<tc::TurnResult>>,
    /// A caller-scripted turn error, returned after acceptance.
    scripted_error: Mutex<Option<WeftonError>>,
    /// Production one-shot transport that open/resume/send delegate to once
    /// the request is recorded. `None` keeps the scripted stub behavior;
    /// Acceptance seats a real transport here so the selected
    /// account login reaches a genuine spawn.
    oneshot: Mutex<Option<Arc<wefton_transports::session_oneshot::OneShotTransport>>>,
    on_open: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    effort_switch: Mutex<EffortSwitch>,
    effort_requests: Mutex<Vec<Option<String>>>,
}
const REPLY: &str = "fixture reply";
impl TransportPort for Transport {
    fn runtime_id(&self) -> Option<&str> {
        Some(self.runtime_id)
    }
    fn effort_switch(&self, new_effort: Option<&str>) -> EffortSwitch {
        self.effort_requests
            .lock()
            .unwrap()
            .push(new_effort.map(str::to_owned));
        *self.effort_switch.lock().unwrap()
    }
    fn open_runtime(&self, request: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        if let Some(cb) = self.on_open.lock().unwrap().clone() {
            cb();
        }
        self.lock_held_at_open
            .store(self.locks.lock().unwrap().held, Ordering::SeqCst);
        self.opened.lock().unwrap().push(request.clone());
        if let Some(one) = self.oneshot.lock().unwrap().clone() {
            return one.open_runtime(request);
        }
        if let Some(error) = self.open_error.lock().unwrap().clone() {
            return Err(error);
        }
        if self.lose_lock_in_open.load(Ordering::SeqCst) {
            self.locks.lock().unwrap().lost = true;
        }
        let count = self.open_count.fetch_add(1, Ordering::SeqCst);
        if request.runtime_id == "meta.muse"
            && let Some(sid) = request.session_id.clone()
        {
            return Ok(sid);
        }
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
        if let Some(cb) = self.on_open.lock().unwrap().clone() {
            cb();
        }
        self.opened.lock().unwrap().push(request.clone());
        if let Some(one) = self.oneshot.lock().unwrap().clone() {
            return one.resume_runtime(id, request);
        }
        if let Some(error) = self.resume_error.lock().unwrap().take() {
            return Err(error);
        }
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
        if let Some(one) = self.oneshot.lock().unwrap().clone() {
            return one.send_turn_with_acceptance(request, on_accept, on_event);
        }
        if let Some(error) = self.scripted_error.lock().unwrap().take() {
            on_accept("runtime-turn")?;
            return Err(error);
        }
        if let Some(result) = self.scripted.lock().unwrap().take() {
            on_accept("runtime-turn")?;
            return Ok(result);
        }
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
        let usage = self
            .reported_model
            .lock()
            .unwrap()
            .clone()
            .map(|model| tc::TurnUsage {
                counters: wefton_contracts::usage_records::TokenCounters {
                    input_count: None,
                    output_count: None,
                    cache_read_count: None,
                    cache_write_count: None,
                    total_count: None,
                },
                source: "fixture".into(),
                model: Some(model),
                providers: Vec::new(),
                reasoning_count: None,
                requests: None,
            });
        let fail_rate = self.fail_rate.load(Ordering::SeqCst);
        if self.fail_process.load(Ordering::SeqCst) || fail_rate {
            // Shaped as a real transport shapes it: the vendor words ride
            // the result's masked detail, and the progress keeps them for
            // display. The host classifies only the result.
            let words = if fail_rate {
                self.rate_text.lock().unwrap().clone()
            } else {
                "usage limit reached HTTP 429 Retry-After: 30".into()
            };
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
            let retry_ms = self.rate_retry_ms.load(Ordering::SeqCst);
            return Ok(tc::TurnResult {
                failure_class: Some(if fail_rate {
                    tc::FailureClass::RateLimited
                } else {
                    tc::FailureClass::QuotaExhausted
                }),
                failure_detail: Some(words),
                failure_retry_after_ms: (fail_rate && retry_ms > 0).then_some(retry_ms),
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
                usage,
            });
        }
        let reply = self.reply.lock().unwrap().clone();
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
            usage,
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

pub(crate) struct Rig {
    _fixture: run_host_launch_support::fixture_data_dir::FixtureCleanup,
    pub(crate) session: Arc<dyn SessionService>,
    pub(crate) state: Arc<run_host_launch_support::State>,
    transport: Arc<Transport>,
    locks: Locks,
    pub(crate) agents: Arc<Agents>,
    owner: Arc<owners::Owners>,
    recovery: Arc<Recovery>,
    limits: Arc<Mutex<JsonValue>>,
    routed: Arc<AtomicBool>,
    clock: Arc<FixedClock>,
    fs: Arc<adapters::InputFake>,
    retained: Option<Arc<role_pack_retained::Records>>,
}

impl Rig {
    /// Script the next turn's result, shaped as a vendor's transport
    /// would shape it. Consumed by one turn.
    #[allow(dead_code)]
    pub(crate) fn script_turn(&self, result: tc::TurnResult) {
        *self.transport.scripted.lock().unwrap() = Some(result);
    }
    /// Script the next turn's error, returned after acceptance.
    /// Consumed by one turn.
    #[allow(dead_code)]
    pub(crate) fn script_error(&self, error: WeftonError) {
        *self.transport.scripted_error.lock().unwrap() = Some(error);
    }
    /// Every reply the message layer settled, terminal notices included.
    #[allow(dead_code)]
    pub(crate) fn settled(&self) -> Vec<ReplySettlement> {
        self.recovery.settled.lock().unwrap().clone()
    }
    /// Set the fixture clock to an absolute millisecond instant.
    #[allow(dead_code)]
    pub(crate) fn set_clock_ms(&self, ms: u64) {
        self.clock.millis.store(ms, Ordering::SeqCst);
    }
    /// Give the request message a sender, so terminal notices settle.
    #[allow(dead_code)]
    pub(crate) fn set_sender(&self, sender: &str) {
        self.state
            .project
            .update("messages", "m1", None, &mut |row| {
                row.fields
                    .insert("from".into(), JsonValue::String(sender.into()));
                Ok(None)
            })
            .unwrap();
    }

    pub(crate) fn legacy_prompt_prefix(&self) {
        *self.limits.lock().unwrap() = JsonValue::Object(
            [(
                "tokensave".into(),
                JsonValue::Object(
                    [("prefix_guard".into(), JsonValue::String("off".into()))].into(),
                ),
            )]
            .into(),
        );
    }

    pub(crate) fn sent_text(&self, turn: usize) -> String {
        self.transport.sent.lock().unwrap()[turn].text.clone()
    }
    #[allow(dead_code)]
    pub(crate) fn sent_last(&self) -> String {
        self.transport
            .sent
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .text
            .clone()
    }
    // Shared by path-include into crates that do not drive failover turns;
    // used by the failover acceptance in the sessions crate.
    /// Runtime open/resume requests observed by the stub transport, in order.
    /// Acceptance asserts the selected account login here.
    #[allow(dead_code)]
    pub(crate) fn opened_requests(&self) -> Vec<RuntimeOpenRequest> {
        self.transport.opened.lock().unwrap().clone()
    }
    #[allow(dead_code)]
    pub(crate) fn set_on_open(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        *self.transport.on_open.lock().unwrap() = Some(cb);
    }
    #[allow(dead_code)]
    pub(crate) fn set_prompt_text(&self, text: &str) {
        self.state
            .project
            .update("messages", "m1", None, &mut |row| {
                row.fields.insert(
                    "body".into(),
                    JsonValue::Object([("text".into(), JsonValue::String(text.into()))].into()),
                );
                Ok(None)
            })
            .unwrap();
    }
    /// Move the fixture clock forward so held accounts can reset.
    /// Acceptance reuses account 1 after its reset.
    #[allow(dead_code)]
    pub(crate) fn advance_clock_ms(&self, ms: u64) {
        self.clock
            .millis
            .fetch_add(ms, std::sync::atomic::Ordering::SeqCst);
    }
    /// Re-arm the stub message queue so a follow-up `run_host` routes the
    /// fixture message again as a new turn. Acceptance drives
    /// consecutive turns through the production entry.
    #[allow(dead_code)]
    pub(crate) fn requeue_fixture_message(&self) {
        self.routed
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
    /// Leader envelopes recorded by the fixture message service, in send
    /// order. Acceptance asserts the exhaustion notice here.
    #[allow(dead_code)]
    pub(crate) fn sent_envelopes(&self) -> Vec<wefton_contracts::proto_envelope::EnvelopeInput> {
        self.owner.sent.lock().unwrap().clone()
    }
    /// Name the live leader the fixture agent service reports.
    /// Acceptance seats a leader so exhaustion notifies it.
    #[allow(dead_code)]
    pub(crate) fn set_leader(&self, leader: Option<String>) {
        *self.agents.leader.lock().unwrap() = leader;
    }
    /// Retained bind requests observed by the fixture backend, in order.
    /// Acceptance asserts the selected account login here.
    /// Empty when the rig has no retained backend.
    #[allow(dead_code)]
    pub(crate) fn retained_binds(
        &self,
    ) -> Vec<wefton_contracts::platform_records::BackendSpawnRequest> {
        self.retained
            .as_ref()
            .map(|records| records.binds.lock().unwrap().clone())
            .unwrap_or_default()
    }
    /// Retained spawn requests observed by the fixture backend, in order.
    /// Acceptance asserts an unknown login never spawns.
    /// Empty when the rig has no retained backend.
    #[allow(dead_code)]
    pub(crate) fn retained_spawns(
        &self,
    ) -> Vec<wefton_contracts::platform_records::BackendSpawnRequest> {
        self.retained
            .as_ref()
            .map(|records| records.spawns.lock().unwrap().clone())
            .unwrap_or_default()
    }
}

pub(crate) fn rig() -> Rig {
    build_rig(false, false)
}

/// Rig whose recorded transport delegates open/resume/send to a production
/// one-shot transport. Acceptance seats a real transport here
/// so the selected account login reaches a genuine spawn; requests are still
/// recorded exactly as with the scripted stub.
#[allow(dead_code)]
pub(crate) fn rig_with_oneshot(
    oneshot: Arc<wefton_transports::session_oneshot::OneShotTransport>,
) -> Rig {
    let rig = rig();
    *rig.transport.oneshot.lock().unwrap() = Some(oneshot);
    rig
}

/// Rig with a retained backend AND a production one-shot transport.
/// Acceptance drives `wefton session run --once` (the
/// retained launch path) here, so the selected account login must reach both
/// the retained binding and the genuine spawn.
#[allow(dead_code)]
pub(crate) fn rig_with_retained_oneshot(
    oneshot: Arc<wefton_transports::session_oneshot::OneShotTransport>,
) -> Rig {
    let rig = build_rig_with_retained(false, true);
    *rig.transport.oneshot.lock().unwrap() = Some(oneshot);
    rig
}

fn build_rig(fail_records: bool, low_disk: bool) -> Rig {
    rig_recovery::build_rig_with_reset(fail_records, low_disk, None)
}

fn build_rig_with_retained(fail_records: bool, retained: bool) -> Rig {
    build_rig_with_resource_provider(fail_records, retained, rig_recovery::default_resources())
}

pub(crate) fn build_rig_with_resource_provider(
    fail_records: bool,
    retained: bool,
    resources: Arc<dyn Fn() -> String + Send + Sync>,
) -> Rig {
    build_rig_impl(
        fail_records,
        false,
        retained,
        None,
        resources,
        Fake,
        "openai.codex",
    )
}

pub(crate) fn rig_for_runtime(runtime_id: &'static str) -> Rig {
    build_rig_impl(
        false,
        false,
        false,
        None,
        rig_recovery::default_resources(),
        Fake,
        runtime_id,
    )
}

#[allow(dead_code)]
pub(crate) fn rig_with_l1_hooks(
    runtime_id: &'static str,
    l1_staging: Option<wefton_sessions::session_command::l1_staging::L1StagingHook>,
    l1_prompt_override: Option<wefton_sessions::session_command::l1_staging::L1PromptResolver>,
) -> Rig {
    build_rig_impl_with_l1(
        false,
        false,
        false,
        None,
        rig_recovery::default_resources(),
        Fake,
        runtime_id,
        false,
        l1_staging,
        l1_prompt_override,
        None,
    )
}

pub(crate) fn rig_with_mods() -> Rig {
    build_rig_impl_with_l1(
        false,
        false,
        false,
        None,
        rig_recovery::default_resources(),
        Fake,
        "openai.codex",
        false,
        None,
        None,
        Some(real_mod_store()),
    )
}

pub(crate) fn build_rig_with_retained_and_mods() -> Rig {
    build_rig_impl_with_l1(
        false,
        false,
        true,
        None,
        rig_recovery::default_resources(),
        Fake,
        "openai.codex",
        false,
        None,
        None,
        Some(real_mod_store()),
    )
}

fn real_mod_store() -> Arc<dyn wefton_state_ports::mod_store::ModStorePort> {
    Arc::new(wefton_host_state::mod_store::FileModStore)
}

fn build_rig_impl(
    fail_records: bool,
    low_disk: bool,
    retained: bool,
    fresh: Option<(String, String)>,
    resources: Arc<dyn Fn() -> String + Send + Sync>,
    binding: RecoveryBinding,
    runtime_id: &'static str,
) -> Rig {
    build_rig_impl_inner(
        fail_records,
        low_disk,
        retained,
        fresh,
        resources,
        binding,
        runtime_id,
        false,
    )
}

pub(crate) fn rig_with_real_usage() -> Rig {
    build_rig_impl_inner(
        false,
        false,
        false,
        None,
        rig_recovery::default_resources(),
        Fake,
        "openai.codex",
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_rig_impl_inner(
    fail_records: bool,
    low_disk: bool,
    retained: bool,
    fresh: Option<(String, String)>,
    resources: Arc<dyn Fn() -> String + Send + Sync>,
    binding: RecoveryBinding,
    runtime_id: &'static str,
    real_usage: bool,
) -> Rig {
    build_rig_impl_with_l1(
        fail_records,
        low_disk,
        retained,
        fresh,
        resources,
        binding,
        runtime_id,
        real_usage,
        None,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_rig_impl_with_l1(
    fail_records: bool,
    low_disk: bool,
    retained: bool,
    fresh: Option<(String, String)>,
    resources: Arc<dyn Fn() -> String + Send + Sync>,
    binding: RecoveryBinding,
    runtime_id: &'static str,
    real_usage: bool,
    l1_staging: Option<wefton_sessions::session_command::l1_staging::L1StagingHook>,
    l1_prompt_override: Option<wefton_sessions::session_command::l1_staging::L1PromptResolver>,
    mod_store: Option<Arc<dyn wefton_state_ports::mod_store::ModStorePort>>,
) -> Rig {
    let locks = Locks::default();
    let transport = Arc::new(Transport {
        runtime_id,
        locks: locks.clone(),
        opened: Mutex::default(),
        sent: Mutex::default(),
        reply: Mutex::new(REPLY.into()),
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
        resume_error: Mutex::default(),
        fail_before_accept: AtomicBool::new(false),
        open_count: AtomicUsize::new(0),
        fail_process: AtomicBool::new(false),
        fail_rate: AtomicBool::new(false),
        rate_retry_ms: AtomicU64::new(0),
        rate_text: Mutex::new("HTTP 429 Retry-After: 30".into()),
        reported_model: Mutex::default(),
        scripted: Mutex::new(None),
        scripted_error: Mutex::new(None),
        oneshot: Mutex::default(),
        on_open: Mutex::default(),
        effort_switch: Mutex::new(EffortSwitch::Unknown),
        effort_requests: Mutex::default(),
    });
    let clock = Arc::new(FixedClock::default());
    let (mut state_inputs, mut execution, state, fs, fixture_cleanup) = match &fresh {
        Some((_, tree)) => {
            let fs = Arc::new(adapters::InputFake::default());
            let (state_inputs, execution, state, fixture_cleanup) = adapters::inputs_with_ports(
                clock.clone(),
                transport.clone(),
                Arc::new(
                    wefton_host_state::fs_boundary::host_filesystem_adapter(
                        std::path::Path::new(tree).parent().unwrap(),
                    )
                    .unwrap(),
                ),
                Arc::new(adapters::RealGitRun),
            );
            (state_inputs, execution, state, fs, fixture_cleanup)
        }
        None => adapters::inputs(clock.clone(), transport.clone()),
    };
    if low_disk {
        state_inputs.state = Arc::new(LowState(state.clone()));
    }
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
    let routed = Arc::new(AtomicBool::new(false));
    let owner = Arc::new(owners::Owners {
        runtime: runtime_id.into(),
        limits: limits.clone(),
        routed: Some(routed.clone()),
        worktree: Mutex::new("/fixture/work".into()),
        repo: Mutex::new(Some("/repo".into())),
        sent: Mutex::default(),
    });
    let agents = Arc::new(Agents {
        state: state.clone(),
        inner: owners::Owners {
            runtime: runtime_id.into(),
            limits: limits.clone(),
            routed: None,
            worktree: Mutex::new("/fixture/work".into()),
            repo: Mutex::new(Some("/repo".into())),
            sent: Mutex::default(),
        },
        locks: locks.clone(),
        status: Mutex::new("IDLE".into()),
        role: Mutex::new("worker".into()),
        project_id: Mutex::new("p1".into()),
        agent_id: Mutex::new("a1".into()),
        seats: Mutex::new(vec![]),
        bindings: Mutex::new(vec![]),
        leader: Mutex::new(None),
        worktree: Mutex::new(None),
        stored_worktree: fresh.is_some(),
        retire_on_lock: AtomicBool::new(false),
        changed_after_lock: Mutex::new(None),
        stored_model: Mutex::default(),
    });
    if let Some((repo, tree)) = fresh {
        *owner.repo.lock().unwrap() = Some(repo);
        state
            .project
            .insert(
                "agents",
                &InsertRecord {
                    id: "a1".into(),
                    fields: [
                        ("projectId".into(), JsonValue::String("p1".into())),
                        ("role".into(), JsonValue::String("worker".into())),
                        ("worktree".into(), JsonValue::String(tree)),
                        ("branch".into(), JsonValue::String("agent-branch".into())),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    let recovery = Arc::new(Recovery::default());
    let (message_recovery, _production_recovery) = bound_message_recovery(
        binding,
        recovery.clone(),
        state_inputs.state.clone(),
        clock.clone(),
    );
    /// One catalog row, so a turn can name a model: nothing asked
    /// reads nothing, so turns without a model run as before.
    struct StubModels;
    impl wefton_feature_ports::models::ModelService for StubModels {
        fn catalog(&self) -> Result<Vec<wefton_feature_ports::models::CatalogEntry>, WeftonError> {
            Ok(vec![wefton_feature_ports::models::CatalogEntry {
                id: "gpt-5".into(),
                runtime: "openai.codex".into(),
                efforts: vec!["low".into(), "high".into()],
                cost_tier: wefton_feature_ports::models::CostTier::Unknown,
            }])
        }
        fn spawn_model_policy(
            &self,
        ) -> Result<wefton_feature_ports::models::SpawnModelPolicy, WeftonError> {
            Ok(wefton_feature_ports::models::SpawnModelPolicy {
                catalog: Vec::new(),
                assignments: Default::default(),
            })
        }
        fn provider_identity(
            &self,
            _provider_id: &str,
        ) -> Result<wefton_feature_ports::models::CatalogEntry, WeftonError> {
            Err(failure(ErrorCode::Unsupported, "unused"))
        }
        fn route(
            &self,
            _model_id: &str,
        ) -> Result<wefton_feature_ports::models::RoutePolicy, WeftonError> {
            Err(failure(ErrorCode::Unsupported, "unused"))
        }
        fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> {
            Err(failure(ErrorCode::Unsupported, "unused"))
        }
        fn sync(
            &self,
            _request: &wefton_feature_ports::models::SyncRequest,
        ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
            Err(failure(ErrorCode::Unsupported, "unused"))
        }
        fn model_policy(&self, _project_id: Option<&str>) -> Result<JsonValue, WeftonError> {
            Err(failure(ErrorCode::Unsupported, "unused"))
        }
    }
    let mut bound_services = vec![
        BoundService::MessageRecovery(message_recovery),
        BoundService::Models(Arc::new(StubModels)),
        BoundService::Agents(agents.clone()),
        BoundService::Projects(owner.clone()),
        BoundService::Messages(owner.clone()),
        BoundService::Plugins(owner.clone()),
        BoundService::Lifecycle(Arc::new(run_host_launch_support::Lifecycle)),
        BoundService::LifecycleClocks(clock.clone()),
        BoundService::Effects(Arc::new(AllowAll)),
    ];
    if !real_usage {
        bound_services.push(BoundService::Usage(if low_disk {
            Arc::new(RefuseUsage)
        } else {
            Arc::new(run_host_launch_support::Usage)
        }));
    }
    for service in bound_services {
        bind_service(&services, service).unwrap();
    }
    if real_usage {
        wefton_usage::pacing_compose::construct(&state_inputs, &execution, &services).unwrap();
    }
    let retained_records = if retained {
        let records = Arc::new(role_pack_retained::Records::default());
        execution.retained_backend = Some(Arc::new(role_pack_retained::Factory::with_records(
            records.clone(),
        )));
        wefton_sessions::session_command::construct_with_l1_staging_and_mods(
            &state_inputs,
            &execution,
            &services,
            Some(Arc::new(role_pack_retained::Planner(
                records.clone(),
                state.clone(),
            ))),
            resources,
            None,
            None,
            mod_store,
            None,
        )
        .unwrap();
        Some(records)
    } else if l1_staging.is_some() || l1_prompt_override.is_some() {
        wefton_sessions::session_command::construct_with_l1_hooks(
            &state_inputs,
            &execution,
            &services,
            l1_staging,
            l1_prompt_override,
        )
        .unwrap();
        None
    } else {
        wefton_sessions::session_command::construct_with_l1_staging_and_mods(
            &state_inputs,
            &execution,
            &services,
            None,
            resources,
            None,
            None,
            mod_store,
            None,
        )
        .unwrap();
        None
    };
    let unused = graph_support::owner();
    for (slot, bound) in graph_support::bindings(&unused) {
        if !matches!(
            slot,
            ServiceSlot::Agents
                | ServiceSlot::Projects
                | ServiceSlot::Messages
                | ServiceSlot::MessageRecovery
                | ServiceSlot::Models
                | ServiceSlot::Plugins
                | ServiceSlot::Usage
                | ServiceSlot::Lifecycle
                | ServiceSlot::Effects
                | ServiceSlot::Sessions
                | ServiceSlot::Recovery
        ) && !(real_usage && slot == ServiceSlot::BatchCheck)
        {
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
        owner: owner.clone(),
        recovery,
        limits,
        routed,
        clock,
        fs,
        retained: retained_records,
    }
}

pub(crate) fn step_request(actor: &str) -> SessionHostRequest {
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

pub(crate) fn reason(error: &WeftonError) -> Option<&str> {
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
fn r8_run_host_releases_lease_when_retained_spawn_plan_is_refused() {
    let rig = build_rig_with_retained(false, true);
    rig.retained
        .as_ref()
        .unwrap()
        .refuse_spawn_plan
        .store(true, Ordering::SeqCst);

    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_eq!(error.message, "fixture spawn plan refused");
    assert!(rig.retained_spawns().is_empty());
    let lease_group = rig
        .state
        .project
        .get("native-leases", "openai.codex--install")
        .unwrap()
        .expect("lease was granted before planning failed");
    assert_eq!(
        lease_group.fields.get("leases"),
        Some(&JsonValue::Array(vec![]))
    );
}

#[test]
fn r8_run_host_replaces_unbound_continuity() {
    let rig = rig();
    wefton_sessions::continuity::put(
        rig.state.as_ref(),
        Some("p1"),
        "a1",
        &wefton_sessions::continuity::RuntimeSessionRecord {
            transport: "app-server".into(),
            runtime_session_id: "orphaned-conversation".into(),
            plugin_version: Some("1".into()),
            model: None,
            effort: None,
            write_access: RuntimeWriteAccess::Write,
            cwd: "/fixture/work".into(),
            instructions_digest: "old".into(),
            role_prompt_sent: true,
            updated_at: "1970-01-01T00:00:00Z".into(),
        },
    )
    .unwrap();

    rig.session.run_host(&step_request("human:test")).unwrap();
    let sent = rig.transport.sent.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].runtime_session_id, "fixture-runtime-session");
    let (saved, _) = wefton_sessions::continuity::get(&rig.state.project, "a1")
        .unwrap()
        .unwrap();
    assert_eq!(saved.runtime_session_id, sent[0].runtime_session_id);
}

#[test]
fn r8_run_host_replaces_continuity_after_workspace_change_or_expiry() {
    for expired in [false, true] {
        let rig = rig();
        let mut request = step_request("human:test");
        rig.session.run_host(&request).unwrap();
        if expired {
            rig.clock.millis.store(
                wefton_sessions::continuity::record_expiry_ms() + 1,
                Ordering::SeqCst,
            );
        } else {
            *rig.agents.worktree.lock().unwrap() = Some("/fixture/other-worktree".into());
        }

        rig.routed.store(false, Ordering::SeqCst);
        request.run_id = Some("run2".into());
        rig.session.run_host(&request).unwrap();
        let sent = rig.transport.sent.lock().unwrap();
        assert_ne!(sent[0].runtime_session_id, sent[1].runtime_session_id);
    }
}

#[test]
fn r8_run_host_replaces_continuity_when_the_bound_caller_changes() {
    let rig = rig();
    let request = step_request("human:test");
    rig.session.run_host(&request).unwrap();

    rig.routed.store(false, Ordering::SeqCst);
    let mut other = step_request("human:other");
    other.run_id = Some("run2".into());
    rig.session.run_host(&other).unwrap();

    let sent = rig.transport.sent.lock().unwrap();
    assert_ne!(sent[0].runtime_session_id, sent[1].runtime_session_id);
}

#[cfg(target_os = "linux")]
#[test]
fn a_skill_proposal_from_a_long_project_root_keeps_the_full_command() {
    use wefton_contracts::outside_text::{OutsideText, PersonStyle};

    let rig = rig();
    let component = format!("/{}", "r".repeat(200));
    *rig.owner.repo.lock().unwrap() = Some(format!("/project{}", component.repeat(12)));
    *rig.transport.reply.lock().unwrap() =
        "Proposal: skill /work/tools/routines: shared routines".into();
    rig.session.run_host(&step_request("human:test")).unwrap();

    let (notices, _) = wefton_state_ports::leader_inbox::peek(&rig.state.project, "p1");
    let proposal = notices
        .iter()
        .find(|notice| notice.kind == "skill_proposed")
        .unwrap();
    let preview = OutsideText::new(&proposal.text).plain_for_person(
        &wefton_foundation::redact::held_value_registry(),
        PersonStyle::OneLine,
        2_000,
    );
    assert!(
        preview.contains("wefton skill add ./tools/routines --project p1"),
        "the wait preview must include the complete command"
    );
    assert!(preview.contains("from the project root") && preview.contains("專案根目錄"));
}

#[test]
fn r8_run_host_reviewer_never_resumes_a_stored_conversation() {
    let rig = rig();
    let request = step_request("human:test");
    rig.session.run_host(&request).unwrap();
    assert!(
        wefton_sessions::continuity::get(&rig.state.project, "a1")
            .unwrap()
            .is_some()
    );

    *rig.agents.role.lock().unwrap() = "reviewer".into();
    rig.routed.store(false, Ordering::SeqCst);
    let mut review = step_request("human:test");
    review.run_id = Some("run2".into());
    let error = rig.session.run_host(&review).unwrap_err();
    assert_eq!(reason(&error), Some("review_run_request_required"));

    let sent = rig.transport.sent.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert!(
        wefton_sessions::continuity::get(&rig.state.project, "a1")
            .unwrap()
            .is_none()
    );
}

fn stored_effort_then_unset() -> Rig {
    // The rig's model gate refuses an explicit effort without a catalogued
    // model, so the effort-only mismatch runs in the unset direction: a
    // stored effort meets a request without one.
    let rig = rig();
    rig.session.run_host(&step_request("human:test")).unwrap();
    let (mut saved, _) = wefton_sessions::continuity::get(&rig.state.project, "a1")
        .unwrap()
        .unwrap();
    saved.effort = Some("low".into());
    wefton_sessions::continuity::put(rig.state.as_ref(), Some("p1"), "a1", &saved).unwrap();
    rig.routed.store(false, Ordering::SeqCst);
    rig
}

#[test]
fn r8_run_host_forwards_the_requested_effort_to_the_transport() {
    let rig = rig();
    let mut first = step_request("human:test");
    first.model = Some("gpt-5".into());
    rig.session.run_host(&first).unwrap();
    let (mut saved, _) = wefton_sessions::continuity::get(&rig.state.project, "a1")
        .unwrap()
        .unwrap();
    saved.effort = Some("low".into());
    wefton_sessions::continuity::put(rig.state.as_ref(), Some("p1"), "a1", &saved).unwrap();
    rig.routed.store(false, Ordering::SeqCst);
    *rig.transport.effort_switch.lock().unwrap() = EffortSwitch::SwitchInSession;
    let mut second = first;
    second.run_id = Some("run2".into());
    second.effort = Some("high".into());
    rig.session.run_host(&second).unwrap();
    assert_eq!(
        *rig.transport.effort_requests.lock().unwrap(),
        vec![Some("high".into())]
    );
}

#[test]
fn r8_run_host_keeps_the_conversation_when_only_effort_changes_and_the_runtime_switches() {
    let rig = stored_effort_then_unset();
    *rig.transport.effort_switch.lock().unwrap() = EffortSwitch::SwitchInSession;
    let mut second = step_request("human:test");
    second.run_id = Some("run2".into());
    let outcome = rig.session.run_host(&second).unwrap();
    // The same vendor conversation continues, the stored effort heals to
    // the request, and nothing about a restart is reported.
    let sent = rig.transport.sent.lock().unwrap();
    assert_eq!(sent[0].runtime_session_id, sent[1].runtime_session_id);
    let (saved, _) = wefton_sessions::continuity::get(&rig.state.project, "a1")
        .unwrap()
        .unwrap();
    assert_eq!(saved.effort, None);
    assert_eq!(outcome.conversation_restarted, None);
}

#[test]
fn r8_run_host_restarts_and_says_so_when_the_runtime_cannot_switch_effort() {
    let rig = stored_effort_then_unset();
    *rig.transport.effort_switch.lock().unwrap() = EffortSwitch::NoSwitch;
    let mut second = step_request("human:test");
    second.run_id = Some("run2".into());
    let outcome = rig.session.run_host(&second).unwrap();
    let sent = rig.transport.sent.lock().unwrap();
    assert_ne!(sent[0].runtime_session_id, sent[1].runtime_session_id);
    let restarted = outcome
        .conversation_restarted
        .expect("the answer names the restart");
    assert_eq!(restarted.reason, "effort_not_switchable");
    assert!(
        restarted.message_en.contains("low"),
        "{}",
        restarted.message_en
    );
    assert!(
        restarted.message_en.contains("new conversation"),
        "{}",
        restarted.message_en
    );
    assert!(
        restarted.message_zh_tw.contains("新的對話"),
        "{}",
        restarted.message_zh_tw
    );
}

#[test]
fn r8_run_host_stays_silent_for_transports_that_do_not_say() {
    let rig = stored_effort_then_unset();
    let mut second = step_request("human:test");
    second.run_id = Some("run2".into());
    let outcome = rig.session.run_host(&second).unwrap();
    // Unknown keeps the old behavior: a new conversation, silently.
    let sent = rig.transport.sent.lock().unwrap();
    assert_ne!(sent[0].runtime_session_id, sent[1].runtime_session_id);
    assert_eq!(outcome.conversation_restarted, None);
}

#[test]
fn r8_run_host_turn_pack_carries_the_left_out_notice() {
    // Through a real turn: with paths left out of the home, the text the
    // transport is sent carries the notice, in both languages.
    let rig = rig();
    let folder = rig.state.data_dir.path().join("home-left-out-own");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("a1"), "/h/docs\n").unwrap();
    rig.session.run_host(&step_request("human:test")).unwrap();
    let sent = rig.transport.sent.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert!(
        sent[0].text.contains("Not put into the sandbox"),
        "{}",
        sent[0].text
    );
    assert!(sent[0].text.contains("/h/docs"), "{}", sent[0].text);
    assert!(
        sent[0].text.contains("wefton home open"),
        "{}",
        sent[0].text
    );
    assert!(sent[0].text.contains("本次未放進沙箱"), "{}", sent[0].text);
}

#[test]
fn r8_run_host_forgets_a_vendor_removed_conversation() {
    let rig = rig();
    let mut request = step_request("human:test");
    rig.session.run_host(&request).unwrap();

    rig.routed.store(false, Ordering::SeqCst);
    request.run_id = Some("run2".into());
    *rig.transport.resume_error.lock().unwrap() =
        Some(failure(ErrorCode::NotFound, "session_not_found"));
    let error = rig.session.run_host(&request).unwrap_err();
    assert_eq!(reason(&error), Some("session_not_found"));
    assert!(
        wefton_sessions::continuity::get(&rig.state.project, "a1")
            .unwrap()
            .is_none()
    );

    rig.session.run_host(&request).unwrap();
    let sent = rig.transport.sent.lock().unwrap();
    assert_ne!(sent[0].runtime_session_id, sent[1].runtime_session_id);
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

pub(crate) fn run_rows(rig: &Rig) -> std::collections::BTreeMap<String, StoredRecord> {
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

pub(crate) fn text_field<'a>(row: &'a StoredRecord, name: &str) -> &'a str {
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
    assert!(!rpc.fields.contains_key("failure_class"));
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

fn refused_write() -> WeftonError {
    failure(ErrorCode::Unsupported, "record_write_refused")
}
fn touches_records(change: &AuditedChange) -> bool {
    match change {
        AuditedChange::Insert { collection, .. } => collection == RECORDS,
        AuditedChange::Replace { collection, .. } => collection == RECORDS,
        AuditedChange::Delete { collection, .. } => collection == RECORDS,
        AuditedChange::Fence { .. } => false,
    }
}
struct RecordFailingStore(Arc<run_host_launch_support::State>);
#[rustfmt::skip]
impl StorePort for RecordFailingStore {
    fn get(&self, c: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> { self.0.project.get(c, id) }
    fn list(&self, c: &str, p: &dyn Fn(&StoredRecord) -> bool) -> Result<Vec<StoredRecord>, WeftonError> { self.0.project.list(c, p) }
    fn insert(&self, c: &str, r: &InsertRecord) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if c == RECORDS { return Err(refused_write()); }
        self.0.project.insert(c, r)
    }
    fn update(&self, c: &str, id: &str, v: Option<u64>, f: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if c == RECORDS { return Err(refused_write()); }
        self.0.project.update(c, id, v, f)
    }
    fn update_many(&self, c: &str, p: &[VersionedPatch]) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> { self.0.project.update_many(c, p) }
    fn delete(&self, c: &str, id: &str, v: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> { self.0.project.delete(c, id, v) }
    fn prune(&self, c: &str, p: &dyn Fn(&StoredRecord) -> bool, l: bool) -> Result<Vec<String>, WeftonError> { self.0.project.prune(c, p, l) }
    fn archive_and_prune(&self, c: &str, a: &str, p: &dyn Fn(&StoredRecord) -> bool, f: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>) -> Result<DurableCommit<Vec<String>>, WeftonError> { self.0.project.archive_and_prune(c, a, p, f) }
    fn commit_batch(&self, changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        // A batch that writes the run-record collection is the same write
        // this fixture refuses through insert/update.
        if changes.iter().any(touches_records) { return Err(refused_write()); }
        self.0.project.commit_batch(changes)
    }
    fn commit_audited(&self, changes: &[AuditedChange], o: &[AuditObligation]) -> Result<DurableCommit<()>, WeftonError> {
        if changes.iter().any(touches_records) { return Err(refused_write()); }
        self.0.project.commit_audited(changes, o)
    }
    fn acquire_file_lock(&self, p: &std::path::Path, o: &LockOptions) -> Result<Box<dyn AdvisoryLock>, WeftonError> { self.0.project.acquire_file_lock(p, o) }
}
struct RecordFailingState {
    inner: Arc<run_host_launch_support::State>,
    project: RecordFailingStore,
}
impl StatePorts for RecordFailingState {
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
    fn project_store(&self, project: &str) -> Result<&dyn StorePort, WeftonError> {
        self.inner.project_store(project)?;
        Ok(&self.project)
    }
}

#[test]
fn r8_run_record_write_failure_keeps_settlement_from_running() {
    let baseline = rig();
    let expected = baseline.session.run_host(&step_request("human:test"));
    assert!(expected.is_ok(), "baseline refused: {expected:?}");
    assert_eq!(run_rows(&baseline).len(), 4);

    let rig = build_rig(true, false);
    let outcome = rig.session.run_host(&step_request("human:test"));
    assert_eq!(
        reason(&outcome.unwrap_err()),
        Some("turn_answer_checkpoint_failed")
    );
    assert!(rig.recovery.settled.lock().unwrap().is_empty());
    assert!(run_rows(&rig).is_empty(), "no row can exist");
}

struct LowState(Arc<run_host_launch_support::State>);
struct LowDisk;
#[rustfmt::skip]
impl wefton_state_ports::filesystem::FilesystemPort for LowDisk {
    fn disk_space(&self, _: &std::path::Path) -> Result<(u64, u64), WeftonError> { Ok((100 * 1_073_741_824, 1_073_741_824)) }
    fn entry_stat(&self, _: &std::path::Path) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> { unreachable!() }
    fn real_path(&self, _: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> { unreachable!() }
    fn readable_dir(&self, _: &std::path::Path) -> Result<bool, WeftonError> { unreachable!() }
    fn checked_path(&self, _: &std::path::Path, _: bool) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> { unreachable!() }
    fn acquire(&self, _: &wefton_state_ports::filesystem::AcquisitionRequest) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> { unreachable!() }
    fn allocate_disposable_copy(&self, _: &wefton_state_ports::filesystem::AcquisitionRequest, _: &std::path::Path, _: &std::path::Path) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> { unreachable!() }
}
impl StatePorts for LowState {
    fn store(&self) -> &dyn StorePort {
        self.0.store()
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.0.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        &LowDisk
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.0.credentials()
    }
    fn project_store(&self, project: &str) -> Result<&dyn StorePort, WeftonError> {
        self.0.project_store(project)
    }
}
struct RefuseUsage;
type ResultOf<T> = Result<T, WeftonError>;

#[rustfmt::skip]
impl wefton_feature_ports::usage::UsageService for RefuseUsage {
    fn notice_body(&self, _: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate) -> ResultOf<String> { Err(failure(ErrorCode::Unsupported, "fixture")) }
    fn check(&self, _: &wefton_contracts::usage_check_records::CheckRequest, _: std::time::SystemTime) -> ResultOf<wefton_contracts::usage_check_records::UsageCheckResult> { Err(failure(ErrorCode::Unsupported, "fixture")) }
    fn collect_for_verification(&self, _: &[String], _: &wefton_contracts::usage_records::UsageLaunchContext) -> ResultOf<wefton_feature_ports::usage::VerificationUsageResult> { Err(failure(ErrorCode::Unsupported, "fixture")) }
    fn quota_before_turn(&self, _: &str, _: &str, _pool: &wefton_contracts::model_ids::SeatPool, _: bool, _: std::time::SystemTime) -> ResultOf<Option<wefton_feature_ports::usage::QuotaHold>> { Err(failure(ErrorCode::Unsupported, "fixture")) }
    fn budget_status(&self, _: &str, _: &str) -> ResultOf<wefton_foundation::core_error::JsonValue> { Err(failure(ErrorCode::Unsupported, "fixture")) }
    fn usage_status(&self, _: &str, _: &str) -> ResultOf<wefton_foundation::core_error::JsonValue> { Err(failure(ErrorCode::Unsupported, "fixture")) }
    fn admit_turn(&self, _: &wefton_feature_ports::usage::TurnReservationRequest, _: &str, _pool: &wefton_contracts::model_ids::SeatPool, _: bool, _: &wefton_feature_ports::usage::AdmissionToken, _: &wefton_state_ports::store::project_lock::ProjectLock) -> ResultOf<wefton_feature_ports::usage::PreTurnAdmission> {
        panic!("reservation must not be attempted")
    }
    fn refund_start_failure(&self, _: &wefton_feature_ports::usage::TurnReservationRequest, _: &str) -> ResultOf<bool> { Ok(true) }
}

#[test]
fn dg_floor_a1_host_refuses_before_reservation() {
    let rig = build_rig(false, true);
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_eq!(reason(&error), Some("disk_space_low"));
    nothing_launched(&rig);
}

fn register_seat_pool_accounts(rig: &Rig, count: usize) {
    for (order, label) in ["first", "second"].into_iter().take(count).enumerate() {
        wefton_usage::vendor_accounts::register(
            &rig.state.global,
            &wefton_usage::vendor_accounts::VendorAccount {
                vendor: "openai.codex".into(),
                label: label.into(),
                login_ref: format!("fixture-{label}"),
                order: order as u64,
            },
            &mut || Ok(()),
        )
        .unwrap();
    }
}

#[test]
fn seat_pool_hold_writer_and_host_admission_table() {
    use wefton_contracts::model_ids::SeatPool;
    use wefton_usage::runtime_holds::{self, HoldKind};
    const RUNTIME: &str = "openai.codex";
    for (stored, report, group) in [
        (Some("model1"), Some("served"), "served"),
        (None, Some("served"), "served"),
        (None, None, "default"),
    ] {
        for account_count in [1, 2] {
            for rate in [false, true] {
                let rig = rig();
                register_seat_pool_accounts(&rig, account_count);
                *rig.agents.stored_model.lock().unwrap() = stored.map(str::to_owned);
                *rig.transport.reported_model.lock().unwrap() = report.map(str::to_owned);
                rig.transport.fail_process.store(!rate, Ordering::SeqCst);
                rig.transport.fail_rate.store(rate, Ordering::SeqCst);
                rig.transport.rate_retry_ms.store(1000, Ordering::SeqCst);
                let request = step_request("human:test");
                assert!(
                    rig.session.run_host(&request).is_err(),
                    "{stored:?} {report:?} {rate}"
                );
                let holds = runtime_holds::peek_all(&rig.state.global, 0).unwrap();
                assert_eq!(holds.len(), 1, "{stored:?} {report:?} {rate}");
                let hold = &holds[0];
                assert_eq!(
                    (hold.pool(), hold.quota_group()),
                    ("openai.codex#first", group)
                );
                assert_eq!(matches!(hold.kind, HoldKind::Rate { .. }), rate);
                for (label, model, may_start) in [
                    ("first", report, false),
                    ("first", Some("other-model"), group != "default"),
                    ("second", report, true),
                ] {
                    let seat = SeatPool::new(RUNTIME, Some(label), model, None);
                    let allowed = wefton_sessions::runtime_pool_holds::admit(
                        &rig.state.global,
                        &seat,
                        0,
                        &mut || Ok(()),
                    )
                    .is_ok();
                    assert_eq!(allowed, may_start, "{stored:?} {report:?} {rate} {seat:?}");
                }

                rig.transport.fail_process.store(false, Ordering::SeqCst);
                rig.transport.fail_rate.store(false, Ordering::SeqCst);
                rig.requeue_fixture_message();
                rig.advance_clock_ms(1);
                let next = rig.session.run_host(&request);
                if account_count == 1 {
                    assert_eq!(
                        reason(&next.unwrap_err()),
                        Some("runtime_accounts_exhausted")
                    );
                } else {
                    assert!(next.is_ok(), "{next:?}");
                    assert_eq!(
                        rig.opened_requests()
                            .last()
                            .unwrap()
                            .account_login_ref
                            .as_deref(),
                        Some("fixture-second")
                    );
                }
            }
        }
    }
}

#[test]
fn seat_pool_request_without_a_report_is_still_unknown() {
    use wefton_feature_ports::launch_judge::{SeatAccount, seat_pool};
    let rig = rig();
    let mut request = step_request("human:test");
    request.model = Some("model1".into());
    rig.session
        .run_host(&request)
        .expect("explicit model starts");
    let rows = run_rows(&rig);
    assert_eq!(text_field(&rows["native-rpc"], "model"), "model1");
    let pool = seat_pool(
        &rig.state.project,
        "a1",
        "openai.codex",
        SeatAccount::Exact(None),
        None,
    )
    .unwrap();
    assert_eq!(pool.model(), None);
}

#[test]
fn seat_pool_quota_refusal_and_daily_count_use_the_selected_account_group() {
    use wefton_state_ports::audit::{AuditPort, sanitize_audit_event};
    use wefton_usage::runtime_holds;

    for daily in [false, true] {
        let rig = rig_with_real_usage();
        register_seat_pool_accounts(&rig, 2);
        if daily {
            *rig.limits.lock().unwrap() = JsonValue::Object(
                [(
                    "usage".into(),
                    JsonValue::Object(
                        [(
                            "fallback_turns_per_day".into(),
                            JsonValue::Number(JsonNumber::Unsigned(1)),
                        )]
                        .into(),
                    ),
                )]
                .into(),
            );
            rig.state
                .global
                .insert(
                    "budget-pool-turns",
                    &InsertRecord {
                        id: "first-account-charge".into(),
                        fields: [
                            (
                                "poolKey".into(),
                                JsonValue::String("openai.codex#first".into()),
                            ),
                            (
                                "runtimePluginId".into(),
                                JsonValue::String("openai.codex".into()),
                            ),
                            ("admissionMode".into(), JsonValue::String("fallback".into())),
                            (
                                "ts".into(),
                                JsonValue::String("1970-01-01T00:00:00.000Z".into()),
                            ),
                            ("state".into(), JsonValue::String("charged".into())),
                        ]
                        .into(),
                    },
                )
                .unwrap();
        }
        rig.state
            .project
            .insert(
                RECORDS,
                &InsertRecord {
                    id: "prior-account-turn".into(),
                    fields: [
                        ("agentId".into(), JsonValue::String("a1".into())),
                        ("runtimeId".into(), JsonValue::String("openai.codex".into())),
                        ("action".into(), JsonValue::String("send_turn".into())),
                        ("accountLabel".into(), JsonValue::String("first".into())),
                        ("tokensModel".into(), JsonValue::String("served".into())),
                        (
                            "at".into(),
                            JsonValue::String("1970-01-01T00:00:00.000Z".into()),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
        let request = step_request("human:test");
        rig.advance_clock_ms(1);
        if !daily {
            let fields = [
                ("runtime".into(), JsonValue::String("openai.codex".into())),
                (
                    "model_scope".into(),
                    JsonValue::String("served|sibling".into()),
                ),
                (
                    "resets_at".into(),
                    JsonValue::String("1970-01-01T00:01:00.000Z".into()),
                ),
            ]
            .into();
            let event = sanitize_audit_event(
                "system",
                "runtime.quota_exhausted",
                &JsonValue::Null,
                &JsonValue::Null,
                &JsonValue::Object(fields),
                &wefton_foundation::redact::held_value_registry(),
            )
            .unwrap();
            rig.state.audit.append(&event, &mut |_| {}).unwrap();
        }
        rig.session
            .run_host(&request)
            .expect("second account starts");
        let holds = runtime_holds::peek_all(&rig.state.global, 1).unwrap();
        assert_eq!(holds.len(), if daily { 1 } else { 2 }, "{daily} {holds:?}");
        let groups: std::collections::BTreeSet<_> = holds
            .iter()
            .map(|hold| {
                assert_eq!(hold.pool(), "openai.codex#first");
                assert_eq!(hold.reason, if daily { "turns_today" } else { "quota" });
                hold.quota_group()
            })
            .collect();
        assert!(groups.contains("served"));
        assert_eq!(groups.contains("sibling"), !daily);
        assert_eq!(
            rig.opened_requests()
                .last()
                .unwrap()
                .account_login_ref
                .as_deref(),
            Some("fixture-second")
        );
    }
}

#[test]
fn qrl_failed_process_records_quota_class() {
    let rig = rig();
    rig.transport.fail_process.store(true, Ordering::SeqCst);
    assert!(rig.session.run_host(&step_request("human:test")).is_err());
    let rows = run_rows(&rig);
    assert_eq!(
        text_field(&rows["native-rpc"], "failure_class"),
        "quota_exhausted"
    );
    // Words never set a Retry-After; the inferred quota end is the cap.
    assert_eq!(rows["native-rpc"].fields.get("retry_after_ms"), None);
    assert_eq!(
        rows["native-rpc"].fields.get("reset_after_ms"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(
            wefton_session_rules::runtime_failure::QUOTA_HOLD_END_CAP_MS
        )))
    );
    assert_eq!(
        rows["native-rpc"].fields.get("inferred"),
        Some(&JsonValue::Bool(false))
    );
    let hold = wefton_usage::runtime_holds::load(
        &rig.state.global,
        &wefton_usage::runtime_holds::HoldKey::new("openai.codex", "default").unwrap(),
        0,
        &mut || Ok(()),
    )
    .unwrap()
    .unwrap();
    assert!(matches!(
        hold.kind,
        wefton_usage::runtime_holds::HoldKind::Quota { .. }
    ));
    assert!(hold.notice_sent);
    assert_eq!(rig.transport.sent.lock().unwrap().len(), 1);
}

#[test]
fn host_rechecks_quota_when_runtime_did_not_name_a_reset() {
    use wefton_usage::runtime_holds::{self, HoldKey, HoldKind};

    let rig = rig();
    // The transport, not the words in its diagnostic, names a quota fault.
    rig.transport.fail_process.store(true, Ordering::SeqCst);
    let now = 100_000;
    rig.clock.millis.store(now, Ordering::SeqCst);
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_eq!(reason(&error), Some("runtime_quota_held"));
    let key = HoldKey::for_model("openai.codex", None).unwrap();
    let deadline = now + 300_000;
    let hold = runtime_holds::peek(&rig.state.global, &key, deadline - 1)
        .unwrap()
        .unwrap();
    assert_eq!(
        hold.kind,
        HoldKind::Quota {
            reset_at: Some(deadline)
        }
    );
    assert!(
        runtime_holds::peek(&rig.state.global, &key, deadline)
            .unwrap()
            .is_none()
    );
}

#[test]
fn seat_plan_uses_account_holds_when_reporting_availability() {
    use wefton_contracts::usage_records::{
        MeasurementBasis, QuotaIdentity, ReadingCompleteness, ResetSemantics, UsageBinding,
    };
    use wefton_dispatcher_rules::route::{CatalogHold, CatalogModel};
    use wefton_feature_ports::sessions::SeatProposalOutcome;
    use wefton_usage::runtime_holds::{self, HoldKey, HoldKind, RuntimeHold};
    use wefton_usage::vendor_accounts::{self, VendorAccount};
    use wefton_usage_rules::read_parse::{NormalizedRead, NormalizedWindow};

    let rig = build_rig_with_retained(false, true);
    let runtime = "openai.codex";
    let model = "gpt-5.6-astra";
    *rig.retained
        .as_ref()
        .unwrap()
        .routing_catalog
        .lock()
        .unwrap() = Some(vec![CatalogModel {
        runtime: runtime.into(),
        model: model.into(),
        available: true,
        efforts: vec!["high".into()],
        class: None,
        is_main_model: true,
        load_count: 0,
        quota_pct: None,
        blocked_hours_left: None,
        effort_required: true,
        hold: Some(CatalogHold {
            exhausted: false,
            reason: "held".into(),
        }),
        cost_rank: 1,
        pace_allowance: None,
        pace_hours_left: None,
        pace_remaining: None,
        pace_window: None,
        pace_unknown_why: None,
    }]);
    let register = |label: &str, order| {
        vendor_accounts::register(
            &rig.state.global,
            &VendorAccount {
                vendor: runtime.into(),
                label: label.into(),
                login_ref: format!("fixture-{label}"),
                order,
            },
            &mut || Ok(()),
        )
        .unwrap();
    };
    let set = |key, kind| {
        runtime_holds::set(
            &rig.state.global,
            RuntimeHold {
                key,
                set_at: 0,
                reason: "fixture".into(),
                kind,
                notice_sent: false,
            },
            "system",
            &mut || Ok(()),
        )
        .unwrap();
    };
    register("first", 0);
    set(
        HoldKey::of_seat(
            &rig.state.global,
            &wefton_contracts::model_ids::SeatPool::new(runtime, Some("first"), Some(model), None),
        )
        .unwrap(),
        HoldKind::Quota { reset_at: None },
    );
    set(
        HoldKey::for_model(runtime, Some(model)).unwrap(),
        HoldKind::Rate {
            attempt: 1,
            next_eligible: 300_000,
            retry_after: None,
        },
    );
    let proposal = || {
        let plan = rig
            .session
            .plan_seats_needed("p1", "t1", "human:test", &[("worker".into(), 1)], "T3")
            .unwrap()
            .unwrap();
        plan.proposals.into_iter().next().unwrap().outcome
    };
    let unknown = proposal();
    register("second", 1);
    let rate_only = proposal();

    let binding = UsageBinding {
        project_id: "p1".into(),
        runtime_or_route_id: runtime.into(),
        opaque_source_binding: "source".into(),
        pool_model_associations: vec![],
        selected_at: std::time::UNIX_EPOCH,
        assigned_at: None,
        statuses: Default::default(),
        agent_id: Some("a1".into()),
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    };
    let read = NormalizedRead {
        windows: vec![NormalizedWindow {
            quota: QuotaIdentity {
                project_id: "p1".into(),
                runtime_or_route_id: runtime.into(),
                opaque_source_id: "source".into(),
                pool: "main".into(),
                window: "weekly".into(),
                model_scope: None,
            },
            used_percent: Some(95.0),
            remaining_percent: Some(5.0),
            reset_at_utc: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(900)),
            reset_semantics: ResetSemantics::Unknown,
            basis: MeasurementBasis::Measured,
        }],
        completeness: ReadingCompleteness::Complete,
        missing: vec![],
        reason: None,
        stage: None,
    };
    let obj = |key: &str, value| JsonValue::Object([(key.into(), value)].into());
    *rig.limits.lock().unwrap() = obj(
        "usage",
        obj(
            "pacing",
            obj(
                "reserve_percent_by_runtime",
                obj(runtime, JsonValue::Number(JsonNumber::Unsigned(10))),
            ),
        ),
    );
    wefton_usage::read_state::record_read(
        &wefton_usage::read_state::read_state(rig.state.clone()),
        &binding,
        &read,
        std::time::UNIX_EPOCH,
    )
    .unwrap();
    *rig.agents.bindings.lock().unwrap() = vec![binding];
    let reserve_and_rate = proposal();

    assert!(
        matches!(&unknown, SeatProposalOutcome::Hold { ends_at: None, .. })
            && matches!(&rate_only, SeatProposalOutcome::Hold { ends_at: Some(at), .. } if at.starts_with("1970-01-01T00:05:"))
            && matches!(&reserve_and_rate, SeatProposalOutcome::Hold { ends_at: Some(at), .. } if at.starts_with("1970-01-01T00:15:")),
        "unknown account deadline: {unknown:?}; rate hold only: {rate_only:?}; reserve and rate: {reserve_and_rate:?}",
    );
}

#[test]
fn qrl_existing_quota_hold_refuses_before_runtime_launch() {
    use wefton_usage::runtime_holds::{self, HoldKind, RuntimeHold};
    let rig = rig();
    runtime_holds::set(
        &rig.state.global,
        RuntimeHold {
            key: wefton_usage::runtime_holds::HoldKey::new("openai.codex", "default").unwrap(),
            set_at: 0,
            reason: "quota".into(),
            kind: HoldKind::Quota { reset_at: None },
            notice_sent: false,
        },
        "system",
        &mut || Ok(()),
    )
    .unwrap();
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_eq!(reason(&error), Some("runtime_quota_held"));
    nothing_launched(&rig);
}

#[test]
fn seat_plan_warns_when_reviewer_shares_the_second_workers_vendor() {
    use wefton_dispatcher_rules::route::CatalogModel;
    use wefton_feature_ports::sessions::SeatProposalOutcome;

    let rig = build_rig_with_retained(false, true);
    let row = |runtime: &str, model: &str| CatalogModel {
        runtime: runtime.into(),
        model: model.into(),
        available: true,
        efforts: vec!["high".into()],
        class: None,
        is_main_model: true,
        load_count: 0,
        quota_pct: None,
        blocked_hours_left: None,
        effort_required: runtime == "openai.codex",
        hold: None,
        cost_rank: 1,
        pace_allowance: None,
        pace_hours_left: None,
        pace_remaining: None,
        pace_window: None,
        pace_unknown_why: None,
    };
    *rig.retained
        .as_ref()
        .unwrap()
        .routing_catalog
        .lock()
        .unwrap() = Some(vec![
        row("openai.codex", "gpt-5.6-astra"),
        row("meta.muse", "muse-wonder-1.3"),
    ]);
    let plan = rig
        .session
        .plan_seats_needed(
            "p1",
            "t1",
            "human:test",
            &[("worker".into(), 2), ("reviewer".into(), 1)],
            "T3",
        )
        .unwrap()
        .unwrap();
    let SeatProposalOutcome::Proposed { runtime: first, .. } = &plan.proposals[0].outcome else {
        panic!("first worker was not proposed: {plan:?}");
    };
    let SeatProposalOutcome::Proposed {
        runtime: second, ..
    } = &plan.proposals[1].outcome
    else {
        panic!("second worker was not proposed: {plan:?}");
    };
    let SeatProposalOutcome::Proposed {
        runtime: reviewer,
        same_vendor_note,
        ..
    } = &plan.proposals[2].outcome
    else {
        panic!("reviewer was not proposed: {plan:?}");
    };
    assert_ne!(first, second, "{plan:?}");
    assert_eq!(second, reviewer, "{plan:?}");
    assert!(
        same_vendor_note
            .as_ref()
            .is_some_and(|note| note.contains("shares a vendor")),
        "{plan:?}"
    );
}

#[test]
fn failover_quota_hold_write_returns_store_error() {
    use wefton_state_ports::audit::{AuditPort, sanitize_audit_event};

    let rig = rig_with_real_usage();
    for (order, label) in ["primary", "secondary"].into_iter().enumerate() {
        wefton_usage::vendor_accounts::register(
            &rig.state.global,
            &wefton_usage::vendor_accounts::VendorAccount {
                vendor: "openai.codex".into(),
                label: label.into(),
                login_ref: format!("fixture-{label}"),
                order: order as u64,
            },
            &mut || Ok(()),
        )
        .unwrap();
    }
    let event = sanitize_audit_event(
        "system",
        "runtime.quota_exhausted",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Object(
            [
                ("runtime".into(), JsonValue::String("openai.codex".into())),
                (
                    "resets_at".into(),
                    JsonValue::String("1970-01-01T00:01:00.000Z".into()),
                ),
            ]
            .into(),
        ),
        &wefton_foundation::redact::held_value_registry(),
    )
    .unwrap();
    rig.state.audit.append(&event, &mut |_| {}).unwrap();
    rig.state.global.fail_insert_once("runtime-holds");

    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .expect_err("quota-held turn cannot launch");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert!(
        rig.state
            .global
            .list("runtime-holds", &|_| true)
            .unwrap()
            .is_empty(),
        "the failed hold must not be silently retried"
    );
    assert!(rig.opened_requests().is_empty());
    assert!(rig.transport.sent.lock().unwrap().is_empty());
    assert!(!rig.routed.load(Ordering::SeqCst));
}

#[test]
fn qrl_failed_rate_turn_sets_hold_without_resending() {
    let rig = rig();
    rig.transport.fail_rate.store(true, Ordering::SeqCst);
    rig.transport.rate_retry_ms.store(3000, Ordering::SeqCst);
    assert!(rig.session.run_host(&step_request("human:test")).is_err());
    let hold = wefton_usage::runtime_holds::load(
        &rig.state.global,
        &wefton_usage::runtime_holds::HoldKey::new("openai.codex", "default").unwrap(),
        0,
        &mut || Ok(()),
    )
    .unwrap()
    .unwrap();
    // Use the transport's typed deadline when the display text differs.
    match hold.kind {
        wefton_usage::runtime_holds::HoldKind::Rate {
            next_eligible,
            retry_after,
            ..
        } => {
            assert_eq!(next_eligible, hold.set_at + 3000);
            assert_eq!(retry_after, Some(hold.set_at + 3000));
        }
        kind => panic!("rate hold expected, got {kind:?}"),
    }
    assert_eq!(rig.transport.sent.lock().unwrap().len(), 1);
}

#[test]
fn qrl_held_message_remains_selectable_after_clear() {
    use wefton_usage::runtime_holds::{self, HoldKind, RuntimeHold};
    let rig = rig();
    runtime_holds::set(
        &rig.state.global,
        RuntimeHold {
            key: wefton_usage::runtime_holds::HoldKey::new("openai.codex", "default").unwrap(),
            set_at: 0,
            reason: "quota".into(),
            kind: HoldKind::Quota { reset_at: None },
            notice_sent: false,
        },
        "system",
        &mut || Ok(()),
    )
    .unwrap();
    assert_eq!(
        reason(
            &rig.session
                .run_host(&step_request("human:test"))
                .unwrap_err()
        ),
        Some("runtime_quota_held")
    );
    assert!(!rig.routed.load(Ordering::SeqCst));
    runtime_holds::clear(
        &rig.state.global,
        &wefton_usage::runtime_holds::HoldKey::new("openai.codex", "default")
            .unwrap()
            .seat_pool(),
        0,
        "human:test",
        false,
        false,
        &mut || Ok(()),
    )
    .unwrap();
    assert!(rig.session.run_host(&step_request("human:test")).is_ok());
}

#[test]
fn qrl_rate_attempt_progresses_across_host_turns() {
    let rig = rig();
    rig.transport.fail_rate.store(true, Ordering::SeqCst);
    *rig.transport.rate_text.lock().unwrap() = "HTTP 429".into();
    let mut now = 100_000;
    for attempt in 1..=3 {
        rig.clock.millis.store(now, Ordering::SeqCst);
        assert!(rig.session.run_host(&step_request("human:test")).is_err());
        let row = rig
            .state
            .global
            .list("runtime-holds", &|_| true)
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(
            row.fields.get("attempt"),
            Some(&JsonValue::Number(JsonNumber::Unsigned(attempt)))
        );
        let Some(JsonValue::Number(JsonNumber::Unsigned(next))) = row.fields.get("next") else {
            panic!("missing deadline")
        };
        if attempt < 3 {
            assert!(*next >= now && *next <= now + 2000 * attempt);
            now = *next;
        } else {
            assert_eq!(*next, now);
            assert_eq!(row.fields.get("notice_sent"), Some(&JsonValue::Bool(true)));
            assert_eq!(row.fields.get("active"), Some(&JsonValue::Bool(false)));
        }
        rig.routed.store(false, Ordering::SeqCst);
    }
    rig.transport.fail_rate.store(false, Ordering::SeqCst);
    assert!(rig.session.run_host(&step_request("human:test")).is_ok());
    rig.routed.store(false, Ordering::SeqCst);
    rig.transport.fail_rate.store(true, Ordering::SeqCst);
    assert!(rig.session.run_host(&step_request("human:test")).is_err());
    let row = rig
        .state
        .global
        .list("runtime-holds", &|_| true)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(
        row.fields.get("attempt"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1)))
    );
}

#[test]
fn qrl_rate_above_cap_holds_until_provider_deadline() {
    let rig = rig();
    // A TYPED Retry-After above the cap holds until the provider's
    // deadline; the same words never would.
    let failed = tc::TurnResult {
        failure_class: Some(tc::FailureClass::RateLimited),
        failure_detail: Some("slow down".into()),
        failure_retry_after_ms: Some(86_401_000),
        quota_windows: Vec::new(),
        refusals: Vec::new(),
        ok: false,
        status: tc::TurnStatus::Failed,
        reply: None,
        reason: Some("RateLimited".into()),
        turn_id: "turn-typed-retry".into(),
        runtime_session_id: "fixture-runtime-session".into(),
        request_message_ids: vec!["m1".into()],
        addressed_message_ids: Vec::new(),
        duration_ms: 1,
        exit_code: Some(1),
        os_error_code: None,
        cleanup: tc::CleanupStatus::VerifiedStopped,
        usage: None,
    };
    rig.script_turn(failed);
    assert!(rig.session.run_host(&step_request("human:test")).is_err());
    assert_eq!(rig.transport.sent.lock().unwrap().len(), 1);
    rig.routed.store(false, Ordering::SeqCst);
    rig.clock.millis.store(86_400_999, Ordering::SeqCst);
    let refused = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_eq!(reason(&refused), Some("runtime_rate_held"));
    assert!(!rig.routed.load(Ordering::SeqCst));
    assert_eq!(rig.transport.sent.lock().unwrap().len(), 1);
    rig.clock.millis.store(86_401_000, Ordering::SeqCst);
    assert!(rig.session.run_host(&step_request("human:test")).is_ok());
    assert_eq!(rig.transport.sent.lock().unwrap().len(), 2);
}

#[test]
fn qrl_rate_words_retry_after_ignores_words_for_the_deadline() {
    let rig = rig();
    rig.transport.fail_rate.store(true, Ordering::SeqCst);
    *rig.transport.rate_text.lock().unwrap() = "HTTP 429 Retry-After: 86401".into();
    assert!(rig.session.run_host(&step_request("human:test")).is_err());
    // Display text in an already normalized result cannot supply a
    // deadline, but the answered refusal still holds its rate row.
    let rows = rig.state.global.list("runtime-holds", &|_| true).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].fields["retry_after"], JsonValue::Null);
    assert_eq!(rows[0].fields["active"], JsonValue::Bool(true));
    assert_eq!(
        rows[0].fields["attempt"],
        JsonValue::Number(JsonNumber::Unsigned(1))
    );
}

#[test]
fn qrl_lost_fence_does_not_write_rate_hold() {
    let rig = rig();
    rig.transport.fail_rate.store(true, Ordering::SeqCst);
    rig.transport
        .lose_lock_in_turn
        .store(true, Ordering::SeqCst);
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_lock_lost(&error);
    assert!(
        rig.state
            .global
            .list("runtime-holds", &|_| true)
            .unwrap()
            .is_empty()
    );
}
