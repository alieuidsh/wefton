use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_recovery_records::{
    RecoveryFlushRequest, RecoveryFlushResult, RecoveryFlushStatus,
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

fn fnv1a_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn prod_shape_tree(
    boot: &str,
    runtime_pid: u32,
    ticks: &str,
    run_id: &str,
    attempt_id: &str,
    agent_id: &str,
) -> ProcessTreeIdentity {
    let tree_id = format!("process-group:{boot}:{runtime_pid}:{ticks}");
    let resource = format!("session:p1:{agent_id}");
    ProcessTreeIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: format!("spawn:{boot}:1"),
        scope: scope(),
        reason_code: "spawn".into(),
        tree_id: tree_id.clone(),
        work_identity_ref: format!("work:{run_id}/{attempt_id}"),
        owner_epoch: 1,
        boot_identity: boot.into(),
        root_pid: runtime_pid,
        root_start_identity: ticks.into(),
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

struct VerifiedClock;
impl wefton_execution_ports::clock::ClockPort for VerifiedClock {
    fn boot_identity(&self) -> R<String> {
        Ok("boot-r3-verified".into())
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

struct ConfigurableMessages {
    status: Mutex<RecoveryFlushStatus>,
    timed_out_op: AtomicBool,
}

impl MessageRecovery for ConfigurableMessages {
    fn flush_journal(&self, req: &RecoveryFlushRequest) -> R<RecoveryFlushResult> {
        let status = self.status.lock().unwrap().clone();
        let pending_operation_ids = if self.timed_out_op.load(Ordering::SeqCst) {
            vec![format!("flush:{}", req.request_id)]
        } else if status == RecoveryFlushStatus::Pending {
            req.work_ids.clone()
        } else {
            vec![]
        };
        Ok(RecoveryFlushResult {
            interface_revision: req.interface_revision.clone(),
            schema_version: req.schema_version,
            request_id: req.request_id.clone(),
            scope: req.scope.clone(),
            reason_code: req.reason_code.clone(),
            status,
            flush_id: format!("flush-{}", req.event_id),
            committed_revisions: vec![],
            pending_operation_ids,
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

struct ProdShapeLifecycle {
    trees: Mutex<Vec<ProcessTreeIdentity>>,
    close_status: Mutex<TreeCloseStatus>,
    closed: Mutex<Vec<String>>,
    deregistered: Mutex<Vec<String>>,
    corrupt_stop_intent: AtomicBool,
}

impl LifecycleService for ProdShapeLifecycle {
    fn stop_intent_revision(&self, _: &PlatformScope) -> R<u64> {
        if self.corrupt_stop_intent.load(Ordering::SeqCst) {
            return Err(WeftonError {
                code: ErrorCode::IntegrityFailure,
                message: "corrupt stop intent record / 損毀的停止意圖記錄".into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("lifecycle_stop_intent_corrupt".into()),
                )]
                .into(),
            });
        }
        Ok(0)
    }
    fn list_registered_trees(&self, _: &PlatformScope) -> R<Vec<ProcessTreeIdentity>> {
        Ok(self.trees.lock().unwrap().clone())
    }
    fn deregister_tree(&self, tree: &ProcessTreeIdentity) -> R<bool> {
        self.deregistered.lock().unwrap().push(tree.tree_id.clone());
        let mut trees = self.trees.lock().unwrap();
        let before = trees.len();
        trees.retain(|t| t.tree_id != tree.tree_id);
        Ok(trees.len() != before)
    }
    fn close(&self, req: &TreeCloseRequest) -> R<TreeCloseResult> {
        self.closed.lock().unwrap().push(req.tree.tree_id.clone());
        Ok(TreeCloseResult {
            interface_revision: req.interface_revision.clone(),
            schema_version: req.schema_version,
            request_id: req.request_id.clone(),
            scope: req.scope.clone(),
            reason_code: req.reason_code.clone(),
            status: self.close_status.lock().unwrap().clone(),
            tree_id: req.tree.tree_id.clone(),
            verified_scopes: vec![req.tree.supervision_ref.clone()],
            unconfirmed_scopes: vec![],
            exit_code: Some(0),
            signal: None,
            pending_operation_id: None,
        })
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
}

struct DefaultOnlyLifecycle;
impl LifecycleService for DefaultOnlyLifecycle {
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
    fn close(&self, _: &TreeCloseRequest) -> R<TreeCloseResult> {
        unreachable!()
    }
}

#[test]
fn overall_p1_3_session_stop_matches_production_process_group_work_ref_and_retains_row() {
    // Outer `wefton session run` PID 4001 is ALREADY GONE (observed = None),
    // while the separate Linux runtime PID 8888 is registered under real production
    // shape (`process-group:<boot>:8888:<ticks>` + `work:<run>/<attempt>`).
    let mut rig = host_stop_tests::rig_for_r2(vec![None, None]);
    let lc = Arc::new(ProdShapeLifecycle {
        trees: Mutex::new(vec![
            prod_shape_tree("boot-r3", 8888, "12345", "run-prod-42", "att-1", "a1"),
            prod_shape_tree("boot-r3", 9999, "12399", "run-other-99", "att-2", "a2"),
        ]),
        close_status: Mutex::new(TreeCloseStatus::CleanupUnconfirmed),
        closed: Mutex::new(vec![]),
        deregistered: Mutex::new(vec![]),
        corrupt_stop_intent: AtomicBool::new(false),
    });
    let msgs = Arc::new(ConfigurableMessages {
        status: Mutex::new(RecoveryFlushStatus::Pending),
        timed_out_op: AtomicBool::new(false),
    });
    rig.coordinator._clock = Arc::new(VerifiedClock);
    rig.coordinator._lifecycle = lc.clone();
    rig.coordinator._messages = msgs;

    rig.store
        .insert(
            "runner-running",
            &InsertRecord {
                id: "p1:a1".into(),
                fields: BTreeMap::from([
                    ("project_id".into(), JsonValue::String("p1".into())),
                    ("agent_id".into(), JsonValue::String("a1".into())),
                    ("pid".into(), JsonValue::Number(JsonNumber::Unsigned(4001))),
                    ("run_id".into(), JsonValue::String("run-prod-42".into())),
                ]),
            },
        )
        .unwrap();

    // 1st attempt: close returns CleanupUnconfirmed -> MUST fail closed and KEEP runner-running row!
    let err = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String(
            "lifecycle_quiesce_cleanup_unconfirmed".into()
        ))
    );
    assert!(
        rig.store.get("runner-running", "p1:a1").unwrap().is_some(),
        "runner-running retry row must be retained while runtime tree cleanup is unconfirmed"
    );
    assert_eq!(lc.trees.lock().unwrap().len(), 2);

    // 2nd attempt: close succeeds -> ONLY a1's production tree is closed & deregistered,
    // a2 stays untouched, runner-running row is deleted, and stop reports stopped=true!
    *lc.close_status.lock().unwrap() = TreeCloseStatus::VerifiedDead;
    let out = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .expect("retry stop must clean production tree and succeed");
    assert_eq!(
        match &out {
            JsonValue::Object(map) => map.get("stopped"),
            _ => None,
        },
        Some(&JsonValue::Bool(true)),
        "stop must report stopped=true after cleaning runtime tree (got {out:?})"
    );
    assert!(rig.store.get("runner-running", "p1:a1").unwrap().is_none());
    let remaining = lc.trees.lock().unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].root_pid, 9999);
}

#[test]
fn overall_p1_5_session_stop_propagates_list_trees_unavailable_and_corrupt_stop_intent() {
    // Subcase A: Default LifecycleService::list_registered_trees (Unsupported) MUST fail closed!
    {
        let mut rig = host_stop_tests::rig_for_r2(vec![None]);
        rig.coordinator._clock = Arc::new(VerifiedClock);
        rig.coordinator._lifecycle = Arc::new(DefaultOnlyLifecycle);
        rig.store
            .insert(
                "runner-running",
                &InsertRecord {
                    id: "p1:a1".into(),
                    fields: BTreeMap::from([
                        ("project_id".into(), JsonValue::String("p1".into())),
                        ("agent_id".into(), JsonValue::String("a1".into())),
                        ("pid".into(), JsonValue::Number(JsonNumber::Unsigned(4002))),
                        ("run_id".into(), JsonValue::String("run-unavail".into())),
                    ]),
                },
            )
            .unwrap();

        let err = rig
            .coordinator
            .stop_session(
                "a1",
                "human:op",
                Some("p1"),
                Some(Duration::from_secs(1)),
                false,
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Unsupported);
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String(
                "lifecycle_list_trees_unavailable".into()
            ))
        );
        assert!(
            rig.store.get("runner-running", "p1:a1").unwrap().is_some(),
            "runner-running row must NOT be deleted when list_registered_trees is unavailable"
        );
    }

    // Subcase B: Corrupt stop intent record MUST propagate IntegrityFailure BEFORE deleting retry row!
    {
        let mut rig = host_stop_tests::rig_for_r2(vec![None]);
        let lc = Arc::new(ProdShapeLifecycle {
            trees: Mutex::new(vec![]),
            close_status: Mutex::new(TreeCloseStatus::VerifiedDead),
            closed: Mutex::new(vec![]),
            deregistered: Mutex::new(vec![]),
            corrupt_stop_intent: AtomicBool::new(true),
        });
        rig.coordinator._clock = Arc::new(VerifiedClock);
        rig.coordinator._lifecycle = lc;
        rig.store
            .insert(
                "runner-running",
                &InsertRecord {
                    id: "p1:a1".into(),
                    fields: BTreeMap::from([
                        ("project_id".into(), JsonValue::String("p1".into())),
                        ("agent_id".into(), JsonValue::String("a1".into())),
                        ("pid".into(), JsonValue::Number(JsonNumber::Unsigned(4003))),
                        ("run_id".into(), JsonValue::String("run-corrupt".into())),
                    ]),
                },
            )
            .unwrap();

        let err = rig
            .coordinator
            .stop_session(
                "a1",
                "human:op",
                Some("p1"),
                Some(Duration::from_secs(1)),
                false,
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::IntegrityFailure);
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String("lifecycle_stop_intent_corrupt".into()))
        );
        assert!(
            rig.store.get("runner-running", "p1:a1").unwrap().is_some(),
            "runner-running row must NOT be deleted when stop-intent record is corrupt"
        );
    }
}

#[test]
fn part1_p2_flush_refusals_consistent_reporting_fixture_guard_and_idempotent_deregister() {
    // Partial, Unconfirmed, and timed-out Pending flush MUST fail closed.
    for (bad_status, timed_out) in [
        (RecoveryFlushStatus::Partial, false),
        (RecoveryFlushStatus::Unconfirmed, false),
        (RecoveryFlushStatus::Pending, true),
    ] {
        let mut rig = host_stop_tests::rig_for_r2(vec![None]);
        let lc = Arc::new(ProdShapeLifecycle {
            trees: Mutex::new(vec![prod_shape_tree(
                "boot-r3",
                8889,
                "12346",
                "run-flush",
                "att-1",
                "a1",
            )]),
            close_status: Mutex::new(TreeCloseStatus::VerifiedDead),
            closed: Mutex::new(vec![]),
            deregistered: Mutex::new(vec![]),
            corrupt_stop_intent: AtomicBool::new(false),
        });
        let msgs = Arc::new(ConfigurableMessages {
            status: Mutex::new(bad_status.clone()),
            timed_out_op: AtomicBool::new(timed_out),
        });
        rig.coordinator._clock = Arc::new(VerifiedClock);
        rig.coordinator._lifecycle = lc.clone();
        rig.coordinator._messages = msgs;
        rig.store
            .insert(
                "runner-running",
                &InsertRecord {
                    id: "p1:a1".into(),
                    fields: BTreeMap::from([
                        ("project_id".into(), JsonValue::String("p1".into())),
                        ("agent_id".into(), JsonValue::String("a1".into())),
                        ("pid".into(), JsonValue::Number(JsonNumber::Unsigned(4004))),
                        ("run_id".into(), JsonValue::String("run-flush".into())),
                    ]),
                },
            )
            .unwrap();
        let err = rig
            .coordinator
            .stop_session(
                "a1",
                "human:op",
                Some("p1"),
                Some(Duration::from_secs(1)),
                false,
            )
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Conflict);
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String(
                "lifecycle_quiesce_flush_unconfirmed".into()
            )),
            "flush ({bad_status:?}, timed_out={timed_out}) must fail closed"
        );
        assert!(lc.closed.lock().unwrap().is_empty());
        assert!(rig.store.get("runner-running", "p1:a1").unwrap().is_some());
    }

    // `fixture_guard` rejects root_pid == 0, empty boot_identity, and owner_epoch == 0.
    let work = WorkIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-fg".into(),
        scope: scope(),
        reason_code: "session_run".into(),
        project_id: "p1".into(),
        agent_id: "a1".into(),
        run_id: "run-fg".into(),
        session_id: "s1".into(),
        turn_id: Some("t1".into()),
        attempt_id: "att-fg".into(),
        request_message_ids: vec!["m1".into()],
        task_ids: vec![],
        runtime_id: "runtime.r".into(),
        mode: "agent".into(),
        context_identity_ref: "ctx".into(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    let deadline = PlatformDeadline {
        operation_id: "op-fg".into(),
        phase: "run".into(),
        remaining_ms: 5_000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Verified,
    };
    let guard =
        super::super::host_retained::lifecycle_guard::fixture_guard(&work, &deadline).unwrap();
    let mut bad_pid = prod_shape_tree("boot-fg", 0, "10", "run-fg", "att-fg", "a1");
    assert!(
        guard.register_tree(&bad_pid).is_err(),
        "fixture_guard must reject root_pid == 0"
    );
    bad_pid.root_pid = 42;
    bad_pid.boot_identity.clear();
    assert!(
        guard.register_tree(&bad_pid).is_err(),
        "fixture_guard must reject empty boot_identity"
    );

    // Idempotent deregister_tree returning Ok(false) (already absent) still releases claim.
    struct AlreadyAbsentLifecycle {
        released: AtomicBool,
    }
    impl LifecycleService for AlreadyAbsentLifecycle {
        fn current_claim_epoch(&self, _: &PlatformScope, _: &str) -> R<u64> {
            Ok(0)
        }
        fn register_tree(&self, t: &ProcessTreeIdentity) -> R<TreeRegistrationResult> {
            Ok(TreeRegistrationResult {
                interface_revision: t.interface_revision.clone(),
                schema_version: t.schema_version,
                request_id: t.request_id.clone(),
                scope: t.scope.clone(),
                reason_code: t.reason_code.clone(),
                status: TreeRegistrationStatus::Registered,
                tree: Some(t.clone()),
            })
        }
        fn deregister_tree(&self, _: &ProcessTreeIdentity) -> R<bool> {
            Ok(false)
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
                    claim_ref: "absent-claim-1".into(),
                }),
            })
        }
        fn release_claim(&self, req: &LifecycleClaimReleaseRequest) -> R<LifecycleClaimResult> {
            self.released.store(true, Ordering::SeqCst);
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
        fn liveness(&self, _: &TreeLivenessRequest) -> R<TreeLivenessResult> {
            unreachable!()
        }
        fn close(&self, _: &TreeCloseRequest) -> R<TreeCloseResult> {
            unreachable!()
        }
    }
    let absent_lc = Arc::new(AlreadyAbsentLifecycle {
        released: AtomicBool::new(false),
    });
    let g2 = LifecycleSessionGuard::acquire(absent_lc.clone(), &work, &deadline).unwrap();
    let valid_tree = prod_shape_tree("boot-fg", 42, "10", "run-fg", "att-fg", "a1");
    g2.register_tree(&valid_tree).unwrap();
    g2.finish().unwrap();
    assert!(absent_lc.released.load(Ordering::SeqCst));
}

#[test]
fn pmg17_stop_terminal() {
    // PID-gone stop that closes an open run record reports stopped=true (consistent reporting).
    let mut rig = host_stop_tests::rig_for_r2(vec![None]);
    let lc = Arc::new(ProdShapeLifecycle {
        trees: Mutex::new(vec![]),
        close_status: Mutex::new(TreeCloseStatus::VerifiedDead),
        closed: Mutex::new(vec![]),
        deregistered: Mutex::new(vec![]),
        corrupt_stop_intent: AtomicBool::new(false),
    });
    rig.coordinator._clock = Arc::new(VerifiedClock);
    rig.coordinator._lifecycle = lc;
    let ids = super::super::host_run_record::RunIds {
        account_label: None,
        runtime_labels: Default::default(),
        project_id: "p1".into(),
        agent_id: "a1".into(),
        run_id: "run-pid-gone-open".into(),
        session_id: "s-pid-gone".into(),
        attempt_id: "att-pid-gone".into(),
        runtime_id: "openai.codex".into(),
        model: None,
        effort: None,
        task_ids: vec![],
    };
    super::super::host_run_record::record_open(
        &rig.store,
        &ids,
        "2026-12-18T00:00:00.000Z",
        super::super::host_run_record::OpenAction::Open,
        None,
        Ok("live"),
    )
    .unwrap();
    rig.store
        .insert(
            "runner-running",
            &InsertRecord {
                id: "p1:a1".into(),
                fields: BTreeMap::from([
                    ("project_id".into(), JsonValue::String("p1".into())),
                    ("agent_id".into(), JsonValue::String("a1".into())),
                    ("pid".into(), JsonValue::Number(JsonNumber::Unsigned(4099))),
                    (
                        "run_id".into(),
                        JsonValue::String("run-pid-gone-open".into()),
                    ),
                ]),
            },
        )
        .unwrap();
    let res = rig
        .coordinator
        .stop_session(
            "a1",
            "human:op",
            Some("p1"),
            Some(Duration::from_secs(1)),
            false,
        )
        .unwrap();
    assert_eq!(
        match &res {
            JsonValue::Object(m) => (m.get("stopped"), m.get("runClosed")),
            _ => (None, None),
        },
        (Some(&JsonValue::Bool(true)), Some(&JsonValue::Bool(true))),
        "closing an open run record on dead PID must report stopped=true (got {res:?})"
    );
    use super::super::host_run_reads;
    let runs = host_run_reads::list_runs(&rig.store).unwrap();
    assert_eq!(runs.len(), 1);
    assert_ne!(
        runs[0].status,
        wefton_feature_ports::sessions::RunStatus::Running
    );
    assert!(runs[0].ended_at.is_some());
    let summary = host_run_reads::runner_summary_for(&rig.store, "p1").unwrap();
    assert!(
        matches!(summary,JsonValue::Object(m) if m.get("running_count")==Some(&JsonValue::Number(JsonNumber::Unsigned(0))))
    );
    let idle = rig
        .coordinator
        .stop_session("a1", "human:op", Some("p1"), None, false)
        .unwrap();
    assert!(
        matches!(idle,JsonValue::Object(m) if m.get("reason")==Some(&JsonValue::String("no_running_session".into())))
    );
}
