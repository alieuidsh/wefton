//! Regression tests for the session-stop review findings.
//!
//! The production stop handler runs on a real SessionCoordinator with
//! scripted process ports.
//! - PID reuse during the grace wait must refuse the force signal instead of
//!   killing whoever owns the PID now (`pid_identity_mismatch`).
//! - a running row that changes under the stop must abort before the force
//!   signal (`session_stop_ownership_changed`).
//! - a failing run-record close after a confirmed end reports the agent as
//!   stopped and its record as owed (run left open, the same command writes it).
//!
//! Reverting `host_stop.rs` to the base makes all three fail: the base
//! signals the reused PID and reports success over the failed close.
#[allow(dead_code)]
#[allow(clippy::duplicate_mod)]
#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::platform_policy_records::{
    ClockReconcileResult, ClockReconcileStatus, OperationClock,
};
use wefton_contracts::platform_records::{ClockEvidence, PlatformScope};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::process::{GitRunPort, ProcessPort};
use wefton_execution_ports::runner_host::{RunnerHostPort, StartComparison};
use wefton_feature_ports::agents::{AgentLockHandle, AgentLockRequest, AgentService};
use wefton_feature_ports::compose::{
    BoundService, ServiceSlot, bind_service, open_service_graph, service_graph, service_handles,
};
use wefton_feature_ports::lifecycle::LifecycleService;
use wefton_feature_ports::messages::MessageRecovery;
use wefton_feature_ports::sessions::SessionService;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions, StatePorts,
    StorePort, StoredRecord, VersionedPatch,
};

const PID: u32 = 4242;
const RUNNING_COLLECTION: &str = "runner-running";
const RUN_RECORD_COLLECTION: &str = "host-run-records";

fn t0() -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(1_700_000_000_000)
}

fn reused_start() -> SystemTime {
    t0() + Duration::from_secs(60)
}

fn ms(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn unsigned(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn io_error(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: message.into(),
        details: BTreeMap::new(),
    }
}

fn conflict(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: format!("fixture conflict: {reason}"),
        details: BTreeMap::new(),
    }
}

#[derive(Clone)]
pub(super) struct MemStore {
    rows: Arc<Mutex<BTreeMap<(String, String), StoredRecord>>>,
    fail_run_record_writes: Arc<AtomicBool>,
    running_gets: Arc<AtomicU64>,
    swapped_running_row: Arc<Mutex<Option<StoredRecord>>>,
}

impl MemStore {
    fn fail_armed(&self, collection: &str) -> bool {
        collection == RUN_RECORD_COLLECTION && self.fail_run_record_writes.load(Ordering::SeqCst)
    }
}

impl StorePort for MemStore {
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        let found = self
            .rows
            .lock()
            .unwrap()
            .get(&(collection.to_string(), id.to_string()))
            .cloned();
        if collection == RUNNING_COLLECTION {
            let ordinal = self.running_gets.fetch_add(1, Ordering::SeqCst);
            if ordinal >= 1
                && let Some(swapped) = self.swapped_running_row.lock().unwrap().clone()
            {
                return Ok(Some(swapped));
            }
        }
        Ok(found)
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|((name, _), row)| name == collection && predicate(row))
            .map(|(_, row)| row.clone())
            .collect())
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if self.fail_armed(collection) {
            return Err(io_error("injected run record write failure"));
        }
        let mut rows = self.rows.lock().unwrap();
        let key = (collection.to_string(), record.id.clone());
        if rows.contains_key(&key) {
            return Err(conflict("duplicate"));
        }
        let row = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        rows.insert(key, row.clone());
        Ok(DurableCommit { value: row })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if self.fail_armed(collection) {
            return Err(io_error("injected run record write failure"));
        }
        let mut rows = self.rows.lock().unwrap();
        let key = (collection.to_string(), id.to_string());
        let old = rows.get(&key).ok_or_else(|| conflict("missing"))?;
        if version != Some(old.version) {
            return Err(conflict("stale"));
        }
        let mut next = old.clone();
        if let Some(replacement) = mutator(&mut next)? {
            next = replacement;
        }
        next.version = old.version + 1;
        rows.insert(key, next.clone());
        Ok(DurableCommit { value: next })
    }

    fn update_many(
        &self,
        _: &str,
        _: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        panic!("unexpected update_many");
    }

    fn delete(
        &self,
        collection: &str,
        id: &str,
        version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        let mut rows = self.rows.lock().unwrap();
        let key = (collection.to_string(), id.to_string());
        match rows.get(&key) {
            None => Ok(DurableCommit { value: false }),
            Some(old) => {
                if version != Some(old.version) {
                    return Err(conflict("stale"));
                }
                rows.remove(&key);
                Ok(DurableCommit { value: true })
            }
        }
    }

    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>, WeftonError> {
        panic!("unexpected prune");
    }

    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        panic!("unexpected archive");
    }

    fn commit_batch(&self, _: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        // This fake does not implement batch writes: chained writers fall
        // back to single-row writes, which this store does implement.
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "batch writes unsupported".to_string(),
            details: Default::default(),
        })
    }

    fn commit_audited(
        &self,
        _: &[AuditedChange],
        _: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        panic!("unexpected commit_audited");
    }

    fn acquire_file_lock(
        &self,
        _: &Path,
        _: &LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        panic!("unexpected file lock");
    }
}

#[derive(Clone)]
struct MemAudit {
    appends: Arc<Mutex<Vec<()>>>,
    fail_appends: Arc<AtomicBool>,
}

impl wefton_state_ports::audit::AuditPort for MemAudit {
    fn read_tail(
        &self,
        _: usize,
        _: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }

    fn read_since(
        &self,
        _: u64,
        _: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }

    fn append(
        &self,
        _: &wefton_state_ports::audit::SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
        if self.fail_appends.load(Ordering::SeqCst) {
            return Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IoError,
                message: "audit append failed".into(),
                details: BTreeMap::new(),
            });
        }
        self.appends.lock().unwrap().push(());
        Ok(wefton_state_ports::audit::AuditRecord {
            seq: 1,
            ts: UNIX_EPOCH,
            actor: String::new(),
            action: "session.stop".into(),
            scope: JsonValue::Null,
            correlation_id: JsonValue::Null,
            data: JsonValue::Null,
            prev_hash: String::new(),
            hash: String::new(),
            raw: JsonValue::Null,
        })
    }

    fn verify(
        &self,
        _: &wefton_state_ports::audit::AuditVerifyOptions,
        _: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        panic!("unexpected audit verify");
    }

    fn archive(
        &self,
        _: &wefton_state_ports::audit::AuditArchiveRequest,
        _: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        panic!("unexpected audit archive");
    }
}

struct MemState {
    store: MemStore,
    audit: MemAudit,
}

impl StatePorts for MemState {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }

    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        &self.audit
    }

    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        panic!("unexpected filesystem port");
    }

    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        panic!("unexpected credential port");
    }

    fn project_store(&self, project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        assert_eq!(project_id, "p1", "the stop rig hosts a single project");
        Ok(&self.store)
    }
}

struct ScriptClock {
    now: SystemTime,
    slept_ms: AtomicU64,
}

impl ClockPort for ScriptClock {
    fn now(&self) -> SystemTime {
        self.now
    }

    fn sleep(&self, ms: u64) {
        self.slept_ms.fetch_add(ms, Ordering::SeqCst);
    }

    fn reconcile_clock(
        &self,
        operation: &OperationClock,
    ) -> Result<ClockReconcileResult, WeftonError> {
        Ok(ClockReconcileResult {
            interface_revision: operation.interface_revision.clone(),
            schema_version: operation.schema_version,
            request_id: operation.request_id.clone(),
            scope: operation.scope.clone(),
            reason_code: String::new(),
            status: ClockReconcileStatus::WithinDeadline,
            remaining_ms: operation.remaining_ms,
            elapsed_awake_ms: operation.elapsed_awake_ms,
            elapsed_suspend_ms: operation.elapsed_suspend_ms,
            clock_evidence: ClockEvidence::Verified,
            evidence_ref: None,
        })
    }
}

struct ScriptHost {
    identities: Mutex<VecDeque<Option<SystemTime>>>,
    verdict: Mutex<Option<StartComparison>>,
    calls: AtomicU64,
}

impl RunnerHostPort for ScriptHost {
    fn compare_start(&self, _: u64, _: u64) -> Option<StartComparison> {
        *self.verdict.lock().unwrap()
    }

    fn daemon_spawn_request(
        &self,
        _: &str,
    ) -> Result<wefton_execution_ports::process::ProcessSpawnRequest, WeftonError> {
        panic!("unexpected daemon request");
    }

    fn self_pid(&self) -> Result<u32, WeftonError> {
        Ok(PID)
    }

    fn process_start_identity(
        &self,
        _: u32,
        _: Duration,
    ) -> Result<Option<SystemTime>, WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut queue = self.identities.lock().unwrap();
        if queue.len() > 1 {
            Ok(queue.pop_front().flatten())
        } else {
            Ok(queue.front().cloned().unwrap_or(None))
        }
    }

    fn terminate_tree(
        &self,
        _: u32,
        _: Option<SystemTime>,
        _: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _: Duration,
    ) -> Result<wefton_execution_ports::runner_host::RunnerTerminationOutcome, WeftonError> {
        panic!("session stop signals through the process port, not terminate_tree");
    }
}

struct ScriptProc {
    signals: Mutex<Vec<(u32, bool)>>,
    results: Mutex<VecDeque<bool>>,
    zombie: AtomicBool,
}

impl ProcessPort for ScriptProc {
    fn signal_tree(
        &self,
        target: &wefton_execution_ports::process::SignalTarget,
        force: bool,
    ) -> Result<bool, WeftonError> {
        self.signals.lock().unwrap().push((target.pid(), force));
        let mut results = self.results.lock().unwrap();
        if results.len() > 1 {
            Ok(results.pop_front().unwrap_or(true))
        } else {
            Ok(results.front().copied().unwrap_or(true))
        }
    }

    fn process_zombie(&self, _: u32) -> Result<bool, WeftonError> {
        Ok(self.zombie.load(Ordering::SeqCst))
    }

    fn wait_exit(
        &self,
        _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        panic!("unexpected wait");
    }

    fn spawn_detached(
        &self,
        _: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        panic!("unexpected spawn");
    }

    fn spawn(
        &self,
        _: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        panic!("unexpected spawn");
    }

    fn check_fresh_identity(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        panic!("unexpected identity check");
    }

    fn sample_activity(
        &self,
        _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        panic!("unexpected sample");
    }

    fn close_tree(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        panic!("unexpected tree close");
    }
}

struct StubGit;

impl GitRunPort for StubGit {
    fn run_git(
        &self,
        _: &Path,
        _: &[String],
        _: &wefton_contracts::child_env::ChildEnvironment,
        _: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
        panic!("unexpected git");
    }
}

struct StopAgents;

impl AgentService for StopAgents {
    fn get_agent(&self, agent_id: &str) -> Result<JsonValue, WeftonError> {
        assert_eq!(agent_id, "a1");
        Ok(JsonValue::Object(BTreeMap::from([
            ("id".into(), JsonValue::String("a1".into())),
            ("projectId".into(), JsonValue::String("p1".into())),
            (
                "runtimePluginId".into(),
                JsonValue::String("runtime.r".into()),
            ),
            ("role".into(), JsonValue::String("leader".into())),
            ("status".into(), JsonValue::String("IDLE".into())),
        ])))
    }

    fn wait_agent_lock(
        &self,
        _: &AgentLockRequest,
        _: Duration,
    ) -> Result<Box<dyn AgentLockHandle>, WeftonError> {
        panic!("unexpected agent lock");
    }

    fn roster(
        &self,
        _: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AgentRosterEntry>, WeftonError> {
        panic!("unexpected roster");
    }

    fn current_leader(&self, _: &str) -> Result<Option<String>, WeftonError> {
        panic!("unexpected current leader");
    }

    fn admitted_work(
        &self,
        _: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>, WeftonError> {
        panic!("unexpected admitted work");
    }

    fn bindings(
        &self,
        _: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError> {
        panic!("unexpected bindings");
    }

    fn capabilities(
        &self,
        _: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError> {
        panic!("unexpected capabilities");
    }

    fn resolve_agent_id(&self, _: &str, _: Option<&str>) -> Result<String, WeftonError> {
        panic!("unexpected resolve");
    }

    fn list_agent_rows(
        &self,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
        _: bool,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        panic!("unexpected list");
    }

    fn spawn_agent(
        &self,
        _: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected spawn");
    }

    fn retire_agent(
        &self,
        _: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        panic!("unexpected retire");
    }

    fn get_agent_refs(&self, _: &str) -> Result<Vec<JsonValue>, WeftonError> {
        panic!("unexpected refs");
    }

    fn inspect_agent(&self, _: &str, _: u32) -> Result<JsonValue, WeftonError> {
        panic!("unexpected inspect");
    }

    fn leader_status(&self, _: &str) -> Result<JsonValue, WeftonError> {
        panic!("unexpected leader status");
    }

    fn transfer_leadership(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: u64,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected transfer");
    }

    fn insights_for(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: &[String],
        _: u64,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected insights");
    }

    fn say_agent(
        &self,
        _: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected say");
    }

    fn ask_agent(
        &self,
        _: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected ask");
    }

    fn begin_ask(
        &self,
        _: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        panic!("unexpected begin ask");
    }

    fn wait_run(&self, _: &str, _: Duration) -> Result<JsonValue, WeftonError> {
        panic!("unexpected wait run");
    }

    fn agent_runs(
        &self,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<&str>,
        _: Option<&str>,
        _: bool,
        _: Option<&str>,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        panic!("unexpected runs");
    }

    fn request_status(&self, _: &str, _: &str) -> Result<JsonValue, WeftonError> {
        panic!("unexpected request status");
    }

    fn runner_status(&self, _: &str, _: &str) -> Result<JsonValue, WeftonError> {
        panic!("unexpected runner status");
    }

    fn active_worktree_count(&self, _: &str) -> Result<usize, WeftonError> {
        panic!("unexpected worktree count");
    }
}

struct StubLifecycle;

use wefton_contracts::platform_tree_records as tr;
impl LifecycleService for StubLifecycle {
    fn stop_intent_revision(&self, _: &PlatformScope) -> Result<u64, WeftonError> {
        Ok(0)
    }
    fn list_registered_trees(
        &self,
        _: &PlatformScope,
    ) -> Result<Vec<tr::ProcessTreeIdentity>, WeftonError> {
        Ok(Vec::new())
    }
    fn register_tree(
        &self,
        _: &tr::ProcessTreeIdentity,
    ) -> Result<tr::TreeRegistrationResult, WeftonError> {
        panic!("unexpected register");
    }
    fn acquire_claim(
        &self,
        _: &wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest,
    ) -> Result<tr::LifecycleClaimResult, WeftonError> {
        panic!("unexpected acquire");
    }
    fn release_claim(
        &self,
        _: &wefton_feature_ports::lifecycle::LifecycleClaimReleaseRequest,
    ) -> Result<tr::LifecycleClaimResult, WeftonError> {
        panic!("unexpected release");
    }
    fn liveness(&self, _: &tr::TreeLivenessRequest) -> Result<tr::TreeLivenessResult, WeftonError> {
        panic!("unexpected liveness");
    }
    fn close(&self, _: &tr::TreeCloseRequest) -> Result<tr::TreeCloseResult, WeftonError> {
        panic!("unexpected close");
    }
}

struct StubLifecycleClocks;

impl wefton_feature_ports::lifecycle_events::LifecycleClocks for StubLifecycleClocks {
    fn start_clock(
        &self,
        _: &str,
        _: &PlatformScope,
        _: u64,
        _: &str,
        _: u64,
    ) -> Result<OperationClock, WeftonError> {
        panic!("unexpected start clock");
    }

    fn clock(&self, _: &str) -> Result<OperationClock, WeftonError> {
        panic!("unexpected clock");
    }

    fn reconcile_clock(&self, _: &OperationClock) -> Result<ClockReconcileResult, WeftonError> {
        panic!("unexpected reconcile");
    }
}

struct StubMessages;

impl MessageRecovery for StubMessages {
    fn flush_journal(
        &self,
        _: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
    ) -> Result<wefton_contracts::platform_recovery_records::RecoveryFlushResult, WeftonError> {
        panic!("unexpected flush");
    }

    fn settle_message(
        &self,
        _: &str,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        panic!("unexpected settle message");
    }

    fn stage_reply(
        &self,
        _: &wefton_feature_ports::messages::ReplySettlement,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        panic!("unexpected stage reply");
    }

    fn settle_reply(
        &self,
        _: &wefton_feature_ports::messages::ReplySettlement,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        panic!("unexpected settle reply");
    }
}

pub(super) struct StopRig {
    pub(super) coordinator: super::SessionCoordinator,
    pub(super) store: MemStore,
    host: Arc<ScriptHost>,
    proc: Arc<ScriptProc>,
    audit: Arc<MemAudit>,
    _graph: wefton_feature_ports::compose::ServiceGraph,
}

pub(super) fn rig_for_r2(identities: Vec<Option<SystemTime>>) -> StopRig {
    rig(identities, false)
}

/// Replace the row every `runner-running` read after the first returns, so a
/// test can swap the running row under a stop (a delete+insert restarts the
/// version, so the swap keeps version 1 like a real successor). Pass `None`
/// to read the underlying rows again.
pub(super) fn set_swapped_running_row(rig: &StopRig, row: Option<StoredRecord>) {
    *rig.store.swapped_running_row.lock().unwrap() = row;
}

/// Fail every audit append, so a test can lose the stop event.
pub(super) fn set_audit_failing(rig: &StopRig, failing: bool) {
    rig.audit.fail_appends.store(failing, Ordering::SeqCst);
}

fn rig(identities: Vec<Option<SystemTime>>, zombie: bool) -> StopRig {
    let store = MemStore {
        rows: Arc::new(Mutex::new(BTreeMap::new())),
        fail_run_record_writes: Arc::new(AtomicBool::new(false)),
        running_gets: Arc::new(AtomicU64::new(0)),
        swapped_running_row: Arc::new(Mutex::new(None)),
    };
    let audit = Arc::new(MemAudit {
        appends: Arc::new(Mutex::new(Vec::new())),
        fail_appends: Arc::new(AtomicBool::new(false)),
    });
    let state = Arc::new(MemState {
        store: store.clone(),
        audit: (*audit).clone(),
    });
    let clock: Arc<dyn ClockPort> = Arc::new(ScriptClock {
        now: UNIX_EPOCH + Duration::from_secs(1_800_000_000),
        slept_ms: AtomicU64::new(0),
    });
    let host = Arc::new(ScriptHost {
        identities: Mutex::new(identities.into()),
        verdict: Mutex::new(None),
        calls: AtomicU64::new(0),
    });
    let proc = Arc::new(ScriptProc {
        signals: Mutex::new(Vec::new()),
        results: Mutex::new(VecDeque::from([true])),
        zombie: AtomicBool::new(zombie),
    });
    let mut graph = service_graph(1).unwrap();
    let services = Arc::new(service_handles(&graph));
    bind_service(&services, BoundService::Agents(Arc::new(StopAgents))).unwrap();
    let unused = graph_support::owner();
    for (slot, stub) in graph_support::bindings(&unused) {
        if matches!(slot, ServiceSlot::Agents) {
            continue;
        }
        bind_service(&services, stub).unwrap();
    }
    open_service_graph(&mut graph, &graph_support::deadline()).unwrap();
    let coordinator = super::SessionCoordinator {
        stall_zero: false,
        resource_ports: Default::default(),
        _store: state,
        _data_dir: std::path::PathBuf::from("stop-rig-data-dir"),
        _resources: Arc::new(|| "stop-rig".into()),
        _held: Arc::new(wefton_foundation::redact::held_value_registry()),
        _clock: clock,
        _platform_scope: PlatformScope {
            os: "linux".into(),
            user_identity: "stop-rig-user".into(),
            data_dir_identity: "stop-rig-data-dir".into(),
            project_id: Some("p1".into()),
        },
        _running_hosts: Arc::new(Mutex::new(super::running_host::Registry::default())),
        intent_started: Default::default(),
        pending_read_notices: Default::default(),
        intent_cursor: Default::default(),
        _transports: Vec::new(),
        _retained_backend: None,
        _retained_planner: None,
        _process: proc.clone(),
        _git_run: Arc::new(StubGit),
        _child_env: BTreeMap::new(),
        _runner_host: host.clone(),
        _skill_folders: None,
        _brief_guard: None,
        _l1_staging: None,
        _l1_prompt_override: None,
        _mod_store: None,
        _lifecycle: Arc::new(StubLifecycle),
        _lifecycle_clocks: Arc::new(StubLifecycleClocks),
        _messages: Arc::new(StubMessages),
        _services: services,
        native_standalone: false,
    };
    StopRig {
        coordinator,
        store,
        host,
        proc,
        audit,
        _graph: graph,
    }
}

fn seed_running_row(rig: &StopRig, run_id: &str, pid: u32, started_ms: Option<u64>) {
    let mut fields = BTreeMap::from([
        ("project_id".to_string(), JsonValue::String("p1".into())),
        ("agent_id".to_string(), JsonValue::String("a1".into())),
        ("pid".to_string(), unsigned(u64::from(pid))),
        ("run_id".to_string(), JsonValue::String(run_id.into())),
    ]);
    if let Some(started) = started_ms {
        fields.insert("process_started_at".into(), unsigned(started));
    }
    rig.store
        .insert(
            RUNNING_COLLECTION,
            &InsertRecord {
                id: "p1:a1".into(),
                fields,
            },
        )
        .unwrap();
}

fn seed_open_run(rig: &StopRig, run_id: &str) {
    let ids = super::host_run_record::RunIds {
        account_label: None,
        runtime_labels: Default::default(),
        project_id: "p1".into(),
        agent_id: "a1".into(),
        run_id: run_id.into(),
        session_id: format!("{run_id}-session"),
        attempt_id: format!("{run_id}-attempt"),
        runtime_id: "openai.codex".into(),
        model: None,
        effort: None,
        task_ids: Vec::new(),
    };
    super::host_run_record::record_open(
        &rig.store,
        &ids,
        "2026-12-17T00:00:00.000Z",
        super::host_run_record::OpenAction::Open,
        None,
        Ok("runtime-live"),
    )
    .unwrap();
}

fn has_cleanup_row(rig: &StopRig, run_id: &str) -> bool {
    rig.store
        .list(RUN_RECORD_COLLECTION, &|row| {
            matches!(row.fields.get("runId"), Some(JsonValue::String(id)) if id == run_id)
                && matches!(row.fields.get("kind"), Some(JsonValue::String(kind)) if kind == "cleanup")
        })
        .unwrap()
        .into_iter()
        .next()
        .is_some()
}

fn reason_of(error: &WeftonError) -> Option<&JsonValue> {
    error.details.get("reason")
}

#[test]
fn stop_refuses_force_after_pid_reuse() {
    let rig = rig(vec![Some(t0()), Some(t0()), Some(reused_start())], false);
    seed_running_row(&rig, "reuse-run-1", PID, Some(ms(t0())));
    seed_open_run(&rig, "reuse-run-1");

    let error = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect_err("the force signal must be refused once the PID is reused");

    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String("pid_identity_mismatch".into())),
        "stable reason code"
    );
    assert!(
        error.message.contains("different process") && error.message.contains("不同的處理程序"),
        "mismatch refusal stays bilingual: {}",
        error.message
    );
    assert_eq!(
        *rig.proc.signals.lock().unwrap(),
        vec![(PID, false)],
        "only the soft signal goes out; the reused PID is never force-signalled"
    );
    assert_eq!(
        rig.host.calls.load(Ordering::SeqCst),
        3,
        "entry, pre-soft and grace-loop identity checks all ran"
    );
}

#[test]
fn stop_never_signals_a_possible_identity_even_forced() {
    for force in [false, true] {
        let rig = rig(vec![Some(t0())], false);
        seed_running_row(&rig, "possible-run-1", PID, Some(ms(t0())));
        seed_open_run(&rig, "possible-run-1");
        *rig.host.verdict.lock().unwrap() = Some(StartComparison::Possible);
        let error = rig
            .coordinator
            .stop_session("a1", "human:op", Some("p1"), Some(Duration::ZERO), force)
            .expect_err("a record that only might name the process is never signalled");
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(
            reason_of(&error),
            Some(&JsonValue::String("pid_identity_unconfirmed".into())),
            "stable reason code"
        );
        assert!(
            rig.proc.signals.lock().unwrap().is_empty(),
            "force={force}: no signal may go out on a Possible identity"
        );
    }
}

#[test]
fn stop_refuses_force_after_running_row_changed() {
    let rig = rig(vec![Some(t0())], false);
    seed_running_row(&rig, "owned-run-1", PID, Some(ms(t0())));
    seed_open_run(&rig, "owned-run-1");
    *rig.store.swapped_running_row.lock().unwrap() = Some(StoredRecord {
        id: "p1:a1".into(),
        version: 2,
        fields: BTreeMap::from([
            ("pid".to_string(), unsigned(9999)),
            (
                "process_started_at".to_string(),
                unsigned(ms(reused_start())),
            ),
            (
                "run_id".to_string(),
                JsonValue::String("owned-run-1".into()),
            ),
        ]),
    });

    let error = rig
        .coordinator
        .stop_session("a1", "human:op", Some("p1"), Some(Duration::ZERO), false)
        .expect_err("a running row that changes under the stop aborts before the force signal");

    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String("session_stop_ownership_changed".into())),
        "stable reason code"
    );
    assert!(
        error.message.contains("changed during stop") && error.message.contains("已變更"),
        "ownership refusal stays bilingual: {}",
        error.message
    );
    assert_eq!(
        *rig.proc.signals.lock().unwrap(),
        vec![(PID, false)],
        "only the soft signal goes out; the force signal never follows a changed row"
    );
    assert_eq!(
        rig.host.calls.load(Ordering::SeqCst),
        3,
        "entry, pre-soft and pre-force identity checks all ran"
    );
}

#[test]
fn a_stopped_agent_whose_record_is_owed_is_stopped() {
    stop_with_an_owed_record(PID);
}

/// The same for a running row that lost its process number.
#[test]
fn a_damaged_row_whose_record_is_owed_is_stopped_too() {
    stop_with_an_owed_record(0);
}

fn stop_with_an_owed_record(pid: u32) {
    let rig = rig(vec![Some(t0())], true);
    seed_running_row(&rig, "close-fail-run-1", pid, Some(ms(t0())));
    seed_open_run(&rig, "close-fail-run-1");
    rig.store
        .fail_run_record_writes
        .store(true, Ordering::SeqCst);

    let stop = || {
        let wait = Some(Duration::from_secs(1));
        rig.coordinator
            .stop_session("a1", "human:op", Some("p1"), wait, false)
            .unwrap()
    };
    let field = |answer: &JsonValue, name: &str| match answer {
        JsonValue::Object(fields) => fields.get(name).cloned(),
        _ => None,
    };
    let owed = stop();
    assert_eq!(field(&owed, "stopped"), Some(JsonValue::Bool(true)));
    assert_eq!(field(&owed, "runClosed"), Some(JsonValue::Bool(false)));
    let Some(JsonValue::String(note)) = field(&owed, "note") else {
        panic!("no note: {owed:?}");
    };
    assert!(
        note.contains("The agent is stopped") && note.contains("代理已停止"),
        "{note}"
    );
    assert!(
        !has_cleanup_row(&rig, "close-fail-run-1"),
        "the run record stays open so the close can be retried"
    );
    assert_eq!(
        rig.audit.appends.lock().unwrap().len(),
        1,
        "the stop itself is on record"
    );
    assert!(
        rig.proc.signals.lock().unwrap().is_empty(),
        "a confirmed-dead target is never signalled"
    );
    // The same command writes what is owed.
    rig.store
        .fail_run_record_writes
        .store(false, Ordering::SeqCst);
    let written = stop();
    assert_eq!(field(&written, "runClosed"), Some(JsonValue::Bool(true)));
    assert!(has_cleanup_row(&rig, "close-fail-run-1"));
}

#[test]
fn turn_records_its_current_task_and_is_chained_at_write() {
    let store = MemStore {
        rows: Arc::new(Mutex::new(BTreeMap::new())),
        fail_run_record_writes: Arc::new(AtomicBool::new(false)),
        running_gets: Arc::new(AtomicU64::new(0)),
        swapped_running_row: Arc::new(Mutex::new(None)),
    };
    let seed = |collection: &str, id: &str, fields: BTreeMap<String, JsonValue>| {
        store
            .insert(
                collection,
                &InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
            .unwrap();
    };
    seed(
        "tasks",
        "task-1",
        BTreeMap::from([
            ("projectId".into(), JsonValue::String("p1".into())),
            ("assignee".into(), JsonValue::String("a1".into())),
            ("state".into(), JsonValue::String("IN_PROGRESS".into())),
        ]),
    );
    seed(
        "tasks",
        "task-2",
        BTreeMap::from([
            ("projectId".into(), JsonValue::String("p1".into())),
            ("assignee".into(), JsonValue::String("a1".into())),
            ("state".into(), JsonValue::String("DONE".into())),
        ]),
    );
    // A worker turn with no task in its request records the agent's single
    // active assignment.
    assert_eq!(
        super::host_admission::resolve_current_task(&store, "p1", "a1", "no-such-message").unwrap(),
        Some("task-1".to_string())
    );
    let ids = super::host_run_record::RunIds {
        account_label: None,
        runtime_labels: Default::default(),
        project_id: "p1".into(),
        agent_id: "a1".into(),
        run_id: "run-1".into(),
        session_id: "s1".into(),
        attempt_id: "at1".into(),
        runtime_id: "openai.codex".into(),
        model: None,
        effort: None,
        task_ids: vec!["task-1".into()],
    };
    let turn = wefton_contracts::turn_contract::TurnResult {
        failure_class: None,
        failure_detail: None,
        failure_retry_after_ms: None,
        quota_windows: Vec::new(),
        refusals: Vec::new(),
        ok: true,
        status: wefton_contracts::turn_contract::TurnStatus::Completed,
        reply: None,
        reason: None,
        turn_id: "turn-1".into(),
        runtime_session_id: "rs1".into(),
        request_message_ids: Vec::new(),
        addressed_message_ids: Vec::new(),
        duration_ms: 5,
        exit_code: Some(0),
        os_error_code: None,
        cleanup: wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped,
        usage: None,
    };
    super::host_run_record::record_turn_at(
        &store,
        &ids,
        "2026-01-01T00:00:00Z",
        None,
        "turn-1",
        Ok(&turn),
        &super::host_run_record::EventCounts::default(),
        None,
    )
    .expect("record turn");
    let rows = store.list(RUN_RECORD_COLLECTION, &|_| true).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].fields.get("taskId"),
        Some(&JsonValue::String("task-1".into())),
        "the recorded task is stored at turn start"
    );
    assert!(
        matches!(
            rows[0].fields.get("ledgerBodyHash"),
            Some(JsonValue::String(_))
        ),
        "the turn row carries its written hash"
    );
    let chain = store.list("ledger-chain", &|_| true).unwrap();
    assert!(
        chain.iter().any(|row| row.id == "head:task-1"),
        "the write appended its chain link"
    );
}

#[test]
fn turn_record_uses_the_model_the_program_reported() {
    let store = MemStore {
        rows: Arc::new(Mutex::new(BTreeMap::new())),
        fail_run_record_writes: Arc::new(AtomicBool::new(false)),
        running_gets: Arc::new(AtomicU64::new(0)),
        swapped_running_row: Arc::new(Mutex::new(None)),
    };
    let ids = super::host_run_record::RunIds {
        account_label: None,
        runtime_labels: Default::default(),
        project_id: "p1".into(),
        agent_id: "a1".into(),
        run_id: "run-1".into(),
        session_id: "s1".into(),
        attempt_id: "at1".into(),
        runtime_id: "meta.muse".into(),
        model: Some("muse-spark-1.3".into()),
        effort: Some("max".into()),
        task_ids: Vec::new(),
    };
    let turn = wefton_contracts::turn_contract::TurnResult {
        failure_class: None,
        failure_detail: None,
        failure_retry_after_ms: None,
        quota_windows: Vec::new(),
        ok: true,
        status: wefton_contracts::turn_contract::TurnStatus::Completed,
        reply: None,
        reason: None,
        turn_id: "turn-1".into(),
        runtime_session_id: "rs1".into(),
        request_message_ids: Vec::new(),
        addressed_message_ids: Vec::new(),
        duration_ms: 5,
        exit_code: Some(0),
        os_error_code: None,
        refusals: Vec::new(),
        cleanup: wefton_contracts::turn_contract::CleanupStatus::VerifiedStopped,
        usage: None,
    };
    // The program served another model than requested and reported no
    // counters: the records still use what really ran.
    let reported = super::host_run_record::RecordedTurnUsage {
        input_tokens: None,
        output_tokens: None,
        source: Some("muse".into()),
        cache_read_tokens: None,
        cache_write_tokens: None,
        total_tokens: None,
        reasoning_tokens: None,
        requests: None,
        model: Some("muse-served-1.0".into()),
        providers: Vec::new(),
    };
    super::host_run_record::record_turn_at(
        &store,
        &ids,
        "2026-01-01T00:00:00Z",
        None,
        "turn-1",
        Ok(&turn),
        &super::host_run_record::EventCounts::default(),
        Some(&reported),
    )
    .expect("record turn");
    let rows = store.list(RUN_RECORD_COLLECTION, &|_| true).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].fields.get("model"),
        Some(&JsonValue::String("muse-served-1.0".into())),
        "the record uses the reported model, not the requested one"
    );
    assert_eq!(
        rows[0].fields.get("tokensModel"),
        Some(&JsonValue::String("muse-served-1.0".into()))
    );
    assert_eq!(
        rows[0].fields.get("tokensReason"),
        Some(&JsonValue::String(
            super::host_run_record::TOKENS_REASON_NOT_REPORTED.into()
        )),
        "counters stay unknown when only the model was reported"
    );
    // Nothing reported: the requested model stays untouched.
    let ids_none = super::host_run_record::RunIds {
        account_label: None,
        model: Some("gemini-4-neon".into()),
        runtime_id: "google.agy".into(),
        run_id: "run-2".into(),
        attempt_id: "at2".into(),
        ..ids.clone()
    };
    super::host_run_record::record_turn_at(
        &store,
        &ids_none,
        "2026-01-01T00:00:01Z",
        None,
        "turn-2",
        Ok(&turn),
        &super::host_run_record::EventCounts::default(),
        None,
    )
    .expect("record turn");
    let rows = store.list(RUN_RECORD_COLLECTION, &|_| true).unwrap();
    assert_eq!(rows.len(), 2);
    let agy = rows
        .iter()
        .find(|row| row.fields.get("runId") == Some(&JsonValue::String("run-2".into())))
        .expect("agy row");
    assert_eq!(
        agy.fields.get("model"),
        Some(&JsonValue::String("gemini-4-neon".into())),
        "without a report the launched model stands"
    );
}
// A stop whose turn settles under it (the apiroute): the turn host
// disarms its attempt when it settles — including when the stop's own kill
// made it settle — so the recovery flush finds the attempt no longer
// current. With every matched tree verifiably dead that is a success
// (`already_ended`), never an error; a live tree keeps failing closed with
// the flush error, and any other flush error is unchanged.

fn stale_attempt_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: format!(
            "{} / 執行嘗試已過期",
            wefton_messages::tasks_messages::recovery_journal::ATTEMPT_NOT_CURRENT
        ),
        details: BTreeMap::new(),
    }
}

struct StaleFlushMessages;

impl MessageRecovery for StaleFlushMessages {
    fn flush_journal(
        &self,
        _: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
    ) -> Result<wefton_contracts::platform_recovery_records::RecoveryFlushResult, WeftonError> {
        Err(stale_attempt_error())
    }

    fn settle_message(
        &self,
        _: &str,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        panic!("unexpected settle message");
    }

    fn stage_reply(
        &self,
        _: &wefton_feature_ports::messages::ReplySettlement,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        panic!("unexpected stage reply");
    }

    fn settle_reply(
        &self,
        _: &wefton_feature_ports::messages::ReplySettlement,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        panic!("unexpected settle reply");
    }
}

fn quiesce_tree(tree_id: &str, pid: u32, work_ref: &str) -> tr::ProcessTreeIdentity {
    tr::ProcessTreeIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: format!("req-{tree_id}"),
        scope: PlatformScope {
            os: "linux".into(),
            user_identity: "stop-rig-user".into(),
            data_dir_identity: "stop-rig-data-dir".into(),
            project_id: Some("p1".into()),
        },
        reason_code: "session_run".into(),
        tree_id: tree_id.into(),
        work_identity_ref: work_ref.into(),
        owner_epoch: 1,
        boot_identity: "boot-1".into(),
        root_pid: pid,
        root_start_identity: format!("linux:boot:{pid}"),
        supervision_ref: format!("pg-{pid}"),
        supervision_mechanism: tr::SupervisionMechanism::ProcessGroup,
        assignment_status: tr::AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: format!("ev-{pid}"),
        lifecycle_claim_ref: String::new(),
        backend_invocation_id: String::new(),
        launch_version_ref: "v1".into(),
        created_at: UNIX_EPOCH,
        last_verified_at: UNIX_EPOCH,
    }
}

struct ScriptQuiesceLifecycle {
    trees: Mutex<Vec<tr::ProcessTreeIdentity>>,
    liveness: Mutex<tr::TreeLivenessStatus>,
    liveness_calls: AtomicU64,
    close_calls: AtomicU64,
    deregister_calls: AtomicU64,
}

impl LifecycleService for ScriptQuiesceLifecycle {
    fn stop_intent_revision(&self, _: &PlatformScope) -> Result<u64, WeftonError> {
        Ok(0)
    }

    fn list_registered_trees(
        &self,
        _: &PlatformScope,
    ) -> Result<Vec<tr::ProcessTreeIdentity>, WeftonError> {
        Ok(self.trees.lock().unwrap().clone())
    }

    fn register_tree(
        &self,
        _: &tr::ProcessTreeIdentity,
    ) -> Result<tr::TreeRegistrationResult, WeftonError> {
        panic!("unexpected register");
    }

    fn acquire_claim(
        &self,
        _: &wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest,
    ) -> Result<tr::LifecycleClaimResult, WeftonError> {
        panic!("unexpected acquire");
    }

    fn release_claim(
        &self,
        _: &wefton_feature_ports::lifecycle::LifecycleClaimReleaseRequest,
    ) -> Result<tr::LifecycleClaimResult, WeftonError> {
        panic!("unexpected release");
    }

    fn liveness(
        &self,
        request: &tr::TreeLivenessRequest,
    ) -> Result<tr::TreeLivenessResult, WeftonError> {
        self.liveness_calls.fetch_add(1, Ordering::SeqCst);
        Ok(tr::TreeLivenessResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: self.liveness.lock().unwrap().clone(),
            evidence: Vec::new(),
            cause: None,
        })
    }

    fn close(&self, request: &tr::TreeCloseRequest) -> Result<tr::TreeCloseResult, WeftonError> {
        self.close_calls.fetch_add(1, Ordering::SeqCst);
        Ok(tr::TreeCloseResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: tr::TreeCloseStatus::VerifiedDead,
            tree_id: request.tree.tree_id.clone(),
            verified_scopes: Vec::new(),
            unconfirmed_scopes: Vec::new(),
            exit_code: None,
            signal: None,
            pending_operation_id: None,
        })
    }

    fn deregister_tree(&self, _: &tr::ProcessTreeIdentity) -> Result<bool, WeftonError> {
        self.deregister_calls.fetch_add(1, Ordering::SeqCst);
        Ok(true)
    }
}

struct BootedClock {
    now: SystemTime,
}

impl ClockPort for BootedClock {
    fn boot_identity(&self) -> Result<String, WeftonError> {
        Ok("boot-quiesce-verified".into())
    }

    fn now(&self) -> SystemTime {
        self.now
    }

    fn sleep(&self, _: u64) {}

    fn reconcile_clock(
        &self,
        operation: &OperationClock,
    ) -> Result<ClockReconcileResult, WeftonError> {
        Ok(ClockReconcileResult {
            interface_revision: operation.interface_revision.clone(),
            schema_version: operation.schema_version,
            request_id: operation.request_id.clone(),
            scope: operation.scope.clone(),
            reason_code: String::new(),
            status: ClockReconcileStatus::WithinDeadline,
            remaining_ms: operation.remaining_ms,
            elapsed_awake_ms: operation.elapsed_awake_ms,
            elapsed_suspend_ms: operation.elapsed_suspend_ms,
            clock_evidence: ClockEvidence::Verified,
            evidence_ref: None,
        })
    }
}

/// The open run reads as running with this pid, like an `agent ask` turn
/// whose process the stop must end.
fn seed_tree_pid(rig: &StopRig, run_id: &str, pid: u32) {
    let rows = rig
        .store
        .list(RUN_RECORD_COLLECTION, &|row| {
            matches!(row.fields.get("runId"), Some(JsonValue::String(id)) if id == run_id)
                && matches!(row.fields.get("kind"), Some(JsonValue::String(kind)) if kind == "owned-process-tree")
        })
        .unwrap();
    assert_eq!(rows.len(), 1, "one tree row for {run_id}");
    rig.store
        .update(
            RUN_RECORD_COLLECTION,
            &rows[0].id,
            Some(rows[0].version),
            &mut |record| {
                record
                    .fields
                    .insert("rootPid".into(), unsigned(u64::from(pid)));
                Ok(Some(record.clone()))
            },
        )
        .unwrap();
}

fn answer_field(answer: &JsonValue, name: &str) -> Option<JsonValue> {
    match answer {
        JsonValue::Object(fields) => fields.get(name).cloned(),
        _ => None,
    }
}

fn rig_with_quiesce(
    identities: Vec<Option<SystemTime>>,
    trees: Vec<tr::ProcessTreeIdentity>,
    liveness: tr::TreeLivenessStatus,
) -> (StopRig, Arc<ScriptQuiesceLifecycle>) {
    let mut rig = rig(identities, false);
    let lifecycle = Arc::new(ScriptQuiesceLifecycle {
        trees: Mutex::new(trees),
        liveness: Mutex::new(liveness),
        liveness_calls: AtomicU64::new(0),
        close_calls: AtomicU64::new(0),
        deregister_calls: AtomicU64::new(0),
    });
    rig.coordinator._clock = Arc::new(BootedClock {
        now: UNIX_EPOCH + Duration::from_secs(1_800_000_000),
    });
    rig.coordinator._lifecycle = lifecycle.clone();
    rig.coordinator._messages = Arc::new(StaleFlushMessages);
    (rig, lifecycle)
}

#[test]
fn stop_of_a_turn_that_settled_under_it_is_already_ended() {
    // No runner row: an ask turn, stopped by its run pid like the pi turn.
    // Identities: the entry check sees the process, the pre-soft check
    // sees it, the force-stage check finds it gone (the soft signal ended
    // it, and its host settled before the quiesce).
    let (rig, lifecycle) = rig_with_quiesce(
        vec![Some(t0()), Some(t0()), None],
        vec![quiesce_tree("run-tree-1", PID, "work:ended-run-1/att-1")],
        tr::TreeLivenessStatus::Dead,
    );
    seed_open_run(&rig, "ended-run-1");
    seed_tree_pid(&rig, "ended-run-1", PID);

    let answer = rig
        .coordinator
        .stop_session("a1", "human:op", Some("p1"), Some(Duration::ZERO), true)
        .expect("a turn that ended under the stop is a success");
    assert_eq!(
        answer_field(&answer, "stopped"),
        Some(JsonValue::Bool(true))
    );
    assert_eq!(
        answer_field(&answer, "reason"),
        Some(JsonValue::String("already_ended".into())),
        "the stop says the turn had ended: {answer:?}"
    );
    assert_eq!(
        answer_field(&answer, "runClosed"),
        Some(JsonValue::Bool(true)),
        "the stop still closes the run: {answer:?}"
    );
    assert!(has_cleanup_row(&rig, "ended-run-1"));
    let cleanups = rig
        .store
        .list(RUN_RECORD_COLLECTION, &|row| {
            matches!(row.fields.get("runId"), Some(JsonValue::String(id)) if id == "ended-run-1")
                && matches!(row.fields.get("kind"), Some(JsonValue::String(kind)) if kind == "cleanup")
        })
        .unwrap();
    assert_eq!(
        cleanups.len(),
        1,
        "exactly one record says how the turn ended"
    );
    assert_eq!(
        *rig.proc.signals.lock().unwrap(),
        vec![(PID, false)],
        "the soft signal ended it; nothing is signalled twice"
    );
    assert!(
        lifecycle.liveness_calls.load(Ordering::SeqCst) >= 1,
        "the dead tree was verified fresh before closing it"
    );
    assert_eq!(
        lifecycle.close_calls.load(Ordering::SeqCst),
        1,
        "the dead tree is closed exactly once"
    );
    assert_eq!(
        lifecycle.deregister_calls.load(Ordering::SeqCst),
        1,
        "its registration goes with it"
    );
}

#[test]
fn stop_keeps_failing_closed_when_a_matched_tree_is_still_alive() {
    let (rig, lifecycle) = rig_with_quiesce(
        vec![Some(t0()), Some(t0()), None],
        vec![quiesce_tree("run-tree-1", PID, "work:ended-run-1/att-1")],
        tr::TreeLivenessStatus::AliveMatch,
    );
    seed_open_run(&rig, "ended-run-1");
    seed_tree_pid(&rig, "ended-run-1", PID);

    let error = rig
        .coordinator
        .stop_session("a1", "human:op", Some("p1"), Some(Duration::ZERO), true)
        .expect_err("a live tree may belong to a successor: fail closed");
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert!(
        error
            .message
            .starts_with("runtime attempt is no longer current"),
        "the original flush error is preserved: {}",
        error.message
    );
    assert_eq!(
        lifecycle.close_calls.load(Ordering::SeqCst),
        0,
        "no tree is closed when one may still run"
    );
    assert_eq!(
        lifecycle.deregister_calls.load(Ordering::SeqCst),
        0,
        "and none is deregistered"
    );
}

#[test]
fn idle_stop_of_settled_trees_is_already_ended() {
    // No row and no run at all: the turn settled fully before the stop,
    // leaving only its tree registrations behind.
    let (rig, lifecycle) = rig_with_quiesce(
        vec![None],
        vec![quiesce_tree("session:p1:a1", PID, "work:old-run-1/att-1")],
        tr::TreeLivenessStatus::Dead,
    );

    let answer = rig
        .coordinator
        .stop_session("a1", "human:op", Some("p1"), Some(Duration::ZERO), true)
        .expect("settled trees quiesce as already ended");
    assert_eq!(
        answer_field(&answer, "stopped"),
        Some(JsonValue::Bool(true))
    );
    assert_eq!(
        answer_field(&answer, "reason"),
        Some(JsonValue::String("already_ended".into())),
        "the stop says the turn had ended: {answer:?}"
    );
    assert_eq!(
        lifecycle.close_calls.load(Ordering::SeqCst),
        1,
        "the dead tree is closed exactly once"
    );
    assert_eq!(
        lifecycle.deregister_calls.load(Ordering::SeqCst),
        1,
        "its registration goes with it"
    );
}
