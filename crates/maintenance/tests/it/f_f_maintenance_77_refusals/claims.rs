use super::*;
use std::sync::{Arc, Barrier, atomic::Ordering};
use std::time::Duration;
use wefton_maintenance::ops_schedule::*;

struct Case {
    state: MemState,
    lease: MemLease,
    probe: TestProbe,
    agents: EmptyAgents,
    request: RetentionStartRequest,
    _temp: TempDir,
}

impl Case {
    fn new(token: &str) -> Self {
        let temp = TempDir::new("claim");
        let state = MemState::new(&temp.path);
        let now = fixed_start();
        let old = now - Duration::from_secs(7 * 3600);
        let owned = !token.is_empty();
        seed_claim(
            &state,
            &temp.path,
            token,
            if owned { 123 } else { 0 },
            owned.then_some(old),
            owned.then_some(now),
            old,
        );
        Self {
            state,
            lease: MemLease::new(),
            probe: TestProbe::new(123, Some(old)),
            agents: EmptyAgents::default(),
            request: start_request(&temp, now),
            _temp: temp,
        }
    }
    fn start(&self) -> RetentionStart {
        start_host_retention_if_due(
            &self.state,
            &FailProcess::default(),
            &FailBackend::default(),
            &self.agents,
            &self.lease,
            &self.probe,
            &self.request,
            &mut |_| {},
        )
        .unwrap()
    }
    fn worker(&self) -> Result<Option<PassEvidence>, wefton_foundation::core_error::WeftonError> {
        run_host_retention_worker(
            &self.state,
            &FailProcess::default(),
            &FailBackend::default(),
            &self.agents,
            &self.lease,
            &self.probe,
            &self.request,
            "owned",
            &mut |_: &str| {},
        )
    }
}

#[test]
fn crmaint02_precision() {
    let mut case = Case::new("");
    case.probe.started = Some(fixed_start() + Duration::from_nanos(123_456_700));
    assert_eq!(case.start(), RetentionStart::Started);
    assert_eq!(case.state.host_pass_count(), 1);
    let mut case = Case::new("owned");
    *case.probe.started.as_mut().unwrap() += Duration::from_secs(1);
    assert!(case.worker().is_err());
    assert_eq!(case.agents.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn crmaint02_fence() {
    let case = Case::new("owned");
    let barrier = Arc::new(Barrier::new(2));
    *case.state.store.listing.lock().unwrap() = Some(barrier.clone());
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| case.worker());
        barrier.wait();
        let duplicate = case.worker();
        let release = release_host_retention_claim(
            &case.state,
            &case.lease,
            &case.request.host_root,
            "owned",
        );
        barrier.wait();
        let delivered = worker.join().unwrap().expect("F77: the worker runs");
        assert!(
            delivered.is_some(),
            "F77: the winning worker appends its own pass event"
        );
        assert_eq!(
            case.agents.calls.load(Ordering::SeqCst),
            0,
            "the host worker must never inventory worktrees"
        );
        assert_eq!(case.state.host_pass_count(), 1);
        assert!(duplicate.is_err() && release.is_err());
    });
}

#[test]
fn crmaint02_claim_cleanup() {
    let case = Case::new("");
    case.lease.fail_take.store(2, Ordering::SeqCst);
    case.state.store.fail_rollback.store(true, Ordering::SeqCst);
    assert!(matches!(case.start(), RetentionStart::StartupFailed { .. }));
    // A real failure is recorded, not dropped: exactly one host_failure
    // audit event, and no pass.
    assert_eq!(case.state.host_failure_count(), 1);
    assert_eq!(case.state.host_pass_count(), 0);
    assert_eq!(case.start(), RetentionStart::Started);
    assert_eq!(case.state.host_pass_count(), 1);
    assert_eq!(
        case.state.host_failure_count(),
        1,
        "a later success records no new failure"
    );
}

#[test]
fn crmaint02_commit() {
    let case = Case::new("");
    case.state.audit.fail_append.store(true, Ordering::SeqCst);
    assert_eq!(case.start(), RetentionStart::Started);
    assert_eq!(case.start(), RetentionStart::NotDue);
    assert_eq!(case.start(), RetentionStart::NotDue);
    assert_eq!(case.state.host_pass_count(), 1);
    assert_eq!(
        case.agents.calls.load(Ordering::SeqCst),
        0,
        "the host worker must never inventory worktrees"
    );
}

fn interval_policy(hours: wefton_foundation::core_error::JsonNumber) -> JsonValue {
    let section = JsonValue::Object([("interval_hours".into(), JsonValue::Number(hours))].into());
    let limits = JsonValue::Object([("maintenance".into(), section)].into());
    JsonValue::Object([("limits".into(), limits)].into())
}

#[test]
fn crmaint02_data_defers_while_maintenance_lock_held() {
    // A live per-project pass holds data_dir/maintenance.lock. The host
    // worker tries that lock with a zero timeout: it must defer (no pass,
    // claim released, window stays due) instead of pruning under that pass,
    // and the next tick must start normally once the lock is free. The
    // deferral is its own outcome, not a failure: it carries the reason and
    // the still-open window's due edge as the retry time, and records
    // nothing.
    let case = Case::new("");
    case.state
        .store
        .fail_maintenance_lock
        .store(true, Ordering::SeqCst);
    let retry_edge = fixed_start() - Duration::from_secs(3_600);
    assert_eq!(
        case.start(),
        RetentionStart::Deferred {
            reason: "maintenance_running".to_string(),
            retry_at: Some(retry_edge),
        }
    );
    assert_eq!(case.state.host_pass_count(), 0);
    assert_eq!(
        case.state.host_failure_count(),
        0,
        "a deferral records no failure"
    );
    {
        use wefton_state_ports::store::StatePorts;
        let record = case
            .state
            .store()
            .get(
                HOST_RETENTION_CLAIM_COLLECTION,
                &claim_id_for(&case.request.host_root),
            )
            .expect("F77: read host claim")
            .expect("F77: host claim exists");
        assert_eq!(
            record.fields.get("token"),
            Some(&JsonValue::String(String::new())),
            "F77: deferred worker releases its claim"
        );
    }
    case.state
        .store
        .fail_maintenance_lock
        .store(false, Ordering::SeqCst);
    assert_eq!(case.start(), RetentionStart::Started);
    assert_eq!(case.state.host_pass_count(), 1);
}

#[test]
fn crmaint02_projects_capped_fails_and_records() {
    // More project rows than the host scan bound is a real failure, not a
    // skip: the run fails closed with its reason, releases its claim,
    // records one host_failure audit event, and records no pass.
    let case = Case::new("");
    for index in 0..=wefton_maintenance::ops_schedule::HOST_RETENTION_MAX_PROJECTS {
        use wefton_state_ports::store::StatePorts;
        case.state
            .store()
            .insert(
                "projects",
                &wefton_state_ports::store::InsertRecord {
                    id: format!("project-capped-{index:04}"),
                    fields: std::collections::BTreeMap::from([(
                        "name".to_string(),
                        JsonValue::String(format!("capped-{index:04}")),
                    )]),
                },
            )
            .expect("F77: seed project row");
    }
    assert_eq!(
        case.start(),
        RetentionStart::StartupFailed {
            reason: "host_retention_projects_capped".to_string(),
        }
    );
    assert_eq!(case.state.host_failure_count(), 1);
    assert_eq!(case.state.host_pass_count(), 0);
}

#[test]
fn crmaint02_data_skip_unavailable_store_is_shown_not_failed() {
    // An unavailable project store skips the host Data step permanently for
    // this window: the run is its own `Skipped` outcome carrying the reason
    // (not a failure, so nothing is recorded), the claim is released, and
    // the window stays due.
    let case = Case::new("");
    case.state.fail_project_store.store(true, Ordering::SeqCst);
    assert_eq!(
        case.start(),
        RetentionStart::Skipped {
            reason: "project_store_unavailable".to_string(),
        }
    );
    assert_eq!(case.state.host_pass_count(), 0);
    assert_eq!(
        case.state.host_failure_count(),
        0,
        "a permanent skip records no failure"
    );
    {
        use wefton_state_ports::store::StatePorts;
        let record = case
            .state
            .store()
            .get(
                HOST_RETENTION_CLAIM_COLLECTION,
                &claim_id_for(&case.request.host_root),
            )
            .expect("F77: read host claim")
            .expect("F77: host claim exists");
        assert_eq!(
            record.fields.get("token"),
            Some(&JsonValue::String(String::new())),
            "F77: skipped worker releases its claim"
        );
    }
}

#[test]
fn crmaint02_claim_read_error_is_recorded_and_readable() {
    // A claim-path failure before worker execution is a real failure, not a
    // dropped error: the tick returns the claim_unreadable error unchanged
    // and records the failed status plus one host_failure audit event
    // carrying that reason, which the status reader finds for this host
    // root. Absence is unknown: another host root with no record reads
    // unknown, never clear.
    let case = Case::new("");
    case.state.store.fail_get.store(true, Ordering::SeqCst);
    let error = start_host_retention_if_due(
        &case.state,
        &FailProcess::default(),
        &FailBackend::default(),
        &case.agents,
        &case.lease,
        &case.probe,
        &case.request,
        &mut |_| {},
    )
    .expect_err("F77: a claim read failure is still an error");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "host_retention_claim_unreadable".to_string()
        )),
        "F77: the error keeps its stable reason"
    );
    assert_eq!(
        case.state.host_failure_count(),
        1,
        "F77: an early failure is recorded exactly once"
    );
    {
        let status = host_failure_status(&case.state, &case.request.host_root, &mut |_| {});
        match status {
            HostFailureStatus::Failed(found) => {
                assert_eq!(found.reason, "host_retention_claim_unreadable");
                // The failure carries the tick's time: the record is
                // written before any audit event exists.
                assert_eq!(found.at, case.request.now);
            }
            other => panic!("F77: the recorded failure is found: {other:?}"),
        }
        assert_eq!(
            host_failure_status(
                &case.state,
                &case.request.host_root.join("other"),
                &mut |_| {},
            ),
            HostFailureStatus::Unknown { found: None },
            "F77: another host root with no record is unknown, not clear"
        );
    }
}

#[test]
fn crmaint02_unreadable_status_gives_unknown() {
    // An unreadable status record never reads as fine: the status is
    // unknown with nothing found, with or without audit evidence. The
    // audit is evidence only and is never consulted for status.
    let case = Case::new("");
    case.state.store.fail_get.store(true, Ordering::SeqCst);
    assert_eq!(
        host_failure_status(&case.state, &case.request.host_root, &mut |_| {}),
        HostFailureStatus::Unknown { found: None },
        "F77: an unreadable record with an empty audit is unknown, not fine"
    );
    let case = Case::new("");
    for index in 0..=wefton_maintenance::ops_schedule::HOST_RETENTION_MAX_PROJECTS {
        use wefton_state_ports::store::StatePorts;
        case.state
            .store()
            .insert(
                "projects",
                &wefton_state_ports::store::InsertRecord {
                    id: format!("project-capped-{index:04}"),
                    fields: std::collections::BTreeMap::from([(
                        "name".to_string(),
                        JsonValue::String(format!("capped-{index:04}")),
                    )]),
                },
            )
            .expect("F77: seed project row");
    }
    assert!(matches!(case.start(), RetentionStart::StartupFailed { .. }));
    case.state.store.fail_get.store(true, Ordering::SeqCst);
    assert_eq!(
        host_failure_status(&case.state, &case.request.host_root, &mut |_| {}),
        HostFailureStatus::Unknown { found: None },
        "F77: an unreadable record with audit evidence is still unknown, not fine"
    );
}

#[test]
fn crmaint02_migration_unknown_when_history_incomplete() {
    // An absent record with an incomplete audit history (the cap reached
    // before the start of history) and nothing found reads as unknown: a
    // failure may hide below the window, so nothing may read as clear —
    // and the unknown state writes no record.
    use wefton_state_ports::store::StatePorts;
    let case = Case::new("");
    for _ in 0..=wefton_maintenance::ops_schedule::LAST_PASS_SCAN_MAX {
        let event = wefton_state_ports::audit::sanitize_audit_event(
            "test:f77",
            "f77.noise",
            &JsonValue::Null,
            &JsonValue::Null,
            &JsonValue::Null,
            &wefton_foundation::redact::held_value_registry(),
        )
        .expect("F77: sanitize noise");
        case.state
            .audit()
            .append(&event, &mut |_| {})
            .expect("F77: append noise");
    }
    let mut warns = Vec::new();
    assert_eq!(
        host_failure_status(&case.state, &case.request.host_root, &mut |line| warns
            .push(line.to_string())),
        HostFailureStatus::Unknown { found: None },
        "F77: incomplete history with no record is unknown, not clear"
    );
    assert!(warns.is_empty(), "F77: unknown needs no warning");
    {
        let record = case
            .state
            .store()
            .get(
                wefton_maintenance::ops_schedule::HOST_FAILURE_COLLECTION,
                &claim_id_for(&case.request.host_root),
            )
            .expect("F77: read status record");
        assert!(record.is_none(), "F77: the unknown state writes no record");
    }
}

#[test]
fn crmaint02_failed_recording_warns_without_masking_outcome() {
    // Recording stays best effort: when the audit append fails, the tick
    // still returns its StartupFailed outcome, the failed status is
    // already recorded, and the warn hook fires once for the lost evidence
    // instead of dropping the loss silently.
    let case = Case::new("");
    for index in 0..=wefton_maintenance::ops_schedule::HOST_RETENTION_MAX_PROJECTS {
        use wefton_state_ports::store::StatePorts;
        case.state
            .store()
            .insert(
                "projects",
                &wefton_state_ports::store::InsertRecord {
                    id: format!("project-capped-{index:04}"),
                    fields: std::collections::BTreeMap::from([(
                        "name".to_string(),
                        JsonValue::String(format!("capped-{index:04}")),
                    )]),
                },
            )
            .expect("F77: seed project row");
    }
    case.state.audit.fail_append.store(true, Ordering::SeqCst);
    let mut warns = Vec::new();
    let outcome = start_host_retention_if_due(
        &case.state,
        &FailProcess::default(),
        &FailBackend::default(),
        &case.agents,
        &case.lease,
        &case.probe,
        &case.request,
        &mut |line| warns.push(line.to_string()),
    )
    .expect("F77: a lost record never masks the outcome");
    assert_eq!(
        outcome,
        RetentionStart::StartupFailed {
            reason: "host_retention_projects_capped".to_string(),
        }
    );
    assert_eq!(case.state.host_failure_count(), 0);
    assert_eq!(warns.len(), 1, "F77: one warning for the lost evidence");
    assert!(
        warns[0].contains("audit event") && warns[0].contains("稽核事件"),
        "F77: the warning is bilingual: {}",
        warns[0]
    );
    match host_failure_status(&case.state, &case.request.host_root, &mut |_| {}) {
        HostFailureStatus::Failed(found) => {
            assert_eq!(found.reason, "host_retention_projects_capped");
        }
        other => panic!("F77: the status is recorded without the audit: {other:?}"),
    }
}

#[test]
fn crmaint02_rollback_clock() {
    let mut case = Case::new("");
    // The recorded pass is now in the future. Run once and count
    // the next interval from the corrected clock.
    case.request.now -= Duration::from_secs(8 * 3600);
    assert_eq!(case.start(), RetentionStart::Started);
    assert_eq!(case.state.host_pass_count(), 1);
    let version = claim_version(&case.state, &case.request.host_root);
    assert_eq!(case.start(), RetentionStart::NotDue);
    assert_eq!(claim_version(&case.state, &case.request.host_root), version);
    case.request.project.policy =
        interval_policy(wefton_foundation::core_error::JsonNumber::Unsigned(0));
    case.request.now += Duration::from_secs(3600);
    assert_eq!(case.start(), RetentionStart::Started);
    assert_eq!(case.start(), RetentionStart::Started);
}

#[test]
fn crmaint02_numbers_host() {
    use wefton_foundation::core_error::JsonNumber;
    for value in [JsonNumber::Signed(6), JsonNumber::Float(6.0)] {
        let mut case = Case::new("");
        case.request.project.policy = interval_policy(value);
        assert_eq!(case.start(), RetentionStart::Started);
        assert_eq!(case.start(), RetentionStart::NotDue);
    }
}

#[test]
fn live_pass_warns_when_audit_evidence_must_be_retried() {
    let case = Case::new("");
    case.state.audit.fail_append.store(true, Ordering::SeqCst);
    let mut warnings = Vec::new();
    let outcome = start_host_retention_if_due(
        &case.state,
        &FailProcess::default(),
        &FailBackend::default(),
        &case.agents,
        &case.lease,
        &case.probe,
        &case.request,
        &mut |line| warnings.push(line.to_owned()),
    )
    .unwrap();
    assert_eq!(outcome, RetentionStart::Started);
    assert!(
        warnings
            .iter()
            .any(|line| line.contains("audit event") && line.contains("稽核事件")),
        "{warnings:?}"
    );
    assert_eq!(case.state.host_pass_count(), 0);
    assert_eq!(case.start(), RetentionStart::NotDue);
    assert_eq!(
        case.state.host_pass_count(),
        1,
        "recovery records the pass once"
    );
    assert_eq!(case.start(), RetentionStart::NotDue);
    assert_eq!(
        case.state.host_pass_count(),
        1,
        "another retry does not duplicate evidence"
    );
}

#[test]
fn recovering_a_finished_pass_does_not_rewrite_clear_host_status() {
    use wefton_state_ports::store::StatePorts;
    let case = Case::new("");
    case.state.audit.fail_append.store(true, Ordering::SeqCst);
    assert_eq!(case.start(), RetentionStart::Started);
    let status = || {
        case.state
            .store()
            .get(
                HOST_FAILURE_COLLECTION,
                &claim_id_for(&case.request.host_root),
            )
            .unwrap()
            .expect("the pass recorded clear status")
    };
    let before = status();
    assert_eq!(case.start(), RetentionStart::NotDue);
    assert_eq!(
        case.state.host_pass_count(),
        1,
        "the failed audit is recovered"
    );
    let after = status();
    assert_eq!(after.fields, before.fields);
    assert_eq!(
        after.version, before.version,
        "replay must not rewrite unchanged status"
    );
}
