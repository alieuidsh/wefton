use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::usage_outcome_records::{UnusedAnnotation, UnusedState};
use wefton_contracts::usage_records::{
    EligibilitySnapshot, MeasurementBasis, QuotaIdentity, QuotaReading, ReadAttempt,
    ReadAttemptStatus, ReadingCompleteness, ReadingValidity, ResetSemantics, UsageBinding,
    UsageBindingHealth, UsageReadSnapshot,
};
use wefton_usage_rules::pacing_slow::{slow_body, slow_predicate};
use wefton_usage_rules::unused::{agent_lists, classify_unused, unused_candidacy};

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
fn extra_unused_annotation_only_blocking_windows() {
    let mut read = unused_read("bind-codex-a", 80.0, |_| {});
    read.readings.push(read.readings[0].clone());
    let pull = eligibility_pull(false, &[]);
    let control = classify_unused(std::slice::from_ref(&read), &pull, "eval-1", now());
    assert_eq!(control.len(), 1);
    assert_eq!(control[0].state, UnusedState::Unused);
    assert!(unused_candidacy(&control[0], &read, now(), true));
    let mut exhausted = read.clone();
    exhausted.readings[1].remaining_percent = Some(0.0);
    let annotation = classify_unused(&[exhausted.clone()], &pull, "eval-1", now());
    assert_eq!(annotation.len(), 1);
    assert_eq!(annotation[0].state, UnusedState::Unused);
    assert_eq!(annotation[0].opaque_source_binding, "bind-codex-a");
    assert!(!unused_candidacy(&annotation[0], &exhausted, now(), true));
    for text in ["", "  ", "weekly", "週"] {
        let mut unknown = read.clone();
        unknown.unknown_blocking_windows = vec![text.to_string()];
        let annotation = classify_unused(std::slice::from_ref(&unknown), &pull, "eval-1", now());
        assert_eq!(annotation.len(), 1);
        assert_eq!(annotation[0].state, UnusedState::Unused);
        assert_eq!(annotation[0].opaque_source_binding, "bind-codex-a");
        assert!(!unused_candidacy(&annotation[0], &unknown, now(), true));
    }
    let mut unknown = read.clone();
    unknown.unknown_blocking_windows = vec!["weekly".into(), "weekly".into()];
    let annotation = classify_unused(std::slice::from_ref(&unknown), &pull, "eval-1", now());
    assert_eq!(annotation.len(), 1);
    assert_eq!(annotation[0].state, UnusedState::Unused);
    assert!(!unused_candidacy(&annotation[0], &unknown, now(), true));
}

#[test]
fn extra_primary_basis_and_validity() {
    let original = unused_read("bind-codex-a", 25.0, |_| {});
    let pull = eligibility_pull(false, &[]);
    for id in ["", "  ", "unknown", "週", "proj"] {
        let mut read = original.clone();
        read.binding.project_id = id.to_string();
        read.binding.opaque_source_binding = id.to_string();
        let result = classify_unused(&[read], &pull, "eval-1", now());
        assert_eq!(result.len(), 1);
        assert!(
            result[0].project_id == id,
            "annotation project_id is preserved"
        );
        assert!(
            result[0].opaque_source_binding == id,
            "annotation binding is preserved"
        );
    }
    let valid = classify_unused(std::slice::from_ref(&original), &pull, "eval-1", now());
    assert_eq!(valid.len(), 1);
    assert_eq!(valid[0].state, UnusedState::Unused);
    assert!(unused_candidacy(
        &unused_annotation(),
        &original,
        now(),
        true
    ));
    for basis in [None, Some(MeasurementBasis::Estimated)] {
        let mut read = original.clone();
        read.readings[0].basis = basis;
        assert!(classify_unused(std::slice::from_ref(&read), &pull, "eval-1", now()).is_empty());
        assert!(!unused_candidacy(&unused_annotation(), &read, now(), true));
    }
    for validity in [
        ReadingValidity::Unknown,
        ReadingValidity::Stale,
        ReadingValidity::Invalid,
    ] {
        let mut read = original.clone();
        read.readings[0].validity = validity;
        assert!(classify_unused(std::slice::from_ref(&read), &pull, "eval-1", now()).is_empty());
        assert!(!unused_candidacy(&unused_annotation(), &read, now(), true));
    }
}

#[test]
fn extra_observed_freshness_boundaries() {
    let (mut row, mut read) = boundary_snapshot(50.0, now() + Duration::from_secs(3600));
    let bound = Duration::from_secs(60 * 60);
    for (delta, expected) in [
        (bound - Duration::from_millis(1), true),
        (bound, false),
        (bound + Duration::from_millis(1), false),
    ] {
        row.observed_at_utc = now() - delta;
        read.readings[0].observed_at_utc = row.observed_at_utc;
        assert!(
            slow_predicate(&row, &read, now()) == expected,
            "slow reading freshness"
        );
        assert!(
            unused_candidacy(&unused_annotation(), &read, now(), true) == expected,
            "unused reading freshness"
        );
    }
}

#[test]
fn extra_eligibility_count_and_reasons() {
    let (row, read) = boundary_snapshot(50.0, now() + Duration::from_secs(3600));
    let mut pull = eligibility_pull(false, &[]);
    for count in [None, Some(0), Some(1)] {
        pull.eligible_queued_task_count = count;
        let body = slow_body(&row, &read, &pull, None, now());
        assert!(
            body.count == count,
            "body.count preserves eligibility count"
        );
    }
    for reasons in [
        vec![],
        vec![""],
        vec!["  "],
        vec!["unknown"],
        vec!["週"],
        vec!["timeout", "timeout"],
    ] {
        let unknown = eligibility_pull(true, &reasons);
        let body = slow_body(&row, &read, &unknown, None, now());
        assert!(
            body.reason.as_deref() == reasons.first().copied(),
            "body.reason preserves first reason"
        );
        let listed = agent_lists(&read.binding, &unknown);
        assert!(
            listed[0].reason.as_deref() == reasons.first().copied(),
            "agent reason preserves first reason"
        );
        let annotations = classify_unused(std::slice::from_ref(&read), &unknown, "eval-1", now());
        assert!(
            annotations[0]
                .reasons
                .iter()
                .map(String::as_str)
                .eq(reasons.iter().copied()),
            "annotation reasons preserve all reasons"
        );
    }
    let unknown = eligibility_pull(true, &["timeout", "other"]);
    let body = slow_body(&row, &read, &unknown, None, now());
    assert!(
        body.reason.as_deref() == Some("timeout"),
        "body.reason is first reason"
    );
    let listed = agent_lists(&read.binding, &unknown);
    assert_eq!(listed.len(), 1);
    assert!(
        listed[0].reason.as_deref() == Some("timeout"),
        "agent reason is first reason"
    );
    let annotations = classify_unused(&[read], &unknown, "eval-1", now());
    assert_eq!(annotations.len(), 1);
    assert!(
        annotations[0].reasons == vec!["timeout".to_string(), "other".to_string()],
        "annotation reasons preserve eligibility reasons"
    );
}
