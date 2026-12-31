//! ACCEPTANCE:
use super::*;
use supervisor::Supervisor;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::InsertRecord;

struct Rig {
    state: Arc<WiredState>,
    clock: Arc<AdvancingClock>,
    process: Arc<TrackedProcess>,
    recovery: Arc<RecordingRecovery>,
}
impl Rig {
    fn new() -> Self {
        Self {
            state: WiredState::new(),
            clock: AdvancingClock::new(10000),
            process: TrackedProcess::alive(),
            recovery: Arc::new(RecordingRecovery::default()),
        }
    }
    fn open(&self) -> Supervisor {
        make_supervisor(
            self.state.clone(),
            self.clock.clone(),
            self.process.clone(),
            self.recovery.clone(),
        )
        .0
    }
    fn stop(&self, sup: &Supervisor) -> recovery::LifecycleEvent {
        let rev =
            supervisor::persist_stop_intent(sup, &scope(), StopIntentReason::AppExit).unwrap();
        stop_event(self.clock.as_ref(), "stop", 1, rev, Some(5000))
    }
}
fn claim(s: &Supervisor, resource: &str) -> tree::LifecycleClaim {
    s.acquire_claim(&acquire_req("owner", 1, 0, resource))
        .unwrap()
        .claim
        .unwrap()
}
fn owner(s: &Supervisor) -> tree::ProcessTreeIdentity {
    tree_identity("owner", &claim(s, "owner").claim_ref, 1, 42)
}
fn run(
    s: &Supervisor,
    t: &tree::ProcessTreeIdentity,
    e: Option<recovery::LifecycleEvent>,
) -> support::R<()> {
    supervisor::run_supervisor(s, std::path::Path::new("fixture"), &SingleEventSource(e), t)
}

#[test]
fn pmg17_registry_unlock() {
    let r = Rig::new();
    let s = r.open();
    let c = claim(&s, "resource");
    let mut t = tree_identity("tree", &c.claim_ref, 1, 101);
    for pid in [101, 102] {
        t.root_pid = pid;
        r.state
            .inner()
            .fail_release_once
            .store(true, Ordering::SeqCst);
        let result = s.register_tree(&t);
        assert_eq!(
            s.list_registered_trees(&scope()).unwrap(),
            std::slice::from_ref(&t)
        );
        assert_eq!(
            result.unwrap().status,
            tree::TreeRegistrationStatus::Registered
        );
        r.process.set_liveness(tree::TreeLivenessStatus::Dead);
    }
    assert!(s.deregister_tree(&t).unwrap());
    s.release_claim(&release_req(&c)).unwrap();
    assert!(
        s.acquire_claim(&acquire_req("other", 2, 1, "resource"))
            .unwrap()
            .claim
            .is_some()
    );
}

#[test]
fn pmg17_event_stop_revision() {
    for rev in [0, 1] {
        let r = Rig::new();
        let s = r.open();
        if rev > 0 {
            supervisor::resume_intent(&s, &scope()).unwrap();
        }
        let t = owner(&s);
        let event = stop_event(r.clock.as_ref(), "stop", 1, rev, None);
        run(&s, &t, Some(event)).unwrap();
        assert_eq!(s.stop_intent_revision(&scope()).unwrap(), rev + 1);
        assert_eq!(r.recovery.flushed_work_ids.lock().unwrap().len(), 1);
        assert_eq!(*r.process.closed_ids.lock().unwrap(), [t.tree_id]);
    }
}

#[test]
fn pmg17_event_retry() {
    for flush in [true, false] {
        let r = Rig::new();
        let s = r.open();
        let t = owner(&s);
        let mut e = stop_event(r.clock.as_ref(), "shutdown", 1, 0, None);
        e.event = recovery::LifecycleEventKind::ShutdownNotice;
        if flush {
            *r.recovery.flush_status.lock().unwrap() = Some(recovery::RecoveryFlushStatus::Partial);
        } else {
            r.process
                .set_close_status(tree::TreeCloseStatus::CleanupUnconfirmed);
        }
        assert!(run(&s, &t, Some(e.clone())).is_err());
        assert_eq!(
            s.list_registered_trees(&scope()).unwrap(),
            std::slice::from_ref(&t)
        );
        *r.recovery.flush_status.lock().unwrap() = None;
        r.process
            .set_close_status(tree::TreeCloseStatus::VerifiedDead);
        // Simulate process exit after the failed flush. A new owner must
        // finish the pending event and close the old registered tree too.
        let (s, t) = if flush {
            drop(s);
            let reopened = r.open();
            let claim = claim(&reopened, "replacement");
            let replacement = tree_identity("replacement", &claim.claim_ref, 1, 43);
            (reopened, replacement)
        } else {
            (s, t)
        };
        run(&s, &t, Some(e.clone())).unwrap();
        assert!(s.list_registered_trees(&scope()).unwrap().is_empty());
        assert_eq!(r.process.closed_ids.lock().unwrap().len(), 2);
        assert_eq!(
            r.recovery.flushed_work_ids.lock().unwrap().len(),
            if flush { 2 } else { 1 }
        );
        assert_eq!(
            r.open().dispatch_event(&e).unwrap().status,
            recovery::LifecycleEventStatus::Duplicate
        );
    }
}

#[test]
fn pmg17_event_retry_final_delete() {
    let r = Rig::new();
    let s = r.open();
    let t = owner(&s);
    r.state
        .inner()
        .fail_delete_once
        .store(true, Ordering::SeqCst);
    assert!(run(&s, &t, None).is_err());
    assert_eq!(
        s.list_registered_trees(&scope()).unwrap(),
        std::slice::from_ref(&t)
    );
    run(&s, &t, None).unwrap();
}

#[test]
fn pmg17_stop_registration_race() {
    for populated in [false, true] {
        let r = Rig::new();
        let s = r.open();
        if populated {
            s.register_tree(&owner(&s)).unwrap();
        }
        let second = r.open();
        let c = claim(&second, "session:proj-1:agent");
        let t = tree_identity("late", &c.claim_ref, 1, 103);
        let event = r.stop(&s);
        *r.recovery.on_flush.lock().unwrap() = Some(Box::new(move |_| {
            let _ = second.register_tree(&t);
        }));
        let result = supervisor::quiesce(&s, &event);
        assert!(
            result.is_err() || s.list_registered_trees(&scope()).unwrap().is_empty(),
            "acknowledged a live tree"
        );
    }
}

#[test]
fn pmg17_quiesce_budget() {
    let r = Rig::new();
    let s = r.open();
    let mut event = r.stop(&s);
    event.notice_deadline.as_mut().unwrap().remaining_ms = 10;
    let clock = r.clock.clone();
    *r.recovery.on_flush.lock().unwrap() = Some(Box::new(move |_| clock.advance(20)));
    let err = supervisor::quiesce(&s, &event).unwrap_err();
    assert_eq!(reason_of(&err), Some("lifecycle_quiesce_deadline_expired"));
    let clock = r.clock.clone();
    *r.state.inner().on_intent_read.lock().unwrap() = Some(Box::new(move || clock.advance(20)));
    let err = supervisor::quiesce(&s, &event).unwrap_err();
    assert_eq!(reason_of(&err), Some("lifecycle_quiesce_deadline_expired"));
    assert_eq!(r.recovery.flushed_work_ids.lock().unwrap().len(), 1);
    let notice = event.notice_deadline.as_mut().unwrap();
    notice.remaining_ms = 5000;
    notice.absolute_not_after_utc = Some(r.clock.now() + Duration::from_millis(10));
    *r.recovery.on_flush.lock().unwrap() =
        Some(Box::new(|req| assert!(req.deadline.remaining_ms <= 10)));
    supervisor::quiesce(&s, &event).unwrap();
}

#[test]
fn pmg17_stop_dead_leader() {
    let r = Rig::new();
    let s = r.open();
    let mut t = tree_identity(
        "leader:proj-1",
        &claim(&s, "leader:proj-1").claim_ref,
        1,
        101,
    );
    t.reason_code = "leader_acquire".into();
    t.launch_version_ref = "leader".into();
    t.supervision_ref = format!("{}:{}:{}", t.tree_id, t.boot_identity, t.root_pid);
    t.mechanism_evidence_ref = t.supervision_ref.clone();
    s.register_tree(&t).unwrap();
    drop(s);
    let s = r.open();
    r.process
        .set_liveness(tree::TreeLivenessStatus::Unconfirmed);
    r.process.set_owner_status(OwnerProcessStatus::Dead);
    assert_eq!(
        s.liveness(&tree::TreeLivenessRequest {
            interface_revision: t.interface_revision.clone(),
            schema_version: 1,
            request_id: "probe".into(),
            reason_code: "stop".into(),
            scope: scope(),
            tree: t,
            fresh: true,
            deadline: support::deadline("probe", 1000)
        })
        .unwrap()
        .status,
        tree::TreeLivenessStatus::Dead
    );
    let result = supervisor::quiesce(&s, &r.stop(&s)).unwrap();
    assert_eq!(result.close[0].status, tree::TreeCloseStatus::AlreadyGone);
    assert!(r.process.closed_ids.lock().unwrap().is_empty());
    assert!(s.list_registered_trees(&scope()).unwrap().is_empty());
}

#[test]
fn pmg17_recovery_evidence() {
    let r = Rig::new();
    let s = r.open();
    let a = owner(&s);
    let b = tree_identity("unrelated", &claim(&s, "unrelated").claim_ref, 1, 43);
    s.register_tree(&a).unwrap();
    s.register_tree(&b).unwrap();
    r.process.set_liveness(tree::TreeLivenessStatus::Dead);
    let req = recovery::RecoveryReconcileRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "recover".into(),
        scope: scope(),
        reason_code: "resume".into(),
        recovery_id: "rec".into(),
        event_id: "event".into(),
        owner_epoch: 1,
        work_ids: vec![a.work_identity_ref],
        checkpoint_revision: 0,
        stop_intent_revision: 0,
        deadline: support::deadline("recover", 1000),
        cancel_ref: "cancel".into(),
    };
    let result = supervisor::recover(&s, &req).unwrap();
    assert_eq!(s.list_registered_trees(&scope()).unwrap(), [b]);
    assert_eq!(result.status, recovery::RecoveryReconcileStatus::Pending);
    assert_eq!(result.items.len(), 1);
    assert_eq!(result.items[0].disposition, None);
    assert_eq!(
        result.items[0].effect_evidence,
        recovery::EffectEvidence::Unknown
    );
}

fn attempt() -> recovery::RelaunchAttemptRecord {
    recovery::RelaunchAttemptRecord {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "restart".into(),
        scope: scope(),
        reason_code: "failure".into(),
        attempt_id: "attempt".into(),
        started_at_utc: UNIX_EPOCH + Duration::from_secs(10),
        boot_identity: "boot-test-1".into(),
        owner_epoch: 1,
        admission_status: recovery::RelaunchAdmissionStatus::Unconfirmed,
        ledger_revision: 0,
    }
}

#[test]
fn pmg17_corrupt_stop() {
    for (revision, active) in [
        (true, None),
        (true, Some(JsonValue::String("false".into()))),
        (false, Some(JsonValue::Bool(false))),
    ] {
        let r = Rig::new();
        let s = r.open();
        let _c = claim(&s, "supervisor");
        let mut row = InsertRecord {
            id: "current".into(),
            fields: Default::default(),
        };
        if revision {
            row.fields.insert(
                "revision".into(),
                JsonValue::Number(JsonNumber::Unsigned(7)),
            );
        }
        if let Some(v) = active {
            row.fields.insert("active".into(), v);
        }
        r.state.port.insert("lifecycle-stop-intent", &row).unwrap();
        assert!(
            supervisor::request_coordinator(&s, &scope(), CoordinatorReason::WorkArrival).is_err()
        );
        assert!(s.admit_relaunch(&attempt()).is_err());
    }
}

#[test]
fn pmg17_stop_before_admit() {
    let r = Rig::new();
    let s = r.open();
    let _c = claim(&s, "supervisor");
    let writer = r.open();
    *r.clock.on_boot.lock().unwrap() = Some(Box::new(move || {
        supervisor::persist_stop_intent(&writer, &scope(), StopIntentReason::UserPause).unwrap();
    }));
    let result = s.admit_relaunch(&attempt()).unwrap();
    assert_eq!(result.status, recovery::RelaunchAdmissionStatus::Ineligible);
    assert!(result.record.is_none());
    assert!(
        r.state
            .port
            .list("lifecycle-relaunch-ledger", &|_| true)
            .unwrap()
            .is_empty()
    );
    let rev = supervisor::resume_intent(&s, &scope()).unwrap();
    assert_eq!(
        s.admit_relaunch(&attempt()).unwrap().status,
        recovery::RelaunchAdmissionStatus::Admitted
    );
    r.stop(&r.open());
    for resume in [true, false] {
        assert!(
            supervisor::publish_service_ready(&s, &scope(), rev, resume, || panic!(
                "stale child published"
            ))
            .is_err()
        );
    }
    assert!(supervisor::is_stop_intent_active(&s, &scope()).unwrap());
}

#[test]
fn pmg17_session_orphan_claim() {
    let r = Rig::new();
    let s = r.open();
    let resource = "session:proj-1:agent";
    let t = tree_identity("old", &claim(&s, resource).claim_ref, 1, 102);
    s.register_tree(&t).unwrap();
    drop(s);
    let s = r.open();
    let req = acquire_req("new", 2, 1, resource);
    assert_eq!(
        s.acquire_claim(&req).unwrap().status,
        tree::LifecycleClaimStatus::Busy
    );
    assert_eq!(
        s.list_registered_trees(&scope()).unwrap(),
        std::slice::from_ref(&t)
    );
    assert!(s.deregister_tree(&t).unwrap());
    assert!(s.acquire_claim(&req).unwrap().claim.is_some());
}

/// A session killed mid-turn never deregisters its tree. Once a fresh probe
/// confirms every process of that tree is gone, the next session claim on
/// the same agent prunes it and is acquired instead of staying busy forever.
#[test]
fn pmg17_session_dead_orphan_tree_is_pruned() {
    let r = Rig::new();
    let s = r.open();
    let resource = "session:proj-1:agent";
    let t = tree_identity("old", &claim(&s, resource).claim_ref, 1, 102);
    s.register_tree(&t).unwrap();
    drop(s);
    let s = r.open();
    r.process
        .set_liveness(tree::TreeLivenessStatus::Unconfirmed);
    r.process.set_owner_status(OwnerProcessStatus::Dead);
    let req = acquire_req("new", 2, 1, resource);
    let acquired = s.acquire_claim(&req).unwrap();
    assert_eq!(acquired.status, tree::LifecycleClaimStatus::Acquired);
    assert!(acquired.claim.is_some());
    assert!(s.list_registered_trees(&scope()).unwrap().is_empty());
}
