#![allow(dead_code, unused_imports)]

#[path = "run_host_launch_support/mod.rs"]
pub(crate) mod run_host_launch_support;
use run_host_launch_support::{
    AllowAll, FixedClock, RecoveryBinding, bound_message_recovery,
    record_failing::{RecordFailingState, RecordFailingStore},
};
use settlement_refusal::SettlementRefusingState;
#[path = "run_host_launch_support/adapters.rs"]
mod adapters;
#[allow(dead_code, unused_imports)]
#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;
#[path = "run_host_launch_support/dispatch_test_owners.rs"]
mod owners;
#[path = "run_host_launch_support/settlement_refusal.rs"]
mod settlement_refusal;
#[path = "u_role_dispatch_host/turn_start.rs"]
mod turn_start;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use wefton_contracts::turn_contract as tc;
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::transport::{RuntimeOpenRequest, RuntimeWriteAccess, TransportPort};
use wefton_feature_ports::agents::{AgentLockHandle, AgentLockRequest, AgentService};
use wefton_feature_ports::compose::{
    BoundService, ServiceSlot, bind_service, bound_service, open_service_graph, service_graph,
    service_handles,
};
use wefton_feature_ports::messages::{
    MessageRecovery, MessageService, ReplySettlement, SettlementResult,
};
use wefton_feature_ports::sessions::{SessionHostRequest, SessionService};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_sessions::session_command::host_run_record::COLLECTION as RECORDS;
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StatePorts, StorePort, StoredRecord, VersionedPatch,
};

pub(crate) fn failure(code: ErrorCode, reason: &str) -> WeftonError {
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

type QueuedAsk = (
    String,
    Option<String>,
    Option<String>,
    bool,
    bool,
    Option<String>,
);

struct LeaseMode {
    leases: wefton_agents::lease_store::LeaseStore,
    clock: Arc<FixedClock>,
}

struct Agents {
    inner: owners::Owners,
    locks: Locks,
    status: Mutex<String>,
    role: Mutex<String>,
    retire_on_lock: AtomicBool,
    lease: Mutex<Option<LeaseMode>>,
    changed_after_lock: Mutex<Option<(String, Option<String>)>>,
    queue: Mutex<Vec<QueuedAsk>>,
    fail_seat: AtomicBool,
}
macro_rules! unsupported_agent_ops {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => { $(fn $name(&self, $($arg:$ty),*) -> $ret { let _ = ($($arg,)*); Err(failure(ErrorCode::Unsupported, "unused agent operation")) })* };
}
use wefton_contracts::usage_records as ucr;
use wefton_feature_ports::{agents as ag, messages as me, sessions as se};
#[rustfmt::skip]
impl AgentService for Agents {
    unsupported_agent_ops! {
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
    fn wait_run(_run_id: &str, _timeout: std::time::Duration) -> Result<JsonValue, WeftonError>;
    fn agent_runs(_agent: Option<&str>, _project_id: Option<&str>, _finalize: Option<&str>, _actor: Option<&str>, _force: bool, _reason: Option<&str>) -> Result<Vec<JsonValue>, WeftonError>;
    fn request_status(_project_id: &str, _request_message_id: &str) -> Result<JsonValue, WeftonError>;
    fn runner_status(_project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError>;
    fn active_worktree_count(project_id: &str) -> Result<usize, WeftonError>;
    }
    fn current_leader(&self, project_id: &str) -> Result<Option<String>, WeftonError> {
        if let Some(mode) = self.lease.lock().unwrap().as_ref() {
            return Ok(wefton_agents::lease_store::live_leader(
                &mode.leases,
                project_id,
                mode.clock.now(),
            )?
            .map(|view| view.leader_id));
        }
        Ok((project_id == "p1").then(|| "lead".into()))
    }
    fn roster(&self, project_id: &str) -> Result<Vec<ag::AgentRosterEntry>, WeftonError> {
        if project_id != "p1" {
            return Ok(Vec::new());
        }
        Ok(["a1", "lead"].into_iter().map(|agent| ucr::UsageBinding {
            project_id: "p1".into(),
            runtime_or_route_id: "openai.codex".into(),
            opaque_source_binding: "fixture".into(),
            pool_model_associations: Vec::new(),
            selected_at: std::time::UNIX_EPOCH,
            assigned_at: None,
            statuses: Default::default(),
            agent_id: Some(agent.into()),
            current_turn: None,
            latest_admitted_turn_start: None,
            configured: false,
        }).collect())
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
        if id == "a1" {
            row.insert("status".into(), JsonValue::String(self.status.lock().unwrap().clone()));
            row.insert("role".into(), JsonValue::String(self.role.lock().unwrap().clone()));
        }
        row.insert("name".into(), JsonValue::String("fixture-name".into()));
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
    fn resolve_agent_id(&self, name: &str, _: Option<&str>) -> Result<String, WeftonError> { if name == "a1" || (name == "w1" && !self.fail_seat.load(Ordering::SeqCst)) { Ok(name.into()) } else { Err(failure(ErrorCode::NotFound, "seat missing")) } }
    fn begin_ask(&self, request: &se::AskRequest) -> Result<JsonValue, WeftonError> { self.queue.lock().unwrap().push((request.agent.clone(), request.from.clone(), request.task.clone(), request.task_assign, request.write, request.request_id.clone())); Ok(JsonValue::Null) }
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
    reply: Mutex<String>,
    reply_queue: Mutex<std::collections::VecDeque<String>>,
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
    fail_before_accept: AtomicBool,
    scripted_failures: Mutex<std::collections::VecDeque<(bool, bool, String)>>,
    expired_login: AtomicBool,
    open_count: AtomicUsize,
}
const REPLY: &str = "DISPATCH t1: seat w1; tier T2; review full; reviewer any";
impl TransportPort for Transport {
    fn runtime_id(&self) -> Option<&str> {
        Some("openai.codex")
    }
    fn preflight_runtime(&self) -> Result<(), WeftonError> {
        if self.expired_login.load(Ordering::SeqCst) {
            return Err(failure(
                ErrorCode::PluginNotReady,
                "Sign in with wefton login codex",
            ));
        }
        Ok(())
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
        if let Some((not_sent, accepted, message)) =
            self.scripted_failures.lock().unwrap().pop_front()
        {
            if accepted {
                on_accept("runtime-turn")?;
            }
            let mut error = failure(ErrorCode::Unsupported, &message);
            let class = if message.starts_with("503 ") {
                "overloaded"
            } else {
                "provider_error"
            };
            error
                .details
                .insert("failure_class".into(), JsonValue::String(class.into()));

            // Shaped as a transport shapes a vendor send error: the raw
            // message for display, the masked words for the retry read.
            error
                .details
                .insert("message".into(), JsonValue::String(message.clone()));
            error.details.insert(
                wefton_contracts::vendor_fault::VENDOR_WORDS_DETAIL_KEY.into(),
                JsonValue::String(message.clone()),
            );
            if not_sent {
                error
                    .details
                    .insert("send_state".into(), JsonValue::String("not_sent".into()));
            }
            return Err(error);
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
            return Err(failure(ErrorCode::Unsupported, "turn cancelled"));
        }
        let reply = self
            .reply_queue
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| self.reply.lock().unwrap().clone());
        if reply.starts_with("fixture-running-processes:") {
            on_event(tc::TurnEvent {
                turn_id: request.turn_id.clone(),
                runtime_session_id: request.runtime_session_id.clone(),
                request_message_ids: vec![request.message_id.clone()],
                observed_at: std::time::UNIX_EPOCH,
                event: tc::TurnEventKind::Progress {
                    detail: JsonValue::Object(
                        [
                            ("kind".into(), JsonValue::String("running_processes".into())),
                            (
                                "names".into(),
                                JsonValue::Array(vec![
                                    JsonValue::String("cargo".into()),
                                    JsonValue::String("rustc".into()),
                                ]),
                            ),
                        ]
                        .into(),
                    ),
                },
            });
        }
        on_event(tc::TurnEvent {
            turn_id: request.turn_id.clone(),
            runtime_session_id: request.runtime_session_id.clone(),
            request_message_ids: vec![request.message_id.clone()],
            observed_at: std::time::UNIX_EPOCH,
            event: tc::TurnEventKind::Completed {
                reply: reply.clone(),
            },
        });
        let cleanup = if reply.starts_with("cleanup-unconfirmed") {
            tc::CleanupStatus::CleanupUnconfirmed
        } else {
            tc::CleanupStatus::VerifiedStopped
        };
        let (ok, status, reason) = run_host_launch_support::scripted_end(&reply);
        let draft = reply
            .strip_prefix(run_host_launch_support::ENDED_WITH_DRAFT)
            .map(str::to_owned);
        Ok(tc::TurnResult {
            failure_class: None,
            failure_detail: None,
            failure_retry_after_ms: None,
            quota_windows: Vec::new(),
            refusals: Vec::new(),
            ok,
            status,
            reply: draft.or_else(|| ok.then_some(reply)),
            reason,
            turn_id: request.turn_id.clone(),
            runtime_session_id: request.runtime_session_id.clone(),
            request_message_ids: vec![request.message_id.clone()],
            addressed_message_ids: vec![request.message_id.clone()],
            duration_ms: 1,
            exit_code: Some(0),
            os_error_code: None,
            cleanup,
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
    services: Arc<wefton_feature_ports::compose::ServiceHandles>,
    session: Arc<dyn SessionService>,
    state: Arc<run_host_launch_support::State>,
    clock: Arc<FixedClock>,
    transport: Arc<Transport>,
    locks: Locks,
    agents: Arc<Agents>,
    recovery: Arc<Recovery>,
    production_recovery: Option<Arc<dyn MessageRecovery>>,
    limits: Arc<Mutex<JsonValue>>,
    owner: Arc<owners::Owners>,
}

fn rig() -> Rig {
    build_rig(false)
}

fn build_rig(fail_records: bool) -> Rig {
    build_rig_with_filesystem(fail_records, None)
}

struct FilesystemOverride {
    inner: Arc<run_host_launch_support::State>,
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
}
impl StatePorts for FilesystemOverride {
    fn store(&self) -> &dyn StorePort {
        self.inner.store()
    }
    fn project_store(&self, project: &str) -> Result<&dyn StorePort, WeftonError> {
        self.inner.project_store(project)
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.inner.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.filesystem.as_ref()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.inner.credentials()
    }
}

/// Which join-refusal write a stop-the-world test fails next: the refusal
/// row, the ask or escalation message, or the refusal audit. `kind`
/// selects the error each fault carries; every kind keeps the intent and
/// the round runs again.
struct JoinFaults {
    fail_row: AtomicBool,
    fail_send: AtomicBool,
    fail_tell_send: AtomicBool,
    fail_audit: AtomicBool,
    kind: AtomicU8,
    /// Optional explicit ErrorCode index (0..14), overriding `kind` when < 14.
    code: AtomicU8,
    /// Fails every `tasks` update except the error note.
    fail_deep_tasks: AtomicBool,
}

const ALL_ERROR_CODES: [ErrorCode; 14] = [
    ErrorCode::InvalidInput,
    ErrorCode::NotFound,
    ErrorCode::Conflict,
    ErrorCode::Forbidden,
    ErrorCode::ApprovalRequired,
    ErrorCode::LimitExceeded,
    ErrorCode::CycleDetected,
    ErrorCode::InvalidTransition,
    ErrorCode::StaleEpoch,
    ErrorCode::Unsupported,
    ErrorCode::PluginNotReady,
    ErrorCode::Incompatible,
    ErrorCode::IntegrityFailure,
    ErrorCode::IoError,
];

/// A busy store: `lock_timeout`.
const FAULT_LOCK: u8 = 0;
/// A full disk: `disk_full`.
const FAULT_DISK: u8 = 1;
/// A bare io failure with no reason at all.
const FAULT_IO: u8 = 2;
/// The request is not valid: final, the intent goes.
const FAULT_INVALID: u8 = 3;
/// The seat is no longer the assignee: final, the intent goes.
const FAULT_FENCED: u8 = 4;
/// The epoch is stale: final, the intent goes.
const FAULT_STALE: u8 = 5;
/// The task is closed: final, the intent goes.
const FAULT_CLOSED: u8 = 6;

fn lock_timeout_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "lock wait timed out".into(),
        details: [("reason".into(), JsonValue::String("lock_timeout".into()))].into(),
    }
}

fn disk_full_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "no space left on device".into(),
        details: [("reason".into(), JsonValue::String("disk_full".into()))].into(),
    }
}

fn bare_io_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "input/output error".into(),
        details: Default::default(),
    }
}

fn fault_error(faults: &JoinFaults) -> WeftonError {
    let idx = faults.code.load(Ordering::SeqCst) as usize;
    if let Some(&code) = ALL_ERROR_CODES.get(idx) {
        return WeftonError {
            code,
            message: format!("injected {code:?}"),
            details: [(
                "reason".into(),
                JsonValue::String(format!("injected_{code:?}").to_lowercase()),
            )]
            .into(),
        };
    }
    match faults.kind.load(Ordering::SeqCst) {
        FAULT_DISK => disk_full_error(),
        FAULT_IO => bare_io_error(),
        FAULT_INVALID => failure(ErrorCode::InvalidInput, "invalid_research_report"),
        FAULT_FENCED => failure(ErrorCode::Forbidden, "task_owner_fenced"),
        FAULT_STALE => failure(ErrorCode::StaleEpoch, "dispatch_claim_stale"),
        FAULT_CLOSED => failure(ErrorCode::InvalidTransition, "task_report_task_closed"),
        _ => lock_timeout_error(),
    }
}

fn refusals_len(row: &StoredRecord) -> usize {
    match row.fields.get("restack") {
        Some(JsonValue::Object(restack)) => match restack.get("refusals") {
            Some(JsonValue::Array(entries)) => entries.len(),
            _ => 0,
        },
        _ => 0,
    }
}

struct JoinFaultStore {
    inner: Arc<dyn StatePorts>,
    project: String,
    faults: Arc<JoinFaults>,
}

impl JoinFaultStore {
    fn store(&self) -> Result<&dyn StorePort, WeftonError> {
        self.inner.project_store(&self.project)
    }
}

impl JoinFaultStore {
    fn check_insert(&self, c: &str, r: &InsertRecord) -> Result<(), WeftonError> {
        if c == "messages" {
            let key = match r.fields.get("idempotency_key") {
                Some(JsonValue::String(k)) => k.as_str(),
                _ => "",
            };
            let hit_join = self.faults.fail_send.load(Ordering::SeqCst)
                && (key.starts_with("join-refusal:") || key.starts_with("join-escalation:"));
            let hit_tell = self.faults.fail_tell_send.load(Ordering::SeqCst)
                && (key.starts_with("worker-report-waiting:")
                    || key.starts_with("verdict-unrecorded:"));
            if hit_join || hit_tell {
                return Err(fault_error(&self.faults));
            }
        }
        Ok(())
    }
}

#[rustfmt::skip]
impl StorePort for JoinFaultStore {
    fn run_project_command(&self, p: &str, r: bool, d: Option<&[&str]>, op: &mut dyn FnMut() -> Result<(), WeftonError>) -> Result<(), WeftonError> { self.store()?.run_project_command(p, r, d, op) }
    fn in_project_command(&self) -> bool { self.store().is_ok_and(|s| s.in_project_command()) }
    fn get(&self, c: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> { self.store()?.get(c, id) }
    fn list(&self, c: &str, p: &dyn Fn(&StoredRecord) -> bool) -> Result<Vec<StoredRecord>, WeftonError> { self.store()?.list(c, p) }
    fn insert(&self, c: &str, r: &InsertRecord) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.check_insert(c, r)?;
        self.store()?.insert(c, r)
    }
    fn update(&self, c: &str, id: &str, v: Option<u64>, f: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if c == "tasks" && self.faults.fail_deep_tasks.load(Ordering::SeqCst) {
            // Only the error note touches nothing but the two report
            // fields: run the patch on a clone to see which write this
            // is. The live run below repeats it; the live row is
            // untouched when the fault hits.
            if let Ok(Some(current)) = self.store()?.get(c, id) {
                let mut probe = current.clone();
                if f(&mut probe).is_ok() {
                    let note_only = probe
                        .fields
                        .iter()
                        .chain(current.fields.iter())
                        .all(|(key, _)| {
                            key == "workerReportFailure"
                                || key == "workerReportMessage"
                                || probe.fields.get(key) == current.fields.get(key)
                        });
                    if !note_only {
                        let changed: Vec<&str> = probe
                            .fields
                            .keys()
                            .chain(current.fields.keys())
                            .map(String::as_str)
                            .filter(|key| {
                                *key != "workerReportFailure"
                                    && *key != "workerReportMessage"
                                    && probe.fields.get(*key) != current.fields.get(*key)
                            })
                            .collect();
                        eprintln!("deep fault fires on tasks/{id}: {changed:?}");
                        return Err(fault_error(&self.faults));
                    }
                }
            }
        }
        if c == "tasks" && self.faults.fail_row.load(Ordering::SeqCst) {
            // Only the refusal-row write grows `restack.refusals`: run the
            // patch on a clone to see which write this is. These patches
            // are pure field writes, so the live run below repeats it; the
            // live row is untouched when the fault hits.
            if let Ok(Some(current)) = self.store()?.get(c, id) {
                let mut probe = current.clone();
                if f(&mut probe).is_ok() && refusals_len(&probe) > refusals_len(&current) {
                    return Err(fault_error(&self.faults));
                }
            }
        }
        self.store()?.update(c, id, v, f)
    }
    fn update_many(&self, c: &str, p: &[VersionedPatch]) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> { self.store()?.update_many(c, p) }
    fn delete(&self, c: &str, id: &str, v: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> { self.store()?.delete(c, id, v) }
    fn prune(&self, c: &str, p: &dyn Fn(&StoredRecord) -> bool, l: bool) -> Result<Vec<String>, WeftonError> { self.store()?.prune(c, p, l) }
    fn archive_and_prune(&self, c: &str, a: &str, p: &dyn Fn(&StoredRecord) -> bool, f: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>) -> Result<DurableCommit<Vec<String>>, WeftonError> { self.store()?.archive_and_prune(c, a, p, f) }
    fn commit_batch(&self, changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        for change in changes {
            if let AuditedChange::Insert { collection, record } = change {
                self.check_insert(collection, record)?;
            }
        }
        self.store()?.commit_batch(changes)
    }
    fn commit_audited(&self, changes: &[AuditedChange], o: &[AuditObligation]) -> Result<DurableCommit<()>, WeftonError> { self.store()?.commit_audited(changes, o) }
    fn commit_audited_at_head(&self, changes: &[AuditedChange], o: &[AuditObligation]) -> Result<DurableCommit<()>, WeftonError> { self.store()?.commit_audited_at_head(changes, o) }
    fn acquire_file_lock(&self, p: &std::path::Path, o: &LockOptions) -> Result<Box<dyn AdvisoryLock>, WeftonError> { self.store()?.acquire_file_lock(p, o) }
}

struct JoinFaultAudit {
    inner: Arc<dyn StatePorts>,
    faults: Arc<JoinFaults>,
}

impl wefton_state_ports::audit::AuditPort for JoinFaultAudit {
    fn read_tail(
        &self,
        limit: usize,
        on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        self.inner.audit().read_tail(limit, on_read)
    }
    fn read_since(
        &self,
        after_seq: u64,
        on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        self.inner.audit().read_since(after_seq, on_read)
    }
    fn append(
        &self,
        event: &wefton_state_ports::audit::SanitizedAuditEvent,
        on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
        // The gate is set only around the sweep that must stop at the
        // refusal audit; no other audit in that round propagates.
        if self.faults.fail_audit.load(Ordering::SeqCst) {
            return Err(fault_error(&self.faults));
        }
        let value = wefton_state_ports::audit::sanitized_audit_event_value(event);
        if let JsonValue::Object(fields) = value
            && let Some(JsonValue::Object(data)) = fields.get("data")
            && let Some(JsonValue::String(key)) = data.get("outboxKey")
            && !key.is_empty()
        {
            for existing in self.inner.audit().read_tail(10_000, &mut |_| {})? {
                if let JsonValue::Object(existing_data) = &existing.data
                    && let Some(JsonValue::String(existing_key)) = existing_data.get("outboxKey")
                    && existing_key == key
                    && (existing.action
                        != match fields.get("action") {
                            Some(JsonValue::String(a)) => a.as_str(),
                            _ => "",
                        }
                        || existing.data != *fields.get("data").unwrap_or(&JsonValue::Null))
                {
                    return Err(WeftonError {
                        code: ErrorCode::IntegrityFailure,
                        message: "audit_key_collision".into(),
                        details: [(
                            "reason".into(),
                            JsonValue::String("audit_key_collision".into()),
                        )]
                        .into(),
                    });
                }
            }
        }
        self.inner.audit().append(event, on_read)
    }
    fn verify(
        &self,
        options: &wefton_state_ports::audit::AuditVerifyOptions,
        on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        self.inner.audit().verify(options, on_read)
    }
    fn archive(
        &self,
        request: &wefton_state_ports::audit::AuditArchiveRequest,
        on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        self.inner.audit().archive(request, on_read)
    }
}

struct JoinFaultState {
    inner: Arc<dyn StatePorts>,
    project: String,
    store: JoinFaultStore,
    audit: JoinFaultAudit,
}

impl JoinFaultState {
    fn wrap(inner: Arc<dyn StatePorts>, project: String, faults: Arc<JoinFaults>) -> Self {
        let store = JoinFaultStore {
            inner: inner.clone(),
            project: project.clone(),
            faults: faults.clone(),
        };
        let audit = JoinFaultAudit {
            inner: inner.clone(),
            faults,
        };
        Self {
            inner,
            project,
            store,
            audit,
        }
    }
}

impl StatePorts for JoinFaultState {
    fn store(&self) -> &dyn StorePort {
        self.inner.store()
    }
    fn project_store(&self, project: &str) -> Result<&dyn StorePort, WeftonError> {
        self.inner.project_store(project)?;
        if project == self.project {
            Ok(&self.store)
        } else {
            self.inner.project_store(project)
        }
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.inner.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.inner.credentials()
    }
}
fn build_rig_with_filesystem(
    fail_records: bool,
    filesystem: Option<(
        Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
        std::path::PathBuf,
    )>,
) -> Rig {
    build_rig_full(fail_records, filesystem, RecoveryBinding::Fake, false, None)
}

fn build_rig_full(
    fail_records: bool,
    filesystem: Option<(
        Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
        std::path::PathBuf,
    )>,
    binding: RecoveryBinding,
    refuse_settlement_writes: bool,
    settlement_gate: Option<Arc<AtomicBool>>,
) -> Rig {
    build_rig_full_stall_zero(
        fail_records,
        filesystem,
        binding,
        refuse_settlement_writes,
        settlement_gate,
        false,
        None,
    )
}

fn build_rig_full_stall_zero(
    fail_records: bool,
    filesystem: Option<(
        Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
        std::path::PathBuf,
    )>,
    binding: RecoveryBinding,
    refuse_settlement_writes: bool,
    settlement_gate: Option<Arc<AtomicBool>>,
    stall_zero: bool,
    join_faults: Option<Arc<JoinFaults>>,
) -> Rig {
    let locks = Locks::default();
    let transport = Arc::new(Transport {
        reply: Mutex::new(REPLY.into()),
        reply_queue: Mutex::default(),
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
        fail_before_accept: AtomicBool::new(false),
        scripted_failures: Mutex::default(),
        expired_login: AtomicBool::new(false),
        open_count: AtomicUsize::new(0),
    });
    let clock = Arc::new(FixedClock::default());
    let (mut state_inputs, execution, state, _fs, fixture_cleanup) =
        adapters::inputs(clock.clone(), transport.clone());
    if let Some((filesystem, data_dir)) = filesystem {
        state_inputs.state = Arc::new(FilesystemOverride {
            inner: state.clone(),
            filesystem: filesystem.clone(),
        });
        state_inputs.filesystem = filesystem;
        state_inputs.data_dir = data_dir;
    }
    if fail_records {
        state_inputs.state = Arc::new(RecordFailingState {
            inner: state.clone(),
            project: RecordFailingStore(state.clone()),
        });
    }
    if let Some(faults) = join_faults {
        state_inputs.state = Arc::new(JoinFaultState::wrap(
            state_inputs.state.clone(),
            state.project_id.clone(),
            faults,
        ));
    }
    if refuse_settlement_writes {
        let refusing = match settlement_gate {
            Some(gate) => SettlementRefusingState::for_project_gated(
                state_inputs.state.clone(),
                state.project_id.clone(),
                gate,
            ),
            None => SettlementRefusingState::for_project(
                state_inputs.state.clone(),
                state.project_id.clone(),
            ),
        };
        state_inputs.state = Arc::new(refusing);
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
        state: state.clone(),
        report_sink: Mutex::new(None),
        queue_from_store: AtomicBool::new(false),
    });
    let agents = Arc::new(Agents {
        inner: owners::Owners {
            runtime: "openai.codex".into(),
            limits: limits.clone(),
            state: state.clone(),
            report_sink: Mutex::new(None),
            queue_from_store: AtomicBool::new(false),
        },
        locks: locks.clone(),
        status: Mutex::new("IDLE".into()),
        role: Mutex::new("worker".into()),
        retire_on_lock: AtomicBool::new(false),
        lease: Mutex::new(None),
        changed_after_lock: Mutex::new(None),
        queue: Mutex::new(Vec::new()),
        fail_seat: AtomicBool::new(false),
    });
    let recovery = Arc::new(Recovery::default());
    let (message_recovery, production_recovery) = bound_message_recovery(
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
        BoundService::Plugins(owner.clone()),
        BoundService::Usage(Arc::new(run_host_launch_support::Usage)),
        BoundService::Lifecycle(Arc::new(run_host_launch_support::Lifecycle)),
        BoundService::LifecycleClocks(clock.clone()),
        BoundService::Effects(Arc::new(AllowAll)),
    ] {
        bind_service(&services, service).unwrap();
    }
    if stall_zero {
        wefton_sessions::session_command::construct_with_grant_ports(
            &state_inputs,
            &execution,
            &services,
            None,
            std::sync::Arc::new(|| "fixture".into()),
            None,
            wefton_execution_ports::resource_grant::ResourcePorts::default(),
        )
        .unwrap();
    } else {
        wefton_sessions::session_command::construct(&state_inputs, &execution, &services).unwrap();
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
    Rig {
        _fixture: fixture_cleanup,
        services,
        session,
        state,
        clock: clock.clone(),
        transport,
        locks,
        agents,
        recovery,
        production_recovery,
        limits,
        owner,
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

fn setup(role: &str, assignee: &str, dispatched_by: Option<&str>) -> Rig {
    setup_full(role, assignee, dispatched_by, RecoveryBinding::Fake, false)
}

fn setup_full(
    role: &str,
    assignee: &str,
    dispatched_by: Option<&str>,
    binding: RecoveryBinding,
    refuse_settlement_writes: bool,
) -> Rig {
    let rig = build_rig_full(false, None, binding, refuse_settlement_writes, None);
    *rig.agents.role.lock().unwrap() = role.into();
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields
                .insert("task_id".into(), JsonValue::String("t1".into()));
            Ok(None)
        })
        .unwrap();
    let mut fields = std::collections::BTreeMap::from([
        ("projectId".into(), JsonValue::String("p1".into())),
        (
            "state".into(),
            JsonValue::String(
                if dispatched_by.is_some() {
                    "ASSIGNED"
                } else {
                    "READY"
                }
                .into(),
            ),
        ),
        ("assignee".into(), JsonValue::String(assignee.into())),
        ("creator".into(), JsonValue::String("leader".into())),
        ("description".into(), JsonValue::String("brief".into())),
    ]);
    if let Some(agent) = dispatched_by {
        fields.insert("dispatchedBy".into(), JsonValue::String(agent.into()));
    }
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".into(),
                fields,
            },
        )
        .unwrap();
    rig
}

fn run(rig: &Rig) {
    let mut request = step_request("human:test");
    request.write = *rig.agents.role.lock().unwrap() != "dispatcher";
    let result = rig.session.run_host(&request);
    assert!(result.is_ok(), "{result:?}");
}
fn assignee(rig: &Rig) -> String {
    let row = rig.state.project.get("tasks", "t1").unwrap().unwrap();
    match row.fields.get("assignee").unwrap() {
        JsonValue::String(s) => s.clone(),
        _ => panic!(),
    }
}

#[test]
fn scripted_transient_failure_retries_only_when_no_effect_is_confirmed() {
    for cause in ["503 service unavailable", "502 bad gateway"] {
        let rig = setup("dispatcher", "a1", None);
        rig.transport
            .scripted_failures
            .lock()
            .unwrap()
            .push_back((true, false, cause.into()));
        run(&rig);
        assert_eq!(rig.transport.sent.lock().unwrap().len(), 2, "{cause}");
    }
    for (not_sent, accepted) in [(false, false), (true, true)] {
        let rig = setup("dispatcher", "a1", None);
        rig.transport.scripted_failures.lock().unwrap().push_back((
            not_sent,
            accepted,
            "503 service unavailable".into(),
        ));
        let mut request = step_request("human:test");
        request.write = false;
        let _ = rig.session.run_host(&request);
        assert_eq!(
            rig.transport.sent.lock().unwrap().len(),
            1,
            "uncertain or accepted turn was repeated"
        );
    }
}

#[test]
fn scripted_transient_failure_stops_after_a_bounded_number_of_attempts() {
    let rig = setup("dispatcher", "a1", None);
    for _ in 0..5 {
        rig.transport.scripted_failures.lock().unwrap().push_back((
            true,
            false,
            "503 service unavailable".into(),
        ));
    }
    let mut request = step_request("human:test");
    request.write = false;
    let error = rig
        .session
        .run_host(&request)
        .expect_err("the outage must eventually be reported");
    assert_eq!(rig.transport.sent.lock().unwrap().len(), 3);
    assert!(format!("{error:?}").contains("503"), "{error:?}");
}

#[test]
fn expired_runtime_login_holds_before_opening_the_runtime() {
    let rig = setup("worker", "a1", Some("lead"));
    rig.transport.expired_login.store(true, Ordering::SeqCst);
    let mut request = step_request("human:test");
    request.write = false;
    let error = rig
        .session
        .run_host(&request)
        .expect_err("expired login must hold the task");
    assert_eq!(rig.transport.open_count.load(Ordering::SeqCst), 0);
    assert!(
        format!("{error:?}").contains("wefton login codex"),
        "{error:?}"
    );
}
#[test]
fn settled_dispatcher_turn_applies_reply() {
    let rig = setup("dispatcher", "a1", None);
    run(&rig);
    assert_eq!(assignee(&rig), "w1");
    let task = rig.state.project.get("tasks", "t1").unwrap().unwrap();
    assert_eq!(
        task.fields.get("state"),
        Some(&JsonValue::String("ASSIGNED".into()))
    );
    assert_eq!(
        task.fields.get("tier"),
        Some(&JsonValue::String("T2".into()))
    );
    assert!(matches!(
        task.fields.get("reviewPlan"),
        Some(JsonValue::Object(_))
    ));
    let queue = rig.agents.queue.lock().unwrap();
    assert_eq!(queue.len(), 1);
    let (agent, from, task, task_assign, write, request_id) = &queue[0];
    assert_eq!(agent, "w1");
    assert_eq!(from.as_deref(), Some("a1"));
    assert_eq!(task.as_deref(), Some("t1"));
    assert!(*task_assign && *write);
    assert!(request_id.is_some());
}

#[test]
fn production_recovery_settles_reply_through_run_host() {
    let rig = setup_full("dispatcher", "a1", None, RecoveryBinding::Production, false);
    let mut request = step_request("human:test");
    request.write = false;
    let result = rig.session.run_host(&request);
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(assignee(&rig), "w1");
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
fn settle_staged_read_fault_recovers_one_audit_after_interruption() {
    let rig = setup_full("dispatcher", "a1", None, RecoveryBinding::Production, false);
    let recovery = rig.production_recovery.as_ref().unwrap();
    let addressed = vec!["m1".to_string()];
    let reply = ReplySettlement {
        project_id: "p1".into(),
        agent_id: "a1".into(),
        message_id: "m1".into(),
        turn_id: "recovery-turn".into(),
        runtime_session_id: "recovery-session".into(),
        reply: "answer".into(),
        early: false,
        addressed_message_ids: addressed.clone(),
        audit: wefton_feature_ports::messages::reply_settlement_audit(
            "p1",
            "a1",
            "m1",
            "recovery-session",
            "recovery-turn",
            &addressed,
        )
        .unwrap(),
    };
    recovery.stage_reply(&reply).unwrap();
    recovery
        .stage_reply_read_failures(&reply, &["task_description"])
        .unwrap();
    // Replay after the write: the same staged fact is idempotent.
    recovery
        .stage_reply_read_failures(&reply, &["task_description"])
        .unwrap();
    let restarted =
        run_host_launch_support::production_message_recovery(rig.state.clone(), rig.clock.clone());
    restarted.settle_reply(&reply).unwrap();
    restarted.settle_reply(&reply).unwrap();
    assert_eq!(
        rig.state
            .project
            .list("settled-replies", &|_| true)
            .unwrap()
            .len(),
        1
    );
    let audits = rig
        .state
        .project
        .list("audit-obligations", &|row| {
            matches!(row.fields.get("event"), Some(JsonValue::Object(event))
            if event.get("action") == Some(&JsonValue::String("turn.read_failed".into())))
        })
        .unwrap();
    assert_eq!(
        audits.len(),
        1,
        "recovery keeps one keyed read-failure audit"
    );
}

fn steer_read_fault_requeues_dispatch_and_reaches_next_turn(fail_at: usize, attempts: u64) {
    use wefton_contracts::stall_zero::{DispatchOrigin, DispatchPhase, DispatchV1, TurnSourceV1};
    use wefton_state_ports::stall_zero::DispatchLedger;

    let rig = build_rig_full_stall_zero(
        false,
        None,
        RecoveryBinding::Production,
        false,
        None,
        true,
        None,
    );
    rig.owner.queue_from_store.store(true, Ordering::SeqCst);
    *rig.transport.reply.lock().unwrap() = "answer".into();
    let s = |value: &str| JsonValue::String(value.into());
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".into(),
                fields: [
                    ("projectId".into(), s("p1")),
                    ("assignee".into(), s("a1")),
                    ("state".into(), s("ASSIGNED")),
                    ("description".into(), s("work")),
                ]
                .into(),
            },
        )
        .unwrap();
    for (id, kind, message, seq) in [
        ("work-fault", "work", "do work", 1),
        ("steer-fault", "steer", "keep the request", 2),
    ] {
        rig.state
            .project
            .insert(
                "messages",
                &InsertRecord {
                    id: id.into(),
                    fields: [
                        ("project_id".into(), s("p1")),
                        ("message_id".into(), s(id)),
                        ("schema_version".into(), s("1")),
                        ("from".into(), s("lead")),
                        ("to".into(), s("a1")),
                        ("type".into(), s("TASK_ASSIGN")),
                        ("idempotency_key".into(), s(id)),
                        ("priority".into(), s("normal")),
                        ("delivery_state".into(), s("QUEUED")),
                        ("response_required".into(), JsonValue::Bool(false)),
                        ("queued_at".into(), s("2026-01-01T00:00:00.000Z")),
                        ("task_id".into(), s("t1")),
                        ("seq".into(), JsonValue::Number(JsonNumber::Unsigned(seq))),
                        (
                            "body".into(),
                            JsonValue::Object(
                                [("kind".into(), s(kind)), ("text".into(), s(message))].into(),
                            ),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    let ledger = DispatchLedger::new(&rig.state.project, "p1");
    ledger
        .reserve(
            DispatchV1 {
                project: "p1".into(),
                dispatch_id: "d1".into(),
                request_id: "r1".into(),
                intent_digest: "intent1".into(),
                requester: "human:test".into(),
                target: "a1".into(),
                task_id: Some("t1".into()),
                message_id: Some("work-fault".into()),
                run_id: Some("run1".into()),
                model: None,
                effort: None,
                parent_id: None,
                origin: DispatchOrigin::LegacyMessage,
                grant_requirement: None,
                created_at: 1000,
                admit_by: 2000,
                generation: 1,
                phase: DispatchPhase::Queued,
            },
            Vec::new(),
        )
        .unwrap();
    let claim = |generation| {
        ledger
            .compare_and_swap(
                "d1",
                generation,
                &mut |current| {
                    assert_eq!(current.dispatch.phase, DispatchPhase::Queued);
                    current.dispatch.phase = DispatchPhase::Claimed;
                    current.source = Some(TurnSourceV1::Message {
                        message_id: "work-fault".into(),
                    });
                    Ok(())
                },
                Vec::new(),
            )
            .unwrap();
    };
    for generation in 1..=attempts {
        claim(generation);
        rig.state
            .project
            .steer_read_calls
            .store(0, Ordering::SeqCst);
        rig.state
            .project
            .steer_read_fail_at
            .store(fail_at, Ordering::SeqCst);
        let first = rig
            .session
            .run_host_dispatch(&step_request("human:test"), "d1");
        assert!(first.is_err(), "{first:?}");
        assert_eq!(
            rig.state.project.steer_read_calls.load(Ordering::SeqCst),
            fail_at
        );
        assert!(rig.transport.sent.lock().unwrap().is_empty());
        for id in ["work-fault", "steer-fault"] {
            let row = rig.state.project.get("messages", id).unwrap().unwrap();
            assert_eq!(row.fields.get("delivery_state"), Some(&s("QUEUED")));
        }
        assert!(ledger.end("d1").unwrap().is_none());
        let queued = ledger.read_liveness_snapshot("d1").unwrap().unwrap();
        assert_eq!(queued.dispatch.phase, DispatchPhase::Queued);
        assert_eq!(queued.dispatch.generation, generation + 1);
        let failure = rig
            .state
            .project
            .get("runner-wake-failures", "work-fault")
            .unwrap()
            .expect("steering failure counted");
        assert!(!failure.fields.contains_key("sender"));
        assert!(!failure.fields.contains_key("agent_id"));
        assert_eq!(
            failure.fields.get("count"),
            Some(&JsonValue::Number(JsonNumber::Unsigned(generation)))
        );
    }
    claim(attempts + 1);
    let second = rig
        .session
        .run_host_dispatch(&step_request("human:test"), "d1");
    assert!(second.is_ok(), "{second:?}");
    let sent = rig.transport.sent.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert!(
        sent[0].text.contains("keep the request"),
        "{}",
        sent[0].text
    );
}

#[test]
fn read_fault_steer_carried_requeues_dispatch_and_reaches_next_turn() {
    steer_read_fault_requeues_dispatch_and_reaches_next_turn(2, 1);
}

#[test]
fn read_fault_steer_initial_read_requeues_dispatch_and_reaches_next_turn() {
    steer_read_fault_requeues_dispatch_and_reaches_next_turn(1, 1);
}

#[test]
fn steer_persistent_read_failure_counts_every_claim_once() {
    steer_read_fault_requeues_dispatch_and_reaches_next_turn(1, 3);
}

#[test]
fn production_settlement_failure_surfaces_from_run_host() {
    let rig = setup_full("dispatcher", "a1", None, RecoveryBinding::Production, true);
    let mut request = step_request("human:test");
    request.write = false;
    let error = rig.session.run_host(&request).unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
    assert!(
        error.message.contains("settlement_write_refused"),
        "{error:?}"
    );
}

#[test]
fn worker_turn_with_dispatch_text_ignored() {
    let rig = setup("worker", "a1", None);
    run(&rig);
    assert_eq!(assignee(&rig), "a1");
    assert!(rig.agents.queue.lock().unwrap().is_empty());
}
#[test]
fn dispatch_apply_failure_keeps_turn_ok() {
    use wefton_state_ports::audit::AuditPort;
    let rig = setup("dispatcher", "a1", None);
    rig.agents.fail_seat.store(true, Ordering::SeqCst);
    run(&rig);
    assert_eq!(assignee(&rig), "a1");
    assert!(
        rig.state
            .audit
            .read_tail(100, &mut |_| {})
            .unwrap()
            .iter()
            .any(|r| r.action == "dispatch.apply_failed" && r.actor == "agent:a1" && matches!(&r.data, JsonValue::Object(data) if data.get("reason") == Some(&JsonValue::String("NotFound: fixture: seat missing".into()))))
    );
}
#[test]
fn dispatcher_turn_replayed_applies_once() {
    let rig = setup("dispatcher", "w1", Some("a1"));
    run(&rig);
    assert_eq!(assignee(&rig), "w1");
    assert_eq!(rig.agents.queue.lock().unwrap().len(), 1);
    assert_eq!(
        rig.state
            .project
            .list("dispatch-applied", &|_| true)
            .unwrap()
            .len(),
        1
    );
    let settled = rig.recovery.settled.lock().unwrap()[0].clone();
    rig.recovery.settle_reply(&settled).unwrap();
    assert_eq!(rig.recovery.settled.lock().unwrap().len(), 2);
    let sent = rig.transport.sent.lock().unwrap();
    let turn = &sent[0];
    let reply_id = format!(
        "reply:{}:{}{}",
        turn.runtime_session_id.len(),
        turn.runtime_session_id,
        turn.turn_id
    );
    let said = wefton_contracts::turn_text::TurnText::from_stored(REPLY.to_string(), Some(false))
        .final_answer()
        .expect("stored final dispatcher reply");
    wefton_feature_ports::compose::compose_dispatch::apply_dispatch_reply(
        &rig.services,
        "p1",
        "a1",
        "t1",
        &reply_id,
        Some(&said),
    )
    .unwrap();
    assert_eq!(rig.agents.queue.lock().unwrap().len(), 1);
}

#[test]
fn dispatcher_with_wrong_assignee_is_audited_and_skipped() {
    use wefton_state_ports::audit::AuditPort;
    let rig = setup("dispatcher", "other", None);
    run(&rig);
    assert_eq!(assignee(&rig), "other");
    assert!(rig.agents.queue.lock().unwrap().is_empty());
    assert!(
        rig.state
            .audit
            .read_tail(100, &mut |_| {})
            .unwrap()
            .iter()
            .any(|r| r.action == "dispatch.apply_skipped")
    );
}

#[test]
fn completed_dispatch_recovery_is_skipped() {
    use wefton_state_ports::audit::AuditPort;
    let rig = setup("dispatcher", "w1", Some("a1"));
    rig.state
        .project
        .update("tasks", "t1", None, &mut |row| {
            row.fields
                .insert("state".into(), JsonValue::String("DONE".into()));
            Ok(None)
        })
        .unwrap();
    run(&rig);
    assert!(rig.agents.queue.lock().unwrap().is_empty());
    assert!(
        rig.state
            .audit
            .read_tail(100, &mut |_| {})
            .unwrap()
            .iter()
            .any(|r| r.action == "dispatch.apply_skipped")
    );
}

#[test]
fn mixed_case_dispatcher_role_is_not_applied() {
    let rig = setup("Dispatcher", "a1", None);
    let mut request = step_request("human:test");
    request.write = false;
    assert!(rig.session.run_host(&request).is_ok());
    assert_eq!(assignee(&rig), "a1");
    assert!(rig.agents.queue.lock().unwrap().is_empty());
}

pub fn research_turns(
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    data_dir: std::path::PathBuf,
    role: &str,
    task_id: &str,
    turns: usize,
) -> Vec<String> {
    research_turns_with_reply(filesystem, data_dir, role, task_id, turns, REPLY)
}

pub fn research_turns_with_reply(
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    data_dir: std::path::PathBuf,
    role: &str,
    task_id: &str,
    turns: usize,
    reply: &str,
) -> Vec<String> {
    research_turns_with_reply_and_intents(filesystem, data_dir, role, task_id, turns, reply).0
}

/// The audit actions of the turns, with the intents still waiting after
/// them: a turn whose report cannot settle keeps its intent for the
/// runner instead of auditing a failure.
pub fn research_turns_with_reply_and_intents(
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    data_dir: std::path::PathBuf,
    role: &str,
    task_id: &str,
    turns: usize,
    reply: &str,
) -> (Vec<String>, usize) {
    use wefton_state_ports::audit::AuditPort;
    let rig = build_rig_with_filesystem(false, Some((filesystem, data_dir)));
    *rig.transport.reply.lock().unwrap() = reply.into();
    *rig.agents.role.lock().unwrap() = role.into();
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields
                .insert("task_id".into(), JsonValue::String(task_id.into()));
            Ok(None)
        })
        .unwrap();
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: task_id.into(),
                fields: [
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("assignee".into(), JsonValue::String("a1".into())),
                    ("state".into(), JsonValue::String("ASSIGNED".into())),
                ]
                .into(),
            },
        )
        .unwrap();
    for _ in 0..turns {
        let mut request = step_request("human:test");
        request.write = false;
        let result = rig.session.run_host(&request);
        assert!(result.is_ok(), "{result:?}");
    }
    let audits = rig
        .state
        .audit
        .read_tail(100, &mut |_| {})
        .unwrap()
        .into_iter()
        .map(|row| row.action)
        .collect();
    let intents = rig
        .state
        .project
        .list("turn-intents", &|_| true)
        .unwrap()
        .len();
    (audits, intents)
}

/// The persisted audit log as the turn left it: committed obligations
/// are relayed into the fixture log first, the way production lands
/// them, and the outcome reads persisted events only. An obligation
/// that never lands proves nothing, so it is asserted nowhere.
fn outcome_audits(
    state: &run_host_launch_support::State,
) -> (Vec<String>, Vec<(String, JsonValue)>) {
    use wefton_state_ports::audit::AuditPort;
    if let Ok(pending) = state.project.list("audit-obligations", &|_| true) {
        for row in pending {
            let Some(JsonValue::Object(event)) = row.fields.get("event") else {
                continue;
            };
            let (
                Some(JsonValue::String(actor)),
                Some(JsonValue::String(action)),
                Some(scope),
                Some(correlation),
                Some(data),
            ) = (
                event.get("actor"),
                event.get("action"),
                event.get("scope"),
                event.get("correlationId"),
                event.get("data"),
            )
            else {
                continue;
            };
            let Ok(event) = wefton_state_ports::audit::sanitize_audit_event(
                actor,
                action,
                scope,
                correlation,
                data,
                &wefton_foundation::redact::held_value_registry(),
            ) else {
                continue;
            };
            // The fixture log dedups by event like the real append, so an
            // event already there is relayed to nothing new.
            let _ = state.audit.append(&event, &mut |_| {});
        }
    }
    let rows = state.audit.read_tail(100, &mut |_| {}).unwrap();
    (
        rows.iter().map(|row| row.action.clone()).collect(),
        rows.into_iter().map(|row| (row.action, row.data)).collect(),
    )
}

pub struct ProductionReportOutcome {
    pub tasks: Vec<std::collections::BTreeMap<String, JsonValue>>,
    pub audits: Vec<String>,
    pub audit_data: Vec<(String, JsonValue)>,
    pub staged_replies: Vec<String>,
    pub settled_replies: Vec<String>,
    pub partial_notices: Vec<JsonValue>,
    pub wait_first: Vec<(String, String)>,
    pub wait_second: Vec<(String, String)>,
    /// Decoded `stall-ends` ledger rows after the turns.
    pub turn_ends: Vec<wefton_contracts::stall_zero::TurnEndV1>,
    /// Follow-up message rows the turns enqueued.
    pub followups: Vec<JsonValue>,
    /// Vendor session id of every sent turn, in order.
    pub sent_sessions: Vec<String>,
    /// The text of every sent turn, in order.
    pub sent_texts: Vec<String>,
    /// Task rows of additionally seeded peer tasks, in seed order. Only
    /// peer-aware helpers fill this; the rest leave it empty.
    pub peer_tasks: Vec<std::collections::BTreeMap<String, JsonValue>>,
    /// Every `turn-continuations` row (refusals included). Only peer-aware
    /// helpers fill this; the rest leave it empty.
    pub continuations: Vec<JsonValue>,
}

/// Collect the ledger ends, follow-up rows and sent
/// vendor sessions for one finished rig.
pub fn collect_loopguard_outcome(
    state: &run_host_launch_support::State,
    sent: &[wefton_contracts::turn_contract::TurnRequest],
) -> (
    Vec<wefton_contracts::stall_zero::TurnEndV1>,
    Vec<JsonValue>,
    Vec<String>,
) {
    use wefton_state_ports::store::StatePorts;
    let project = &state.project;
    // Unsorted: callers match ends to turns by the evidence turn id.
    let turn_ends: Vec<wefton_contracts::stall_zero::TurnEndV1> = project
        .list(wefton_state_ports::stall_zero::ENDS, &|_| true)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|row| match row.fields.get("payload") {
            Some(JsonValue::String(payload)) => serde_json::from_str(payload).ok(),
            _ => None,
        })
        .collect();
    let followups = project
        .list("messages", &|_| true)
        .unwrap_or_default()
        .into_iter()
        .filter(|row| match row.fields.get("body") {
            Some(JsonValue::Object(body)) => {
                wefton_messages::task_lifecycle::loopguard::is_followup_body(body)
                    || run_host_launch_support::is_continuation(body)
            }
            _ => false,
        })
        .map(|row| JsonValue::Object(row.fields))
        .collect();
    let sent_sessions = sent
        .iter()
        .map(|turn| turn.runtime_session_id.clone())
        .collect();
    (turn_ends, followups, sent_sessions)
}

fn waited_events(value: &JsonValue) -> (bool, String, Vec<(String, String)>) {
    let JsonValue::Object(map) = value else {
        panic!("wait result is an object: {value:?}");
    };
    let timeout = matches!(map.get("timeout"), Some(JsonValue::Bool(true)));
    let cursor = match map.get("cursor") {
        Some(JsonValue::String(cursor)) => cursor.clone(),
        _ => panic!("wait result has no cursor: {value:?}"),
    };
    let mut out = Vec::new();
    if let Some(JsonValue::Array(events)) = map.get("events") {
        for event in events {
            let JsonValue::Object(fields) = event else {
                continue;
            };
            let kind = match fields.get("kind") {
                Some(JsonValue::String(kind)) => kind.clone(),
                _ => continue,
            };
            let text = match fields.get("text") {
                Some(JsonValue::String(text)) => text.clone(),
                _ => String::new(),
            };
            out.push((kind, text));
        }
    }
    (timeout, cursor, out)
}

fn wait_drain(
    sink: &Arc<dyn me::MessageService>,
    since: Option<String>,
) -> (bool, String, Vec<(String, String)>) {
    let waited = sink
        .wait_for_events(&me::WaitRequest {
            project_id: "p1".into(),
            actor_ref: "human:test".into(),
            agent: None,
            for_kinds: "any".into(),
            since,
            timeout_ms: 50,
            poll_ms: 1,
        })
        .unwrap();
    waited_events(&waited)
}

pub fn research_production_report_turns(
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    data_dir: std::path::PathBuf,
    role: &str,
    task_id: &str,
    replies: &[String],
    build_sink: impl FnOnce(
        Arc<dyn wefton_state_ports::store::StatePorts>,
        Arc<dyn wefton_feature_ports::agents::AgentService>,
        Arc<dyn wefton_execution_ports::clock::ClockPort>,
    ) -> Arc<dyn me::MessageService>,
) -> ProductionReportOutcome {
    research_production_report_turns_with_binding(
        filesystem,
        data_dir,
        role,
        task_id,
        replies,
        build_sink,
        RecoveryBinding::Production,
        false,
        "research brief",
    )
}

#[allow(clippy::too_many_arguments)]
pub fn research_production_report_turns_described(
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    data_dir: std::path::PathBuf,
    role: &str,
    task_id: &str,
    description: &str,
    replies: &[String],
    build_sink: impl FnOnce(
        Arc<dyn wefton_state_ports::store::StatePorts>,
        Arc<dyn wefton_feature_ports::agents::AgentService>,
        Arc<dyn wefton_execution_ports::clock::ClockPort>,
    ) -> Arc<dyn me::MessageService>,
) -> ProductionReportOutcome {
    research_production_report_turns_with_binding(
        filesystem,
        data_dir,
        role,
        task_id,
        replies,
        build_sink,
        RecoveryBinding::Production,
        false,
        description,
    )
}

/// Like [`research_production_report_turns_described`], but the store also
/// holds peer tasks of the same project (assigned to another seat, so the
/// bound seat still holds exactly one open task). The scope the session
/// caller derives from the store then marks a peer label as another task.
#[allow(clippy::too_many_arguments)]
pub fn research_production_report_turns_described_with_peers(
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    data_dir: std::path::PathBuf,
    role: &str,
    task_id: &str,
    description: &str,
    peer_task_ids: &[&str],
    replies: &[String],
    build_sink: impl FnOnce(
        Arc<dyn wefton_state_ports::store::StatePorts>,
        Arc<dyn wefton_feature_ports::agents::AgentService>,
        Arc<dyn wefton_execution_ports::clock::ClockPort>,
    ) -> Arc<dyn me::MessageService>,
) -> ProductionReportOutcome {
    use wefton_state_ports::audit::AuditPort;
    use wefton_state_ports::store::StatePorts;
    let rig = build_rig_full(
        false,
        Some((filesystem, data_dir)),
        RecoveryBinding::Production,
        false,
        None,
    );
    let sink = build_sink(
        rig.state.clone(),
        rig.agents.clone(),
        Arc::new(run_host_launch_support::FixedClock::default()),
    );
    *rig.owner.report_sink.lock().unwrap() = Some(sink);
    rig.state
        .global
        .insert(
            "projects",
            &InsertRecord {
                id: "p1".into(),
                fields: [("name".into(), JsonValue::String("p1".into()))].into(),
            },
        )
        .unwrap();
    *rig.agents.role.lock().unwrap() = role.into();
    seed_assignment_message(&rig.state, task_id);
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: task_id.into(),
                fields: [
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("assignee".into(), JsonValue::String("a1".into())),
                    ("state".into(), JsonValue::String("ASSIGNED".into())),
                    ("creator".into(), JsonValue::String("leader".into())),
                    ("description".into(), JsonValue::String(description.into())),
                ]
                .into(),
            },
        )
        .unwrap();
    for peer in peer_task_ids {
        rig.state
            .project
            .insert(
                "tasks",
                &InsertRecord {
                    id: (*peer).into(),
                    fields: [
                        ("projectId".into(), JsonValue::String("p1".into())),
                        ("assignee".into(), JsonValue::String("a2".into())),
                        ("state".into(), JsonValue::String("ASSIGNED".into())),
                        ("creator".into(), JsonValue::String("leader".into())),
                        ("description".into(), JsonValue::String("peer task".into())),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    let mut tasks = Vec::with_capacity(replies.len());
    for reply in replies {
        *rig.transport.reply.lock().unwrap() = reply.clone();
        let mut request = step_request("human:test");
        request.write = false;
        let result = rig.session.run_host(&request);
        assert!(result.is_ok(), "{result:?}");
        let _ = rig.session.register_pending_reports("p1"); // one runner round
        tasks.push(
            rig.state
                .project
                .get("tasks", task_id)
                .unwrap()
                .unwrap()
                .fields,
        );
    }
    let (audits, audit_data) = outcome_audits(&rig.state);
    let reply_texts = |collection: &str| {
        rig.state
            .project
            .list(collection, &|_| true)
            .unwrap()
            .into_iter()
            .filter_map(|row| match row.fields.get("reply") {
                Some(JsonValue::String(reply)) => Some(reply.clone()),
                _ => None,
            })
            .collect()
    };
    let staged_replies = reply_texts("reply-settlements");
    let settled_replies = reply_texts("settled-replies");
    let partial_notices = rig
        .state
        .project
        .list("messages", &|row| {
            row.fields.get("to") == Some(&JsonValue::String("lead".into()))
                && matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                if body.get("kind") == Some(&JsonValue::String("task_report_partial".into())))
        })
        .unwrap()
        .into_iter()
        .map(|row| JsonValue::Object(row.fields))
        .collect();
    let (turn_ends, followups, sent_sessions) =
        collect_loopguard_outcome(&rig.state, &rig.transport.sent.lock().unwrap());
    let peer_tasks = peer_task_ids
        .iter()
        .map(|peer| {
            rig.state
                .project
                .get("tasks", peer)
                .unwrap()
                .unwrap_or_else(|| panic!("peer task {peer} is still stored"))
                .fields
        })
        .collect();
    let continuations = rig
        .state
        .project
        .list("turn-continuations", &|_| true)
        .unwrap()
        .into_iter()
        .map(|row| JsonValue::Object(row.fields))
        .collect();
    ProductionReportOutcome {
        tasks,
        audits,
        audit_data,
        staged_replies,
        settled_replies,
        partial_notices,
        wait_first: Vec::new(),
        wait_second: Vec::new(),
        turn_ends,
        followups,
        sent_sessions,
        sent_texts: rig
            .transport
            .sent
            .lock()
            .unwrap()
            .iter()
            .map(|turn| turn.text.clone())
            .collect(),
        peer_tasks,
        continuations,
    }
}

/// Like [`research_production_report_turns_described_with_peers`], but the
/// peer tasks live in a SECOND project (p2): the bound seat still holds
/// exactly one open task, routing (same-project only) keeps the bound task,
/// and only the global any-project lookup can refuse a peer label.
#[allow(clippy::too_many_arguments)]
pub fn research_production_report_turns_with_cross_project_peer(
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    data_dir: std::path::PathBuf,
    role: &str,
    task_id: &str,
    description: &str,
    peer_task_ids: &[&str],
    other_project_peer_ids: &[&str],
    replies: &[String],
    build_sink: impl FnOnce(
        Arc<dyn wefton_state_ports::store::StatePorts>,
        Arc<dyn wefton_feature_ports::agents::AgentService>,
        Arc<dyn wefton_execution_ports::clock::ClockPort>,
    ) -> Arc<dyn me::MessageService>,
) -> ProductionReportOutcome {
    use wefton_state_ports::audit::AuditPort;
    use wefton_state_ports::store::StatePorts;
    let rig = build_rig_full(
        false,
        Some((filesystem, data_dir)),
        RecoveryBinding::Production,
        false,
        None,
    );
    let sink = build_sink(
        rig.state.clone(),
        rig.agents.clone(),
        Arc::new(run_host_launch_support::FixedClock::default()),
    );
    *rig.owner.report_sink.lock().unwrap() = Some(sink);
    for project in ["p1", "p2"] {
        rig.state
            .global
            .insert(
                "projects",
                &InsertRecord {
                    id: (*project).into(),
                    fields: [("name".into(), JsonValue::String((*project).into()))].into(),
                },
            )
            .unwrap();
    }
    *rig.agents.role.lock().unwrap() = role.into();
    seed_assignment_message(&rig.state, task_id);
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: task_id.into(),
                fields: [
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("assignee".into(), JsonValue::String("a1".into())),
                    ("state".into(), JsonValue::String("ASSIGNED".into())),
                    ("creator".into(), JsonValue::String("leader".into())),
                    ("description".into(), JsonValue::String(description.into())),
                ]
                .into(),
            },
        )
        .unwrap();
    for peer in other_project_peer_ids {
        rig.state
            .project_b
            .insert(
                "tasks",
                &InsertRecord {
                    id: (*peer).into(),
                    fields: [
                        ("projectId".into(), JsonValue::String("p2".into())),
                        ("assignee".into(), JsonValue::String("a9".into())),
                        ("state".into(), JsonValue::String("ASSIGNED".into())),
                        ("creator".into(), JsonValue::String("leader".into())),
                        (
                            "description".into(),
                            JsonValue::String("other project task".into()),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    for peer in peer_task_ids {
        rig.state
            .project
            .insert(
                "tasks",
                &InsertRecord {
                    id: (*peer).into(),
                    fields: [
                        ("projectId".into(), JsonValue::String("p1".into())),
                        ("assignee".into(), JsonValue::String("a2".into())),
                        ("state".into(), JsonValue::String("ASSIGNED".into())),
                        ("creator".into(), JsonValue::String("leader".into())),
                        ("description".into(), JsonValue::String("peer task".into())),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    let mut tasks = Vec::with_capacity(replies.len());
    for reply in replies {
        *rig.transport.reply.lock().unwrap() = reply.clone();
        let mut request = step_request("human:test");
        request.write = false;
        let result = rig.session.run_host(&request);
        assert!(result.is_ok(), "{result:?}");
        let _ = rig.session.register_pending_reports("p1"); // one runner round
        tasks.push(
            rig.state
                .project
                .get("tasks", task_id)
                .unwrap()
                .unwrap()
                .fields,
        );
    }
    let (audits, audit_data) = outcome_audits(&rig.state);
    let reply_texts = |collection: &str| {
        rig.state
            .project
            .list(collection, &|_| true)
            .unwrap()
            .into_iter()
            .filter_map(|row| match row.fields.get("reply") {
                Some(JsonValue::String(reply)) => Some(reply.clone()),
                _ => None,
            })
            .collect()
    };
    let staged_replies = reply_texts("reply-settlements");
    let settled_replies = reply_texts("settled-replies");
    let partial_notices = rig
        .state
        .project
        .list("messages", &|row| {
            row.fields.get("to") == Some(&JsonValue::String("lead".into()))
                && matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                if body.get("kind") == Some(&JsonValue::String("task_report_partial".into())))
        })
        .unwrap()
        .into_iter()
        .map(|row| JsonValue::Object(row.fields))
        .collect();
    let (turn_ends, followups, sent_sessions) =
        collect_loopguard_outcome(&rig.state, &rig.transport.sent.lock().unwrap());
    let peer_tasks = peer_task_ids
        .iter()
        .map(|peer| {
            rig.state
                .project
                .get("tasks", peer)
                .unwrap()
                .unwrap_or_else(|| panic!("peer task {peer} is still stored"))
                .fields
        })
        .collect();
    let continuations = rig
        .state
        .project
        .list("turn-continuations", &|_| true)
        .unwrap()
        .into_iter()
        .map(|row| JsonValue::Object(row.fields))
        .collect();
    ProductionReportOutcome {
        tasks,
        audits,
        audit_data,
        staged_replies,
        settled_replies,
        partial_notices,
        wait_first: Vec::new(),
        wait_second: Vec::new(),
        turn_ends,
        followups,
        sent_sessions,
        sent_texts: rig
            .transport
            .sent
            .lock()
            .unwrap()
            .iter()
            .map(|turn| turn.text.clone())
            .collect(),
        peer_tasks,
        continuations,
    }
}

/// Like [`research_production_report_turns_described_with_peers`], but the peer
/// tasks are assigned to the same seat as the bound task, so the seat holds
/// more than one open task. A report naming the peer must still be refused
/// against the bound task and never booked on the peer.
#[allow(clippy::too_many_arguments)]
pub fn research_production_report_turns_described_with_same_seat_peers(
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    data_dir: std::path::PathBuf,
    role: &str,
    task_id: &str,
    description: &str,
    peer_task_ids: &[&str],
    replies: &[String],
    build_sink: impl FnOnce(
        Arc<dyn wefton_state_ports::store::StatePorts>,
        Arc<dyn wefton_feature_ports::agents::AgentService>,
        Arc<dyn wefton_execution_ports::clock::ClockPort>,
    ) -> Arc<dyn me::MessageService>,
) -> ProductionReportOutcome {
    use wefton_state_ports::audit::AuditPort;
    use wefton_state_ports::store::StatePorts;
    let rig = build_rig_full(
        false,
        Some((filesystem, data_dir)),
        RecoveryBinding::Production,
        false,
        None,
    );
    let sink = build_sink(
        rig.state.clone(),
        rig.agents.clone(),
        Arc::new(run_host_launch_support::FixedClock::default()),
    );
    *rig.owner.report_sink.lock().unwrap() = Some(sink);
    rig.state
        .global
        .insert(
            "projects",
            &InsertRecord {
                id: "p1".into(),
                fields: [("name".into(), JsonValue::String("p1".into()))].into(),
            },
        )
        .unwrap();
    *rig.agents.role.lock().unwrap() = role.into();
    seed_assignment_message(&rig.state, task_id);
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: task_id.into(),
                fields: [
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("assignee".into(), JsonValue::String("a1".into())),
                    ("state".into(), JsonValue::String("ASSIGNED".into())),
                    ("creator".into(), JsonValue::String("leader".into())),
                    ("description".into(), JsonValue::String(description.into())),
                ]
                .into(),
            },
        )
        .unwrap();
    for peer in peer_task_ids {
        rig.state
            .project
            .insert(
                "tasks",
                &InsertRecord {
                    id: (*peer).into(),
                    fields: [
                        ("projectId".into(), JsonValue::String("p1".into())),
                        ("assignee".into(), JsonValue::String("a1".into())),
                        ("state".into(), JsonValue::String("ASSIGNED".into())),
                        ("creator".into(), JsonValue::String("leader".into())),
                        ("description".into(), JsonValue::String("peer task".into())),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    let mut tasks = Vec::with_capacity(replies.len());
    for reply in replies {
        *rig.transport.reply.lock().unwrap() = reply.clone();
        let mut request = step_request("human:test");
        request.write = false;
        let result = rig.session.run_host(&request);
        assert!(result.is_ok(), "{result:?}");
        let _ = rig.session.register_pending_reports("p1");
        tasks.push(
            rig.state
                .project
                .get("tasks", task_id)
                .unwrap()
                .unwrap()
                .fields,
        );
    }
    let (audits, audit_data) = outcome_audits(&rig.state);
    let reply_texts = |collection: &str| {
        rig.state
            .project
            .list(collection, &|_| true)
            .unwrap()
            .into_iter()
            .filter_map(|row| match row.fields.get("reply") {
                Some(JsonValue::String(reply)) => Some(reply.clone()),
                _ => None,
            })
            .collect()
    };
    let staged_replies = reply_texts("reply-settlements");
    let settled_replies = reply_texts("settled-replies");
    let partial_notices = rig
        .state
        .project
        .list("messages", &|row| {
            row.fields.get("to") == Some(&JsonValue::String("lead".into()))
                && matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                if body.get("kind") == Some(&JsonValue::String("task_report_partial".into())))
        })
        .unwrap()
        .into_iter()
        .map(|row| JsonValue::Object(row.fields))
        .collect();
    let (turn_ends, followups, sent_sessions) =
        collect_loopguard_outcome(&rig.state, &rig.transport.sent.lock().unwrap());
    let peer_tasks = peer_task_ids
        .iter()
        .map(|peer| {
            rig.state
                .project
                .get("tasks", peer)
                .unwrap()
                .unwrap_or_else(|| panic!("peer task {peer} is still stored"))
                .fields
        })
        .collect();
    let continuations = rig
        .state
        .project
        .list("turn-continuations", &|_| true)
        .unwrap()
        .into_iter()
        .map(|row| JsonValue::Object(row.fields))
        .collect();
    ProductionReportOutcome {
        tasks,
        audits,
        audit_data,
        staged_replies,
        settled_replies,
        partial_notices,
        wait_first: Vec::new(),
        wait_second: Vec::new(),
        turn_ends,
        followups,
        sent_sessions,
        sent_texts: rig
            .transport
            .sent
            .lock()
            .unwrap()
            .iter()
            .map(|turn| turn.text.clone())
            .collect(),
        peer_tasks,
        continuations,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn research_production_report_turns_with_binding(
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    data_dir: std::path::PathBuf,
    role: &str,
    task_id: &str,
    replies: &[String],
    build_sink: impl FnOnce(
        Arc<dyn wefton_state_ports::store::StatePorts>,
        Arc<dyn wefton_feature_ports::agents::AgentService>,
        Arc<dyn wefton_execution_ports::clock::ClockPort>,
    ) -> Arc<dyn me::MessageService>,
    binding: RecoveryBinding,
    refuse_settlement_writes: bool,
    description: &str,
) -> ProductionReportOutcome {
    use wefton_state_ports::audit::AuditPort;
    use wefton_state_ports::store::StatePorts;
    let rig = build_rig_full(
        false,
        Some((filesystem, data_dir)),
        binding,
        refuse_settlement_writes,
        None,
    );
    let sink = build_sink(
        rig.state.clone(),
        rig.agents.clone(),
        Arc::new(run_host_launch_support::FixedClock::default()),
    );
    *rig.owner.report_sink.lock().unwrap() = Some(sink);
    rig.state
        .global
        .insert(
            "projects",
            &InsertRecord {
                id: "p1".into(),
                fields: [("name".into(), JsonValue::String("p1".into()))].into(),
            },
        )
        .unwrap();
    *rig.agents.role.lock().unwrap() = role.into();
    seed_assignment_message(&rig.state, task_id);
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: task_id.into(),
                fields: [
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("assignee".into(), JsonValue::String("a1".into())),
                    ("state".into(), JsonValue::String("ASSIGNED".into())),
                    ("creator".into(), JsonValue::String("leader".into())),
                    ("description".into(), JsonValue::String(description.into())),
                ]
                .into(),
            },
        )
        .unwrap();
    let mut tasks = Vec::with_capacity(replies.len());
    for reply in replies {
        *rig.transport.reply.lock().unwrap() = reply.clone();
        // The rig serves one request row for every scripted turn, and each
        // turn stands for a new request: a request is settled only once.
        let _ = rig.state.project.delete("settled-messages", "m1", None);
        let mut request = step_request("human:test");
        request.write = false;
        let result = rig.session.run_host(&request);
        assert!(result.is_ok(), "{result:?}");
        let _ = rig.session.register_pending_reports("p1"); // one runner round
        tasks.push(
            rig.state
                .project
                .get("tasks", task_id)
                .unwrap()
                .unwrap()
                .fields,
        );
    }
    let (audits, audit_data) = outcome_audits(&rig.state);
    let reply_texts = |collection: &str| {
        rig.state
            .project
            .list(collection, &|_| true)
            .unwrap()
            .into_iter()
            .filter_map(|row| match row.fields.get("reply") {
                Some(JsonValue::String(reply)) => Some(reply.clone()),
                _ => None,
            })
            .collect()
    };
    let staged_replies = reply_texts("reply-settlements");
    let settled_replies = reply_texts("settled-replies");
    let partial_notices = rig
        .state
        .project
        .list("messages", &|row| {
            row.fields.get("to") == Some(&JsonValue::String("lead".into()))
                && matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                if body.get("kind") == Some(&JsonValue::String("task_report_partial".into())))
        })
        .unwrap()
        .into_iter()
        .map(|row| JsonValue::Object(row.fields))
        .collect();
    let (turn_ends, followups, sent_sessions) =
        collect_loopguard_outcome(&rig.state, &rig.transport.sent.lock().unwrap());
    ProductionReportOutcome {
        tasks,
        audits,
        audit_data,
        staged_replies,
        settled_replies,
        partial_notices,
        wait_first: Vec::new(),
        wait_second: Vec::new(),
        turn_ends,
        followups,
        sent_sessions,
        sent_texts: rig
            .transport
            .sent
            .lock()
            .unwrap()
            .iter()
            .map(|turn| turn.text.clone())
            .collect(),
        peer_tasks: Vec::new(),
        continuations: Vec::new(),
    }
}

/// Drive the installed polling path once.
/// A single `run_host` with a turn budget runs the first turn and the poller
/// picks each enqueued follow-up back up inside the same call, so the test
/// observes same-session continuation instead of scripting every turn by
/// hand. Replies are served in order, one per turn. Returns the final task
/// row plus the shared loopguard outcome.
pub fn research_polled_report_turns(
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    data_dir: std::path::PathBuf,
    role: &str,
    task_id: &str,
    replies: &[String],
    build_sink: impl FnOnce(
        Arc<dyn wefton_state_ports::store::StatePorts>,
        Arc<dyn wefton_feature_ports::agents::AgentService>,
        Arc<dyn wefton_execution_ports::clock::ClockPort>,
    ) -> Arc<dyn me::MessageService>,
) -> ProductionReportOutcome {
    research_polled_report_turns_at_epoch(
        filesystem, data_dir, role, task_id, replies, build_sink, 0,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn research_polled_report_turns_at_epoch(
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    data_dir: std::path::PathBuf,
    role: &str,
    task_id: &str,
    replies: &[String],
    build_sink: impl FnOnce(
        Arc<dyn wefton_state_ports::store::StatePorts>,
        Arc<dyn wefton_feature_ports::agents::AgentService>,
        Arc<dyn wefton_execution_ports::clock::ClockPort>,
    ) -> Arc<dyn me::MessageService>,
    epoch: u64,
) -> ProductionReportOutcome {
    use wefton_state_ports::audit::AuditPort;
    use wefton_state_ports::store::StatePorts;
    let rig = build_rig_full(
        false,
        Some((filesystem, data_dir)),
        RecoveryBinding::Production,
        false,
        None,
    );
    let sink = build_sink(
        rig.state.clone(),
        rig.agents.clone(),
        Arc::new(run_host_launch_support::FixedClock::default()),
    );
    *rig.owner.report_sink.lock().unwrap() = Some(sink);
    rig.state
        .global
        .insert(
            "projects",
            &InsertRecord {
                id: "p1".into(),
                fields: [("name".into(), JsonValue::String("p1".into()))].into(),
            },
        )
        .unwrap();
    *rig.agents.role.lock().unwrap() = role.into();
    seed_assignment_message(&rig.state, task_id);
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields.insert(
                "ownerEpoch".into(),
                JsonValue::Number(JsonNumber::Unsigned(epoch)),
            );
            row.fields
                .insert("to".into(), JsonValue::String("a1".into()));
            Ok(None)
        })
        .unwrap();
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: task_id.into(),
                fields: [
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("assignee".into(), JsonValue::String("a1".into())),
                    ("state".into(), JsonValue::String("ASSIGNED".into())),
                    ("creator".into(), JsonValue::String("leader".into())),
                    (
                        "ownerEpoch".into(),
                        JsonValue::Number(JsonNumber::Unsigned(epoch)),
                    ),
                    (
                        "description".into(),
                        JsonValue::String("research brief".into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    // The poll loop reads the agent row (liveness, runtime, consuming turn);
    // the rig's agent service is fake-backed, so seed the row it needs.
    rig.state
        .project
        .insert(
            "agents",
            &InsertRecord {
                id: "a1".into(),
                fields: [
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("status".into(), JsonValue::String("IDLE".into())),
                    (
                        "runtimePluginId".into(),
                        JsonValue::String("openai.codex".into()),
                    ),
                    ("role".into(), JsonValue::String(role.into())),
                ]
                .into(),
            },
        )
        .unwrap();
    *rig.transport.reply_queue.lock().unwrap() = replies
        .iter()
        .cloned()
        .collect::<std::collections::VecDeque<_>>();
    // The polling host settles real messages, including the initial assignment.
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields.extend([
                ("schema_version".into(), JsonValue::String("1".into())),
                ("message_id".into(), JsonValue::String("m1".into())),
                ("to".into(), JsonValue::String("a1".into())),
                ("type".into(), JsonValue::String("TASK_ASSIGN".into())),
                ("priority".into(), JsonValue::String("normal".into())),
                ("idempotency_key".into(), JsonValue::String("key-m1".into())),
                ("delivery_state".into(), JsonValue::String("QUEUED".into())),
                ("response_required".into(), JsonValue::Bool(false)),
                (
                    "queued_at".into(),
                    JsonValue::String("2026-01-01T00:00:00.000Z".into()),
                ),
                ("seq".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
            ]);
            Ok(None)
        })
        .unwrap();
    rig.owner.queue_from_store.store(true, Ordering::SeqCst);
    let mut request = step_request("human:test");
    request.write = false;
    request.once = false;
    request.max_hops = Some(replies.len() as u64 + 2);
    let result = rig.session.run_host(&request);
    assert!(result.is_ok() == run_host_launch_support::ok_end(replies));
    let tasks = vec![
        rig.state
            .project
            .get("tasks", task_id)
            .unwrap()
            .unwrap()
            .fields,
    ];
    let (audits, audit_data) = outcome_audits(&rig.state);
    let reply_texts = |collection: &str| {
        rig.state
            .project
            .list(collection, &|_| true)
            .unwrap()
            .into_iter()
            .filter_map(|row| match row.fields.get("reply") {
                Some(JsonValue::String(reply)) => Some(reply.clone()),
                _ => None,
            })
            .collect()
    };
    let staged_replies = reply_texts("reply-settlements");
    let settled_replies = reply_texts("settled-replies");
    let partial_notices = rig
        .state
        .project
        .list("messages", &|row| {
            row.fields.get("to") == Some(&JsonValue::String("lead".into()))
                && matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                if body.get("kind") == Some(&JsonValue::String("task_report_partial".into())))
        })
        .unwrap()
        .into_iter()
        .map(|row| JsonValue::Object(row.fields))
        .collect();
    let (turn_ends, followups, sent_sessions) =
        collect_loopguard_outcome(&rig.state, &rig.transport.sent.lock().unwrap());
    ProductionReportOutcome {
        tasks,
        audits,
        audit_data,
        staged_replies,
        settled_replies,
        partial_notices,
        wait_first: Vec::new(),
        wait_second: Vec::new(),
        turn_ends,
        followups,
        sent_sessions,
        sent_texts: rig
            .transport
            .sent
            .lock()
            .unwrap()
            .iter()
            .map(|turn| turn.text.clone())
            .collect(),
        peer_tasks: Vec::new(),
        continuations: Vec::new(),
    }
}

/// One claimed turn's task row plus its
/// dispatch-ledger end.
pub struct ClaimedTurn {
    pub task: std::collections::BTreeMap<String, JsonValue>,
    pub end: wefton_contracts::stall_zero::TurnEndV1,
}

pub struct ClaimedReportOutcome {
    pub turns: Vec<ClaimedTurn>,
    pub sent_sessions: Vec<String>,
    pub sent_texts: Vec<String>,
    pub read_audits: Vec<JsonValue>,
    pub settled_replies: Vec<StoredRecord>,
    pub read_fault_hits: usize,
}

/// Drive the installed claim path once per
/// reply. Each turn reserves a dispatch bound to its own message, claims it,
/// and runs through `run_host_dispatch`, so every turn settles through the
/// claim branch and records its machine outcome on the dispatch ledger.
/// Returns the per-turn task rows with their ledger ends.
pub fn research_claimed_report_turns(
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    data_dir: std::path::PathBuf,
    role: &str,
    task_id: &str,
    replies: &[String],
    build_sink: impl FnOnce(
        Arc<dyn wefton_state_ports::store::StatePorts>,
        Arc<dyn wefton_feature_ports::agents::AgentService>,
        Arc<dyn wefton_execution_ports::clock::ClockPort>,
    ) -> Arc<dyn me::MessageService>,
) -> ClaimedReportOutcome {
    research_claimed_report_turns_with_read_fault(
        filesystem, data_dir, role, task_id, replies, build_sink, 0,
    )
}

pub fn research_claimed_report_turns_with_read_fault(
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    data_dir: std::path::PathBuf,
    role: &str,
    task_id: &str,
    replies: &[String],
    build_sink: impl FnOnce(
        Arc<dyn wefton_state_ports::store::StatePorts>,
        Arc<dyn wefton_feature_ports::agents::AgentService>,
        Arc<dyn wefton_execution_ports::clock::ClockPort>,
    ) -> Arc<dyn me::MessageService>,
    fault: u8,
) -> ClaimedReportOutcome {
    use wefton_contracts::stall_zero::{DispatchOrigin, DispatchPhase, DispatchV1, TurnSourceV1};
    use wefton_state_ports::stall_zero::DispatchLedger;
    use wefton_state_ports::store::StatePorts;
    let rig = build_rig_full_stall_zero(
        false,
        Some((filesystem, data_dir)),
        RecoveryBinding::Production,
        false,
        None,
        true,
        None,
    );
    rig.state
        .project
        .answer_read_fault
        .store(fault, Ordering::SeqCst);
    let sink = build_sink(
        rig.state.clone(),
        rig.agents.clone(),
        Arc::new(run_host_launch_support::FixedClock::default()),
    );
    *rig.owner.report_sink.lock().unwrap() = Some(sink);
    rig.owner.queue_from_store.store(true, Ordering::SeqCst);
    rig.state
        .global
        .insert(
            "projects",
            &InsertRecord {
                id: "p1".into(),
                fields: [("name".into(), JsonValue::String("p1".into()))].into(),
            },
        )
        .unwrap();
    *rig.agents.role.lock().unwrap() = role.into();
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: task_id.into(),
                fields: [
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("assignee".into(), JsonValue::String("a1".into())),
                    ("state".into(), JsonValue::String("ASSIGNED".into())),
                    ("creator".into(), JsonValue::String("leader".into())),
                    (
                        "description".into(),
                        JsonValue::String("research brief".into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    if fault == 9 || fault == 10 {
        for n in 0..600 {
            rig.state
                .project
                .insert(
                    "tasks",
                    &InsertRecord {
                        id: format!("old{n}"),
                        fields: [
                            ("projectId".into(), JsonValue::String("p1".into())),
                            ("assignee".into(), JsonValue::String("a1".into())),
                            (
                                "state".into(),
                                JsonValue::String(
                                    if fault == 9 { "DONE" } else { "ASSIGNED" }.into(),
                                ),
                            ),
                        ]
                        .into(),
                    },
                )
                .unwrap();
        }
        if fault == 9 {
            for n in 0..2 {
                rig.state
                    .project
                    .insert(
                        "tasks",
                        &InsertRecord {
                            id: format!("open{n}"),
                            fields: [
                                ("projectId".into(), JsonValue::String("p1".into())),
                                ("assignee".into(), JsonValue::String("a1".into())),
                                ("state".into(), JsonValue::String("ASSIGNED".into())),
                            ]
                            .into(),
                        },
                    )
                    .unwrap();
            }
        }
    }
    for (index, _) in replies.iter().enumerate() {
        // Fresh ids: the rig already seeds a minimal `m1`.
        let id = format!("cm{}", index + 1);
        rig.state
            .project
            .insert(
                "messages",
                &InsertRecord {
                    id: id.clone(),
                    fields: [
                        ("project_id".into(), JsonValue::String("p1".into())),
                        ("message_id".into(), JsonValue::String(id.clone())),
                        ("schema_version".into(), JsonValue::String("1".into())),
                        ("from".into(), JsonValue::String("lead".into())),
                        ("to".into(), JsonValue::String("a1".into())),
                        ("type".into(), JsonValue::String("TASK_ASSIGN".into())),
                        (
                            "idempotency_key".into(),
                            JsonValue::String(format!("key-{id}")),
                        ),
                        ("priority".into(), JsonValue::String("normal".into())),
                        ("delivery_state".into(), JsonValue::String("QUEUED".into())),
                        ("response_required".into(), JsonValue::Bool(false)),
                        (
                            "queued_at".into(),
                            JsonValue::String(format!("2026-01-01T00:{:02}:00.000Z", index + 1)),
                        ),
                        ("task_id".into(), JsonValue::String(task_id.into())),
                        (
                            "seq".into(),
                            JsonValue::Number(JsonNumber::Unsigned(index as u64 + 1)),
                        ),
                        (
                            "body".into(),
                            JsonValue::Object(
                                [("text".into(), JsonValue::String("do it".into()))].into(),
                            ),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    let mut turns = Vec::with_capacity(replies.len());
    for (index, reply) in replies.iter().enumerate() {
        let message_id = format!("cm{}", index + 1);
        let dispatch_id = format!("d{}", index + 1);
        *rig.transport.reply.lock().unwrap() = reply.clone();
        let store = rig.state.project_store("p1").unwrap();
        let ledger = DispatchLedger::new(store, "p1");
        ledger
            .reserve(
                DispatchV1 {
                    project: "p1".into(),
                    dispatch_id: dispatch_id.clone(),
                    request_id: format!("r{}", index + 1),
                    intent_digest: format!("intent{}", index + 1),
                    requester: "human:test".into(),
                    target: "a1".into(),
                    task_id: Some(task_id.into()),
                    message_id: Some(message_id.clone()),
                    run_id: Some("run1".into()),
                    model: None,
                    effort: None,
                    parent_id: None,
                    origin: DispatchOrigin::LegacyMessage,
                    grant_requirement: None,
                    created_at: 1000,
                    admit_by: 2000,
                    generation: 1,
                    phase: DispatchPhase::Queued,
                },
                Vec::new(),
            )
            .unwrap();
        ledger
            .compare_and_swap(
                &dispatch_id,
                1,
                &mut |current| {
                    let source = TurnSourceV1::Message {
                        message_id: message_id.clone(),
                    };
                    if current.dispatch.phase != DispatchPhase::Queued
                        || current
                            .source
                            .as_ref()
                            .is_some_and(|prior| prior != &source)
                    {
                        return Err(WeftonError {
                            code: ErrorCode::StaleEpoch,
                            message: "fixture: dispatch claim stale".into(),
                            details: Default::default(),
                        });
                    }
                    current.dispatch.phase = DispatchPhase::Claimed;
                    current.source = Some(source);
                    Ok(())
                },
                Vec::new(),
            )
            .unwrap();
        let request = step_request("human:test");
        let result = rig.session.run_host_dispatch(&request, &dispatch_id);
        assert!(result.is_ok(), "turn {index}: {result:?}");
        let end = ledger
            .end(&dispatch_id)
            .unwrap()
            .unwrap_or_else(|| panic!("turn {index} records a ledger end"));
        let task = rig
            .state
            .project
            .get("tasks", task_id)
            .unwrap()
            .unwrap()
            .fields;
        turns.push(ClaimedTurn { task, end });
    }
    let sent_sessions = rig
        .transport
        .sent
        .lock()
        .unwrap()
        .iter()
        .map(|turn| turn.runtime_session_id.clone())
        .collect();
    let sent_texts = rig
        .transport
        .sent
        .lock()
        .unwrap()
        .iter()
        .map(|turn| turn.text.clone())
        .collect();
    use wefton_state_ports::audit::AuditPort;
    let mut read_audits_by_key = std::collections::BTreeMap::new();
    for row in rig.state.audit.read_tail(200, &mut |_| {}).unwrap() {
        if row.action == "turn.read_failed"
            && let JsonValue::Object(data) = &row.data
            && let Some(JsonValue::String(key)) = data.get("outboxKey")
        {
            assert!(
                read_audits_by_key
                    .insert(key.clone(), row.data.clone())
                    .is_none(),
                "duplicate audit line"
            );
        }
    }
    for row in rig
        .state
        .project
        .list("audit-obligations", &|row| {
            matches!(row.fields.get("event"), Some(JsonValue::Object(event))
            if event.get("action") == Some(&JsonValue::String("turn.read_failed".into())))
        })
        .unwrap()
    {
        if let Some(JsonValue::Object(event)) = row.fields.get("event")
            && let Some(JsonValue::Object(data)) = event.get("data")
            && let Some(JsonValue::String(key)) = data.get("outboxKey")
        {
            read_audits_by_key.insert(key.clone(), JsonValue::Object(data.clone()));
        }
    }
    let read_audits = read_audits_by_key.into_values().collect();
    let settled_replies = rig
        .state
        .project
        .list("settled-replies", &|_| true)
        .unwrap();
    let read_fault_hits = rig.state.project.answer_read_hits.load(Ordering::SeqCst);
    ClaimedReportOutcome {
        turns,
        sent_sessions,
        sent_texts,
        read_audits,
        settled_replies,
        read_fault_hits,
    }
}

/// A lenient multi-turn driver for environment-fault
/// injection. Like `research_production_report_turns_with_binding` but each
/// turn may lose the agent lock mid-turn (`lose_lock[i]`) and a failed turn
/// is recorded instead of aborting the test, so the run can prove the fault
/// consumed no hop and the next turn still proceeds.
/// Seed the standing assignment message with the task
/// link and the leader lineage the follow-up writer needs (`from` must be a
/// non-empty sender other than the worker).
pub fn seed_assignment_message(state: &run_host_launch_support::State, task_id: &str) {
    state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields
                .insert("task_id".into(), JsonValue::String(task_id.into()));
            row.fields
                .insert("from".into(), JsonValue::String("lead".into()));
            Ok(None)
        })
        .unwrap();
}

pub struct LenientTurn {
    pub ok: bool,
    pub task: std::collections::BTreeMap<String, JsonValue>,
}

pub struct LenientReportOutcome {
    pub turns: Vec<LenientTurn>,
    pub audits: Vec<String>,
    pub turn_ends: Vec<wefton_contracts::stall_zero::TurnEndV1>,
    pub followups: Vec<JsonValue>,
    pub sent_sessions: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
pub fn research_production_report_turns_lenient(
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    data_dir: std::path::PathBuf,
    role: &str,
    task_id: &str,
    replies: &[String],
    lose_lock: &[bool],
    build_sink: impl FnOnce(
        Arc<dyn wefton_state_ports::store::StatePorts>,
        Arc<dyn wefton_feature_ports::agents::AgentService>,
        Arc<dyn wefton_execution_ports::clock::ClockPort>,
    ) -> Arc<dyn me::MessageService>,
    description: &str,
) -> LenientReportOutcome {
    use wefton_state_ports::audit::AuditPort;
    use wefton_state_ports::store::StatePorts;
    let rig = build_rig_full(
        false,
        Some((filesystem, data_dir)),
        RecoveryBinding::Production,
        false,
        None,
    );
    let sink = build_sink(
        rig.state.clone(),
        rig.agents.clone(),
        Arc::new(run_host_launch_support::FixedClock::default()),
    );
    *rig.owner.report_sink.lock().unwrap() = Some(sink);
    rig.state
        .global
        .insert(
            "projects",
            &InsertRecord {
                id: "p1".into(),
                fields: [("name".into(), JsonValue::String("p1".into()))].into(),
            },
        )
        .unwrap();
    *rig.agents.role.lock().unwrap() = role.into();
    seed_assignment_message(&rig.state, task_id);
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: task_id.into(),
                fields: [
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("assignee".into(), JsonValue::String("a1".into())),
                    ("state".into(), JsonValue::String("ASSIGNED".into())),
                    ("creator".into(), JsonValue::String("leader".into())),
                    ("description".into(), JsonValue::String(description.into())),
                ]
                .into(),
            },
        )
        .unwrap();
    let mut turns = Vec::with_capacity(replies.len());
    for (index, reply) in replies.iter().enumerate() {
        // A fresh lock acquisition starts every turn (as in production); only
        // the sticky fixture flag from an injected fault is cleared.
        rig.locks.lock().unwrap().lost = false;
        rig.transport.lose_lock_in_turn.store(
            lose_lock.get(index).copied().unwrap_or(false),
            Ordering::SeqCst,
        );
        *rig.transport.reply.lock().unwrap() = reply.clone();
        let mut request = step_request("human:test");
        request.write = false;
        let ok = rig.session.run_host(&request).is_ok();
        turns.push(LenientTurn {
            ok,
            task: rig
                .state
                .project
                .get("tasks", task_id)
                .unwrap()
                .unwrap()
                .fields,
        });
    }
    let audits = rig
        .state
        .audit
        .read_tail(100, &mut |_| {})
        .unwrap()
        .into_iter()
        .map(|row| row.action)
        .collect();
    let (turn_ends, followups, sent_sessions) =
        collect_loopguard_outcome(&rig.state, &rig.transport.sent.lock().unwrap());
    LenientReportOutcome {
        turns,
        audits,
        turn_ends,
        followups,
        sent_sessions,
    }
}

pub struct PartialLeaderState {
    pub acquire: bool,
    pub expire_before_first: bool,
    pub reacquire_after_first: bool,
}

struct WaitClock {
    inner: Arc<run_host_launch_support::FixedClock>,
}

impl wefton_execution_ports::clock::ClockPort for WaitClock {
    fn boot_identity(&self) -> Result<String, wefton_foundation::core_error::WeftonError> {
        self.inner.boot_identity()
    }
    fn paired_sample(
        &self,
    ) -> Result<
        wefton_execution_ports::clock::PairedSample,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.paired_sample()
    }
    fn now(&self) -> std::time::SystemTime {
        self.inner.now()
    }
    fn sleep(&self, ms: u64) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    fn reconcile_clock(
        &self,
        clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<
        wefton_contracts::platform_policy_records::ClockReconcileResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.reconcile_clock(clock)
    }
    fn elapsed_origin(&self) -> Box<dyn Fn() -> std::time::Duration + Send + Sync> {
        let origin = std::time::Instant::now();
        Box::new(move || origin.elapsed())
    }
    fn deadline_after(&self, remaining: std::time::Duration) -> Option<std::time::Instant> {
        self.inner.deadline_after(remaining)
    }
    fn boot_clock_evidence(
        &self,
        operation_id: &str,
    ) -> Result<
        (
            String,
            std::time::SystemTime,
            u64,
            u64,
            wefton_contracts::platform_records::ClockEvidence,
        ),
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.boot_clock_evidence(operation_id)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn research_production_report_turns_with_leader(
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    data_dir: std::path::PathBuf,
    role: &str,
    task_id: &str,
    replies: &[String],
    build_sink: impl FnOnce(
        Arc<dyn wefton_state_ports::store::StatePorts>,
        Arc<dyn wefton_feature_ports::agents::AgentService>,
        Arc<dyn wefton_execution_ports::clock::ClockPort>,
    ) -> Arc<dyn me::MessageService>,
    leader: PartialLeaderState,
) -> ProductionReportOutcome {
    use wefton_state_ports::audit::AuditPort;
    use wefton_state_ports::store::StatePorts;
    let rig = build_rig_full(
        false,
        Some((filesystem, data_dir)),
        RecoveryBinding::Production,
        false,
        None,
    );
    rig.state
        .global
        .insert(
            "projects",
            &InsertRecord {
                id: "p1".into(),
                fields: [("name".into(), JsonValue::String("p1".into()))].into(),
            },
        )
        .unwrap();
    let sink = build_sink(
        rig.state.clone(),
        rig.agents.clone(),
        Arc::new(WaitClock {
            inner: Arc::new(run_host_launch_support::FixedClock::default()),
        }),
    );
    *rig.owner.report_sink.lock().unwrap() = Some(sink.clone());
    *rig.agents.role.lock().unwrap() = role.into();
    let lease_ttl =
        std::time::Duration::from_millis(wefton_agents::lease_store::default_lease_ttl_ms());
    *rig.agents.lease.lock().unwrap() = Some(LeaseMode {
        leases: wefton_agents::lease_store::lease_store(
            rig.state.clone() as std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
            lease_ttl,
        )
        .unwrap(),
        clock: rig.clock.clone(),
    });
    let live_leader = || -> Option<String> {
        rig.agents
            .current_leader("p1")
            .unwrap_or_else(|error| panic!("production lease read failed: {error:?}"))
    };
    if leader.acquire {
        let leases = rig
            .agents
            .lease
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .leases
            .clone();
        let view = wefton_agents::lease_store::acquire_lease(
            &leases,
            "p1",
            "lead",
            "human:test",
            lease_ttl,
            rig.clock.now(),
        )
        .unwrap_or_else(|error| panic!("production acquire failed: {error:?}"));
        assert_eq!(view.leader_id, "lead", "acquire must seat lead");
        assert_eq!(
            live_leader(),
            Some("lead".into()),
            "production read must see the live lease right after acquire"
        );
        assert_eq!(
            wefton_state_ports::leader_inbox::leader_of_record(&rig.state.project, "p1").unwrap(),
            Some("lead".into()),
            "acquire must pin the leader of record"
        );
        if leader.expire_before_first {
            rig.clock.millis.fetch_add(
                lease_ttl.as_millis() as u64 + 1_000,
                std::sync::atomic::Ordering::SeqCst,
            );
            assert_eq!(
                live_leader(),
                None,
                "production read must see no live leader once the injected clock passes the TTL"
            );
            assert_eq!(
                wefton_state_ports::leader_inbox::leader_of_record(&rig.state.project, "p1")
                    .unwrap(),
                Some("lead".into()),
                "the leader of record must survive lease expiry"
            );
        }
    }
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields
                .insert("task_id".into(), JsonValue::String(task_id.into()));
            row.fields
                .insert("seq".into(), JsonValue::Number(JsonNumber::Unsigned(1)));
            Ok(None)
        })
        .unwrap();
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: task_id.into(),
                fields: [
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("assignee".into(), JsonValue::String("a1".into())),
                    ("state".into(), JsonValue::String("ASSIGNED".into())),
                    ("creator".into(), JsonValue::String("leader".into())),
                    (
                        "description".into(),
                        JsonValue::String("research brief".into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    let mut tasks = Vec::with_capacity(replies.len());
    for (index, reply) in replies.iter().enumerate() {
        if leader.reacquire_after_first && index == 1 {
            let leases = rig
                .agents
                .lease
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .leases
                .clone();
            let view = wefton_agents::lease_store::acquire_lease(
                &leases,
                "p1",
                "lead",
                "human:test",
                lease_ttl,
                rig.clock.now(),
            )
            .unwrap_or_else(|error| panic!("production reacquire failed: {error:?}"));
            assert_eq!(view.leader_id, "lead", "reacquire must seat lead again");
            assert_eq!(
                live_leader(),
                Some("lead".into()),
                "production read must see the live lease again after reacquire"
            );
        }
        *rig.transport.reply.lock().unwrap() = reply.clone();
        let mut request = step_request("human:test");
        request.write = false;
        let result = rig.session.run_host(&request);
        assert!(result.is_ok(), "{result:?}");
        tasks.push(
            rig.state
                .project
                .get("tasks", task_id)
                .unwrap()
                .unwrap()
                .fields,
        );
    }
    let audits = rig
        .state
        .audit
        .read_tail(100, &mut |_| {})
        .unwrap()
        .into_iter()
        .map(|row| row.action)
        .collect();
    let reply_texts = |collection: &str| {
        rig.state
            .project
            .list(collection, &|_| true)
            .unwrap()
            .into_iter()
            .filter_map(|row| match row.fields.get("reply") {
                Some(JsonValue::String(reply)) => Some(reply.clone()),
                _ => None,
            })
            .collect()
    };
    let staged_replies = reply_texts("reply-settlements");
    let settled_replies = reply_texts("settled-replies");
    let partial_notices = rig
        .state
        .project
        .list("messages", &|row| {
            row.fields.get("to") == Some(&JsonValue::String("lead".into()))
                && matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                if body.get("kind") == Some(&JsonValue::String("task_report_partial".into())))
        })
        .unwrap()
        .into_iter()
        .map(|row| JsonValue::Object(row.fields))
        .collect();
    let audit_data_rows = rig.state.audit.read_tail(100, &mut |_| {}).unwrap();
    let audit_data: Vec<(String, JsonValue)> = audit_data_rows
        .into_iter()
        .map(|row| (row.action, row.data))
        .collect();
    let (first_timeout, first_cursor, wait_first) = wait_drain(&sink, Some("m0.a0.r0".into()));
    assert!(
        !first_timeout,
        "fresh wait must surface the partial: {wait_first:?}"
    );
    let (second_timeout, _, wait_second) = wait_drain(&sink, Some(first_cursor));
    assert!(
        second_timeout,
        "the redelivery must happen exactly once: {wait_second:?}"
    );
    let (turn_ends, followups, sent_sessions) =
        collect_loopguard_outcome(&rig.state, &rig.transport.sent.lock().unwrap());
    ProductionReportOutcome {
        tasks,
        audits,
        audit_data,
        staged_replies,
        settled_replies,
        partial_notices,
        wait_first,
        wait_second,
        turn_ends,
        followups,
        sent_sessions,
        sent_texts: rig
            .transport
            .sent
            .lock()
            .unwrap()
            .iter()
            .map(|turn| turn.text.clone())
            .collect(),
        peer_tasks: Vec::new(),
        continuations: Vec::new(),
    }
}

pub struct ProductionSettlementFailure {
    pub error: String,
    pub task: std::collections::BTreeMap<String, JsonValue>,
    pub audits: Vec<String>,
}

pub fn research_production_settlement_failure(
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    data_dir: std::path::PathBuf,
    role: &str,
    task_id: &str,
    reply: &str,
    build_sink: impl FnOnce(
        Arc<dyn wefton_state_ports::store::StatePorts>,
        Arc<dyn wefton_feature_ports::agents::AgentService>,
        Arc<dyn wefton_execution_ports::clock::ClockPort>,
    ) -> Arc<dyn me::MessageService>,
    binding: RecoveryBinding,
) -> ProductionSettlementFailure {
    use wefton_state_ports::audit::AuditPort;
    use wefton_state_ports::store::StatePorts;
    let rig = build_rig_full(false, Some((filesystem, data_dir)), binding, true, None);
    let sink = build_sink(
        rig.state.clone(),
        rig.agents.clone(),
        Arc::new(run_host_launch_support::FixedClock::default()),
    );
    *rig.owner.report_sink.lock().unwrap() = Some(sink);
    rig.state
        .global
        .insert(
            "projects",
            &InsertRecord {
                id: "p1".into(),
                fields: [("name".into(), JsonValue::String("p1".into()))].into(),
            },
        )
        .unwrap();
    *rig.agents.role.lock().unwrap() = role.into();
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields
                .insert("task_id".into(), JsonValue::String(task_id.into()));
            Ok(None)
        })
        .unwrap();
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: task_id.into(),
                fields: [
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("assignee".into(), JsonValue::String("a1".into())),
                    ("state".into(), JsonValue::String("ASSIGNED".into())),
                    ("creator".into(), JsonValue::String("leader".into())),
                    (
                        "description".into(),
                        JsonValue::String("research brief".into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    *rig.transport.reply.lock().unwrap() = reply.to_string();
    let mut request = step_request("human:test");
    request.write = false;
    let error = rig.session.run_host(&request).unwrap_err();
    let task = rig
        .state
        .project
        .get("tasks", task_id)
        .unwrap()
        .unwrap()
        .fields;
    let audits = rig
        .state
        .audit
        .read_tail(100, &mut |_| {})
        .unwrap()
        .into_iter()
        .map(|row| row.action)
        .collect();
    ProductionSettlementFailure {
        error: format!("{error:?}"),
        task,
        audits,
    }
}

pub struct ProductionSettlementFailureSequence {
    pub error: String,
    pub first_task: std::collections::BTreeMap<String, JsonValue>,
    pub task: std::collections::BTreeMap<String, JsonValue>,
    pub audits: Vec<String>,
    pub staged_replies: Vec<String>,
    pub settled_replies: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
pub fn research_production_settlement_failure_after_partial(
    filesystem: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    data_dir: std::path::PathBuf,
    role: &str,
    task_id: &str,
    first_reply: &str,
    second_reply: &str,
    build_sink: impl FnOnce(
        Arc<dyn wefton_state_ports::store::StatePorts>,
        Arc<dyn wefton_feature_ports::agents::AgentService>,
        Arc<dyn wefton_execution_ports::clock::ClockPort>,
    ) -> Arc<dyn me::MessageService>,
    binding: RecoveryBinding,
) -> ProductionSettlementFailureSequence {
    use wefton_state_ports::audit::AuditPort;
    use wefton_state_ports::store::StatePorts;
    let gate = Arc::new(AtomicBool::new(false));
    let rig = build_rig_full(
        false,
        Some((filesystem, data_dir)),
        binding,
        true,
        Some(gate.clone()),
    );
    let sink = build_sink(
        rig.state.clone(),
        rig.agents.clone(),
        Arc::new(run_host_launch_support::FixedClock::default()),
    );
    *rig.owner.report_sink.lock().unwrap() = Some(sink);
    rig.state
        .global
        .insert(
            "projects",
            &InsertRecord {
                id: "p1".into(),
                fields: [("name".into(), JsonValue::String("p1".into()))].into(),
            },
        )
        .unwrap();
    *rig.agents.role.lock().unwrap() = role.into();
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields
                .insert("task_id".into(), JsonValue::String(task_id.into()));
            Ok(None)
        })
        .unwrap();
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: task_id.into(),
                fields: [
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("assignee".into(), JsonValue::String("a1".into())),
                    ("state".into(), JsonValue::String("ASSIGNED".into())),
                    ("creator".into(), JsonValue::String("leader".into())),
                    (
                        "description".into(),
                        JsonValue::String("research brief".into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    let task_snapshot = || {
        rig.state
            .project
            .get("tasks", task_id)
            .unwrap()
            .unwrap()
            .fields
    };
    *rig.transport.reply.lock().unwrap() = first_reply.to_string();
    let mut first_request = step_request("human:test");
    first_request.write = false;
    let first_result = rig.session.run_host(&first_request);
    assert!(first_result.is_ok(), "{first_result:?}");
    let first_task = task_snapshot();
    gate.store(true, Ordering::SeqCst);
    *rig.transport.reply.lock().unwrap() = second_reply.to_string();
    let mut second_request = step_request("human:test");
    second_request.write = false;
    let error = rig.session.run_host(&second_request).unwrap_err();
    let task = task_snapshot();
    let audits = rig
        .state
        .audit
        .read_tail(100, &mut |_| {})
        .unwrap()
        .into_iter()
        .map(|row| row.action)
        .collect();
    let reply_texts = |collection: &str| {
        rig.state
            .project
            .list(collection, &|_| true)
            .unwrap()
            .into_iter()
            .filter_map(|row| match row.fields.get("reply") {
                Some(JsonValue::String(reply)) => Some(reply.clone()),
                _ => None,
            })
            .collect()
    };
    ProductionSettlementFailureSequence {
        error: format!("{error:?}"),
        first_task,
        task,
        audits,
        staged_replies: reply_texts("reply-settlements"),
        settled_replies: reply_texts("settled-replies"),
    }
}

fn worker_turn_with_message(body: &str) -> (Rig, String, wefton_testkit::ForceTempDir) {
    let (rig, result, data) = worker_turn_in(body, None);
    (rig, result.unwrap(), data)
}

/// `work`: the worker's folder; by default one the product keeps.
fn worker_turn_in(
    body: &str,
    work: Option<&std::path::Path>,
) -> (
    Rig,
    Result<String, WeftonError>,
    wefton_testkit::ForceTempDir,
) {
    let data = wefton_testkit::ForceTempDir::new().unwrap();
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data.path()).unwrap());
    let rig = build_rig_with_filesystem(false, Some((filesystem, data.path().to_path_buf())));
    *rig.agents.role.lock().unwrap() = "worker".into();
    let work = work.map_or_else(|| data.path().join("work"), std::path::Path::to_path_buf);
    std::fs::create_dir_all(&work).unwrap();
    *rig.agents.changed_after_lock.lock().unwrap() =
        Some(("worktree".into(), Some(work.to_str().unwrap().into())));
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            let Some(JsonValue::Object(fields)) = row.fields.get_mut("body") else {
                panic!("message body")
            };
            fields.insert("text".into(), JsonValue::String(body.into()));
            Ok(None)
        })
        .unwrap();
    let result = rig
        .session
        .run_host(&step_request("human:test"))
        .map(|_| rig.transport.sent.lock().unwrap()[0].text.clone());
    if result.is_err() {
        assert!(
            rig.transport.sent.lock().unwrap().is_empty(),
            "refused prompt reached runtime"
        );
    }
    (rig, result, data)
}

#[test]
fn a_message_at_the_inline_limit_is_handed_over_as_it_is() {
    let body = format!("{}END", "界".repeat(7997));
    let (_rig, sent, _data) = worker_turn_with_message(&body);
    assert!(sent.ends_with(&body));
    assert!(!sent.contains(".wefton-inbox/"));
}

#[test]
fn a_longer_message_is_handed_over_whole_in_a_file() {
    let body = format!("- first\n- second\n{}END-OF-FINDINGS", "界x".repeat(10_000));
    let (rig, sent, _data) = worker_turn_with_message(&body);
    assert!(!sent.contains("END-OF-FINDINGS"));
    let named = sent
        .split_whitespace()
        .find(|word| word.starts_with(".wefton-inbox/"))
        .unwrap_or_else(|| panic!("no file named: {sent}"));
    assert!(sent.contains(&format!("{} bytes, 2 listed items", body.len())));
    let (record, _) = wefton_sessions::continuity::get(&rig.state.project, "a1")
        .unwrap()
        .unwrap();
    let file = record.cwd.join(named);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), body);
    assert_eq!(
        std::fs::read_to_string(file.with_file_name(".gitignore")).unwrap(),
        "*\n"
    );
}

/// A long message to a worker whose working folder is `work`.
fn long_turn_in(
    prepare: impl FnOnce(&std::path::Path),
) -> (
    Result<String, WeftonError>,
    String,
    std::path::PathBuf,
    wefton_testkit::ForceTempDir,
) {
    let outside = wefton_testkit::ForceTempDir::new().unwrap();
    let work = outside.path().join("shared");
    std::fs::create_dir(&work).unwrap();
    prepare(&work);
    let body = format!("{}END-OF-FINDINGS", "界x".repeat(10_000));
    let (_rig, sent, _data) = worker_turn_in(&body, Some(&work));
    (sent, body, work, outside)
}

#[test]
fn prompt_overflow_without_a_private_folder_refuses_before_send() {
    let (sent, _, work, _guard) = long_turn_in(|_| {});
    assert_eq!(
        sent.unwrap_err().details["reason"],
        JsonValue::String("turn_prompt_no_readable_folder".into())
    );
    assert_eq!(std::fs::read_dir(work).unwrap().count(), 0);
}

#[test]
fn prompt_overflow_does_not_write_to_a_shared_repository() {
    let (sent, _, work, _guard) = long_turn_in(|work| {
        std::fs::create_dir(work.join(".git")).unwrap();
    });
    assert_eq!(
        sent.unwrap_err().details["reason"],
        JsonValue::String("turn_prompt_no_readable_folder".into())
    );
    assert!(!work.join(".wefton-inbox").exists());
}

fn linked_work_tree(work: &std::path::Path) {
    std::fs::write(work.join(".git"), "gitdir: elsewhere\n").unwrap();
}

#[test]
fn other_files_in_the_inbox_are_left_alone_and_the_turn_runs() {
    let (sent, body, work, _guard) = long_turn_in(|work| {
        linked_work_tree(work);
        let inbox = work.join(".wefton-inbox");
        std::fs::create_dir_all(inbox.join("folder")).unwrap();
        std::fs::write(inbox.join(".gitignore"), "*\n").unwrap();
        std::fs::write(inbox.join("other--turn9.md"), "theirs").unwrap();
    });
    assert!(!sent.unwrap().ends_with(&body), "the message was filed");
    let inbox = work.join(".wefton-inbox");
    assert_eq!(
        std::fs::read_to_string(inbox.join("other--turn9.md")).unwrap(),
        "theirs"
    );
    assert!(inbox.join("folder").is_dir());
}

#[test]
fn prompt_overflow_refuses_when_its_inbox_cannot_be_written() {
    let (sent, _, work, _guard) = long_turn_in(|work| {
        linked_work_tree(work);
        std::fs::write(work.join(".wefton-inbox"), "theirs").unwrap();
    });
    assert_eq!(
        sent.unwrap_err().details["reason"],
        JsonValue::String("turn_prompt_file_unavailable".into())
    );
    assert_eq!(
        std::fs::read_to_string(work.join(".wefton-inbox")).unwrap(),
        "theirs"
    );
}

#[test]
fn a_dispatch_line_without_a_task_id_is_applied_to_the_turn_task() {
    let rig = setup("dispatcher", "a1", None);
    *rig.transport.reply.lock().unwrap() =
        "DISPATCH: seat w1; tier T2; review full; reviewer any".into();
    run(&rig);
    assert_eq!(assignee(&rig), "w1");
}

#[test]
fn dispatcher_long_brief_writes_overflow_to_dispatch_pack_and_keeps_full_brief_md() {
    let data = wefton_testkit::ForceTempDir::new().unwrap();
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data.path()).unwrap());
    let rig = build_rig_with_filesystem(false, Some((filesystem, data.path().to_path_buf())));
    *rig.agents.role.lock().unwrap() = "dispatcher".into();
    let brief = format!("{}END-OF-LONG-BRIEF", "界x".repeat(6000));
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            let Some(JsonValue::Object(fields)) = row.fields.get_mut("body") else {
                panic!("message body")
            };
            fields.insert("text".into(), JsonValue::String(brief.clone()));
            Ok(None)
        })
        .unwrap();
    run(&rig);
    let sent = rig.transport.sent.lock().unwrap()[0].text.clone();
    assert!(
        !sent.contains("END-OF-LONG-BRIEF"),
        "long brief should spill to file"
    );
    let pack_dir = data.path().join("dispatch-packs").join("p1").join("a1");
    let brief_md = std::fs::read_to_string(pack_dir.join("brief.md")).expect("brief.md");
    assert_eq!(brief_md, brief, "brief.md must keep full original brief");
    assert!(
        sent.contains("brief.md"),
        "dispatcher prompt must point to brief.md: {sent}"
    );
    assert!(
        !sent.contains(".wefton-inbox/"),
        "dispatcher prompt must not duplicate brief in .wefton-inbox/: {sent}"
    );
    assert!(
        !pack_dir.join(".wefton-inbox").exists(),
        "dispatcher pack must not create .wefton-inbox duplicate"
    );
}

#[test]
fn dispatcher_short_turn_writes_pack_and_brief_and_keeps_them_inline() {
    let data = wefton_testkit::ForceTempDir::new().unwrap();
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data.path()).unwrap());
    let rig = build_rig_with_filesystem(false, Some((filesystem, data.path().to_path_buf())));
    *rig.agents.role.lock().unwrap() = "dispatcher".into();
    let pack_dir = data.path().join("dispatch-packs").join("p1").join("a1");
    std::fs::create_dir_all(&pack_dir).unwrap();
    std::fs::write(pack_dir.join("brief.md"), "stale brief").unwrap();
    std::fs::write(pack_dir.join("pack.md"), "stale pack").unwrap();
    let brief = "Route task t1 to w1.";
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            let Some(JsonValue::Object(fields)) = row.fields.get_mut("body") else {
                panic!("message body")
            };
            fields.insert("text".into(), JsonValue::String(brief.into()));
            Ok(None)
        })
        .unwrap();
    run(&rig);
    let sent = rig.transport.sent.lock().unwrap()[0].text.clone();
    assert!(sent.contains(brief), "short brief must stay inline: {sent}");
    // The folder still records the whole turn: the previous turn's files are
    // overwritten with this turn's pack and brief, never removed.
    let brief_md = std::fs::read_to_string(pack_dir.join("brief.md")).expect("brief.md");
    assert_eq!(brief_md, brief, "brief.md must keep full current brief");
    let pack_md = std::fs::read_to_string(pack_dir.join("pack.md")).expect("pack.md");
    assert_ne!(pack_md, "stale pack", "pack.md must hold the current turn");
    assert!(
        sent.contains(&pack_md),
        "pack.md must match the pack sent inline"
    );
}

/// Three refused join merges in a row through the real turn path: the
/// first and the second refusal ask the worker again at once with the
/// full redo command, the third tells the leader, once, with the complete
/// command, and a rerun of a turn after a crash neither asks twice nor
/// counts twice. The inbox of the worker and of the leader is read after
/// each step.
#[cfg(target_os = "linux")]
#[test]
fn join_refusals_ask_twice_then_tell_the_leader_once() {
    use std::path::Path;
    use wefton_execution_ports::process::{GitRunOutput, GitRunPort};
    use wefton_state_ports::audit::AuditPort;

    const OLD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const REVIEWED: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const TARGET: &str = "cccccccccccccccccccccccccccccccccccccccc";
    const FOREIGN: &str = "ffffffffffffffffffffffffffffffffffffffff";
    const T1: &str = "1111111111111111111111111111111111111111";
    const T2: &str = "2222222222222222222222222222222222222222";
    const T3: &str = "3333333333333333333333333333333333333333";

    /// The seat's git: the worktree HEAD is whatever the test set last
    /// and is clean, every reported tip is a merge of the passed commit
    /// with a foreign main, and the foreign main is neither onward from
    /// the asked main nor on main.
    struct JoinGit {
        head: Arc<Mutex<String>>,
    }

    impl GitRunPort for JoinGit {
        fn run_git(
            &self,
            _: &Path,
            args: &[String],
            _: &wefton_contracts::child_env::ChildEnvironment,
            _: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<GitRunOutput, WeftonError> {
            let has = |word: &str| args.iter().any(|arg| arg == word);
            let (exit_code, stdout) = if has("symbolic-ref") {
                if args.iter().any(|arg| arg.starts_with("refs/")) {
                    (1, Vec::new())
                } else {
                    (0, b"refs/heads/wefton/p1/a1\n".to_vec())
                }
            } else if has("rev-parse") && has("--verify") && has("--quiet") {
                let oid = args
                    .iter()
                    .find_map(|arg| arg.strip_suffix("^{commit}"))
                    .map(|target| {
                        if target.starts_with("refs/") {
                            T1
                        } else {
                            target
                        }
                    })
                    .unwrap_or_default();
                (0, format!("{oid}\n").into_bytes())
            } else if has("rev-parse") {
                (0, format!("{}\n", self.head.lock().unwrap()).into_bytes())
            } else if has("rev-list") {
                let tip = args
                    .iter()
                    .find(|arg| arg.len() == 40 && arg.bytes().all(|byte| byte.is_ascii_hexdigit()))
                    .cloned()
                    .unwrap_or_default();
                (0, format!("{tip} {REVIEWED} {FOREIGN}\n").into_bytes())
            } else if has("--is-ancestor") {
                let ancestor_on_main = args.iter().any(|arg| arg == TARGET);
                (if ancestor_on_main { 0 } else { 1 }, Vec::new())
            } else {
                (0, Vec::new())
            };
            Ok(GitRunOutput {
                exit_code,
                stdout,
                stderr: Vec::new(),
            })
        }
    }

    fn message_text(row: &StoredRecord) -> String {
        match row.fields.get("body") {
            Some(JsonValue::Object(body)) => match body.get("text") {
                Some(JsonValue::String(text)) => text.clone(),
                other => panic!("message text is a string: {other:?}"),
            },
            other => panic!("message body is an object: {other:?}"),
        }
    }

    fn message_kind(row: &StoredRecord) -> String {
        match row.fields.get("body") {
            Some(JsonValue::Object(body)) => match body.get("kind") {
                Some(JsonValue::String(kind)) => kind.clone(),
                other => panic!("message kind is a string: {other:?}"),
            },
            other => panic!("message body is an object: {other:?}"),
        }
    }

    fn inbox(state: &run_host_launch_support::State, to: &str) -> Vec<StoredRecord> {
        state
            .project
            .list("messages", &|row| {
                row.id != "m1"
                    && matches!(
                        row.fields.get("to"),
                        Some(JsonValue::String(got)) if got == to
                    )
            })
            .unwrap()
    }

    fn refusals_of(state: &run_host_launch_support::State) -> Vec<(String, String)> {
        let task = state.project.get("tasks", "t1").unwrap().unwrap();
        let Some(JsonValue::Object(restack)) = task.fields.get("restack") else {
            panic!("the join row stays: {:?}", task.fields.get("restack"));
        };
        let Some(JsonValue::Array(entries)) = restack.get("refusals") else {
            return Vec::new();
        };
        entries
            .iter()
            .map(|entry| match entry {
                JsonValue::Object(entry) => (
                    match entry.get("tip") {
                        Some(JsonValue::String(tip)) => tip.clone(),
                        other => panic!("refusal tip is a string: {other:?}"),
                    },
                    match entry.get("turn") {
                        Some(JsonValue::String(turn)) => turn.clone(),
                        other => panic!("refusal turn is a string: {other:?}"),
                    },
                ),
                other => panic!("refusal entry is an object: {other:?}"),
            })
            .collect()
    }

    fn failure_of(state: &run_host_launch_support::State) -> String {
        let task = state.project.get("tasks", "t1").unwrap().unwrap();
        match task.fields.get("workerReportFailure") {
            Some(JsonValue::String(failure)) => failure.clone(),
            other => panic!("a refusal reason is recorded: {other:?}"),
        }
    }

    let data = wefton_testkit::ForceTempDir::new().unwrap();
    let root = data.path().canonicalize().unwrap();
    let work = root.join("work");
    let repo = root.join("repo");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    let work = work.canonicalize().unwrap();
    let repo = repo.canonicalize().unwrap();
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data.path()).unwrap());
    let rig = build_rig_full(
        false,
        Some((filesystem, data.path().to_path_buf())),
        RecoveryBinding::Production,
        false,
        None,
    );
    let head = Arc::new(Mutex::new(T1.to_string()));
    let git: Arc<dyn GitRunPort> = Arc::new(JoinGit { head: head.clone() });

    // The production message-service composition over the rig's store,
    // with the scripted git: `report_task` runs the real task-lifecycle
    // logic, so the refusal below is the code the product ships. Local
    // to this test: the wefton suite includes this file directly, so no
    // sibling module is reachable from here.
    struct ReviewStub;
    impl wefton_feature_ports::review::ReviewService for ReviewStub {
        fn assign(
            &self,
            _target_ref: &str,
        ) -> Result<wefton_feature_ports::review::ReviewAssignment, WeftonError> {
            Err(failure(ErrorCode::Unsupported, "review assign"))
        }
        fn evidence(
            &self,
            _review_id: &str,
        ) -> Result<Vec<wefton_feature_ports::review::EvidenceRef>, WeftonError> {
            Err(failure(ErrorCode::Unsupported, "review evidence"))
        }
        fn packet(
            &self,
            _review_id: &str,
        ) -> Result<wefton_feature_ports::review::ReviewPacket, WeftonError> {
            Err(failure(ErrorCode::Unsupported, "review packet"))
        }
        fn verdict(
            &self,
            _review_id: &str,
        ) -> Result<wefton_feature_ports::review::Verdict, WeftonError> {
            Err(failure(ErrorCode::Unsupported, "review verdict"))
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
            Err(failure(ErrorCode::Unsupported, "assign_review"))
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
            Err(failure(ErrorCode::Unsupported, "record_review"))
        }
        fn run_task_checks(
            &self,
            _task_id: &str,
            _report_revision: Option<u64>,
            _log_dir: &std::path::Path,
            _check_names: &[String],
            _worktree_path: &std::path::Path,
        ) -> Result<JsonValue, WeftonError> {
            Err(failure(ErrorCode::Unsupported, "run_task_checks"))
        }
    }
    struct TokensStub;
    impl wefton_feature_ports::usage_reading::TokenSource for TokensStub {
        fn snapshot(
            &self,
            project_id: &str,
        ) -> Result<wefton_contracts::usage_records::TokenSnapshot, WeftonError> {
            Ok(wefton_contracts::usage_records::TokenSnapshot {
                project_id: project_id.into(),
                contributions: Vec::new(),
                earliest_retained_cursor: None,
                current_cursor: None,
                coverage: wefton_contracts::usage_records::TokenIntervalCoverage::Unknown,
                reasons: Vec::new(),
                observed_at_utc: std::time::UNIX_EPOCH,
            })
        }
    }
    let tasks = wefton_messages::task_lifecycle::task_lifecycle(
        rig.state.clone(),
        rig.agents.clone(),
        Arc::new(ReviewStub),
        Arc::new(FixedClock::default()),
    )
    .with_git(git);
    let sender = wefton_messages::msg_send::message_sender(
        rig.state.clone(),
        rig.agents.clone(),
        tasks.clone(),
        Arc::new(FixedClock::default()),
    );
    let query = wefton_messages::msg_query::message_query(
        rig.state.clone(),
        rig.agents.clone(),
        Arc::new(TokensStub),
    );
    let waiter = wefton_messages::wait_events::event_waiter(
        rig.state.clone(),
        rig.agents.clone(),
        wefton_messages::msg_query::message_query(
            rig.state.clone(),
            rig.agents.clone(),
            Arc::new(TokensStub),
        ),
        Arc::new(FixedClock::default()),
    );
    let settle = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
        rig.state.clone(),
        Arc::new(FixedClock::default()),
    );
    let sink = Arc::new(wefton_messages::message_service::message_service_facade(
        sender,
        query,
        tasks,
        waiter,
        settle,
        rig.agents.clone(),
    ));
    *rig.owner.report_sink.lock().unwrap() = Some(sink);
    rig.state
        .global
        .insert(
            "projects",
            &InsertRecord {
                id: "p1".into(),
                fields: [
                    ("name".into(), JsonValue::String("p1".into())),
                    (
                        "repo".into(),
                        JsonValue::String(repo.to_string_lossy().into_owned()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    // The seat row lives in the project store (the report runs scoped, so
    // the scoped store is the project store). Its role is not a worker
    // role on purpose: no native runner owns the seat in the fixture, so
    // the writer guard must stay None and the tip verifies through the
    // live worktree HEAD instead, like every other research report here.
    rig.state
        .project
        .insert(
            "agents",
            &InsertRecord {
                id: "a1".into(),
                fields: [
                    ("role".into(), JsonValue::String("researcher".into())),
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("name".into(), JsonValue::String("a1".into())),
                    (
                        "worktree".into(),
                        JsonValue::String(work.to_string_lossy().into_owned()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    rig.state
        .project
        .insert(
            "leases",
            &InsertRecord {
                id: "p1".into(),
                fields: [("leaderId".into(), JsonValue::String("lead".into()))].into(),
            },
        )
        .unwrap();
    *rig.agents.role.lock().unwrap() = "worker".into();
    seed_assignment_message(&rig.state, "t1");
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".into(),
                fields: [
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("assignee".into(), JsonValue::String("a1".into())),
                    ("state".into(), JsonValue::String("ASSIGNED".into())),
                    ("creator".into(), JsonValue::String("leader".into())),
                    (
                        "description".into(),
                        JsonValue::String("research brief".into()),
                    ),
                    (
                        "reportRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                    ("assignedBase".into(), JsonValue::String(OLD.into())),
                    ("tip".into(), JsonValue::String(REVIEWED.into())),
                    (
                        "reviews".into(),
                        JsonValue::Array(vec![JsonValue::Object(
                            [
                                ("id".into(), JsonValue::String("r1".into())),
                                ("verdict".into(), JsonValue::String("PASS".into())),
                                (
                                    "reportRevision".into(),
                                    JsonValue::Number(JsonNumber::Unsigned(1)),
                                ),
                                ("reviewerAgentId".into(), JsonValue::String("rev1".into())),
                                ("reviewedOid".into(), JsonValue::String(REVIEWED.into())),
                            ]
                            .into(),
                        )]),
                    ),
                    (
                        "restack".into(),
                        JsonValue::Object(
                            [
                                ("kind".into(), JsonValue::String("join".into())),
                                ("state".into(), JsonValue::String("pending".into())),
                                ("oldBase".into(), JsonValue::String(OLD.into())),
                                ("reviewed".into(), JsonValue::String(REVIEWED.into())),
                                ("target".into(), JsonValue::String(TARGET.into())),
                                ("assignee".into(), JsonValue::String("a1".into())),
                            ]
                            .into(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();

    let run_turn = |rig: &Rig, tip: &str| {
        *head.lock().unwrap() = tip.to_string();
        *rig.transport.reply.lock().unwrap() =
            format!("merged main\nTASK_REPORT t1: COMPLETE tip={tip} merged");
        let mut request = step_request("human:test");
        request.write = false;
        let result = rig.session.run_host(&request);
        assert!(result.is_ok(), "{result:?}");
        let _ = rig.session.register_pending_reports("p1"); // one runner round
    };
    let redo = format!("git reset --hard {REVIEWED} && git merge {TARGET}");

    // The first refusal asks the worker again at once with the full redo.
    run_turn(&rig, T1);
    assert_eq!(failure_of(&rig.state), "join_foreign_merge");
    let asks = inbox(&rig.state, "a1");
    assert_eq!(asks.len(), 1, "the first refusal asks again at once");
    assert_eq!(message_kind(&asks[0]), "worker_completion");
    assert!(message_text(&asks[0]).contains("手動解決衝突並執行 CHECKS"));
    assert!(
        message_text(&asks[0]).contains(&redo),
        "the ask carries the full redo command: {}",
        message_text(&asks[0])
    );
    assert!(
        message_text(&asks[0]).contains(&format!(
            "TASK_REPORT t1: COMPLETE{} <one sentence>",
            me::WORKER_REPORT_TIP_FIELD,
        )),
        "the ask carries the report line: {}",
        message_text(&asks[0])
    );
    assert!(
        inbox(&rig.state, "lead").is_empty(),
        "the leader hears nothing on the first refusal"
    );
    assert_eq!(refusals_of(&rig.state).len(), 1);

    // A rerun of the same turn after a crash: the intent is replayed with
    // the same turn and tip, and neither asks twice nor counts twice.
    let filed: Vec<StoredRecord> = rig.state.project.list("turn-reports", &|_| true).unwrap();
    assert_eq!(
        filed.len(),
        0,
        "a refused turn files nothing to replay-guard"
    );
    let turn_id = match rig
        .state
        .project
        .get("tasks", "t1")
        .unwrap()
        .unwrap()
        .fields
        .get("workerTurnReplies")
    {
        Some(JsonValue::Array(replies)) => match replies.first() {
            Some(JsonValue::Object(first)) => match first.get("turnId") {
                Some(JsonValue::String(id)) => id.clone(),
                other => panic!("the saved reply names its turn: {other:?}"),
            },
            other => panic!("the first saved reply is an object: {other:?}"),
        },
        other => panic!("the refused turn saved its reply: {other:?}"),
    };
    let reply = format!("merged main\nTASK_REPORT t1: COMPLETE tip={T1} merged");
    *head.lock().unwrap() = T1.to_string();
    rig.state
        .project
        .insert(
            "turn-intents",
            &InsertRecord {
                id: turn_id.clone(),
                fields: [
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("agentId".into(), JsonValue::String("a1".into())),
                    ("role".into(), JsonValue::String("worker".into())),
                    ("messageId".into(), JsonValue::String("m1".into())),
                    ("turnId".into(), JsonValue::String(turn_id)),
                    ("early".into(), JsonValue::Bool(false)),
                    ("sessionId".into(), JsonValue::String("runtime-s1".into())),
                    ("reply".into(), JsonValue::String(reply)),
                    ("unanswered".into(), JsonValue::String(String::new())),
                    ("canContinue".into(), JsonValue::Bool(true)),
                    ("stopped".into(), JsonValue::Bool(false)),
                    ("processes".into(), JsonValue::Array(Vec::new())),
                    // The assignment the turn held: task t1 at owner
                    // epoch 0 and report revision 1, like the live turn.
                    (
                        "held".into(),
                        JsonValue::Array(vec![JsonValue::String("t1 0 1".into())]),
                    ),
                    ("handed".into(), JsonValue::Array(Vec::new())),
                    ("atMs".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
                ]
                .into(),
            },
        )
        .unwrap();
    rig.clock
        .millis
        .store(60_000, std::sync::atomic::Ordering::SeqCst);
    let _ = rig.session.register_pending_reports("p1"); // the crash rerun
    rig.clock
        .millis
        .store(0, std::sync::atomic::Ordering::SeqCst);
    let rerun_asks = inbox(&rig.state, "a1");
    assert_eq!(
        rerun_asks.len(),
        1,
        "the rerun sends no second ask for the same turn"
    );
    assert_eq!(rerun_asks[0].id, asks[0].id, "the one ask is the first");
    assert_eq!(
        refusals_of(&rig.state).len(),
        1,
        "the rerun counts no second refusal for the same turn"
    );
    assert!(
        inbox(&rig.state, "lead").is_empty(),
        "the leader still hears nothing"
    );
    let joined: Vec<_> = rig
        .state
        .audit
        .read_tail(100, &mut |_| {})
        .unwrap()
        .into_iter()
        .filter(|row| {
            row.action == "worker.report_unregistered"
                && matches!(&row.data, JsonValue::Object(data) if data.get("joinTip") == Some(&JsonValue::String(T1.into())))
        })
        .collect();
    assert_eq!(
        joined.len(),
        1,
        "the refusal is audited exactly once across the rerun"
    );

    // The second refusal asks the worker again.
    run_turn(&rig, T2);
    assert_eq!(failure_of(&rig.state), "join_foreign_merge");
    let asks = inbox(&rig.state, "a1");
    assert_eq!(asks.len(), 2, "the second refusal asks again");
    assert!(
        asks.iter()
            .any(|ask| ask.id != rerun_asks[0].id && message_text(ask).contains(&redo)),
        "the second ask is new and carries the full redo"
    );
    assert!(
        inbox(&rig.state, "lead").is_empty(),
        "the leader hears nothing on the second refusal"
    );
    assert_eq!(refusals_of(&rig.state).len(), 2);

    // The third refusal tells the leader, once, with the complete command.
    run_turn(&rig, T3);
    assert_eq!(failure_of(&rig.state), "join_foreign_merge");
    assert_eq!(
        inbox(&rig.state, "a1").len(),
        2,
        "the third refusal asks the worker no more"
    );
    let notices = inbox(&rig.state, "lead");
    assert_eq!(notices.len(), 1, "the leader hears the third refusal once");
    assert_eq!(message_kind(&notices[0]), "worker_report_unregistered");
    assert!(message_text(&notices[0]).contains("合併遭拒絕"));
    assert!(message_text(&notices[0]).contains("手動解決衝突並執行 CHECKS"));
    assert!(
        message_text(&notices[0]).contains(&redo),
        "the leader hears the complete command: {}",
        message_text(&notices[0])
    );
    assert!(
        message_text(&notices[0]).contains("3 times"),
        "the leader hears the count: {}",
        message_text(&notices[0])
    );
    assert_eq!(refusals_of(&rig.state).len(), 3);

    // A fourth report of an old tip still counts after the prior escalation
    // archives. Its text and correlation differ from the third report.
    let earlier = archive_leader_notice(&rig.state, &notices[0]);
    run_turn(&rig, T3);
    assert_eq!(failure_of(&rig.state), "join_foreign_merge");
    assert_eq!(
        inbox(&rig.state, "a1").len(),
        2,
        "no further worker ask past the escalation"
    );
    assert!(inbox(&rig.state, "lead").is_empty());
    assert_eq!(
        rig.state
            .project
            .get("messages-archive", &earlier.id)
            .unwrap()
            .unwrap()
            .fields,
        earlier.fields
    );
    assert_eq!(
        refusals_of(&rig.state).len(),
        4,
        "a new turn's report is a new refusal"
    );
}

/// A stop at every write of the refusal sequence, for the first, second
/// and third refusal: the refusal row, the ask or escalation send, and the
/// refusal audit each fail once with a passing lock timeout, and each
/// rerun converges from what is already there. At the end exactly two
/// asks reached the worker and one escalation reached the leader: nothing
/// sent twice, nothing counted twice, no audit missing.
#[cfg(target_os = "linux")]
#[test]
fn join_refusal_stops_at_every_write_ask_twice_and_tell_the_leader_once() {
    use std::path::Path;
    use wefton_execution_ports::process::{GitRunOutput, GitRunPort};
    use wefton_state_ports::audit::AuditPort;

    const OLD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const REVIEWED: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const TARGET: &str = "cccccccccccccccccccccccccccccccccccccccc";
    const FOREIGN: &str = "ffffffffffffffffffffffffffffffffffffffff";
    const T1: &str = "1111111111111111111111111111111111111111";
    const T2: &str = "2222222222222222222222222222222222222222";
    const T3: &str = "3333333333333333333333333333333333333333";

    /// The seat's git: every reported tip is a merge of the passed commit
    /// with a foreign main, which is neither onward from the asked main
    /// nor on main.
    struct JoinGit {
        head: Arc<Mutex<String>>,
    }

    impl GitRunPort for JoinGit {
        fn run_git(
            &self,
            _: &Path,
            args: &[String],
            _: &wefton_contracts::child_env::ChildEnvironment,
            _: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<GitRunOutput, WeftonError> {
            let has = |word: &str| args.iter().any(|arg| arg == word);
            let (exit_code, stdout) = if has("symbolic-ref") {
                if args.iter().any(|arg| arg.starts_with("refs/")) {
                    (1, Vec::new())
                } else {
                    (0, b"refs/heads/wefton/p1/a1\n".to_vec())
                }
            } else if has("rev-parse") && has("--verify") && has("--quiet") {
                let oid = args
                    .iter()
                    .find_map(|arg| arg.strip_suffix("^{commit}"))
                    .map(|target| {
                        if target.starts_with("refs/") {
                            T1
                        } else {
                            target
                        }
                    })
                    .unwrap_or_default();
                (0, format!("{oid}\n").into_bytes())
            } else if has("rev-parse") {
                (0, format!("{}\n", self.head.lock().unwrap()).into_bytes())
            } else if has("rev-list") {
                let tip = args
                    .iter()
                    .find(|arg| arg.len() == 40 && arg.bytes().all(|byte| byte.is_ascii_hexdigit()))
                    .cloned()
                    .unwrap_or_default();
                (0, format!("{tip} {REVIEWED} {FOREIGN}\n").into_bytes())
            } else if has("--is-ancestor") {
                let ancestor_on_main = args.iter().any(|arg| arg == TARGET);
                (if ancestor_on_main { 0 } else { 1 }, Vec::new())
            } else {
                (0, Vec::new())
            };
            Ok(GitRunOutput {
                exit_code,
                stdout,
                stderr: Vec::new(),
            })
        }
    }

    fn inbox(state: &run_host_launch_support::State, to: &str) -> Vec<StoredRecord> {
        state
            .project
            .list("messages", &|row| {
                row.id != "m1"
                    && matches!(
                        row.fields.get("to"),
                        Some(JsonValue::String(got)) if got == to
                    )
            })
            .unwrap()
    }

    fn refusals_of(state: &run_host_launch_support::State) -> usize {
        let task = state.project.get("tasks", "t1").unwrap().unwrap();
        let Some(JsonValue::Object(restack)) = task.fields.get("restack") else {
            panic!("the join row stays: {:?}", task.fields.get("restack"));
        };
        match restack.get("refusals") {
            Some(JsonValue::Array(entries)) => entries.len(),
            None => 0,
            other => panic!("refusals stay an array: {other:?}"),
        }
    }

    fn failure_of(state: &run_host_launch_support::State) -> String {
        let task = state.project.get("tasks", "t1").unwrap().unwrap();
        match task.fields.get("workerReportFailure") {
            Some(JsonValue::String(failure)) => failure.clone(),
            other => panic!("a refusal reason is recorded: {other:?}"),
        }
    }

    fn intents_of(state: &run_host_launch_support::State) -> Vec<StoredRecord> {
        state.project.list("turn-intents", &|_| true).unwrap()
    }

    fn join_audits_of(state: &run_host_launch_support::State, tip: &str) -> usize {
        state
            .audit
            .read_tail(100, &mut |_| {})
            .unwrap()
            .into_iter()
            .filter(|row| {
                row.action == "worker.report_unregistered"
                    && matches!(&row.data, JsonValue::Object(data) if data.get("joinTip") == Some(&JsonValue::String(tip.into())))
            })
            .count()
    }

    let faults = Arc::new(JoinFaults {
        fail_row: AtomicBool::new(false),
        fail_send: AtomicBool::new(false),
        fail_tell_send: AtomicBool::new(false),
        fail_audit: AtomicBool::new(false),
        kind: AtomicU8::new(FAULT_LOCK),
        code: AtomicU8::new(255),
        fail_deep_tasks: AtomicBool::new(false),
    });
    let data = wefton_testkit::ForceTempDir::new().unwrap();
    let root = data.path().canonicalize().unwrap();
    let work = root.join("work");
    let repo = root.join("repo");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    let work = work.canonicalize().unwrap();
    let repo = repo.canonicalize().unwrap();
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data.path()).unwrap());
    let rig = build_rig_full_stall_zero(
        false,
        Some((filesystem, data.path().to_path_buf())),
        RecoveryBinding::Production,
        false,
        None,
        false,
        Some(faults.clone()),
    );
    let head = Arc::new(Mutex::new(T1.to_string()));
    let git: Arc<dyn GitRunPort> = Arc::new(JoinGit { head: head.clone() });

    // The sink sends through this wrapper, so the send fault stops the
    // ask or escalation insert; reads and refused filings pass through.
    let fault_state: Arc<JoinFaultState> = Arc::new(JoinFaultState::wrap(
        rig.state.clone(),
        rig.state.project_id.clone(),
        faults.clone(),
    ));

    struct ReviewStub;
    impl wefton_feature_ports::review::ReviewService for ReviewStub {
        fn assign(
            &self,
            _target_ref: &str,
        ) -> Result<wefton_feature_ports::review::ReviewAssignment, WeftonError> {
            Err(failure(ErrorCode::Unsupported, "review assign"))
        }
        fn evidence(
            &self,
            _review_id: &str,
        ) -> Result<Vec<wefton_feature_ports::review::EvidenceRef>, WeftonError> {
            Err(failure(ErrorCode::Unsupported, "review evidence"))
        }
        fn packet(
            &self,
            _review_id: &str,
        ) -> Result<wefton_feature_ports::review::ReviewPacket, WeftonError> {
            Err(failure(ErrorCode::Unsupported, "review packet"))
        }
        fn verdict(
            &self,
            _review_id: &str,
        ) -> Result<wefton_feature_ports::review::Verdict, WeftonError> {
            Err(failure(ErrorCode::Unsupported, "review verdict"))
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
            Err(failure(ErrorCode::Unsupported, "assign_review"))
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
            Err(failure(ErrorCode::Unsupported, "record_review"))
        }
        fn run_task_checks(
            &self,
            _task_id: &str,
            _report_revision: Option<u64>,
            _log_dir: &std::path::Path,
            _check_names: &[String],
            _worktree_path: &std::path::Path,
        ) -> Result<JsonValue, WeftonError> {
            Err(failure(ErrorCode::Unsupported, "run_task_checks"))
        }
    }
    struct TokensStub;
    impl wefton_feature_ports::usage_reading::TokenSource for TokensStub {
        fn snapshot(
            &self,
            project_id: &str,
        ) -> Result<wefton_contracts::usage_records::TokenSnapshot, WeftonError> {
            Ok(wefton_contracts::usage_records::TokenSnapshot {
                project_id: project_id.into(),
                contributions: Vec::new(),
                earliest_retained_cursor: None,
                current_cursor: None,
                coverage: wefton_contracts::usage_records::TokenIntervalCoverage::Unknown,
                reasons: Vec::new(),
                observed_at_utc: std::time::UNIX_EPOCH,
            })
        }
    }
    let tasks = wefton_messages::task_lifecycle::task_lifecycle(
        fault_state.clone(),
        rig.agents.clone(),
        Arc::new(ReviewStub),
        Arc::new(FixedClock::default()),
    )
    .with_git(git);
    let sender = wefton_messages::msg_send::message_sender(
        fault_state.clone(),
        rig.agents.clone(),
        tasks.clone(),
        Arc::new(FixedClock::default()),
    );
    let query = wefton_messages::msg_query::message_query(
        fault_state.clone(),
        rig.agents.clone(),
        Arc::new(TokensStub),
    );
    let waiter = wefton_messages::wait_events::event_waiter(
        fault_state.clone(),
        rig.agents.clone(),
        wefton_messages::msg_query::message_query(
            fault_state.clone(),
            rig.agents.clone(),
            Arc::new(TokensStub),
        ),
        Arc::new(FixedClock::default()),
    );
    let settle = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
        fault_state.clone(),
        Arc::new(FixedClock::default()),
    );
    let sink = Arc::new(wefton_messages::message_service::message_service_facade(
        sender,
        query,
        tasks,
        waiter,
        settle,
        rig.agents.clone(),
    ));
    *rig.owner.report_sink.lock().unwrap() = Some(sink);
    rig.state
        .global
        .insert(
            "projects",
            &InsertRecord {
                id: "p1".into(),
                fields: [
                    ("name".into(), JsonValue::String("p1".into())),
                    (
                        "repo".into(),
                        JsonValue::String(repo.to_string_lossy().into_owned()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    rig.state
        .project
        .insert(
            "agents",
            &InsertRecord {
                id: "a1".into(),
                fields: [
                    ("role".into(), JsonValue::String("researcher".into())),
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("name".into(), JsonValue::String("a1".into())),
                    (
                        "worktree".into(),
                        JsonValue::String(work.to_string_lossy().into_owned()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    rig.state
        .project
        .insert(
            "leases",
            &InsertRecord {
                id: "p1".into(),
                fields: [("leaderId".into(), JsonValue::String("lead".into()))].into(),
            },
        )
        .unwrap();
    *rig.agents.role.lock().unwrap() = "worker".into();
    seed_assignment_message(&rig.state, "t1");
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".into(),
                fields: [
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("assignee".into(), JsonValue::String("a1".into())),
                    ("state".into(), JsonValue::String("ASSIGNED".into())),
                    ("creator".into(), JsonValue::String("leader".into())),
                    (
                        "description".into(),
                        JsonValue::String("research brief".into()),
                    ),
                    (
                        "reportRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                    ("assignedBase".into(), JsonValue::String(OLD.into())),
                    ("tip".into(), JsonValue::String(REVIEWED.into())),
                    (
                        "reviews".into(),
                        JsonValue::Array(vec![JsonValue::Object(
                            [
                                ("id".into(), JsonValue::String("r1".into())),
                                ("verdict".into(), JsonValue::String("PASS".into())),
                                (
                                    "reportRevision".into(),
                                    JsonValue::Number(JsonNumber::Unsigned(1)),
                                ),
                                ("reviewerAgentId".into(), JsonValue::String("rev1".into())),
                                ("reviewedOid".into(), JsonValue::String(REVIEWED.into())),
                            ]
                            .into(),
                        )]),
                    ),
                    (
                        "restack".into(),
                        JsonValue::Object(
                            [
                                ("kind".into(), JsonValue::String("join".into())),
                                ("state".into(), JsonValue::String("pending".into())),
                                ("oldBase".into(), JsonValue::String(OLD.into())),
                                ("reviewed".into(), JsonValue::String(REVIEWED.into())),
                                ("target".into(), JsonValue::String(TARGET.into())),
                                ("assignee".into(), JsonValue::String("a1".into())),
                            ]
                            .into(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();

    // One fresh turn, without the runner round: the faulted write stops it.
    let start_turn = |rig: &Rig, tip: &str| {
        *head.lock().unwrap() = tip.to_string();
        *rig.transport.reply.lock().unwrap() =
            format!("merged main\nTASK_REPORT t1: COMPLETE tip={tip} merged");
        let mut request = step_request("human:test");
        request.write = false;
        let result = rig.session.run_host(&request);
        assert!(result.is_ok(), "{result:?}");
    };
    // One runner round for a kept intent: aged past its owner's grace.
    let retry = |rig: &Rig| {
        rig.clock
            .millis
            .store(60_000, std::sync::atomic::Ordering::SeqCst);
        let _ = rig.session.register_pending_reports("p1");
        rig.clock
            .millis
            .store(0, std::sync::atomic::Ordering::SeqCst);
    };

    for (done, tip, asks, leads) in [(0, T1, 0, 0), (1, T2, 1, 0), (2, T3, 2, 0)] {
        // Stop 1: the refusal row. Nothing counted, the intent stays.
        faults.fail_row.store(true, Ordering::SeqCst);
        start_turn(&rig, tip);
        faults.fail_row.store(false, Ordering::SeqCst);
        assert_eq!(failure_of(&rig.state), "join_foreign_merge");
        assert_eq!(
            refusals_of(&rig.state),
            done,
            "refusal {} stops at its row write: nothing counted",
            done + 1
        );
        assert_eq!(
            intents_of(&rig.state).len(),
            1,
            "the intent stays for the rerun"
        );
        // Stop 2: the send. The rerun records first, then stops with no
        // new message, and the intent stays again.
        faults.fail_send.store(true, Ordering::SeqCst);
        retry(&rig);
        faults.fail_send.store(false, Ordering::SeqCst);
        assert_eq!(
            refusals_of(&rig.state),
            done + 1,
            "refusal {} records first on its rerun",
            done + 1
        );
        assert_eq!(
            inbox(&rig.state, "a1").len(),
            asks,
            "refusal {} stops at its send: the worker hears nothing new",
            done + 1
        );
        assert_eq!(
            inbox(&rig.state, "lead").len(),
            leads,
            "refusal {} stops at its send: the leader hears nothing new",
            done + 1
        );
        assert_eq!(
            intents_of(&rig.state).len(),
            1,
            "the intent stays for the next rerun"
        );
        // Stop 3: the audit. The message goes out, the audit stops, and
        // the intent stays one last time.
        let (want_asks, want_leads) = if done < 2 {
            (asks + 1, leads)
        } else {
            (asks, leads + 1)
        };
        faults.fail_audit.store(true, Ordering::SeqCst);
        retry(&rig);
        faults.fail_audit.store(false, Ordering::SeqCst);
        assert_eq!(
            inbox(&rig.state, "a1").len(),
            want_asks,
            "refusal {} sends its ask before the audit stops it",
            done + 1
        );
        assert_eq!(
            inbox(&rig.state, "lead").len(),
            want_leads,
            "refusal {} sends its escalation before the audit stops it",
            done + 1
        );
        assert_eq!(
            join_audits_of(&rig.state, tip),
            0,
            "refusal {} stops at its audit: nothing audited",
            done + 1
        );
        assert_eq!(
            intents_of(&rig.state).len(),
            1,
            "the intent stays until its audit lands"
        );
        // The clean rerun lands the audit exactly once and drops the
        // intent; nothing is sent or counted twice.
        retry(&rig);
        assert_eq!(
            join_audits_of(&rig.state, tip),
            1,
            "refusal {} audits exactly once across its stops",
            done + 1
        );
        assert_eq!(
            refusals_of(&rig.state),
            done + 1,
            "refusal {} counts exactly once across its stops",
            done + 1
        );
        assert_eq!(
            inbox(&rig.state, "a1").len(),
            want_asks,
            "the clean rerun asks nothing twice"
        );
        assert_eq!(
            inbox(&rig.state, "lead").len(),
            want_leads,
            "the clean rerun tells nothing twice"
        );
        assert!(
            intents_of(&rig.state).is_empty(),
            "the converged round drops its intent"
        );
    }

    assert_eq!(
        inbox(&rig.state, "a1").len(),
        2,
        "at the end exactly two asks reached the worker"
    );
    assert_eq!(
        inbox(&rig.state, "lead").len(),
        1,
        "at the end exactly one escalation reached the leader"
    );
    assert_eq!(
        refusals_of(&rig.state),
        3,
        "at the end exactly three refusals are counted"
    );
    assert_eq!(
        join_audits_of(&rig.state, T1)
            + join_audits_of(&rig.state, T2)
            + join_audits_of(&rig.state, T3),
        3,
        "at the end exactly three refusal audits exist"
    );
    let filed: Vec<StoredRecord> = rig.state.project.list("turn-reports", &|_| true).unwrap();
    assert_eq!(filed.len(), 0, "refused turns file nothing to replay-guard");
}

// An intent stays until its work is done: every refusal write error keeps
// it, the fifth kept try tells the leader once, and only a final reason
// drops it. The rig below mirrors the stop-at-every-write test above.

const K_OLD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const K_REVIEWED: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const K_TARGET: &str = "cccccccccccccccccccccccccccccccccccccccc";
const K_FOREIGN: &str = "ffffffffffffffffffffffffffffffffffffffff";
const K_T1: &str = "1111111111111111111111111111111111111111";
const K_T2: &str = "2222222222222222222222222222222222222222";
const K_T3: &str = "3333333333333333333333333333333333333333";

/// The seat's git: every reported tip is a merge of the passed commit
/// with a foreign main, which is neither onward from the asked main
/// nor on main.
struct KeptGit {
    head: Arc<Mutex<String>>,
}

impl wefton_execution_ports::process::GitRunPort for KeptGit {
    fn run_git(
        &self,
        _: &std::path::Path,
        args: &[String],
        _: &wefton_contracts::child_env::ChildEnvironment,
        _: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
        let has = |word: &str| args.iter().any(|arg| arg == word);
        let (exit_code, stdout) = if has("symbolic-ref") {
            if args.iter().any(|arg| arg.starts_with("refs/")) {
                (1, Vec::new())
            } else {
                (0, b"refs/heads/wefton/p1/a1\n".to_vec())
            }
        } else if has("rev-parse") && has("--verify") && has("--quiet") {
            let oid = args
                .iter()
                .find_map(|arg| arg.strip_suffix("^{commit}"))
                .map(|target| {
                    if target.starts_with("refs/") {
                        K_TARGET
                    } else {
                        target
                    }
                })
                .unwrap_or_default();
            (0, format!("{oid}\n").into_bytes())
        } else if has("rev-parse") {
            (0, format!("{}\n", self.head.lock().unwrap()).into_bytes())
        } else if has("rev-list") {
            let tip = args
                .iter()
                .find(|arg| arg.len() == 40 && arg.bytes().all(|byte| byte.is_ascii_hexdigit()))
                .cloned()
                .unwrap_or_default();
            (0, format!("{tip} {K_REVIEWED} {K_FOREIGN}\n").into_bytes())
        } else if has("--is-ancestor") {
            let ancestor_on_main = args.iter().any(|arg| arg == K_TARGET);
            (if ancestor_on_main { 0 } else { 1 }, Vec::new())
        } else {
            (0, Vec::new())
        };
        Ok(wefton_execution_ports::process::GitRunOutput {
            exit_code,
            stdout,
            stderr: Vec::new(),
        })
    }
}

struct KeptReviewStub;
impl wefton_feature_ports::review::ReviewService for KeptReviewStub {
    fn assign(
        &self,
        _target_ref: &str,
    ) -> Result<wefton_feature_ports::review::ReviewAssignment, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "review assign"))
    }
    fn evidence(
        &self,
        _review_id: &str,
    ) -> Result<Vec<wefton_feature_ports::review::EvidenceRef>, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "review evidence"))
    }
    fn packet(
        &self,
        _review_id: &str,
    ) -> Result<wefton_feature_ports::review::ReviewPacket, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "review packet"))
    }
    fn verdict(
        &self,
        _review_id: &str,
    ) -> Result<wefton_feature_ports::review::Verdict, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "review verdict"))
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
        Err(failure(ErrorCode::Unsupported, "assign_review"))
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
        Err(failure(ErrorCode::Unsupported, "record_review"))
    }
    fn run_task_checks(
        &self,
        _task_id: &str,
        _report_revision: Option<u64>,
        _log_dir: &std::path::Path,
        _check_names: &[String],
        _worktree_path: &std::path::Path,
    ) -> Result<JsonValue, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "run_task_checks"))
    }
}

struct KeptTokensStub;
impl wefton_feature_ports::usage_reading::TokenSource for KeptTokensStub {
    fn snapshot(
        &self,
        project_id: &str,
    ) -> Result<wefton_contracts::usage_records::TokenSnapshot, WeftonError> {
        Ok(wefton_contracts::usage_records::TokenSnapshot {
            project_id: project_id.into(),
            contributions: Vec::new(),
            earliest_retained_cursor: None,
            current_cursor: None,
            coverage: wefton_contracts::usage_records::TokenIntervalCoverage::Unknown,
            reasons: Vec::new(),
            observed_at_utc: std::time::UNIX_EPOCH,
        })
    }
}

struct KeptRig {
    rig: Rig,
    head: Arc<Mutex<String>>,
    faults: Arc<JoinFaults>,
    _data: wefton_testkit::ForceTempDir,
}

fn kept_setup(kind: u8) -> KeptRig {
    let faults = Arc::new(JoinFaults {
        fail_row: AtomicBool::new(false),
        fail_send: AtomicBool::new(false),
        fail_tell_send: AtomicBool::new(false),
        fail_audit: AtomicBool::new(false),
        kind: AtomicU8::new(kind),
        code: AtomicU8::new(255),
        fail_deep_tasks: AtomicBool::new(false),
    });
    let data = wefton_testkit::ForceTempDir::new().unwrap();
    let root = data.path().canonicalize().unwrap();
    let work = root.join("work");
    let repo = root.join("repo");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    let work = work.canonicalize().unwrap();
    let repo = repo.canonicalize().unwrap();
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data.path()).unwrap());
    let rig = build_rig_full_stall_zero(
        false,
        Some((filesystem, data.path().to_path_buf())),
        RecoveryBinding::Production,
        false,
        None,
        false,
        Some(faults.clone()),
    );
    let head = Arc::new(Mutex::new(K_T1.to_string()));
    let git: Arc<dyn wefton_execution_ports::process::GitRunPort> =
        Arc::new(KeptGit { head: head.clone() });
    let fault_state: Arc<JoinFaultState> = Arc::new(JoinFaultState::wrap(
        rig.state.clone(),
        rig.state.project_id.clone(),
        faults.clone(),
    ));
    let tasks = wefton_messages::task_lifecycle::task_lifecycle(
        fault_state.clone(),
        rig.agents.clone(),
        Arc::new(KeptReviewStub),
        Arc::new(FixedClock::default()),
    )
    .with_git(git);
    let sender = wefton_messages::msg_send::message_sender(
        fault_state.clone(),
        rig.agents.clone(),
        tasks.clone(),
        Arc::new(FixedClock::default()),
    );
    let query = wefton_messages::msg_query::message_query(
        fault_state.clone(),
        rig.agents.clone(),
        Arc::new(KeptTokensStub),
    );
    let waiter = wefton_messages::wait_events::event_waiter(
        fault_state.clone(),
        rig.agents.clone(),
        wefton_messages::msg_query::message_query(
            fault_state.clone(),
            rig.agents.clone(),
            Arc::new(KeptTokensStub),
        ),
        Arc::new(FixedClock::default()),
    );
    let settle = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
        fault_state.clone(),
        Arc::new(FixedClock::default()),
    );
    let sink = Arc::new(wefton_messages::message_service::message_service_facade(
        sender,
        query,
        tasks,
        waiter,
        settle,
        rig.agents.clone(),
    ));
    *rig.owner.report_sink.lock().unwrap() = Some(sink);
    rig.state
        .global
        .insert(
            "projects",
            &InsertRecord {
                id: "p1".into(),
                fields: [
                    ("name".into(), JsonValue::String("p1".into())),
                    (
                        "repo".into(),
                        JsonValue::String(repo.to_string_lossy().into_owned()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    rig.state
        .project
        .insert(
            "agents",
            &InsertRecord {
                id: "a1".into(),
                fields: [
                    ("role".into(), JsonValue::String("researcher".into())),
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("name".into(), JsonValue::String("a1".into())),
                    (
                        "worktree".into(),
                        JsonValue::String(work.to_string_lossy().into_owned()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    rig.state
        .project
        .insert(
            "leases",
            &InsertRecord {
                id: "p1".into(),
                fields: [("leaderId".into(), JsonValue::String("lead".into()))].into(),
            },
        )
        .unwrap();
    *rig.agents.role.lock().unwrap() = "worker".into();
    seed_assignment_message(&rig.state, "t1");
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".into(),
                fields: [
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("assignee".into(), JsonValue::String("a1".into())),
                    ("state".into(), JsonValue::String("ASSIGNED".into())),
                    ("creator".into(), JsonValue::String("leader".into())),
                    (
                        "description".into(),
                        JsonValue::String("research brief".into()),
                    ),
                    (
                        "reportRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                    ("assignedBase".into(), JsonValue::String(K_OLD.into())),
                    ("tip".into(), JsonValue::String(K_REVIEWED.into())),
                    (
                        "reviews".into(),
                        JsonValue::Array(vec![JsonValue::Object(
                            [
                                ("id".into(), JsonValue::String("r1".into())),
                                ("verdict".into(), JsonValue::String("PASS".into())),
                                (
                                    "reportRevision".into(),
                                    JsonValue::Number(JsonNumber::Unsigned(1)),
                                ),
                                ("reviewerAgentId".into(), JsonValue::String("rev1".into())),
                                ("reviewedOid".into(), JsonValue::String(K_REVIEWED.into())),
                            ]
                            .into(),
                        )]),
                    ),
                    (
                        "restack".into(),
                        JsonValue::Object(
                            [
                                ("kind".into(), JsonValue::String("join".into())),
                                ("state".into(), JsonValue::String("pending".into())),
                                ("oldBase".into(), JsonValue::String(K_OLD.into())),
                                ("reviewed".into(), JsonValue::String(K_REVIEWED.into())),
                                ("target".into(), JsonValue::String(K_TARGET.into())),
                                ("assignee".into(), JsonValue::String("a1".into())),
                            ]
                            .into(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    KeptRig {
        rig,
        head,
        faults,
        _data: data,
    }
}

fn kept_inbox(state: &run_host_launch_support::State, to: &str) -> Vec<StoredRecord> {
    state
        .project
        .list("messages", &|row| {
            row.id != "m1"
                && matches!(
                    row.fields.get("to"),
                    Some(JsonValue::String(got)) if got == to
                )
        })
        .unwrap()
}

fn archive_leader_notice(
    state: &run_host_launch_support::State,
    notice: &StoredRecord,
) -> StoredRecord {
    let store = &state.project;
    store
        .insert(
            "messages-archive",
            &InsertRecord {
                id: notice.id.clone(),
                fields: notice.fields.clone(),
            },
        )
        .unwrap();
    store
        .delete("messages", &notice.id, Some(notice.version))
        .unwrap();
    store.get("messages-archive", &notice.id).unwrap().unwrap()
}

fn kept_refusals(state: &run_host_launch_support::State) -> usize {
    let task = state.project.get("tasks", "t1").unwrap().unwrap();
    let Some(JsonValue::Object(restack)) = task.fields.get("restack") else {
        panic!("the join row stays: {:?}", task.fields.get("restack"));
    };
    match restack.get("refusals") {
        Some(JsonValue::Array(entries)) => entries.len(),
        None => 0,
        other => panic!("refusals stay an array: {other:?}"),
    }
}

fn kept_failure(state: &run_host_launch_support::State) -> Option<String> {
    let task = state.project.get("tasks", "t1").unwrap().unwrap();
    match task.fields.get("workerReportFailure") {
        Some(JsonValue::String(failure)) => Some(failure.clone()),
        None | Some(JsonValue::Null) => None,
        other => panic!("a refusal reason stays a string: {other:?}"),
    }
}

fn kept_intents(state: &run_host_launch_support::State) -> Vec<StoredRecord> {
    state.project.list("turn-intents", &|_| true).unwrap()
}

fn kept_audits(state: &run_host_launch_support::State, tip: &str) -> usize {
    use wefton_state_ports::audit::AuditPort;
    state
        .audit
        .read_tail(100, &mut |_| {})
        .unwrap()
        .into_iter()
        .filter(|row| {
            row.action == "worker.report_unregistered"
                && matches!(&row.data, JsonValue::Object(data) if data.get("joinTip") == Some(&JsonValue::String(tip.into())))
        })
        .count()
}

/// One fresh turn, without the runner round: the faulted write stops it.
fn kept_start_turn(rig: &KeptRig, tip: &str) {
    *rig.head.lock().unwrap() = tip.to_string();
    *rig.rig.transport.reply.lock().unwrap() =
        format!("merged main\nTASK_REPORT t1: COMPLETE tip={tip} merged");
    let mut request = step_request("human:test");
    request.write = false;
    let result = rig.rig.session.run_host(&request);
    assert!(result.is_ok(), "{result:?}");
}

/// One runner round for a kept intent: aged past its owner's grace.
fn kept_retry(rig: &KeptRig) {
    rig.rig
        .clock
        .millis
        .store(60_000, std::sync::atomic::Ordering::SeqCst);
    let _ = rig.rig.session.register_pending_reports("p1");
    rig.rig
        .clock
        .millis
        .store(0, std::sync::atomic::Ordering::SeqCst);
}

fn kept_tries(state: &run_host_launch_support::State) -> u64 {
    let intents = kept_intents(state);
    assert_eq!(intents.len(), 1, "one intent waits");
    match intents[0].fields.get("tries") {
        Some(JsonValue::Number(JsonNumber::Unsigned(tries))) => *tries,
        other => panic!("kept tries are counted: {other:?}"),
    }
}

fn kept_message_text(row: &StoredRecord) -> String {
    match row.fields.get("body") {
        Some(JsonValue::Object(body)) => match body.get("text") {
            Some(JsonValue::String(text)) => text.clone(),
            other => panic!("the notice carries text: {other:?}"),
        },
        other => panic!("the notice carries a body: {other:?}"),
    }
}

/// Disk full, io error and lock timeout at each of the three writes (row,
/// message, audit), at the first run and at the sweep, for the first,
/// second and third refusal: every error keeps the intent, and at the end
/// exactly two asks, one word to the leader, one audit each.
#[test]
fn join_refusal_every_error_kind_at_every_write_keeps_the_intent() {
    let rig = kept_setup(FAULT_LOCK);
    let faults = rig.faults.clone();
    // Each refusal stops at another kind per write: all three kinds meet
    // all three writes, row stops at the first run, message and audit
    // stops at the sweep.
    let kinds = [
        (FAULT_DISK, FAULT_IO, FAULT_LOCK),
        (FAULT_IO, FAULT_LOCK, FAULT_DISK),
        (FAULT_LOCK, FAULT_DISK, FAULT_IO),
    ];
    for (done, tip, (row_kind, send_kind, audit_kind), (asks, leads)) in [
        (0, K_T1, kinds[0], (0, 0)),
        (1, K_T2, kinds[1], (1, 0)),
        (2, K_T3, kinds[2], (2, 0)),
    ] {
        // Stop 1: the refusal row, at the first run. Nothing counted,
        // the intent stays.
        faults.kind.store(row_kind, Ordering::SeqCst);
        faults.fail_row.store(true, Ordering::SeqCst);
        kept_start_turn(&rig, tip);
        faults.fail_row.store(false, Ordering::SeqCst);
        assert_eq!(
            kept_failure(&rig.rig.state),
            Some("join_foreign_merge".into())
        );
        assert_eq!(
            kept_refusals(&rig.rig.state),
            done,
            "refusal {} stops at its row write: nothing counted",
            done + 1
        );
        assert_eq!(
            kept_intents(&rig.rig.state).len(),
            1,
            "the intent stays for the rerun"
        );
        // Stop 2: the send, at the sweep. The rerun records first, then
        // stops with no new message, and the intent stays again.
        faults.kind.store(send_kind, Ordering::SeqCst);
        faults.fail_send.store(true, Ordering::SeqCst);
        kept_retry(&rig);
        faults.fail_send.store(false, Ordering::SeqCst);
        assert_eq!(
            kept_refusals(&rig.rig.state),
            done + 1,
            "refusal {} records first on its rerun",
            done + 1
        );
        assert_eq!(
            kept_inbox(&rig.rig.state, "a1").len(),
            asks,
            "refusal {} stops at its send: the worker hears nothing new",
            done + 1
        );
        assert_eq!(
            kept_inbox(&rig.rig.state, "lead").len(),
            leads,
            "refusal {} stops at its send: the leader hears nothing new",
            done + 1
        );
        assert_eq!(
            kept_intents(&rig.rig.state).len(),
            1,
            "the intent stays for the next rerun"
        );
        // Stop 3: the audit, at the sweep. The message goes out, the
        // audit stops, and the intent stays one last time.
        let (want_asks, want_leads) = if done < 2 {
            (asks + 1, leads)
        } else {
            (asks, leads + 1)
        };
        faults.kind.store(audit_kind, Ordering::SeqCst);
        faults.fail_audit.store(true, Ordering::SeqCst);
        kept_retry(&rig);
        faults.fail_audit.store(false, Ordering::SeqCst);
        assert_eq!(
            kept_inbox(&rig.rig.state, "a1").len(),
            want_asks,
            "refusal {} sends its ask before the audit stops it",
            done + 1
        );
        assert_eq!(
            kept_inbox(&rig.rig.state, "lead").len(),
            want_leads,
            "refusal {} sends its escalation before the audit stops it",
            done + 1
        );
        assert_eq!(
            kept_audits(&rig.rig.state, tip),
            0,
            "refusal {} stops at its audit: nothing audited",
            done + 1
        );
        assert_eq!(
            kept_intents(&rig.rig.state).len(),
            1,
            "the intent stays until its audit lands"
        );
        // The clean rerun lands the audit exactly once and drops the
        // intent; nothing is sent or counted twice.
        kept_retry(&rig);
        assert_eq!(
            kept_audits(&rig.rig.state, tip),
            1,
            "refusal {} audits exactly once across its stops",
            done + 1
        );
        assert_eq!(
            kept_refusals(&rig.rig.state),
            done + 1,
            "refusal {} counts exactly once across its stops",
            done + 1
        );
        assert_eq!(
            kept_inbox(&rig.rig.state, "a1").len(),
            want_asks,
            "the clean rerun asks nothing twice"
        );
        assert_eq!(
            kept_inbox(&rig.rig.state, "lead").len(),
            want_leads,
            "the clean rerun tells nothing twice"
        );
        assert!(
            kept_intents(&rig.rig.state).is_empty(),
            "the converged round drops its intent"
        );
    }

    assert_eq!(
        kept_inbox(&rig.rig.state, "a1").len(),
        2,
        "at the end exactly two asks reached the worker"
    );
    let leads = kept_inbox(&rig.rig.state, "lead");
    assert_eq!(
        leads.len(),
        1,
        "at the end exactly one word reached the leader"
    );
    assert!(
        kept_message_text(&leads[0]).contains("was refused 3 times"),
        "the leader's one word is the third refusal's escalation: {}",
        kept_message_text(&leads[0])
    );
    assert_eq!(
        kept_refusals(&rig.rig.state),
        3,
        "at the end exactly three refusals are counted"
    );
    assert_eq!(
        kept_audits(&rig.rig.state, K_T1)
            + kept_audits(&rig.rig.state, K_T2)
            + kept_audits(&rig.rig.state, K_T3),
        3,
        "at the end exactly three refusal audits exist"
    );
}

/// A refusal row that never writes: tries 1..=4 tell nobody, try 5 tells
/// the leader once and sets `rests = now + 3_600_000` with `told = true`.
/// Sweeps before `rests` do not retry; once the clock advances past `rests`
/// and the fault clears, the sweep converges and drops the intent.
#[test]
fn kept_intent_tells_the_leader_once_after_five_tries() {
    let rig = kept_setup(FAULT_DISK);
    let faults = rig.faults.clone();
    faults.fail_row.store(true, Ordering::SeqCst);
    kept_start_turn(&rig, K_T1);
    assert_eq!(kept_tries(&rig.rig.state), 1, "the first run counts");
    assert!(kept_inbox(&rig.rig.state, "lead").is_empty());
    for tried in 2..=4 {
        kept_retry(&rig);
        assert_eq!(kept_tries(&rig.rig.state), tried);
        assert!(kept_inbox(&rig.rig.state, "lead").is_empty());
        assert_eq!(kept_intents(&rig.rig.state).len(), 1);
    }
    kept_retry(&rig);
    assert_eq!(kept_tries(&rig.rig.state), 5, "the fifth try counts");
    let intent = &kept_intents(&rig.rig.state)[0];
    let rests = match intent.fields.get("rests") {
        Some(JsonValue::Number(JsonNumber::Unsigned(ms))) => *ms,
        other => panic!("fifth try sets rests: {other:?}"),
    };
    let expected_rests = rig.rig.clock.millis.load(Ordering::SeqCst) + 3_600_000;
    assert_eq!(
        rests,
        60_000 + 3_600_000,
        "rests is one hour after try 5 ({expected_rests})"
    );
    assert_eq!(intent.fields.get("told"), Some(&JsonValue::Bool(true)));
    let leads = kept_inbox(&rig.rig.state, "lead");
    assert_eq!(leads.len(), 1, "the fifth try tells the leader once");
    assert!(kept_message_text(&leads[0]).contains("disk_full"));
    // Sweeps before `rests` do not retry.
    rig.rig.clock.millis.store(rests - 1, Ordering::SeqCst);
    let _ = rig.rig.session.register_pending_reports("p1");
    let _ = rig.rig.session.register_pending_reports("p1");
    assert_eq!(
        kept_tries(&rig.rig.state),
        5,
        "resting intent is skipped before due time"
    );
    assert_eq!(kept_inbox(&rig.rig.state, "lead").len(), 1);
    // Advance past `rests`, clear the fault -> converges once.
    faults.fail_row.store(false, Ordering::SeqCst);
    rig.rig.clock.millis.store(rests + 1, Ordering::SeqCst);
    let _ = rig.rig.session.register_pending_reports("p1");
    assert_eq!(kept_refusals(&rig.rig.state), 1);
    assert_eq!(kept_inbox(&rig.rig.state, "a1").len(), 1);
    assert_eq!(kept_audits(&rig.rig.state, K_T1), 1);
    assert!(kept_intents(&rig.rig.state).is_empty());
}

fn kept_sweep_at(rig: &KeptRig, ms: u64) {
    rig.rig.clock.millis.store(ms, Ordering::SeqCst);
    let _ = rig.rig.session.register_pending_reports("p1");
}

#[test]
fn pending_report_requires_its_original_session_identity() {
    let rig = kept_setup(FAULT_DISK);
    rig.faults.fail_row.store(true, Ordering::SeqCst);
    kept_start_turn(&rig, K_T1);
    let intent = kept_intents(&rig.rig.state).pop().unwrap();
    assert_eq!(intent.fields.get("early"), Some(&JsonValue::Bool(false)));
    let restore = intent.fields.get("sessionId").unwrap().clone();
    let set_session = |session: Option<JsonValue>| {
        rig.rig
            .state
            .project
            .update("turn-intents", &intent.id, None, &mut |row| {
                row.fields.remove("sessionId");
                if let Some(session) = session.as_ref() {
                    row.fields.insert("sessionId".into(), session.clone());
                }
                Ok(None)
            })
            .unwrap();
    };
    rig.faults.fail_row.store(false, Ordering::SeqCst);
    for session in [None, Some(JsonValue::String(String::new()))] {
        set_session(session);
        kept_sweep_at(&rig, 60_000);
        assert_eq!(kept_refusals(&rig.rig.state), 0);
        let pending = kept_intents(&rig.rig.state);
        assert_eq!(pending.len(), 1);
        assert_eq!(
            pending[0].fields.get("early"),
            Some(&JsonValue::Bool(false))
        );
        assert!(kept_inbox(&rig.rig.state, "a1").is_empty());
    }
    set_session(Some(restore));
    kept_sweep_at(&rig, 60_000);
    assert!(kept_intents(&rig.rig.state).is_empty());
    assert_eq!(kept_refusals(&rig.rig.state), 1);
}

fn kept_over_audits(state: &run_host_launch_support::State, reason: &str) -> Vec<String> {
    use wefton_state_ports::audit::AuditPort;
    state
        .audit
        .read_tail(200, &mut |_| {})
        .unwrap()
        .into_iter()
        .filter(|row| row.action == "intent.over")
        .filter_map(|row| match &row.data {
            JsonValue::Object(d) if d.get("reason") == Some(&JsonValue::String(reason.into())) => {
                match d.get("outboxKey") {
                    Some(JsonValue::String(k)) => Some(k.clone()),
                    _ => None,
                }
            }
            _ => None,
        })
        .collect()
}

fn seed_intent(state: &run_host_launch_support::State, fields: &[(&str, JsonValue)]) {
    state
        .project
        .insert(
            "turn-intents",
            &InsertRecord {
                id: "turn_over".into(),
                fields: fields
                    .iter()
                    .map(|(k, v)| ((*k).into(), v.clone()))
                    .collect(),
            },
        )
        .unwrap();
}

/// Over or not over is read strictly from the task row (never from an error):
/// closed (DONE/FAILED/CANCELLED), other holder, other epoch, or superseded
/// review request -> one keyed `intent.over` audit and removed without `act`.
#[test]
fn over_is_read_from_the_task_row() {
    let base_intent = |role: &str, msg: &str, held: &[&str]| {
        vec![
            ("projectId", JsonValue::String("p1".into())),
            ("agentId", JsonValue::String("a1".into())),
            ("role", JsonValue::String(role.into())),
            ("messageId", JsonValue::String(msg.into())),
            ("turnId", JsonValue::String("turn_over".into())),
            ("early", JsonValue::Bool(false)),
            ("sessionId", JsonValue::String("runtime-s1".into())),
            (
                "reply",
                JsonValue::String(format!("TASK_REPORT t1: COMPLETE tip={K_T1} ok")),
            ),
            ("unanswered", JsonValue::String(String::new())),
            ("canContinue", JsonValue::Bool(true)),
            ("stopped", JsonValue::Bool(true)),
            ("processes", JsonValue::Array(Vec::new())),
            (
                "held",
                JsonValue::Array(
                    held.iter()
                        .map(|s| JsonValue::String((*s).into()))
                        .collect(),
                ),
            ),
            ("handed", JsonValue::Array(Vec::new())),
            ("atMs", JsonValue::Number(JsonNumber::Unsigned(0))),
        ]
    };
    for closed in ["DONE", "FAILED", "CANCELLED"] {
        let rig = kept_setup(FAULT_DISK);
        rig.rig
            .state
            .project
            .update("tasks", "t1", None, &mut |t| {
                t.fields
                    .insert("state".into(), JsonValue::String(closed.into()));
                Ok(None)
            })
            .unwrap();
        seed_intent(&rig.rig.state, &base_intent("worker", "m1", &["t1 0 1"]));
        kept_sweep_at(&rig, 60_000);
        assert!(
            kept_intents(&rig.rig.state).is_empty(),
            "{closed} drops intent"
        );
        let keys = kept_over_audits(&rig.rig.state, "intent_task_closed");
        assert_eq!(keys, vec!["intent-over:turn_over:intent_task_closed"]);
        assert_eq!(
            kept_refusals(&rig.rig.state),
            0,
            "act never ran for {closed}"
        );
    }
    // Other holder
    let rig = kept_setup(FAULT_DISK);
    rig.rig
        .state
        .project
        .update("tasks", "t1", None, &mut |t| {
            t.fields
                .insert("assignee".into(), JsonValue::String("other".into()));
            Ok(None)
        })
        .unwrap();
    seed_intent(&rig.rig.state, &base_intent("worker", "m1", &["t1 0 1"]));
    kept_sweep_at(&rig, 60_000);
    assert!(kept_intents(&rig.rig.state).is_empty());
    assert_eq!(
        kept_over_audits(&rig.rig.state, "intent_other_holder"),
        vec!["intent-over:turn_over:intent_other_holder"]
    );
    assert_eq!(kept_refusals(&rig.rig.state), 0);
    // Other epoch
    let rig = kept_setup(FAULT_DISK);
    rig.rig
        .state
        .project
        .update("tasks", "t1", None, &mut |t| {
            t.fields.insert(
                "ownerEpoch".into(),
                JsonValue::Number(JsonNumber::Unsigned(2)),
            );
            Ok(None)
        })
        .unwrap();
    seed_intent(&rig.rig.state, &base_intent("worker", "m1", &["t1 0 1"]));
    kept_sweep_at(&rig, 60_000);
    assert!(kept_intents(&rig.rig.state).is_empty());
    assert_eq!(
        kept_over_audits(&rig.rig.state, "intent_other_epoch"),
        vec!["intent-over:turn_over:intent_other_epoch"]
    );
    assert_eq!(kept_refusals(&rig.rig.state), 0);
    // Superseded review request
    let rig = kept_setup(FAULT_DISK);
    rig.rig
        .state
        .project
        .insert(
            "messages",
            &InsertRecord {
                id: "req1".into(),
                fields: [
                    ("project_id".into(), JsonValue::String("p1".into())),
                    ("message_id".into(), JsonValue::String("req1".into())),
                    ("to".into(), JsonValue::String("a1".into())),
                    ("type".into(), JsonValue::String("REVIEW_REQUEST".into())),
                    ("task_id".into(), JsonValue::String("t1".into())),
                    (
                        "body".into(),
                        JsonValue::Object(
                            [
                                ("kind".into(), JsonValue::String("review_request".into())),
                                ("taskId".into(), JsonValue::String("t1".into())),
                                (
                                    "reportRevision".into(),
                                    JsonValue::Number(JsonNumber::Unsigned(1)),
                                ),
                            ]
                            .into(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    rig.rig
        .state
        .project
        .update("tasks", "t1", None, &mut |t| {
            t.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(2)),
            );
            Ok(None)
        })
        .unwrap();
    seed_intent(&rig.rig.state, &base_intent("reviewer", "req1", &[]));
    kept_sweep_at(&rig, 60_000);
    assert!(kept_intents(&rig.rig.state).is_empty());
    assert_eq!(
        kept_over_audits(&rig.rig.state, "intent_review_superseded"),
        vec!["intent-over:turn_over:intent_review_superseded"]
    );
}

struct ReviewerFaultStub {
    code: Arc<AtomicU8>,
    fail: Arc<AtomicBool>,
    calls: Arc<AtomicUsize>,
}

impl wefton_feature_ports::review::ReviewService for ReviewerFaultStub {
    fn assign(
        &self,
        _: &str,
    ) -> Result<wefton_feature_ports::review::ReviewAssignment, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "assign"))
    }
    fn evidence(
        &self,
        _: &str,
    ) -> Result<Vec<wefton_feature_ports::review::EvidenceRef>, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "evidence"))
    }
    fn packet(&self, _: &str) -> Result<wefton_feature_ports::review::ReviewPacket, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "packet"))
    }
    fn verdict(&self, _: &str) -> Result<wefton_feature_ports::review::Verdict, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "verdict"))
    }
    fn assign_review(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: bool,
        _: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "assign_review"))
    }
    fn record_review_checked(
        &self,
        task_id: &str,
        actor: &str,
        reviewer: &str,
        verdict: &str,
        summary: Option<&str>,
        request: Option<&str>,
    ) -> Result<wefton_feature_ports::FilingOutcome, WeftonError> {
        if self.code.load(Ordering::SeqCst) == u8::MAX - 1 {
            self.calls.fetch_add(1, Ordering::SeqCst);
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: "Finding field `evidence_ref` is required / 必須提供 `evidence_ref`"
                    .into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("invalid_finding_evidence_ref".into()),
                )]
                .into(),
            });
        }
        if self.code.load(Ordering::SeqCst) == u8::MAX && verdict == "PASS" {
            self.calls.fetch_add(1, Ordering::SeqCst);
            return Ok(wefton_feature_ports::FilingOutcome::Refused {
                reason: "review_repair_scope".into(),
            });
        }
        self.record_review(task_id, actor, reviewer, verdict, summary, request)
            .map(wefton_feature_ports::FilingOutcome::Filed)
    }
    fn record_review(
        &self,
        task_id: &str,
        _: &str,
        _: &str,
        verdict: &str,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) {
            let c = ALL_ERROR_CODES[self.code.load(Ordering::SeqCst) as usize];
            return Err(WeftonError {
                code: c,
                message: format!("injected {c:?}"),
                details: Default::default(),
            });
        }
        Ok(JsonValue::Object(
            [
                ("taskId".into(), JsonValue::String(task_id.into())),
                ("verdict".into(), JsonValue::String(verdict.into())),
            ]
            .into(),
        ))
    }
    fn run_task_checks(
        &self,
        _: &str,
        _: Option<u64>,
        _: &std::path::Path,
        _: &[String],
        _: &std::path::Path,
    ) -> Result<JsonValue, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "checks"))
    }
}

/// A session with its data folder: the folder goes when the test is done.
struct KeptSession {
    session: Arc<dyn wefton_feature_ports::sessions::SessionService>,
    _data: wefton_testkit::ForceTempDir,
}

impl std::ops::Deref for KeptSession {
    type Target = dyn wefton_feature_ports::sessions::SessionService;

    fn deref(&self) -> &Self::Target {
        self.session.as_ref()
    }
}

fn reviewer_kept_setup(
    state: Arc<run_host_launch_support::State>,
    owner: Arc<owners::Owners>,
    faults: Arc<JoinFaults>,
    rev_fail: Arc<AtomicBool>,
    rev_code: Arc<AtomicU8>,
    rev_calls: Arc<AtomicUsize>,
    clock: Arc<FixedClock>,
) -> KeptSession {
    let data = wefton_testkit::ForceTempDir::new().unwrap();
    let (mut state_inputs, execution, _, _, _cleanup) = adapters::inputs(
        clock.clone(),
        Arc::new(Transport {
            reply: Mutex::new(String::new()),
            reply_queue: Mutex::default(),
            locks: Locks::default(),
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
            fail_before_accept: AtomicBool::new(false),
            scripted_failures: Mutex::default(),
            expired_login: AtomicBool::new(false),
            open_count: AtomicUsize::new(0),
        }),
    );
    let fs =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data.path()).unwrap());
    let fs_state: Arc<dyn StatePorts> = Arc::new(FilesystemOverride {
        inner: state.clone(),
        filesystem: fs.clone(),
    });
    let fault_state: Arc<dyn StatePorts> = Arc::new(JoinFaultState::wrap(
        fs_state,
        state.project_id.clone(),
        faults,
    ));
    state_inputs.state = fault_state.clone();
    state_inputs.filesystem = fs;
    state_inputs.data_dir = data.path().to_path_buf();
    let mut graph = service_graph(1).unwrap();
    let services = Arc::new(service_handles(&graph));
    let agents = Arc::new(Agents {
        inner: owners::Owners {
            runtime: "openai.codex".into(),
            limits: Arc::new(Mutex::new(JsonValue::Object(Default::default()))),
            state: state.clone(),
            report_sink: Mutex::new(None),
            queue_from_store: AtomicBool::new(false),
        },
        locks: Locks::default(),
        status: Mutex::new("IDLE".into()),
        role: Mutex::new("reviewer".into()),
        retire_on_lock: AtomicBool::new(false),
        lease: Mutex::new(None),
        changed_after_lock: Mutex::new(None),
        queue: Mutex::new(Vec::new()),
        fail_seat: AtomicBool::new(false),
    });
    let (msg_rec, _) = bound_message_recovery(
        RecoveryBinding::Production,
        Arc::new(Recovery::default()),
        fault_state,
        clock.clone(),
    );
    for s in [
        BoundService::MessageRecovery(msg_rec),
        BoundService::Agents(agents),
        BoundService::Projects(owner.clone()),
        BoundService::Messages(owner.clone()),
        BoundService::Plugins(owner.clone()),
        BoundService::Review(Arc::new(ReviewerFaultStub {
            code: rev_code,
            fail: rev_fail,
            calls: rev_calls,
        })),
        BoundService::Usage(Arc::new(run_host_launch_support::Usage)),
        BoundService::Lifecycle(Arc::new(run_host_launch_support::Lifecycle)),
        BoundService::LifecycleClocks(clock),
        BoundService::Effects(Arc::new(AllowAll)),
    ] {
        bind_service(&services, s).unwrap();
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
                | ServiceSlot::Review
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
    KeptSession {
        session,
        _data: data,
    }
}

fn seed_reviewer_state(state: &run_host_launch_support::State) {
    state
        .project
        .insert(
            "messages",
            &InsertRecord {
                id: "req1".into(),
                fields: [
                    ("project_id".into(), JsonValue::String("p1".into())),
                    ("message_id".into(), JsonValue::String("req1".into())),
                    ("to".into(), JsonValue::String("a1".into())),
                    ("type".into(), JsonValue::String("REVIEW_REQUEST".into())),
                    ("task_id".into(), JsonValue::String("t1".into())),
                    (
                        "body".into(),
                        JsonValue::Object(
                            [
                                ("kind".into(), JsonValue::String("review_request".into())),
                                ("taskId".into(), JsonValue::String("t1".into())),
                                (
                                    "reportRevision".into(),
                                    JsonValue::Number(JsonNumber::Unsigned(1)),
                                ),
                            ]
                            .into(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    state
        .project
        .update("tasks", "t1", None, &mut |t| {
            t.fields
                .insert("state".into(), JsonValue::String("REPORTED".into()));
            t.fields
                .insert("reviewerAgentId".into(), JsonValue::String("a1".into()));
            t.fields.insert(
                "reviewRequestMessageId".into(),
                JsonValue::String("req1".into()),
            );
            t.fields.insert(
                "reviewCopy".into(),
                JsonValue::Object(
                    [
                        ("reviewerAgentId".into(), JsonValue::String("a1".into())),
                        (
                            "reportRevision".into(),
                            JsonValue::Number(JsonNumber::Unsigned(1)),
                        ),
                    ]
                    .into(),
                ),
            );
            Ok(None)
        })
        .unwrap();
    state
        .project
        .insert(
            "turn-intents",
            &InsertRecord {
                id: "turn_rev".into(),
                fields: [
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("agentId".into(), JsonValue::String("a1".into())),
                    ("role".into(), JsonValue::String("reviewer".into())),
                    ("messageId".into(), JsonValue::String("req1".into())),
                    ("turnId".into(), JsonValue::String("turn_rev".into())),
                    ("early".into(), JsonValue::Bool(false)),
                    ("sessionId".into(), JsonValue::String("runtime-s1".into())),
                    (
                        "reply".into(),
                        JsonValue::String("VERDICT PASS: looks good".into()),
                    ),
                    ("unanswered".into(), JsonValue::String(String::new())),
                    ("canContinue".into(), JsonValue::Bool(true)),
                    ("stopped".into(), JsonValue::Bool(true)),
                    ("processes".into(), JsonValue::Array(Vec::new())),
                    ("held".into(), JsonValue::Array(Vec::new())),
                    ("handed".into(), JsonValue::Array(Vec::new())),
                    ("atMs".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
                ]
                .into(),
            },
        )
        .unwrap();
}

#[test]
fn named_report_refusal_replay_keeps_one_notice_per_recipient_after_reassignment() {
    let rig = kept_setup(FAULT_DISK);
    let state = &rig.rig.state;
    seed_reviewer_state(state);
    let store = &state.project;
    store
        .update("turn-intents", "turn_rev", None, &mut |row| {
            row.fields.insert(
                "reply".into(),
                JsonValue::String(format!("TASK_REPORT t1: COMPLETE tip={K_T1} done")),
            );
            Ok(None)
        })
        .unwrap();
    let intent = store.get("turn-intents", "turn_rev").unwrap().unwrap();
    for holder in ["worker1", "worker2"] {
        store
            .update("tasks", "t1", None, &mut |row| {
                row.fields
                    .insert("assignee".into(), JsonValue::String(holder.into()));
                // The reviewer seed leaves t1 REPORTED, which refuses the
                // replay's sends; the refused-report replay needs an open task.
                row.fields
                    .insert("state".into(), JsonValue::String("IN_PROGRESS".into()));
                Ok(None)
            })
            .unwrap();
        if holder == "worker2" {
            store
                .insert(
                    "turn-intents",
                    &InsertRecord {
                        id: intent.id.clone(),
                        fields: intent.fields.clone(),
                    },
                )
                .unwrap();
        }
        kept_sweep_at(&rig, 60_000);
        assert!(kept_intents(state).is_empty(), "{:?}", kept_intents(state));
        for recipient in ["a1", "lead"] {
            let notices = kept_inbox(state, recipient)
                .into_iter()
                .filter(|row| row.id != "req1")
                .collect::<Vec<_>>();
            assert_eq!(notices.len(), 1, "{notices:?}");
            assert!(
                matches!(notices[0].fields.get("body"), Some(JsonValue::Object(body))
                if body.get("kind") == Some(&JsonValue::String("report_not_registered".into()))
                && matches!(body.get("text"), Some(JsonValue::String(t)) if t.contains("worker1")))
            );
        }
    }
}

#[test]
fn refused_scope_pass_asks_the_bound_reviewer_once_on_replay() {
    let rig = kept_setup(FAULT_DISK);
    let state = &rig.rig.state;
    seed_reviewer_state(state);
    let store = &state.project;
    store
        .update("tasks", "t1", None, &mut |row| {
            row.fields.remove("reviews");
            row.fields
                .insert("assignee".into(), JsonValue::String("worker".into()));
            Ok(None)
        })
        .unwrap();
    store
        .update("messages", "req1", None, &mut |row| {
            row.fields
                .insert("from".into(), JsonValue::String("lead".into()));
            Ok(None)
        })
        .unwrap();
    let intent = store.get("turn-intents", "turn_rev").unwrap().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let session = reviewer_kept_setup(
        state.clone(),
        rig.rig.owner.clone(),
        rig.faults.clone(),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicU8::new(u8::MAX)),
        calls.clone(),
        rig.rig.clock.clone(),
    );
    rig.rig.clock.millis.store(60_000, Ordering::SeqCst);
    for replay in [false, true] {
        if replay {
            store
                .insert(
                    "turn-intents",
                    &InsertRecord {
                        id: intent.id.clone(),
                        fields: intent.fields.clone(),
                    },
                )
                .unwrap();
        }
        session.register_pending_reports("p1").unwrap();
        assert!(kept_intents(state).is_empty(), "{:?}", kept_intents(state));
        let questions = kept_inbox(state, "a1")
            .into_iter()
            .filter(|row| row.id != "req1")
            .collect::<Vec<_>>();
        assert_eq!(questions.len(), 1, "{questions:?}");
        let fields = &questions[0].fields;
        assert_eq!(
            fields.get("correlation_id"),
            Some(&JsonValue::String("req1".into()))
        );
        assert!(matches!(fields.get("body"), Some(JsonValue::Object(body))
            if body.get("kind") == Some(&JsonValue::String("verdict_correction".into()))
            && matches!(body.get("text"), Some(JsonValue::String(t)) if t.contains("Restore") && t.contains("FAIL"))));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn invalid_part_finding_asks_once_names_field_and_waits_for_changed_answer() {
    let rig = kept_setup(FAULT_DISK);
    let state = &rig.rig.state;
    seed_reviewer_state(state);
    let store = &state.project;
    store
        .update("tasks", "t1", None, &mut |row| {
            row.fields.remove("reviews");
            row.fields
                .insert("assignee".into(), JsonValue::String("worker".into()));
            row.fields.insert(
                "reviewPartsRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            let copy = row.fields["reviewCopy"].clone();
            let part = JsonValue::Object(
                [
                    ("area".into(), JsonValue::String("docs".into())),
                    ("reviewer".into(), JsonValue::String("a1".into())),
                    ("request".into(), JsonValue::String("req1".into())),
                    ("copy".into(), copy),
                ]
                .into(),
            );
            let mut other = match part.clone() {
                JsonValue::Object(p) => p,
                _ => unreachable!(),
            };
            other.insert("reviewer".into(), JsonValue::String("a2".into()));
            other.insert("request".into(), JsonValue::String("req2".into()));
            row.fields.insert(
                "reviewParts".into(),
                JsonValue::Object(
                    [("p1".into(), part), ("p2".into(), JsonValue::Object(other))].into(),
                ),
            );
            Ok(None)
        })
        .unwrap();
    store
        .update("messages", "req1", None, &mut |row| {
            row.fields
                .insert("from".into(), JsonValue::String("lead".into()));
            Ok(None)
        })
        .unwrap();
    let intent = store.get("turn-intents", "turn_rev").unwrap().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let code = Arc::new(AtomicU8::new(u8::MAX - 1));
    let session = reviewer_kept_setup(
        state.clone(),
        rig.rig.owner.clone(),
        rig.faults.clone(),
        Arc::new(AtomicBool::new(false)),
        code.clone(),
        calls.clone(),
        rig.rig.clock.clone(),
    );
    rig.rig.clock.millis.store(60_000, Ordering::SeqCst);
    for replay in [false, true, true] {
        if replay {
            store
                .insert(
                    "turn-intents",
                    &InsertRecord {
                        id: intent.id.clone(),
                        fields: intent.fields.clone(),
                    },
                )
                .unwrap();
        }
        session.register_pending_reports("p1").unwrap();
        assert!(kept_intents(state).is_empty());
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "unchanged invalid answer is not retried"
    );
    let questions = kept_inbox(state, "a1")
        .into_iter()
        .filter(|r| r.id != "req1")
        .collect::<Vec<_>>();
    assert_eq!(questions.len(), 1);
    assert!(
        matches!(questions[0].fields.get("body"), Some(JsonValue::Object(body))
        if matches!(body.get("text"), Some(JsonValue::String(t)) if t.contains("evidence_ref")))
    );
    let task = store.get("tasks", "t1").unwrap().unwrap();
    assert!(wefton_feature_ports::review_intake_failure::current(&task.fields).is_some());
    code.store(0, Ordering::SeqCst);
    let mut corrected = intent.fields.clone();
    for field in ["reply", "finalAnswer"] {
        if let Some(JsonValue::String(reply)) = corrected.get_mut(field) {
            reply.push_str(" corrected evidence");
        }
    }
    store
        .insert(
            "turn-intents",
            &InsertRecord {
                id: intent.id,
                fields: corrected,
            },
        )
        .unwrap();
    session.register_pending_reports("p1").unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2, "changed answer is tried");
}

/// Table test: every step of the way (refusal row, send, audit, verdict)
/// x every one of the 14 ErrorCode variants keeps the intent across tries 1..=5,
/// tells the leader once after 5, rests, and converges once when trouble clears.
#[test]
fn every_step_x_every_error_code_keeps_intent_tells_once_and_converges() {
    for (idx, code) in ALL_ERROR_CODES.iter().enumerate() {
        for step in ["row", "send", "audit"] {
            let rig = kept_setup(FAULT_DISK);
            rig.faults.code.store(idx as u8, Ordering::SeqCst);
            if step == "audit" {
                // Start the turn with the row fault so the turn-start context
                // audit completes; then fault the refusal audit on retries.
                rig.faults.fail_row.store(true, Ordering::SeqCst);
                kept_start_turn(&rig, K_T1);
                rig.faults.fail_row.store(false, Ordering::SeqCst);
                rig.faults.fail_audit.store(true, Ordering::SeqCst);
            } else {
                match step {
                    "row" => rig.faults.fail_row.store(true, Ordering::SeqCst),
                    "send" => rig.faults.fail_send.store(true, Ordering::SeqCst),
                    _ => unreachable!(),
                }
                kept_start_turn(&rig, K_T1);
            }
            for _ in 2..=5 {
                kept_retry(&rig);
            }
            assert_eq!(
                kept_intents(&rig.rig.state).len(),
                1,
                "step={step} code={code:?} keeps intent"
            );
            assert_eq!(
                kept_tries(&rig.rig.state),
                5,
                "step={step} code={code:?} counted 5"
            );
            assert_eq!(
                kept_inbox(&rig.rig.state, "lead").len(),
                1,
                "step={step} code={code:?} told once"
            );
            assert_eq!(
                kept_intents(&rig.rig.state)[0].fields.get("told"),
                if step == "audit" {
                    None
                } else {
                    Some(&JsonValue::Bool(true))
                },
                "step={step} code={code:?}: told only after notice + audit succeed"
            );
            rig.faults.fail_row.store(false, Ordering::SeqCst);
            rig.faults.fail_send.store(false, Ordering::SeqCst);
            rig.faults.fail_audit.store(false, Ordering::SeqCst);
            if step == "audit" {
                // While resting, owed notice + audit are retried before full sweep.
                kept_sweep_at(&rig, 60_001);
                assert_eq!(
                    kept_intents(&rig.rig.state)[0].fields.get("told"),
                    Some(&JsonValue::Bool(true))
                );
                assert_eq!(kept_inbox(&rig.rig.state, "lead").len(), 1);
            }
            kept_sweep_at(&rig, 60_000 + 3_600_000 + 1);
            assert!(
                kept_intents(&rig.rig.state).is_empty(),
                "step={step} code={code:?} converges"
            );
            assert_eq!(
                kept_refusals(&rig.rig.state),
                1,
                "step={step} code={code:?} recorded once"
            );
            assert_eq!(
                kept_audits(&rig.rig.state, K_T1),
                1,
                "step={step} code={code:?} audited once"
            );
        }
        // Reviewer verdict step
        let rig = kept_setup(FAULT_DISK);
        seed_reviewer_state(&rig.rig.state);
        let rev_fail = Arc::new(AtomicBool::new(true));
        let rev_code = Arc::new(AtomicU8::new(idx as u8));
        let rev_calls = Arc::new(AtomicUsize::new(0));
        let session = reviewer_kept_setup(
            rig.rig.state.clone(),
            rig.rig.owner.clone(),
            rig.faults.clone(),
            rev_fail.clone(),
            rev_code,
            rev_calls,
            rig.rig.clock.clone(),
        );
        for _ in 1..=3 {
            rig.rig.clock.millis.store(60_000, Ordering::SeqCst);
            session
                .register_pending_reports("p1")
                .expect("reviewer sweep");
        }
        assert_eq!(
            kept_intents(&rig.rig.state).len(),
            1,
            "step=verdict code={code:?} keeps intent"
        );
        assert_eq!(
            kept_tries(&rig.rig.state),
            3,
            "step=verdict code={code:?} counted 3"
        );
        assert_eq!(
            kept_inbox(&rig.rig.state, "lead").len(),
            1,
            "step=verdict code={code:?} told once"
        );
        rev_fail.store(false, Ordering::SeqCst);
        rig.rig
            .clock
            .millis
            .store(60_000 + 3_600_000 + 1, Ordering::SeqCst);
        let _ = session.register_pending_reports("p1");
        assert!(
            kept_intents(&rig.rig.state).is_empty(),
            "step=verdict code={code:?} converges"
        );
    }
}

/// Told means told for both worker and reviewer: if send or audit fails on
/// try 5, `told` stays unset and the next sweep retries the notice even while
/// the intent rests; deterministic message_id and outboxKey prevent duplicates.
#[test]
fn told_means_told_for_worker_and_reviewer() {
    use wefton_state_ports::audit::AuditPort;
    // Worker path
    let rig = kept_setup(FAULT_DISK);
    rig.faults.fail_row.store(true, Ordering::SeqCst);
    kept_start_turn(&rig, K_T1);
    for _ in 2..=4 {
        kept_retry(&rig);
    }
    rig.faults.fail_tell_send.store(true, Ordering::SeqCst);
    kept_retry(&rig);
    assert_eq!(kept_tries(&rig.rig.state), 5);
    assert!(
        !rig.rig
            .state
            .project
            .get("turn-intents", &kept_intents(&rig.rig.state)[0].id)
            .unwrap()
            .unwrap()
            .fields
            .contains_key("told")
    );
    assert!(kept_inbox(&rig.rig.state, "lead").is_empty());
    // While still resting: send succeeds, audit fails -> message stored, told still unset.
    rig.faults.fail_tell_send.store(false, Ordering::SeqCst);
    rig.faults.fail_audit.store(true, Ordering::SeqCst);
    kept_sweep_at(&rig, 60_001);
    assert_eq!(kept_inbox(&rig.rig.state, "lead").len(), 1);
    assert!(!kept_intents(&rig.rig.state)[0].fields.contains_key("told"));
    // Next sweep while still resting: audit succeeds, NO duplicate message, told = true.
    rig.faults.fail_audit.store(false, Ordering::SeqCst);
    kept_sweep_at(&rig, 60_002);
    assert_eq!(
        kept_inbox(&rig.rig.state, "lead").len(),
        1,
        "no duplicate worker notice"
    );
    assert_eq!(
        kept_intents(&rig.rig.state)[0].fields.get("told"),
        Some(&JsonValue::Bool(true))
    );
    let w_audits = rig
        .rig
        .state
        .audit
        .read_tail(100, &mut |_| {})
        .unwrap()
        .into_iter()
        .filter(|r| r.action == "worker.report_unregistered")
        .count();
    assert_eq!(w_audits, 1, "one keyed worker notice audit");

    // Reviewer path
    let rig = kept_setup(FAULT_DISK);
    seed_reviewer_state(&rig.rig.state);
    let rev_fail = Arc::new(AtomicBool::new(true));
    let rev_code = Arc::new(AtomicU8::new((ALL_ERROR_CODES.len() - 1) as u8));
    let rev_calls = Arc::new(AtomicUsize::new(0));
    let session = reviewer_kept_setup(
        rig.rig.state.clone(),
        rig.rig.owner.clone(),
        rig.faults.clone(),
        rev_fail,
        rev_code,
        rev_calls,
        rig.rig.clock.clone(),
    );
    for _ in 1..=2 {
        rig.rig.clock.millis.store(60_000, Ordering::SeqCst);
        session
            .register_pending_reports("p1")
            .expect("reviewer sweep 1..=2");
    }
    rig.faults.fail_tell_send.store(true, Ordering::SeqCst);
    rig.rig.clock.millis.store(60_000, Ordering::SeqCst);
    session
        .register_pending_reports("p1")
        .expect("reviewer sweep 3");
    assert_eq!(kept_tries(&rig.rig.state), 3);
    assert!(!kept_intents(&rig.rig.state)[0].fields.contains_key("told"));
    assert!(kept_inbox(&rig.rig.state, "lead").is_empty());
    rig.faults.fail_tell_send.store(false, Ordering::SeqCst);
    rig.faults.fail_audit.store(true, Ordering::SeqCst);
    rig.rig.clock.millis.store(60_001, Ordering::SeqCst);
    let _ = session.register_pending_reports("p1");
    assert_eq!(kept_inbox(&rig.rig.state, "lead").len(), 1);
    assert!(!kept_intents(&rig.rig.state)[0].fields.contains_key("told"));
    rig.faults.fail_audit.store(false, Ordering::SeqCst);
    rig.rig.clock.millis.store(60_002, Ordering::SeqCst);
    let _ = session.register_pending_reports("p1");
    assert_eq!(
        kept_inbox(&rig.rig.state, "lead").len(),
        1,
        "no duplicate reviewer notice"
    );
    assert_eq!(
        kept_intents(&rig.rig.state)[0].fields.get("told"),
        Some(&JsonValue::Bool(true))
    );
    let r_audits = rig
        .rig
        .state
        .audit
        .read_tail(100, &mut |_| {})
        .unwrap()
        .into_iter()
        .filter(|r| r.action == "review.verdict_unrecorded")
        .count();
    assert_eq!(r_audits, 1, "one keyed reviewer notice audit");
}

/// Restarting with a fresh SessionCoordinator (empty `intent_started`)
/// between any two writings converges once, and gives a resting intent
/// exactly one try at each start.
#[test]
fn restart_between_any_two_writings_converges_once() {
    let rig = kept_setup(FAULT_DISK);
    seed_reviewer_state(&rig.rig.state);
    let rev_fail = Arc::new(AtomicBool::new(true));
    let rev_code = Arc::new(AtomicU8::new((ALL_ERROR_CODES.len() - 1) as u8));
    let rev_calls = Arc::new(AtomicUsize::new(0));
    let new_proc = || {
        reviewer_kept_setup(
            rig.rig.state.clone(),
            rig.rig.owner.clone(),
            rig.faults.clone(),
            rev_fail.clone(),
            rev_code.clone(),
            rev_calls.clone(),
            rig.rig.clock.clone(),
        )
    };
    let s1 = new_proc();
    for _ in 1..=3 {
        rig.rig.clock.millis.store(60_000, Ordering::SeqCst);
        s1.register_pending_reports("p1").expect("s1 sweep");
    }
    assert_eq!(rev_calls.load(Ordering::SeqCst), 12); // 3 sweeps x (1 + 3 PAUSES_MS)
    assert_eq!(kept_inbox(&rig.rig.state, "lead").len(), 1);
    // Same process before rest expires: skipped.
    rig.rig.clock.millis.store(60_001, Ordering::SeqCst);
    let _ = s1.register_pending_reports("p1");
    assert_eq!(
        rev_calls.load(Ordering::SeqCst),
        12,
        "same process skips resting intent"
    );
    // Fresh process restart before rest expires: tried once, then rests again.
    let s2 = new_proc();
    rig.rig.clock.millis.store(60_002, Ordering::SeqCst);
    let _ = s2.register_pending_reports("p1");
    assert_eq!(
        rev_calls.load(Ordering::SeqCst),
        16,
        "fresh start gets one try while resting"
    );
    let _ = s2.register_pending_reports("p1");
    assert_eq!(
        rev_calls.load(Ordering::SeqCst),
        16,
        "rests again after the startup try"
    );
    // Another fresh process once fault clears: converges once and removes intent.
    rev_fail.store(false, Ordering::SeqCst);
    let s3 = new_proc();
    rig.rig.clock.millis.store(60_003, Ordering::SeqCst);
    let _ = s3.register_pending_reports("p1");
    assert_eq!(rev_calls.load(Ordering::SeqCst), 17);
    assert!(kept_intents(&rig.rig.state).is_empty());
    assert_eq!(
        kept_inbox(&rig.rig.state, "lead").len(),
        1,
        "still only one leader notice"
    );
}

/// A first run that fails before any refusal is recorded writes its
/// error onto the task, where the next run and `task show` see it: the
/// reason in the failure field, the sentence with the check command in
/// the message. The converged rerun replaces it with the refusal.
#[test]
fn first_run_error_is_noted_where_task_show_sees_it() {
    let rig = kept_setup(FAULT_DISK);
    rig.faults.fail_deep_tasks.store(true, Ordering::SeqCst);
    kept_start_turn(&rig, K_T1);
    rig.faults.fail_deep_tasks.store(false, Ordering::SeqCst);
    assert_eq!(
        kept_failure(&rig.rig.state),
        Some("disk_full".into()),
        "the first run's error is written onto the task"
    );
    let task = rig.rig.state.project.get("tasks", "t1").unwrap().unwrap();
    match task.fields.get("workerReportMessage") {
        Some(JsonValue::String(message)) => {
            assert!(
                message.contains("could not be registered (disk_full)"),
                "the note names the error: {message}"
            );
            assert!(
                message.contains("`wefton task show t1 --actor agent:a1`"),
                "the note names the check command with real ids: {message}"
            );
        }
        other => panic!("the note carries the sentence: {other:?}"),
    }
    assert_eq!(
        kept_intents(&rig.rig.state).len(),
        1,
        "the intent stays for the rerun"
    );
    // The converged rerun records the refusal over the note: the live
    // refusal reason is the truth, never the stale write error.
    kept_retry(&rig);
    kept_retry(&rig);
    assert_eq!(
        kept_failure(&rig.rig.state),
        Some("join_foreign_merge".into()),
        "the converged refusal replaces the note"
    );
    assert_eq!(kept_refusals(&rig.rig.state), 1);
    assert_eq!(kept_inbox(&rig.rig.state, "a1").len(), 1);
    assert_eq!(kept_audits(&rig.rig.state, K_T1), 1);
    assert!(
        kept_intents(&rig.rig.state).is_empty(),
        "the converged round drops its intent"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn machine_faults_in_report_guard_and_restack_keep_the_intent() {
    use wefton_execution_ports::process::{GitRunOutput, GitRunPort};
    use wefton_state_ports::filesystem::{
        AcquisitionRequest, EntryIdentity, FilesystemBoundary, FilesystemPort, PinnedEntry,
    };

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum FsFault {
        None,
        CheckedPath,
        CheckParents,
        CheckPin,
    }

    struct FaultPin {
        inner: Box<dyn PinnedEntry>,
        fault: FsFault,
    }
    impl PinnedEntry for FaultPin {
        fn identity(&self) -> Option<EntryIdentity> {
            self.inner.identity()
        }
        fn check(&self) -> Result<(), WeftonError> {
            if self.fault == FsFault::CheckPin {
                return Err(bare_io_error());
            }
            self.inner.check()
        }
        fn check_parents(&self) -> Result<(), WeftonError> {
            if self.fault == FsFault::CheckParents {
                return Err(bare_io_error());
            }
            self.inner.check_parents()
        }
        fn close(self: Box<Self>) -> Result<(), WeftonError> {
            self.inner.close()
        }
    }

    struct FaultFs {
        inner: Arc<dyn FilesystemPort>,
        fault: Arc<Mutex<FsFault>>,
        target_dir: std::path::PathBuf,
    }
    impl FilesystemPort for FaultFs {
        fn entry_stat(
            &self,
            p: &std::path::Path,
        ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
            self.inner.entry_stat(p)
        }
        fn real_path(&self, p: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
            self.inner.real_path(p)
        }
        fn allocate_disposable_copy(
            &self,
            source: &AcquisitionRequest,
            cwd: &std::path::Path,
            parent: &std::path::Path,
        ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
            self.inner.allocate_disposable_copy(source, cwd, parent)
        }
        fn readable_dir(&self, p: &std::path::Path) -> Result<bool, WeftonError> {
            self.inner.readable_dir(p)
        }
        fn probe_path(
            &self,
            p: &std::path::Path,
        ) -> Result<Option<(std::path::PathBuf, bool)>, WeftonError> {
            self.inner.probe_path(p)
        }
        fn bound_data_root(&self) -> Result<std::path::PathBuf, WeftonError> {
            self.inner.bound_data_root()
        }
        fn checked_path(
            &self,
            p: &std::path::Path,
            allow_missing: bool,
        ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
            let f = *self.fault.lock().unwrap();
            if p == self.target_dir && f == FsFault::CheckedPath {
                return Err(bare_io_error());
            }
            let inner = self.inner.checked_path(p, allow_missing)?;
            let apply = if p == self.target_dir {
                f
            } else {
                FsFault::None
            };
            Ok(Box::new(FaultPin {
                inner,
                fault: apply,
            }))
        }
        fn acquire(
            &self,
            req: &AcquisitionRequest,
        ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
            self.inner.acquire(req)
        }
    }

    #[derive(Clone)]
    enum GitFault {
        IoErr(&'static str),
        Exit(&'static str, i32),
        NonUtf8RevParse,
        SymbolicExit(i32),
        DirtyStatus,
        MergeBaseExit1,
        Normal,
    }

    struct ScriptedGit {
        mode: Arc<Mutex<GitFault>>,
        work_dir: std::path::PathBuf,
        tip: String,
    }
    impl GitRunPort for ScriptedGit {
        fn run_git(
            &self,
            _cwd: &std::path::Path,
            args: &[String],
            _env: &wefton_contracts::child_env::ChildEnvironment,
            _stdin: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<GitRunOutput, WeftonError> {
            let mode = self.mode.lock().unwrap().clone();
            let has = |needle: &str| args.iter().any(|a| a == needle);
            match &mode {
                GitFault::IoErr(cmd) if has(cmd) => return Err(bare_io_error()),
                GitFault::Exit(cmd, code) if has(cmd) => {
                    return Ok(GitRunOutput {
                        exit_code: *code,
                        stdout: Vec::new(),
                        stderr: Vec::new(),
                    });
                }
                GitFault::NonUtf8RevParse if has("rev-parse") => {
                    return Ok(GitRunOutput {
                        exit_code: 0,
                        stdout: vec![0xff, 0xfe, b'\n'],
                        stderr: Vec::new(),
                    });
                }
                GitFault::SymbolicExit(code) if has("symbolic-ref") => {
                    return Ok(GitRunOutput {
                        exit_code: *code,
                        stdout: Vec::new(),
                        stderr: Vec::new(),
                    });
                }
                GitFault::DirtyStatus if has("status") => {
                    return Ok(GitRunOutput {
                        exit_code: 0,
                        stdout: b" M dirty.rs\0".to_vec(),
                        stderr: Vec::new(),
                    });
                }
                GitFault::MergeBaseExit1 if has("merge-base") => {
                    return Ok(GitRunOutput {
                        exit_code: 1,
                        stdout: Vec::new(),
                        stderr: Vec::new(),
                    });
                }
                _ => {}
            }
            let stdout = if has("rev-parse") && has("--verify") && has("--quiet") {
                let oid = args
                    .iter()
                    .find_map(|a| a.strip_suffix("^{commit}"))
                    .map(|target| {
                        if target.starts_with("refs/") {
                            K_TARGET
                        } else {
                            target
                        }
                    })
                    .unwrap_or(&self.tip);
                format!("{oid}\n").into_bytes()
            } else if has("rev-parse") {
                format!(
                    "{}\n{}\n{}\n",
                    self.work_dir.display(),
                    self.work_dir.join(".git").display(),
                    self.tip
                )
                .into_bytes()
            } else if has("symbolic-ref") {
                if args.iter().any(|a| a.starts_with("refs/")) {
                    return Ok(GitRunOutput {
                        exit_code: 1,
                        stdout: Vec::new(),
                        stderr: Vec::new(),
                    });
                }
                b"refs/heads/wefton/p1/fixture-name\n".to_vec()
            } else if has("status") {
                Vec::new()
            } else if has("rev-list") && has("--parents") {
                format!("{} {} {}\n", self.tip, K_REVIEWED, K_TARGET).into_bytes()
            } else {
                Vec::new()
            };
            Ok(GitRunOutput {
                exit_code: 0,
                stdout,
                stderr: Vec::new(),
            })
        }
    }

    struct AgentProjectFaultStore {
        inner: Arc<dyn StatePorts>,
        project: Option<String>,
        fail_agents: Arc<AtomicBool>,
        fail_projects: Arc<AtomicBool>,
    }
    impl AgentProjectFaultStore {
        fn target(&self) -> Result<&dyn StorePort, WeftonError> {
            match &self.project {
                Some(project) => self.inner.project_store(project),
                None => Ok(self.inner.store()),
            }
        }
    }
    #[rustfmt::skip]
    impl StorePort for AgentProjectFaultStore {
        fn run_project_command(&self, p: &str, r: bool, d: Option<&[&str]>, op: &mut dyn FnMut() -> Result<(), WeftonError>) -> Result<(), WeftonError> { self.target()?.run_project_command(p, r, d, op) }
        fn in_project_command(&self) -> bool { self.target().is_ok_and(|s| s.in_project_command()) }
        fn get(&self, c: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            if c == "agents" && self.fail_agents.load(Ordering::SeqCst) {
                return Err(bare_io_error());
            }
            if c == "projects" && self.fail_projects.load(Ordering::SeqCst) {
                return Err(bare_io_error());
            }
            self.target()?.get(c, id)
        }
        fn list(&self, c: &str, p: &dyn Fn(&StoredRecord) -> bool) -> Result<Vec<StoredRecord>, WeftonError> { self.target()?.list(c, p) }
        fn insert(&self, c: &str, r: &InsertRecord) -> Result<DurableCommit<StoredRecord>, WeftonError> { self.target()?.insert(c, r) }
        fn update(&self, c: &str, id: &str, v: Option<u64>, f: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>) -> Result<DurableCommit<StoredRecord>, WeftonError> { self.target()?.update(c, id, v, f) }
        fn update_many(&self, c: &str, p: &[VersionedPatch]) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> { self.target()?.update_many(c, p) }
        fn delete(&self, c: &str, id: &str, v: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> { self.target()?.delete(c, id, v) }
        fn prune(&self, c: &str, p: &dyn Fn(&StoredRecord) -> bool, l: bool) -> Result<Vec<String>, WeftonError> { self.target()?.prune(c, p, l) }
        fn archive_and_prune(&self, c: &str, a: &str, p: &dyn Fn(&StoredRecord) -> bool, f: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>) -> Result<DurableCommit<Vec<String>>, WeftonError> { self.target()?.archive_and_prune(c, a, p, f) }
        fn commit_batch(&self, ch: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> { self.target()?.commit_batch(ch) }
        fn commit_audited(&self, ch: &[AuditedChange], au: &[AuditObligation]) -> Result<DurableCommit<()>, WeftonError> { self.target()?.commit_audited(ch, au) }
        fn commit_audited_at_head(&self, ch: &[AuditedChange], au: &[AuditObligation]) -> Result<DurableCommit<()>, WeftonError> { self.target()?.commit_audited_at_head(ch, au) }
        fn acquire_file_lock(&self, p: &std::path::Path, o: &LockOptions) -> Result<Box<dyn AdvisoryLock>, WeftonError> { self.target()?.acquire_file_lock(p, o) }
    }
    struct AgentProjectFaultState {
        inner: Arc<dyn StatePorts>,
        fs: Arc<dyn FilesystemPort>,
        global_store: AgentProjectFaultStore,
        project_store: AgentProjectFaultStore,
    }
    impl StatePorts for AgentProjectFaultState {
        fn store(&self) -> &dyn StorePort {
            &self.global_store
        }
        fn project_store(&self, _id: &str) -> Result<&dyn StorePort, WeftonError> {
            Ok(&self.project_store)
        }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            self.inner.audit()
        }
        fn filesystem(&self) -> &dyn FilesystemPort {
            self.fs.as_ref()
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            self.inner.credentials()
        }
    }

    let make_case = |restack_kind: &str, with_git: bool, create_work: bool, tip: &str| {
        let data = wefton_testkit::ForceTempDir::new().unwrap();
        let root = data.path().canonicalize().unwrap();
        let work = root.join("work");
        let repo = root.join("repo");
        if create_work {
            std::fs::create_dir_all(&work).unwrap();
        }
        std::fs::create_dir_all(&repo).unwrap();
        let real_fs: Arc<dyn FilesystemPort> =
            Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data.path()).unwrap());
        let fs_fault = Arc::new(Mutex::new(FsFault::None));
        let fs: Arc<dyn FilesystemPort> = Arc::new(FaultFs {
            inner: real_fs,
            fault: fs_fault.clone(),
            target_dir: work.clone(),
        });
        let git_mode = Arc::new(Mutex::new(GitFault::Normal));
        let rig = build_rig_full_stall_zero(
            false,
            Some((fs.clone(), data.path().to_path_buf())),
            RecoveryBinding::Production,
            false,
            None,
            false,
            None,
        );
        let fail_agents = Arc::new(AtomicBool::new(false));
        let fail_projects = Arc::new(AtomicBool::new(false));
        let wrapped_state: Arc<dyn StatePorts> = Arc::new(AgentProjectFaultState {
            inner: rig.state.clone(),
            fs: fs.clone(),
            global_store: AgentProjectFaultStore {
                inner: rig.state.clone(),
                project: None,
                fail_agents: fail_agents.clone(),
                fail_projects: fail_projects.clone(),
            },
            project_store: AgentProjectFaultStore {
                inner: rig.state.clone(),
                project: Some(rig.state.project_id.clone()),
                fail_agents: fail_agents.clone(),
                fail_projects: fail_projects.clone(),
            },
        });
        let mut tasks = wefton_messages::task_lifecycle::task_lifecycle(
            wrapped_state.clone(),
            rig.agents.clone(),
            Arc::new(KeptReviewStub),
            Arc::new(FixedClock::default()),
        )
        .with_report_root(wrapped_state.clone());
        if with_git {
            tasks = tasks.with_git(Arc::new(ScriptedGit {
                mode: git_mode.clone(),
                work_dir: work.clone(),
                tip: tip.to_string(),
            }));
        }
        let sender = wefton_messages::msg_send::message_sender(
            wrapped_state.clone(),
            rig.agents.clone(),
            tasks.clone(),
            Arc::new(FixedClock::default()),
        );
        let query = wefton_messages::msg_query::message_query(
            wrapped_state.clone(),
            rig.agents.clone(),
            Arc::new(KeptTokensStub),
        );
        let waiter = wefton_messages::wait_events::event_waiter(
            wrapped_state.clone(),
            rig.agents.clone(),
            wefton_messages::msg_query::message_query(
                wrapped_state.clone(),
                rig.agents.clone(),
                Arc::new(KeptTokensStub),
            ),
            Arc::new(FixedClock::default()),
        );
        let journal = wefton_messages::tasks_messages::recovery_journal::recovery_journal(
            wrapped_state.clone(),
        );
        let failures = wefton_messages::msg_failures::message_failures_store(
            wrapped_state.clone(),
            Arc::new(FixedClock::default()),
        );
        let settlement = wefton_messages::tasks_messages::recovery_settlement::recovery_settlement(
            wrapped_state.clone(),
            journal,
            failures,
        );
        let svc: Arc<dyn me::MessageService> =
            Arc::new(wefton_messages::message_service::message_service_facade(
                sender,
                query,
                tasks,
                waiter,
                settlement,
                rig.agents.clone(),
            ));
        *rig.owner.report_sink.lock().unwrap() = Some(svc);
        rig.state
            .global
            .insert(
                "projects",
                &InsertRecord {
                    id: "p1".into(),
                    fields: [
                        ("name".into(), JsonValue::String("p1".into())),
                        (
                            "repo".into(),
                            JsonValue::String(repo.to_string_lossy().into_owned()),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
        rig.state
            .project
            .insert(
                "agents",
                &InsertRecord {
                    id: "a1".into(),
                    fields: [
                        ("projectId".into(), JsonValue::String("p1".into())),
                        ("role".into(), JsonValue::String("worker".into())),
                        ("name".into(), JsonValue::String("fixture-name".into())),
                        ("status".into(), JsonValue::String("IDLE".into())),
                        (
                            "worktree".into(),
                            JsonValue::String(work.to_string_lossy().into_owned()),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
        rig.state
            .project
            .insert(
                "leases",
                &InsertRecord {
                    id: "p1".into(),
                    fields: [("leaderId".into(), JsonValue::String("lead".into()))].into(),
                },
            )
            .unwrap();
        *rig.agents.role.lock().unwrap() = "worker".into();
        seed_assignment_message(&rig.state, "t1");
        rig.state
            .project
            .insert(
                "tasks",
                &InsertRecord {
                    id: "t1".into(),
                    fields: [
                        ("projectId".into(), JsonValue::String("p1".into())),
                        ("assignee".into(), JsonValue::String("a1".into())),
                        ("state".into(), JsonValue::String("ASSIGNED".into())),
                        ("creator".into(), JsonValue::String("leader".into())),
                        ("description".into(), JsonValue::String("brief".into())),
                        (
                            "reportRevision".into(),
                            JsonValue::Number(JsonNumber::Unsigned(1)),
                        ),
                        ("assignedBase".into(), JsonValue::String(K_OLD.into())),
                        ("tip".into(), JsonValue::String(K_REVIEWED.into())),
                        (
                            "restack".into(),
                            JsonValue::Object(
                                [
                                    ("kind".into(), JsonValue::String(restack_kind.into())),
                                    ("state".into(), JsonValue::String("pending".into())),
                                    ("oldBase".into(), JsonValue::String(K_OLD.into())),
                                    ("reviewed".into(), JsonValue::String(K_REVIEWED.into())),
                                    ("target".into(), JsonValue::String(K_TARGET.into())),
                                    ("assignee".into(), JsonValue::String("a1".into())),
                                ]
                                .into(),
                            ),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
        (rig, fs_fault, git_mode, fail_agents, fail_projects, data)
    };

    // 1. report_guard/linux.rs machine faults keep the intent.
    for (label, with_git, create_work, fs_f, git_f) in [
        (
            "enoent_canonicalize",
            true,
            false,
            FsFault::None,
            GitFault::Normal,
        ),
        (
            "checked_path_err",
            true,
            true,
            FsFault::CheckedPath,
            GitFault::Normal,
        ),
        (
            "check_parents_err",
            true,
            true,
            FsFault::CheckParents,
            GitFault::Normal,
        ),
        (
            "check_pin_err",
            true,
            true,
            FsFault::CheckPin,
            GitFault::Normal,
        ),
        (
            "no_git_runner",
            false,
            true,
            FsFault::None,
            GitFault::Normal,
        ),
        (
            "rev_parse_io_err",
            true,
            true,
            FsFault::None,
            GitFault::IoErr("rev-parse"),
        ),
        (
            "rev_parse_exit_128",
            true,
            true,
            FsFault::None,
            GitFault::Exit("rev-parse", 128),
        ),
        (
            "rev_parse_non_utf8",
            true,
            true,
            FsFault::None,
            GitFault::NonUtf8RevParse,
        ),
        (
            "symbolic_ref_io_err",
            true,
            true,
            FsFault::None,
            GitFault::IoErr("symbolic-ref"),
        ),
        (
            "symbolic_ref_exit_128",
            true,
            true,
            FsFault::None,
            GitFault::Exit("symbolic-ref", 128),
        ),
        (
            "symbolic_ref_exit_2",
            true,
            true,
            FsFault::None,
            GitFault::Exit("symbolic-ref", 2),
        ),
        (
            "symbolic_ref_exit_neg1",
            true,
            true,
            FsFault::None,
            GitFault::Exit("symbolic-ref", -1),
        ),
        (
            "status_io_err",
            true,
            true,
            FsFault::None,
            GitFault::IoErr("status"),
        ),
        (
            "status_exit_128",
            true,
            true,
            FsFault::None,
            GitFault::Exit("status", 128),
        ),
    ] {
        let (rig, fs_fault, git_mode, _, _, _data) = make_case("join", with_git, create_work, K_T1);
        *fs_fault.lock().unwrap() = fs_f;
        *git_mode.lock().unwrap() = git_f;
        *rig.transport.reply.lock().unwrap() = format!("TASK_REPORT t1: COMPLETE done tip={K_T1}");
        let mut req = step_request("human:test");
        req.write = false;
        rig.session.run_host(&req).unwrap();
        assert_eq!(
            kept_intents(&rig.state).len(),
            1,
            "guard machine fault {label} must keep intent"
        );
    }

    // Positive controls for report_guard/linux.rs: detached (exit 1) and dirty (exit 0).
    for (label, git_f) in [
        ("symbolic_ref_exit_1_detached", GitFault::SymbolicExit(1)),
        ("status_dirty", GitFault::DirtyStatus),
    ] {
        let (rig, _, git_mode, _, _, _data) = make_case("join", true, true, K_T1);
        *git_mode.lock().unwrap() = git_f;
        *rig.transport.reply.lock().unwrap() = format!("TASK_REPORT t1: COMPLETE done tip={K_T1}");
        let mut req = step_request("human:test");
        req.write = false;
        rig.session.run_host(&req).unwrap();
        assert!(
            kept_intents(&rig.state).is_empty(),
            "guard verified refusal {label} must settle and remove intent"
        );
    }

    // 2. restack.rs machine faults (join and rebase) keep the intent.
    for (label, kind, git_f, fail_ag, fail_pr) in [
        (
            "join_rev_list_io",
            "join",
            GitFault::IoErr("rev-list"),
            false,
            false,
        ),
        (
            "join_rev_list_128",
            "join",
            GitFault::Exit("rev-list", 128),
            false,
            false,
        ),
        (
            "join_merge_base_io",
            "join",
            GitFault::IoErr("merge-base"),
            false,
            false,
        ),
        (
            "join_merge_base_128",
            "join",
            GitFault::Exit("merge-base", 128),
            false,
            false,
        ),
        (
            "join_merge_base_2",
            "join",
            GitFault::Exit("merge-base", 2),
            false,
            false,
        ),
        (
            "join_merge_base_neg1",
            "join",
            GitFault::Exit("merge-base", -1),
            false,
            false,
        ),
        (
            "rebase_merge_base_io",
            "rebase",
            GitFault::IoErr("merge-base"),
            false,
            false,
        ),
        (
            "rebase_merge_base_128",
            "rebase",
            GitFault::Exit("merge-base", 128),
            false,
            false,
        ),
        (
            "rebase_rev_list_128",
            "rebase",
            GitFault::Exit("rev-list", 128),
            false,
            false,
        ),
        (
            "join_agent_store_err",
            "join",
            GitFault::Normal,
            true,
            false,
        ),
        (
            "join_project_store_err",
            "join",
            GitFault::Normal,
            false,
            true,
        ),
    ] {
        let (rig, _, git_mode, fa, fp, _data) = make_case(kind, true, true, K_T1);
        *git_mode.lock().unwrap() = git_f;
        fa.store(fail_ag, Ordering::SeqCst);
        fp.store(fail_pr, Ordering::SeqCst);
        *rig.transport.reply.lock().unwrap() = format!("TASK_REPORT t1: COMPLETE done tip={K_T1}");
        let mut req = step_request("human:test");
        req.write = false;
        rig.session.run_host(&req).unwrap();
        assert_eq!(
            kept_intents(&rig.state).len(),
            1,
            "restack machine fault {label} must keep intent"
        );
    }

    // Positive control for restack.rs: merge-base --is-ancestor exit 1 is a verified refusal.
    for kind in ["join", "rebase"] {
        let (rig, _, git_mode, _, _, _data) = make_case(kind, true, true, K_T1);
        *git_mode.lock().unwrap() = GitFault::MergeBaseExit1;
        *rig.transport.reply.lock().unwrap() = format!("TASK_REPORT t1: COMPLETE done tip={K_T1}");
        let mut req = step_request("human:test");
        req.write = false;
        rig.session.run_host(&req).unwrap();
        assert!(
            kept_intents(&rig.state).is_empty(),
            "restack {kind} exit 1 (not ancestor) must refuse and remove intent"
        );
    }
}

#[test]
fn machine_faults_in_review_live_worker_tip_keep_the_intent() {
    use wefton_state_ports::filesystem::{
        AcquisitionRequest, FilesystemBoundary, FilesystemPort, PinnedEntry,
    };

    #[derive(Clone, Copy)]
    enum ReadableFault {
        Err,
        False,
        Ok,
    }
    struct ProbeFs {
        inner: Arc<dyn FilesystemPort>,
        readable: Arc<Mutex<ReadableFault>>,
    }
    impl FilesystemPort for ProbeFs {
        fn entry_stat(
            &self,
            p: &std::path::Path,
        ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
            self.inner.entry_stat(p)
        }
        fn real_path(&self, p: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
            self.inner.real_path(p)
        }
        fn allocate_disposable_copy(
            &self,
            source: &AcquisitionRequest,
            cwd: &std::path::Path,
            parent: &std::path::Path,
        ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
            self.inner.allocate_disposable_copy(source, cwd, parent)
        }
        fn readable_dir(&self, _p: &std::path::Path) -> Result<bool, WeftonError> {
            match *self.readable.lock().unwrap() {
                ReadableFault::Err => Err(bare_io_error()),
                ReadableFault::False => Ok(false),
                ReadableFault::Ok => Ok(true),
            }
        }
        fn probe_path(
            &self,
            p: &std::path::Path,
        ) -> Result<Option<(std::path::PathBuf, bool)>, WeftonError> {
            self.inner.probe_path(p)
        }
        fn bound_data_root(&self) -> Result<std::path::PathBuf, WeftonError> {
            self.inner.bound_data_root()
        }
        fn checked_path(
            &self,
            p: &std::path::Path,
            allow_missing: bool,
        ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
            self.inner.checked_path(p, allow_missing)
        }
        fn acquire(
            &self,
            req: &AcquisitionRequest,
        ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
            self.inner.acquire(req)
        }
    }

    struct ProbeGit {
        result: Arc<Mutex<Result<String, WeftonError>>>,
    }
    impl wefton_execution_ports::process::GitRunPort for ProbeGit {
        fn head_commit(
            &self,
            _: &std::path::Path,
            _: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<String, WeftonError> {
            self.result.lock().unwrap().clone()
        }
        fn run_git(
            &self,
            _: &std::path::Path,
            _: &[String],
            _: &wefton_contracts::child_env::ChildEnvironment,
            _: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
            Err(failure(ErrorCode::Unsupported, "unused"))
        }
    }

    struct FsSwapState {
        inner: Arc<dyn StatePorts>,
        fs: Arc<dyn FilesystemPort>,
    }
    impl StatePorts for FsSwapState {
        fn store(&self) -> &dyn StorePort {
            self.inner.store()
        }
        fn project_store(&self, id: &str) -> Result<&dyn StorePort, WeftonError> {
            self.inner.project_store(id)
        }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            self.inner.audit()
        }
        fn filesystem(&self) -> &dyn FilesystemPort {
            self.fs.as_ref()
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            self.inner.credentials()
        }
    }

    let copy_binding_id = |project: &str, name: &str| -> String {
        let mut bytes = Vec::new();
        for value in [project, name] {
            bytes.extend_from_slice(&(value.len() as u64).to_be_bytes());
            bytes.extend_from_slice(value.as_bytes());
        }
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
        out
    };

    let tip = K_T1;
    let moved_tip = "9".repeat(40);
    for (label, rf, hg, expect_kept, expect_superseded) in [
        (
            "readable_dir_err",
            ReadableFault::Err,
            Ok(tip.to_string()),
            true,
            false,
        ),
        (
            "readable_dir_false",
            ReadableFault::False,
            Ok(tip.to_string()),
            true,
            false,
        ),
        (
            "head_commit_err",
            ReadableFault::Ok,
            Err(bare_io_error()),
            true,
            false,
        ),
        (
            "moved_tip_refuses",
            ReadableFault::Ok,
            Ok(moved_tip.clone()),
            false,
            true,
        ),
    ] {
        let data = wefton_testkit::ForceTempDir::new().unwrap();
        let root = data.path().canonicalize().unwrap();
        let worker_dir = root.join("worker");
        let copy_dir = root.join("copy");
        std::fs::create_dir_all(&worker_dir).unwrap();
        std::fs::create_dir_all(&copy_dir).unwrap();
        let real_fs: Arc<dyn FilesystemPort> =
            Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data.path()).unwrap());
        let readable = Arc::new(Mutex::new(rf));
        let fs: Arc<dyn FilesystemPort> = Arc::new(ProbeFs {
            inner: real_fs,
            readable: readable.clone(),
        });
        let head_res = Arc::new(Mutex::new(hg));
        let git: Arc<dyn wefton_execution_ports::process::GitRunPort> =
            Arc::new(ProbeGit { result: head_res });
        let rig = build_rig_full_stall_zero(
            false,
            Some((fs.clone(), data.path().to_path_buf())),
            RecoveryBinding::Production,
            false,
            None,
            false,
            None,
        );
        let state: Arc<dyn StatePorts> = Arc::new(FsSwapState {
            inner: rig.state.clone(),
            fs: fs.clone(),
        });
        // Build real review coordinator with our ProbeFs/ProbeGit.
        let copy_record = JsonValue::Object(
            [
                (
                    "dir".into(),
                    JsonValue::String(copy_dir.to_string_lossy().into_owned()),
                ),
                (
                    "rootDir".into(),
                    JsonValue::String(copy_dir.to_string_lossy().into_owned()),
                ),
                ("reviewerAgentId".into(), JsonValue::String("a1".into())),
                (
                    "reportRevision".into(),
                    JsonValue::Number(JsonNumber::Unsigned(1)),
                ),
                ("requestMessageId".into(), JsonValue::String("req1".into())),
                ("reviewedOid".into(), JsonValue::String(tip.into())),
            ]
            .into(),
        );
        let part_entry = JsonValue::Object(
            [
                ("reviewer".into(), JsonValue::String("a1".into())),
                ("request".into(), JsonValue::String("req1".into())),
                ("area".into(), JsonValue::String("lib".into())),
                (
                    "files".into(),
                    JsonValue::Array(vec![JsonValue::String("a.rs".into())]),
                ),
                ("runId".into(), JsonValue::String("run_p1".into())),
                ("overall".into(), JsonValue::Bool(true)),
                ("copy".into(), copy_record),
            ]
            .into(),
        );
        let part_entry_2 = JsonValue::Object(
            [
                ("reviewer".into(), JsonValue::String("a2".into())),
                ("request".into(), JsonValue::String("req2".into())),
                ("area".into(), JsonValue::String("other".into())),
                (
                    "files".into(),
                    JsonValue::Array(vec![JsonValue::String("b.rs".into())]),
                ),
                ("runId".into(), JsonValue::String("run_p1".into())),
                ("overall".into(), JsonValue::Bool(false)),
            ]
            .into(),
        );
        let req_body = JsonValue::Object(
            [
                ("kind".into(), JsonValue::String("review_request".into())),
                ("taskId".into(), JsonValue::String("t1".into())),
                (
                    "reportRevision".into(),
                    JsonValue::Number(JsonNumber::Unsigned(1)),
                ),
                ("reviewPart".into(), JsonValue::String("p1".into())),
                ("reviewOid".into(), JsonValue::String(tip.into())),
                ("reviewArea".into(), JsonValue::String("lib".into())),
                (
                    "reviewFiles".into(),
                    JsonValue::Array(vec![JsonValue::String("a.rs".into())]),
                ),
                ("reviewRunId".into(), JsonValue::String("run_p1".into())),
                ("reviewOverall".into(), JsonValue::Bool(true)),
            ]
            .into(),
        );
        rig.state
            .global
            .insert(
                "projects",
                &InsertRecord {
                    id: "p1".into(),
                    fields: [("name".into(), JsonValue::String("p1".into()))].into(),
                },
            )
            .unwrap();
        rig.state
            .project
            .insert(
                "agents",
                &InsertRecord {
                    id: "w1".into(),
                    fields: [
                        ("projectId".into(), JsonValue::String("p1".into())),
                        ("role".into(), JsonValue::String("worker".into())),
                        ("name".into(), JsonValue::String("w1".into())),
                        ("status".into(), JsonValue::String("IDLE".into())),
                        (
                            "runtimePluginId".into(),
                            JsonValue::String("openai.codex".into()),
                        ),
                        (
                            "modelSelection".into(),
                            JsonValue::Object(
                                [
                                    ("model".into(), JsonValue::String("m".into())),
                                    ("effort".into(), JsonValue::String("high".into())),
                                ]
                                .into(),
                            ),
                        ),
                        (
                            "worktree".into(),
                            JsonValue::String(worker_dir.to_string_lossy().into_owned()),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
        rig.state
            .project
            .insert(
                "agents",
                &InsertRecord {
                    id: "a1".into(),
                    fields: [
                        ("projectId".into(), JsonValue::String("p1".into())),
                        ("role".into(), JsonValue::String("reviewer".into())),
                        ("name".into(), JsonValue::String("a1".into())),
                        ("status".into(), JsonValue::String("IDLE".into())),
                        (
                            "runtimePluginId".into(),
                            JsonValue::String("openai.codex".into()),
                        ),
                        (
                            "modelSelection".into(),
                            JsonValue::Object(
                                [
                                    ("model".into(), JsonValue::String("m".into())),
                                    ("effort".into(), JsonValue::String("high".into())),
                                ]
                                .into(),
                            ),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
        rig.state
            .project
            .insert(
                "messages",
                &InsertRecord {
                    id: "req1".into(),
                    fields: [
                        ("project_id".into(), JsonValue::String("p1".into())),
                        ("message_id".into(), JsonValue::String("req1".into())),
                        ("from".into(), JsonValue::String("lead".into())),
                        ("to".into(), JsonValue::String("a1".into())),
                        ("type".into(), JsonValue::String("REVIEW_REQUEST".into())),
                        ("task_id".into(), JsonValue::String("t1".into())),
                        ("body".into(), req_body),
                    ]
                    .into(),
                },
            )
            .unwrap();
        rig.state
            .project
            .insert(
                "tasks",
                &InsertRecord {
                    id: "t1".into(),
                    fields: [
                        ("projectId".into(), JsonValue::String("p1".into())),
                        ("assignee".into(), JsonValue::String("w1".into())),
                        ("state".into(), JsonValue::String("REPORTED".into())),
                        (
                            "reportRevision".into(),
                            JsonValue::Number(JsonNumber::Unsigned(1)),
                        ),
                        ("tip".into(), JsonValue::String(tip.into())),
                        ("reviewPartsOid".into(), JsonValue::String(tip.into())),
                        (
                            "reviewPartsRevision".into(),
                            JsonValue::Number(JsonNumber::Unsigned(1)),
                        ),
                        (
                            "reviewPartsFiles".into(),
                            JsonValue::Array(vec![
                                JsonValue::String("a.rs".into()),
                                JsonValue::String("b.rs".into()),
                            ]),
                        ),
                        (
                            "reviewParts".into(),
                            JsonValue::Object(
                                [("p1".into(), part_entry), ("p2".into(), part_entry_2)].into(),
                            ),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
        rig.state
            .project
            .insert(
                "review_copy_bindings",
                &InsertRecord {
                    id: copy_binding_id("p1", "copy"),
                    fields: [
                        ("state".into(), JsonValue::String("active".into())),
                        ("project_id".into(), JsonValue::String("p1".into())),
                        ("task_id".into(), JsonValue::String("t1".into())),
                        ("copy_id".into(), JsonValue::String("copy".into())),
                        (
                            "copy_dir".into(),
                            JsonValue::String(copy_dir.to_string_lossy().into_owned()),
                        ),
                        (
                            "root_dir".into(),
                            JsonValue::String(copy_dir.to_string_lossy().into_owned()),
                        ),
                        ("reviewer_agent_id".into(), JsonValue::String("a1".into())),
                        ("request_id".into(), JsonValue::String("req1".into())),
                        (
                            "report_revision".into(),
                            JsonValue::Number(JsonNumber::Unsigned(1)),
                        ),
                        ("reviewed_oid".into(), JsonValue::String(tip.into())),
                    ]
                    .into(),
                },
            )
            .unwrap();
        rig.state
            .project
            .insert(
                "turn-intents",
                &InsertRecord {
                    id: "turn_part".into(),
                    fields: [
                        ("projectId".into(), JsonValue::String("p1".into())),
                        ("agentId".into(), JsonValue::String("a1".into())),
                        ("role".into(), JsonValue::String("reviewer".into())),
                        ("messageId".into(), JsonValue::String("req1".into())),
                        ("turnId".into(), JsonValue::String("turn_part".into())),
                        ("early".into(), JsonValue::Bool(false)),
                        ("sessionId".into(), JsonValue::String("runtime-s1".into())),
                        (
                            "reply".into(),
                            JsonValue::String("VERDICT PASS: looks good".into()),
                        ),
                        ("unanswered".into(), JsonValue::String(String::new())),
                        ("canContinue".into(), JsonValue::Bool(true)),
                        ("stopped".into(), JsonValue::Bool(true)),
                        ("processes".into(), JsonValue::Array(Vec::new())),
                        ("held".into(), JsonValue::Array(Vec::new())),
                        ("handed".into(), JsonValue::Array(Vec::new())),
                        ("atMs".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
                    ]
                    .into(),
                },
            )
            .unwrap();
        // Verify directly through the real ReviewRecorder path.
        let models = graph_support::bindings(&graph_support::owner())
            .into_iter()
            .find_map(|(_, bound)| match bound {
                BoundService::Models(m) => Some(m),
                _ => None,
            })
            .expect("models stub");
        let copies = Arc::new(
            wefton_review::review_copy::review_copies(
                state.clone(),
                "p1".into(),
                rig.clock.clone(),
            )
            .with_git(git),
        );
        let recorder = wefton_review::review_record::review_recorder(
            state.clone(),
            rig.agents.clone(),
            copies,
        )
        .with_delivery(rig.owner.clone(), models, rig.clock.clone());
        let outcome = wefton_review::review_record::record_review_under_review_lock_checked(
            &recorder,
            &wefton_review::review_record::RecordRequest {
                task_id: "t1".into(),
                actor: "agent:a1".into(),
                reviewer_agent_id: "a1".into(),
                verdict: wefton_review_rules::review_directives::Verdict::Pass,
                summary: Some("ok".into()),
                artifact: None,
                request_message_id: Some("req1".into()),
                checks: None,
                read_only_review: None,
                findings: Vec::new(),
            },
        );
        let task_row = rig.state.project.get("tasks", "t1").unwrap().unwrap();
        if expect_kept {
            assert!(
                matches!(outcome, Err(wefton_feature_ports::CheckError::Machine(_))),
                "{label}: expected CheckError::Machine, got {outcome:?}"
            );
            assert!(
                !task_row.fields.contains_key("reviewPartsSuperseded"),
                "{label}: machine fault must not set reviewPartsSuperseded"
            );
        } else {
            assert!(
                matches!(outcome, Err(wefton_feature_ports::CheckError::Refused(_))),
                "{label}: expected CheckError::Refused, got {outcome:?}"
            );
            if expect_superseded {
                assert_eq!(
                    task_row.fields.get("reviewPartsSuperseded"),
                    Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
                    "{label}: moved tip must set reviewPartsSuperseded"
                );
            }
        }
    }
}

#[test]
fn no_leader_or_missing_task_writes_nothing_and_leaves_told_owed() {
    use wefton_state_ports::audit::AuditPort;

    // 1. Worker with NO leader: tries 1..=5 write nothing and leave `told` unset.
    let rig = kept_setup(FAULT_DISK);
    let lease_ttl =
        std::time::Duration::from_millis(wefton_agents::lease_store::default_lease_ttl_ms());
    *rig.rig.agents.lease.lock().unwrap() = Some(LeaseMode {
        leases: wefton_agents::lease_store::lease_store(
            rig.rig.state.clone() as Arc<dyn StatePorts>,
            lease_ttl,
        )
        .unwrap(),
        clock: rig.rig.clock.clone(),
    });
    let _ = rig.rig.state.project.delete("leases", "p1", None);
    rig.faults.fail_row.store(true, Ordering::SeqCst);
    kept_start_turn(&rig, K_T1);
    for _ in 2..=5 {
        kept_retry(&rig);
    }
    assert_eq!(kept_tries(&rig.rig.state), 5);
    assert!(!kept_intents(&rig.rig.state)[0].fields.contains_key("told"));
    assert!(kept_inbox(&rig.rig.state, "lead").is_empty());
    let w_audits = |s: &run_host_launch_support::State| {
        s.audit
            .read_tail(100, &mut |_| {})
            .unwrap()
            .into_iter()
            .filter(|r| r.action == "worker.report_unregistered")
            .count()
    };
    assert_eq!(w_audits(&rig.rig.state), 0, "no leader -> no audit");
    // Resting sweep still without leader -> still nothing written.
    kept_sweep_at(&rig, 60_001);
    assert!(!kept_intents(&rig.rig.state)[0].fields.contains_key("told"));
    assert_eq!(w_audits(&rig.rig.state), 0);
    // Leader appears -> resting sweep delivers once and marks told = true.
    rig.rig
        .state
        .project
        .insert(
            "leases",
            &InsertRecord {
                id: "p1".into(),
                fields: [("leaderId".into(), JsonValue::String("lead".into()))].into(),
            },
        )
        .unwrap();
    kept_sweep_at(&rig, 60_002);
    assert_eq!(kept_inbox(&rig.rig.state, "lead").len(), 1);
    assert_eq!(w_audits(&rig.rig.state), 1);
    assert_eq!(
        kept_intents(&rig.rig.state)[0].fields.get("told"),
        Some(&JsonValue::Bool(true))
    );

    // 2. Worker with missing task while notice is owed (resting, tries=5, no told):
    // writes nothing and leaves `told` unset.
    let rig = kept_setup(FAULT_DISK);
    rig.faults.fail_row.store(true, Ordering::SeqCst);
    kept_start_turn(&rig, K_T1);
    for _ in 2..=4 {
        kept_retry(&rig);
    }
    rig.faults.fail_tell_send.store(true, Ordering::SeqCst);
    kept_retry(&rig);
    rig.faults.fail_tell_send.store(false, Ordering::SeqCst);
    rig.rig.state.project.delete("tasks", "t1", None).unwrap();
    kept_sweep_at(&rig, 60_001);
    assert_eq!(kept_tries(&rig.rig.state), 5);
    assert!(!kept_intents(&rig.rig.state)[0].fields.contains_key("told"));
    assert!(kept_inbox(&rig.rig.state, "lead").is_empty());
    assert_eq!(w_audits(&rig.rig.state), 0);

    // 3. Reviewer with NO leader: writes nothing, leaves `told` unset; once leader exists, delivers.
    let rig = kept_setup(FAULT_DISK);
    seed_reviewer_state(&rig.rig.state);
    let _ = rig.rig.state.project.delete("leases", "p1", None);
    let rev_fail = Arc::new(AtomicBool::new(true));
    let rev_code = Arc::new(AtomicU8::new((ALL_ERROR_CODES.len() - 1) as u8));
    let rev_calls = Arc::new(AtomicUsize::new(0));
    let session = {
        let state = rig.rig.state.clone();
        let owner = rig.rig.owner.clone();
        let faults = rig.faults.clone();
        let clock = rig.rig.clock.clone();
        let data = wefton_testkit::ForceTempDir::new().unwrap();
        let (mut state_inputs, execution, _, _, _cleanup) = adapters::inputs(
            clock.clone(),
            Arc::new(Transport {
                reply: Mutex::new(String::new()),
                reply_queue: Mutex::default(),
                locks: Locks::default(),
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
                open_error: Mutex::new(None),
                fail_before_accept: AtomicBool::new(false),
                scripted_failures: Mutex::default(),
                expired_login: AtomicBool::new(false),
                open_count: AtomicUsize::new(0),
            }),
        );
        let fs =
            Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data.path()).unwrap());
        let fs_state: Arc<dyn StatePorts> = Arc::new(FilesystemOverride {
            inner: state.clone(),
            filesystem: fs.clone(),
        });
        let fault_state: Arc<dyn StatePorts> = Arc::new(JoinFaultState::wrap(
            fs_state,
            state.project_id.clone(),
            faults,
        ));
        state_inputs.state = fault_state.clone();
        state_inputs.filesystem = fs;
        state_inputs.data_dir = data.path().to_path_buf();
        let mut graph = service_graph(1).unwrap();
        let services = Arc::new(service_handles(&graph));
        let agents = Arc::new(Agents {
            inner: owners::Owners {
                runtime: "openai.codex".into(),
                limits: Arc::new(Mutex::new(JsonValue::Object(Default::default()))),
                state: state.clone(),
                report_sink: Mutex::new(None),
                queue_from_store: AtomicBool::new(false),
            },
            locks: Locks::default(),
            status: Mutex::new("IDLE".into()),
            role: Mutex::new("reviewer".into()),
            retire_on_lock: AtomicBool::new(false),
            lease: Mutex::new(Some(LeaseMode {
                leases: wefton_agents::lease_store::lease_store(
                    state.clone() as Arc<dyn StatePorts>,
                    lease_ttl,
                )
                .unwrap(),
                clock: clock.clone(),
            })),
            changed_after_lock: Mutex::new(None),
            queue: Mutex::new(Vec::new()),
            fail_seat: AtomicBool::new(false),
        });
        let (msg_rec, _) = bound_message_recovery(
            RecoveryBinding::Production,
            Arc::new(Recovery::default()),
            fault_state,
            clock.clone(),
        );
        for s in [
            BoundService::MessageRecovery(msg_rec),
            BoundService::Agents(agents),
            BoundService::Projects(owner.clone()),
            BoundService::Messages(owner.clone()),
            BoundService::Plugins(owner.clone()),
            BoundService::Review(Arc::new(ReviewerFaultStub {
                code: rev_code,
                fail: rev_fail,
                calls: rev_calls,
            })),
            BoundService::Usage(Arc::new(run_host_launch_support::Usage)),
            BoundService::Lifecycle(Arc::new(run_host_launch_support::Lifecycle)),
            BoundService::LifecycleClocks(clock),
            BoundService::Effects(Arc::new(AllowAll)),
        ] {
            bind_service(&services, s).unwrap();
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
                    | ServiceSlot::Review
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
        let BoundService::Sessions(session) =
            bound_service(&services, ServiceSlot::Sessions).unwrap()
        else {
            panic!("missing session service")
        };
        std::mem::forget(graph);
        KeptSession {
            session,
            _data: data,
        }
    };
    let r_audits = |s: &run_host_launch_support::State| {
        s.audit
            .read_tail(100, &mut |_| {})
            .unwrap()
            .into_iter()
            .filter(|r| r.action == "review.verdict_unrecorded")
            .count()
    };
    for _ in 1..=3 {
        rig.rig.clock.millis.store(60_000, Ordering::SeqCst);
        session.register_pending_reports("p1").unwrap();
    }
    assert_eq!(kept_tries(&rig.rig.state), 3);
    assert!(!kept_intents(&rig.rig.state)[0].fields.contains_key("told"));
    assert!(kept_inbox(&rig.rig.state, "lead").is_empty());
    assert_eq!(
        r_audits(&rig.rig.state),
        0,
        "reviewer no leader -> no audit"
    );
    rig.rig
        .state
        .project
        .insert(
            "leases",
            &InsertRecord {
                id: "p1".into(),
                fields: [("leaderId".into(), JsonValue::String("lead".into()))].into(),
            },
        )
        .unwrap();
    rig.rig.clock.millis.store(60_001, Ordering::SeqCst);
    session.register_pending_reports("p1").unwrap();
    assert_eq!(kept_inbox(&rig.rig.state, "lead").len(), 1);
    assert_eq!(r_audits(&rig.rig.state), 1);
    assert_eq!(
        kept_intents(&rig.rig.state)[0].fields.get("told"),
        Some(&JsonValue::Bool(true))
    );

    // 4. Reviewer with missing task while notice is owed (resting, tries=3, no told):
    // writes nothing and leaves `told` unset.
    let rig = kept_setup(FAULT_DISK);
    seed_reviewer_state(&rig.rig.state);
    let rev_fail = Arc::new(AtomicBool::new(true));
    let rev_code = Arc::new(AtomicU8::new((ALL_ERROR_CODES.len() - 1) as u8));
    let rev_calls = Arc::new(AtomicUsize::new(0));
    let session = reviewer_kept_setup(
        rig.rig.state.clone(),
        rig.rig.owner.clone(),
        rig.faults.clone(),
        rev_fail,
        rev_code,
        rev_calls,
        rig.rig.clock.clone(),
    );
    for _ in 1..=2 {
        rig.rig.clock.millis.store(60_000, Ordering::SeqCst);
        session.register_pending_reports("p1").unwrap();
    }
    rig.faults.fail_tell_send.store(true, Ordering::SeqCst);
    rig.rig.clock.millis.store(60_000, Ordering::SeqCst);
    session.register_pending_reports("p1").unwrap();
    rig.faults.fail_tell_send.store(false, Ordering::SeqCst);
    rig.rig.state.project.delete("tasks", "t1", None).unwrap();
    rig.rig.clock.millis.store(60_001, Ordering::SeqCst);
    session.register_pending_reports("p1").unwrap();
    assert_eq!(kept_tries(&rig.rig.state), 3);
    assert!(!kept_intents(&rig.rig.state)[0].fields.contains_key("told"));
    assert!(kept_inbox(&rig.rig.state, "lead").is_empty());
    assert_eq!(r_audits(&rig.rig.state), 0);
}

#[test]
fn notice_audit_is_invariant_across_changed_reason_after_crash() {
    use wefton_state_ports::audit::AuditPort;

    // 1. Worker path: try 5 writes notice + audit with FAULT_DISK, crash loses `told`,
    // retry encounters FAULT_LOCK -> NO audit_key_collision, told becomes true, no reason in data.
    let rig = kept_setup(FAULT_DISK);
    rig.faults.fail_row.store(true, Ordering::SeqCst);
    kept_start_turn(&rig, K_T1);
    for _ in 2..=5 {
        kept_retry(&rig);
    }
    let first = kept_inbox(&rig.rig.state, "lead");
    assert_eq!(first.len(), 1);
    let archived = archive_leader_notice(&rig.rig.state, &first[0]);
    let intent_id = kept_intents(&rig.rig.state)[0].id.clone();
    // Simulate crash before mark_told: unset `told`.
    rig.rig
        .state
        .project
        .update("turn-intents", &intent_id, None, &mut |r| {
            r.fields.remove("told");
            r.fields
                .insert("lastError".into(), JsonValue::String("lock_timeout".into()));
            Ok(None)
        })
        .unwrap();
    rig.faults.kind.store(FAULT_LOCK, Ordering::SeqCst);
    kept_sweep_at(&rig, 60_001);
    assert_eq!(
        kept_intents(&rig.rig.state)[0].fields.get("told"),
        Some(&JsonValue::Bool(true)),
        "worker retry with changed reason must not hit audit_key_collision"
    );
    assert!(kept_inbox(&rig.rig.state, "lead").is_empty());
    assert_eq!(
        rig.rig
            .state
            .project
            .get("messages-archive", &archived.id)
            .unwrap()
            .unwrap()
            .fields,
        archived.fields
    );
    let w_rows: Vec<_> = rig
        .rig
        .state
        .audit
        .read_tail(100, &mut |_| {})
        .unwrap()
        .into_iter()
        .filter(|r| r.action == "worker.report_unregistered")
        .collect();
    assert_eq!(w_rows.len(), 1);
    let JsonValue::Object(w_data) = &w_rows[0].data else {
        panic!("worker audit data");
    };
    assert!(!w_data.contains_key("reason"), "{w_data:?}");
    assert!(!w_data.contains_key("message"), "{w_data:?}");
    assert!(!w_data.contains_key("messageZh"), "{w_data:?}");
    assert_eq!(w_data.get("leaderNotified"), Some(&JsonValue::Bool(true)));

    // 2. Reviewer path: same crash + changed reason sequence with a fresh SessionCoordinator.
    let rig = kept_setup(FAULT_DISK);
    seed_reviewer_state(&rig.rig.state);
    let rev_fail = Arc::new(AtomicBool::new(true));
    let rev_code = Arc::new(AtomicU8::new((ALL_ERROR_CODES.len() - 1) as u8));
    let rev_calls = Arc::new(AtomicUsize::new(0));
    let s1 = reviewer_kept_setup(
        rig.rig.state.clone(),
        rig.rig.owner.clone(),
        rig.faults.clone(),
        rev_fail.clone(),
        rev_code.clone(),
        rev_calls.clone(),
        rig.rig.clock.clone(),
    );
    for _ in 1..=5 {
        rig.rig.clock.millis.store(60_000, Ordering::SeqCst);
        s1.register_pending_reports("p1").unwrap();
    }
    let first = kept_inbox(&rig.rig.state, "lead");
    assert_eq!(first.len(), 1);
    let archived = archive_leader_notice(&rig.rig.state, &first[0]);
    let rev_intent_id = kept_intents(&rig.rig.state)[0].id.clone();
    rig.rig
        .state
        .project
        .update("turn-intents", &rev_intent_id, None, &mut |r| {
            r.fields.remove("told");
            r.fields.insert(
                "lastError".into(),
                JsonValue::String("conflict_changed".into()),
            );
            Ok(None)
        })
        .unwrap();
    rev_code.store(2, Ordering::SeqCst); // Conflict instead of IoError
    let s2 = reviewer_kept_setup(
        rig.rig.state.clone(),
        rig.rig.owner.clone(),
        rig.faults.clone(),
        rev_fail,
        rev_code,
        rev_calls,
        rig.rig.clock.clone(),
    );
    rig.rig.clock.millis.store(60_001, Ordering::SeqCst);
    s2.register_pending_reports("p1").unwrap();
    assert_eq!(
        kept_intents(&rig.rig.state)[0].fields.get("told"),
        Some(&JsonValue::Bool(true)),
        "reviewer retry with changed reason must not hit audit_key_collision"
    );
    assert!(kept_inbox(&rig.rig.state, "lead").is_empty());
    assert_eq!(
        rig.rig
            .state
            .project
            .get("messages-archive", &archived.id)
            .unwrap()
            .unwrap()
            .fields,
        archived.fields
    );
    let r_rows: Vec<_> = rig
        .rig
        .state
        .audit
        .read_tail(100, &mut |_| {})
        .unwrap()
        .into_iter()
        .filter(|r| r.action == "review.verdict_unrecorded")
        .collect();
    assert_eq!(r_rows.len(), 1);
    let JsonValue::Object(r_data) = &r_rows[0].data else {
        panic!("reviewer audit data");
    };
    assert!(!r_data.contains_key("reason"), "{r_data:?}");
    assert_eq!(r_data.get("leaderNotified"), Some(&JsonValue::Bool(true)));
}

#[test]
fn resting_startup_memory_does_not_clear_at_4096() {
    let rig = kept_setup(FAULT_DISK);
    seed_reviewer_state(&rig.rig.state);
    // Remove the default reviewer intent so only the 4,100 resting ones exist.
    rig.rig
        .state
        .project
        .delete("turn-intents", "turn_rev", None)
        .unwrap();
    const TOTAL: usize = 4_100;
    for i in 0..TOTAL {
        let tid = format!("turn_rest_{i}");
        rig.rig
            .state
            .project
            .insert(
                "turn-intents",
                &InsertRecord {
                    id: tid.clone(),
                    fields: [
                        ("projectId".into(), JsonValue::String("p1".into())),
                        ("agentId".into(), JsonValue::String("a1".into())),
                        ("role".into(), JsonValue::String("reviewer".into())),
                        ("messageId".into(), JsonValue::String("req1".into())),
                        ("turnId".into(), JsonValue::String(tid)),
                        ("early".into(), JsonValue::Bool(false)),
                        ("sessionId".into(), JsonValue::String("runtime-s1".into())),
                        (
                            "reply".into(),
                            JsonValue::String("VERDICT PASS: looks good".into()),
                        ),
                        ("unanswered".into(), JsonValue::String(String::new())),
                        ("canContinue".into(), JsonValue::Bool(true)),
                        ("stopped".into(), JsonValue::Bool(true)),
                        ("processes".into(), JsonValue::Array(Vec::new())),
                        ("held".into(), JsonValue::Array(Vec::new())),
                        ("handed".into(), JsonValue::Array(Vec::new())),
                        ("atMs".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
                        ("tries".into(), JsonValue::Number(JsonNumber::Unsigned(5))),
                        ("told".into(), JsonValue::Bool(true)),
                        (
                            "rests".into(),
                            JsonValue::Number(JsonNumber::Unsigned(60_000 + 3_600_000)),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    let rev_fail = Arc::new(AtomicBool::new(true));
    let rev_code = Arc::new(AtomicU8::new((ALL_ERROR_CODES.len() - 1) as u8));
    let rev_calls = Arc::new(AtomicUsize::new(0));
    let session = reviewer_kept_setup(
        rig.rig.state.clone(),
        rig.rig.owner.clone(),
        rig.faults.clone(),
        rev_fail,
        rev_code,
        rev_calls.clone(),
        rig.rig.clock.clone(),
    );
    // A fresh process works through the resting intents 256 at a time.
    rig.rig.clock.millis.store(60_000, Ordering::SeqCst);
    session.register_pending_reports("p1").unwrap();
    assert_eq!(rev_calls.load(Ordering::SeqCst), 256 * 4);
    for _ in 1..TOTAL.div_ceil(256) {
        session.register_pending_reports("p1").unwrap();
    }
    let after_first = rev_calls.load(Ordering::SeqCst);
    assert_eq!(after_first, TOTAL * 4, "4,100 intents x (1 + 3 retries)");
    // A second pass within the one-hour rest must leave all the intents resting.
    rig.rig.clock.millis.store(60_001, Ordering::SeqCst);
    for _ in 0..TOTAL.div_ceil(256) {
        session.register_pending_reports("p1").unwrap();
    }
    assert_eq!(
        rev_calls.load(Ordering::SeqCst),
        after_first,
        "startup memory must retain all 4,100 resting intents"
    );
    // Remove all resting rows and sweep once to exercise pruning without errors.
    for i in 0..TOTAL {
        let _ = rig
            .rig
            .state
            .project
            .delete("turn-intents", &format!("turn_rest_{i}"), None);
    }
    rig.rig.clock.millis.store(60_002, Ordering::SeqCst);
    session.register_pending_reports("p1").unwrap();
}
