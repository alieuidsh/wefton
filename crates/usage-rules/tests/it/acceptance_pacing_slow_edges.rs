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
fn unused_candidacy_failed_young_cache() {
    let mut read = unused_read("bind-codex-a", 25.0, |_| {});
    read.readings[0].observed_at_utc = now() - Duration::from_secs(10 * 60);
    read.health.latest_attempt.status = ReadAttemptStatus::Failed;
    assert!(!unused_candidacy(&unused_annotation(), &read, now(), true));
}

fn remaining_outcomes(case: usize) -> (bool, bool, bool) {
    let remaining = [None, Some(0.0), Some(-1.0)][case];
    let (mut row, mut read) = boundary_snapshot(50.0, now() + Duration::from_secs(5 * 3600));
    row.remaining_percent = remaining;
    read.readings[0].remaining_percent = remaining;
    (
        slow_predicate(&row, &read, now()),
        classify_unused(
            std::slice::from_ref(&read),
            &eligibility_pull(false, &[]),
            "eval-1",
            now(),
        )
        .is_empty(),
        unused_candidacy(&unused_annotation(), &read, now(), true),
    )
}

#[test]
fn slow_remaining_absent() {
    assert_eq!(remaining_outcomes(0), (false, true, false));
}
#[test]
fn slow_remaining_zero() {
    assert_eq!(remaining_outcomes(1), (false, true, false));
}
#[test]
fn slow_remaining_negative() {
    assert_eq!(remaining_outcomes(2), (false, true, false));
}

#[test]
fn edge_slow_defaults() {
    assert_eq!(near_reset_hours(), 5);
    assert_eq!(slow_min_remaining_percent(), 50.0);
    assert_eq!(unused_age_hours(), 8);
}

#[test]
fn edge_slow_valid() {
    let (row, read) = boundary_snapshot(50.0, now() + Duration::from_secs(5 * 3600));
    assert_eq!(row.remaining_percent, Some(50.0));
    assert!(matches!(&row.reset_semantics, ResetSemantics::FixedReset));
    assert!(matches!(&row.basis, Some(MeasurementBasis::Measured)));
    assert!(read.unknown_blocking_windows.is_empty());
    assert!(read.applicability_known);
    assert!(
        read.readings
            .iter()
            .all(|r| r.remaining_percent.is_some_and(|x| x > 0.0))
    );
    assert!(slow_predicate(&row, &read, now()));
}

#[test]
fn edge_slow_body_with_annotation() {
    let (row, read) = boundary_snapshot(50.0, now() + Duration::from_secs(5 * 3600));
    let annotation = unused_annotation();
    let body = slow_body(
        &row,
        &read,
        &eligibility_pull(false, &[]),
        Some(std::slice::from_ref(&annotation)),
        now(),
    );
    assert!(
        body.annotations == Some(vec![annotation]),
        "body.annotations matches expected value"
    );
    assert!(body.q == row.quota, "body.q matches expected value");
    assert!(body.count == Some(1), "body.count matches expected value");
    let duplicate = [unused_annotation(), unused_annotation()];
    let body = slow_body(
        &row,
        &read,
        &eligibility_pull(false, &[]),
        Some(&duplicate),
        now(),
    );
    assert!(
        body.annotations.map(|items| items.len()) == Some(2),
        "body.annotations matches expected value"
    );
}

#[test]
fn edge_projection_inputs() {
    let slow = pacing_candidate("bind-codex-a", UsageNoticeKind::Slow, PacingKind::Slow);
    assert!(projection_input("bind-codex-a", &[], std::slice::from_ref(&slow)).is_none());
    let result = projection_input("bind-codex-a", &[legacy_one()], &[slow]);
    assert_eq!(result.map(|p| p.binding), Some("bind-codex-a".to_string()));
}

#[test]
fn edge_baseline_and_agents() {
    let read = unused_read("bind-codex-a", 80.0, |_| {});
    let baseline = unused_baseline(&read.binding).expect("baseline");
    assert_eq!(baseline.basis, UnusedBasis::Selection);
    let list = agent_lists(&read.binding, &eligibility_pull(false, &[]));
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].agent, "agent-a");
    assert_eq!(list[0].state, AgentAvailability::Available);
}

#[test]
fn edge_classify_valid() {
    let read = unused_read("bind-codex-a", 80.0, |_| {});
    let result = classify_unused(&[read], &eligibility_pull(false, &[]), "eval-1", now());
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].state, UnusedState::Unused);
    assert_eq!(result[0].agent_id.as_deref(), Some("agent-a"));
}

#[test]
fn edge_unused_valid() {
    let row = reading(
        "bind-codex-a",
        25.0,
        now() + Duration::from_secs(2 * 3600),
        now(),
        ReadingValidity::Valid,
    );
    let read = successful_snapshot(row);
    assert_eq!(read.readings[0].remaining_percent, Some(25.0));
    assert!(read.unknown_blocking_windows.is_empty());
    assert!(unused_candidacy(&unused_annotation(), &read, now(), true));
}

#[test]
fn edge_unused_reset_now() {
    let row = reading("bind-codex-a", 25.0, now(), now(), ReadingValidity::Valid);
    let read = successful_snapshot(row);
    assert!(!unused_candidacy(&unused_annotation(), &read, now(), true));
}

#[test]
fn edge_control_slow_80() {
    let (row, read) = boundary_snapshot(80.0, now() + Duration::from_secs(5 * 3600));
    assert!(slow_predicate(&row, &read, now()));
}

#[test]
fn edge_unused_control_young_cache() {
    let mut read = unused_read("bind-codex-a", 25.0, |_| {});
    read.readings[0].observed_at_utc = now() - Duration::from_secs(10 * 60);
    assert!(unused_candidacy(&unused_annotation(), &read, now(), true));
}

#[test]
fn edge_extreme_check_minutes() {
    let (row, mut read) = boundary_snapshot(50.0, now() + Duration::from_secs(5 * 3600));
    for check_minutes in [0, u64::MAX] {
        read.effective_check_minutes = check_minutes;
        assert!(slow_predicate(&row, &read, now()));
        assert!(unused_candidacy(&unused_annotation(), &read, now(), true));
    }
}

#[test]
fn edge_extreme_annotation_age() {
    let delta = Duration::from_secs(u64::MAX / 1000 + 1);
    if let Some(later) = now().checked_add(delta) {
        let mut read = unused_read("bind-codex-a", 80.0, |_| {});
        read.binding.selected_at = now();
        let result = classify_unused(&[read], &eligibility_pull(false, &[]), "eval-1", later);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].age_ms, Some(delta.as_millis() as u64));
    } else {
        assert!(now().checked_add(delta).is_none());
    }
}

#[test]
fn edge_annotation_snapshot_epoch() {
    for instant in [UNIX_EPOCH, UNIX_EPOCH - Duration::from_secs(1)] {
        let read = unused_read("bind-codex-a", 80.0, |_| {});
        let result = classify_unused(&[read], &eligibility_pull(false, &[]), "eval-1", instant);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].state, UnusedState::Unknown);
        assert!(
            result[0].reasons == vec!["clock reversal".to_string()],
            "reasons identify clock reversal"
        );
        assert_eq!(result[0].age_ms, None);
    }
}

#[test]
fn edge_optional_reset_and_basis() {
    for reset in [
        None,
        Some(UNIX_EPOCH),
        Some(UNIX_EPOCH - Duration::from_secs(1)),
    ] {
        let (mut row, mut read) = boundary_snapshot(50.0, now() + Duration::from_secs(5 * 3600));
        row.reset_at_utc = reset;
        read.readings[0].reset_at_utc = reset;
        assert!(!slow_predicate(&row, &read, now()));
        assert!(!unused_candidacy(&unused_annotation(), &read, now(), true));
    }
    let (mut row, read) = boundary_snapshot(50.0, now() + Duration::from_secs(5 * 3600));
    row.basis = None;
    assert!(!slow_predicate(&row, &read, now()));
}

#[test]
fn edge_optional_agents_and_bindings() {
    let read = unused_read("bind-codex-a", 80.0, |_| {});
    let row = &read.readings[0];
    for agents in [None, Some(Vec::new())] {
        let mut pull = eligibility_pull(false, &[]);
        pull.eligible_agents = agents.clone();
        assert!(agent_lists(&read.binding, &pull).is_empty());
        let body = slow_body(row, &read, &pull, None, now());
        assert!(body.agents == agents, "body.agents matches expected value");
    }
    for name in ["", "  ", "unknown", "週"] {
        let mut pull = eligibility_pull(false, &[]);
        pull.eligible_agents = Some(vec![name.to_string()]);
        assert_eq!(agent_lists(&read.binding, &pull)[0].agent, name);
        assert!(
            slow_body(row, &read, &pull, None, now()).agents == Some(vec![name.to_string()]),
            "body.agents matches expected value"
        );
    }
    let mut pull = eligibility_pull(false, &[]);
    pull.eligible_agents = Some(vec!["agent-a".into(), "agent-a".into()]);
    assert_eq!(agent_lists(&read.binding, &pull).len(), 2);
    let body = slow_body(row, &read, &pull, None, now());
    assert!(
        body.agents.map(|agents| agents.len()) == Some(2),
        "body.agents matches expected value"
    );
    let active = unused_read("bind-codex-a", 80.0, |_| {});
    let result = classify_unused(&[active], &eligibility_pull(false, &[]), "eval-1", now());
    assert_eq!(result[0].state, UnusedState::Unused);
    for name in ["", "  ", "unknown", "週"] {
        let read = unused_read("bind-codex-a", 80.0, |b| b.agent_id = Some(name.into()));
        let result = classify_unused(&[read], &eligibility_pull(false, &[]), "eval-1", now());
        assert_eq!(result[0].agent_id.as_deref(), Some(name));
        let busy = unused_read("bind-codex-a", 80.0, |b| b.current_turn = Some(name.into()));
        let result = classify_unused(&[busy], &eligibility_pull(false, &[]), "eval-1", now());
        assert_eq!(result[0].state, UnusedState::Unavailable);
    }
}

#[test]
fn edge_vec_and_text_inputs() {
    let (row, mut read) = boundary_snapshot(50.0, now() + Duration::from_secs(5 * 3600));
    assert!(slow_predicate(&row, &read, now()));
    read.readings.clear();
    assert!(!slow_predicate(&row, &read, now()));
    assert!(!unused_candidacy(&unused_annotation(), &read, now(), true));
    read.readings = vec![row.clone(), row.clone()];
    assert!(slow_predicate(&row, &read, now()));
    assert!(unused_candidacy(&unused_annotation(), &read, now(), true));
    for text in ["", "  ", "unknown", "週"] {
        read.unknown_blocking_windows = vec![text.to_string(), text.to_string()];
        assert!(!slow_predicate(&row, &read, now()));
        assert!(!unused_candidacy(&unused_annotation(), &read, now(), true));
        let slow = pacing_candidate(text, UsageNoticeKind::Slow, PacingKind::Slow);
        let result = projection_input(text, &[legacy_one()], &[slow]).expect("matched binding");
        assert_eq!(result.binding, text);
    }
    assert!(projection_input("bind-codex-a", &[legacy_one()], &[]).is_none());
    let slow = pacing_candidate("bind-codex-a", UsageNoticeKind::Slow, PacingKind::Slow);
    let result = projection_input(
        "bind-codex-a",
        &[legacy_one(), legacy_one()],
        &[slow.clone(), slow],
    )
    .expect("matched binding");
    assert_eq!(result.legacy.len(), 2);
}

#[test]
fn edge_optional_baseline_times() {
    let mut read = unused_read("bind-codex-a", 80.0, |_| {});
    read.binding.assigned_at = None;
    read.binding.latest_admitted_turn_start = None;
    assert_eq!(
        unused_baseline(&read.binding).expect("baseline").basis,
        UnusedBasis::Selection
    );
    let result = classify_unused(
        std::slice::from_ref(&read),
        &eligibility_pull(false, &[]),
        "eval-1",
        now(),
    );
    assert_eq!(result[0].state, UnusedState::Unused);
    assert!(
        result[0].activity_baseline_at == Some(read.binding.selected_at),
        "annotation selection baseline matches selection time"
    );
    for instant in [UNIX_EPOCH, UNIX_EPOCH - Duration::from_secs(1)] {
        read.binding.selected_at = instant;
        assert_eq!(
            unused_baseline(&read.binding).expect("baseline").instant,
            instant
        );
        let selected = classify_unused(
            std::slice::from_ref(&read),
            &eligibility_pull(false, &[]),
            "eval-1",
            now(),
        );
        assert_eq!(selected[0].state, UnusedState::Unused);
        assert!(
            selected[0].activity_baseline_at == Some(instant),
            "annotation selection baseline matches instant"
        );
        read.binding.assigned_at = Some(instant);
        let baseline = unused_baseline(&read.binding).expect("baseline");
        assert_eq!(baseline.basis, UnusedBasis::Assignment);
        assert_eq!(baseline.instant, instant);
        let result = classify_unused(
            std::slice::from_ref(&read),
            &eligibility_pull(false, &[]),
            "eval-1",
            now(),
        );
        assert_eq!(result[0].state, UnusedState::Unused);
        read.binding.latest_admitted_turn_start = Some(instant);
        let baseline = unused_baseline(&read.binding).expect("baseline");
        assert_eq!(baseline.basis, UnusedBasis::LatestAdmittedTurn);
        assert_eq!(baseline.instant, instant);
        let result = classify_unused(
            std::slice::from_ref(&read),
            &eligibility_pull(false, &[]),
            "eval-1",
            now(),
        );
        assert_eq!(result[0].state, UnusedState::Unused);
        read.binding.assigned_at = None;
        read.binding.latest_admitted_turn_start = None;
    }
}

#[test]
fn edge_classify_empty_and_duplicate_reads() {
    let pull = eligibility_pull(false, &[]);
    assert!(classify_unused(&[], &pull, "eval-1", now()).is_empty());
    let read = unused_read("bind-codex-a", 80.0, |_| {});
    let result = classify_unused(&[read.clone(), read], &pull, "eval-1", now());
    assert_eq!(result.len(), 2);
    assert!(result.iter().all(|a| a.state == UnusedState::Unused));
}

#[test]
fn edge_control_slow_young_cache() {
    let (mut row, _) = boundary_snapshot(50.0, now() + Duration::from_secs(5 * 3600));
    row.observed_at_utc = now() - Duration::from_secs(10 * 60);
    let read = successful_snapshot(row.clone());
    assert!(slow_predicate(&row, &read, now()));
}

#[test]
fn unused_candidacy_false_rolling_reset() {
    let reset = now() + Duration::from_secs(2 * 3600);
    let mut row = reading("bind-codex-a", 25.0, reset, now(), ReadingValidity::Valid);
    row.reset_semantics = ResetSemantics::Rolling;
    let read = successful_snapshot(row);
    assert!(!unused_candidacy(&unused_annotation(), &read, now(), true));
}

#[test]
fn edge_slow_body_read_has_no_effect() {
    let (row, read) = boundary_snapshot(50.0, now() + Duration::from_secs(5 * 3600));
    let mut other_read = read.clone();
    other_read.readings.clear();
    other_read.applicability_known = false;
    let pull = eligibility_pull(false, &[]);
    let body = slow_body(&row, &read, &pull, None, now());
    let other = slow_body(&row, &other_read, &pull, None, now());
    assert!(body.q == other.q, "body.q is unaffected by read");
    assert!(
        body.episode == other.episode,
        "body.episode is unaffected by read"
    );
    assert!(
        body.remaining == other.remaining,
        "body.remaining is unaffected by read"
    );
    assert!(
        body.reset == other.reset,
        "body.reset is unaffected by read"
    );
    assert!(body.age == other.age, "body.age is unaffected by read");
    assert!(
        body.agents == other.agents,
        "body.agents is unaffected by read"
    );
    assert!(
        body.count == other.count,
        "body.count is unaffected by read"
    );
    assert!(
        body.reason == other.reason,
        "body.reason is unaffected by read"
    );
    assert!(
        body.annotations == other.annotations,
        "body.annotations is unaffected by read"
    );
}

#[test]
fn extra_slow_now_boundary() {
    let (row, read) = boundary_snapshot(50.0, now());
    assert!(slow_predicate(&row, &read, now() - Duration::from_secs(1)));
    assert!(!slow_predicate(&row, &read, now()));
    assert!(!slow_predicate(&row, &read, now() + Duration::from_secs(1)));
}

#[test]
fn extra_slow_body_now_age() {
    let (row, read) = boundary_snapshot(50.0, now() + Duration::from_secs(3600));
    let body = slow_body(&row, &read, &eligibility_pull(false, &[]), None, now());
    assert!(body.age == 1800, "body.age reflects now");
}

#[test]
fn extra_unused_evaluation_ids() {
    let read = unused_read("bind-codex-a", 80.0, |_| {});
    for id in ["", "  ", "unknown", "週", "eval-1"] {
        let result = classify_unused(
            std::slice::from_ref(&read),
            &eligibility_pull(false, &[]),
            id,
            now(),
        );
        assert_eq!(result.len(), 1);
        assert!(
            result[0].evaluation_id == id,
            "annotation evaluation_id is preserved"
        );
    }
}

#[test]
fn extra_epoch_evaluations() {
    for instant in [UNIX_EPOCH, UNIX_EPOCH - Duration::from_secs(1)] {
        let row = reading(
            "bind-codex-a",
            80.0,
            instant + Duration::from_secs(3600),
            instant,
            ReadingValidity::Valid,
        );
        let read = successful_snapshot(row.clone());
        assert!(slow_predicate(&row, &read, instant));
        assert!(unused_candidacy(&unused_annotation(), &read, instant, true));
        let body = slow_body(&row, &read, &eligibility_pull(false, &[]), None, instant);
        assert!(body.age == 0, "body.age is zero at the observation instant");
    }
}

#[test]
fn extra_fresh_above_bound() {
    let (mut row, _) = boundary_snapshot(50.0, now() + Duration::from_secs(3600));
    row.observed_at_utc = now() - Duration::from_secs(60 * 60) - Duration::from_millis(1);
    let read = successful_snapshot(row.clone());
    assert!(!slow_predicate(&row, &read, now()));
}

#[test]
fn extra_unused_now_boundary() {
    let (row, read) = boundary_snapshot(50.0, now());
    assert!(unused_candidacy(
        &unused_annotation(),
        &read,
        now() - Duration::from_secs(1),
        true
    ));
    assert!(!unused_candidacy(&unused_annotation(), &read, now(), true));
    assert!(!unused_candidacy(
        &unused_annotation(),
        &read,
        now() + Duration::from_secs(1),
        true
    ));
    assert!(row.reset_at_utc.is_some());
}

#[test]
fn classify_unused_failed_young_cache() {
    let mut read = unused_read("bind-codex-a", 80.0, |_| {});
    let control = classify_unused(
        std::slice::from_ref(&read),
        &eligibility_pull(false, &[]),
        "eval-1",
        now(),
    );
    assert_eq!(control.len(), 1);
    assert_eq!(control[0].state, UnusedState::Unused);
    read.health.latest_attempt.status = ReadAttemptStatus::Failed;
    let result = classify_unused(&[read], &eligibility_pull(false, &[]), "eval-1", now());
    assert!(!result.iter().any(|a| a.state == UnusedState::Unused));
    assert!(result.is_empty());
}

#[test]
fn edge_secondary_window_validity() {
    let (row, mut read) = boundary_snapshot(50.0, now() + Duration::from_secs(5 * 3600));
    read.readings.push(row.clone());
    assert!(slow_predicate(&row, &read, now()));
    assert!(unused_candidacy(&unused_annotation(), &read, now(), true));
    for validity in [ReadingValidity::Unknown, ReadingValidity::Stale] {
        read.readings[1].validity = validity;
        assert!(!slow_predicate(&row, &read, now()));
        assert!(!unused_candidacy(&unused_annotation(), &read, now(), true));
    }
}

#[test]
fn extra_slow_completeness() {
    let (mut row, read) = boundary_snapshot(50.0, now() + Duration::from_secs(5 * 3600));
    assert!(slow_predicate(&row, &read, now()));
    row.completeness = ReadingCompleteness::Partial;
    assert!(!slow_predicate(&row, &read, now()));
}

#[test]
fn extra_unused_applicability() {
    let mut read = unused_read("bind-codex-a", 25.0, |_| {});
    let control = classify_unused(
        std::slice::from_ref(&read),
        &eligibility_pull(false, &[]),
        "eval-1",
        now(),
    );
    assert_eq!(control.len(), 1);
    assert_eq!(control[0].state, UnusedState::Unused);
    assert!(unused_candidacy(&unused_annotation(), &read, now(), true));
    read.applicability_known = false;
    let result = classify_unused(
        std::slice::from_ref(&read),
        &eligibility_pull(false, &[]),
        "eval-1",
        now(),
    );
    assert!(result.is_empty());
    assert!(!unused_candidacy(&unused_annotation(), &read, now(), true));
}
