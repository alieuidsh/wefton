use std::time::{Duration, SystemTime};

use wefton_contracts::usage_outcome_records::{
    ForecastStatus, NotProjectableReason, UsageForecast,
};
use wefton_contracts::usage_records::{
    MeasurementBasis, QuotaIdentity, QuotaReading, ReadAttemptStatus, ReadingCompleteness,
    ReadingValidity, ResetSemantics, UsageReadSnapshot,
};

const FLOOR_MINUTES: u64 = 60;
const COLLECTION_PERIODS: u64 = 2;
const MIN_SEPARATION_SECONDS: u64 = 60;
const SECONDS_PER_HOUR: f64 = 3600.0;
const FULL_PERCENT: f64 = 100.0;

pub fn freshness_bound_minutes(check_minutes: u64) -> u64 {
    FLOOR_MINUTES.max(check_minutes.saturating_mul(COLLECTION_PERIODS))
}

pub fn lookback_minutes(check_minutes: u64) -> u64 {
    FLOOR_MINUTES.max(check_minutes.saturating_mul(COLLECTION_PERIODS))
}

pub fn min_sample_separation_seconds() -> u64 {
    MIN_SEPARATION_SECONDS
}

fn signed_hours(from: SystemTime, to: SystemTime) -> f64 {
    match to.duration_since(from) {
        Ok(forward) => forward.as_secs_f64() / SECONDS_PER_HOUR,
        Err(backward) => -(backward.duration().as_secs_f64() / SECONDS_PER_HOUR),
    }
}

pub fn rate_points_per_hour(
    u0: f64,
    t0: std::time::SystemTime,
    u1: f64,
    t1: std::time::SystemTime,
) -> f64 {
    (u1 - u0) / signed_hours(t0, t1)
}

pub fn projected_percent(
    u1: f64,
    t1: std::time::SystemTime,
    rate: f64,
    reset: std::time::SystemTime,
) -> f64 {
    u1 + rate * signed_hours(t1, reset)
}

pub fn exhaustion_at(
    u1: f64,
    t1: std::time::SystemTime,
    rate: f64,
) -> Option<std::time::SystemTime> {
    if rate.is_nan() || rate <= 0.0 {
        return None;
    }
    let hours = (FULL_PERCENT - u1) / rate;
    let ahead = Duration::try_from_secs_f64(hours * SECONDS_PER_HOUR).ok()?;
    t1.checked_add(ahead)
}

struct Pair<'a> {
    latest: &'a QuotaReading,
    oldest: &'a QuotaReading,
    reset: SystemTime,
    u1: f64,
    u0: f64,
}

fn same_quota(a: &QuotaIdentity, b: &QuotaIdentity) -> bool {
    a.project_id == b.project_id
        && a.runtime_or_route_id == b.runtime_or_route_id
        && a.opaque_source_id == b.opaque_source_id
        && a.pool == b.pool
        && a.window == b.window
        && a.model_scope == b.model_scope
}

fn copy_quota(quota: &QuotaIdentity) -> QuotaIdentity {
    QuotaIdentity {
        project_id: quota.project_id.clone(),
        runtime_or_route_id: quota.runtime_or_route_id.clone(),
        opaque_source_id: quota.opaque_source_id.clone(),
        pool: quota.pool.clone(),
        window: quota.window.clone(),
        model_scope: quota.model_scope.clone(),
    }
}

fn copy_semantics(semantics: &ResetSemantics) -> ResetSemantics {
    match semantics {
        ResetSemantics::FixedReset => ResetSemantics::FixedReset,
        ResetSemantics::Rolling => ResetSemantics::Rolling,
        ResetSemantics::Unknown => ResetSemantics::Unknown,
    }
}

fn latest_reading<'a>(
    snapshot: &'a UsageReadSnapshot,
    quota: &QuotaIdentity,
) -> Option<&'a QuotaReading> {
    let mut newest: Option<&QuotaReading> = None;
    let candidates = snapshot
        .readings
        .iter()
        .chain(snapshot.last_good_readings.iter())
        .chain(snapshot.history.iter())
        .filter(|reading| same_quota(&reading.quota, quota));
    for reading in candidates {
        let newer = newest.is_none_or(|best| {
            (reading.observed_at_utc, reading.sequence) > (best.observed_at_utc, best.sequence)
        });
        if newer {
            newest = Some(reading);
        }
    }
    newest
}

fn latest_attempt_status(snapshot: &UsageReadSnapshot) -> &ReadAttemptStatus {
    let mut newest = &snapshot.health.latest_attempt;
    for attempt in &snapshot.attempts {
        if attempt.observed_at_utc > newest.observed_at_utc {
            newest = attempt;
        }
    }
    &newest.status
}

fn pacing_percent(reading: &QuotaReading) -> Option<f64> {
    reading
        .used_percent
        .filter(|used| used.is_finite() && *used >= 0.0 && *used <= FULL_PERCENT)
}

fn valid_historical_sample(sample: &QuotaReading) -> bool {
    matches!(sample.validity, ReadingValidity::Valid)
        && matches!(sample.basis, Some(MeasurementBasis::Measured))
        && matches!(sample.completeness, ReadingCompleteness::Complete)
        && pacing_percent(sample).is_some()
}

fn evaluate<'a>(
    snapshot: &'a UsageReadSnapshot,
    quota: &QuotaIdentity,
    snapshot_at: SystemTime,
) -> Result<Pair<'a>, NotProjectableReason> {
    match latest_attempt_status(snapshot) {
        ReadAttemptStatus::Success => {}
        ReadAttemptStatus::Failed => return Err(NotProjectableReason::FailedLatestRead),
        ReadAttemptStatus::Partial => return Err(NotProjectableReason::InvalidScope),
    }
    let latest =
        latest_reading(snapshot, quota).ok_or(NotProjectableReason::InsufficientHistory)?;
    match copy_semantics(&latest.reset_semantics) {
        ResetSemantics::Rolling => return Err(NotProjectableReason::UnsupportedRollingSemantics),
        ResetSemantics::Unknown => return Err(NotProjectableReason::InvalidScope),
        ResetSemantics::FixedReset => {}
    }
    let measured = matches!(latest.basis, Some(MeasurementBasis::Measured));
    if !measured || !matches!(latest.completeness, ReadingCompleteness::Complete) {
        return Err(NotProjectableReason::InvalidScope);
    }
    match latest.validity {
        ReadingValidity::Valid => {}
        ReadingValidity::Stale => return Err(NotProjectableReason::StaleLatestRead),
        ReadingValidity::Invalid | ReadingValidity::Unknown => {
            return Err(NotProjectableReason::InvalidScope);
        }
    }
    let t1 = latest.observed_at_utc;
    let age = snapshot_at
        .duration_since(t1)
        .map_err(|_| NotProjectableReason::InvalidScope)?;
    let freshness = Duration::from_secs(
        freshness_bound_minutes(snapshot.effective_check_minutes).saturating_mul(60),
    );
    if age >= freshness {
        return Err(NotProjectableReason::StaleLatestRead);
    }
    let u1 = pacing_percent(latest).ok_or(NotProjectableReason::InvalidScope)?;
    let reset = latest
        .reset_at_utc
        .ok_or(NotProjectableReason::MissingReset)?;
    if reset <= snapshot_at {
        return Err(NotProjectableReason::FutureInvalidReset);
    }
    if latest.history_incomplete {
        return Err(NotProjectableReason::TruncatedHistory);
    }
    let lookback =
        Duration::from_secs(lookback_minutes(snapshot.effective_check_minutes).saturating_mul(60));
    let separation = Duration::from_secs(min_sample_separation_seconds());
    let mut chain: Vec<&QuotaReading> = snapshot
        .history
        .iter()
        .filter(|sample| {
            same_quota(&sample.quota, quota)
                && sample.quota_episode_id == latest.quota_episode_id
                && t1
                    .duration_since(sample.observed_at_utc)
                    .is_ok_and(|elapsed| elapsed <= lookback)
                && valid_historical_sample(sample)
        })
        .collect();
    if chain
        .iter()
        .any(|sample| sample.observed_at_utc == t1 && sample.used_percent != Some(u1))
    {
        return Err(NotProjectableReason::InsufficientHistory);
    }
    chain.retain(|sample| sample.observed_at_utc < t1);
    chain.sort_by_key(|sample| (sample.observed_at_utc, sample.sequence));
    chain.push(latest);
    let end = chain.len() - 1;
    let mut start = end;
    while start > 0 {
        let prev = chain[start - 1];
        let curr = chain[start];
        let u_prev = prev.used_percent.unwrap_or(0.0);
        let u_curr = curr.used_percent.unwrap_or(0.0);
        if u_prev <= u_curr {
            start -= 1;
        } else {
            break;
        }
    }
    if end == start {
        return Err(NotProjectableReason::InsufficientHistory);
    }
    let oldest = chain[start];
    if !t1
        .duration_since(oldest.observed_at_utc)
        .is_ok_and(|gap| gap >= separation)
    {
        return Err(NotProjectableReason::InsufficientHistory);
    }
    let u0 = oldest.used_percent.unwrap_or(u1);
    Ok(Pair {
        latest,
        oldest,
        reset,
        u1,
        u0,
    })
}

pub fn validate_series(
    snapshot: &wefton_contracts::usage_records::UsageReadSnapshot,
    quota: &wefton_contracts::usage_records::QuotaIdentity,
    snapshot_at: std::time::SystemTime,
) -> Option<wefton_contracts::usage_outcome_records::NotProjectableReason> {
    evaluate(snapshot, quota, snapshot_at).err()
}

pub trait ForecastStrategy {
    fn semantics(&self) -> wefton_contracts::usage_records::ResetSemantics;
    fn project(
        &self,
        _snapshot: &wefton_contracts::usage_records::UsageReadSnapshot,
        _quota: &wefton_contracts::usage_records::QuotaIdentity,
        _snapshot_at: std::time::SystemTime,
    ) -> wefton_contracts::usage_outcome_records::UsageForecast;
}

fn not_projectable(
    snapshot: &UsageReadSnapshot,
    quota: &QuotaIdentity,
    snapshot_at: SystemTime,
    reason: NotProjectableReason,
) -> UsageForecast {
    let latest = latest_reading(snapshot, quota);
    UsageForecast {
        quota: copy_quota(quota),
        quota_episode_id: latest
            .map(|reading| reading.quota_episode_id.clone())
            .unwrap_or_default(),
        snapshot_at,
        measurement_at: latest.map(|reading| reading.observed_at_utc),
        selected_sample_ids: Vec::new(),
        rate_points_per_hour: None,
        projected_percent: None,
        exhaustion_at: None,
        status: ForecastStatus::NotProjectable,
        reason: Some(reason),
    }
}

pub(crate) fn project_fixed(
    snapshot: &UsageReadSnapshot,
    quota: &QuotaIdentity,
    snapshot_at: SystemTime,
) -> UsageForecast {
    let pair = match evaluate(snapshot, quota, snapshot_at) {
        Ok(pair) => pair,
        Err(reason) => return not_projectable(snapshot, quota, snapshot_at, reason),
    };
    let t1 = pair.latest.observed_at_utc;
    let rate = rate_points_per_hour(pair.u0, pair.oldest.observed_at_utc, pair.u1, t1);
    UsageForecast {
        quota: copy_quota(quota),
        quota_episode_id: pair.latest.quota_episode_id.clone(),
        snapshot_at,
        measurement_at: Some(t1),
        selected_sample_ids: vec![pair.oldest.record_id.clone(), pair.latest.record_id.clone()],
        rate_points_per_hour: Some(rate),
        projected_percent: Some(projected_percent(pair.u1, t1, rate, pair.reset)),
        exhaustion_at: exhaustion_at(pair.u1, t1, rate),
        status: ForecastStatus::Projectable,
        reason: if rate == 0.0 {
            Some(NotProjectableReason::ZeroRate)
        } else {
            None
        },
    }
}

pub fn forecast(
    snapshot: &wefton_contracts::usage_records::UsageReadSnapshot,
    quota: &wefton_contracts::usage_records::QuotaIdentity,
    snapshot_at: std::time::SystemTime,
) -> wefton_contracts::usage_outcome_records::UsageForecast {
    let semantics = latest_reading(snapshot, quota)
        .map(|reading| copy_semantics(&reading.reset_semantics))
        .unwrap_or(ResetSemantics::FixedReset);
    match crate::forecast_strategy::registered_strategy(copy_semantics(&semantics)) {
        Some(strategy) => strategy.project(snapshot, quota, snapshot_at),
        None => {
            let reason = if matches!(semantics, ResetSemantics::Rolling) {
                NotProjectableReason::UnsupportedRollingSemantics
            } else {
                validate_series(snapshot, quota, snapshot_at)
                    .unwrap_or(NotProjectableReason::InvalidScope)
            };
            not_projectable(snapshot, quota, snapshot_at, reason)
        }
    }
}

#[cfg(test)]
mod edge_tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    const DAY0: u64 = 1_794_182_400;

    fn at(h: u64, m: u64, s: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(DAY0 + h * 3600 + m * 60 + s)
    }

    #[test]
    fn edge_rate_zero_negative_and_epoch_inputs() {
        assert_eq!(
            rate_points_per_hour(0.0, at(9, 0, 0), 10.0, at(10, 0, 0)),
            10.0
        );
        assert_eq!(
            rate_points_per_hour(-15.0, at(9, 0, 0), -5.0, at(10, 0, 0)),
            10.0
        );
        assert_eq!(
            rate_points_per_hour(-5.0, at(9, 0, 0), 5.0, at(10, 0, 0)),
            10.0
        );
        assert_eq!(
            rate_points_per_hour(10.0, at(9, 0, 0), 0.0, at(10, 0, 0)),
            -10.0
        );
        assert_eq!(
            rate_points_per_hour(
                0.0,
                UNIX_EPOCH,
                10.0,
                UNIX_EPOCH + Duration::from_secs(3600)
            ),
            10.0
        );
        assert_eq!(
            rate_points_per_hour(
                0.0,
                UNIX_EPOCH - Duration::from_secs(3600),
                10.0,
                UNIX_EPOCH
            ),
            10.0
        );
        let before = UNIX_EPOCH - Duration::from_secs(3600);
        assert_eq!(
            rate_points_per_hour(0.0, before - Duration::from_secs(3600), 10.0, before),
            10.0
        );
    }

    #[test]
    fn edge_rate_equal_instants_is_not_finite() {
        assert!(!rate_points_per_hour(10.0, at(10, 0, 0), 20.0, at(10, 0, 0)).is_finite());
        assert!(!rate_points_per_hour(10.0, at(10, 0, 0), 10.0, at(10, 0, 0)).is_finite());
    }

    #[test]
    fn edge_projected_zero_negative_and_epoch_inputs() {
        assert_eq!(projected_percent(0.0, at(10, 0, 0), 0.0, at(14, 0, 0)), 0.0);
        assert_eq!(
            projected_percent(80.0, at(10, 0, 0), -10.0, at(12, 0, 0)),
            60.0
        );
        assert_eq!(
            projected_percent(-10.0, at(10, 0, 0), 10.0, at(12, 0, 0)),
            10.0
        );
        assert_eq!(
            projected_percent(
                0.0,
                UNIX_EPOCH,
                10.0,
                UNIX_EPOCH + Duration::from_secs(3600)
            ),
            10.0
        );
        assert_eq!(
            projected_percent(
                0.0,
                UNIX_EPOCH - Duration::from_secs(3600),
                10.0,
                UNIX_EPOCH
            ),
            10.0
        );
        assert_eq!(
            projected_percent(80.0, at(10, 0, 0), 10.0, at(10, 0, 0)),
            80.0
        );
        let before = UNIX_EPOCH - Duration::from_secs(3600);
        assert_eq!(
            projected_percent(80.0, before - Duration::from_secs(3600), 10.0, before),
            90.0
        );
    }

    #[test]
    fn edge_exhaustion_zero_negative_and_bound_inputs() {
        assert_eq!(exhaustion_at(0.0, at(10, 0, 0), 10.0), Some(at(20, 0, 0)));
        assert_eq!(exhaustion_at(-10.0, at(10, 0, 0), 10.0), Some(at(21, 0, 0)));
        assert_eq!(exhaustion_at(100.0, at(10, 0, 0), 10.0), Some(at(10, 0, 0)));
        assert_eq!(exhaustion_at(110.0, at(10, 0, 0), 10.0), None);
        assert_eq!(
            exhaustion_at(99.0, at(10, 0, 0), 10.0),
            Some(at(10, 0, 0) + Duration::from_secs(360))
        );
        assert_eq!(exhaustion_at(80.0, at(10, 0, 0), -0.5), None);
        assert_eq!(exhaustion_at(80.0, at(10, 0, 0), 0.0), None);
        assert_eq!(
            exhaustion_at(80.0, at(10, 0, 0), 0.5),
            Some(at(10, 0, 0) + Duration::from_secs(40 * 3600))
        );
        assert_eq!(
            exhaustion_at(80.0, UNIX_EPOCH, 10.0),
            Some(UNIX_EPOCH + Duration::from_secs(7200))
        );
        assert_eq!(
            exhaustion_at(80.0, UNIX_EPOCH - Duration::from_secs(7200), 10.0),
            Some(UNIX_EPOCH)
        );
        assert_eq!(exhaustion_at(80.0, at(10, 0, 0), f64::NAN), None);
    }

    #[test]
    fn edge_check_minutes_saturate_at_u64_max() {
        assert_eq!(freshness_bound_minutes(u64::MAX), u64::MAX);
        assert_eq!(lookback_minutes(u64::MAX), u64::MAX);
    }

    #[test]
    fn edge_rate_valid_inputs() {
        assert_eq!(
            rate_points_per_hour(70.0, at(8, 0, 0), 80.0, at(10, 0, 0)),
            5.0
        );
    }

    #[test]
    fn edge_rate_duplicate_inputs() {
        assert_eq!(
            rate_points_per_hour(20.0, at(9, 0, 0), 20.0, at(11, 0, 0)),
            0.0
        );
    }

    #[test]
    fn edge_projected_valid_rate() {
        assert_eq!(
            projected_percent(80.0, at(10, 0, 0), 5.0, at(12, 0, 0)),
            90.0
        );
    }

    #[test]
    fn edge_exhaustion_valid_rate() {
        assert_eq!(exhaustion_at(80.0, at(10, 0, 0), 5.0), Some(at(14, 0, 0)));
    }
}
