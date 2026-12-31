use super::*;

#[test]
fn rt12a_failed_query_keeps_the_young_cached_values_good() {
    let (_, state) = setup();
    let binding = binding("proj-s16a-fixture", "openai.codex", "bind-codex-a");
    let observed = at("2026-10-26T07:00:00Z");
    let good = record_read(&state, &binding, &rpc_good_read(), observed).unwrap();
    let family = wefton_usage_rules::read_parse::select_family(
        &wefton_usage_rules::read_parse::source_families().unwrap(),
        "openai.codex",
    )
    .unwrap();
    let parsed = wefton_usage_rules::read_parse::parse_source_output(
        &family,
        r#"{"id":2,"error":{"code":-32603,"message":"fixture"}}"#,
    );
    let failed_read = wefton_usage_rules::read_parse::normalize_read(&binding, &[], &parsed);
    let failed = record_read(
        &state,
        &binding,
        &failed_read,
        observed + Duration::from_secs(60),
    )
    .unwrap();
    assert_eq!(failed.readings.len(), 2);
    for (old, current) in good.readings.iter().zip(&failed.readings) {
        assert_eq!(current.used_percent, old.used_percent);
        assert_eq!(current.remaining_percent, old.remaining_percent);
        assert_eq!(current.observed_at_utc, old.observed_at_utc);
        assert_eq!(current.validity, ReadingValidity::Valid);
    }
    assert!(
        failed
            .last_good_readings
            .iter()
            .all(|row| row.validity == ReadingValidity::Valid)
    );
}

#[test]
fn rt12a_failed_query_without_cache_stays_invalid() {
    let (_, state) = setup();
    let binding = binding("proj-s16a-fixture", "openai.codex", "bind-codex-a");
    let observed = at("2026-10-26T07:00:00Z");
    let family = wefton_usage_rules::read_parse::select_family(
        &wefton_usage_rules::read_parse::source_families().unwrap(),
        "openai.codex",
    )
    .unwrap();
    let parsed = wefton_usage_rules::read_parse::parse_source_output(
        &family,
        r#"{"id":2,"error":{"code":-32603,"message":"fixture"}}"#,
    );
    let failed_read = wefton_usage_rules::read_parse::normalize_read(&binding, &[], &parsed);
    let failed = record_read(&state, &binding, &failed_read, observed).unwrap();
    assert!(failed.readings.is_empty());
    assert!(failed.last_good_readings.is_empty());
    assert_eq!(failed.health.last_success_at, None);
    assert_eq!(
        failed.health.latest_attempt.status,
        ReadAttemptStatus::Failed
    );
    let hypothetical = prev_reading(
        quota(
            "proj-s16a-fixture",
            "openai.codex",
            "bind-codex-a",
            "codex",
            "weekly",
        ),
        10.0,
        observed,
        observed + Duration::from_secs(7200),
        "episode",
    );
    assert_eq!(
        reading_validity(&hypothetical, &failed.health, 30, observed),
        ReadingValidity::Invalid
    );
    assert_eq!(
        reading_validity(
            &hypothetical,
            &failed.health,
            30,
            observed + Duration::from_secs(7200)
        ),
        ReadingValidity::Invalid
    );
}
