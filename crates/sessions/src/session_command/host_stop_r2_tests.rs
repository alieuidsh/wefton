use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_recovery_records::{
    LifecycleEvent, RecoveryFlushResult, RecoveryFlushStatus,
};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, LifecycleClaim, LifecycleClaimResult, LifecycleClaimStatus,
    ProcessTreeIdentity, SupervisionMechanism, TreeCloseRequest, TreeCloseResult, TreeCloseStatus,
    TreeLivenessRequest, TreeLivenessResult, TreeRegistrationResult, TreeRegistrationStatus,
    WorkIdentity,
};
use wefton_feature_ports::lifecycle::{
    LifecycleClaimAcquireRequest, LifecycleClaimReleaseRequest, LifecycleService,
};
use wefton_feature_ports::messages::MessageRecovery;
use wefton_feature_ports::sessions::SessionService;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StorePort};

use super::super::host_retained::LifecycleSessionGuard;
use super::super::host_stop_tests;

type R<T> = Result<T, WeftonError>;

fn scope() -> PlatformScope {
    PlatformScope {
        os: "linux".into(),
        user_identity: "stop-rig-user".into(),
        data_dir_identity: "stop-rig-data-dir".into(),
        project_id: Some("p1".into()),
    }
}

fn work_identity() -> WorkIdentity {
    WorkIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-w1".into(),
        scope: scope(),
        reason_code: "session_run".into(),
        project_id: "p1".into(),
        agent_id: "a1".into(),
        run_id: "run-1".into(),
        session_id: "s1".into(),
        turn_id: Some("t1".into()),
        attempt_id: "att-1".into(),
        request_message_ids: vec!["m1".into()],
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

fn sample_tree(tree_id: &str, pid: u32, claim_ref: &str) -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: format!("req-{tree_id}"),
        scope: scope(),
        reason_code: "session_run".into(),
        tree_id: tree_id.into(),
        work_identity_ref: format!("work:{tree_id}"),
        owner_epoch: 1,
        boot_identity: "boot-1".into(),
        root_pid: pid,
        root_start_identity: format!("linux:boot:{pid}"),
        supervision_ref: format!("pg-{pid}"),
        supervision_mechanism: SupervisionMechanism::ProcessGroup,
        assignment_status: AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: format!("ev-{pid}"),
        lifecycle_claim_ref: claim_ref.into(),
        backend_invocation_id: format!("inv-{pid}"),
        launch_version_ref: "v1".into(),
        created_at: UNIX_EPOCH,
        last_verified_at: UNIX_EPOCH,
    }
}

struct GuardLifecycle {
    register_status: Mutex<TreeRegistrationStatus>,
    release_status: Mutex<LifecycleClaimStatus>,
    fail_deregister_once: AtomicBool,
    fail_release_once: AtomicBool,
    deregister_calls: AtomicUsize,
    release_calls: AtomicUsize,
}

impl LifecycleService for GuardLifecycle {
    fn current_claim_epoch(&self, _: &PlatformScope, _: &str) -> R<u64> {
        Ok(0)
    }
    fn register_tree(&self, tree: &ProcessTreeIdentity) -> R<TreeRegistrationResult> {
        Ok(TreeRegistrationResult {
            interface_revision: tree.interface_revision.clone(),
            schema_version: tree.schema_version,
            request_id: tree.request_id.clone(),
            scope: tree.scope.clone(),
            reason_code: tree.reason_code.clone(),
            status: self.register_status.lock().unwrap().clone(),
            tree: Some(tree.clone()),
        })
    }
    fn deregister_tree(&self, _: &ProcessTreeIdentity) -> R<bool> {
        self.deregister_calls.fetch_add(1, Ordering::SeqCst);
        if self.fail_deregister_once.swap(false, Ordering::SeqCst) {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "deregister failed".into(),
                details: Default::default(),
            });
        }
        Ok(true)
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
                fencing_revision: 1,
                resource_identity: req.resource_identity.clone(),
                claim_ref: "guard-claim-1".into(),
            }),
        })
    }
    fn release_claim(&self, req: &LifecycleClaimReleaseRequest) -> R<LifecycleClaimResult> {
        self.release_calls.fetch_add(1, Ordering::SeqCst);
        if self.fail_release_once.swap(false, Ordering::SeqCst) {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "release failed".into(),
                details: Default::default(),
            });
        }
        Ok(LifecycleClaimResult {
            interface_revision: req.interface_revision.clone(),
            schema_version: req.schema_version,
            request_id: req.request_id.clone(),
            scope: req.scope.clone(),
            reason_code: req.reason_code.clone(),
            status: self.release_status.lock().unwrap().clone(),
            claim: None,
        })
    }
    fn liveness(&self, _: &TreeLivenessRequest) -> R<TreeLivenessResult> {
        unreachable!()
    }
    fn close(&self, _: &TreeCloseRequest) -> R<TreeCloseResult> {
        unreachable!()
    }
}

#[test]
fn part2_p1_1_and_p1_2_session_guard_checks_statuses_and_retains_retry_state() {
    let lc = Arc::new(GuardLifecycle {
        register_status: Mutex::new(TreeRegistrationStatus::Unconfirmed),
        release_status: Mutex::new(LifecycleClaimStatus::Stale),
        fail_deregister_once: AtomicBool::new(true),
        fail_release_once: AtomicBool::new(true),
        deregister_calls: AtomicUsize::new(0),
        release_calls: AtomicUsize::new(0),
    });
    let deadline = PlatformDeadline {
        operation_id: "op-g1".into(),
        phase: "run".into(),
        remaining_ms: 5_000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Verified,
    };
    let guard = LifecycleSessionGuard::acquire(lc.clone(), &work_identity(), &deadline).unwrap();

    // Unconfirmed tree registration MUST fail closed (Err), not silently succeed.
    let reg_err = guard
        .register_tree(&sample_tree("tree-a1", 4242, ""))
        .unwrap_err();
    assert_eq!(reg_err.code, ErrorCode::Conflict);

    // Now return Registered -> succeeds.
    *lc.register_status.lock().unwrap() = TreeRegistrationStatus::Registered;
    let _ = guard
        .register_tree(&sample_tree("tree-a1", 4242, ""))
        .unwrap();

    // 1st finish fails at deregister_tree -> retry state preserved!
    assert!(guard.finish().is_err());
    assert_eq!(lc.deregister_calls.load(Ordering::SeqCst), 1);
    assert_eq!(lc.release_calls.load(Ordering::SeqCst), 0);

    // 2nd finish succeeds at deregister_tree, fails at release_claim (IoError) -> retry state preserved!
    assert!(guard.finish().is_err());
    assert_eq!(lc.deregister_calls.load(Ordering::SeqCst), 2);
    assert_eq!(lc.release_calls.load(Ordering::SeqCst), 1);

    // 3rd finish gets Ok(Stale) from release_claim -> MUST fail closed and keep retry state!
    assert!(guard.finish().is_err());
    assert_eq!(lc.deregister_calls.load(Ordering::SeqCst), 2);
    assert_eq!(lc.release_calls.load(Ordering::SeqCst), 2);

    // 4th finish gets Ok(Released) -> succeeds and latches released!
    *lc.release_status.lock().unwrap() = LifecycleClaimStatus::Released;
    guard.finish().unwrap();
    assert_eq!(lc.deregister_calls.load(Ordering::SeqCst), 2);
    assert_eq!(lc.release_calls.load(Ordering::SeqCst), 3);

    // Subsequent finish is a no-op.
    guard.finish().unwrap();
    assert_eq!(lc.release_calls.load(Ordering::SeqCst), 3);
}

struct TrackingStopLifecycle {
    trees: Mutex<Vec<ProcessTreeIdentity>>,
    closed: Mutex<Vec<String>>,
    deregistered: Mutex<Vec<String>>,
    stop_intent_persisted: AtomicBool,
    project_quiesce_called: AtomicBool,
    fail_deregister_once: AtomicBool,
}

impl LifecycleService for TrackingStopLifecycle {
    fn stop_intent_revision(&self, _: &PlatformScope) -> R<u64> {
        Ok(0)
    }
    fn persist_stop_intent(&self, _: &PlatformScope, _: &str) -> R<u64> {
        self.stop_intent_persisted.store(true, Ordering::SeqCst);
        Ok(1)
    }
    fn quiesce(&self, event: &LifecycleEvent) -> R<(RecoveryFlushResult, Vec<TreeCloseResult>)> {
        self.project_quiesce_called.store(true, Ordering::SeqCst);
        let mut trees = self.trees.lock().unwrap();
        let closed: Vec<_> = trees
            .drain(..)
            .map(|t| {
                self.closed.lock().unwrap().push(t.tree_id.clone());
                TreeCloseResult {
                    interface_revision: t.interface_revision,
                    schema_version: t.schema_version,
                    request_id: event.request_id.clone(),
                    scope: t.scope,
                    reason_code: event.reason_code.clone(),
                    status: TreeCloseStatus::VerifiedDead,
                    tree_id: t.tree_id,
                    verified_scopes: vec![],
                    unconfirmed_scopes: vec![],
                    exit_code: Some(0),
                    signal: None,
                    pending_operation_id: None,
                }
            })
            .collect();
        Ok((
            RecoveryFlushResult {
                interface_revision: "S15-IF-2".into(),
                schema_version: 1,
                request_id: event.request_id.clone(),
                scope: event.scope.clone(),
                reason_code: event.reason_code.clone(),
                status: RecoveryFlushStatus::Durable,
                flush_id: "f1".into(),
                committed_revisions: vec![],
                pending_operation_ids: vec![],
                unconfirmed_tree_ids: vec![],
                completed_at: None,
            },
            closed,
        ))
    }
    fn list_registered_trees(&self, _: &PlatformScope) -> R<Vec<ProcessTreeIdentity>> {
        Ok(self.trees.lock().unwrap().clone())
    }
    fn deregister_tree(&self, tree: &ProcessTreeIdentity) -> R<bool> {
        if self.fail_deregister_once.swap(false, Ordering::SeqCst) {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "injected deregister failure".into(),
                details: Default::default(),
            });
        }
        self.deregistered.lock().unwrap().push(tree.tree_id.clone());
        let mut trees = self.trees.lock().unwrap();
        let before = trees.len();
        trees.retain(|t| t.tree_id != tree.tree_id);
        Ok(trees.len() != before)
    }
    fn register_tree(&self, _: &ProcessTreeIdentity) -> R<TreeRegistrationResult> {
        unreachable!()
    }
    fn acquire_claim(&self, _: &LifecycleClaimAcquireRequest) -> R<LifecycleClaimResult> {
        unreachable!()
    }
    fn release_claim(&self, _: &LifecycleClaimReleaseRequest) -> R<LifecycleClaimResult> {
        unreachable!()
    }
    fn liveness(&self, _: &TreeLivenessRequest) -> R<TreeLivenessResult> {
        unreachable!()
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
            verified_scopes: vec![],
            unconfirmed_scopes: vec![],
            exit_code: Some(0),
            signal: None,
            pending_operation_id: None,
        })
    }
}

struct OkMessages;
impl MessageRecovery for OkMessages {
    fn flush_journal(
        &self,
        req: &wefton_contracts::platform_recovery_records::RecoveryFlushRequest,
    ) -> R<RecoveryFlushResult> {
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

struct VerifiedTestClock {
    now: std::time::SystemTime,
    boot_ok: AtomicBool,
}

impl wefton_execution_ports::clock::ClockPort for VerifiedTestClock {
    fn boot_identity(&self) -> R<String> {
        if !self.boot_ok.load(Ordering::SeqCst) {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "boot identity unavailable".into(),
                details: Default::default(),
            });
        }
        Ok("boot-r2-verified".into())
    }
    fn now(&self) -> std::time::SystemTime {
        self.now
    }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> R<wefton_contracts::platform_policy_records::ClockReconcileResult> {
        unreachable!()
    }
}

#[test]
fn part2_p1_3_and_p1_4_session_stop_is_agent_scoped_and_retains_durable_retry_on_failure() {
    let t0 = UNIX_EPOCH + Duration::from_millis(1_700_000_000_000);
    // Identities for: (1) initial stop check (Some(t0)), (2) grace wait exit (None),
    // (3) retry with unconfirmed clock (None), (4) retry with verified clock (None).
    let mut rig = host_stop_tests::rig_for_r2(vec![Some(t0), None, None, None]);
    let clock = Arc::new(VerifiedTestClock {
        now: UNIX_EPOCH + Duration::from_secs(1_800_000_000),
        boot_ok: AtomicBool::new(true),
    });
    let lc = Arc::new(TrackingStopLifecycle {
        trees: Mutex::new(vec![
            sample_tree("session:p1:a1", 4242, "claim-a1"),
            sample_tree("session:p1:a2", 9999, "claim-a2"),
        ]),
        closed: Mutex::new(vec![]),
        deregistered: Mutex::new(vec![]),
        stop_intent_persisted: AtomicBool::new(false),
        project_quiesce_called: AtomicBool::new(false),
        fail_deregister_once: AtomicBool::new(true),
    });
    rig.coordinator._clock = clock.clone();
    rig.coordinator._lifecycle = lc.clone();
    rig.coordinator._messages = Arc::new(OkMessages);

    let t0_ms = t0.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    rig.store
        .insert(
            "runner-running",
            &InsertRecord {
                id: "p1:a1".into(),
                fields: BTreeMap::from([
                    ("project_id".into(), JsonValue::String("p1".into())),
                    ("agent_id".into(), JsonValue::String("a1".into())),
                    ("pid".into(), JsonValue::Number(JsonNumber::Unsigned(4242))),
                    (
                        "process_started_at".into(),
                        JsonValue::Number(JsonNumber::Unsigned(t0_ms)),
                    ),
                    ("run_id".into(), JsonValue::String("run-r2-1".into())),
                ]),
            },
        )
        .unwrap();

    // 1st stop attempt: deregister fails -> MUST return Err BEFORE deleting running row!
    let first = rig.coordinator.stop_session(
        "a1",
        "human:op",
        Some("p1"),
        Some(Duration::from_secs(1)),
        false,
    );
    assert!(
        first.is_err(),
        "first stop must surface lifecycle cleanup failure"
    );
    assert!(
        rig.store.get("runner-running", "p1:a1").unwrap().is_some(),
        "running row must remain for retry when lifecycle cleanup fails"
    );

    // Unconfirmed clock (boot_identity Err) MUST fail closed instead of fabricating Verified!
    clock.boot_ok.store(false, Ordering::SeqCst);
    let clock_err = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .unwrap_err();
    assert_eq!(clock_err.code, ErrorCode::Conflict);
    assert_eq!(
        clock_err.details.get("reason"),
        Some(&JsonValue::String(
            "lifecycle_quiesce_clock_unconfirmed".into()
        ))
    );
    assert!(rig.store.get("runner-running", "p1:a1").unwrap().is_some());
    clock.boot_ok.store(true, Ordering::SeqCst);

    // 2nd stop attempt (PID already gone): MUST retry lifecycle cleanup, clean ONLY a1, leave a2 untouched,
    // and NOT persist a project-wide stop intent!
    let second = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect("retry stop must succeed");
    let stopped_flag = match &second {
        JsonValue::Object(map) => map.get("stopped"),
        _ => None,
    };
    assert_eq!(
        stopped_flag,
        Some(&JsonValue::Bool(true)),
        "retry after failed cleanup must report stopped=true, not no_running_session (got {second:?})"
    );
    assert!(
        !lc.stop_intent_persisted.load(Ordering::SeqCst),
        "single-agent session stop must not persist a project-wide stop intent"
    );
    assert!(
        !lc.project_quiesce_called.load(Ordering::SeqCst),
        "single-agent session stop must not call project-wide quiesce"
    );
    let remaining_trees = lc.trees.lock().unwrap();
    assert_eq!(
        remaining_trees.len(),
        1,
        "agent a2 tree must stay untouched"
    );
    assert_eq!(remaining_trees[0].tree_id, "session:p1:a2");
    assert!(rig.store.get("runner-running", "p1:a1").unwrap().is_none());
}
