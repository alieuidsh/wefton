use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_policy_rules::policy_limits::retention_limits_of;

fn object(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
    )
}
fn num(value: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(value))
}

#[test]
fn missing_and_overridden_retention_resolve_exact_values() {
    let defaults = object(vec![
        ("messages_days", num(7)),
        ("tasks_days", num(14)),
        ("approvals_days", num(14)),
        ("sessions_days", num(7)),
        ("skills_days", num(14)),
        ("mcp_servers_days", num(14)),
        ("agent_cache_days", num(30)),
        ("agent_cache_max_mb", num(512)),
        ("check_hours", num(24)),
        ("image_unused_days", num(14)),
        ("keep_previous_days", num(7)),
        ("worktree_days", num(14)),
        ("reports_days", num(90)),
        ("reports_max_mb", num(200)),
        ("review_copies_retained_days", num(14)),
        ("review_copies_retained_max_mb", num(2048)),
        ("audit_segments_days", JsonValue::Null),
        ("audit_max_total_mb", num(200)),
        ("message_archive_hours", num(24)),
        ("auto", JsonValue::Bool(true)),
        ("keep_image_tags", num(2)),
        ("orphan_volume_days", num(7)),
        ("run_log_days", num(14)),
        ("temp_days", num(7)),
        ("cache_days", num(7)),
        ("disk_warn_percent", num(10)),
        ("disk_warn_gb", num(20)),
        ("disk_floor_percent", num(3)),
        ("disk_floor_gb", num(5)),
    ]);
    assert_eq!(retention_limits_of(&object(vec![])).unwrap(), defaults);
    let overrides = object(vec![
        ("auto", JsonValue::Bool(false)),
        ("disk_warn_gb", num(30)),
        ("keep_image_tags", num(8)),
        ("orphan_volume_days", num(9)),
        ("run_log_days", num(10)),
        ("temp_days", num(30)),
        ("cache_days", num(11)),
        ("disk_warn_percent", num(12)),
    ]);
    let mut expected = match defaults {
        JsonValue::Object(map) => map,
        _ => unreachable!(),
    };
    if let JsonValue::Object(map) = &overrides {
        expected.extend(map.clone());
    }
    assert_eq!(
        retention_limits_of(&object(vec![("retention", overrides)])).unwrap(),
        JsonValue::Object(expected)
    );
}

#[test]
fn invalid_stored_values_are_refused_with_key_and_reason() {
    for (key, value) in [
        ("auto", num(1)),
        ("keep_image_tags", num(0)),
        ("orphan_volume_days", num(3651)),
        ("run_log_days", num(0)),
        ("temp_days", num(0)),
        ("cache_days", num(0)),
        ("message_archive_hours", num(0)),
        ("message_archive_hours", num(721)),
        ("disk_warn_percent", num(100)),
        ("disk_warn_gb", JsonValue::Null),
        ("unknown", num(1)),
    ] {
        let input = object(vec![("retention", object(vec![(key, value)]))]);
        let error = retention_limits_of(&input).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("retention_invalid".into()))
        );
        assert_eq!(
            error.details.get("key"),
            Some(&JsonValue::String(key.into()))
        );
    }
    let error = retention_limits_of(&JsonValue::Null).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("limits_invalid".into()))
    );
}
#[test]
fn dg_msglog_a1_archive_hours_default_and_range() {
    let defaults = retention_limits_of(&object(vec![])).unwrap();
    let JsonValue::Object(defaults) = defaults else {
        panic!("expected object")
    };
    assert_eq!(defaults.get("message_archive_hours"), Some(&num(24)));
    for hours in [1, 48, 720] {
        let ok = retention_limits_of(&object(vec![(
            "retention",
            object(vec![("message_archive_hours", num(hours))]),
        )]))
        .unwrap();
        let JsonValue::Object(ok) = ok else {
            panic!("expected object")
        };
        assert_eq!(ok.get("message_archive_hours"), Some(&num(hours)));
    }
    for hours in [-1, 0, 721] {
        let error = retention_limits_of(&object(vec![(
            "retention",
            object(vec![("message_archive_hours", num(hours))]),
        )]))
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("retention_invalid".into()))
        );
        assert_eq!(
            error.details.get("key"),
            Some(&JsonValue::String("message_archive_hours".into()))
        );
    }
}

#[test]
fn dg_store_a1_audit_limit_defaults() {
    let defaults = retention_limits_of(&object(vec![])).unwrap();
    let JsonValue::Object(defaults) = defaults else {
        panic!("expected object")
    };
    assert_eq!(defaults.get("audit_segments_days"), Some(&JsonValue::Null));
    assert_eq!(defaults.get("audit_max_total_mb"), Some(&num(200)));
}
