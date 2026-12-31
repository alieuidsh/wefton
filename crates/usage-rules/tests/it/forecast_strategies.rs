use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_contracts::usage_outcome_records::{ForecastStatus, NotProjectableReason};
use wefton_contracts::usage_records::{
    MeasurementBasis, QuotaIdentity, QuotaReading, ReadAttempt, ReadAttemptStatus,
    ReadingCompleteness, ReadingValidity, ResetSemantics, UsageBinding, UsageBindingHealth,
    UsageReadSnapshot, UsageSourceEvidence,
};
use wefton_usage_rules::forecast::{forecast, validate_series};
use wefton_usage_rules::forecast_strategy::{fixed_reset_strategy, registered_strategy};

const DAY0: u64 = 1_794_182_400;

fn at(h: u64, m: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(DAY0 + h * 3600 + m * 60)
}

fn quota() -> QuotaIdentity {
    QuotaIdentity {
        project_id: "p".to_string(),
        runtime_or_route_id: "rt-a".to_string(),
        opaque_source_id: "s1".to_string(),
        pool: "pool-a".to_string(),
        window: "short".to_string(),
        model_scope: None,
    }
}

fn reading(id: &str, seq: u64, t: SystemTime, used: f64) -> QuotaReading {
    QuotaReading {
        quota: quota(),
        record_id: id.to_string(),
        sequence: seq,
        observed_at_utc: t,
        used_percent: Some(used),
        remaining_percent: Some(100.0 - used),
        reset_at_utc: Some(at(14, 0)),
        reset_semantics: ResetSemantics::FixedReset,
        quota_episode_id: "e1".to_string(),
        source_evidence: UsageSourceEvidence {
            source_id: "s1".to_string(),
            source_version: None,
            runtime_version: None,
            probed_at: None,
            evidence_refs: Vec::new(),
        },
        basis: Some(MeasurementBasis::Measured),
        completeness: ReadingCompleteness::Complete,
        validity: ReadingValidity::Valid,
        reason: None,
        history_incomplete: false,
    }
}

fn fx5() -> UsageReadSnapshot {
    UsageReadSnapshot {
        binding: UsageBinding {
            project_id: "p".to_string(),
            runtime_or_route_id: "rt-a".to_string(),
            opaque_source_binding: "s1".to_string(),
            pool_model_associations: Vec::new(),
            selected_at: at(8, 0),
            assigned_at: None,
            statuses: std::collections::BTreeMap::new(),
            agent_id: None,
            current_turn: None,
            latest_admitted_turn_start: None,
            configured: true,
        },
        readings: vec![reading("sample1", 1, at(10, 0), 80.0)],
        last_good_readings: Vec::new(),
        attempts: Vec::new(),
        health: UsageBindingHealth {
            project_id: "p".to_string(),
            opaque_source_binding: "s1".to_string(),
            latest_attempt: ReadAttempt {
                attempt_id: "a1".to_string(),
                observed_at_utc: at(10, 0),
                status: ReadAttemptStatus::Success,
                reason: None,
            },
            last_success_at: Some(at(10, 0)),
            failure_episode_id: None,
        },
        history: vec![
            reading("sample0", 0, at(9, 0), 70.0),
            reading("sample1", 1, at(10, 0), 80.0),
        ],
        unknown_blocking_windows: Vec::new(),
        applicability_known: true,
        effective_check_minutes: 30,
        observed_at_utc: at(10, 0),
    }
}

#[test]
fn s16_2_strategy_fixed_semantics() {
    let strategy = fixed_reset_strategy();
    assert!(matches!(strategy.semantics(), ResetSemantics::FixedReset));
}

#[test]
fn s16_2_strategy_registered_fixed() {
    let strategy = registered_strategy(ResetSemantics::FixedReset).expect("registered");
    assert!(matches!(strategy.semantics(), ResetSemantics::FixedReset));
}

#[test]
fn s16_2_strategy_registered_rolling() {
    assert!(registered_strategy(ResetSemantics::Rolling).is_none());
}

#[test]
fn s16_2_strategy_registered_unknown() {
    assert!(registered_strategy(ResetSemantics::Unknown).is_none());
}

#[test]
fn s16_2_strategy_same_numbers_as_forecast() {
    let s = fx5();
    let projected = fixed_reset_strategy().project(&s, &quota(), at(10, 0));
    let direct = forecast(&s, &quota(), at(10, 0));
    assert!(matches!(projected.status, ForecastStatus::Projectable));
    assert_eq!(projected.rate_points_per_hour, Some(10.0));
    assert_eq!(projected.projected_percent, Some(120.0));
    assert_eq!(projected.exhaustion_at, Some(at(12, 0)));
    assert_eq!(projected.rate_points_per_hour, direct.rate_points_per_hour);
    assert_eq!(projected.projected_percent, direct.projected_percent);
    assert_eq!(projected.exhaustion_at, direct.exhaustion_at);
}

#[test]
fn edge_strategy_semantics_accessor() {
    let registered = registered_strategy(ResetSemantics::FixedReset).expect("registered");
    assert!(matches!(registered.semantics(), ResetSemantics::FixedReset));
    assert!(matches!(
        fixed_reset_strategy().semantics(),
        ResetSemantics::FixedReset
    ));
}

#[test]
fn edge_strategy_project_rolling_snapshot_is_not_projectable() {
    let mut s = fx5();
    s.readings[0].reset_semantics = ResetSemantics::Rolling;
    let out = fixed_reset_strategy().project(&s, &quota(), at(10, 0));
    assert!(matches!(out.status, ForecastStatus::NotProjectable));
    assert!(matches!(
        out.reason,
        Some(NotProjectableReason::UnsupportedRollingSemantics)
    ));
    assert!(out.rate_points_per_hour.is_none());
}

#[test]
fn edge_snapshot_check_minutes_u64_max() {
    assert!(
        at(10, 0)
            .checked_sub(Duration::from_secs(u64::MAX))
            .is_none()
    );
    for check_minutes in [u64::MAX - 1, u64::MAX] {
        let mut snapshot = fx5();
        snapshot.effective_check_minutes = check_minutes;
        assert!(validate_series(&snapshot, &quota(), at(10, 0)).is_none());
        for result in [
            forecast(&snapshot, &quota(), at(10, 0)),
            fixed_reset_strategy().project(&snapshot, &quota(), at(10, 0)),
        ] {
            assert!(matches!(result.status, ForecastStatus::Projectable));
            assert_eq!(result.rate_points_per_hour, Some(10.0));
            assert_eq!(result.projected_percent, Some(120.0));
            assert_eq!(result.exhaustion_at, Some(at(12, 0)));
        }
    }
}

#[test]
fn edge_smallest_projectable_chain() {
    let mut snapshot = fx5();
    snapshot.history.truncate(1);
    assert_eq!(snapshot.history.len(), 1);
    let result = forecast(&snapshot, &quota(), at(10, 0));
    assert!(matches!(result.status, ForecastStatus::Projectable));
    assert_eq!(result.rate_points_per_hour, Some(10.0));
    assert_eq!(result.projected_percent, Some(120.0));
    assert_eq!(result.exhaustion_at, Some(at(12, 0)));
    assert_eq!(
        result.selected_sample_ids,
        vec!["sample0".to_string(), "sample1".to_string()]
    );
}

#[test]
fn huge_lookback_preserves_pre_epoch_history() {
    let t1 = UNIX_EPOCH + Duration::from_secs(1800);
    let reset = t1 + Duration::from_secs(14400);
    let mut snapshot = fx5();
    snapshot.history[0].observed_at_utc = UNIX_EPOCH - Duration::from_secs(1800);
    snapshot.history[0].reset_at_utc = Some(reset);
    snapshot.history[1].observed_at_utc = t1;
    snapshot.history[1].reset_at_utc = Some(reset);
    snapshot.readings[0].observed_at_utc = t1;
    snapshot.readings[0].reset_at_utc = Some(reset);
    snapshot.health.latest_attempt.observed_at_utc = t1;
    snapshot.health.last_success_at = Some(t1);
    snapshot.observed_at_utc = t1;
    for check_minutes in [30, u64::MAX] {
        snapshot.effective_check_minutes = check_minutes;
        assert!(validate_series(&snapshot, &quota(), t1).is_none());
        for result in [
            forecast(&snapshot, &quota(), t1),
            fixed_reset_strategy().project(&snapshot, &quota(), t1),
        ] {
            assert!(matches!(result.status, ForecastStatus::Projectable));
            assert_eq!(result.rate_points_per_hour, Some(10.0));
            assert_eq!(result.projected_percent, Some(120.0));
            assert_eq!(result.exhaustion_at, Some(t1 + Duration::from_secs(7200)));
        }
    }
}
