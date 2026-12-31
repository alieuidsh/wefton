#[test]
fn fx_rpc_good_record_read_rows() {
    let (_, state) = setup();
    let binding = binding("proj-s16a-fixture", "openai.codex", "bind-codex-a");
    let observed = at("2026-10-26T07:00:00Z");
    let snapshot =
        record_read(&state, &binding, &rpc_good_read(), observed).expect("record rpc good");
    assert_eq!(snapshot.readings.len(), 2);
    assert_eq!(snapshot.readings[0].sequence, 1);
    assert_eq!(snapshot.readings[1].sequence, 2);
    assert_ne!(
        snapshot.readings[0].record_id,
        snapshot.readings[1].record_id
    );
    assert_eq!(snapshot.readings[0].quota.window, "five_hour");
    assert_eq!(snapshot.readings[0].used_percent, Some(10.0));
    assert_eq!(snapshot.readings[0].remaining_percent, Some(90.0));
    assert_eq!(
        snapshot.readings[0].reset_at_utc,
        Some(at("2026-10-26T07:33:20.000Z"))
    );
    assert_eq!(snapshot.readings[1].quota.window, "weekly");
    assert_eq!(snapshot.readings[1].used_percent, Some(40.0));
    assert_eq!(snapshot.readings[1].remaining_percent, Some(60.0));
    assert_eq!(
        snapshot.readings[1].reset_at_utc,
        Some(at("2026-11-01T02:26:40.000Z"))
    );
    for reading in &snapshot.readings {
        assert_eq!(reading.reset_semantics, ResetSemantics::Unknown);
        assert_eq!(reading.completeness, ReadingCompleteness::Complete);
        assert_eq!(reading.basis, Some(MeasurementBasis::Measured));
        assert_eq!(reading.reason, None);
        assert!(!reading.history_incomplete);
    }
    assert_ne!(
        snapshot.readings[0].quota_episode_id,
        snapshot.readings[1].quota_episode_id
    );
    assert_eq!(snapshot.health.last_success_at, Some(observed));
    assert_eq!(
        snapshot.health.latest_attempt.status,
        ReadAttemptStatus::Success
    );
    assert_eq!(snapshot.last_good_readings.len(), 2);
}

#[test]
fn fx_pct_good_record_read_rows() {
    let (_, state) = setup();
    let binding = binding("proj-s16a-fixture", "meta.muse", "bind-muse-a");
    let observed = at("2026-10-26T07:00:00Z");
    let snapshot =
        record_read(&state, &binding, &pct_good_read(), observed).expect("record pct good");
    assert_eq!(snapshot.readings.len(), 2);
    assert_eq!(snapshot.readings[0].quota.window, "short");
    assert_eq!(snapshot.readings[0].quota.model_scope, None);
    assert_eq!(snapshot.readings[0].used_percent, Some(12.5));
    assert_eq!(snapshot.readings[0].remaining_percent, Some(87.5));
    assert_eq!(snapshot.readings[1].quota.window, "weekly");
    assert_eq!(snapshot.readings[1].used_percent, Some(80.0));
    assert_eq!(snapshot.readings[1].remaining_percent, Some(20.0));
    assert_eq!(
        snapshot.readings[1].reset_at_utc,
        Some(at("2026-10-31T00:00:00Z"))
    );
    for reading in &snapshot.readings {
        assert_eq!(reading.completeness, ReadingCompleteness::Complete);
    }
    assert_eq!(snapshot.health.last_success_at, Some(observed));
}

#[test]
fn fx_rpc_empty_record_read_fails_attempt() {
    let (_, state) = setup();
    let binding = binding("proj-s16a-fixture", "openai.codex", "bind-codex-a");
    let snapshot = record_read(
        &state,
        &binding,
        &read_fail(ReadFailureReason::NoData, Some(ReadStage::Parse)),
        at("2026-10-26T07:00:00Z"),
    )
    .expect("record empty read");
    assert_eq!(
        snapshot.health.latest_attempt.status,
        ReadAttemptStatus::Failed
    );
    assert_eq!(
        snapshot.health.latest_attempt.reason,
        Some("no_data".to_string())
    );
    assert_eq!(snapshot.health.last_success_at, None);
    assert!(snapshot.readings.is_empty());
    assert!(snapshot.last_good_readings.is_empty());
}

#[test]
fn h1_every_failure_reason_keeps_last_success() {
    let (_, state) = setup();
    let binding = binding("proj-s16a-fixture", "openai.codex", "bind-codex-a");
    let first = at("2026-10-26T06:00:00Z");
    record_read(&state, &binding, &rpc_good_read(), first).expect("seed success");
    let reasons = [
        (ReadFailureReason::ReadFailure, Some(ReadStage::Query)),
        (ReadFailureReason::ParseFailure, Some(ReadStage::Parse)),
        (ReadFailureReason::Timeout, Some(ReadStage::Query)),
        (ReadFailureReason::CredentialAccess, Some(ReadStage::Launch)),
        (ReadFailureReason::Unsupported, None),
        (ReadFailureReason::Unverified, None),
        (ReadFailureReason::NoData, Some(ReadStage::Parse)),
    ];
    for (index, (reason, stage)) in reasons.into_iter().enumerate() {
        let snapshot = record_read(
            &state,
            &binding,
            &read_fail(reason, stage),
            first + Duration::from_secs(60 * (index as u64 + 1)),
        )
        .expect("record failure");
        assert_eq!(snapshot.health.last_success_at, Some(first));
        assert_eq!(
            snapshot.health.latest_attempt.status,
            ReadAttemptStatus::Failed
        );
    }
}

#[test]
fn a3_failure_keeps_last_good_original_time() {
    let (_, state) = setup();
    let binding = binding("proj-s16a-fixture", "openai.codex", "bind-codex-a");
    let measured = at("2026-10-26T06:00:00Z");
    record_read(&state, &binding, &rpc_good_read(), measured).expect("seed success");
    let snapshot = record_read(
        &state,
        &binding,
        &read_fail(ReadFailureReason::Timeout, Some(ReadStage::Query)),
        at("2026-10-26T07:00:00Z"),
    )
    .expect("record failure");
    assert_eq!(snapshot.last_good_readings.len(), 2);
    for reading in &snapshot.last_good_readings {
        assert_eq!(reading.observed_at_utc, measured);
    }
    assert_eq!(snapshot.health.last_success_at, Some(measured));
}

#[test]
fn fx_rpc_partial_record_read_stays_partial() {
    let (_, state) = setup();
    let binding = binding("proj-s16a-fixture", "openai.codex", "bind-codex-a");
    let observed = at("2026-10-26T07:00:00Z");
    let partial = read_ok(
        vec![window(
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
        )],
        ReadingCompleteness::Partial,
        vec!["weekly".to_string()],
    );
    let snapshot = record_read(&state, &binding, &partial, observed).expect("record partial");
    assert_eq!(snapshot.readings.len(), 1);
    assert_eq!(snapshot.readings[0].quota.window, "five_hour");
    assert_eq!(
        snapshot.readings[0].completeness,
        ReadingCompleteness::Partial
    );
    assert_eq!(
        snapshot.health.latest_attempt.status,
        ReadAttemptStatus::Partial
    );
    assert_eq!(
        snapshot.unknown_blocking_windows,
        vec!["weekly".to_string()]
    );
    assert!(!snapshot.applicability_known);
    assert_eq!(snapshot.health.last_success_at, Some(observed));
}

fn weekly_read(
    project: &str,
    runtime: &str,
    source: &str,
    used: f64,
    reset: SystemTime,
) -> NormalizedRead {
    read_ok(
        vec![window(
            quota(project, runtime, source, "codex", "weekly"),
            used,
            100.0 - used,
            reset,
        )],
        ReadingCompleteness::Complete,
        Vec::new(),
    )
}

fn setup() -> (Arc<FakePorts>, ReadState) {
    let ports = FakePorts::working();
    let state = read_state(ports.clone());
    (ports, state)
}

fn save_weekly(
    state: &ReadState,
    project: &str,
    runtime: &str,
    source: &str,
    used: f64,
    reset: SystemTime,
    observed: SystemTime,
) -> Result<UsageReadSnapshot, WeftonError> {
    let read = weekly_read(project, runtime, source, used, reset);
    record_read(state, &binding(project, runtime, source), &read, observed)
}

#[test]
fn a3_two_bindings_of_one_runtime_isolated() {
    let (_, state) = setup();
    let failing = binding("proj-s16a-fixture", "openai.codex", "bind-a");
    let observed = at("2026-10-26T07:00:00Z");
    let reset = at("2026-11-01T02:26:40.000Z");
    let failed = record_read(
        &state,
        &failing,
        &read_fail(ReadFailureReason::Timeout, Some(ReadStage::Query)),
        observed,
    )
    .expect("record failure");
    let succeeded = save_weekly(
        &state,
        "proj-s16a-fixture",
        "openai.codex",
        "bind-b",
        40.0,
        reset,
        observed,
    )
    .expect("record success");
    assert_eq!(
        failed.health.latest_attempt.status,
        ReadAttemptStatus::Failed
    );
    assert!(failed.readings.is_empty());
    assert!(failed.last_good_readings.is_empty());
    assert_eq!(succeeded.readings.len(), 1);
    assert_eq!(succeeded.last_good_readings.len(), 1);
    assert_eq!(
        succeeded.health.latest_attempt.status,
        ReadAttemptStatus::Success
    );
    assert_eq!(succeeded.health.last_success_at, Some(observed));
    let again: UsageReadSnapshot = state.snapshot(&failing).expect("snapshot failing binding");
    assert!(again.readings.is_empty());
    assert_eq!(
        again.health.latest_attempt.status,
        ReadAttemptStatus::Failed
    );
    let first = save_weekly(
        &state,
        "proj-s16a-fixture",
        "openai.codex",
        "bind-a",
        40.0,
        reset,
        observed,
    )
    .expect("seed first binding");
    assert_ne!(
        first.readings[0].quota_episode_id,
        succeeded.readings[0].quota_episode_id
    );
}

#[test]
fn a3_decrease_starts_new_episode_and_history() {
    let (_, state) = setup();
    let reset = at("2026-10-26T09:33:20.000Z");
    let first = save_weekly(
        &state,
        "p",
        "openai.codex",
        "bind-a",
        40.0,
        reset,
        at("2026-10-26T07:00:00Z"),
    )
    .expect("first read");
    let second = save_weekly(
        &state,
        "p",
        "openai.codex",
        "bind-a",
        10.0,
        reset,
        at("2026-10-26T08:00:00Z"),
    )
    .expect("second read");
    assert_ne!(
        first.readings[0].quota_episode_id,
        second.readings[0].quota_episode_id
    );
    assert_eq!(second.history.len(), 1);
    assert_eq!(second.history[0].used_percent, Some(10.0));
}

#[test]
fn a3_history_overflow_sets_incomplete() {
    let (ports, state) = setup();
    let reset = at("2026-10-27T00:00:00Z");
    let observed = at("2026-10-26T07:00:00Z");
    let last = fill_history_to_overflow(
        &state,
        &ports,
        HistoryFill {
            project: "p",
            runtime: "openai.codex",
            source: "bind-a",
            used: 10.0,
            reset,
            observed,
        },
    )
    .expect("overflow history");
    assert_eq!(last.history.len(), 1024);
    for reading in &last.readings {
        assert!(reading.history_incomplete);
    }
}

#[test]
fn a4_prune_history_drops_expired_samples() {
    let (_, state) = setup();
    let binding = binding("p", "openai.codex", "bind-a");
    let now = at("2026-10-26T07:00:00Z");
    let reset = at("2026-10-27T00:00:00Z");
    save_weekly(
        &state,
        "p",
        "openai.codex",
        "bind-a",
        10.0,
        reset,
        now - Duration::from_secs(1441 * 60),
    )
    .expect("old sample");
    save_weekly(
        &state,
        "p",
        "openai.codex",
        "bind-a",
        10.0,
        reset,
        now - Duration::from_secs(1439 * 60),
    )
    .expect("kept sample");
    prune_history(&state, "p", &[], now).expect("prune");
    let snapshot: UsageReadSnapshot = state.snapshot(&binding).expect("snapshot after prune");
    assert_eq!(snapshot.history.len(), 1);
    assert_eq!(
        snapshot.history[0].observed_at_utc,
        now - Duration::from_secs(1439 * 60)
    );
}

#[test]
fn a3_prune_history_removes_removed_binding() {
    let (_, state) = setup();
    let removed = binding("p", "openai.codex", "bind-removed");
    let kept = binding("p", "openai.codex", "bind-kept");
    let observed = at("2026-10-26T07:00:00Z");
    record_read(
        &state,
        &removed,
        &rpc_good_read_for("p", "bind-removed"),
        observed,
    )
    .expect("seed removed");
    record_read(
        &state,
        &kept,
        &rpc_good_read_for("p", "bind-kept"),
        observed,
    )
    .expect("seed kept");
    prune_history(&state, "p", &["bind-removed".to_string()], observed).expect("prune");
    let gone: UsageReadSnapshot = state.snapshot(&removed).expect("snapshot removed");
    assert!(gone.readings.is_empty());
    assert!(gone.last_good_readings.is_empty());
    assert!(gone.history.is_empty());
    assert_eq!(gone.health.last_success_at, None);
    let kept_snapshot: UsageReadSnapshot = state.snapshot(&kept).expect("snapshot kept");
    assert_eq!(kept_snapshot.readings.len(), 2);
    assert_eq!(kept_snapshot.health.last_success_at, Some(observed));
}

#[test]
fn s161_prune_history_keeps_receipts_and_no_raw_output() {
    let (ports, state) = setup();
    let binding = binding("p", "openai.codex", "bind-a");
    let observed = at("2026-10-26T07:00:00Z");
    record_read(
        &state,
        &binding,
        &rpc_good_read_for("p", "bind-a"),
        observed,
    )
    .expect("seed read");
    seed_text(
        &ports.store,
        "usage_receipts",
        "receipt-1",
        "body",
        "receipt body",
    );
    prune_history(&state, "p", &[], observed).expect("prune");
    let receipt = ports
        .store
        .get("usage_receipts", "receipt-1")
        .expect("read receipt")
        .expect("receipt present");
    assert_eq!(
        receipt.fields.get("body"),
        Some(&JsonValue::String("receipt body".to_string()))
    );
    for record in ports.store.raw_records() {
        assert!(!record_contains(&record, "rateLimits"));
    }
    let snapshot: UsageReadSnapshot = state.snapshot(&binding).expect("snapshot after prune");
    assert_eq!(snapshot.readings.len(), 2);
}

#[test]
fn s161_episode_first_observation_starts_new() {
    let current = window(
        quota("p", "openai.codex", "bind-a", "codex", "weekly"),
        10.0,
        90.0,
        at("2026-10-26T07:33:20.000Z"),
    );
    assert!(starts_new_episode(None, &current, false));
}

#[test]
fn s161_episode_changed_source_starts_new() {
    let previous = prev_reading(
        quota("p", "openai.codex", "other-source", "codex", "weekly"),
        10.0,
        at("2026-10-26T06:00:00Z"),
        at("2026-10-26T07:33:20.000Z"),
        "episode-a",
    );
    let current = window(
        quota("p", "openai.codex", "bind-a", "codex", "weekly"),
        10.0,
        90.0,
        at("2026-10-26T07:33:20.000Z"),
    );
    assert!(starts_new_episode(Some(&previous), &current, false));
}

#[test]
fn s161_episode_changed_window_starts_new() {
    let previous = prev_reading(
        quota("p", "openai.codex", "bind-a", "codex", "five_hour"),
        10.0,
        at("2026-10-26T06:00:00Z"),
        at("2026-10-26T07:33:20.000Z"),
        "episode-a",
    );
    let current = window(
        quota("p", "openai.codex", "bind-a", "codex", "weekly"),
        10.0,
        90.0,
        at("2026-11-01T02:26:40.000Z"),
    );
    assert!(starts_new_episode(Some(&previous), &current, false));
}

#[test]
fn s161_episode_changed_reset_starts_new() {
    let previous = prev_reading(
        quota("p", "openai.codex", "bind-a", "codex", "weekly"),
        10.0,
        at("2026-10-26T06:00:00Z"),
        at("2026-10-26T07:33:20.000Z"),
        "episode-a",
    );
    let current = window(
        quota("p", "openai.codex", "bind-a", "codex", "weekly"),
        10.0,
        90.0,
        at("2026-11-01T02:26:40.000Z"),
    );
    assert!(starts_new_episode(Some(&previous), &current, false));
}

#[test]
fn s161_episode_reset_credit_starts_new() {
    let reset = at("2026-10-26T07:33:20.000Z");
    let previous = prev_reading(
        quota("p", "openai.codex", "bind-a", "codex", "weekly"),
        10.0,
        at("2026-10-26T06:00:00Z"),
        reset,
        "episode-a",
    );
    let current = window(
        quota("p", "openai.codex", "bind-a", "codex", "weekly"),
        10.0,
        90.0,
        reset,
    );
    assert!(!starts_new_episode(Some(&previous), &current, false));
    assert!(starts_new_episode(Some(&previous), &current, true));
}

#[test]
fn s161_episode_percentage_decrease_starts_new() {
    let reset = at("2026-10-26T07:33:20.000Z");
    let previous = prev_reading(
        quota("p", "openai.codex", "bind-a", "codex", "weekly"),
        40.0,
        at("2026-10-26T06:00:00Z"),
        reset,
        "episode-a",
    );
    let lower = window(
        quota("p", "openai.codex", "bind-a", "codex", "weekly"),
        10.0,
        90.0,
        reset,
    );
    let higher = window(
        quota("p", "openai.codex", "bind-a", "codex", "weekly"),
        80.0,
        20.0,
        reset,
    );
    assert!(starts_new_episode(Some(&previous), &lower, false));
    assert!(!starts_new_episode(Some(&previous), &higher, false));
}

#[test]
fn u3_read_state_failed_refresh_keeps_last_good() {
    let (_, state) = setup();
    let binding = binding("project", "openai.codex", "bind-codex-a");
    let reset = at("2026-11-01T02:26:40.000Z");
    let steady = read_ok(
        vec![window(
            quota(
                "project",
                "openai.codex",
                "bind-codex-a",
                "default",
                "weekly",
            ),
            100.0,
            0.0,
            reset,
        )],
        ReadingCompleteness::Complete,
        Vec::new(),
    );
    let last_success = at("2026-10-26T06:00:00Z");
    record_read(&state, &binding, &steady, last_success).expect("seed success");
    let failed_at = at("2026-10-26T06:31:00Z");
    let failed = record_read(
        &state,
        &binding,
        &read_fail(ReadFailureReason::ReadFailure, Some(ReadStage::Query)),
        failed_at,
    )
    .expect("record failure");
    assert_eq!(failed.health.last_success_at, Some(last_success));
    assert_eq!(failed.health.latest_attempt.observed_at_utc, failed_at);
    assert!(failed.health.latest_attempt.observed_at_utc > last_success);
    assert_eq!(
        failed.health.latest_attempt.reason,
        Some("read_failure".to_string())
    );
    assert_eq!(failed.last_good_readings.len(), 1);
    assert_eq!(failed.last_good_readings[0].remaining_percent, Some(0.0));
    assert_eq!(failed.last_good_readings[0].observed_at_utc, last_success);
    let recovered_at = at("2026-10-26T06:31:30Z");
    let recovered = record_read(&state, &binding, &steady, recovered_at).expect("record recovery");
    assert_eq!(recovered.health.latest_attempt.reason, None);
    assert_eq!(
        recovered.health.latest_attempt.status,
        ReadAttemptStatus::Success
    );
    assert_eq!(recovered.health.last_success_at, Some(recovered_at));
}

#[test]
fn u2_read_state_concurrent_saves_keep_all_bindings() {
    let (_, state) = setup();
    let observed = at("2026-10-26T07:00:00Z");
    let reset = at("2026-11-01T02:26:40.000Z");
    let barrier = std::sync::Barrier::new(8);
    std::thread::scope(|scope| {
        for index in 0..8 {
            let state = &state;
            let barrier = &barrier;
            scope.spawn(move || {
                let source = format!("bind-{index}");
                barrier.wait();
                save_weekly(state, "p", "openai.codex", &source, 10.0, reset, observed)
                    .expect("save binding");
            });
        }
    });
    for index in 0..8 {
        let source = format!("bind-{index}");
        let snapshot: UsageReadSnapshot = state
            .snapshot(&binding("p", "openai.codex", &source))
            .expect("snapshot binding");
        assert_eq!(snapshot.readings.len(), 1);
        assert_eq!(snapshot.attempts.len(), 1);
        assert_eq!(snapshot.readings[0].quota.opaque_source_id, source);
        assert_eq!(snapshot.health.last_success_at, Some(observed));
    }
}

#[test]
fn concurrent_same_binding_preserves_attempts() {
    let (_, state) = setup();
    let observed = at("2026-10-26T07:00:00Z");
    let reset = at("2026-11-01T02:26:40.000Z");
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for _ in 0..2 {
            let state = &state;
            let barrier = &barrier;
            scope.spawn(move || {
                barrier.wait();
                save_weekly(state, "p", "openai.codex", "bind-a", 10.0, reset, observed)
                    .expect("save same binding");
            });
        }
    });
    let snapshot = state
        .snapshot(&binding("p", "openai.codex", "bind-a"))
        .expect("snapshot");
    assert_eq!(snapshot.attempts.len(), 2);
    assert_ne!(
        snapshot.attempts[0].attempt_id,
        snapshot.attempts[1].attempt_id
    );
}

#[test]
fn forecast_projectable_history_fails_closed() {
    let (_, state) = setup();
    let reset = at("2026-10-26T14:00:00Z");
    save_weekly(
        &state,
        "p",
        "openai.codex",
        "bind-a",
        70.0,
        reset,
        at("2026-10-26T09:00:00Z"),
    )
    .expect("first sample");
    save_weekly(
        &state,
        "p",
        "openai.codex",
        "bind-a",
        80.0,
        reset,
        at("2026-10-26T10:00:00Z"),
    )
    .expect("second sample");
    let result = state.forecast(&quota("p", "openai.codex", "bind-a", "codex", "weekly"));
    assert!(matches!(
        result,
        Err(error) if error.code == ErrorCode::Unsupported
            && error.message == "usage forecast estimator is not available"
    ));
}

#[test]
fn forecast_failed_old_cache_not_projectable() {
    let (_, state) = setup();
    let selected = binding("p", "openai.codex", "bind-a");
    let measured = at("2026-10-26T06:00:00Z");
    let reset = at("2026-10-27T00:00:00Z");
    save_weekly(&state, "p", "openai.codex", "bind-a", 10.0, reset, measured).expect("seed");
    record_read(
        &state,
        &selected,
        &read_fail(ReadFailureReason::Timeout, Some(ReadStage::Query)),
        measured + Duration::from_secs(7200),
    )
    .expect("failure");
    let forecast = state
        .forecast(&quota("p", "openai.codex", "bind-a", "codex", "weekly"))
        .expect("forecast");
    assert_eq!(forecast.status, ForecastStatus::NotProjectable);
    assert_eq!(forecast.reason, Some(NotProjectableReason::StaleLatestRead));
}
