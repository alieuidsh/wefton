//! FIXSTOP S1-S4 regression tests: stop must close the newest attempt with
//! the isolation row's runtime id (S1), must never remove a successor row or
//! tree (S2), must consult the tree registry before reporting idle (S3), and
//! must keep the tree row when the runtime close is unconfirmed (S4).
//!
//! Each test enters through the production `SessionService::stop_session`
//! handler on the shared stop rig, the same handler the installed
//! `wefton session stop` dispatch calls.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_recovery_records::{
    RecoveryFlushRequest, RecoveryFlushResult, RecoveryFlushStatus,
};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, LifecycleClaim, LifecycleClaimResult, LifecycleClaimStatus,
    ProcessTreeIdentity, SupervisionMechanism, TreeCloseRequest, TreeCloseResult, TreeCloseStatus,
    TreeLivenessRequest, TreeLivenessResult, TreeLivenessStatus, TreeRegistrationResult,
    TreeRegistrationStatus, WorkIdentity,
};
use wefton_contracts::turn_contract::{CleanupStatus, CloseResult};

use super::super::host_retained::LifecycleSessionGuard;
use wefton_feature_ports::lifecycle::{
    LifecycleClaimAcquireRequest, LifecycleClaimReleaseRequest, LifecycleService,
};
use wefton_feature_ports::messages::MessageRecovery;
use wefton_feature_ports::sessions::SessionService;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord};

use super::super::host_stop_tests;

type R<T> = Result<T, WeftonError>;

fn fixstop_scope() -> PlatformScope {
    PlatformScope {
        os: "linux".into(),
        user_identity: "stop-rig-user".into(),
        data_dir_identity: "stop-rig-data-dir".into(),
        project_id: Some("p1".into()),
    }
}

fn fnv1a_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn fixstop_tree(run_id: &str, attempt_id: &str, agent_id: &str, pid: u32) -> ProcessTreeIdentity {
    let tree_id = format!("process-group:boot-fixstop:{pid}:ticks-{pid}");
    let resource = format!("session:p1:{agent_id}");
    ProcessTreeIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: format!("spawn:boot-fixstop:{pid}"),
        scope: fixstop_scope(),
        reason_code: "spawn".into(),
        tree_id: tree_id.clone(),
        work_identity_ref: format!("work:{run_id}/{attempt_id}"),
        owner_epoch: 1,
        boot_identity: "boot-fixstop".into(),
        root_pid: pid,
        root_start_identity: format!("ticks-{pid}"),
        supervision_ref: tree_id.clone(),
        supervision_mechanism: SupervisionMechanism::ProcessGroup,
        assignment_status: AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: tree_id,
        lifecycle_claim_ref: format!("i04-{}-1", fnv1a_hex(&resource)),
        backend_invocation_id: String::new(),
        launch_version_ref: String::new(),
        created_at: UNIX_EPOCH,
        last_verified_at: UNIX_EPOCH,
    }
}

/// A probe that runs inside one registry listing, so a test can land a
/// successor between the stop's row check and its scan.
type ListHook = Box<dyn FnOnce() + Send>;

struct TrackingLifecycle {
    trees: Mutex<Vec<ProcessTreeIdentity>>,
    closed: Mutex<Vec<String>>,
    deregistered: Mutex<Vec<String>>,
    released: Mutex<Vec<String>>,
    list_hooks: Mutex<VecDeque<ListHook>>,
    live: Mutex<Vec<String>>,
    liveness_broken: Mutex<Vec<String>>,
    liveness_mismatched: Mutex<Vec<String>>,
    liveness_unconfirmed: Mutex<Vec<String>>,
    liveness_cause: Mutex<BTreeMap<String, String>>,
}

impl LifecycleService for TrackingLifecycle {
    fn stop_intent_revision(&self, _: &PlatformScope) -> R<u64> {
        Ok(0)
    }
    fn list_registered_trees(&self, _: &PlatformScope) -> R<Vec<ProcessTreeIdentity>> {
        if let Some(hook) = self.list_hooks.lock().unwrap().pop_front() {
            hook();
        }
        Ok(self.trees.lock().unwrap().clone())
    }
    fn current_claim_epoch(&self, _: &PlatformScope, _: &str) -> R<u64> {
        Ok(0)
    }
    fn register_tree(&self, tree: &ProcessTreeIdentity) -> R<TreeRegistrationResult> {
        self.trees.lock().unwrap().push(tree.clone());
        Ok(TreeRegistrationResult {
            interface_revision: tree.interface_revision.clone(),
            schema_version: tree.schema_version,
            request_id: tree.request_id.clone(),
            scope: tree.scope.clone(),
            reason_code: tree.reason_code.clone(),
            status: TreeRegistrationStatus::Registered,
            tree: Some(tree.clone()),
        })
    }
    fn deregister_tree(&self, tree: &ProcessTreeIdentity) -> R<bool> {
        self.deregistered.lock().unwrap().push(tree.tree_id.clone());
        let mut trees = self.trees.lock().unwrap();
        let before = trees.len();
        trees.retain(|t| t.tree_id != tree.tree_id);
        Ok(trees.len() != before)
    }
    fn acquire_claim(&self, req: &LifecycleClaimAcquireRequest) -> R<LifecycleClaimResult> {
        Ok(LifecycleClaimResult {
            interface_revision: req.interface_revision.clone(),
            schema_version: req.schema_version,
            request_id: req.request_id.clone(),
            scope: req.scope.clone(),
            reason_code: req.reason_code.clone(),
            status: LifecycleClaimStatus::Acquired,
            claim: Some(LifecycleClaim {
                interface_revision: req.interface_revision.clone(),
                schema_version: req.schema_version,
                request_id: req.request_id.clone(),
                scope: req.scope.clone(),
                reason_code: req.reason_code.clone(),
                data_dir_identity: req.data_dir_identity.clone(),
                owner_identity: req.owner_identity.clone(),
                owner_epoch: req.owner_epoch,
                fencing_revision: req.expected_fencing_revision + 1,
                resource_identity: req.resource_identity.clone(),
                claim_ref: format!("i04-{}-1", fnv1a_hex(&req.resource_identity)),
            }),
        })
    }
    fn release_claim(&self, req: &LifecycleClaimReleaseRequest) -> R<LifecycleClaimResult> {
        self.released.lock().unwrap().push(req.claim_ref.clone());
        Ok(LifecycleClaimResult {
            interface_revision: req.interface_revision.clone(),
            schema_version: req.schema_version,
            request_id: req.request_id.clone(),
            scope: req.scope.clone(),
            reason_code: req.reason_code.clone(),
            status: LifecycleClaimStatus::Released,
            claim: None,
        })
    }
    fn close(&self, req: &TreeCloseRequest) -> R<TreeCloseResult> {
        self.closed.lock().unwrap().push(req.tree.tree_id.clone());
        Ok(TreeCloseResult {
            interface_revision: req.interface_revision.clone(),
            schema_version: req.schema_version,
            request_id: req.request_id.clone(),
            scope: req.scope.clone(),
            reason_code: req.reason_code.clone(),
            status: TreeCloseStatus::VerifiedDead,
            tree_id: req.tree.tree_id.clone(),
            verified_scopes: vec![req.tree.supervision_ref.clone()],
            unconfirmed_scopes: vec![],
            exit_code: Some(0),
            signal: None,
            pending_operation_id: None,
        })
    }
    fn liveness(&self, req: &TreeLivenessRequest) -> R<TreeLivenessResult> {
        if self
            .liveness_broken
            .lock()
            .unwrap()
            .contains(&req.tree.tree_id)
        {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "liveness probe failed".into(),
                details: BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("probe_transport_failed".into()),
                )]),
            });
        }
        let status = if self
            .liveness_mismatched
            .lock()
            .unwrap()
            .contains(&req.tree.tree_id)
        {
            TreeLivenessStatus::IdentityMismatch
        } else if self
            .liveness_unconfirmed
            .lock()
            .unwrap()
            .contains(&req.tree.tree_id)
        {
            TreeLivenessStatus::Unconfirmed
        } else if self.live.lock().unwrap().contains(&req.tree.tree_id) {
            TreeLivenessStatus::AliveMatch
        } else {
            TreeLivenessStatus::Dead
        };
        Ok(TreeLivenessResult {
            interface_revision: req.interface_revision.clone(),
            schema_version: req.schema_version,
            request_id: req.request_id.clone(),
            scope: req.scope.clone(),
            reason_code: req.reason_code.clone(),
            status,
            evidence: vec![],
            cause: self
                .liveness_cause
                .lock()
                .unwrap()
                .get(&req.tree.tree_id)
                .cloned(),
        })
    }
}

struct OkFlushMessages;

impl MessageRecovery for OkFlushMessages {
    fn flush_journal(&self, req: &RecoveryFlushRequest) -> R<RecoveryFlushResult> {
        Ok(RecoveryFlushResult {
            interface_revision: req.interface_revision.clone(),
            schema_version: req.schema_version,
            request_id: req.request_id.clone(),
            scope: req.scope.clone(),
            reason_code: req.reason_code.clone(),
            status: RecoveryFlushStatus::Durable,
            flush_id: format!("flush-{}", req.event_id),
            committed_revisions: vec![],
            pending_operation_ids: vec![],
            unconfirmed_tree_ids: vec![],
            completed_at: None,
        })
    }
    fn settle_message(&self, _: &str) -> R<wefton_feature_ports::messages::SettlementResult> {
        unreachable!()
    }
    fn stage_reply(
        &self,
        _: &wefton_feature_ports::messages::ReplySettlement,
    ) -> R<wefton_feature_ports::messages::SettlementResult> {
        unreachable!()
    }
    fn settle_reply(
        &self,
        _: &wefton_feature_ports::messages::ReplySettlement,
    ) -> R<wefton_feature_ports::messages::SettlementResult> {
        unreachable!()
    }
}

struct FixstopClock;

impl wefton_execution_ports::clock::ClockPort for FixstopClock {
    fn boot_identity(&self) -> R<String> {
        Ok("boot-fixstop-verified".into())
    }
    fn now(&self) -> std::time::SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_800_000_000)
    }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> R<wefton_contracts::platform_policy_records::ClockReconcileResult> {
        unreachable!()
    }
}

fn seed_open_run_record(rig: &host_stop_tests::StopRig, run_id: &str) {
    let ids = super::super::host_run_record::RunIds {
        account_label: None,
        project_id: "p1".into(),
        agent_id: "a1".into(),
        run_id: run_id.into(),
        session_id: format!("{run_id}-session"),
        attempt_id: format!("{run_id}-attempt"),
        runtime_id: "openai.codex".into(),
        model: None,
        effort: None,
        task_ids: Vec::new(),
        runtime_labels: Default::default(),
    };
    super::super::host_run_record::record_open(
        &rig.store,
        &ids,
        "2026-12-18T00:00:00.000Z",
        super::super::host_run_record::OpenAction::Open,
        None,
        Ok("runtime-live"),
    )
    .unwrap();
}

fn fixstop_work() -> WorkIdentity {
    WorkIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-fixstop".into(),
        scope: fixstop_scope(),
        reason_code: "session_run".into(),
        project_id: "p1".into(),
        agent_id: "a1".into(),
        run_id: "run-s4".into(),
        session_id: "s-s4".into(),
        turn_id: Some("t-s4".into()),
        attempt_id: "att-s4".into(),
        request_message_ids: vec!["m-s4".into()],
        task_ids: vec![],
        runtime_id: "runtime.r".into(),
        mode: "agent".into(),
        context_identity_ref: "ctx".into(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    }
}

fn fixstop_deadline() -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "op-fixstop".into(),
        phase: "run".into(),
        remaining_ms: 5_000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Verified,
    }
}

fn fixstop_close(cleanup: CleanupStatus) -> CloseResult {
    CloseResult {
        runtime_session_id: "rs-s4".into(),
        cleanup,
        reason: Some("drain".into()),
    }
}

fn rig_with_trees(
    trees: Vec<ProcessTreeIdentity>,
) -> (host_stop_tests::StopRig, Arc<TrackingLifecycle>) {
    let mut rig = host_stop_tests::rig_for_r2(vec![None]);
    let lc = Arc::new(TrackingLifecycle {
        trees: Mutex::new(trees),
        closed: Mutex::new(Vec::new()),
        deregistered: Mutex::new(Vec::new()),
        released: Mutex::new(Vec::new()),
        list_hooks: Mutex::new(VecDeque::new()),
        live: Mutex::new(Vec::new()),
        liveness_broken: Mutex::new(Vec::new()),
        liveness_mismatched: Mutex::new(Vec::new()),
        liveness_unconfirmed: Mutex::new(Vec::new()),
        liveness_cause: Mutex::new(BTreeMap::new()),
    });
    rig.coordinator._clock = Arc::new(FixstopClock);
    rig.coordinator._lifecycle = lc.clone();
    rig.coordinator._messages = Arc::new(OkFlushMessages);
    (rig, lc)
}

const T0_MS: u64 = 1_700_000_000_000;
const RUN_RECORD_COLLECTION: &str = "host-run-records";

fn unsigned(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn row_key(session_id: &str, attempt_id: &str, kind: &str) -> String {
    format!(
        "r-{}-{}-{kind}",
        wefton_foundation::sha256_hex(session_id.as_bytes()),
        wefton_foundation::sha256_hex(attempt_id.as_bytes())
    )
}

fn seed_running_row(
    rig: &host_stop_tests::StopRig,
    run_id: &str,
    pid: u32,
    started_ms: Option<u64>,
) {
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
            "runner-running",
            &InsertRecord {
                id: "p1:a1".into(),
                fields,
            },
        )
        .unwrap();
}

fn push_list_hooks(lc: &Arc<TrackingLifecycle>, hooks: Vec<ListHook>) {
    lc.list_hooks.lock().unwrap().extend(hooks);
}

/// A successor run replaces the running row with a real delete+insert (the
/// version restarts at 1, like production), landing while the stop scans
/// the registry after its row check.
fn successor_swap_hook(rig: &host_stop_tests::StopRig) -> ListHook {
    let store = rig.store.clone();
    Box::new(move || {
        if let Some(old) = store.get("runner-running", "p1:a1").unwrap() {
            store
                .delete("runner-running", "p1:a1", Some(old.version))
                .unwrap();
        }
        store
            .insert(
                "runner-running",
                &InsertRecord {
                    id: "p1:a1".into(),
                    fields: BTreeMap::from([
                        ("project_id".into(), JsonValue::String("p1".into())),
                        ("agent_id".into(), JsonValue::String("a1".into())),
                        ("pid".into(), unsigned(9999)),
                        ("process_started_at".into(), unsigned(T0_MS + 60_000)),
                        ("run_id".into(), JsonValue::String("run-b".into())),
                    ]),
                },
            )
            .unwrap();
    })
}

/// An open run whose latest attempt row carries no session/attempt ids, so
/// the run reads as running but the close finds nothing to write to.
fn seed_unclosable_open_run(rig: &host_stop_tests::StopRig, run_id: &str, pid: u32) {
    rig.store
        .insert(
            RUN_RECORD_COLLECTION,
            &InsertRecord {
                id: format!("r-unclosable-{run_id}"),
                fields: BTreeMap::from([
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("agentId".into(), JsonValue::String("a1".into())),
                    ("runId".into(), JsonValue::String(run_id.into())),
                    (
                        "at".into(),
                        JsonValue::String("2026-12-18T00:00:00.000Z".into()),
                    ),
                    (
                        "kind".into(),
                        JsonValue::String("owned-process-tree".into()),
                    ),
                    ("action".into(), JsonValue::String("open_runtime".into())),
                    ("result".into(), JsonValue::String("unverified".into())),
                    ("rootPid".into(), unsigned(u64::from(pid))),
                ]),
            },
        )
        .unwrap();
}

fn assert_ownership_refused(error: &WeftonError) {
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("session_stop_ownership_changed".into())),
        "stable reason code"
    );
}

fn assert_still_running_refused(error: &WeftonError) {
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("session_stop_still_running".into())),
        "stable reason code"
    );
    assert!(
        error.message.contains("still running") && error.message.contains("仍有處理程序在執行"),
        "still-running refusal stays bilingual: {}",
        error.message
    );
}

fn assert_liveness_unknown_refused(error: &WeftonError) {
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("session_stop_liveness_unknown".into())),
        "stable reason code"
    );
    assert!(
        error.message.contains("could not read the liveness") && error.message.contains("無法讀取"),
        "liveness-unknown refusal stays bilingual: {}",
        error.message
    );
    assert!(
        matches!(error.details.get("cause"), Some(JsonValue::String(_))),
        "the probe failure cause stays in the details: {error:?}"
    );
}

fn assert_successor_tree_untouched(lc: &Arc<TrackingLifecycle>) {
    assert!(
        lc.closed.lock().unwrap().is_empty(),
        "no tree is closed once the successor is seen"
    );
    let trees = lc.trees.lock().unwrap();
    assert_eq!(trees.len(), 1, "the successor tree stays registered");
    assert_eq!(trees[0].root_pid, 9999);
}

/// Mark every currently registered tree as alive for the liveness probe, so
/// a test can put a live successor in the registration-before-row window.
fn mark_all_live(lc: &Arc<TrackingLifecycle>) {
    let ids: Vec<String> = lc
        .trees
        .lock()
        .unwrap()
        .iter()
        .map(|tree| tree.tree_id.clone())
        .collect();
    lc.live.lock().unwrap().extend(ids);
}

/// Mark every registered tree so its liveness probe fails, so a test can
/// cover the unreadable-liveness refusal.
fn mark_all_liveness_broken(lc: &Arc<TrackingLifecycle>) {
    let ids: Vec<String> = lc
        .trees
        .lock()
        .unwrap()
        .iter()
        .map(|tree| tree.tree_id.clone())
        .collect();
    lc.liveness_broken.lock().unwrap().extend(ids);
}

/// Mark every registered tree as belonging to a different session, so a
/// test can cover the really-changed refusal inside the liveness loop.
fn mark_all_mismatched(lc: &Arc<TrackingLifecycle>) {
    let ids: Vec<String> = lc
        .trees
        .lock()
        .unwrap()
        .iter()
        .map(|tree| tree.tree_id.clone())
        .collect();
    lc.liveness_mismatched.lock().unwrap().extend(ids);
}

/// Mark every registered tree as unconfirmed carrying the supervisor's
/// cause text, so a test can cover the cause travelling into the refusal.
fn mark_all_unconfirmed_with_cause(lc: &Arc<TrackingLifecycle>, cause: &str) {
    let ids: Vec<String> = lc
        .trees
        .lock()
        .unwrap()
        .iter()
        .map(|tree| tree.tree_id.clone())
        .collect();
    lc.liveness_unconfirmed.lock().unwrap().extend(ids.clone());
    lc.liveness_cause
        .lock()
        .unwrap()
        .extend(ids.into_iter().map(|id| (id, cause.to_owned())));
}

/// One attempt's isolation + owned-process-tree rows in production shape: an
/// unverified process-group tree whose isolation row carries the runtime's
/// own session id.
fn seed_attempt(
    rig: &host_stop_tests::StopRig,
    session_id: &str,
    attempt_id: &str,
    at: &str,
    runtime_session_id: &str,
    pid: u32,
) {
    let base = || {
        BTreeMap::from([
            ("projectId".into(), JsonValue::String("p1".into())),
            ("agentId".into(), JsonValue::String("a1".into())),
            ("runId".into(), JsonValue::String("run-s1".into())),
            ("sessionId".into(), JsonValue::String(session_id.into())),
            ("attemptId".into(), JsonValue::String(attempt_id.into())),
            ("runtimeId".into(), JsonValue::String("openai.codex".into())),
            ("at".into(), JsonValue::String(at.into())),
        ])
    };
    let tree_id = format!("process-group:boot-s1:{pid}:ticks-{pid}");
    let mut isolation = base();
    isolation.insert("kind".into(), JsonValue::String("isolation".into()));
    isolation.insert("action".into(), JsonValue::String("open_runtime".into()));
    isolation.insert("result".into(), JsonValue::String("started".into()));
    isolation.insert("reason".into(), JsonValue::String("none".into()));
    isolation.insert(
        "runtimeSessionId".into(),
        JsonValue::String(runtime_session_id.into()),
    );
    let mut owned = base();
    owned.insert(
        "kind".into(),
        JsonValue::String("owned-process-tree".into()),
    );
    owned.insert("action".into(), JsonValue::String("open_runtime".into()));
    owned.insert("result".into(), JsonValue::String("unverified".into()));
    owned.insert(
        "reason".into(),
        JsonValue::String("assignment_notapplicable".into()),
    );
    owned.insert("treeId".into(), JsonValue::String(tree_id.clone()));
    owned.insert("rootPid".into(), unsigned(u64::from(pid)));
    owned.insert("supervisionRef".into(), JsonValue::String(tree_id.clone()));
    owned.insert(
        "supervisionMechanism".into(),
        JsonValue::String("processgroup".into()),
    );
    owned.insert(
        "assignmentStatus".into(),
        JsonValue::String(AssignmentStatus::NotApplicable.as_str().into()),
    );
    for (kind, fields) in [("isolation", isolation), ("owned-process-tree", owned)] {
        rig.store
            .insert(
                RUN_RECORD_COLLECTION,
                &InsertRecord {
                    id: row_key(session_id, attempt_id, kind),
                    fields,
                },
            )
            .unwrap();
    }
}

fn cleanup_attempts(rig: &host_stop_tests::StopRig, run_id: &str) -> Vec<String> {
    let mut attempts: Vec<String> = rig
        .store
        .list(RUN_RECORD_COLLECTION, &|row| {
            matches!(row.fields.get("runId"), Some(JsonValue::String(id)) if id == run_id)
                && matches!(row.fields.get("kind"), Some(JsonValue::String(kind)) if kind == "cleanup")
        })
        .unwrap()
        .into_iter()
        .filter_map(|row| match row.fields.get("attemptId") {
            Some(JsonValue::String(attempt)) => Some(attempt.clone()),
            _ => None,
        })
        .collect();
    attempts.sort();
    attempts
}

fn owned_row(
    rig: &host_stop_tests::StopRig,
    session_id: &str,
    attempt_id: &str,
) -> BTreeMap<String, JsonValue> {
    rig.store
        .get(
            RUN_RECORD_COLLECTION,
            &row_key(session_id, attempt_id, "owned-process-tree"),
        )
        .unwrap()
        .unwrap_or_else(|| panic!("owned row for attempt {attempt_id} is missing"))
        .fields
}

#[test]
fn fixstop_s1_stop_closes_newest_attempt_with_isolation_runtime_id() {
    // Key order is the opposite of time order here: sha256("old") starts
    // with 0xcb while sha256("new") starts with 0x11, so a max-by-row-id
    // pick lands on the older attempt.
    let old_owned = row_key("s-s1", "old", "owned-process-tree");
    let new_owned = row_key("s-s1", "new", "owned-process-tree");
    assert!(
        old_owned > new_owned,
        "test setup needs key order opposite to time order"
    );
    let rig = host_stop_tests::rig_for_r2(vec![None]);
    seed_attempt(
        &rig,
        "s-s1",
        "old",
        "2026-12-18T00:00:00.000Z",
        "rs-old",
        1111,
    );
    seed_attempt(
        &rig,
        "s-s1",
        "new",
        "2026-12-18T01:00:00.000Z",
        "rs-new",
        4242,
    );
    seed_running_row(&rig, "run-s1", 4242, Some(T0_MS));

    let outcome = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect("stop over a gone process succeeds");
    assert_eq!(
        match &outcome {
            JsonValue::Object(map) => map.get("stopped"),
            _ => None,
        },
        Some(&JsonValue::Bool(true)),
        "got {outcome:?}"
    );

    assert_eq!(
        cleanup_attempts(&rig, "run-s1"),
        vec!["new".to_string()],
        "the close must land on the newest attempt by time, not by row-id hash"
    );
    let upgraded = owned_row(&rig, "s-s1", "new");
    assert_eq!(
        upgraded.get("result"),
        Some(&JsonValue::String("owned".into())),
        "the process-group proof must match the isolation row's runtime id"
    );
    assert_eq!(
        upgraded.get("assignmentStatus"),
        Some(&JsonValue::String(
            AssignmentStatus::ProcessGroup.as_str().into()
        )),
    );
    assert_eq!(
        upgraded.get("closeProof"),
        Some(&JsonValue::String("verified_group".into())),
    );
    let untouched = owned_row(&rig, "s-s1", "old");
    assert_eq!(
        untouched.get("result"),
        Some(&JsonValue::String("unverified".into())),
        "the older attempt must keep its own rows"
    );
    assert!(!untouched.contains_key("closeProof"));
    let runs = super::super::host_run_reads::list_runs(&rig.store).unwrap();
    assert_eq!(runs.len(), 1);
    assert_ne!(
        runs[0].status,
        wefton_feature_ports::sessions::RunStatus::Running,
        "the run must no longer read as running after stop"
    );
}

#[test]
fn fixstop_s2_stop_refuses_successor_row_and_leaves_its_tree() {
    // A successor replaces row A by row B (a delete+insert restarts the
    // version at 1) while the stop is inside the identity probe. The stop
    // must refuse with ownership_changed: B's row and B's tree stay
    // untouched for the retry, which stops B.
    let (rig, lc) = rig_with_trees(vec![
        fixstop_tree("run-a", "att-a", "a1", 4242),
        fixstop_tree("run-b", "att-b", "a1", 9999),
    ]);
    seed_running_row(&rig, "run-a", 4242, Some(T0_MS));
    host_stop_tests::set_swapped_running_row(
        &rig,
        Some(StoredRecord {
            id: "p1:a1".into(),
            version: 1,
            fields: BTreeMap::from([
                ("project_id".into(), JsonValue::String("p1".into())),
                ("agent_id".into(), JsonValue::String("a1".into())),
                ("pid".into(), unsigned(9999)),
                ("process_started_at".into(), unsigned(T0_MS + 60_000)),
                ("run_id".into(), JsonValue::String("run-b".into())),
            ]),
        }),
    );

    let error = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect_err("a successor row under the stop must be refused");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("session_stop_ownership_changed".into())),
        "stable reason code"
    );
    let trees = lc.trees.lock().unwrap();
    assert_eq!(trees.len(), 1, "only the stopped run's tree is closed");
    assert_eq!(
        trees[0].root_pid, 9999,
        "the successor tree stays registered"
    );
    assert!(
        !lc.closed
            .lock()
            .unwrap()
            .iter()
            .any(|id| id.contains("9999")),
        "the successor tree is never closed"
    );
    host_stop_tests::set_swapped_running_row(&rig, None);
    let row = rig
        .store
        .get("runner-running", "p1:a1")
        .unwrap()
        .expect("the stopped row is kept for the retry");
    assert_eq!(
        row.fields.get("run_id"),
        Some(&JsonValue::String("run-a".into())),
        "no version-only delete removed the row under the successor"
    );
}

#[test]
fn fixstop_s2_stop_closes_only_the_stopped_runs_trees() {
    // The same agent has two open runs; the stop reads run-a. Run-b's tree
    // must stay registered even though it carries this agent's claim.
    let (rig, lc) = rig_with_trees(vec![
        fixstop_tree("run-a", "att-a", "a1", 4242),
        fixstop_tree("run-b", "att-b", "a1", 9999),
    ]);
    seed_running_row(&rig, "run-a", 4242, Some(T0_MS));
    seed_open_run_record(&rig, "run-a");
    seed_open_run_record(&rig, "run-b");

    let outcome = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect("stop closes the read run");
    assert_eq!(
        match &outcome {
            JsonValue::Object(map) => map.get("stopped"),
            _ => None,
        },
        Some(&JsonValue::Bool(true)),
        "got {outcome:?}"
    );
    let trees = lc.trees.lock().unwrap();
    assert_eq!(trees.len(), 1, "the successor tree stays registered");
    assert_eq!(trees[0].root_pid, 9999);
    assert!(
        !lc.closed
            .lock()
            .unwrap()
            .iter()
            .any(|id| id.contains("9999")),
        "the successor tree is never closed"
    );
    let runs = super::super::host_run_reads::list_runs(&rig.store).unwrap();
    let successor = runs
        .iter()
        .find(|run| run.run_id == "run-b")
        .expect("successor run record stays");
    assert_eq!(
        successor.status,
        wefton_feature_ports::sessions::RunStatus::Running,
        "the successor run stays open"
    );
}

#[test]
fn fixstop_s3_stop_finds_registered_tree_without_rows() {
    // Crash between tree registration and the first run record: no
    // running row, no run rows, but the agent's tree is registered. Stop
    // must close it instead of reporting no_running_session.
    let (rig, lc) = rig_with_trees(vec![fixstop_tree("run-x", "att-x", "a1", 4242)]);

    let outcome = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect("stop closes the orphaned tree");
    assert_eq!(
        match &outcome {
            JsonValue::Object(map) => map.get("stopped"),
            _ => None,
        },
        Some(&JsonValue::Bool(true)),
        "a registered tree is never reported idle, got {outcome:?}"
    );
    assert!(
        lc.trees.lock().unwrap().is_empty(),
        "the orphaned tree is closed and deregistered"
    );
    let idle = rig
        .coordinator
        .stop_session("a1", "human:op", Some("p1"), None, false)
        .expect("second stop");
    assert!(
        matches!(&idle, JsonValue::Object(map) if map.get("reason") == Some(&JsonValue::String("no_running_session".into()))),
        "once the tree is gone the agent is idle, got {idle:?}"
    );
}

#[test]
fn fixstop_s3_stop_with_damaged_row_closes_registered_tree() {
    // A damaged running row (pid < 2) must not end the stop before the
    // registry is consulted: the agent's tree is closed first.
    let (rig, lc) = rig_with_trees(vec![fixstop_tree("run-d", "att-d", "a1", 4242)]);
    rig.store
        .insert(
            "runner-running",
            &InsertRecord {
                id: "p1:a1".into(),
                fields: BTreeMap::from([
                    ("project_id".into(), JsonValue::String("p1".into())),
                    ("agent_id".into(), JsonValue::String("a1".into())),
                    ("pid".into(), unsigned(0)),
                    ("run_id".into(), JsonValue::String("run-d".into())),
                ]),
            },
        )
        .unwrap();

    let outcome = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect("stop over a damaged row succeeds");
    assert_eq!(
        match &outcome {
            JsonValue::Object(map) => map.get("stopped"),
            _ => None,
        },
        Some(&JsonValue::Bool(true)),
        "got {outcome:?}"
    );
    assert!(
        lc.trees.lock().unwrap().is_empty(),
        "the registered tree is closed despite the damaged row"
    );
    assert!(
        rig.store.get("runner-running", "p1:a1").unwrap().is_none(),
        "the damaged row is settled"
    );
}

fn acquired_guard(
    lc: &Arc<TrackingLifecycle>,
) -> super::super::host_retained::LifecycleSessionGuard {
    let guard =
        LifecycleSessionGuard::acquire(lc.clone(), &fixstop_work(), &fixstop_deadline()).unwrap();
    guard
        .register_tree(&fixstop_tree("run-s4", "att-s4", "a1", 4242))
        .unwrap();
    guard
}

#[test]
fn fixstop_s4_keep_holds_tree_and_claim_for_stop() {
    let lc = Arc::new(TrackingLifecycle {
        trees: Mutex::new(Vec::new()),
        closed: Mutex::new(Vec::new()),
        deregistered: Mutex::new(Vec::new()),
        released: Mutex::new(Vec::new()),
        list_hooks: Mutex::new(VecDeque::new()),
        live: Mutex::new(Vec::new()),
        liveness_broken: Mutex::new(Vec::new()),
        liveness_mismatched: Mutex::new(Vec::new()),
        liveness_unconfirmed: Mutex::new(Vec::new()),
        liveness_cause: Mutex::new(BTreeMap::new()),
    });
    let guard = acquired_guard(&lc);
    assert_eq!(lc.trees.lock().unwrap().len(), 1);
    guard.keep();
    guard.finish().unwrap();
    assert_eq!(
        lc.trees.lock().unwrap().len(),
        1,
        "a kept tree stays registered"
    );
    assert!(lc.deregistered.lock().unwrap().is_empty());
    assert!(
        lc.released.lock().unwrap().is_empty(),
        "a kept claim stays busy"
    );
    drop(guard);
    assert_eq!(lc.trees.lock().unwrap().len(), 1, "drop honors the keep");
    assert!(lc.released.lock().unwrap().is_empty());
}

#[test]
fn fixstop_s4_settle_finishes_only_after_verified_close() {
    // Once turn, unconfirmed drain: the row is kept and the outcome reports
    // the cleanup failure.
    let lc = Arc::new(TrackingLifecycle {
        trees: Mutex::new(Vec::new()),
        closed: Mutex::new(Vec::new()),
        deregistered: Mutex::new(Vec::new()),
        released: Mutex::new(Vec::new()),
        list_hooks: Mutex::new(VecDeque::new()),
        live: Mutex::new(Vec::new()),
        liveness_broken: Mutex::new(Vec::new()),
        liveness_mismatched: Mutex::new(Vec::new()),
        liveness_unconfirmed: Mutex::new(Vec::new()),
        liveness_cause: Mutex::new(BTreeMap::new()),
    });
    let guard = acquired_guard(&lc);
    let unconfirmed = fixstop_close(CleanupStatus::CleanupUnconfirmed);
    let mut outcome: Result<wefton_feature_ports::sessions::SessionHostOutcome, WeftonError> =
        Ok(wefton_feature_ports::sessions::SessionHostOutcome::default());
    guard.settle_after_turn(true, Some(&unconfirmed), &mut outcome);
    let error = outcome.expect_err("an unconfirmed close is reported");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("session_cleanup_unconfirmed".into()))
    );
    assert_eq!(lc.trees.lock().unwrap().len(), 1, "the row is kept");
    assert!(lc.released.lock().unwrap().is_empty());

    // Once turn, verified drain: finished as before, outcome untouched.
    let lc = Arc::new(TrackingLifecycle {
        trees: Mutex::new(Vec::new()),
        closed: Mutex::new(Vec::new()),
        deregistered: Mutex::new(Vec::new()),
        released: Mutex::new(Vec::new()),
        list_hooks: Mutex::new(VecDeque::new()),
        live: Mutex::new(Vec::new()),
        liveness_broken: Mutex::new(Vec::new()),
        liveness_mismatched: Mutex::new(Vec::new()),
        liveness_unconfirmed: Mutex::new(Vec::new()),
        liveness_cause: Mutex::new(BTreeMap::new()),
    });
    let guard = acquired_guard(&lc);
    let verified = fixstop_close(CleanupStatus::VerifiedStopped);
    let mut outcome: Result<wefton_feature_ports::sessions::SessionHostOutcome, WeftonError> =
        Ok(wefton_feature_ports::sessions::SessionHostOutcome::default());
    guard.settle_after_turn(true, Some(&verified), &mut outcome);
    assert!(outcome.is_ok());
    assert!(lc.trees.lock().unwrap().is_empty());
    assert_eq!(lc.deregistered.lock().unwrap().len(), 1);
    assert_eq!(lc.released.lock().unwrap().len(), 1);

    // Kept (non-once) session: still finished so the follow-up turn can
    // re-acquire the claim.
    let lc = Arc::new(TrackingLifecycle {
        trees: Mutex::new(Vec::new()),
        closed: Mutex::new(Vec::new()),
        deregistered: Mutex::new(Vec::new()),
        released: Mutex::new(Vec::new()),
        list_hooks: Mutex::new(VecDeque::new()),
        live: Mutex::new(Vec::new()),
        liveness_broken: Mutex::new(Vec::new()),
        liveness_mismatched: Mutex::new(Vec::new()),
        liveness_unconfirmed: Mutex::new(Vec::new()),
        liveness_cause: Mutex::new(BTreeMap::new()),
    });
    let guard = acquired_guard(&lc);
    let mut outcome: Result<wefton_feature_ports::sessions::SessionHostOutcome, WeftonError> =
        Ok(wefton_feature_ports::sessions::SessionHostOutcome::default());
    guard.settle_after_turn(false, None, &mut outcome);
    assert!(outcome.is_ok());
    assert!(lc.trees.lock().unwrap().is_empty());
    assert_eq!(lc.released.lock().unwrap().len(), 1);

    // Once turn that failed: the row is kept and the turn error says so.
    let lc = Arc::new(TrackingLifecycle {
        trees: Mutex::new(Vec::new()),
        closed: Mutex::new(Vec::new()),
        deregistered: Mutex::new(Vec::new()),
        released: Mutex::new(Vec::new()),
        list_hooks: Mutex::new(VecDeque::new()),
        live: Mutex::new(Vec::new()),
        liveness_broken: Mutex::new(Vec::new()),
        liveness_mismatched: Mutex::new(Vec::new()),
        liveness_unconfirmed: Mutex::new(Vec::new()),
        liveness_cause: Mutex::new(BTreeMap::new()),
    });
    let guard = acquired_guard(&lc);
    let mut outcome: Result<wefton_feature_ports::sessions::SessionHostOutcome, WeftonError> =
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "turn failed".into(),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("turn_not_completed".into()),
            )]),
        });
    guard.settle_after_turn(true, None, &mut outcome);
    let error = outcome.expect_err("the turn error stands");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("turn_not_completed".into()))
    );
    assert_eq!(
        error.details.get("lifecycle_row_kept"),
        Some(&JsonValue::String("session_stop_required".into()))
    );
    assert_eq!(lc.trees.lock().unwrap().len(), 1, "the row is kept");
    assert!(lc.released.lock().unwrap().is_empty());
}

#[test]
fn fixstop_s4_unconfirmed_drain_keeps_row_session_stop_finds() {
    // End to end across the two halves: a once turn whose drain is
    // unconfirmed settles by keeping the tree row, and `session stop`
    // finds that row instead of reporting idle.
    let (rig, lc) = rig_with_trees(Vec::new());
    let guard = acquired_guard(&lc);
    let unconfirmed = fixstop_close(CleanupStatus::CleanupUnconfirmed);
    let mut outcome: Result<wefton_feature_ports::sessions::SessionHostOutcome, WeftonError> =
        Ok(wefton_feature_ports::sessions::SessionHostOutcome::default());
    guard.settle_after_turn(true, Some(&unconfirmed), &mut outcome);
    assert!(outcome.is_err(), "the cleanup failure is reported");
    assert_eq!(
        lc.trees.lock().unwrap().len(),
        1,
        "the tree row is still there after the turn"
    );
    drop(guard);

    let stopped = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect("stop finds the kept row");
    assert_eq!(
        match &stopped {
            JsonValue::Object(map) => map.get("stopped"),
            _ => None,
        },
        Some(&JsonValue::Bool(true)),
        "got {stopped:?}"
    );
    assert!(
        lc.trees.lock().unwrap().is_empty(),
        "stop closed the kept row"
    );
}

#[test]
fn fixstop_d08_failed_audit_marks_stop_unrecorded_instead_of_failing() {
    // The kill cannot be rolled back, so a completed stop stays reported
    // even when the audit append fails; the payload says the event is
    // missing instead of failing the stop after the fact.
    let rig = host_stop_tests::rig_for_r2(vec![None]);
    seed_running_row(&rig, "run-d8", 4242, Some(T0_MS));
    seed_open_run_record(&rig, "run-d8");
    host_stop_tests::set_audit_failing(&rig, true);

    let outcome = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect("a completed stop is reported despite the lost audit event");
    let map = match &outcome {
        JsonValue::Object(map) => map,
        _ => panic!("got {outcome:?}"),
    };
    assert_eq!(map.get("stopped"), Some(&JsonValue::Bool(true)));
    assert_eq!(
        map.get("auditUnrecorded"),
        Some(&JsonValue::Bool(true)),
        "the missing event stays visible, got {outcome:?}"
    );
    assert!(
        rig.store.get("runner-running", "p1:a1").unwrap().is_none(),
        "the stop itself still happened"
    );
}

#[test]
fn fixstop_p1_damaged_row_successor_tree_untouched() {
    // The damaged-row check sees A, then the successor replaces A by B and
    // B's tree is already registered when the idle scan runs. The post-scan
    // recheck must refuse instead of draining B's tree.
    let (rig, lc) = rig_with_trees(vec![fixstop_tree("run-b", "att-b", "a1", 9999)]);
    seed_running_row(&rig, "run-a", 0, None);
    push_list_hooks(&lc, vec![successor_swap_hook(&rig)]);

    let error = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect_err("a successor under the idle scan must be refused");
    assert_ownership_refused(&error);
    assert_successor_tree_untouched(&lc);
}

#[test]
fn fixstop_p1_post_settle_successor_tree_untouched() {
    // A's process is gone: the run-scoped scan finds nothing, the row is
    // settled, and only then do the successor's row and tree appear. The
    // fallback scan must refuse instead of draining B's tree.
    let (rig, lc) = rig_with_trees(vec![fixstop_tree("run-b", "att-b", "a1", 9999)]);
    seed_running_row(&rig, "run-a", 4242, Some(T0_MS));
    push_list_hooks(&lc, vec![Box::new(|| {}), successor_swap_hook(&rig)]);

    let error = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect_err("a successor under the fallback scan must be refused");
    assert_ownership_refused(&error);
    assert_successor_tree_untouched(&lc);
    let row = rig
        .store
        .get("runner-running", "p1:a1")
        .unwrap()
        .expect("the successor row is kept for the retry");
    assert_eq!(
        row.fields.get("run_id"),
        Some(&JsonValue::String("run-b".into()))
    );
}

#[test]
fn fixstop_p1_open_run_fallback_successor_tree_untouched() {
    // No running row, but run-a reads as running with a dead pid and an
    // unclosable latest row. The successor's row appears during the
    // fallback scan; it must be refused.
    let (rig, lc) = rig_with_trees(vec![fixstop_tree("run-b", "att-b", "a1", 9999)]);
    seed_unclosable_open_run(&rig, "run-a", 4242);
    push_list_hooks(&lc, vec![Box::new(|| {}), successor_swap_hook(&rig)]);

    let error = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect_err("a successor under the fallback scan must be refused");
    assert_ownership_refused(&error);
    assert_successor_tree_untouched(&lc);
}

#[test]
fn fixstop_p1_idle_path_successor_tree_untouched() {
    // No row and no open runs: the idle scan lists B's already-registered
    // tree while B's row lands. The scan must refuse instead of draining it.
    let (rig, lc) = rig_with_trees(vec![fixstop_tree("run-b", "att-b", "a1", 9999)]);
    push_list_hooks(&lc, vec![successor_swap_hook(&rig)]);

    let error = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect_err("a successor under the idle scan must be refused");
    assert_ownership_refused(&error);
    assert_successor_tree_untouched(&lc);
}

#[test]
fn fixstop_p1_live_tree_idle_path_refused() {
    // No row and no open runs, but the listed tree is alive: a successor
    // that registered before writing anything. The idle recovery must
    // refuse it, not drain it.
    let (rig, lc) = rig_with_trees(vec![fixstop_tree("run-b", "att-b", "a1", 9999)]);
    mark_all_live(&lc);

    let error = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect_err("a live tree under the idle scan must be refused");
    assert_still_running_refused(&error);
    assert_successor_tree_untouched(&lc);
}

#[test]
fn fixstop_p1_live_tree_damaged_row_refused() {
    // The damaged-row check sees A while B is already registered and live
    // with no row of its own. The recovery must refuse, not drain B.
    let (rig, lc) = rig_with_trees(vec![fixstop_tree("run-b", "att-b", "a1", 9999)]);
    seed_running_row(&rig, "run-a", 0, None);
    mark_all_live(&lc);

    let error = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect_err("a live tree under the damaged-row scan must be refused");
    assert_still_running_refused(&error);
    assert_successor_tree_untouched(&lc);
}

#[test]
fn fixstop_p1_live_tree_post_settle_refused() {
    // A's process is gone and its row settles, while B is already
    // registered and live with no row of its own. The fallback scan must
    // refuse, not drain B.
    let (rig, lc) = rig_with_trees(vec![fixstop_tree("run-b", "att-b", "a1", 9999)]);
    seed_running_row(&rig, "run-a", 4242, Some(T0_MS));
    mark_all_live(&lc);

    let error = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect_err("a live tree under the fallback scan must be refused");
    assert_still_running_refused(&error);
    assert_successor_tree_untouched(&lc);
}

#[test]
fn fixstop_p1_live_tree_open_run_refused() {
    // No running row, but run-a reads as running with a dead pid and an
    // unclosable latest row, while B is already registered and live. The
    // fallback scan must refuse, not drain B.
    let (rig, lc) = rig_with_trees(vec![fixstop_tree("run-b", "att-b", "a1", 9999)]);
    seed_unclosable_open_run(&rig, "run-a", 4242);
    mark_all_live(&lc);

    let error = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect_err("a live tree under the fallback scan must be refused");
    assert_still_running_refused(&error);
    assert_successor_tree_untouched(&lc);
}

#[test]
fn fixstop_idle_liveness_alive_reports_still_running() {
    // A live tree with no row and no open runs: the stop refuses with the
    // still-running reason and leaves the tree registered, instead of
    // reporting ownership_changed.
    let (rig, lc) = rig_with_trees(vec![fixstop_tree("run-b", "att-b", "a1", 9999)]);
    mark_all_live(&lc);

    let error = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect_err("a live tree must refuse the idle stop");
    assert_still_running_refused(&error);
    assert_successor_tree_untouched(&lc);
}

#[test]
fn fixstop_idle_liveness_error_reports_unknown() {
    // The liveness probe itself fails: the stop refuses with the
    // liveness-unknown reason carrying the probe failure, and closes
    // nothing.
    let (rig, lc) = rig_with_trees(vec![fixstop_tree("run-b", "att-b", "a1", 9999)]);
    mark_all_liveness_broken(&lc);

    let error = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect_err("an unreadable liveness must refuse the idle stop");
    assert_liveness_unknown_refused(&error);
    assert!(
        error
            .details
            .get("cause")
            .and_then(|cause| match cause {
                JsonValue::String(text) => Some(text.as_str()),
                _ => None,
            })
            .is_some_and(|text| text.contains("liveness probe failed")),
        "the probe failure travels in the details: {error:?}"
    );
    assert_successor_tree_untouched(&lc);
}

#[test]
fn fixstop_idle_liveness_mismatch_reports_ownership_changed() {
    // The probe answers for a different session: the stop refuses with the
    // ownership-changed reason and closes nothing.
    let (rig, lc) = rig_with_trees(vec![fixstop_tree("run-b", "att-b", "a1", 9999)]);
    mark_all_mismatched(&lc);

    let error = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect_err("a mismatched tree must refuse the idle stop");
    assert_ownership_refused(&error);
    assert_successor_tree_untouched(&lc);
}

#[test]
fn fixstop_idle_liveness_unconfirmed_reports_unknown() {
    // The production supervisor answers a look that failed with Ok and the
    // status Unconfirmed: that is unknown, not a changed session.
    let (rig, lc) = rig_with_trees(vec![fixstop_tree("run-b", "att-b", "a1", 9999)]);
    let ids: Vec<String> = lc
        .trees
        .lock()
        .unwrap()
        .iter()
        .map(|tree| tree.tree_id.clone())
        .collect();
    lc.liveness_unconfirmed.lock().unwrap().extend(ids);

    let error = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect_err("an unconfirmed tree must refuse the idle stop");
    assert_liveness_unknown_refused(&error);
    assert_successor_tree_untouched(&lc);
}

#[test]
fn fixstop_idle_liveness_cause_travels_to_details() {
    // The supervisor answers Unconfirmed with a cause naming the failed
    // look: the stop refuses with liveness-unknown and the look's text is
    // the details cause.
    let (rig, lc) = rig_with_trees(vec![fixstop_tree("run-b", "att-b", "a1", 9999)]);
    mark_all_unconfirmed_with_cause(&lc, "Conflict: the fresh look failed");

    let error = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect_err("an unconfirmed tree must refuse the idle stop");
    assert_liveness_unknown_refused(&error);
    assert_eq!(
        error.details.get("cause"),
        Some(&JsonValue::String("Conflict: the fresh look failed".into())),
        "the failed look travels in the details: {error:?}"
    );
    assert_successor_tree_untouched(&lc);
}
