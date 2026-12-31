use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_contracts::usage_outcome_records::{
    CandidateEvidence, NoticeDestinationRole, PacingKind, UnusedAnnotation, UnusedState,
    UsageNoticeCandidate, UsageNoticeKey, UsageNoticeKind,
};
use wefton_contracts::usage_records::{
    EligibilitySnapshot, MeasurementBasis, QuotaIdentity, QuotaReading, ReadAttempt,
    ReadAttemptStatus, ReadingCompleteness, ReadingValidity, ResetSemantics, UsageBinding,
    UsageBindingHealth, UsageReadSnapshot,
};
use wefton_usage_rules::pacing_settings::NotifyTarget;
use wefton_usage_rules::pacing_slow::{
    LegacyIdleCandidate, near_reset_hours, projection_input, slow_body, slow_min_remaining_percent,
    slow_predicate,
};
use wefton_usage_rules::unused::{
    AgentAvailability, UnusedBasis, agent_lists, classify_unused, unused_age_hours,
    unused_baseline, unused_candidacy,
};

const NOW_SECS: u64 = 1_792_998_000;

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(NOW_SECS)
}

fn at(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

fn quota(binding: &str) -> QuotaIdentity {
    QuotaIdentity {
        project_id: "proj-s16a-fixture".to_string(),
        runtime_or_route_id: "rt".to_string(),
        opaque_source_id: binding.to_string(),
        pool: "pool".to_string(),
        window: "short".to_string(),
        model_scope: None,
    }
}

fn reading(
    binding: &str,
    remaining: f64,
    reset: SystemTime,
    observed: SystemTime,
    validity: ReadingValidity,
) -> QuotaReading {
    QuotaReading {
        quota: quota(binding),
        record_id: "r1".to_string(),
        sequence: 1,
        observed_at_utc: observed,
        used_percent: Some(100.0 - remaining),
        remaining_percent: Some(remaining),
        reset_at_utc: Some(reset),
        reset_semantics: ResetSemantics::FixedReset,
        quota_episode_id: "e1".to_string(),
        source_evidence: wefton_contracts::usage_records::UsageSourceEvidence {
            source_id: binding.to_string(),
            source_version: None,
            runtime_version: None,
            probed_at: None,
            evidence_refs: Vec::new(),
        },
        basis: Some(MeasurementBasis::Measured),
        completeness: ReadingCompleteness::Complete,
        validity,
        reason: None,
        history_incomplete: false,
    }
}

fn snapshot(
    binding: &str,
    rows: Vec<QuotaReading>,
    check: u64,
    attempt: ReadAttemptStatus,
    extra: impl FnOnce(&mut UsageReadSnapshot),
) -> UsageReadSnapshot {
    let mut snap = UsageReadSnapshot {
        binding: UsageBinding {
            project_id: "proj-s16a-fixture".to_string(),
            runtime_or_route_id: "rt".to_string(),
            opaque_source_binding: binding.to_string(),
            pool_model_associations: Vec::new(),
            selected_at: at(NOW_SECS - 86_400),
            assigned_at: None,
            statuses: Default::default(),
            agent_id: Some("agent-a".to_string()),
            current_turn: None,
            latest_admitted_turn_start: None,
            configured: true,
        },
        readings: rows.clone(),
        last_good_readings: Vec::new(),
        attempts: Vec::new(),
        health: UsageBindingHealth {
            project_id: "proj-s16a-fixture".to_string(),
            opaque_source_binding: binding.to_string(),
            latest_attempt: ReadAttempt {
                attempt_id: "a".to_string(),
                observed_at_utc: now(),
                status: attempt,
                reason: None,
            },
            last_success_at: Some(at(NOW_SECS - 3_600)),
            failure_episode_id: None,
        },
        history: Vec::new(),
        unknown_blocking_windows: Vec::new(),
        applicability_known: true,
        effective_check_minutes: check,
        observed_at_utc: now(),
    };
    extra(&mut snap);
    snap
}

fn successful_snapshot(row: QuotaReading) -> UsageReadSnapshot {
    snapshot(
        "bind-codex-a",
        vec![row],
        30,
        ReadAttemptStatus::Success,
        |_| {},
    )
}

fn boundary_snapshot(remaining: f64, reset: SystemTime) -> (QuotaReading, UsageReadSnapshot) {
    let observed = now() - Duration::from_secs(30 * 60);
    let row = reading(
        "bind-codex-a",
        remaining,
        reset,
        observed,
        ReadingValidity::Valid,
    );
    let read = successful_snapshot(row.clone());
    (row, read)
}

fn eligibility_pull(unknown: bool, reasons: &[&str]) -> EligibilitySnapshot {
    EligibilitySnapshot {
        project_id: "proj-s16a-fixture".to_string(),
        evaluated_bindings: vec!["bind-codex-a".to_string()],
        readiness: Vec::new(),
        eligible_agents: if unknown {
            None
        } else {
            Some(vec!["agent-a".to_string()])
        },
        eligible_queued_task_ids: if unknown {
            None
        } else {
            Some(vec!["t1".to_string()])
        },
        eligible_queued_task_count: if unknown { None } else { Some(1) },
        evaluation_id: "eval-1".to_string(),
        observed_at_utc: now(),
        unknown,
        reasons: reasons.iter().map(|s| s.to_string()).collect(),
    }
}

fn pacing_candidate(binding: &str, kind: UsageNoticeKind, pk: PacingKind) -> UsageNoticeCandidate {
    UsageNoticeCandidate {
        key: UsageNoticeKey::Pacing {
            kind: pk,
            quota: quota(binding),
            quota_episode_id: "e1".to_string(),
        },
        kind,
        body: String::new(),
        evidence_snapshot: CandidateEvidence {
            evaluation_id: "e".to_string(),
            observed_at_utc: now(),
            readings: Vec::new(),
            binding_health: None,
            forecast: None,
            eligibility: None,
            unused_annotations: None,
            evidence_refs: Vec::new(),
        },
        created_at_utc: now(),
        destination_role: NoticeDestinationRole::CurrentLeader,
        initial_wake_request: false,
        reset_at: None,
        latest_presentation_at: None,
    }
}

fn legacy_one() -> LegacyIdleCandidate {
    LegacyIdleCandidate {
        runtime: "rt".to_string(),
        window: "short".to_string(),
        remaining_percent: 80.0,
        idle_hours: 8,
        notify: vec![NotifyTarget::Leader],
        text: "idle".to_string(),
        key: "legacy".to_string(),
    }
}

#[test]
fn s16_4_pacing_slow_default_thresholds() {
    assert_eq!(near_reset_hours(), 5);
    assert_eq!(slow_min_remaining_percent(), 50.0);
}

#[test]
fn s16_4_pacing_slow_true_at_both_boundaries() {
    let reset = now() + Duration::from_secs(5 * 3600);
    let (row, read) = boundary_snapshot(50.0, reset);
    assert!(slow_predicate(&row, &read, now()));
}

#[test]
fn s16_4_pacing_slow_false_below_50() {
    let reset = now() + Duration::from_secs(5 * 3600);
    let (row, read) = boundary_snapshot(49.9, reset);
    assert!(!slow_predicate(&row, &read, now()));
}

#[test]
fn s16_4_pacing_slow_false_reset_5h_1s() {
    let reset = now() + Duration::from_secs(5 * 3600 + 1);
    let (row, read) = boundary_snapshot(50.0, reset);
    assert!(!slow_predicate(&row, &read, now()));
}

#[test]
fn s16_4_pacing_slow_false_reset_in_past() {
    let reset = now() - Duration::from_secs(1);
    let (row, read) = boundary_snapshot(50.0, reset);
    assert!(!slow_predicate(&row, &read, now()));
}

#[test]
fn s16_4_pacing_slow_false_reset_equals_now() {
    let reset = now();
    let (row, read) = boundary_snapshot(50.0, reset);
    assert!(!slow_predicate(&row, &read, now()));
}

#[test]
fn s16_4_pacing_slow_true_zero_burn_no_history() {
    let reset = now() + Duration::from_secs(2 * 3600);
    let observed = now() - Duration::from_secs(30 * 60);
    let row = reading(
        "bind-codex-a",
        80.0,
        reset,
        observed,
        ReadingValidity::Valid,
    );
    let read = successful_snapshot(row.clone());
    assert!(slow_predicate(&row, &read, now()));
}

#[test]
fn s16_4_pacing_slow_false_80pct_reset_6h() {
    let reset = now() + Duration::from_secs(6 * 3600);
    let (row, read) = boundary_snapshot(80.0, reset);
    assert!(!slow_predicate(&row, &read, now()));
}

#[test]
fn s16_4_pacing_slow_false_estimated_basis() {
    let reset = now() + Duration::from_secs(5 * 3600);
    let (mut row, read) = boundary_snapshot(50.0, reset);
    row.basis = Some(MeasurementBasis::Estimated);
    assert!(!slow_predicate(&row, &read, now()));
}

#[test]
fn s16_4_pacing_slow_false_rolling_reset() {
    let reset = now() + Duration::from_secs(5 * 3600);
    let (mut row, read) = boundary_snapshot(50.0, reset);
    row.reset_semantics = ResetSemantics::Rolling;
    assert!(!slow_predicate(&row, &read, now()));
}

#[test]
fn s16_4_pacing_slow_false_reset_unknown() {
    let reset = now() + Duration::from_secs(5 * 3600);
    let (mut row, read) = boundary_snapshot(50.0, reset);
    row.reset_at_utc = None;
    assert!(!slow_predicate(&row, &read, now()));
}

#[test]
fn a4_pacing_slow_false_failed_young_cache() {
    let reset = now() + Duration::from_secs(5 * 3600);
    let (mut row, _read) = boundary_snapshot(50.0, reset);
    row.observed_at_utc = now() - Duration::from_secs(10 * 60);
    let read = snapshot(
        "bind-codex-a",
        vec![row.clone()],
        30,
        ReadAttemptStatus::Failed,
        |_| {},
    );
    assert!(!slow_predicate(&row, &read, now()));
}

#[test]
fn a4_pacing_slow_false_age_equals_f() {
    let reset = now() + Duration::from_secs(5 * 3600);
    let observed = now() - Duration::from_secs(60 * 60);
    let row = reading(
        "bind-codex-a",
        50.0,
        reset,
        observed,
        ReadingValidity::Stale,
    );
    let read = successful_snapshot(row.clone());
    assert!(!slow_predicate(&row, &read, now()));
}

#[test]
fn a4_pacing_slow_true_age_100m_check_120() {
    let reset = now() + Duration::from_secs(5 * 3600);
    let observed = now() - Duration::from_secs(100 * 60);
    let row = reading(
        "bind-codex-a",
        50.0,
        reset,
        observed,
        ReadingValidity::Valid,
    );
    let read = snapshot(
        "bind-codex-a",
        vec![row.clone()],
        120,
        ReadAttemptStatus::Success,
        |_| {},
    );
    assert!(slow_predicate(&row, &read, now()));
}

#[test]
fn s16_4_pacing_slow_false_blocking_window_zero() {
    let reset = now() + Duration::from_secs(5 * 3600);
    let (row, mut read) = boundary_snapshot(50.0, reset);
    let extra = reading("bind-codex-a", 0.0, reset, now(), ReadingValidity::Valid);
    read.readings.push(extra);
    assert!(!slow_predicate(&row, &read, now()));
}

#[test]
fn s16_4_pacing_slow_false_blocking_window_unknown() {
    let reset = now() + Duration::from_secs(5 * 3600);
    let (row, _read) = boundary_snapshot(50.0, reset);
    let read = snapshot(
        "bind-codex-a",
        vec![row.clone()],
        30,
        ReadAttemptStatus::Success,
        |s| s.unknown_blocking_windows = vec!["weekly".to_string()],
    );
    assert!(!slow_predicate(&row, &read, now()));
}

#[test]
fn s16_4_pacing_slow_false_applicability_unknown() {
    let reset = now() + Duration::from_secs(5 * 3600);
    let (row, _read) = boundary_snapshot(50.0, reset);
    let read = snapshot(
        "bind-codex-a",
        vec![row.clone()],
        30,
        ReadAttemptStatus::Success,
        |s| s.applicability_known = false,
    );
    assert!(!slow_predicate(&row, &read, now()));
}

#[test]
fn s16_4_pacing_slow_body_fields() {
    let reset = now() + Duration::from_secs(2 * 3600);
    let observed = now() - Duration::from_secs(30 * 60);
    let row = reading(
        "bind-codex-a",
        80.0,
        reset,
        observed,
        ReadingValidity::Valid,
    );
    let read = successful_snapshot(row.clone());
    let body = slow_body(&row, &read, &eligibility_pull(false, &[]), None, now());
    assert!(body.q == row.quota, "body.q matches expected value");
    assert!(
        body.episode == row.quota_episode_id,
        "body.episode matches expected value"
    );
    assert!(
        body.remaining == 80.0,
        "body.remaining matches expected value"
    );
    assert!(body.reset == reset, "body.reset matches expected value");
    assert!(body.age == 1800, "body.age matches expected value");
}

#[test]
fn s16_4_pacing_slow_body_fresh_pull_count_1() {
    let reset = now() + Duration::from_secs(2 * 3600);
    let row = reading("bind-codex-a", 80.0, reset, now(), ReadingValidity::Valid);
    let read = successful_snapshot(row.clone());
    let mut elig = eligibility_pull(false, &[]);
    elig.eligible_agents = Some(vec!["agent-a".to_string()]);
    elig.eligible_queued_task_ids = Some(vec!["t1".to_string()]);
    elig.eligible_queued_task_count = Some(1);
    let body = slow_body(&row, &read, &elig, None, now());
    assert!(
        body.agents == Some(vec!["agent-a".to_string()]),
        "body.agents matches expected value"
    );
    assert!(body.count == Some(1), "body.count matches expected value");
    assert!(body.reason.is_none(), "body.reason matches expected value");
}

#[test]
fn s16_4_pacing_slow_body_pull_timeout() {
    let row = reading("bind-codex-a", 80.0, now(), now(), ReadingValidity::Valid);
    let read = successful_snapshot(row.clone());
    let body = slow_body(
        &row,
        &read,
        &eligibility_pull(true, &["timeout"]),
        None,
        now(),
    );
    assert!(body.agents.is_none(), "body.agents matches expected value");
    assert!(body.count.is_none(), "body.count matches expected value");
    assert!(
        body.reason.as_deref() == Some("timeout"),
        "body.reason matches expected value"
    );
}

#[test]
fn s16_4_pacing_slow_body_known_empty_agents() {
    let row = reading("bind-codex-a", 80.0, now(), now(), ReadingValidity::Valid);
    let read = successful_snapshot(row.clone());
    let mut elig = eligibility_pull(false, &[]);
    elig.eligible_agents = Some(vec![]);
    elig.eligible_queued_task_count = Some(0);
    let body = slow_body(&row, &read, &elig, None, now());
    assert!(
        body.agents == Some(vec![]),
        "body.agents matches expected value"
    );
    assert!(body.count == Some(0), "body.count matches expected value");
}

#[test]
fn s16_4_pacing_slow_body_annotations_none() {
    let row = reading("bind-codex-a", 80.0, now(), now(), ReadingValidity::Valid);
    let read = successful_snapshot(row.clone());
    let body = slow_body(&row, &read, &eligibility_pull(false, &[]), None, now());
    assert!(
        body.annotations.is_none(),
        "body.annotations matches expected value"
    );
}

#[test]
fn s16_4_pacing_slow_body_annotations_empty() {
    let row = reading("bind-codex-a", 80.0, now(), now(), ReadingValidity::Valid);
    let read = successful_snapshot(row.clone());
    let body = slow_body(&row, &read, &eligibility_pull(false, &[]), Some(&[]), now());
    assert!(
        body.annotations == Some(vec![]),
        "body.annotations matches expected value"
    );
}

#[test]
fn s16_4_pacing_slow_proj_legacy_and_slow() {
    let legacy = vec![legacy_one()];
    let slow = pacing_candidate("bind-codex-a", UsageNoticeKind::Slow, PacingKind::Slow);
    let parts = projection_input("bind-codex-a", &legacy, &[slow]).expect("composite");
    assert_eq!(parts.binding, "bind-codex-a");
    assert_eq!(parts.legacy.len(), 1);
    assert!(parts.slow.is_some());
    assert!(parts.unused.is_none());
}

#[test]
fn s16_4_pacing_slow_proj_legacy_and_unused() {
    let legacy = vec![legacy_one()];
    let unused = pacing_candidate("bind-codex-a", UsageNoticeKind::Unused, PacingKind::Unused);
    let parts = projection_input("bind-codex-a", &legacy, &[unused]).expect("composite");
    assert!(parts.slow.is_none());
    assert!(parts.unused.is_some());
}

#[test]
fn s16_4_pacing_slow_proj_all_three() {
    let legacy = vec![legacy_one()];
    let slow = pacing_candidate("bind-codex-a", UsageNoticeKind::Slow, PacingKind::Slow);
    let unused = pacing_candidate("bind-codex-a", UsageNoticeKind::Unused, PacingKind::Unused);
    let parts = projection_input("bind-codex-a", &legacy, &[slow, unused]).expect("composite");
    assert_eq!(parts.legacy.len(), 1);
    assert!(parts.slow.is_some());
    assert!(parts.unused.is_some());
}

#[test]
fn s16_4_pacing_slow_proj_legacy_alone_none() {
    assert!(projection_input("bind-codex-a", &[legacy_one()], &[]).is_none());
}

#[test]
fn s16_4_pacing_slow_proj_slow_alone_none() {
    let slow = pacing_candidate("bind-codex-a", UsageNoticeKind::Slow, PacingKind::Slow);
    assert!(projection_input("bind-codex-a", &[], &[slow]).is_none());
}

#[test]
fn s16_4_pacing_slow_proj_other_binding_ignored() {
    let slow = pacing_candidate("bind-muse-a", UsageNoticeKind::Slow, PacingKind::Slow);
    assert!(projection_input("bind-codex-a", &[legacy_one()], &[slow]).is_none());
}

#[test]
fn s16_5_unused_age_8_hours() {
    assert_eq!(unused_age_hours(), 8);
}

#[test]
fn s16_5_unused_baseline_assignment() {
    let binding = UsageBinding {
        assigned_at: Some(now() - Duration::from_secs(8 * 3600)),
        selected_at: now() - Duration::from_secs(9 * 3600),
        latest_admitted_turn_start: None,
        ..unused_read("b", 80.0, |_| {}).binding
    };
    let b = unused_baseline(&binding).expect("baseline");
    assert!(matches!(b.basis, UnusedBasis::Assignment));
    assert_eq!(b.instant, binding.assigned_at.unwrap());
}

#[test]
fn s16_5_unused_baseline_selection() {
    let binding = UsageBinding {
        assigned_at: None,
        selected_at: at(NOW_SECS - 3600),
        latest_admitted_turn_start: None,
        ..unused_read("b", 80.0, |_| {}).binding
    };
    let b = unused_baseline(&binding).expect("baseline");
    assert!(matches!(b.basis, UnusedBasis::Selection));
    assert_eq!(b.instant, binding.selected_at);
}

#[test]
fn s16_5_unused_baseline_latest_turn() {
    let l = now() - Duration::from_secs(3600);
    let a = now() - Duration::from_secs(7200);
    let binding = UsageBinding {
        latest_admitted_turn_start: Some(l),
        assigned_at: Some(a),
        selected_at: a,
        ..unused_read("b", 80.0, |_| {}).binding
    };
    let b = unused_baseline(&binding).expect("baseline");
    assert!(matches!(b.basis, UnusedBasis::LatestAdmittedTurn));
    assert_eq!(b.instant, l);
}

fn unused_read(
    binding: &str,
    remaining: f64,
    extra: impl FnOnce(&mut UsageBinding),
) -> UsageReadSnapshot {
    let row = reading(
        binding,
        remaining,
        now() + Duration::from_secs(3600),
        now(),
        ReadingValidity::Valid,
    );
    snapshot(binding, vec![row], 30, ReadAttemptStatus::Success, |s| {
        extra(&mut s.binding)
    })
}

#[test]
fn s16_5_unused_classify_exactly_8h() {
    let read = unused_read("bind-codex-a", 80.0, |b| {
        b.assigned_at = Some(now() - Duration::from_secs(8 * 3600));
    });
    let anns = classify_unused(&[read], &eligibility_pull(false, &[]), "eval-1", now());
    assert!(anns.iter().any(|a| a.state == UnusedState::Unused
        && a.evaluation_id == "eval-1"
        && a.observed_at_utc == now()));
}

#[test]
fn s16_5_unused_classify_7h59m_not_unused() {
    let read = unused_read("bind-codex-a", 80.0, |b| {
        b.assigned_at = Some(now() - Duration::from_secs(8 * 3600 - 60));
    });
    let anns = classify_unused(&[read], &eligibility_pull(false, &[]), "eval-1", now());
    assert!(!anns.iter().any(|a| a.state == UnusedState::Unused));
}

#[test]
fn s16_5_unused_classify_recent_turn_not_unused() {
    let read = unused_read("bind-codex-a", 80.0, |b| {
        b.assigned_at = Some(now() - Duration::from_secs(9 * 3600));
        b.latest_admitted_turn_start = Some(now() - Duration::from_secs(3600));
    });
    let anns = classify_unused(&[read], &eligibility_pull(false, &[]), "eval-1", now());
    assert_eq!(anns.len(), 1);
    assert_eq!(anns[0].opaque_source_binding, "bind-codex-a");
    assert_ne!(anns[0].state, UnusedState::Unused);
}

#[test]
fn s16_5_unused_classify_running_turn_blocks() {
    let read = unused_read("bind-codex-a", 80.0, |b| {
        b.assigned_at = Some(now() - Duration::from_secs(9 * 3600));
        b.current_turn = Some("turn-1".into());
    });
    let anns = classify_unused(&[read], &eligibility_pull(false, &[]), "eval-1", now());
    assert!(!anns.iter().any(|a| a.state == UnusedState::Unused));
}

#[test]
fn s16_5_unused_classify_no_agent_binding() {
    let read = unused_read("bind-codex-a", 80.0, |b| {
        b.agent_id = None;
        b.assigned_at = Some(now() - Duration::from_secs(9 * 3600));
    });
    let anns = classify_unused(&[read], &eligibility_pull(false, &[]), "eval-1", now());
    assert_eq!(anns.len(), 1);
    assert_eq!(anns[0].agent_id, None);
}

#[test]
fn s16_5_unused_classify_unconfigured_absent() {
    let read = unused_read("bind-codex-a", 80.0, |b| b.configured = false);
    let anns = classify_unused(&[read], &eligibility_pull(false, &[]), "eval-1", now());
    assert!(anns.is_empty());
}

#[test]
fn s16_5_unused_classify_exhausted_quota_absent() {
    let read = unused_read("bind-codex-a", 0.0, |_| {});
    let anns = classify_unused(&[read], &eligibility_pull(false, &[]), "eval-1", now());
    assert!(anns.is_empty());
}

#[test]
fn s16_5_unused_classify_pull_unknown() {
    let read = unused_read("bind-codex-a", 80.0, |_| {});
    let anns = classify_unused(
        &[read],
        &eligibility_pull(true, &["timeout"]),
        "eval-1",
        now(),
    );
    assert_eq!(anns.len(), 1);
    assert_eq!(anns[0].state, UnusedState::Unknown);
    assert!(
        anns[0].reasons == vec!["timeout".to_string()],
        "annotation reasons match timeout"
    );
}

#[test]
fn s16_5_unused_agent_lists_available() {
    let binding = UsageBinding {
        agent_id: Some("a1".into()),
        ..unused_read("b", 80.0, |_| {}).binding
    };
    let mut elig = eligibility_pull(false, &[]);
    elig.eligible_agents = Some(vec!["a1".to_string()]);
    let listed = agent_lists(&binding, &elig);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].agent, "a1");
    assert!(matches!(listed[0].state, AgentAvailability::Available));
    assert_eq!(listed[0].reason, None);
}

#[test]
fn s16_5_unused_agent_lists_pull_failed() {
    let binding = UsageBinding {
        agent_id: Some("a1".into()),
        ..unused_read("b", 80.0, |_| {}).binding
    };
    let listed = agent_lists(&binding, &eligibility_pull(true, &["timeout"]));
    assert_eq!(listed.len(), 1);
    assert!(matches!(listed[0].state, AgentAvailability::Unknown));
    assert_eq!(listed[0].reason.as_deref(), Some("timeout"));
}

fn unused_annotation() -> UnusedAnnotation {
    UnusedAnnotation {
        project_id: "proj-s16a-fixture".into(),
        opaque_source_binding: "bind-codex-a".into(),
        agent_id: Some("agent-a".into()),
        evaluation_id: "eval-1".into(),
        observed_at_utc: now(),
        state: UnusedState::Unused,
        latest_admitted_turn_start: None,
        activity_baseline_at: None,
        age_ms: None,
        reasons: vec![],
    }
}

#[test]
fn s16_5_unused_candidacy_25pct_reset_2h() {
    let reset = now() + Duration::from_secs(2 * 3600);
    let row = reading("bind-codex-a", 25.0, reset, now(), ReadingValidity::Valid);
    let read = successful_snapshot(row);
    assert!(unused_candidacy(&unused_annotation(), &read, now(), true));
}

#[test]
fn s16_5_unused_candidacy_pacing_off() {
    let reset = now() + Duration::from_secs(2 * 3600);
    let row = reading("bind-codex-a", 25.0, reset, now(), ReadingValidity::Valid);
    let read = successful_snapshot(row);
    assert!(!unused_candidacy(&unused_annotation(), &read, now(), false));
}

#[test]
fn s16_5_unused_candidacy_reset_exactly_5h() {
    let reset = now() + Duration::from_secs(5 * 3600);
    let row = reading("bind-codex-a", 25.0, reset, now(), ReadingValidity::Valid);
    let read = successful_snapshot(row);
    assert!(unused_candidacy(&unused_annotation(), &read, now(), true));
}

#[test]
fn s16_5_unused_candidacy_reset_beyond_5h() {
    let reset = now() + Duration::from_secs(5 * 3600 + 1);
    let row = reading("bind-codex-a", 25.0, reset, now(), ReadingValidity::Valid);
    let read = successful_snapshot(row);
    assert!(!unused_candidacy(&unused_annotation(), &read, now(), true));
}

#[test]
fn s16_5_unused_candidacy_blocking_window_exhausted() {
    let reset = now() + Duration::from_secs(2 * 3600);
    let row = reading("bind-codex-a", 25.0, reset, now(), ReadingValidity::Valid);
    let extra = reading("bind-codex-a", 0.0, reset, now(), ReadingValidity::Valid);
    let read = snapshot(
        "bind-codex-a",
        vec![row, extra],
        30,
        ReadAttemptStatus::Success,
        |_| {},
    );
    assert!(!unused_candidacy(&unused_annotation(), &read, now(), true));
}

#[test]
fn s16_5_unused_candidacy_blocking_window_unknown() {
    let reset = now() + Duration::from_secs(2 * 3600);
    let row = reading("bind-codex-a", 25.0, reset, now(), ReadingValidity::Valid);
    let read = snapshot(
        "bind-codex-a",
        vec![row],
        30,
        ReadAttemptStatus::Success,
        |s| s.unknown_blocking_windows = vec!["weekly".into()],
    );
    assert!(!unused_candidacy(&unused_annotation(), &read, now(), true));
}

#[test]
fn s16_5_unused_candidacy_not_unused_annotation() {
    let mut ann = unused_annotation();
    ann.state = UnusedState::Paused;
    let reset = now() + Duration::from_secs(2 * 3600);
    let row = reading("bind-codex-a", 25.0, reset, now(), ReadingValidity::Valid);
    let read = successful_snapshot(row);
    assert!(!unused_candidacy(&ann, &read, now(), true));
}
