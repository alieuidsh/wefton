use wefton_contracts::usage_outcome_records::UsageForecast;
use wefton_contracts::usage_records::{QuotaIdentity, ResetSemantics, UsageReadSnapshot};

use crate::forecast::ForecastStrategy;

struct FixedResetStrategy;

impl ForecastStrategy for FixedResetStrategy {
    fn semantics(&self) -> ResetSemantics {
        ResetSemantics::FixedReset
    }

    fn project(
        &self,
        snapshot: &UsageReadSnapshot,
        quota: &QuotaIdentity,
        snapshot_at: std::time::SystemTime,
    ) -> UsageForecast {
        crate::forecast::project_fixed(snapshot, quota, snapshot_at)
    }
}

pub fn fixed_reset_strategy() -> Box<dyn crate::forecast::ForecastStrategy> {
    Box::new(FixedResetStrategy)
}

pub fn registered_strategy(
    semantics: wefton_contracts::usage_records::ResetSemantics,
) -> Option<Box<dyn crate::forecast::ForecastStrategy>> {
    match semantics {
        ResetSemantics::FixedReset => Some(fixed_reset_strategy()),
        ResetSemantics::Rolling | ResetSemantics::Unknown => None,
    }
}

#[cfg(test)]
mod edge_tests {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use crate::forecast::{forecast, validate_series};
    use crate::forecast_strategy::registered_strategy;
    use wefton_contracts::usage_outcome_records::{ForecastStatus, NotProjectableReason};
    use wefton_contracts::usage_records::{
        MeasurementBasis, QuotaIdentity, QuotaReading, ReadAttempt, ReadAttemptStatus,
        ReadingCompleteness, ReadingValidity, ResetSemantics, UsageBinding, UsageBindingHealth,
        UsageReadSnapshot, UsageSourceEvidence,
    };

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

    fn tag(reason: &Option<NotProjectableReason>) -> &'static str {
        match reason {
            None => "none",
            Some(NotProjectableReason::InvalidScope) => "invalid_scope",
            Some(NotProjectableReason::FailedLatestRead) => "failed_latest_read",
            Some(NotProjectableReason::StaleLatestRead) => "stale_latest_read",
            Some(NotProjectableReason::InsufficientHistory) => "insufficient_history",
            Some(NotProjectableReason::TruncatedHistory) => "history_incomplete",
            Some(NotProjectableReason::MissingReset) => "missing_reset",
            Some(NotProjectableReason::FutureInvalidReset) => "reset_not_future",
            Some(NotProjectableReason::UnsupportedRollingSemantics) => {
                "unsupported_rolling_semantics"
            }
            Some(NotProjectableReason::ZeroRate) => "zero_rate",
        }
    }

    fn verdict_for(s: &UsageReadSnapshot, q: &QuotaIdentity, now: SystemTime) -> &'static str {
        let expected = tag(&validate_series(s, q, now));
        let strategy =
            registered_strategy(ResetSemantics::FixedReset).expect("fixed reset is registered");
        for out in [forecast(s, q, now), strategy.project(s, q, now)] {
            if expected == "none" {
                assert!(matches!(out.status, ForecastStatus::Projectable));
                assert!(out.rate_points_per_hour.is_some());
                assert!(matches!(
                    out.reason,
                    None | Some(NotProjectableReason::ZeroRate)
                ));
            } else {
                assert!(matches!(out.status, ForecastStatus::NotProjectable));
                assert_eq!(tag(&out.reason), expected);
                assert!(out.rate_points_per_hour.is_none());
                assert!(out.projected_percent.is_none());
                assert!(out.exhaustion_at.is_none());
            }
        }
        expected
    }

    fn verdict(s: &UsageReadSnapshot, now: SystemTime) -> &'static str {
        verdict_for(s, &quota(), now)
    }

    #[test]
    fn edge_young_cache_control() {
        assert_eq!(verdict(&fx5(), at(10, 1, 0)), "none");
    }

    #[test]
    fn edge_all_entries_valid() {
        assert_eq!(verdict(&fx5(), at(10, 0, 0)), "none");
    }

    #[test]
    fn edge_all_entries_empty_history() {
        let mut s = fx5();
        s.history.clear();
        assert_eq!(verdict(&s, at(10, 0, 0)), "insufficient_history");
    }

    #[test]
    fn edge_all_entries_check_zero() {
        let s = series(
            &[
                ("sample0", at(9, 0, 0), 70.0),
                ("sample1", at(10, 0, 0), 80.0),
            ],
            0,
        );
        assert_eq!(verdict(&s, at(10, 0, 0)), "none");
    }

    #[test]
    fn edge_all_entries_missing_reset() {
        let mut s = fx5();
        s.readings[0].reset_at_utc = None;
        assert_eq!(verdict(&s, at(10, 0, 0)), "missing_reset");
    }

    #[test]
    fn edge_all_entries_other_account() {
        let mut s = fx5();
        s.history[0].quota.opaque_source_id = "s2".to_string();
        assert_eq!(verdict(&s, at(10, 0, 0)), "insufficient_history");
    }

    #[test]
    fn edge_episode_control() {
        let s = series(
            &[
                ("sample0", at(9, 0, 0), 75.0),
                ("sample1", at(10, 0, 0), 80.0),
            ],
            30,
        );
        assert_eq!(verdict(&s, at(10, 0, 0)), "none");
    }

    #[test]
    fn edge_all_entries_episode_break() {
        for used in [20.0, 80.0] {
            let mut s = series(
                &[
                    ("sample0", at(9, 0, 0), 75.0),
                    ("sample1", at(10, 0, 0), used),
                ],
                30,
            );
            s.readings[0].quota_episode_id = "e2".to_string();
            s.history[1].quota_episode_id = "e2".to_string();
            assert_eq!(verdict(&s, at(10, 0, 0)), "insufficient_history");
        }
    }

    #[test]
    fn edge_all_entries_non_ascii_ids() {
        let mut s = fx5();
        s.history[0].record_id = "sample-\u{e9}".to_string();
        s.history[0].quota_episode_id = "e-\u{e9}".to_string();
        s.history[1].quota_episode_id = "e-\u{e9}".to_string();
        s.readings[0].quota_episode_id = "e-\u{e9}".to_string();
        assert_eq!(verdict(&s, at(10, 0, 0)), "none");
        let f = forecast(&s, &quota(), at(10, 0, 0));
        assert_eq!(f.selected_sample_ids[0], "sample-\u{e9}");
        assert_eq!(f.quota_episode_id, "e-\u{e9}");
    }

    #[test]
    fn edge_all_entries_empty_and_blank_episode_ids() {
        for episode in ["", "   "] {
            let mut s = fx5();
            s.history[0].quota_episode_id = episode.to_string();
            s.history[1].quota_episode_id = episode.to_string();
            s.readings[0].quota_episode_id = episode.to_string();
            assert_eq!(verdict(&s, at(10, 0, 0)), "none");
            assert_eq!(
                forecast(&s, &quota(), at(10, 0, 0)).quota_episode_id,
                episode
            );
        }
    }

    #[test]
    fn edge_all_entries_duplicate_sample() {
        let mut s = fx5();
        s.history
            .push(reading(&quota(), "sample0", 0, at(9, 0, 0), 70.0));
        assert_eq!(verdict(&s, at(10, 0, 0)), "none");
        let f = forecast(&s, &quota(), at(10, 0, 0));
        assert_eq!(
            f.selected_sample_ids,
            vec!["sample0".to_string(), "sample1".to_string()]
        );
    }

    #[test]
    fn edge_all_entries_failed_attempt() {
        let mut s = fx5();
        s.health.latest_attempt.status = ReadAttemptStatus::Failed;
        assert_eq!(verdict(&s, at(10, 0, 0)), "failed_latest_read");
    }

    #[test]
    fn edge_all_entries_rolling() {
        let mut s = fx5();
        s.readings[0].reset_semantics = ResetSemantics::Rolling;
        assert_eq!(verdict(&s, at(10, 0, 0)), "unsupported_rolling_semantics");
    }

    #[test]
    fn edge_all_entries_sep_59s() {
        let s = series(
            &[
                ("sample0", at(9, 59, 1), 70.0),
                ("sample1", at(10, 0, 0), 80.0),
            ],
            30,
        );
        assert_eq!(verdict(&s, at(10, 0, 0)), "insufficient_history");
    }

    #[test]
    fn edge_all_entries_sep_60s() {
        let s = series(
            &[
                ("sample0", at(9, 59, 0), 70.0),
                ("sample1", at(10, 0, 0), 80.0),
            ],
            30,
        );
        assert_eq!(verdict(&s, at(10, 0, 0)), "none");
    }

    #[test]
    fn edge_all_entries_sep_61s() {
        let s = series(
            &[
                ("sample0", at(9, 58, 59), 70.0),
                ("sample1", at(10, 0, 0), 80.0),
            ],
            30,
        );
        assert_eq!(verdict(&s, at(10, 0, 0)), "none");
    }

    #[test]
    fn edge_lookback_3599s() {
        let s = series(
            &[
                ("sample0", at(9, 0, 1), 70.0),
                ("sample1", at(10, 0, 0), 80.0),
            ],
            30,
        );
        assert_eq!(verdict(&s, at(10, 0, 0)), "none");
    }

    #[test]
    fn edge_all_entries_age_3601s() {
        assert_eq!(verdict(&fx5(), at(11, 0, 1)), "stale_latest_read");
    }

    #[test]
    fn edge_all_entries_snapshot_at_epoch() {
        assert_eq!(verdict(&fx5(), UNIX_EPOCH), "invalid_scope");
    }

    #[test]
    fn edge_all_entries_snapshot_at_before_epoch() {
        assert_eq!(
            verdict(&fx5(), UNIX_EPOCH - Duration::from_secs(3600)),
            "invalid_scope"
        );
    }

    #[test]
    fn f1_proof_future_measurement_not_stale_latest_read() {
        assert!(!matches!(
            validate_series(&fx5(), &quota(), at(9, 59, 59)),
            Some(NotProjectableReason::StaleLatestRead)
        ));
    }

    #[test]
    fn edge_all_entries_reset_1s_before_now() {
        let mut s = fx5();
        s.readings[0].reset_at_utc = Some(at(9, 59, 59));
        assert_eq!(verdict(&s, at(10, 0, 0)), "reset_not_future");
    }

    #[test]
    fn edge_all_entries_reset_equals_now() {
        let mut s = fx5();
        s.readings[0].reset_at_utc = Some(at(10, 0, 0));
        assert_eq!(verdict(&s, at(10, 0, 0)), "reset_not_future");
    }

    #[test]
    fn edge_all_entries_reset_1s_after_now() {
        let mut s = fx5();
        s.readings[0].reset_at_utc = Some(at(10, 0, 1));
        assert_eq!(verdict(&s, at(10, 0, 0)), "none");
    }

    #[test]
    fn edge_all_entries_age_3599s() {
        assert_eq!(verdict(&fx5(), at(10, 59, 59)), "none");
    }

    #[test]
    fn edge_all_entries_age_3600s() {
        assert_eq!(verdict(&fx5(), at(11, 0, 0)), "stale_latest_read");
    }

    #[test]
    fn edge_all_entries_quota_empty_text() {
        let mut q = quota();
        q.project_id = String::new();
        assert_eq!(
            verdict_for(&fx5(), &q, at(10, 0, 0)),
            "insufficient_history"
        );
    }

    #[test]
    fn edge_all_entries_quota_blank_text() {
        let mut q = quota();
        q.pool = "   ".to_string();
        assert_eq!(
            verdict_for(&fx5(), &q, at(10, 0, 0)),
            "insufficient_history"
        );
    }

    #[test]
    fn edge_all_entries_quota_unknown_pool() {
        let mut q = quota();
        q.pool = "pool-z".to_string();
        assert_eq!(
            verdict_for(&fx5(), &q, at(10, 0, 0)),
            "insufficient_history"
        );
    }

    #[test]
    fn edge_all_entries_quota_non_ascii() {
        let q = quota_of("rt-\u{e9}", "s-\u{e9}", Some("m-\u{e9}"));
        let s = series_for(
            &q,
            &[
                ("sample0", at(9, 0, 0), 70.0),
                ("sample1", at(10, 0, 0), 80.0),
            ],
            30,
        );
        assert_eq!(verdict_for(&s, &q, at(10, 0, 0)), "none");
    }

    #[test]
    fn edge_all_entries_quota_model_scope() {
        let q = quota_of("rt-a", "s1", Some("m"));
        let s = series_for(
            &q,
            &[
                ("sample0", at(9, 0, 0), 70.0),
                ("sample1", at(10, 0, 0), 80.0),
            ],
            30,
        );
        assert_eq!(verdict_for(&s, &q, at(10, 0, 0)), "none");
        assert_eq!(
            verdict_for(&fx5(), &q, at(10, 0, 0)),
            "insufficient_history"
        );
    }

    #[test]
    fn edge_all_entries_partial_scope() {
        let mut s = fx5();
        s.readings[0].completeness = ReadingCompleteness::Partial;
        assert_eq!(verdict(&s, at(10, 0, 0)), "invalid_scope");
    }

    #[test]
    fn edge_all_entries_history_incomplete() {
        let mut s = fx5();
        s.readings[0].history_incomplete = true;
        assert_eq!(verdict(&s, at(10, 0, 0)), "history_incomplete");
    }
}
