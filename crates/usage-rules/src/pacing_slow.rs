use std::time::{Duration, SystemTime};

use wefton_contracts::usage_outcome_records::{
    UsageNoticeCandidate, UsageNoticeKey, UsageNoticeKind,
};
use wefton_contracts::usage_records::{
    MeasurementBasis, QuotaReading, ReadAttemptStatus, ReadingCompleteness, ReadingValidity,
    ResetSemantics, UsageReadSnapshot,
};

use crate::forecast::freshness_bound_minutes;

const NEAR_RESET_HOURS: u64 = 5;
const SLOW_MIN_REMAINING_PERCENT: f64 = 50.0;
const SECONDS_PER_HOUR: u64 = 3600;

pub fn near_reset_hours() -> u64 {
    NEAR_RESET_HOURS
}

pub fn slow_min_remaining_percent() -> f64 {
    SLOW_MIN_REMAINING_PERCENT
}

fn numeric_pacing_basis(reading: &QuotaReading) -> bool {
    matches!(reading.basis, Some(MeasurementBasis::Measured))
        && matches!(reading.completeness, ReadingCompleteness::Complete)
        && matches!(reading.validity, ReadingValidity::Valid)
        && matches!(reading.reset_semantics, ResetSemantics::FixedReset)
        && reading.reset_at_utc.is_some()
}

fn fresh_enough(read: &UsageReadSnapshot, reading: &QuotaReading, now: SystemTime) -> bool {
    let Ok(age) = now.duration_since(reading.observed_at_utc) else {
        return false;
    };
    let bound = Duration::from_secs(
        freshness_bound_minutes(read.effective_check_minutes).saturating_mul(60),
    );
    age < bound
}

fn latest_attempt_ok(read: &UsageReadSnapshot) -> bool {
    matches!(
        read.health.latest_attempt.status,
        ReadAttemptStatus::Success
    )
}

fn reset_in_near_window(reset: SystemTime, now: SystemTime) -> bool {
    let Ok(delta) = reset.duration_since(now) else {
        return false;
    };
    if delta.is_zero() {
        return false;
    }
    let max = Duration::from_secs(near_reset_hours().saturating_mul(SECONDS_PER_HOUR));
    delta <= max
}

fn spare_capacity_known(read: &UsageReadSnapshot) -> bool {
    if !read.applicability_known
        || !read.unknown_blocking_windows.is_empty()
        || read.readings.is_empty()
    {
        return false;
    }
    read.readings.iter().all(|row| {
        matches!(row.validity, ReadingValidity::Valid)
            && row
                .remaining_percent
                .is_some_and(|remaining| remaining.is_finite() && remaining > 0.0)
    })
}

pub fn slow_predicate(
    reading: &wefton_contracts::usage_records::QuotaReading,
    read: &wefton_contracts::usage_records::UsageReadSnapshot,
    now: std::time::SystemTime,
) -> bool {
    if !numeric_pacing_basis(reading)
        || !latest_attempt_ok(read)
        || !fresh_enough(read, reading, now)
    {
        return false;
    }
    let Some(reset) = reading.reset_at_utc else {
        return false;
    };
    if !reset_in_near_window(reset, now) {
        return false;
    }
    let Some(remaining) = reading.remaining_percent else {
        return false;
    };
    if !remaining.is_finite() || remaining < slow_min_remaining_percent() {
        return false;
    }
    spare_capacity_known(read)
}

#[derive(Debug, Clone, PartialEq)]
pub struct SlowBody {
    pub q: wefton_contracts::usage_records::QuotaIdentity,
    pub episode: String,
    pub remaining: f64,
    pub reset: std::time::SystemTime,
    pub evaluated_at: std::time::SystemTime,
    pub age: u64,
    pub agents: Option<Vec<String>>,
    pub count: Option<u64>,
    pub reason: Option<String>,
    pub annotations: Option<Vec<wefton_contracts::usage_outcome_records::UnusedAnnotation>>,
}

pub fn slow_body(
    reading: &wefton_contracts::usage_records::QuotaReading,
    _read: &wefton_contracts::usage_records::UsageReadSnapshot,
    eligibility: &wefton_contracts::usage_records::EligibilitySnapshot,
    annotations: Option<&[wefton_contracts::usage_outcome_records::UnusedAnnotation]>,
    now: std::time::SystemTime,
) -> crate::pacing_slow::SlowBody {
    let age = now
        .duration_since(reading.observed_at_utc)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let reset = reading.reset_at_utc.unwrap_or(now);
    let (agents, count, reason) = if eligibility.unknown {
        (None, None, eligibility.reasons.first().cloned())
    } else {
        (
            eligibility.eligible_agents.clone(),
            eligibility.eligible_queued_task_count,
            None,
        )
    };
    let annotations = match annotations {
        None => None,
        Some([]) => Some(Vec::new()),
        Some(slice) => Some(slice.to_vec()),
    };
    SlowBody {
        evaluated_at: now,
        q: reading.quota.clone(),
        episode: reading.quota_episode_id.clone(),
        remaining: reading.remaining_percent.unwrap_or(0.0),
        reset,
        age,
        agents,
        count,
        reason,
        annotations,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LegacyIdleCandidate {
    pub runtime: String,
    pub window: String,
    pub remaining_percent: f64,
    pub idle_hours: u64,
    pub notify: Vec<crate::pacing_settings::NotifyTarget>,
    pub text: String,
    pub key: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompositeParts {
    pub binding: String,
    pub legacy: Vec<crate::pacing_slow::LegacyIdleCandidate>,
    pub slow: Option<wefton_contracts::usage_outcome_records::UsageNoticeCandidate>,
    pub unused: Option<wefton_contracts::usage_outcome_records::UsageNoticeCandidate>,
}

fn pacing_binding(candidate: &UsageNoticeCandidate) -> Option<&str> {
    match &candidate.key {
        UsageNoticeKey::Pacing { quota, .. } => Some(quota.opaque_source_id.as_str()),
        _ => None,
    }
}

pub fn projection_input(
    binding: &str,
    legacy: &[crate::pacing_slow::LegacyIdleCandidate],
    candidates: &[wefton_contracts::usage_outcome_records::UsageNoticeCandidate],
) -> Option<crate::pacing_slow::CompositeParts> {
    if legacy.is_empty() {
        return None;
    }
    let slow = candidates.iter().find(|candidate| {
        candidate.kind == UsageNoticeKind::Slow
            && pacing_binding(candidate).is_some_and(|id| id == binding)
    });
    let unused = candidates.iter().find(|candidate| {
        candidate.kind == UsageNoticeKind::Unused
            && pacing_binding(candidate).is_some_and(|id| id == binding)
    });
    if slow.is_none() && unused.is_none() {
        return None;
    }
    Some(CompositeParts {
        binding: binding.to_string(),
        legacy: legacy.to_vec(),
        slow: slow.cloned(),
        unused: unused.cloned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;
    use wefton_contracts::usage_records::{
        QuotaIdentity, ReadAttempt, UsageBinding, UsageBindingHealth,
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

    #[test]
    fn fresh_enough_strict_boundary() {
        let mut row = reading(
            "binding",
            80.0,
            now() + Duration::from_secs(3600),
            now(),
            ReadingValidity::Valid,
        );
        let read = successful_snapshot(row.clone());
        let bound = Duration::from_secs(freshness_bound_minutes(read.effective_check_minutes) * 60);
        row.observed_at_utc = now() - bound;
        assert!(
            !fresh_enough(&read, &row, now()),
            "age exactly at freshness bound is stale"
        );
        row.observed_at_utc += Duration::from_millis(1);
        assert!(
            fresh_enough(&read, &row, now()),
            "age just below freshness bound is fresh"
        );
    }
}
