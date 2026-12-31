//! ACCEPTANCE:
//! Regression tests for host service recovery.

use crate::host_svc_01_support as support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, UNIX_EPOCH};
use support::{
    AdvancingClock, RecordingRecovery, TrackedProcess, WiredState, acquire_req, make_supervisor,
    reason_of, release_req, scope, tree_identity,
};
use wefton_contracts::{
    platform_records as records, platform_recovery_records as recovery,
    platform_tree_records as tree,
};
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::os_events::OsEventSource;
use wefton_execution_ports::owner_process::OwnerProcessStatus;
use wefton_feature_ports::lifecycle::LifecycleService;
use wefton_feature_ports::lifecycle_events::LifecycleEvents;
use wefton_foundation::core_error::ErrorCode;
use wefton_lifecycle::relaunch_ledger::{self, RelaunchPolicy};
use wefton_lifecycle::supervisor::{
    self, CoordinatorAdmission, CoordinatorReason, StopIntentReason,
};
use wefton_lifecycle::thin_client::{self, HostServiceQuery};
use wefton_state_ports::store::{LockOptions, StorePort};

fn stop_event(
    clock: &dyn ClockPort,
    event_id: &str,
    seq: u64,
    rev: u64,
    notice_ms: Option<u64>,
) -> recovery::LifecycleEvent {
    recovery::LifecycleEvent {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: format!("req-{event_id}"),
        scope: scope(),
        reason_code: "stop".into(),
        event_id: event_id.into(),
        event_sequence: seq,
        boot_identity: "boot-test-1".into(),
        login_session_identity: "user-1".into(),
        event: recovery::LifecycleEventKind::IntentionalStop,
        observed_at: clock.now(),
        notice_deadline: notice_ms.map(|ms| records::PlatformDeadline {
            operation_id: format!("op-{event_id}"),
            phase: "quiesce".into(),
            remaining_ms: ms,
            absolute_not_after_utc: None,
            clock_evidence: records::ClockEvidence::Verified,
        }),
        clock_evidence: records::ClockEvidence::Verified,
        stop_intent_revision: rev,
        relaunch_attempt_ledger_ref: None,
    }
}

#[test]
fn part2_p1_1_quiesce_does_not_delete_delete_reinsert_version_one_replacement() {
    let state = WiredState::new();
    let clock = AdvancingClock::new(10_000);
    let proc_port = TrackedProcess::alive();
    let rec = Arc::new(RecordingRecovery::default());
    let (sup, _) = make_supervisor(state, clock.clone(), proc_port.clone(), rec);

    let c1 = sup
        .acquire_claim(&acquire_req("o1", 1, 0, "r-reinsert"))
        .unwrap()
        .claim
        .unwrap();
    let t1 = tree_identity("tree-reinsert", &c1.claim_ref, 1, 100);
    sup.register_tree(&t1).unwrap();

    // During close of PID 100, deregister PID 100, release epoch 1, acquire epoch 2,
    // and register PID 200 under the same tree_id (reusing store version 1!).
    let sup_clone = sup.clone();
    let c1_clone = c1.clone();
    let t1_clone = t1.clone();
    *proc_port.on_close.lock().unwrap() = Some(Box::new(move |_| {
        assert!(sup_clone.deregister_tree(&t1_clone).unwrap());
        assert_eq!(
            sup_clone
                .release_claim(&release_req(&c1_clone))
                .unwrap()
                .status,
            tree::LifecycleClaimStatus::Released
        );
        let c2 = sup_clone
            .acquire_claim(&acquire_req("o2", 2, 1, "r-reinsert"))
            .unwrap()
            .claim
            .unwrap();
        let t2 = tree_identity("tree-reinsert", &c2.claim_ref, 2, 200);
        sup_clone.register_tree(&t2).unwrap();
    }));

    let rev = supervisor::persist_stop_intent(&sup, &scope(), StopIntentReason::AppExit).unwrap();
    let ev = stop_event(clock.as_ref(), "ev-reinsert", rev, rev, None);
    let res = supervisor::quiesce(&sup, &ev);
    let remaining = sup.list_registered_trees(&scope()).unwrap();
    assert!(
        res.is_err(),
        "quiesce must refuse rather than clobber a replacement owner (got {res:?})"
    );
    assert_eq!(
        remaining.len(),
        1,
        "replacement PID 200 row (reused version 1) must survive quiesce"
    );
    assert_eq!(remaining[0].root_pid, 200);
    assert_eq!(remaining[0].owner_epoch, 2);
}

#[test]
fn part2_p1_2_public_liveness_fallback_never_overrides_scope_or_evidence_refusal() {
    let state = WiredState::new();
    let clock = AdvancingClock::new(10_000);
    let proc_port = TrackedProcess::alive();
    proc_port.set_liveness(tree::TreeLivenessStatus::Unconfirmed);
    proc_port.set_owner_status(OwnerProcessStatus::AliveMatch);
    let rec = Arc::new(RecordingRecovery::default());
    let (sup, _) = make_supervisor(state, clock, proc_port.clone(), rec);

    let c1 = sup
        .acquire_claim(&acquire_req("o1", 1, 0, "r-scope"))
        .unwrap()
        .claim
        .unwrap();
    let t1 = tree_identity("tree-scope", &c1.claim_ref, 1, 301);
    sup.register_tree(&t1).unwrap();

    // 1) Cross-project scope mismatch MUST stay Unconfirmed even when owner probe is AliveMatch.
    let mut other_scope = scope();
    other_scope.project_id = Some("proj-2".into());
    let cross = sup
        .liveness(&tree::TreeLivenessRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "lv-cross".into(),
            scope: other_scope,
            reason_code: "check".into(),
            tree: t1.clone(),
            fresh: true,
            deadline: support::deadline("lv-cross", 2_000),
        })
        .unwrap();
    assert_eq!(
        cross.status,
        tree::TreeLivenessStatus::Unconfirmed,
        "scope mismatch must never be overridden by owner process fallback"
    );

    // 2) Missing supervision_ref MUST stay Unconfirmed even when owner probe is AliveMatch.
    let mut missing_sup = t1.clone();
    missing_sup.supervision_ref.clear();
    let bad_field = sup
        .liveness(&tree::TreeLivenessRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "lv-missing".into(),
            scope: scope(),
            reason_code: "check".into(),
            tree: missing_sup,
            fresh: true,
            deadline: support::deadline("lv-missing", 2_000),
        })
        .unwrap();
    assert_eq!(bad_field.status, tree::TreeLivenessStatus::Unconfirmed);

    // 3) Rejected evidence from check_fresh_identity (AliveMatch without matching evidence)
    //    MUST stay Unconfirmed rather than falling back to owner probe.
    proc_port.set_liveness(tree::TreeLivenessStatus::AliveMatch);
    proc_port
        .omit_liveness_evidence
        .store(true, Ordering::SeqCst);
    let rejected_ev = sup
        .liveness(&tree::TreeLivenessRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "lv-no-ev".into(),
            scope: scope(),
            reason_code: "check".into(),
            tree: t1.clone(),
            fresh: true,
            deadline: support::deadline("lv-no-ev", 2_000),
        })
        .unwrap();
    assert_eq!(
        rejected_ev.status,
        tree::TreeLivenessStatus::Unconfirmed,
        "rejected evidence must not be overridden by owner fallback"
    );

    // 4) Valid request where local tracking is unavailable (Unconfirmed) + AliveMatch owner probe
    //    succeeds AND carries non-empty owned-scope evidence.
    proc_port
        .omit_liveness_evidence
        .store(false, Ordering::SeqCst);
    proc_port.set_liveness(tree::TreeLivenessStatus::Unconfirmed);
    let ok = sup
        .liveness(&tree::TreeLivenessRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "lv-ok".into(),
            scope: scope(),
            reason_code: "check".into(),
            tree: t1,
            fresh: true,
            deadline: support::deadline("lv-ok", 2_000),
        })
        .unwrap();
    assert_eq!(ok.status, tree::TreeLivenessStatus::AliveMatch);
    assert!(
        !ok.evidence.is_empty(),
        "confirmed liveness fallback must carry owned-scope evidence"
    );
}

#[test]
fn part2_p1_3_owner_identity_mismatch_is_preserved_and_blocks_coordinator_admission() {
    let state = WiredState::new();
    let clock = AdvancingClock::new(10_000);
    let proc_port = TrackedProcess::alive();
    proc_port.set_liveness(tree::TreeLivenessStatus::Unconfirmed);
    proc_port.set_owner_status(OwnerProcessStatus::IdentityMismatch);
    let rec = Arc::new(RecordingRecovery::default());
    let (sup, _) = make_supervisor(state, clock, proc_port, rec);

    let c1 = sup
        .acquire_claim(&acquire_req("coord", 1, 0, "coordinator:proj-1"))
        .unwrap()
        .claim
        .unwrap();
    let coord = tree_identity("coordinator:proj-1", &c1.claim_ref, 1, 555);
    sup.register_tree(&coord).unwrap();

    let live = sup
        .liveness(&tree::TreeLivenessRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "lv-mis".into(),
            scope: scope(),
            reason_code: "check".into(),
            tree: coord,
            fresh: true,
            deadline: support::deadline("lv-mis", 2_000),
        })
        .unwrap();
    assert_eq!(
        live.status,
        tree::TreeLivenessStatus::IdentityMismatch,
        "owner probe IdentityMismatch must remain IdentityMismatch, never Dead"
    );
    assert_eq!(
        supervisor::request_coordinator(&sup, &scope(), CoordinatorReason::WorkArrival).unwrap(),
        CoordinatorAdmission::Unconfirmed,
        "coordinator must not be admitted when owner probe reports IdentityMismatch"
    );
}

#[test]
fn part2_p1_4_claim_release_cannot_overtake_registration_or_relaunch_and_missing_epoch_fails() {
    // Subcase A: release + reacquire epoch 2 occurs at registry lock acquisition during register_tree.
    {
        let state = WiredState::new();
        let clock = AdvancingClock::new(20_000);
        let proc_port = TrackedProcess::alive();
        let rec = Arc::new(RecordingRecovery::default());
        let (sup, _) = make_supervisor(state.clone(), clock, proc_port, rec);

        let c1 = sup
            .acquire_claim(&acquire_req("o1", 1, 0, "r-overtake"))
            .unwrap()
            .claim
            .unwrap();
        let t1 = tree_identity("tree-overtake", &c1.claim_ref, 1, 401);

        let fired = Arc::new(AtomicBool::new(false));
        let sup_clone = sup.clone();
        let c1_clone = c1.clone();
        let fired_clone = fired.clone();
        *state.inner().on_acquire_lock.lock().unwrap() = Some(Box::new(move |path, _| {
            if path.to_string_lossy().starts_with("lifecycle-trees-")
                && !fired_clone.swap(true, Ordering::SeqCst)
            {
                assert_eq!(
                    sup_clone
                        .release_claim(&release_req(&c1_clone))
                        .unwrap()
                        .status,
                    tree::LifecycleClaimStatus::Released
                );
                let _c2 = sup_clone
                    .acquire_claim(&acquire_req("o2", 2, 1, "r-overtake"))
                    .unwrap()
                    .claim
                    .unwrap();
            }
        }));

        let err = sup.register_tree(&t1).unwrap_err();
        assert!(
            matches!(err.code, ErrorCode::Forbidden | ErrorCode::Conflict),
            "released epoch 1 claim must not register after epoch 2 took over (err={err:?})"
        );
        assert!(
            sup.list_registered_trees(&scope()).unwrap().is_empty(),
            "no tree row may be inserted by overtaken epoch 1 claim"
        );
    }

    // Subcase B: release + reacquire epoch 2 occurs at relaunch lock acquisition during admit_relaunch_with_policy.
    {
        let state = WiredState::new();
        let clock = AdvancingClock::new(30_000);
        let proc_port = TrackedProcess::alive();
        let rec = Arc::new(RecordingRecovery::default());
        let (sup, ledger) = make_supervisor(state.clone(), clock.clone(), proc_port, rec);

        let c1 = sup
            .acquire_claim(&acquire_req("sup1", 1, 0, "r-rel-race"))
            .unwrap()
            .claim
            .unwrap();
        let policy = RelaunchPolicy {
            count: 3,
            window_ms: 600_000,
            spacing_ms: 1_000,
        };
        let attempt = recovery::RelaunchAttemptRecord {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "req-att-race".into(),
            scope: scope(),
            reason_code: "crash".into(),
            attempt_id: "att-race-1".into(),
            started_at_utc: clock.now(),
            boot_identity: "boot-test-1".into(),
            owner_epoch: 1,
            admission_status: recovery::RelaunchAdmissionStatus::Unconfirmed,
            ledger_revision: 0,
        };

        let fired = Arc::new(AtomicBool::new(false));
        let sup_clone = sup.clone();
        let c1_clone = c1.clone();
        let fired_clone = fired.clone();
        *state.inner().on_acquire_lock.lock().unwrap() = Some(Box::new(move |path, _| {
            if path.to_string_lossy().starts_with("lifecycle-relaunch-")
                && !fired_clone.swap(true, Ordering::SeqCst)
            {
                assert_eq!(
                    sup_clone
                        .release_claim(&release_req(&c1_clone))
                        .unwrap()
                        .status,
                    tree::LifecycleClaimStatus::Released
                );
                let _c2 = sup_clone
                    .acquire_claim(&acquire_req("sup2", 2, 1, "r-rel-race"))
                    .unwrap()
                    .claim
                    .unwrap();
            }
        }));

        let err = supervisor::admit_relaunch_with_policy(&sup, &policy, &attempt, &c1).unwrap_err();
        assert!(
            matches!(err.code, ErrorCode::Forbidden | ErrorCode::Conflict),
            "overtaken claim must not admit relaunch (err={err:?})"
        );
        assert!(
            relaunch_ledger::attempts(&ledger, &scope())
                .unwrap()
                .is_empty(),
            "zero relaunch attempts may be persisted by overtaken claim"
        );
    }

    // Subcase C: deleted durable epoch row must fail closed on both register_tree and admit_relaunch_with_policy.
    {
        let state = WiredState::new();
        let clock = AdvancingClock::new(40_000);
        let proc_port = TrackedProcess::alive();
        let rec = Arc::new(RecordingRecovery::default());
        let (sup, _) = make_supervisor(state.clone(), clock.clone(), proc_port, rec);

        let c1 = sup
            .acquire_claim(&acquire_req("o1", 1, 0, "r-missing-epoch"))
            .unwrap()
            .claim
            .unwrap();
        state
            .port
            .delete("lifecycle-claims", "epoch:r-missing-epoch", None)
            .unwrap();

        let t1 = tree_identity("tree-missing-ep", &c1.claim_ref, 1, 402);
        let reg_err = sup.register_tree(&t1).unwrap_err();
        assert_eq!(reg_err.code, ErrorCode::Conflict);
        assert_eq!(reason_of(&reg_err), Some("lifecycle_claim_stale"));

        let attempt = recovery::RelaunchAttemptRecord {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "req-att-miss".into(),
            scope: scope(),
            reason_code: "crash".into(),
            attempt_id: "att-miss-1".into(),
            started_at_utc: clock.now(),
            boot_identity: "boot-test-1".into(),
            owner_epoch: 1,
            admission_status: recovery::RelaunchAdmissionStatus::Unconfirmed,
            ledger_revision: 0,
        };
        let policy = RelaunchPolicy {
            count: 3,
            window_ms: 600_000,
            spacing_ms: 1_000,
        };
        let rel_err =
            supervisor::admit_relaunch_with_policy(&sup, &policy, &attempt, &c1).unwrap_err();
        assert_eq!(rel_err.code, ErrorCode::Conflict);
        assert_eq!(reason_of(&rel_err), Some("lifecycle_claim_stale"));
    }
}

#[test]
fn part2_p1_5_failed_stop_dispatch_remains_retryable_until_committed() {
    let state = WiredState::new();
    let clock = AdvancingClock::new(50_000);
    let proc_port = TrackedProcess::alive();
    let rec = Arc::new(RecordingRecovery::default());
    let (sup, _) = make_supervisor(state.clone(), clock.clone(), proc_port, rec);

    // Start from resume at revision 1.
    let rev1 = supervisor::resume_intent(&sup, &scope()).unwrap();
    assert_eq!(rev1, 1);

    // Hold the stop-intent lock so IntentionalStop fails with lock_timeout.
    let stop_lock_key = state
        .inner()
        .lock_history
        .lock()
        .unwrap()
        .iter()
        .find(|k| k.starts_with("lifecycle-stop-intent-"))
        .cloned()
        .expect("stop-intent lock key recorded by resume_intent");
    let held_lock = state
        .port
        .acquire_file_lock(
            std::path::Path::new(&stop_lock_key),
            &LockOptions {
                timeout: Duration::from_millis(100),
                ..wefton_state_ports::store::default_lock_options()
            },
        )
        .unwrap();

    let ev_stop = stop_event(clock.as_ref(), "ev-stop-retry", 10, rev1, None);
    let err = sup.dispatch_event(&ev_stop).unwrap_err();
    assert_eq!(reason_of(&err), Some("lock_timeout"));
    held_lock.release().unwrap();

    // Retry the SAME event after unlocking: must be Accepted / Quiesce (NOT Duplicate / None!),
    // stop intent must be active at revision 2, and WorkArrival must be Ineligible.
    let retried = sup.dispatch_event(&ev_stop).unwrap();
    assert_eq!(retried.status, recovery::LifecycleEventStatus::Accepted);
    assert_eq!(retried.next_phase, recovery::LifecycleNextPhase::Quiesce);
    assert_eq!(sup.stop_intent_revision(&scope()).unwrap(), 2);
    assert_eq!(
        supervisor::request_coordinator(&sup, &scope(), CoordinatorReason::WorkArrival).unwrap(),
        CoordinatorAdmission::Ineligible
    );

    // Once committed, a subsequent duplicate call IS deduplicated.
    let dup = sup.dispatch_event(&ev_stop).unwrap();
    assert_eq!(dup.status, recovery::LifecycleEventStatus::Duplicate);

    // Also test failure during sequence-state write: must remain retryable and NOT deduplicated.
    let state2 = WiredState::new();
    let clock2 = AdvancingClock::new(60_000);
    let proc2 = TrackedProcess::alive();
    let rec2 = Arc::new(RecordingRecovery::default());
    let (sup2, _) = make_supervisor(state2.clone(), clock2.clone(), proc2, rec2);
    *state2.inner().fail_insert_id_once.lock().unwrap() = Some("sequence-state".into());

    let ev_seq = recovery::LifecycleEvent {
        event: recovery::LifecycleEventKind::Resume,
        ..stop_event(clock2.as_ref(), "ev-seq-fail", 5, 0, None)
    };
    assert!(sup2.dispatch_event(&ev_seq).is_err());
    let retry_seq = sup2.dispatch_event(&ev_seq).unwrap();
    assert_eq!(retry_seq.status, recovery::LifecycleEventStatus::Accepted);
    assert_eq!(
        retry_seq.next_phase,
        recovery::LifecycleNextPhase::Reconcile
    );
}

#[test]
fn part2_p1_6_quiesce_and_thin_client_stop_refuse_partial_or_unconfirmed_flush() {
    for bad_status in [
        recovery::RecoveryFlushStatus::Partial,
        recovery::RecoveryFlushStatus::Unconfirmed,
    ] {
        let state = WiredState::new();
        let clock = AdvancingClock::new(70_000);
        let proc_port = TrackedProcess::alive();
        let rec = Arc::new(RecordingRecovery::default());
        *rec.flush_status.lock().unwrap() = Some(bad_status.clone());
        let (sup, ledger) = make_supervisor(state, clock.clone(), proc_port.clone(), rec);

        let c1 = sup
            .acquire_claim(&acquire_req("o1", 1, 0, "r-flush"))
            .unwrap()
            .claim
            .unwrap();
        let t1 = tree_identity("tree-flush", &c1.claim_ref, 1, 701);
        sup.register_tree(&t1).unwrap();

        let base = records::PlatformScope {
            project_id: None,
            ..scope()
        };
        let err = thin_client::evaluate_query(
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
        assert_eq!(err.code, ErrorCode::Conflict);
        assert_eq!(
            reason_of(&err),
            Some("lifecycle_quiesce_flush_unconfirmed"),
            "flush status {bad_status:?} must fail closed"
        );
        assert_eq!(
            sup.list_registered_trees(&scope()).unwrap().len(),
            1,
            "tree must remain registered for retry when flush is {bad_status:?}"
        );
        assert!(
            proc_port.closed_ids.lock().unwrap().is_empty(),
            "tree must not be closed before recovery flush is confirmed"
        );
    }
}

#[test]
fn part2_p2_1_quiesce_registry_lock_wait_is_bounded_by_remaining_notice_deadline() {
    let state = WiredState::new();
    let clock = AdvancingClock::new(80_000);
    let proc_port = TrackedProcess::alive();
    let rec = Arc::new(RecordingRecovery::default());
    let (sup, _) = make_supervisor(state.clone(), clock.clone(), proc_port, rec);

    let c1 = sup
        .acquire_claim(&acquire_req("o1", 1, 0, "r-budget"))
        .unwrap()
        .claim
        .unwrap();
    let t1 = tree_identity("tree-budget", &c1.claim_ref, 1, 801);
    sup.register_tree(&t1).unwrap();

    let rev = supervisor::persist_stop_intent(&sup, &scope(), StopIntentReason::AppExit).unwrap();
    let observed_timeout_ms = Arc::new(AtomicU64::new(u64::MAX));
    let observed_clone = observed_timeout_ms.clone();
    let clock_clone = clock.clone();
    *state.inner().on_acquire_lock.lock().unwrap() = Some(Box::new(move |path, opts| {
        if path.to_string_lossy().starts_with("lifecycle-trees-") {
            observed_clone.store(opts.timeout.as_millis() as u64, Ordering::SeqCst);
            clock_clone.advance(50);
        }
    }));

    let ev = stop_event(clock.as_ref(), "ev-budget", rev, rev, Some(10));
    let err = supervisor::quiesce(&sup, &ev).unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(reason_of(&err), Some("lifecycle_quiesce_deadline_expired"));
    assert!(
        observed_timeout_ms.load(Ordering::SeqCst) <= 10,
        "registry lock wait must be bounded by remaining notice budget (got {} ms)",
        observed_timeout_ms.load(Ordering::SeqCst)
    );
    assert_eq!(
        sup.list_registered_trees(&scope()).unwrap().len(),
        1,
        "expired delete must not remove tree past budget"
    );
}

#[test]
fn part2_p2_2_recover_preserves_provider_blocked_status_with_unconfirmed_tree() {
    let state = WiredState::new();
    let clock = AdvancingClock::new(90_000);
    let proc_port = TrackedProcess::alive();
    proc_port.set_liveness(tree::TreeLivenessStatus::Unconfirmed);
    proc_port.set_owner_status(OwnerProcessStatus::Unconfirmed);
    let rec = Arc::new(RecordingRecovery::default());
    rec.reconcile_ok.store(true, Ordering::SeqCst);
    *rec.reconcile_status.lock().unwrap() = Some(recovery::RecoveryReconcileStatus::Blocked);
    let (sup, _) = make_supervisor(state, clock, proc_port, rec);

    let c1 = sup
        .acquire_claim(&acquire_req("o1", 1, 0, "r-blocked"))
        .unwrap()
        .claim
        .unwrap();
    sup.register_tree(&tree_identity("tree-blocked", &c1.claim_ref, 1, 901))
        .unwrap();

    let req = recovery::RecoveryReconcileRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-blk".into(),
        scope: scope(),
        reason_code: "resume".into(),
        recovery_id: "rec-blk".into(),
        event_id: "ev-blk".into(),
        owner_epoch: 1,
        work_ids: vec!["work-tree-blocked".into()],
        checkpoint_revision: 0,
        stop_intent_revision: 0,
        deadline: support::deadline("op-blk", 5_000),
        cancel_ref: "c-blk".into(),
    };
    let res = supervisor::recover(&sup, &req).unwrap();
    assert_eq!(
        res.status,
        recovery::RecoveryReconcileStatus::Blocked,
        "unconfirmed local tree must never weaken provider Blocked to Pending"
    );
}

struct SingleEventSource(Option<recovery::LifecycleEvent>);

impl OsEventSource for SingleEventSource {
    fn observe_clock(
        &self,
        clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> support::R<wefton_contracts::platform_policy_records::OperationClock> {
        Ok(clock.clone())
    }
    fn run(
        &self,
        _: &records::PlatformScope,
        _: &records::PlatformDeadline,
        handler: &mut dyn FnMut(recovery::LifecycleEvent),
    ) -> support::R<()> {
        if let Some(ev) = self.0.clone() {
            handler(ev);
        }
        Ok(())
    }
}

#[test]
fn part2_p2_3_run_supervisor_binds_app_failure_relaunch_to_owner_claim_ref() {
    let state = WiredState::new();
    let clock = AdvancingClock::new(100_000);
    let proc_port = TrackedProcess::alive();
    let rec = Arc::new(RecordingRecovery::default());
    let (sup, _) = make_supervisor(state, clock.clone(), proc_port.clone(), rec);

    // Hold TWO claims in the same scope and epoch 1: owner claim + unrelated resource claim.
    let c_owner = sup
        .acquire_claim(&acquire_req("owner", 1, 0, "owner-res"))
        .unwrap()
        .claim
        .unwrap();
    let _c_other = sup
        .acquire_claim(&acquire_req("other", 1, 0, "other-res"))
        .unwrap()
        .claim
        .unwrap();
    let owner_tree = tree_identity("owner-tree", &c_owner.claim_ref, 1, 950);

    // Release c_owner right inside close_tree (during AppFailure quiesce) while c_other stays held.
    // run_supervisor MUST refuse relaunch because owner's own claim_ref is gone, NOT accept c_other!
    let sup_clone = sup.clone();
    let c_owner_clone = c_owner.clone();
    let owner_tree_clone = owner_tree.clone();
    *proc_port.on_close.lock().unwrap() = Some(Box::new(move |_| {
        let _ = sup_clone.deregister_tree(&owner_tree_clone);
        let _ = sup_clone.release_claim(&release_req(&c_owner_clone));
    }));

    let fail_ev = recovery::LifecycleEvent {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-app-fail".into(),
        scope: scope(),
        reason_code: "app_fail".into(),
        event_id: "ev-app-fail".into(),
        event_sequence: 1,
        boot_identity: "boot-test-1".into(),
        login_session_identity: "user-1".into(),
        event: recovery::LifecycleEventKind::AppFailure,
        observed_at: UNIX_EPOCH + Duration::from_secs(100),
        notice_deadline: None,
        clock_evidence: records::ClockEvidence::Verified,
        stop_intent_revision: 0,
        relaunch_attempt_ledger_ref: None,
    };
    let source = SingleEventSource(Some(fail_ev));
    let err = supervisor::run_supervisor(
        &sup,
        std::path::Path::new("/tmp/r3-sup"),
        &source,
        &owner_tree,
    )
    .unwrap_err();
    assert!(
        matches!(err.code, ErrorCode::Forbidden | ErrorCode::Conflict),
        "run_supervisor must bind relaunch to owner's claim_ref, not unrelated claim (err={err:?})"
    );
}

mod pmg17;

#[test]
fn rec03_restart_identity_pending_event_stays_open() {
    let state = WiredState::new();
    let clock = AdvancingClock::new(100_000);
    let rec = Arc::new(RecordingRecovery::default());
    *rec.reconcile_status.lock().unwrap() = Some(recovery::RecoveryReconcileStatus::Pending);
    let (sup, _) = make_supervisor(state.clone(), clock.clone(), TrackedProcess::alive(), rec);
    let claim = sup
        .acquire_claim(&acquire_req("owner", 1, 0, "owner-res"))
        .unwrap()
        .claim
        .unwrap();
    let owner = tree_identity("owner-tree", &claim.claim_ref, 1, 950);
    let source = SingleEventSource(Some(recovery::LifecycleEvent {
        event: recovery::LifecycleEventKind::Resume,
        ..stop_event(clock.as_ref(), "resume-pending", 1, 0, None)
    }));
    for _ in 0..2 {
        supervisor::run_supervisor(&sup, std::path::Path::new("data"), &source, &owner).unwrap();
        let rows = state.inner().rows.lock().unwrap();
        let row = &rows[&("lifecycle-events".into(), "seen:resume-pending".into())];
        assert_eq!(
            row.fields["completed"],
            wefton_foundation::core_error::JsonValue::Bool(false)
        );
    }
}
