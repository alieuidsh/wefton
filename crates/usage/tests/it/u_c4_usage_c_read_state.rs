use crate::read_state_fakes;

use read_state_fakes::{
    FakePorts, HistoryFill, at, binding, failed_health, fill_history_to_overflow, prev_reading,
    quota, record_contains, seed_text, success_health, validity_case,
};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::usage_outcome_records::{ForecastStatus, NotProjectableReason};
use wefton_contracts::usage_records::{
    MeasurementBasis, QuotaIdentity, QuotaReading, ReadAttempt, ReadAttemptStatus,
    ReadingCompleteness, ReadingValidity, ResetSemantics, UsageBindingHealth, UsageReadSnapshot,
};
use wefton_feature_ports::usage_notice::ForecastSource;
use wefton_feature_ports::usage_reading::UsageRead;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::StorePort;
use wefton_usage::read_state::{
    ReadState, history_retention_minutes, history_sample_cap, prune_history, read_state,
    reading_validity, record_read, starts_new_episode,
};
use wefton_usage_rules::read_parse::{
    NormalizedRead, NormalizedWindow, ReadFailureReason, ReadStage,
};

fn window(
    identity: QuotaIdentity,
    used: f64,
    remaining: f64,
    reset: SystemTime,
) -> NormalizedWindow {
    NormalizedWindow {
        quota: identity,
        used_percent: Some(used),
        remaining_percent: Some(remaining),
        reset_at_utc: Some(reset),
        reset_semantics: ResetSemantics::Unknown,
        basis: MeasurementBasis::Measured,
    }
}

fn read_ok(
    windows: Vec<NormalizedWindow>,
    completeness: ReadingCompleteness,
    missing: Vec<String>,
) -> NormalizedRead {
    NormalizedRead {
        windows,
        completeness,
        missing,
        reason: None,
        stage: None,
    }
}

fn read_fail(reason: ReadFailureReason, stage: Option<ReadStage>) -> NormalizedRead {
    NormalizedRead {
        windows: Vec::new(),
        completeness: ReadingCompleteness::Unknown,
        missing: Vec::new(),
        reason: Some(reason),
        stage,
    }
}

fn rpc_good_read() -> NormalizedRead {
    read_ok(
        vec![
            window(
                quota(
                    "proj-s16a-fixture",
                    "openai.codex",
                    "bind-codex-a",
                    "codex",
                    "five_hour",
                ),
                10.0,
                90.0,
                at("2026-10-26T07:33:20.000Z"),
            ),
            window(
                quota(
                    "proj-s16a-fixture",
                    "openai.codex",
                    "bind-codex-a",
                    "codex",
                    "weekly",
                ),
                40.0,
                60.0,
                at("2026-11-01T02:26:40.000Z"),
            ),
        ],
        ReadingCompleteness::Complete,
        Vec::new(),
    )
}

fn rpc_good_read_for(project: &str, source: &str) -> NormalizedRead {
    read_ok(
        vec![
            window(
                quota(project, "openai.codex", source, "codex", "five_hour"),
                10.0,
                90.0,
                at("2026-10-26T07:33:20.000Z"),
            ),
            window(
                quota(project, "openai.codex", source, "codex", "weekly"),
                40.0,
                60.0,
                at("2026-11-01T02:26:40.000Z"),
            ),
        ],
        ReadingCompleteness::Complete,
        Vec::new(),
    )
}

fn pct_good_read() -> NormalizedRead {
    read_ok(
        vec![
            window(
                quota(
                    "proj-s16a-fixture",
                    "meta.muse",
                    "bind-muse-a",
                    "default",
                    "short",
                ),
                12.5,
                87.5,
                at("2026-10-26T07:33:20.000Z"),
            ),
            window(
                quota(
                    "proj-s16a-fixture",
                    "meta.muse",
                    "bind-muse-a",
                    "default",
                    "weekly",
                ),
                80.0,
                20.0,
                at("2026-10-31T00:00:00Z"),
            ),
        ],
        ReadingCompleteness::Complete,
        Vec::new(),
    )
}

#[test]
fn s161_history_sample_cap_is_1024() {
    assert_eq!(history_sample_cap(), 1024);
}

#[test]
fn a4_history_retention_c30_is_1440() {
    assert_eq!(history_retention_minutes(30), 1440);
}

#[test]
fn a4_history_retention_c120_is_1440() {
    assert_eq!(history_retention_minutes(120), 1440);
}

#[test]
fn a4_history_retention_c1440_is_4320() {
    assert_eq!(history_retention_minutes(1440), 4320);
}

#[test]
fn a4_history_retention_c0_is_1440() {
    assert_eq!(history_retention_minutes(0), 1440);
}

#[test]
fn a4_validity_c30_age_equal_f_is_stale() {
    let (young, old) = validity_case(30, 3599, 3600);
    assert_eq!(young, ReadingValidity::Valid);
    assert_eq!(old, ReadingValidity::Stale);
}

#[test]
fn a4_validity_c120_age_equal_f_is_stale() {
    let (young, old) = validity_case(120, 3600, 7200);
    assert_eq!(young, ReadingValidity::Valid);
    assert_eq!(old, ReadingValidity::Stale);
}

#[test]
fn a4_validity_c1440_age_equal_f_is_stale() {
    let (young, old) = validity_case(1440, 3600, 7200);
    assert_eq!(young, ReadingValidity::Valid);
    assert_eq!(old, ReadingValidity::Stale);
}

#[test]
fn a4_validity_c0_age_equal_f_is_stale() {
    let (young, old) = validity_case(0, 3599, 3600);
    assert_eq!(young, ReadingValidity::Valid);
    assert_eq!(old, ReadingValidity::Stale);
}

#[test]
fn fx_rpc_stale_rows_are_stale() {
    let measured = at("2026-10-26T05:59:00Z");
    let reading = prev_reading(
        quota(
            "proj-s16a-fixture",
            "openai.codex",
            "bind-codex-a",
            "codex",
            "five_hour",
        ),
        10.0,
        measured,
        at("2026-10-26T07:33:20.000Z"),
        "episode-a",
    );
    let health = success_health(
        "proj-s16a-fixture",
        "bind-codex-a",
        Some(measured),
        measured,
    );
    assert_eq!(
        reading_validity(&reading, &health, 30, at("2026-10-26T07:00:00Z")),
        ReadingValidity::Stale
    );
}

#[test]
fn s161_validity_future_measurement_is_unknown() {
    let now = at("2026-10-26T07:00:00Z");
    let reading = prev_reading(
        quota("p", "openai.codex", "bind-a", "codex", "weekly"),
        10.0,
        now + Duration::from_secs(1),
        at("2026-10-27T00:00:00Z"),
        "episode-a",
    );
    let health = success_health("p", "bind-a", Some(now), now);
    assert_eq!(
        reading_validity(&reading, &health, 30, now),
        ReadingValidity::Unknown
    );
}

#[test]
fn a_failed_try_leaves_a_young_reading_good() {
    let observed = at("2026-10-26T06:55:00Z");
    let now = at("2026-10-26T07:00:00Z");
    let reading = prev_reading(
        quota("p", "openai.codex", "bind-a", "codex", "weekly"),
        10.0,
        observed,
        at("2026-10-27T00:00:00Z"),
        "episode-a",
    );
    let health = failed_health("p", "bind-a", Some(observed), now);
    assert_eq!(
        reading_validity(&reading, &health, 30, now),
        ReadingValidity::Valid
    );
}

#[test]
fn a_reading_older_than_an_hour_is_no_longer_good() {
    let observed = at("2026-10-26T05:59:00Z");
    let now = at("2026-10-26T07:00:00Z");
    let reading = prev_reading(
        quota("p", "openai.codex", "bind-a", "codex", "weekly"),
        10.0,
        observed,
        at("2026-10-27T00:00:00Z"),
        "episode-a",
    );
    let health = failed_health("p", "bind-a", Some(observed), now);
    assert_eq!(
        reading_validity(&reading, &health, 30, now),
        ReadingValidity::Stale
    );
}

include!("u_c4_usage_c_read_state/history.rs");

#[test]
fn attempts_are_bounded_and_pruned() {
    let (ports, state) = setup();
    let selected = binding("p", "openai.codex", "bind-a");
    let now = at("2026-10-26T07:00:00Z");
    let old = now - Duration::from_secs(1441 * 60);
    let failure = read_fail(ReadFailureReason::Timeout, Some(ReadStage::Query));
    record_read(&state, &selected, &failure, old).expect("old attempt");

    // Failed reads add attempts but never allocate a quota reading sequence.
    let records = ports.store.raw_records();
    let [seed] = records.as_slice() else {
        panic!("expected one binding")
    };
    ports
        .store
        .update(
            "usage-read-bindings",
            &seed.id,
            Some(seed.version),
            &mut |record| {
                assert_eq!(
                    record.fields["next_sequence"],
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1))
                );
                read_state_fakes::fill_attempts(record, 1023)?;
                Ok(Some(record.clone()))
            },
        )
        .expect("seed failed attempts");
    let seeded = state.snapshot(&selected).expect("seeded");
    assert_eq!(seeded.attempts.len(), 1023);

    record_read(&state, &selected, &failure, old).expect("at cap");
    let full = state.snapshot(&selected).expect("full");
    assert_eq!(full.attempts.len(), 1024);
    assert_eq!(&full.attempts[..1023], seeded.attempts);
    record_read(&state, &selected, &failure, old).expect("overflow");
    let bounded = state.snapshot(&selected).expect("bounded");
    assert_eq!(bounded.attempts.len(), 1024);
    assert_eq!(&bounded.attempts[..1023], &full.attempts[1..]);
    let mut ids = std::collections::HashSet::new();
    for attempt in full.attempts.iter().chain(&bounded.attempts[1023..]) {
        wefton_foundation::core_ids::validate_id(&attempt.attempt_id).expect("valid attempt id");
        assert!(ids.insert(&attempt.attempt_id));
        assert_eq!(attempt.status, ReadAttemptStatus::Failed);
        assert_eq!(attempt.reason.as_deref(), Some("timeout"));
        assert_eq!(attempt.observed_at_utc, old);
    }
    for snapshot in [&seeded, &full, &bounded] {
        assert!(snapshot.history.is_empty());
        assert!(snapshot.readings.is_empty());
        assert!(snapshot.last_good_readings.is_empty());
        assert_eq!(snapshot.health.last_success_at, None);
        assert_eq!(
            &snapshot.health.latest_attempt,
            snapshot.attempts.last().unwrap()
        );
    }
    let recent = record_read(&state, &selected, &failure, now).expect("recent attempt");
    assert_eq!(recent.attempts.len(), 1024);
    assert_eq!(&recent.attempts[..1023], &bounded.attempts[1..]);
    prune_history(&state, "p", &[], now).expect("prune");
    let pruned = state.snapshot(&selected).expect("pruned");
    assert_eq!(pruned.attempts.len(), 1);
    assert_eq!(pruned.attempts[0].observed_at_utc, now);
    assert_eq!(pruned.attempts[0], recent.health.latest_attempt);
    assert!(pruned.history.is_empty());
}

#[test]
fn s161_snapshot_of_never_read_binding() {
    let (_, state) = setup();
    let snapshot: UsageReadSnapshot = state
        .snapshot(&binding("p", "openai.codex", "bind-new"))
        .expect("snapshot never-read binding");
    assert!(snapshot.readings.is_empty());
    assert!(snapshot.last_good_readings.is_empty());
    assert_eq!(snapshot.health.last_success_at, None);
}

#[test]
fn s162_forecast_history_incomplete_not_projectable() {
    let (ports, state) = setup();
    let target = quota("p", "openai.codex", "bind-a", "codex", "weekly");
    let reset = at("2026-10-26T14:00:00Z");
    let observed = at("2026-10-26T10:00:00Z");
    fill_history_to_overflow(
        &state,
        &ports,
        HistoryFill {
            project: "p",
            runtime: "openai.codex",
            source: "bind-a",
            used: 80.0,
            reset,
            observed,
        },
    )
    .expect("fill history");
    let forecast = state.forecast(&target).expect("forecast incomplete");
    assert_eq!(forecast.status, ForecastStatus::NotProjectable);
    assert_eq!(
        forecast.reason,
        Some(NotProjectableReason::TruncatedHistory)
    );
}

#[test]
fn s162_forecast_failed_young_cache_not_projectable() {
    let (_, state) = setup();
    let binding = binding("p", "openai.codex", "bind-a");
    let target = quota("p", "openai.codex", "bind-a", "codex", "weekly");
    let reset = at("2026-10-27T00:00:00Z");
    let measured = at("2026-10-26T06:55:00Z");
    save_weekly(&state, "p", "openai.codex", "bind-a", 10.0, reset, measured)
        .expect("seed success");
    record_read(
        &state,
        &binding,
        &read_fail(ReadFailureReason::Timeout, Some(ReadStage::Query)),
        measured + Duration::from_secs(5 * 60),
    )
    .expect("failed refresh");
    let forecast = state.forecast(&target).expect("forecast failed young");
    assert_eq!(forecast.status, ForecastStatus::NotProjectable);
    assert_eq!(
        forecast.reason,
        Some(NotProjectableReason::FailedLatestRead)
    );
    assert_eq!(forecast.rate_points_per_hour, None);
}

#[test]
fn edge_store_binds_and_empty_snapshot() {
    let (_, state) = setup();
    let snapshot: UsageReadSnapshot = state
        .snapshot(&binding("p", "openai.codex", "bind-new"))
        .expect("snapshot on fresh ports");
    assert!(snapshot.readings.is_empty());
    assert_eq!(snapshot.effective_check_minutes, 30);
    assert_eq!(snapshot.binding.project_id, "p");
}

#[test]
fn edge_store_errors_propagate() {
    let ports = FakePorts::broken();
    let state = read_state(ports.clone());
    let snapshot_error = state
        .snapshot(&binding("p", "openai.codex", "bind-new"))
        .expect_err("snapshot fails");
    assert_eq!(snapshot_error.code, ErrorCode::IoError);
    let known = binding("proj-s16a-fixture", "openai.codex", "bind-codex-a");
    let record_error = record_read(&state, &known, &rpc_good_read(), at("2026-10-26T07:00:00Z"))
        .expect_err("record fails");
    assert_eq!(record_error.code, ErrorCode::IoError);
    let prune_error =
        prune_history(&state, "p", &[], at("2026-10-26T07:00:00Z")).expect_err("prune fails");
    assert_eq!(prune_error.code, ErrorCode::IoError);
    let forecast_error = state
        .forecast(&quota("p", "openai.codex", "ghost", "codex", "weekly"))
        .expect_err("forecast fails");
    assert_eq!(forecast_error.code, ErrorCode::IoError);
}

#[test]
fn edge_forecast_unknown_quota_is_insufficient_history() {
    let (_, state) = setup();
    let forecast = state
        .forecast(&quota("p", "openai.codex", "ghost", "codex", "weekly"))
        .expect("forecast unknown");
    assert_eq!(forecast.status, ForecastStatus::NotProjectable);
    assert_eq!(
        forecast.reason,
        Some(NotProjectableReason::InsufficientHistory)
    );
}

#[test]
fn edge_forecast_string_quotas_are_insufficient_history() {
    let (_, state) = setup();
    for project in ["", "   ", "p-ünïcodé"] {
        let forecast = state
            .forecast(&quota(project, "openai.codex", "bind-a", "codex", "weekly"))
            .expect("forecast string quota");
        assert_eq!(forecast.status, ForecastStatus::NotProjectable);
        assert_eq!(
            forecast.reason,
            Some(NotProjectableReason::InsufficientHistory)
        );
    }
}

#[test]
fn edge_string_bindings_round_trip() {
    let (_, state) = setup();
    let observed = at("2026-10-26T07:00:00Z");
    let reset = at("2026-10-27T00:00:00Z");
    for (project, source) in [("", ""), ("   ", "   "), ("p-ünïcodé", "bind-ünïcodé")] {
        let recorded = save_weekly(
            &state,
            project,
            "openai.codex",
            source,
            10.0,
            reset,
            observed,
        )
        .expect("record strings");
        assert_eq!(recorded.readings.len(), 1);
        let snapshot: UsageReadSnapshot = state
            .snapshot(&binding(project, "openai.codex", source))
            .expect("snapshot strings");
        assert_eq!(snapshot.readings.len(), 1);
        assert_eq!(snapshot.readings[0].quota.project_id, project);
        assert_eq!(snapshot.readings[0].quota.opaque_source_id, source);
    }
}

#[test]
fn edge_empty_binding_records_and_snapshots() {
    let (_, state) = setup();
    let mut binding = binding("p", "openai.codex", "bind-empty");
    binding.agent_id = None;
    binding.pool_model_associations = Vec::new();
    binding.selected_at = UNIX_EPOCH - Duration::from_secs(60);
    let observed = at("2026-10-26T07:00:00Z");
    let empty: UsageReadSnapshot = state.snapshot(&binding).expect("empty snapshot");
    assert!(empty.readings.is_empty());
    assert!(empty.last_good_readings.is_empty());
    assert_eq!(empty.observed_at_utc, binding.selected_at);
    let recorded = save_weekly(
        &state,
        "p",
        "openai.codex",
        "bind-empty",
        10.0,
        at("2026-10-27T00:00:00Z"),
        observed,
    )
    .expect("record empty binding");
    assert_eq!(recorded.readings.len(), 1);
    assert_eq!(recorded.health.last_success_at, Some(observed));
}

#[test]
fn edge_read_shapes_store_as_given() {
    let (_, state) = setup();
    let observed = at("2026-10-26T07:00:00Z");
    let reset = at("2026-10-27T00:00:00Z");
    let recorded = save_weekly(&state, "p", "openai.codex", "bind-a", 10.0, reset, observed)
        .expect("stage none success");
    assert_eq!(
        recorded.health.latest_attempt.status,
        ReadAttemptStatus::Success
    );
    let doubled = read_ok(
        vec![
            window(
                quota("p", "openai.codex", "bind-b", "codex", "weekly"),
                10.0,
                90.0,
                reset,
            ),
            window(
                quota("p", "openai.codex", "bind-b", "codex", "weekly"),
                20.0,
                80.0,
                reset,
            ),
        ],
        ReadingCompleteness::Complete,
        Vec::new(),
    );
    let repeated = record_read(
        &state,
        &binding("p", "openai.codex", "bind-b"),
        &doubled,
        observed,
    )
    .expect("duplicate windows");
    assert_eq!(repeated.readings.len(), 1);
    assert_eq!(repeated.readings[0].used_percent, Some(20.0));
    let negative = weekly_read("p", "openai.codex", "bind-c", -5.0, reset);
    let stored = record_read(
        &state,
        &binding("p", "openai.codex", "bind-c"),
        &negative,
        observed,
    )
    .expect("negative percent");
    assert_eq!(stored.readings[0].used_percent, Some(-5.0));
    let named = read_ok(
        vec![window(
            quota("p", "openai.codex", "bind-d", "codex", "weekly"),
            10.0,
            90.0,
            reset,
        )],
        ReadingCompleteness::Partial,
        vec!["wöchentlich".to_string()],
    );
    let partial = record_read(
        &state,
        &binding("p", "openai.codex", "bind-d"),
        &named,
        observed,
    )
    .expect("unicode missing");
    assert_eq!(
        partial.unknown_blocking_windows,
        vec!["wöchentlich".to_string()]
    );
    let zeroed = weekly_read("p", "openai.codex", "bind-e", 0.0, reset);
    let zeroed_snapshot = record_read(
        &state,
        &binding("p", "openai.codex", "bind-e"),
        &zeroed,
        observed,
    )
    .expect("zero percent");
    assert_eq!(zeroed_snapshot.readings[0].used_percent, Some(0.0));
}

#[test]
fn edge_validity_inferred_buckets() {
    let observed = at("2026-10-26T06:00:00Z");
    let now = at("2026-10-26T06:01:00Z");
    let base = prev_reading(
        quota("p", "openai.codex", "bind-a", "codex", "weekly"),
        10.0,
        observed,
        at("2026-10-27T00:00:00Z"),
        "episode-a",
    );
    let health = success_health("p", "bind-a", Some(observed), observed);
    let missing_reset = QuotaReading {
        reset_at_utc: None,
        ..base.clone()
    };
    assert_eq!(
        reading_validity(&missing_reset, &health, 30, now),
        ReadingValidity::Stale
    );
    let estimated = QuotaReading {
        basis: Some(MeasurementBasis::Estimated),
        ..base.clone()
    };
    assert_eq!(
        reading_validity(&estimated, &health, 30, now),
        ReadingValidity::Unknown
    );
    let failed_silent = failed_health("p", "bind-a", Some(observed), observed);
    let quiet = UsageBindingHealth {
        latest_attempt: ReadAttempt {
            reason: None,
            ..failed_silent.latest_attempt.clone()
        },
        ..failed_silent.clone()
    };
    assert_eq!(
        reading_validity(&base, &quiet, 30, now),
        ReadingValidity::Valid
    );
    let zeroed = QuotaReading {
        used_percent: Some(0.0),
        remaining_percent: Some(100.0),
        ..base.clone()
    };
    assert_eq!(
        reading_validity(&zeroed, &health, 30, now),
        ReadingValidity::Valid
    );
    let negative = QuotaReading {
        used_percent: Some(-5.0),
        remaining_percent: Some(105.0),
        ..base.clone()
    };
    assert_eq!(
        reading_validity(&negative, &health, 30, now),
        ReadingValidity::Valid
    );
}

#[test]
fn edge_time_bound_probes() {
    let observed = at("2026-10-26T06:00:00Z");
    let reading = prev_reading(
        quota("p", "openai.codex", "bind-a", "codex", "weekly"),
        10.0,
        observed,
        at("2026-10-27T00:00:00Z"),
        "episode-a",
    );
    let health = success_health("p", "bind-a", Some(observed), observed);
    assert_eq!(
        reading_validity(&reading, &health, 30, observed + Duration::from_secs(3599)),
        ReadingValidity::Valid
    );
    assert_eq!(
        reading_validity(&reading, &health, 30, observed + Duration::from_secs(3601)),
        ReadingValidity::Stale
    );
    assert_eq!(
        reading_validity(&reading, &health, 30, UNIX_EPOCH),
        ReadingValidity::Unknown
    );
    let (_, state) = setup();
    // A pre-epoch measurement is still accepted when it is the newest;
    // unticketed reads keep recency, so an older one after a newer one
    // is ignored instead of moving success back.
    let ancient_at = UNIX_EPOCH - Duration::from_secs(60);
    let ancient = save_weekly(
        &state,
        "p",
        "openai.codex",
        "bind-epoch",
        10.0,
        at("2026-10-27T00:00:00Z"),
        ancient_at,
    )
    .expect("pre-epoch read");
    assert_eq!(ancient.health.last_success_at, Some(ancient_at));
    let epoch_snapshot = save_weekly(
        &state,
        "p",
        "openai.codex",
        "bind-epoch",
        10.0,
        at("2026-10-27T00:00:00Z"),
        UNIX_EPOCH,
    )
    .expect("epoch read");
    assert_eq!(epoch_snapshot.readings[0].observed_at_utc, UNIX_EPOCH);
    let normal = save_weekly(
        &state,
        "p",
        "openai.codex",
        "bind-epoch",
        10.0,
        at("2026-10-27T00:00:00Z"),
        observed,
    )
    .expect("normal read");
    assert_eq!(normal.health.last_success_at, Some(observed));
    let stale = save_weekly(
        &state,
        "p",
        "openai.codex",
        "bind-epoch",
        10.0,
        at("2026-10-27T00:00:00Z"),
        ancient_at,
    )
    .expect("older read after a newer one");
    assert_eq!(
        stale.health.last_success_at,
        Some(observed),
        "an older unticketed read must not move success back"
    );
}

#[test]
fn edge_prune_edge_inputs() {
    let (_, state) = setup();
    let selected_binding = binding("p", "openai.codex", "bind-a");
    let observed = at("2026-10-26T07:00:00Z");
    record_read(
        &state,
        &selected_binding,
        &rpc_good_read_for("p", "bind-a"),
        observed,
    )
    .expect("seed");
    let probes: [(&str, Vec<String>); 3] = [
        ("", Vec::new()),
        ("ghost", Vec::new()),
        ("p", vec!["ghost".to_string()]),
    ];
    for (project, removed) in &probes {
        prune_history(&state, project, removed, observed).expect("prune probe");
        let view: UsageReadSnapshot = state
            .snapshot(&selected_binding)
            .expect("snapshot after probe");
        assert_eq!(view.readings.len(), 2);
    }
    prune_history(
        &state,
        "p",
        &["bind-a".to_string(), "bind-a".to_string()],
        observed,
    )
    .expect("duplicate removed");
    let gone: UsageReadSnapshot = state.snapshot(&selected_binding).expect("snapshot pruned");
    assert!(gone.readings.is_empty());
    let (_, kept_state) = setup();
    record_read(
        &kept_state,
        &binding("p", "openai.codex", "bind-k"),
        &rpc_good_read_for("p", "bind-k"),
        observed,
    )
    .expect("seed kept");
    prune_history(&kept_state, "p", &[], UNIX_EPOCH).expect("epoch prune");
    let kept_snapshot: UsageReadSnapshot = kept_state
        .snapshot(&binding("p", "openai.codex", "bind-k"))
        .expect("snapshot kept");
    assert_eq!(kept_snapshot.readings.len(), 2);
}

#[test]
fn edge_snapshot_round_trip() {
    let (_, state) = setup();
    let binding = binding("p", "openai.codex", "bind-a");
    let observed = at("2026-10-26T07:00:00Z");
    record_read(
        &state,
        &binding,
        &rpc_good_read_for("p", "bind-a"),
        observed,
    )
    .expect("seed");
    let snapshot: UsageReadSnapshot = state.snapshot(&binding).expect("snapshot");
    assert_eq!(snapshot.readings.len(), 2);
    assert_eq!(snapshot.last_good_readings.len(), 2);
    assert_eq!(snapshot.attempts.len(), 1);
    assert_eq!(snapshot.health.last_success_at, Some(observed));
    assert_eq!(snapshot.history.len(), 2);
    assert_eq!(snapshot.effective_check_minutes, 30);
    assert!(snapshot.unknown_blocking_windows.is_empty());
    assert!(snapshot.applicability_known);
    assert_eq!(snapshot.binding.opaque_source_binding, "bind-a");
}

#[path = "u_c4_usage_c_read_state/rt12a.rs"]
mod rt12a;
