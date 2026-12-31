//! ACCEPTANCE:

use crate::host_svc_01_support as support;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use support::{
    AdvancingClock, RecordingRecovery, TrackedProcess, WiredState, acquire_req, make_supervisor,
    reason_of, release_req, scope, tree_identity,
};
use wefton_contracts::{
    platform_records as records, platform_recovery_records as recovery,
    platform_tree_records as tree,
};
use wefton_execution_ports::clock::ClockPort;
use wefton_feature_ports::lifecycle::LifecycleService;
use wefton_foundation::core_error::ErrorCode;
use wefton_lifecycle::supervisor::{self, StopIntentReason};

#[test]
fn acceptance_a_register_requires_held_claim_and_refuses_live_duplicate_across_supervisors() {
    let state = WiredState::new();
    let clock = AdvancingClock::new(1_000);
    let proc_port = TrackedProcess::alive();
    let recovery = Arc::new(RecordingRecovery::default());
    let (sup1, _) = make_supervisor(
        state.clone(),
        clock.clone(),
        proc_port.clone(),
        recovery.clone(),
    );
    let (sup2, _) = make_supervisor(state, clock, proc_port.clone(), recovery);

    // Unowned registration (no held claim) must fail closed.
    let unowned = tree_identity("tree-1", "i04-1", 1, 100);
    let err = sup1.register_tree(&unowned).unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(reason_of(&err), Some("lifecycle_claim_not_held"));

    // Acquire claim on sup1 and register live tree.
    let c1 = sup1
        .acquire_claim(&acquire_req("owner-1", 1, 0, "res-1"))
        .unwrap()
        .claim
        .unwrap();
    let t1 = tree_identity("tree-1", &c1.claim_ref, 1, 100);
    let reg = sup1.register_tree(&t1).unwrap();
    assert_eq!(reg.status, tree::TreeRegistrationStatus::Registered);

    // Duplicate register on same supervisor is refused with Conflict + stable reason.
    let dup = sup1.register_tree(&t1).unwrap_err();
    assert_eq!(dup.code, ErrorCode::Conflict);
    assert_eq!(reason_of(&dup), Some("lifecycle_tree_already_registered"));

    // Second supervisor with its own claim on another resource attempting to register the SAME live tree_id is refused.
    let c2 = sup2
        .acquire_claim(&acquire_req("owner-2", 2, 0, "res-2"))
        .unwrap()
        .claim
        .unwrap();
    let t2 = tree_identity("tree-1", &c2.claim_ref, 2, 200);
    let cross = sup2.register_tree(&t2).unwrap_err();
    assert_eq!(cross.code, ErrorCode::Conflict);
    assert_eq!(reason_of(&cross), Some("lifecycle_tree_already_registered"));

    // Confirmed-dead takeover: once prior tree is confirmed Dead, sup2 replaces it atomically.
    proc_port.set_liveness(tree::TreeLivenessStatus::Dead);
    let replaced = sup2.register_tree(&t2).unwrap();
    assert_eq!(replaced.status, tree::TreeRegistrationStatus::Registered);
    assert_eq!(replaced.tree.unwrap().root_pid, 200);
}

#[test]
fn acceptance_b_claim_release_reacquire_stale_epoch_and_retry_state_preserved() {
    let state = WiredState::new();
    let clock = AdvancingClock::new(1_000);
    let proc_port = TrackedProcess::alive();
    let recovery = Arc::new(RecordingRecovery::default());
    let (sup1, _) = make_supervisor(
        state.clone(),
        clock.clone(),
        proc_port.clone(),
        recovery.clone(),
    );
    let (sup2, _) = make_supervisor(state.clone(), clock, proc_port, recovery);

    let c1 = sup1
        .acquire_claim(&acquire_req("owner-1", 1, 0, "res-a"))
        .unwrap()
        .claim
        .unwrap();
    let t1 = tree_identity("tree-a", &c1.claim_ref, 1, 111);
    sup1.register_tree(&t1).unwrap();

    // Cannot release claim while registered tree is still active under that claim.
    let blocked = sup1.release_claim(&release_req(&c1)).unwrap_err();
    assert_eq!(blocked.code, ErrorCode::Conflict);
    assert_eq!(reason_of(&blocked), Some("lifecycle_claim_has_live_trees"));

    // Deregister tree, then simulate lock release failure once -> retry state must remain!
    assert!(sup1.deregister_tree(&t1).unwrap());
    state
        .inner()
        .fail_release_once
        .store(true, Ordering::SeqCst);
    let release_err = sup1.release_claim(&release_req(&c1)).unwrap_err();
    assert_eq!(release_err.code, ErrorCode::IoError);

    // Retry release succeeds because retry state was retained.
    let rel = sup1.release_claim(&release_req(&c1)).unwrap();
    assert_eq!(rel.status, tree::LifecycleClaimStatus::Released);

    // Stale-epoch acquire (expected_fencing_revision = 0 when persisted is 1) is refused as Stale.
    let stale = sup2
        .acquire_claim(&acquire_req("owner-2", 2, 0, "res-a"))
        .unwrap();
    assert_eq!(stale.status, tree::LifecycleClaimStatus::Stale);

    // Current-epoch acquire succeeds.
    let c2 = sup2
        .acquire_claim(&acquire_req("owner-2", 2, 1, "res-a"))
        .unwrap();
    assert_eq!(c2.status, tree::LifecycleClaimStatus::Acquired);
}

#[test]
fn acceptance_c_quiesce_after_long_session_rejects_resume_and_retains_retry_on_close_failure() {
    let state = WiredState::new();
    let clock = AdvancingClock::new(1_000);
    let proc_port = TrackedProcess::alive();
    let recovery = Arc::new(RecordingRecovery::default());
    let (sup, _) = make_supervisor(state, clock.clone(), proc_port.clone(), recovery);

    let c1 = sup
        .acquire_claim(&acquire_req("owner-1", 1, 0, "res-q"))
        .unwrap()
        .claim
        .unwrap();
    let t1 = tree_identity("tree-q", &c1.claim_ref, 1, 333);
    sup.register_tree(&t1).unwrap();

    // Advance session lifetime beyond 5000 ms (6000 ms): must NOT consume shutdown budget!
    clock.advance(6_000);

    // Resume event must be refused and must NOT close registered trees.
    let resume_event = recovery::LifecycleEvent {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-resume".into(),
        scope: scope(),
        reason_code: "resume".into(),
        event_id: "ev-resume".into(),
        event_sequence: 1,
        boot_identity: "boot-test-1".into(),
        login_session_identity: "login-1".into(),
        event: recovery::LifecycleEventKind::Resume,
        observed_at: clock.now(),
        notice_deadline: None,
        clock_evidence: records::ClockEvidence::Verified,
        stop_intent_revision: 0,
        relaunch_attempt_ledger_ref: None,
    };
    let resume_err = supervisor::quiesce(&sup, &resume_event).unwrap_err();
    assert_eq!(resume_err.code, ErrorCode::InvalidInput);
    assert_eq!(
        reason_of(&resume_err),
        Some("lifecycle_quiesce_invalid_event")
    );
    assert!(proc_port.closed_ids.lock().unwrap().is_empty());

    // Persist stop intent, then fail close_tree -> error propagates and tree remains registered for retry.
    let rev =
        supervisor::persist_stop_intent(&sup, &scope(), StopIntentReason::SessionStop).unwrap();
    assert_eq!(rev, 1);
    assert_eq!(sup.stop_intent_revision(&scope()).unwrap(), 1);

    proc_port.set_close_status(tree::TreeCloseStatus::CleanupUnconfirmed);
    let stop_event = recovery::LifecycleEvent {
        event_id: "ev-stop-1".into(),
        event_sequence: 2,
        event: recovery::LifecycleEventKind::IntentionalStop,
        observed_at: clock.now(),
        stop_intent_revision: rev,
        ..resume_event
    };
    let fail_err = supervisor::quiesce(&sup, &stop_event).unwrap_err();
    assert_eq!(fail_err.code, ErrorCode::Conflict);
    assert_eq!(
        reason_of(&fail_err),
        Some("lifecycle_quiesce_cleanup_unconfirmed")
    );
    // Tree must still be in durable registry for retry!
    assert_eq!(sup.list_registered_trees(&scope()).unwrap().len(), 1);

    // Retry quiesce with close succeeding -> flushes recovery records and closes tree.
    proc_port.set_close_status(tree::TreeCloseStatus::VerifiedDead);
    let quiesced = supervisor::quiesce(&sup, &stop_event).unwrap();
    assert_eq!(
        quiesced.flush.status,
        recovery::RecoveryFlushStatus::Durable
    );
    assert_eq!(quiesced.close.len(), 1);
    assert_eq!(quiesced.close[0].tree_id, "tree-q");
    assert!(sup.list_registered_trees(&scope()).unwrap().is_empty());
}
