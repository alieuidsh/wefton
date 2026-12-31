use super::*;

#[test]
fn startup_failure_after_budget_admission_reruns_same_message_once() {
    let rig = rig_with_real_usage();
    *rig.transport.open_error.lock().unwrap() =
        Some(failure(ErrorCode::Unsupported, "fixture_open_failure"));
    let first = rig.session.run_host(&step_request("human:test"));
    assert!(
        first.is_err(),
        "open failure must fail the first run: {first:?}"
    );
    assert!(
        rig.transport.sent.lock().unwrap().is_empty(),
        "nothing was sent"
    );
    let attempts = rig
        .state
        .project
        .list("budget-attempt-map", &|_| true)
        .unwrap();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert_eq!(
        attempts[0].fields.get("attempt"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1)))
    );
    assert_eq!(
        attempts[0].fields.get("state"),
        Some(&JsonValue::String("not_sent".into()))
    );
    assert_eq!(
        attempts[0].fields.get("reconciled"),
        Some(&JsonValue::Bool(true))
    );
    let ledger = rig
        .state
        .project
        .list("budget_reservations", &|_| true)
        .unwrap();
    assert_eq!(
        ledger
            .iter()
            .filter(|r| r.fields.get("kind") == Some(&JsonValue::String("reservation".into())))
            .count(),
        1
    );
    assert_eq!(
        ledger
            .iter()
            .filter(|r| r.fields.get("kind") == Some(&JsonValue::String("refund".into())))
            .count(),
        1,
        "the failed attempt was refunded"
    );
    assert!(
        !rig.routed.load(Ordering::SeqCst),
        "production requeue must clear the routed flag after startup failure"
    );
    *rig.transport.open_error.lock().unwrap() = None;
    let second = rig.session.run_host(&step_request("human:test"));
    assert!(
        second.is_ok(),
        "rerun of the same message must succeed, not budget_attempt_evidence_changed: {second:?}"
    );
    let sent = rig.transport.sent.lock().unwrap();
    assert_eq!(sent.len(), 1, "exactly one delivery");
    assert_eq!(sent[0].message_id, "m1");
    drop(sent);
    let attempts = rig
        .state
        .project
        .list("budget-attempt-map", &|_| true)
        .unwrap();
    assert_eq!(attempts.len(), 2, "{attempts:?}");
    let ledger = rig
        .state
        .project
        .list("budget_reservations", &|_| true)
        .unwrap();
    assert_eq!(
        ledger
            .iter()
            .filter(|r| r.fields.get("kind") == Some(&JsonValue::String("reservation".into())))
            .count(),
        2
    );
    assert_eq!(
        ledger
            .iter()
            .filter(|r| r.fields.get("kind") == Some(&JsonValue::String("refund".into())))
            .count(),
        1,
        "budget counted exactly once: attempt 1 refunded, attempt 2 live"
    );
    rig.state
        .project
        .insert(
            "runs",
            &InsertRecord {
                id: "run1".into(),
                fields: [
                    ("runId".into(), JsonValue::String("run1".into())),
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("agentId".into(), JsonValue::String("a1".into())),
                    ("requestMessageId".into(), JsonValue::String("m1".into())),
                    ("status".into(), JsonValue::String("completed".into())),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    let third = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_eq!(reason(&third), Some("turn_run_not_queued"), "{third:?}");
    assert_eq!(
        rig.transport.sent.lock().unwrap().len(),
        1,
        "still exactly one delivery"
    );
}

fn assert_start_failure_releases_reservation(rig: &Rig) {
    let attempts = rig
        .state
        .project
        .list("budget-attempt-map", &|_| true)
        .unwrap();
    assert_eq!(attempts.len(), 1);
    assert!(rig.transport.sent.lock().unwrap().is_empty());
    let refunded = attempts[0].fields.get("state") == Some(&JsonValue::String("not_sent".into()))
        && attempts[0].fields.get("reconciled") == Some(&JsonValue::Bool(true));
    let queued = !rig.routed.load(Ordering::SeqCst);
    assert_eq!((refunded, queued), (true, true));
    let ledger = rig
        .state
        .project
        .list("budget_reservations", &|_| true)
        .unwrap();
    for kind in ["reservation", "refund"] {
        let rows = ledger
            .iter()
            .filter(|row| row.fields.get("kind") == Some(&JsonValue::String(kind.into())));
        assert_eq!(rows.count(), 1, "{kind} evidence in {ledger:?}");
    }
}

#[test]
fn fence_loss_after_admission_refunds_and_requeues() {
    let rig = rig_with_real_usage();
    let locks = rig.locks.clone();
    *rig.state.audit.on_session_run.lock().unwrap() = Some(Box::new(move || {
        locks.lock().unwrap().lost = true;
    }));
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_lock_lost(&error);
    assert_start_failure_releases_reservation(&rig);
}

#[test]
fn failover_login_read_failure_after_admission_refunds_and_requeues() {
    let rig = rig_with_real_usage();
    rig.state
        .global
        .fail_selection_read
        .store(true, Ordering::SeqCst);
    rig.session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_start_failure_releases_reservation(&rig);
}

#[test]
fn audit_relay_failure_after_admission_refunds_and_requeues() {
    let rig = rig_with_real_usage();
    // Usage preparation relays first, followed by the relays around the
    // reservation. The turn context then relays after admission.
    rig.state
        .global
        .fail_audit_lock_on
        .store(4, Ordering::SeqCst);
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_eq!(reason(&error), Some("audit_pending"));
    assert_start_failure_releases_reservation(&rig);
}

#[test]
fn usage_audit_relay_failure_after_reserving_refunds_and_requeues() {
    let rig = rig_with_real_usage();
    rig.state
        .global
        .fail_audit_lock_on
        .store(3, Ordering::SeqCst);
    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_eq!(reason(&error), Some("fixture_audit_lock_failed"));
    assert_start_failure_releases_reservation(&rig);
}

#[test]
fn binding_failure_drains_the_open_runtime_and_refunds_and_requeues() {
    let rig = rig_with_real_usage();
    rig.state
        .project
        .fail_insert_once("runtime-session-bindings");
    rig.session
        .run_host(&step_request("human:test"))
        .unwrap_err();
    assert_start_failure_releases_reservation(&rig);
    assert_eq!(
        *rig.transport.drained.lock().unwrap(),
        ["fixture-runtime-session"]
    );
    assert!(
        wefton_sessions::continuity::get(&rig.state.project, "a1")
            .unwrap()
            .is_none()
    );
}
