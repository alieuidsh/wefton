use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_contracts::usage_outcome_records::{ForecastStatus, NotProjectableReason};
use wefton_contracts::usage_records::{
    MeasurementBasis, QuotaIdentity, QuotaReading, ReadAttempt, ReadAttemptStatus,
    ReadingCompleteness, ReadingValidity, ResetSemantics, UsageBinding, UsageBindingHealth,
    UsageReadSnapshot, UsageSourceEvidence,
};
use wefton_usage_rules::forecast::{
    exhaustion_at, forecast, freshness_bound_minutes, lookback_minutes,
    min_sample_separation_seconds, projected_percent, rate_points_per_hour, validate_series,
};
use wefton_usage_rules::forecast_strategy::registered_strategy;

const DAY0: u64 = 1_794_182_400;

fn at(h: u64, m: u64, s: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(DAY0 + h * 3600 + m * 60 + s)
}

fn quota_of(runtime: &str, source: &str, model: Option<&str>) -> QuotaIdentity {
    QuotaIdentity {
        project_id: "p".to_string(),
        runtime_or_route_id: runtime.to_string(),
        opaque_source_id: source.to_string(),
        pool: "pool-a".to_string(),
        window: "short".to_string(),
        model_scope: model.map(str::to_string),
    }
}

fn quota() -> QuotaIdentity {
    quota_of("rt-a", "s1", None)
}

fn dup(q: &QuotaIdentity) -> QuotaIdentity {
    QuotaIdentity {
        project_id: q.project_id.clone(),
        runtime_or_route_id: q.runtime_or_route_id.clone(),
        opaque_source_id: q.opaque_source_id.clone(),
        pool: q.pool.clone(),
        window: q.window.clone(),
        model_scope: q.model_scope.clone(),
    }
}

fn reading(q: &QuotaIdentity, id: &str, seq: u64, t: SystemTime, used: f64) -> QuotaReading {
    QuotaReading {
        quota: dup(q),
        record_id: id.to_string(),
        sequence: seq,
        observed_at_utc: t,
        used_percent: Some(used),
        remaining_percent: Some(100.0 - used),
        reset_at_utc: Some(at(14, 0, 0)),
        reset_semantics: ResetSemantics::FixedReset,
        quota_episode_id: "e1".to_string(),
        source_evidence: UsageSourceEvidence {
            source_id: q.opaque_source_id.clone(),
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

fn series_for(
    q: &QuotaIdentity,
    samples: &[(&str, SystemTime, f64)],
    check: u64,
) -> UsageReadSnapshot {
    let build = |upto: usize| -> Vec<QuotaReading> {
        samples[..upto]
            .iter()
            .enumerate()
            .map(|(i, (id, t, used))| reading(q, id, i as u64, *t, *used))
            .collect()
    };
    let history = build(samples.len());
    let readings = match samples.last() {
        Some((id, t, used)) => vec![reading(q, id, samples.len() as u64 - 1, *t, *used)],
        None => Vec::new(),
    };
    UsageReadSnapshot {
        binding: UsageBinding {
            project_id: q.project_id.clone(),
            runtime_or_route_id: q.runtime_or_route_id.clone(),
            opaque_source_binding: q.opaque_source_id.clone(),
            pool_model_associations: Vec::new(),
            selected_at: at(8, 0, 0),
            assigned_at: None,
            statuses: std::collections::BTreeMap::new(),
            agent_id: None,
            current_turn: None,
            latest_admitted_turn_start: None,
            configured: true,
        },
        readings,
        last_good_readings: Vec::new(),
        attempts: Vec::new(),
        health: UsageBindingHealth {
            project_id: q.project_id.clone(),
            opaque_source_binding: q.opaque_source_id.clone(),
            latest_attempt: ReadAttempt {
                attempt_id: "a1".to_string(),
                observed_at_utc: at(10, 0, 0),
                status: ReadAttemptStatus::Success,
                reason: None,
            },
            last_success_at: Some(at(10, 0, 0)),
            failure_episode_id: None,
        },
        history,
        unknown_blocking_windows: Vec::new(),
        applicability_known: true,
        effective_check_minutes: check,
        observed_at_utc: at(10, 0, 0),
    }
}

fn series(samples: &[(&str, SystemTime, f64)], check: u64) -> UsageReadSnapshot {
    series_for(&quota(), samples, check)
}

fn fx5() -> UsageReadSnapshot {
    series(
        &[
            ("sample0", at(9, 0, 0), 70.0),
            ("sample1", at(10, 0, 0), 80.0),
        ],
        30,
    )
}

fn ten_twenty() -> UsageReadSnapshot {
    series(
        &[
            ("sample0", at(9, 0, 0), 10.0),
            ("sample1", at(10, 0, 0), 20.0),
        ],
        30,
    )
}

#[test]
fn s16_2_forecast_freshness_30() {
    assert_eq!(freshness_bound_minutes(30), 60);
}

#[test]
fn s16_2_forecast_freshness_off() {
    assert_eq!(freshness_bound_minutes(0), 60);
}

#[test]
fn s16_2_forecast_freshness_120() {
    assert_eq!(freshness_bound_minutes(120), 240);
}

#[test]
fn s16_2_forecast_freshness_1440() {
    assert_eq!(freshness_bound_minutes(1440), 2880);
}

#[test]
fn s16_2_forecast_lookback_30() {
    assert_eq!(lookback_minutes(30), 60);
}

#[test]
fn s16_2_forecast_lookback_120() {
    assert_eq!(lookback_minutes(120), 240);
}

#[test]
fn s16_2_forecast_lookback_1440() {
    assert_eq!(lookback_minutes(1440), 2880);
}

#[test]
fn s16_2_forecast_lookback_off() {
    assert_eq!(lookback_minutes(0), 60);
}

#[test]
fn s16_2_forecast_min_separation() {
    assert_eq!(min_sample_separation_seconds(), 60);
}

#[test]
fn s16_2_forecast_rate_70_to_80() {
    assert_eq!(
        rate_points_per_hour(70.0, at(9, 0, 0), 80.0, at(10, 0, 0)),
        10.0
    );
}

#[test]
fn s16_2_forecast_rate_10_to_20() {
    assert_eq!(
        rate_points_per_hour(10.0, at(9, 0, 0), 20.0, at(10, 0, 0)),
        10.0
    );
}

#[test]
fn s16_2_forecast_rate_flat() {
    assert_eq!(
        rate_points_per_hour(20.0, at(9, 0, 0), 20.0, at(10, 0, 0)),
        0.0
    );
}

#[test]
fn s16_2_forecast_rate_unrounded() {
    let rate = rate_points_per_hour(10.0, at(9, 0, 0), 10.015, at(10, 0, 0));
    assert!((rate - 0.015).abs() < 1e-9);
    assert!((rate - 0.02).abs() > 1e-3);
}

#[test]
fn s16_2_forecast_projected_120() {
    assert_eq!(
        projected_percent(80.0, at(10, 0, 0), 10.0, at(14, 0, 0)),
        120.0
    );
}

#[test]
fn s16_2_forecast_projected_60() {
    assert_eq!(
        projected_percent(20.0, at(10, 0, 0), 10.0, at(14, 0, 0)),
        60.0
    );
}

#[test]
fn s16_2_forecast_projected_equal_reset() {
    assert_eq!(
        projected_percent(80.0, at(10, 0, 0), 10.0, at(12, 0, 0)),
        100.0
    );
}

#[test]
fn s16_2_forecast_exhaustion_12() {
    assert_eq!(exhaustion_at(80.0, at(10, 0, 0), 10.0), Some(at(12, 0, 0)));
}

#[test]
fn s16_2_forecast_exhaustion_18() {
    assert_eq!(exhaustion_at(20.0, at(10, 0, 0), 10.0), Some(at(18, 0, 0)));
}

#[test]
fn s16_2_forecast_exhaustion_zero_rate() {
    assert_eq!(exhaustion_at(20.0, at(10, 0, 0), 0.0), None);
}

#[test]
fn s16_2_forecast_series_valid() {
    assert!(validate_series(&fx5(), &quota(), at(10, 0, 0)).is_none());
}

#[test]
fn s16_2_forecast_series_one_sample() {
    let s = series(&[("sample1", at(10, 0, 0), 80.0)], 30);
    assert!(matches!(
        validate_series(&s, &quota(), at(10, 0, 0)),
        Some(NotProjectableReason::InsufficientHistory)
    ));
}

#[test]
fn s16_2_forecast_series_no_sample() {
    let mut s = fx5();
    s.history.clear();
    assert!(matches!(
        validate_series(&s, &quota(), at(10, 0, 0)),
        Some(NotProjectableReason::InsufficientHistory)
    ));
}

#[test]
fn s16_2_forecast_series_reset_equals_now() {
    let mut s = fx5();
    s.readings[0].reset_at_utc = Some(at(10, 0, 0));
    assert!(matches!(
        validate_series(&s, &quota(), at(10, 0, 0)),
        Some(NotProjectableReason::FutureInvalidReset)
    ));
}

#[test]
fn s16_2_forecast_series_reset_before_now() {
    let mut s = fx5();
    s.readings[0].reset_at_utc = Some(at(9, 30, 0));
    assert!(matches!(
        validate_series(&s, &quota(), at(10, 0, 0)),
        Some(NotProjectableReason::FutureInvalidReset)
    ));
}

#[test]
fn s16_2_forecast_series_failed_latest() {
    let mut s = fx5();
    s.health.latest_attempt.status = ReadAttemptStatus::Failed;
    assert!(matches!(
        validate_series(&s, &quota(), at(10, 1, 0)),
        Some(NotProjectableReason::FailedLatestRead)
    ));
}

#[test]
fn s16_2_forecast_series_age_equals_f() {
    assert!(matches!(
        validate_series(&fx5(), &quota(), at(11, 0, 0)),
        Some(NotProjectableReason::StaleLatestRead)
    ));
}

#[test]
fn s16_2_forecast_series_age_below_f() {
    assert!(validate_series(&fx5(), &quota(), at(10, 59, 59)).is_none());
}

#[test]
fn s16_2_forecast_series_partial_scope() {
    let mut s = fx5();
    s.readings[0].completeness = ReadingCompleteness::Partial;
    assert!(matches!(
        validate_series(&s, &quota(), at(10, 0, 0)),
        Some(NotProjectableReason::InvalidScope)
    ));
}

#[test]
fn s16_2_forecast_series_missing_reset() {
    let mut s = fx5();
    s.readings[0].reset_at_utc = None;
    assert!(matches!(
        validate_series(&s, &quota(), at(10, 0, 0)),
        Some(NotProjectableReason::MissingReset)
    ));
}

#[test]
fn s16_2_forecast_series_rolling() {
    let mut s = fx5();
    s.readings[0].reset_semantics = ResetSemantics::Rolling;
    assert!(matches!(
        validate_series(&s, &quota(), at(10, 0, 0)),
        Some(NotProjectableReason::UnsupportedRollingSemantics)
    ));
}

#[test]
fn s16_2_forecast_series_evicted_history() {
    let mut s = fx5();
    s.readings[0].history_incomplete = true;
    assert!(matches!(
        validate_series(&s, &quota(), at(10, 0, 0)),
        Some(NotProjectableReason::TruncatedHistory)
    ));
}

#[test]
fn s16_2_forecast_series_c120_lookback() {
    let s = series(
        &[
            ("sample0", at(6, 0, 0), 70.0),
            ("sample1", at(10, 0, 0), 80.0),
        ],
        120,
    );
    assert!(validate_series(&s, &quota(), at(10, 0, 0)).is_none());
}

#[test]
fn s16_2_forecast_series_c30_edge_in() {
    let s = series(
        &[
            ("sample0", at(9, 0, 0), 70.0),
            ("sample1", at(10, 0, 0), 80.0),
        ],
        30,
    );
    assert!(validate_series(&s, &quota(), at(10, 0, 0)).is_none());
}

#[test]
fn s16_2_forecast_series_c30_edge_out() {
    let mut s = series(
        &[
            ("sample0", at(8, 59, 59), 70.0),
            ("sample1", at(10, 0, 0), 80.0),
        ],
        30,
    );
    assert!(matches!(
        validate_series(&s, &quota(), at(10, 0, 0)),
        Some(NotProjectableReason::InsufficientHistory)
    ));
    assert_eq!(s.history[0].observed_at_utc, at(8, 59, 59));
    s.history[0].observed_at_utc = at(9, 0, 0);
    assert!(validate_series(&s, &quota(), at(10, 0, 0)).is_none());
}

#[test]
fn s16_2_forecast_series_sep_59s() {
    let s = series(
        &[
            ("sample0", at(9, 59, 1), 70.0),
            ("sample1", at(10, 0, 0), 80.0),
        ],
        30,
    );
    assert!(matches!(
        validate_series(&s, &quota(), at(10, 0, 0)),
        Some(NotProjectableReason::InsufficientHistory)
    ));
}

#[test]
fn s16_2_forecast_series_sep_60s() {
    let s = series(
        &[
            ("sample0", at(9, 59, 0), 70.0),
            ("sample1", at(10, 0, 0), 80.0),
        ],
        30,
    );
    assert!(validate_series(&s, &quota(), at(10, 0, 0)).is_none());
}

#[test]
fn s16_2_forecast_series_episode_break() {
    let mut s = series(
        &[
            ("sample0", at(9, 0, 0), 75.0),
            ("sample1", at(10, 0, 0), 20.0),
        ],
        30,
    );
    s.readings[0].quota_episode_id = "e2".to_string();
    s.history[1].quota_episode_id = "e2".to_string();
    assert!(matches!(
        validate_series(&s, &quota(), at(10, 0, 0)),
        Some(NotProjectableReason::InsufficientHistory)
    ));
}

#[test]
fn s16_2_forecast_series_other_account() {
    let mut s = fx5();
    s.history[0].quota.opaque_source_id = "s2".to_string();
    assert!(matches!(
        validate_series(&s, &quota(), at(10, 0, 0)),
        Some(NotProjectableReason::InsufficientHistory)
    ));
}

#[test]
fn s16_2_forecast_fx5_numbers() {
    let f = forecast(&fx5(), &quota(), at(10, 0, 0));
    assert!(matches!(f.status, ForecastStatus::Projectable));
    assert_eq!(f.rate_points_per_hour, Some(10.0));
    assert_eq!(f.projected_percent, Some(120.0));
    assert_eq!(f.exhaustion_at, Some(at(12, 0, 0)));
    assert!(f.reason.is_none());
    assert_eq!(
        f.selected_sample_ids,
        vec!["sample0".to_string(), "sample1".to_string()]
    );
    assert_eq!(f.measurement_at, Some(at(10, 0, 0)));
    assert_eq!(f.snapshot_at, at(10, 0, 0));
    assert_eq!(f.quota_episode_id, "e1");
}

#[test]
fn s16_2_forecast_equal_reset_numbers() {
    let mut s = fx5();
    s.readings[0].reset_at_utc = Some(at(12, 0, 0));
    let f = forecast(&s, &quota(), at(10, 0, 0));
    assert_eq!(f.projected_percent, Some(100.0));
    assert_eq!(f.exhaustion_at, Some(at(12, 0, 0)));
}

#[test]
fn s16_2_forecast_ten_to_twenty() {
    let f = forecast(&ten_twenty(), &quota(), at(10, 0, 0));
    assert_eq!(f.rate_points_per_hour, Some(10.0));
    assert_eq!(f.projected_percent, Some(60.0));
    assert_eq!(f.exhaustion_at, Some(at(18, 0, 0)));
}

#[test]
fn s16_2_forecast_zero_rate_keeps_u1() {
    let s = series(
        &[
            ("sample0", at(9, 0, 0), 20.0),
            ("sample1", at(10, 0, 0), 20.0),
        ],
        30,
    );
    let f = forecast(&s, &quota(), at(10, 0, 0));
    assert!(matches!(f.status, ForecastStatus::Projectable));
    assert_eq!(f.rate_points_per_hour, Some(0.0));
    assert_eq!(f.projected_percent, Some(20.0));
    assert_eq!(f.exhaustion_at, None);
    assert!(matches!(f.reason, Some(NotProjectableReason::ZeroRate)));
}

#[test]
fn s16_2_forecast_failed_latest_no_numbers() {
    let mut s = fx5();
    s.health.latest_attempt.status = ReadAttemptStatus::Failed;
    let f = forecast(&s, &quota(), at(10, 0, 0));
    assert!(matches!(f.status, ForecastStatus::NotProjectable));
    assert!(matches!(
        f.reason,
        Some(NotProjectableReason::FailedLatestRead)
    ));
    assert!(f.rate_points_per_hour.is_none());
    assert!(f.projected_percent.is_none());
    assert!(f.exhaustion_at.is_none());
}

#[test]
fn s16_2_forecast_reset_not_future_no_numbers() {
    let mut s = fx5();
    s.readings[0].reset_at_utc = Some(at(10, 0, 0));
    let f = forecast(&s, &quota(), at(10, 0, 0));
    assert!(matches!(f.status, ForecastStatus::NotProjectable));
    assert!(matches!(
        f.reason,
        Some(NotProjectableReason::FutureInvalidReset)
    ));
    assert!(f.rate_points_per_hour.is_none());
    assert!(f.projected_percent.is_none());
    assert!(f.exhaustion_at.is_none());
}

#[test]
fn s16_2_forecast_oldest_in_lookback() {
    let s = series(
        &[
            ("s0900", at(9, 0, 0), 60.0),
            ("s0930", at(9, 30, 0), 70.0),
            ("s1000", at(10, 0, 0), 80.0),
        ],
        30,
    );
    let f = forecast(&s, &quota(), at(10, 0, 0));
    assert_eq!(f.rate_points_per_hour, Some(20.0));
    assert_eq!(
        f.selected_sample_ids,
        vec!["s0900".to_string(), "s1000".to_string()]
    );
}

#[test]
fn s16_2_strategy_rolling_not_projectable() {
    let mut s = fx5();
    s.readings[0].reset_semantics = ResetSemantics::Rolling;
    let f = forecast(&s, &quota(), at(10, 0, 0));
    assert!(matches!(f.status, ForecastStatus::NotProjectable));
    assert!(matches!(
        f.reason,
        Some(NotProjectableReason::UnsupportedRollingSemantics)
    ));
    assert!(registered_strategy(ResetSemantics::Rolling).is_none());
}

#[test]
fn s16_2_strategy_no_runtime_branch() {
    let base = forecast(&fx5(), &quota(), at(10, 0, 0));
    let other = quota_of("rt-b", "s1", Some("m"));
    let s = series_for(
        &other,
        &[
            ("sample0", at(9, 0, 0), 70.0),
            ("sample1", at(10, 0, 0), 80.0),
        ],
        30,
    );
    let f = forecast(&s, &other, at(10, 0, 0));
    assert!(matches!(f.status, ForecastStatus::Projectable));
    assert_eq!(f.rate_points_per_hour, Some(10.0));
    assert_eq!(f.projected_percent, Some(120.0));
    assert_eq!(f.exhaustion_at, Some(at(12, 0, 0)));
    assert_eq!(f.rate_points_per_hour, base.rate_points_per_hour);
    assert_eq!(f.projected_percent, base.projected_percent);
    assert_eq!(f.exhaustion_at, base.exhaustion_at);
    assert_eq!(f.quota.runtime_or_route_id, "rt-b");
    assert_eq!(f.quota.model_scope, Some("m".to_string()));
    assert!(registered_strategy(ResetSemantics::FixedReset).is_some());
}

#[test]
fn f1_proof_exhausted_measured_full_window_projectable() {
    let s = series(
        &[
            ("sample0", at(9, 0, 0), 90.0),
            ("sample1", at(10, 0, 0), 100.0),
        ],
        30,
    );
    let f = forecast(&s, &quota(), at(10, 0, 0));
    assert!(matches!(f.status, ForecastStatus::Projectable));
    assert!(!matches!(
        f.reason,
        Some(NotProjectableReason::InvalidScope)
    ));
    assert_eq!(f.exhaustion_at, Some(at(10, 0, 0)));
}

#[test]
fn f1_proof_full_window_99_percent_exhaustion_is_in_the_future() {
    let s = series(
        &[
            ("sample0", at(9, 0, 0), 90.0),
            ("sample1", at(10, 0, 0), 99.0),
        ],
        30,
    );
    let f = forecast(&s, &quota(), at(10, 0, 0));
    assert!(matches!(f.status, ForecastStatus::Projectable));
    assert!(f.exhaustion_at.is_some_and(|t| t > at(10, 0, 0)));
}

#[test]
fn f1_proof_full_window_101_percent_reading_is_invalid_scope() {
    let s = series(
        &[
            ("sample0", at(9, 0, 0), 91.0),
            ("sample1", at(10, 0, 0), 101.0),
        ],
        30,
    );
    let f = forecast(&s, &quota(), at(10, 0, 0));
    assert!(matches!(f.status, ForecastStatus::NotProjectable));
    assert!(matches!(f.reason, Some(NotProjectableReason::InvalidScope)));
}

#[test]
fn f1_proof_intra_lookback_decrease_insufficient_history() {
    let s = series(
        &[
            ("sample0", at(9, 0, 0), 50.0),
            ("sample1", at(9, 30, 0), 90.0),
            ("sample2", at(10, 0, 0), 70.0),
        ],
        30,
    );
    assert!(matches!(
        validate_series(&s, &quota(), at(10, 0, 0)),
        Some(NotProjectableReason::InsufficientHistory)
    ));
}

#[test]
fn f1_proof_unknown_reset_semantics_not_rolling_reason() {
    let mut s = fx5();
    s.readings[0].reset_semantics = ResetSemantics::Unknown;
    assert!(matches!(
        validate_series(&s, &quota(), at(10, 0, 0)),
        Some(NotProjectableReason::InvalidScope)
    ));
    let f = forecast(&s, &quota(), at(10, 0, 0));
    assert!(matches!(f.status, ForecastStatus::NotProjectable));
    assert!(!matches!(
        f.reason,
        Some(NotProjectableReason::UnsupportedRollingSemantics)
    ));
}

#[test]
fn f1_proof_invalid_historical_sample_insufficient_history() {
    let mut s = fx5();
    s.history[0].validity = ReadingValidity::Invalid;
    assert!(matches!(
        validate_series(&s, &quota(), at(10, 0, 0)),
        Some(NotProjectableReason::InsufficientHistory)
    ));
    let f = forecast(&s, &quota(), at(10, 0, 0));
    assert!(matches!(f.status, ForecastStatus::NotProjectable));
    assert!(f.rate_points_per_hour.is_none());
    assert!(f.projected_percent.is_none());
    assert!(f.exhaustion_at.is_none());
}

#[test]
fn latest_inconsistent_history_is_not_projectable() {
    for latest_used in [20.0, 90.0] {
        let mut snapshot = fx5();
        snapshot.readings[0].used_percent = Some(latest_used);
        let result = forecast(&snapshot, &quota(), at(10, 0, 0));
        assert!(matches!(result.status, ForecastStatus::NotProjectable));
        assert!(result.rate_points_per_hour.is_none());
        assert!(result.projected_percent.is_none());
        assert!(result.exhaustion_at.is_none());
    }
}

#[test]
fn latest_absent_from_history_is_projectable() {
    let mut snapshot = fx5();
    snapshot.history.truncate(1);
    let result = forecast(&snapshot, &quota(), at(10, 0, 0));
    assert!(matches!(result.status, ForecastStatus::Projectable));
    assert_eq!(result.rate_points_per_hour, Some(10.0));
    assert_eq!(result.projected_percent, Some(120.0));
    assert_eq!(result.exhaustion_at, Some(at(12, 0, 0)));

    let mut with_middle = series(
        &[
            ("sample0", at(9, 0, 0), 70.0),
            ("sample1", at(9, 30, 0), 75.0),
            ("sample2", at(10, 0, 0), 80.0),
        ],
        30,
    );
    with_middle.history.truncate(2);
    let result = forecast(&with_middle, &quota(), at(10, 0, 0));
    assert!(matches!(result.status, ForecastStatus::Projectable));
    assert_eq!(result.rate_points_per_hour, Some(10.0));
    assert_eq!(result.projected_percent, Some(120.0));
    assert_eq!(result.exhaustion_at, Some(at(12, 0, 0)));
}

#[test]
fn increasing_cross_episode_is_insufficient() {
    let mut snapshot = series(
        &[
            ("sample0", at(9, 0, 0), 75.0),
            ("sample1", at(10, 0, 0), 80.0),
        ],
        30,
    );
    assert!(validate_series(&snapshot, &quota(), at(10, 0, 0)).is_none());
    snapshot.readings[0].quota_episode_id = "e2".to_string();
    snapshot.history[1].quota_episode_id = "e2".to_string();
    assert!(matches!(
        validate_series(&snapshot, &quota(), at(10, 0, 0)),
        Some(NotProjectableReason::InsufficientHistory)
    ));
}
