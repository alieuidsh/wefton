//! ACCEPTANCE:
//! Regression tests for host service recovery.

use crate::host_svc_01_support as support;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use support::{
    AdvancingClock, R, RecordingRecovery, TrackedProcess, WiredState, acquire_req, make_supervisor,
    reason_of, release_req, scope, tree_identity,
};
use wefton_contracts::{
    platform_records as records, platform_recovery_records as recovery,
    platform_tree_records as tree,
};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::owner_process::OwnerProcessStatus;
use wefton_feature_ports::lifecycle::{
    LifecycleClaimAcquireRequest, LifecycleClaimReleaseRequest, LifecycleService,
};
use wefton_feature_ports::lifecycle_events::LifecycleEvents;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_lifecycle::supervisor::{
    self, CoordinatorAdmission, CoordinatorReason, StopIntentReason,
};
use wefton_lifecycle::thin_client::{self, HostServiceQuery};
use wefton_state_ports::store::{InsertRecord, StorePort};

#[test]
fn part3_p1_1_quiesce_delete_does_not_clobber_concurrent_replacement() {
    let state = WiredState::new();
    let clock = AdvancingClock::new(10_000);
    let proc_port = TrackedProcess::alive();
    let rec = Arc::new(RecordingRecovery::default());
    let (sup, _) = make_supervisor(state.clone(), clock.clone(), proc_port.clone(), rec);

    let c1 = sup
        .acquire_claim(&acquire_req("o1", 1, 0, "r-race"))
        .unwrap()
        .claim
        .unwrap();
    let t1 = tree_identity("tree-race", &c1.claim_ref, 1, 100);
    sup.register_tree(&t1).unwrap();

    // Simulate a new owner replacing `tree-race` in the durable store mid-quiesce (version 1 -> 2).
    let port = state.port.clone();
    *proc_port.on_close.lock().unwrap() = Some(Box::new(move |_| {
        port.update("lifecycle-trees", "tree-race", Some(1), &mut |row| {
            row.fields.insert(
                "root_pid".into(),
                JsonValue::Number(JsonNumber::Unsigned(200)),
            );
            Ok(None)
        })
        .expect("concurrent replacement");
    }));

    let rev = supervisor::persist_stop_intent(&sup, &scope(), StopIntentReason::AppExit).unwrap();
    let ev = recovery::LifecycleEvent {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-q-race".into(),
        scope: scope(),
        reason_code: "stop".into(),
        event_id: "ev-q-race".into(),
        event_sequence: rev,
        boot_identity: "boot-test-1".into(),
        login_session_identity: "user-1".into(),
        event: recovery::LifecycleEventKind::IntentionalStop,
        observed_at: clock.now(),
        notice_deadline: None,
        clock_evidence: records::ClockEvidence::Verified,
        stop_intent_revision: rev,
        relaunch_attempt_ledger_ref: None,
    };
    let res = supervisor::quiesce(&sup, &ev);
    let remaining = sup.list_registered_trees(&scope()).unwrap();
    assert_eq!(
        remaining.len(),
        1,
        "quiesce must never delete a concurrently replaced live row (res={res:?})"
    );
    assert_eq!(remaining[0].root_pid, 200);
}

#[test]
fn part3_p1_2_quiesce_and_thin_client_stop_refuse_unconfirmed_clock() {
    let state = WiredState::new();
    let clock = AdvancingClock::new(10_000);
    let proc_port = TrackedProcess::alive();
    let rec = Arc::new(RecordingRecovery::default());
    let (sup, ledger) = make_supervisor(state, clock.clone(), proc_port, rec.clone());

    let c1 = sup
        .acquire_claim(&acquire_req("o1", 1, 0, "r-clk"))
        .unwrap()
        .claim
        .unwrap();
    sup.register_tree(&tree_identity("tree-clk", &c1.claim_ref, 1, 101))
        .unwrap();
    let rev = supervisor::persist_stop_intent(&sup, &scope(), StopIntentReason::AppExit).unwrap();

    let ev = recovery::LifecycleEvent {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-unconf".into(),
        scope: scope(),
        reason_code: "stop".into(),
        event_id: "ev-unconf".into(),
        event_sequence: rev,
        boot_identity: "boot-test-1".into(),
        login_session_identity: "user-1".into(),
        event: recovery::LifecycleEventKind::IntentionalStop,
        observed_at: clock.now(),
        notice_deadline: None,
        clock_evidence: records::ClockEvidence::Unconfirmed,
        stop_intent_revision: rev,
        relaunch_attempt_ledger_ref: None,
    };
    let err = supervisor::quiesce(&sup, &ev).unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(reason_of(&err), Some("lifecycle_quiesce_clock_unconfirmed"));
    assert!(rec.flushed_work_ids.lock().unwrap().is_empty());
    assert_eq!(sup.list_registered_trees(&scope()).unwrap().len(), 1);

    // Thin client Stop with unavailable clock boot_identity must also fail closed.
    clock.boot_ok.store(false, Ordering::SeqCst);
    let base = records::PlatformScope {
        project_id: None,
        ..scope()
    };
    let tc_err = thin_client::evaluate_query(
        &sup,
        &ledger,
        &base,
        999,
        "boot-test-1",
        &HostServiceQuery::Stop {
            project_id: "proj-1".into(),
        },
    )
    .unwrap_err();
    assert_eq!(tc_err.code, ErrorCode::Conflict);
    assert_eq!(
        reason_of(&tc_err),
        Some("lifecycle_quiesce_clock_unconfirmed")
    );
    assert_eq!(sup.list_registered_trees(&scope()).unwrap().len(), 1);
}

#[test]
fn part5_p1_1_request_coordinator_fails_closed_on_unconfirmed_existing_tree() {
    let state = WiredState::new();
    let clock = AdvancingClock::new(10_000);
    let proc_port = TrackedProcess::alive();
    proc_port.set_liveness(tree::TreeLivenessStatus::Unconfirmed);
    proc_port.set_owner_status(OwnerProcessStatus::Unconfirmed);
    let rec = Arc::new(RecordingRecovery::default());
    let (sup, _) = make_supervisor(state, clock, proc_port.clone(), rec);

    let c1 = sup
        .acquire_claim(&acquire_req("coord", 1, 0, "coordinator:proj-1"))
        .unwrap()
        .claim
        .unwrap();
    sup.register_tree(&tree_identity("coordinator:proj-1", &c1.claim_ref, 1, 555))
        .unwrap();

    // Unconfirmed existing coordinator MUST fail closed as Unconfirmed (never Admitted!).
    assert_eq!(
        supervisor::request_coordinator(&sup, &scope(), CoordinatorReason::WorkArrival).unwrap(),
        CoordinatorAdmission::Unconfirmed
    );

    // IdentityMismatch from check_fresh_identity without confirmed Dead also fails closed.
    proc_port.set_liveness(tree::TreeLivenessStatus::IdentityMismatch);
    assert_eq!(
        supervisor::request_coordinator(&sup, &scope(), CoordinatorReason::WorkArrival).unwrap(),
        CoordinatorAdmission::Unconfirmed
    );

    // Only confirmed Dead falls through to ledger admission.
    proc_port.set_liveness(tree::TreeLivenessStatus::Dead);
    assert_eq!(
        supervisor::request_coordinator(&sup, &scope(), CoordinatorReason::WorkArrival).unwrap(),
        CoordinatorAdmission::Admitted
    );
}

#[test]
fn part5_p1_2_lifecycle_service_default_methods_fail_closed() {
    struct MinimalLifecycle;
    impl LifecycleService for MinimalLifecycle {
        fn register_tree(&self, _: &tree::ProcessTreeIdentity) -> R<tree::TreeRegistrationResult> {
            unreachable!()
        }
        fn acquire_claim(&self, _: &LifecycleClaimAcquireRequest) -> R<tree::LifecycleClaimResult> {
            unreachable!()
        }
        fn release_claim(&self, _: &LifecycleClaimReleaseRequest) -> R<tree::LifecycleClaimResult> {
            unreachable!()
        }
        fn liveness(&self, _: &tree::TreeLivenessRequest) -> R<tree::TreeLivenessResult> {
            unreachable!()
        }
        fn close(&self, _: &tree::TreeCloseRequest) -> R<tree::TreeCloseResult> {
            unreachable!()
        }
    }

    let svc = MinimalLifecycle;
    let t = tree_identity("t1", "c1", 1, 10);
    assert_eq!(
        svc.deregister_tree(&t).unwrap_err().code,
        ErrorCode::Unsupported
    );
    assert_eq!(
        svc.list_registered_trees(&scope()).unwrap_err().code,
        ErrorCode::Unsupported
    );
    assert_eq!(
        svc.current_claim_epoch(&scope(), "res").unwrap_err().code,
        ErrorCode::Unsupported
    );
}

#[test]
fn part3_and_part5_p2_durable_claim_guard_full_deregister_liveness_seq_zero_epoch_and_recover() {
    let state = WiredState::new();
    let clock = AdvancingClock::new(20_000);
    let proc_port = TrackedProcess::alive();
    proc_port.set_liveness(tree::TreeLivenessStatus::Unconfirmed);
    proc_port.set_owner_status(OwnerProcessStatus::AliveMatch);
    let rec = Arc::new(RecordingRecovery::default());
    rec.reconcile_ok.store(true, Ordering::SeqCst);
    let (sup1, _) = make_supervisor(state.clone(), clock.clone(), proc_port.clone(), rec);

    // `owner_epoch` == 0 is refused at acquire.
    let zero_err = sup1
        .acquire_claim(&acquire_req("o0", 0, 0, "res-zero"))
        .unwrap_err();
    assert_eq!(zero_err.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&zero_err), Some("lifecycle_claim_invalid"));

    // Public liveness uses probe_owner_process fallback when check_fresh_identity is Unconfirmed.
    let c1 = sup1
        .acquire_claim(&acquire_req("o1", 1, 0, "res-1"))
        .unwrap()
        .claim
        .unwrap();
    let t1 = tree_identity("tree-1", &c1.claim_ref, 1, 300);
    sup1.register_tree(&t1).unwrap();
    let live = sup1
        .liveness(&tree::TreeLivenessRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "lv-1".into(),
            scope: scope(),
            reason_code: "check".into(),
            tree: t1.clone(),
            fresh: true,
            deadline: records::PlatformDeadline {
                operation_id: "lv-1".into(),
                phase: "lv".into(),
                remaining_ms: 2_000,
                absolute_not_after_utc: None,
                clock_evidence: records::ClockEvidence::Verified,
            },
        })
        .unwrap();
    assert_eq!(live.status, tree::TreeLivenessStatus::AliveMatch);

    // `deregister_tree` verifies root_pid, root_start_identity, work_identity_ref.
    let mut wrong_pid = t1.clone();
    wrong_pid.root_pid = 999;
    let mismatch = sup1.deregister_tree(&wrong_pid).unwrap_err();
    assert_eq!(mismatch.code, ErrorCode::Conflict);
    assert_eq!(reason_of(&mismatch), Some("lifecycle_tree_owner_mismatch"));

    // `claim_has_live_trees` scans durable lifecycle-trees even if local_trees didn't track it.
    let orig_row = state
        .port
        .get("lifecycle-trees", "tree-1")
        .unwrap()
        .unwrap();
    let mut extra_fields = orig_row.fields.clone();
    extra_fields.insert("tree_id".into(), JsonValue::String("tree-1-orphan".into()));
    state
        .port
        .insert(
            "lifecycle-trees",
            &InsertRecord {
                id: "tree-1-orphan".into(),
                fields: extra_fields,
            },
        )
        .unwrap();
    // Deregister tree-1 so sup1's local_trees for c1 is empty; release_claim MUST still see durable tree-1-orphan!
    assert!(sup1.deregister_tree(&t1).unwrap());
    let blocked = sup1.release_claim(&release_req(&c1)).unwrap_err();
    assert_eq!(blocked.code, ErrorCode::Conflict);
    assert_eq!(reason_of(&blocked), Some("lifecycle_claim_has_live_trees"));

    // Equal event_sequence with new event_id is Stale, and dispatch takes a lock.
    let ev10 = recovery::LifecycleEvent {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-10".into(),
        scope: scope(),
        reason_code: "r".into(),
        event_id: "ev-10a".into(),
        event_sequence: 10,
        boot_identity: "boot-test-1".into(),
        login_session_identity: "user-1".into(),
        event: recovery::LifecycleEventKind::Resume,
        observed_at: clock.now(),
        notice_deadline: None,
        clock_evidence: records::ClockEvidence::Verified,
        stop_intent_revision: 0,
        relaunch_attempt_ledger_ref: None,
    };
    assert_eq!(
        sup1.dispatch_event(&ev10).unwrap().status,
        recovery::LifecycleEventStatus::Accepted
    );
    let mut ev10_b = ev10;
    ev10_b.event_id = "ev-10b".into();
    assert_eq!(
        sup1.dispatch_event(&ev10_b).unwrap().status,
        recovery::LifecycleEventStatus::Stale
    );
    assert!(
        state
            .inner()
            .lock_history
            .lock()
            .unwrap()
            .iter()
            .any(|k| k.starts_with("lifecycle-events-")),
        "dispatch_event must acquire per-project advisory lock"
    );

    // `write_stop_intent` takes advisory lock.
    let _ = supervisor::persist_stop_intent(&sup1, &scope(), StopIntentReason::UserPause).unwrap();
    assert!(
        state
            .inner()
            .lock_history
            .lock()
            .unwrap()
            .iter()
            .any(|k| k.starts_with("lifecycle-stop-intent-")),
        "write_stop_intent must acquire per-project advisory lock"
    );

    // Recover preserves unconfirmed items even when recovery.reconcile returns Ok,
    // and reflects dead-tree prune failure instead of claiming Restarted.
    proc_port.set_liveness(tree::TreeLivenessStatus::Unconfirmed);
    proc_port.set_owner_status(OwnerProcessStatus::Unconfirmed);
    let rec_req = recovery::RecoveryReconcileRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-rec".into(),
        scope: scope(),
        reason_code: "resume".into(),
        recovery_id: "rec-1".into(),
        event_id: "ev-rec".into(),
        owner_epoch: 1,
        work_ids: vec![t1.work_identity_ref.clone()],
        checkpoint_revision: 0,
        stop_intent_revision: 1,
        deadline: records::PlatformDeadline {
            operation_id: "op-rec".into(),
            phase: "rec".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: records::ClockEvidence::Verified,
        },
        cancel_ref: "c-rec".into(),
    };
    let rec_res = supervisor::recover(&sup1, &rec_req).unwrap();
    assert_eq!(rec_res.status, recovery::RecoveryReconcileStatus::Pending);
    assert!(
        rec_res
            .items
            .iter()
            .any(|i| i.reason_code == "tree_liveness_unconfirmed"),
        "local unconfirmed tree items must be preserved even when reconcile() returns Ok"
    );

    // Dead tree whose deregister fails must NOT be reported as tree_dead_pruned / Complete!
    proc_port.set_liveness(tree::TreeLivenessStatus::Dead);
    state.inner().fail_delete_once.store(true, Ordering::SeqCst);
    let rec_res2 = supervisor::recover(&sup1, &rec_req).unwrap();
    assert_eq!(rec_res2.status, recovery::RecoveryReconcileStatus::Pending);
    assert!(
        rec_res2
            .items
            .iter()
            .any(|i| i.reason_code == "tree_dead_prune_failed"),
        "failed dead-tree prune must be reported as prune failed, not Restarted"
    );
}
