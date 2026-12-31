use std::time::{Duration, SystemTime};

use wefton_contracts::usage_outcome_records::{UnusedAnnotation, UnusedState};
use wefton_contracts::usage_records::{
    MeasurementBasis, QuotaReading, ReadAttemptStatus, ReadingValidity, ResetSemantics,
    UsageBinding, UsageReadSnapshot,
};

use crate::forecast::freshness_bound_minutes;
use crate::pacing_slow::near_reset_hours;

const UNUSED_AGE_HOURS: u64 = 8;
const SECONDS_PER_HOUR: u64 = 3600;

pub fn unused_age_hours() -> u64 {
    UNUSED_AGE_HOURS
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnusedBasis {
    Selection,
    Assignment,
    LatestAdmittedTurn,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnusedBaseline {
    pub basis: crate::unused::UnusedBasis,
    pub instant: std::time::SystemTime,
}

pub fn unused_baseline(
    binding: &wefton_contracts::usage_records::UsageBinding,
) -> Option<crate::unused::UnusedBaseline> {
    if let Some(instant) = binding.latest_admitted_turn_start {
        return Some(UnusedBaseline {
            basis: UnusedBasis::LatestAdmittedTurn,
            instant,
        });
    }
    if let Some(instant) = binding.assigned_at {
        return Some(UnusedBaseline {
            basis: UnusedBasis::Assignment,
            instant,
        });
    }
    Some(UnusedBaseline {
        basis: UnusedBasis::Selection,
        instant: binding.selected_at,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentAvailability {
    Available,
    Paused,
    Unavailable,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedAgent {
    pub agent: String,
    pub state: crate::unused::AgentAvailability,
    pub reason: Option<String>,
}

pub fn agent_lists(
    binding: &wefton_contracts::usage_records::UsageBinding,
    eligibility: &wefton_contracts::usage_records::EligibilitySnapshot,
) -> Vec<crate::unused::ListedAgent> {
    if eligibility.unknown {
        if let Some(agent) = &binding.agent_id {
            return vec![ListedAgent {
                agent: agent.clone(),
                state: AgentAvailability::Unknown,
                reason: eligibility.reasons.first().cloned(),
            }];
        }
        return Vec::new();
    }
    match &eligibility.eligible_agents {
        Some(agents) => agents
            .iter()
            .map(|agent| ListedAgent {
                agent: agent.clone(),
                state: AgentAvailability::Available,
                reason: None,
            })
            .collect(),
        None => Vec::new(),
    }
}

fn primary_reading(read: &UsageReadSnapshot) -> Option<&QuotaReading> {
    read.readings.iter().find(|row| {
        matches!(row.basis, Some(MeasurementBasis::Measured))
            && matches!(row.validity, ReadingValidity::Valid)
            && row
                .remaining_percent
                .is_some_and(|remaining| remaining.is_finite() && remaining > 0.0)
    })
}

fn spare_quota_left(read: &UsageReadSnapshot) -> bool {
    if !read.applicability_known || !read.unknown_blocking_windows.is_empty() {
        return false;
    }
    read.readings.iter().all(|row| {
        matches!(row.validity, ReadingValidity::Valid)
            && row
                .remaining_percent
                .is_some_and(|remaining| remaining.is_finite() && remaining > 0.0)
    })
}

fn idle_long_enough(binding: &UsageBinding, snapshot_at: SystemTime) -> bool {
    let Some(baseline) = unused_baseline(binding) else {
        return false;
    };
    let Ok(idle) = snapshot_at.duration_since(baseline.instant) else {
        return false;
    };
    idle >= Duration::from_secs(unused_age_hours().saturating_mul(SECONDS_PER_HOUR))
}

fn recent_admitted_turn(binding: &UsageBinding, snapshot_at: SystemTime) -> bool {
    binding.latest_admitted_turn_start.is_some_and(|start| {
        snapshot_at.duration_since(start).is_ok_and(|age| {
            age < Duration::from_secs(unused_age_hours().saturating_mul(SECONDS_PER_HOUR))
        })
    })
}

fn make_annotation(
    read: &UsageReadSnapshot,
    evaluation_id: &str,
    snapshot_at: SystemTime,
    state: UnusedState,
    reasons: Vec<String>,
) -> UnusedAnnotation {
    let baseline = unused_baseline(&read.binding);
    let age_ms = baseline.as_ref().and_then(|b| {
        snapshot_at
            .duration_since(b.instant)
            .ok()
            .map(|d| d.as_millis() as u64)
    });
    UnusedAnnotation {
        project_id: read.binding.project_id.clone(),
        opaque_source_binding: read.binding.opaque_source_binding.clone(),
        agent_id: read.binding.agent_id.clone(),
        evaluation_id: evaluation_id.to_string(),
        observed_at_utc: snapshot_at,
        state,
        latest_admitted_turn_start: read.binding.latest_admitted_turn_start,
        activity_baseline_at: baseline.map(|b| b.instant),
        age_ms,
        reasons,
    }
}

pub fn classify_unused(
    reads: &[wefton_contracts::usage_records::UsageReadSnapshot],
    eligibility: &wefton_contracts::usage_records::EligibilitySnapshot,
    evaluation_id: &str,
    snapshot_at: std::time::SystemTime,
) -> Vec<wefton_contracts::usage_outcome_records::UnusedAnnotation> {
    let mut out = Vec::new();
    for read in reads {
        if !read.binding.configured {
            continue;
        }
        if read.health.latest_attempt.status != ReadAttemptStatus::Success {
            continue;
        }
        if primary_reading(read).is_none() {
            continue;
        }
        if !read.applicability_known {
            continue;
        }
        if eligibility.unknown {
            out.push(make_annotation(
                read,
                evaluation_id,
                snapshot_at,
                UnusedState::Unknown,
                eligibility.reasons.clone(),
            ));
            continue;
        }
        if unused_baseline(&read.binding)
            .is_some_and(|baseline| snapshot_at.duration_since(baseline.instant).is_err())
        {
            out.push(make_annotation(
                read,
                evaluation_id,
                snapshot_at,
                UnusedState::Unknown,
                vec!["clock reversal".to_string()],
            ));
            continue;
        }
        if read.binding.current_turn.is_none()
            && !recent_admitted_turn(&read.binding, snapshot_at)
            && idle_long_enough(&read.binding, snapshot_at)
        {
            out.push(make_annotation(
                read,
                evaluation_id,
                snapshot_at,
                UnusedState::Unused,
                Vec::new(),
            ));
            continue;
        }
        out.push(make_annotation(
            read,
            evaluation_id,
            snapshot_at,
            UnusedState::Unavailable,
            Vec::new(),
        ));
    }
    out
}

fn near_reset_quota(reading: &QuotaReading, now: SystemTime) -> bool {
    let Some(reset) = reading.reset_at_utc else {
        return false;
    };
    let Ok(delta) = reset.duration_since(now) else {
        return false;
    };
    if delta.is_zero() {
        return false;
    }
    delta <= Duration::from_secs(near_reset_hours().saturating_mul(SECONDS_PER_HOUR))
}

pub fn unused_candidacy(
    annotation: &wefton_contracts::usage_outcome_records::UnusedAnnotation,
    read: &wefton_contracts::usage_records::UsageReadSnapshot,
    now: std::time::SystemTime,
    pacing_enabled: bool,
) -> bool {
    if !pacing_enabled
        || annotation.state != UnusedState::Unused
        || read.health.latest_attempt.status != ReadAttemptStatus::Success
    {
        return false;
    }
    let Some(reading) = primary_reading(read) else {
        return false;
    };
    if !spare_quota_left(read) {
        return false;
    }
    if matches!(reading.reset_semantics, ResetSemantics::Rolling) {
        return false;
    }
    if !near_reset_quota(reading, now) {
        return false;
    }
    let Ok(age) = now.duration_since(reading.observed_at_utc) else {
        return false;
    };
    let bound = Duration::from_secs(
        freshness_bound_minutes(read.effective_check_minutes).saturating_mul(60),
    );
    if age >= bound {
        return false;
    }
    true
}
