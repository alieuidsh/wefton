//! ACCEPTANCE:

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::{
    activity_event, platform_policy_records as policy, platform_records as records,
    platform_recovery_records as recovery, platform_tree_records as tree,
};
use wefton_execution_ports::{clock::ClockPort, isolation_backend as backend, os_events, process};
use wefton_feature_ports::{
    lifecycle::{LifecycleClaimAcquireRequest, LifecycleService},
    lifecycle_events::LifecycleEvents,
    recovery::RecoveryService,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_lifecycle::relaunch_ledger::{self, RelaunchPolicy};
use wefton_lifecycle::supervisor::{
    self, CoordinatorAdmission, CoordinatorReason, StopIntentReason,
};
use wefton_state_ports::{
    audit::AuditPort,
    credentials::CredentialPort,
    filesystem::FilesystemPort,
    store::{
        AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
        StatePorts, StorePort, StoredRecord, VersionedPatch,
    },
};

type R<T> = Result<T, WeftonError>;

#[derive(Default)]
struct DurableLedgerStore {
    rows: Mutex<BTreeMap<(String, String), StoredRecord>>,
    locks: Mutex<BTreeSet<String>>,
}

struct ScopedLock {
    key: String,
    store: Arc<DurableLedgerStore>,
}

impl Drop for ScopedLock {
    fn drop(&mut self) {
        self.store.locks.lock().unwrap().remove(&self.key);
    }
}

impl AdvisoryLock for ScopedLock {
    fn into_claim(
        self: Box<Self>,
    ) -> Result<
        Box<dyn wefton_state_ports::store::AdvisoryLock + Send>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(self)
    }
    fn touch(&self) -> R<()> {
        Ok(())
    }
    fn release(self: Box<Self>) -> R<()> {
        self.store.locks.lock().unwrap().remove(&self.key);
        Ok(())
    }
}

struct StorePortAdapter(Arc<DurableLedgerStore>);

impl StorePort for StorePortAdapter {
    fn get(&self, collection: &str, id: &str) -> R<Option<StoredRecord>> {
        Ok(self
            .0
            .rows
            .lock()
            .unwrap()
            .get(&(collection.into(), id.into()))
            .cloned())
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> R<Vec<StoredRecord>> {
        Ok(self
            .0
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|((col, _), row)| col == collection && predicate(row))
            .map(|(_, row)| row.clone())
            .collect())
    }
    fn insert(&self, collection: &str, record: &InsertRecord) -> R<DurableCommit<StoredRecord>> {
        let mut rows = self.0.rows.lock().unwrap();
        let key = (collection.into(), record.id.clone());
        if rows.contains_key(&key) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "duplicate".into(),
                details: Default::default(),
            });
        }
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        rows.insert(key, stored.clone());
        Ok(DurableCommit { value: stored })
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> R<Option<StoredRecord>>,
    ) -> R<DurableCommit<StoredRecord>> {
        let mut rows = self.0.rows.lock().unwrap();
        let key = (collection.into(), id.into());
        let current = rows.get_mut(&key).ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "missing".into(),
            details: Default::default(),
        })?;
        if let Some(expected) = expected_version
            && current.version != expected
        {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "version mismatch".into(),
                details: Default::default(),
            });
        }
        if let Some(replaced) = mutator(current)? {
            *current = replaced;
        }
        current.version += 1;
        Ok(DurableCommit {
            value: current.clone(),
        })
    }
    fn update_many(&self, _: &str, _: &[VersionedPatch]) -> R<DurableCommit<Vec<StoredRecord>>> {
        unreachable!()
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
    ) -> R<DurableCommit<bool>> {
        let mut rows = self.0.rows.lock().unwrap();
        let key = (collection.into(), id.into());
        if let Some(expected) = expected_version
            && let Some(row) = rows.get(&key)
            && row.version != expected
        {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "version mismatch".into(),
                details: Default::default(),
            });
        }
        Ok(DurableCommit {
            value: rows.remove(&key).is_some(),
        })
    }
    fn prune(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: bool) -> R<Vec<String>> {
        unreachable!()
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> R<InsertRecord>,
    ) -> R<DurableCommit<Vec<String>>> {
        unreachable!()
    }
    fn commit_audited(&self, _: &[AuditedChange], _: &[AuditObligation]) -> R<DurableCommit<()>> {
        unreachable!()
    }
    fn acquire_file_lock(&self, path: &Path, _: &LockOptions) -> R<Box<dyn AdvisoryLock>> {
        let key = path.to_string_lossy().into_owned();
        if !self.0.locks.lock().unwrap().insert(key.clone()) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "busy".into(),
                details: [("reason".into(), JsonValue::String("lock_timeout".into()))].into(),
            });
        }
        Ok(Box::new(ScopedLock {
            key,
            store: self.0.clone(),
        }))
    }
}

struct LedgerTestState {
    port: StorePortAdapter,
}

impl LedgerTestState {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            port: StorePortAdapter(Arc::new(DurableLedgerStore::default())),
        })
    }
}

impl StatePorts for LedgerTestState {
    fn store(&self) -> &dyn StorePort {
        &self.port
    }
    fn audit(&self) -> &dyn AuditPort {
        unreachable!()
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        unreachable!()
    }
    fn credentials(&self) -> &dyn CredentialPort {
        unreachable!()
    }
    fn project_store(&self, _: &str) -> R<&dyn StorePort> {
        Ok(&self.port)
    }
}

struct MonotonicTestClock {
    now_ms: Arc<AtomicU64>,
    boot: Mutex<String>,
}

impl MonotonicTestClock {
    fn new(start_ms: u64) -> Arc<Self> {
        Arc::new(Self {
            now_ms: Arc::new(AtomicU64::new(start_ms)),
            boot: Mutex::new("boot-hsvc02".into()),
        })
    }
    fn advance(&self, delta_ms: u64) {
        self.now_ms.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

impl ClockPort for MonotonicTestClock {
    fn boot_identity(&self) -> R<String> {
        Ok(self.boot.lock().unwrap().clone())
    }
    fn now(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_millis(self.now_ms.load(Ordering::SeqCst))
    }
    fn sleep(&self, ms: u64) {
        self.advance(ms);
    }
    fn reconcile_clock(&self, _: &policy::OperationClock) -> R<policy::ClockReconcileResult> {
        unreachable!()
    }
    fn elapsed_origin(&self) -> Box<dyn Fn() -> Duration + Send + Sync> {
        let counter = self.now_ms.clone();
        let start = counter.load(Ordering::SeqCst);
        Box::new(move || {
            Duration::from_millis(counter.load(Ordering::SeqCst).saturating_sub(start))
        })
    }
}

struct TrackedProc {
    liveness: Mutex<tree::TreeLivenessStatus>,
    closed: Mutex<Vec<String>>,
}

impl TrackedProc {
    fn new(status: tree::TreeLivenessStatus) -> Arc<Self> {
        Arc::new(Self {
            liveness: Mutex::new(status),
            closed: Mutex::new(Vec::new()),
        })
    }
}

impl process::ProcessPort for TrackedProc {
    fn wait_exit(
        &self,
        _: &tree::ProcessTreeIdentity,
        _: &records::PlatformDeadline,
    ) -> R<Option<process::ChildExit>> {
        unreachable!()
    }
    fn spawn_detached(&self, _: &process::ProcessSpawnRequest) -> R<tree::ProcessTreeIdentity> {
        unreachable!()
    }
    fn spawn(&self, _: &process::ProcessSpawnRequest) -> R<process::ChildHandle> {
        unreachable!()
    }
    fn check_fresh_identity(
        &self,
        request: &tree::TreeLivenessRequest,
    ) -> R<tree::TreeLivenessResult> {
        Ok(tree::TreeLivenessResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: self.liveness.lock().unwrap().clone(),
            evidence: vec![tree::OwnedScopeEvidence {
                owned_scope: request.tree.supervision_ref.clone(),
                evidence_ref: request.tree.mechanism_evidence_ref.clone(),
                observed_at: UNIX_EPOCH,
            }],
            cause: None,
        })
    }
    fn sample_activity(
        &self,
        _: &tree::ProcessTreeIdentity,
    ) -> R<activity_event::ProcessActivitySample> {
        unreachable!()
    }
    fn close_tree(&self, request: &tree::TreeCloseRequest) -> R<tree::TreeCloseResult> {
        self.closed
            .lock()
            .unwrap()
            .push(request.tree.tree_id.clone());
        Ok(tree::TreeCloseResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: tree::TreeCloseStatus::VerifiedDead,
            tree_id: request.tree.tree_id.clone(),
            verified_scopes: vec![request.tree.supervision_ref.clone()],
            unconfirmed_scopes: vec![],
            exit_code: Some(0),
            signal: None,
            pending_operation_id: None,
        })
    }
}

impl backend::IsolationBackend for TrackedProc {
    fn engine_command(&self, _: &[String], _: Duration) -> R<(i32, Vec<u8>, Vec<u8>)> {
        unreachable!()
    }
    fn probe(&self, _: &records::BackendProbeRequest) -> R<records::BackendProbeResult> {
        unreachable!()
    }
    fn spawn(&self, _: &records::BackendSpawnRequest) -> records::BackendLaunchResult {
        unreachable!()
    }
    fn network_apply(&self, _: &records::NetworkApplyRequest) -> R<backend::NetworkApplyResult> {
        unreachable!()
    }
    fn exec_bounded(&self, _: &records::BoundedExecRequest) -> R<backend::BoundedExecResult> {
        unreachable!()
    }
    fn run_check(
        &self,
        _: &backend::CheckExecutionRequest,
        _: &dyn ClockPort,
        _: &dyn Fn() -> R<bool>,
        _: &mut backend::CheckOutputCallback<'_>,
    ) -> R<backend::CheckExecutionResult> {
        unreachable!()
    }
    fn engine_command_tail(&self, _: &[String], _: Duration, _: usize) -> R<(i32, Vec<u8>, bool)> {
        unreachable!()
    }
}

struct DurableRecovery;

impl RecoveryService for DurableRecovery {
    fn flush(&self, request: &recovery::RecoveryFlushRequest) -> R<recovery::RecoveryFlushResult> {
        Ok(recovery::RecoveryFlushResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status: recovery::RecoveryFlushStatus::Durable,
            flush_id: format!("flush-{}", request.event_id),
            committed_revisions: vec![],
            pending_operation_ids: vec![],
            unconfirmed_tree_ids: vec![],
            completed_at: Some(UNIX_EPOCH),
        })
    }
    fn reconcile(
        &self,
        _: &recovery::RecoveryReconcileRequest,
    ) -> R<recovery::RecoveryReconcileResult> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "session recovery deferred".into(),
            details: [(
                "reason".into(),
                JsonValue::String("session_recovery_not_in_first_release".into()),
            )]
            .into(),
        })
    }
}

struct ScriptedOsEvents {
    events: Vec<recovery::LifecycleEvent>,
}

impl os_events::OsEventSource for ScriptedOsEvents {
    fn observe_clock(&self, clock: &policy::OperationClock) -> R<policy::OperationClock> {
        Ok(clock.clone())
    }
    fn run(
        &self,
        _: &records::PlatformScope,
        _: &records::PlatformDeadline,
        on_event: &mut dyn FnMut(recovery::LifecycleEvent),
    ) -> R<()> {
        for event in &self.events {
            on_event(event.clone());
        }
        Ok(())
    }
}

fn scope() -> records::PlatformScope {
    records::PlatformScope {
        os: "linux".into(),
        user_identity: "u1".into(),
        data_dir_identity: "d1".into(),
        project_id: Some("proj-2".into()),
    }
}

fn attempt(id: &str, started_ms: u64, epoch: u64) -> recovery::RelaunchAttemptRecord {
    recovery::RelaunchAttemptRecord {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: format!("req-{id}"),
        scope: scope(),
        reason_code: "crash_relaunch".into(),
        attempt_id: id.into(),
        started_at_utc: UNIX_EPOCH + Duration::from_millis(started_ms),
        boot_identity: "boot-hsvc02".into(),
        owner_epoch: epoch,
        admission_status: recovery::RelaunchAdmissionStatus::Unconfirmed,
        ledger_revision: 0,
    }
}

fn claim_for(epoch: u64) -> tree::LifecycleClaim {
    tree::LifecycleClaim {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-claim".into(),
        scope: scope(),
        reason_code: "relaunch".into(),
        data_dir_identity: "d1".into(),
        owner_identity: "sup-1".into(),
        owner_epoch: epoch,
        fencing_revision: 1,
        resource_identity: "host-svc".into(),
        claim_ref: "i04-host-1".into(),
    }
}

fn clock_ok() -> policy::ClockReconcileResult {
    policy::ClockReconcileResult {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-clk".into(),
        scope: scope(),
        reason_code: "clock".into(),
        status: policy::ClockReconcileStatus::WithinDeadline,
        remaining_ms: 5_000,
        elapsed_awake_ms: 0,
        elapsed_suspend_ms: 0,
        clock_evidence: records::ClockEvidence::Verified,
        evidence_ref: None,
    }
}

fn make_supervisor(
    state: Arc<LedgerTestState>,
    clock: Arc<MonotonicTestClock>,
    proc_port: Arc<TrackedProc>,
) -> (supervisor::Supervisor, Arc<relaunch_ledger::RelaunchLedger>) {
    let graph = wefton_feature_ports::compose::service_graph(64).unwrap();
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let ledger = Arc::new(relaunch_ledger::relaunch_ledger(state.clone(), clock));
    let sup = supervisor::supervisor(
        state,
        proc_port.clone(),
        proc_port,
        handles.clone(),
        Arc::new(DurableRecovery),
        handles,
        ledger.clone(),
    );
    (sup, ledger)
}

#[test]
fn acceptance_relaunch_policy_spacing_window_cap_and_clock_fail_closed() {
    let policy = RelaunchPolicy {
        count: 3,
        window_ms: 600_000,
        spacing_ms: 10_000,
    };
    let clk = clock_ok();
    let mut history = Vec::new();

    // First attempt admitted.
    let a1 = attempt("a1", 100_000, 1);
    assert_eq!(
        relaunch_ledger::evaluate_admission(&policy, &history, &a1, &clk),
        recovery::RelaunchAdmissionStatus::Admitted
    );
    let mut a1_done = a1.clone();
    a1_done.admission_status = recovery::RelaunchAdmissionStatus::Admitted;
    history.push(a1_done);

    // Within spacing (5s < 10s) -> Ineligible.
    let too_soon = attempt("a2-soon", 105_000, 1);
    assert_eq!(
        relaunch_ledger::evaluate_admission(&policy, &history, &too_soon, &clk),
        recovery::RelaunchAdmissionStatus::Ineligible
    );

    // At 10s spacing -> Admitted (2nd), then 3rd at +20s -> Admitted, then 4th within 600s -> Exhausted!
    for (id, t) in [("a2", 110_000), ("a3", 120_000)] {
        let mut rec = attempt(id, t, 1);
        assert_eq!(
            relaunch_ledger::evaluate_admission(&policy, &history, &rec, &clk),
            recovery::RelaunchAdmissionStatus::Admitted
        );
        rec.admission_status = recovery::RelaunchAdmissionStatus::Admitted;
        history.push(rec);
    }
    let a4 = attempt("a4", 130_000, 1);
    assert_eq!(
        relaunch_ledger::evaluate_admission(&policy, &history, &a4, &clk),
        recovery::RelaunchAdmissionStatus::Exhausted
    );

    // After window slides past 600s -> Admitted again!
    let a5 = attempt("a5", 750_000, 1);
    assert_eq!(
        relaunch_ledger::evaluate_admission(&policy, &history, &a5, &clk),
        recovery::RelaunchAdmissionStatus::Admitted
    );

    // Unconfirmed clock fails closed.
    let mut bad_clk = clk.clone();
    bad_clk.clock_evidence = records::ClockEvidence::Unconfirmed;
    assert_eq!(
        relaunch_ledger::evaluate_admission(&policy, &[], &a1, &bad_clk),
        recovery::RelaunchAdmissionStatus::ClockUnconfirmed
    );

    // Duplicate attempt_id is Ineligible; clock regression before prior attempt is ClockUnconfirmed.
    assert_eq!(
        relaunch_ledger::evaluate_admission(&policy, &history, &a1, &clk),
        recovery::RelaunchAdmissionStatus::Ineligible
    );
    let regressed = attempt("a-regressed", 50_000, 1);
    assert_eq!(
        relaunch_ledger::evaluate_admission(&policy, &history, &regressed, &clk),
        recovery::RelaunchAdmissionStatus::ClockUnconfirmed
    );
}

#[test]
fn acceptance_durable_relaunch_ledger_blocks_on_stop_intent_and_exhaustion() {
    let state = LedgerTestState::new();
    let clock = MonotonicTestClock::new(100_000);
    let proc_port = TrackedProc::new(tree::TreeLivenessStatus::AliveMatch);
    let (sup, ledger) = make_supervisor(state, clock.clone(), proc_port);
    let claim = claim_for(1);

    assert!(
        relaunch_ledger::attempts(&ledger, &scope())
            .unwrap()
            .is_empty()
    );

    // Admit 3 spaced relaunches durably, advancing the clock with each attempt.
    for idx in 0u64..3 {
        if idx > 0 {
            clock.advance(15_000);
        }
        let rec = attempt(&format!("rel-{idx}"), 100_000 + idx * 15_000, 1);
        let res = relaunch_ledger::admit(&ledger, &rec, &claim).unwrap();
        assert_eq!(res.status, recovery::RelaunchAdmissionStatus::Admitted);
        assert_eq!(res.record.unwrap().ledger_revision, idx + 1);
    }
    assert_eq!(
        relaunch_ledger::attempts(&ledger, &scope()).unwrap().len(),
        3
    );

    // 4th within 600s window is Exhausted.
    clock.advance(15_000);
    let fourth = attempt("rel-3", 145_000, 1);
    let res4 = relaunch_ledger::admit(&ledger, &fourth, &claim).unwrap();
    assert_eq!(res4.status, recovery::RelaunchAdmissionStatus::Exhausted);
    assert_eq!(
        supervisor::request_coordinator(&sup, &scope(), CoordinatorReason::WorkArrival).unwrap(),
        CoordinatorAdmission::Exhausted
    );

    // Advance past 600s window, persist stop intent -> WorkArrival and admit must be Ineligible.
    clock.advance(700_000);
    supervisor::persist_stop_intent(&sup, &scope(), StopIntentReason::UserPause).unwrap();
    let blocked =
        relaunch_ledger::admit(&ledger, &attempt("rel-paused", 845_000, 1), &claim).unwrap();
    assert_eq!(
        blocked.status,
        recovery::RelaunchAdmissionStatus::Ineligible
    );
    assert_eq!(
        supervisor::request_coordinator(&sup, &scope(), CoordinatorReason::WorkArrival).unwrap(),
        CoordinatorAdmission::Ineligible
    );

    // Resume clears stop intent -> coordinator and relaunch admit succeed again.
    supervisor::resume_intent(&sup, &scope()).unwrap();
    let resumed =
        relaunch_ledger::admit(&ledger, &attempt("rel-resumed", 845_000, 1), &claim).unwrap();
    assert_eq!(resumed.status, recovery::RelaunchAdmissionStatus::Admitted);
}

#[test]
fn acceptance_supervisor_events_run_loop_and_dead_tree_recovery() {
    let state = LedgerTestState::new();
    let clock = MonotonicTestClock::new(200_000);
    let proc_port = TrackedProc::new(tree::TreeLivenessStatus::Dead);
    let (sup, _) = make_supervisor(state, clock.clone(), proc_port.clone());

    let claim = sup
        .acquire_claim(&LifecycleClaimAcquireRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "req-sup-claim".into(),
            scope: scope(),
            reason_code: "supervisor".into(),
            operation_id: "op-sup-claim".into(),
            requester_identity: "sup-owner".into(),
            deadline: records::PlatformDeadline {
                operation_id: "op-sup-claim".into(),
                phase: "acquire".into(),
                remaining_ms: 5_000,
                absolute_not_after_utc: None,
                clock_evidence: records::ClockEvidence::Verified,
            },
            data_dir_identity: "d1".into(),
            owner_identity: "sup-owner".into(),
            owner_epoch: 1,
            expected_fencing_revision: 0,
            resource_identity: "host-supervisor".into(),
        })
        .unwrap()
        .claim
        .unwrap();

    let owner_tree = tree::ProcessTreeIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-owner".into(),
        scope: scope(),
        reason_code: "supervisor".into(),
        tree_id: "supervisor:proj-2".into(),
        work_identity_ref: "work-sup".into(),
        owner_epoch: 1,
        boot_identity: "boot-hsvc02".into(),
        root_pid: 4242,
        root_start_identity: "start-4242".into(),
        supervision_ref: "pg-4242".into(),
        supervision_mechanism: tree::SupervisionMechanism::ProcessGroup,
        assignment_status: tree::AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: "ev-4242".into(),
        lifecycle_claim_ref: claim.claim_ref.clone(),
        backend_invocation_id: "inv-sup".into(),
        launch_version_ref: "v1".into(),
        created_at: clock.now(),
        last_verified_at: clock.now(),
    };

    // Duplicate & stale event dispatch handling.
    let ev1 = recovery::LifecycleEvent {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-ev1".into(),
        scope: scope(),
        reason_code: "app_failure".into(),
        event_id: "ev-1".into(),
        event_sequence: 10,
        boot_identity: "boot-hsvc02".into(),
        login_session_identity: "login-1".into(),
        event: recovery::LifecycleEventKind::AppFailure,
        observed_at: clock.now(),
        notice_deadline: None,
        clock_evidence: records::ClockEvidence::Verified,
        stop_intent_revision: 0,
        relaunch_attempt_ledger_ref: None,
    };
    let d1 = sup.dispatch_event(&ev1).unwrap();
    assert_eq!(d1.status, recovery::LifecycleEventStatus::Accepted);
    assert_eq!(d1.next_phase, recovery::LifecycleNextPhase::Flush);
    let dup = sup.dispatch_event(&ev1).unwrap();
    assert_eq!(dup.status, recovery::LifecycleEventStatus::Duplicate);
    let mut stale = ev1.clone();
    stale.event_id = "ev-old".into();
    stale.event_sequence = 5;
    assert_eq!(
        sup.dispatch_event(&stale).unwrap().status,
        recovery::LifecycleEventStatus::Stale
    );

    // run_supervisor registers owner, handles ShutdownNotice -> quiesce closes tree, and exits clean.
    let ev2 = recovery::LifecycleEvent {
        event_id: "ev-2".into(),
        event_sequence: 11,
        event: recovery::LifecycleEventKind::ShutdownNotice,
        ..ev1
    };
    let source = ScriptedOsEvents { events: vec![ev2] };
    supervisor::run_supervisor(&sup, Path::new("/tmp/hsvc02"), &source, &owner_tree).unwrap();
    assert!(
        proc_port
            .closed
            .lock()
            .unwrap()
            .contains(&"supervisor:proj-2".to_string())
    );
    assert!(sup.list_registered_trees(&scope()).unwrap().is_empty());

    // Dead-tree recovery prunes confirmed-dead registered trees via supervisor::recover().
    sup.register_tree(&owner_tree).unwrap();
    let rec_req = recovery::RecoveryReconcileRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-recover-dead".into(),
        scope: scope(),
        reason_code: "resume".into(),
        recovery_id: "rec-dead-1".into(),
        event_id: "ev-rec-1".into(),
        owner_epoch: 1,
        work_ids: vec![owner_tree.work_identity_ref.clone()],
        checkpoint_revision: 0,
        stop_intent_revision: 0,
        deadline: records::PlatformDeadline {
            operation_id: "op-rec-dead".into(),
            phase: "reconcile".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: records::ClockEvidence::Verified,
        },
        cancel_ref: "cancel-rec-dead".into(),
    };
    let rec_out = supervisor::recover(&sup, &rec_req).unwrap();
    assert_eq!(rec_out.status, recovery::RecoveryReconcileStatus::Pending);
    assert_eq!(rec_out.items.len(), 1);
    assert_eq!(
        rec_out.items[0].effect_evidence,
        recovery::EffectEvidence::Unknown
    );
    assert!(rec_out.items[0].disposition.is_none());
    assert!(
        rec_out
            .items
            .iter()
            .any(|i| i.reason_code == "tree_dead_pruned")
    );
    assert!(sup.list_registered_trees(&scope()).unwrap().is_empty());

    // Supervisor::admit_relaunch enforces held claim ownership (passes while claim held,
    // rejects wrong epoch, and fails after the claim is released).
    let admitted = sup
        .admit_relaunch(&attempt("sup-rel-1", 200_000, 1))
        .unwrap();
    assert_eq!(admitted.status, recovery::RelaunchAdmissionStatus::Admitted);
    let wrong_epoch = sup
        .admit_relaunch(&attempt("sup-rel-wrong-epoch", 220_000, 99))
        .unwrap_err();
    assert_eq!(wrong_epoch.code, ErrorCode::Forbidden);
    let rel_res = sup
        .release_claim(&crate::host_svc_01_support::release_req(&claim))
        .unwrap();
    assert_eq!(rel_res.status, tree::LifecycleClaimStatus::Released);
    let after_release = sup
        .admit_relaunch(&attempt("sup-rel-after-release", 240_000, 1))
        .unwrap_err();
    assert_eq!(after_release.code, ErrorCode::Forbidden);
}
