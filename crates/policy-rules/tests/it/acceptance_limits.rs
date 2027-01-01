use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_policy_rules::policy_limits::{
    default_limits, idle_reminder_defaults, maintenance_defaults, session_turn_limits_of,
    skills_link_top_k_default, skills_link_top_k_of, turn_timeouts_of, usage_defaults,
    validate_heartbeat_limit, validate_limits, validate_session_limits,
};
use wefton_policy_rules::rbac::AgentRole;

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn int(value: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(value))
}

fn float(value: f64) -> JsonValue {
    JsonValue::Number(JsonNumber::Float(value))
}

fn map(pairs: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn arr(items: Vec<JsonValue>) -> JsonValue {
    JsonValue::Array(items)
}

fn at<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(members) => members.get(key),
        _ => None,
    }
}

fn refused(result: Result<JsonValue, WeftonError>) -> WeftonError {
    match result {
        Ok(value) => panic!("the input was accepted: {value:?}"),
        Err(e) => e,
    }
}

fn accepted(result: Result<JsonValue, WeftonError>) -> JsonValue {
    match result {
        Ok(value) => value,
        Err(e) => panic!("the input was refused: {e:?}"),
    }
}

fn refusal_is(e: &WeftonError, reason: &str) -> bool {
    e.code == ErrorCode::InvalidInput && e.details.get("reason") == Some(&text(reason))
}

fn key_is(e: &WeftonError, key: &str) -> bool {
    e.details.get("key") == Some(&text(key))
}

#[test]
fn f17_default_limits_empty() {
    assert_eq!(default_limits(), map(vec![]));
}

#[test]
fn second_look_percent_accepts_only_whole_values_in_range() {
    use wefton_policy_rules::policy_limits::second_look_percent_of;
    assert_eq!(second_look_percent_of(&map(vec![])), 0);
    for value in [0, 1, 50, 100] {
        let limits = map(vec![(
            "review",
            map(vec![("second_look_percent", int(value))]),
        )]);
        assert_eq!(accepted(validate_limits(&limits)), limits);
        assert_eq!(second_look_percent_of(&limits), value as u8);
    }
    for value in [int(-1), int(101), float(1.5), text("25")] {
        let limits = map(vec![("review", map(vec![("second_look_percent", value)]))]);
        assert!(refusal_is(
            &refused(validate_limits(&limits)),
            "review_limits_invalid"
        ));
        assert_eq!(second_look_percent_of(&limits), 0);
    }
}

#[test]
fn prompt_profiles_validate_keys_and_values() {
    for profile in ["engineer", "researcher", "dispatcher"] {
        let valid = map(vec![("prompt_profiles", map(vec![("a", text(profile))]))]);
        assert_eq!(accepted(validate_limits(&valid)), valid);
    }
    for value in [
        text("reviewer"),
        map(vec![("", text("engineer"))]),
        map(vec![("a", text("leader"))]),
        map(vec![("a", text("reviewer"))]),
        map(vec![("a", text("foo"))]),
    ] {
        let error = refused(validate_limits(&map(vec![("prompt_profiles", value)])));
        assert!(refusal_is(&error, "prompt_profiles_invalid"));
    }
}

#[test]
fn f17_project_env_max_bases_accepted() {
    let input = map(vec![("project_env", map(vec![("max_bases", int(8))]))]);
    assert_eq!(accepted(validate_limits(&input)), input);
}

#[test]
fn f17_project_env_max_bases_rejected() {
    for value in [int(0), int(9), float(1.5), text("4")] {
        let input = map(vec![("project_env", map(vec![("max_bases", value)]))]);
        let e = refused(validate_limits(&input));
        assert_eq!(e.code, ErrorCode::InvalidInput);
        assert!(e.message.contains("max_bases"), "{}", e.message);
    }
}

#[test]
fn f17_project_env_unknown_field_rejected() {
    let input = map(vec![("project_env", map(vec![("extra", int(1))]))]);
    let e = refused(validate_limits(&input));
    assert_eq!(e.code, ErrorCode::InvalidInput);
    assert!(e.message.contains("max_bases"), "{}", e.message);
}

#[test]
fn f17_retry_reset_wait_validated() {
    let ok = map(vec![(
        "retry",
        map(vec![("max_reset_wait_minutes", int(10))]),
    )]);
    let out = accepted(validate_limits(&ok));
    assert_eq!(
        at(&out, "retry").and_then(|r| at(r, "max_reset_wait_minutes")),
        Some(&int(10))
    );
    let zero = map(vec![(
        "retry",
        map(vec![("max_reset_wait_minutes", int(0))]),
    )]);
    let e = refused(validate_limits(&zero));
    assert_eq!(e.code, ErrorCode::InvalidInput);
    assert!(
        e.message.contains("max_reset_wait_minutes"),
        "{}",
        e.message
    );
}

#[test]
fn f17_shipped_example_accepted() {
    let input = map(vec![
        ("runner", map(vec![("maxConcurrent", int(3))])),
        ("session", map(vec![("stall_minutes", int(8))])),
        (
            "timeouts",
            map(vec![
                ("idleMs", int(600000)),
                ("toolMaxMs", int(3600000)),
                ("totalMs", int(21600000)),
            ]),
        ),
    ]);
    assert_eq!(accepted(validate_limits(&input)), input);
}

#[test]
fn f17_timeouts_stored_as_given() {
    let timeouts = map(vec![
        ("idleMs", int(1000)),
        ("toolMaxMs", int(3600000)),
        ("totalMs", int(86400000)),
        ("firstEventMs", int(3000)),
    ]);
    let out = accepted(validate_limits(&map(vec![("timeouts", timeouts.clone())])));
    assert_eq!(at(&out, "timeouts"), Some(&timeouts));
}

#[test]
fn f17_timeouts_wrong_type_rejected() {
    for value in [
        text("x"),
        map(vec![("idleMs", float(1.5))]),
        map(vec![("totalMs", JsonValue::Null)]),
    ] {
        let e = refused(validate_limits(&map(vec![("timeouts", value)])));
        assert!(refusal_is(&e, "timeouts_invalid"), "{e:?}");
    }
}

#[test]
fn f17_timeouts_unknown_key_rejected() {
    let e = refused(validate_limits(&map(vec![(
        "timeouts",
        map(vec![("other", int(10))]),
    )])));
    assert!(refusal_is(&e, "timeouts_invalid"), "{e:?}");
    assert!(key_is(&e, "other"), "{e:?}");
}

#[test]
fn f17_timeouts_out_of_range_rejected() {
    for (key, value) in [
        ("idleMs", 999),
        ("toolMaxMs", 86400001),
        ("firstEventMs", 999),
        ("firstEventMs", 86400001),
    ] {
        let e = refused(validate_limits(&map(vec![(
            "timeouts",
            map(vec![(key, int(value))]),
        )])));
        assert!(refusal_is(&e, "timeouts_invalid"), "{e:?}");
        assert!(key_is(&e, key), "{e:?}");
    }
    for value in [1000, 86400000] {
        let input = map(vec![("timeouts", map(vec![("idleMs", int(value))]))]);
        assert_eq!(accepted(validate_limits(&input)), input);
    }
}

#[test]
fn f17_steer_block_stored_as_given() {
    let steer = map(vec![
        ("enabled", JsonValue::Bool(false)),
        ("burst", int(3)),
        ("refillPerMinute", int(0)),
        ("maxPerTurn", int(50)),
    ]);
    let out = accepted(validate_limits(&map(vec![("steer", steer.clone())])));
    assert_eq!(at(&out, "steer"), Some(&steer));
    let empty = accepted(validate_limits(&map(vec![("steer", map(vec![]))])));
    assert_eq!(at(&empty, "steer"), Some(&map(vec![])));
}

#[test]
fn f17_steer_wrong_type_rejected() {
    for value in [text("on"), map(vec![("enabled", text("yes"))])] {
        let e = refused(validate_limits(&map(vec![("steer", value)])));
        assert!(refusal_is(&e, "steer_invalid"), "{e:?}");
    }
}

#[test]
fn f17_steer_below_minimum_rejected() {
    for (key, value) in [("burst", 0), ("refillPerMinute", -1), ("maxPerTurn", 0)] {
        let e = refused(validate_limits(&map(vec![(
            "steer",
            map(vec![(key, int(value))]),
        )])));
        assert!(refusal_is(&e, "steer_invalid"), "{e:?}");
    }
}

#[test]
fn f17_steer_non_integer_rejected() {
    let e = refused(validate_limits(&map(vec![(
        "steer",
        map(vec![("burst", float(1.5))]),
    )])));
    assert!(refusal_is(&e, "steer_invalid"), "{e:?}");
}

#[test]
fn f17_steer_above_maximum_rejected() {
    for (key, value) in [
        ("burst", 101),
        ("refillPerMinute", 601),
        ("maxPerTurn", 10001),
    ] {
        let e = refused(validate_limits(&map(vec![(
            "steer",
            map(vec![(key, int(value))]),
        )])));
        assert!(refusal_is(&e, "steer_invalid"), "{e:?}");
    }
    for (key, value) in [
        ("burst", 100),
        ("refillPerMinute", 600),
        ("maxPerTurn", 10000),
    ] {
        let input = map(vec![("steer", map(vec![(key, int(value))]))]);
        assert_eq!(accepted(validate_limits(&input)), input);
    }
}

#[test]
fn f17_unknown_limits_key_named() {
    let e = refused(validate_limits(&map(vec![("nonsense", int(1))])));
    assert!(refusal_is(&e, "limits_invalid"), "{e:?}");
    assert!(key_is(&e, "nonsense"), "{e:?}");
}

#[test]
fn f17_limits_not_an_object_rejected() {
    for value in [text("x"), arr(vec![])] {
        let e = refused(validate_limits(&value));
        assert!(refusal_is(&e, "limits_invalid"), "{e:?}");
    }
}

#[test]
fn f17_runtime_rpm_out_of_range_names_runtime() {
    for value in [0, 10001] {
        let input = map(vec![("runtime_rpm", map(vec![("example.rt", int(value))]))]);
        let e = refused(validate_limits(&input));
        assert!(refusal_is(&e, "runtime_rpm_invalid"), "{e:?}");
        assert_eq!(e.details.get("runtime"), Some(&text("example.rt")));
    }
    for value in [1, 10000] {
        let input = map(vec![("runtime_rpm", map(vec![("example.rt", int(value))]))]);
        assert_eq!(accepted(validate_limits(&input)), input);
    }
}

#[test]
fn f17_retry_out_of_range_names_key() {
    let e = refused(validate_limits(&map(vec![(
        "retry",
        map(vec![("maxAttempts", int(11))]),
    )])));
    assert!(refusal_is(&e, "retry_invalid"), "{e:?}");
    assert!(key_is(&e, "maxAttempts"), "{e:?}");
    let ten = map(vec![("retry", map(vec![("maxAttempts", int(10))]))]);
    assert_eq!(accepted(validate_limits(&ten)), ten);
}

#[test]
fn f17_session_limits_valid() {
    let input = map(vec![
        (
            "max_turn_minutes",
            map(vec![("worker", int(30)), ("reviewer", JsonValue::Null)]),
        ),
        ("stall_minutes", int(5)),
    ]);
    assert_eq!(accepted(validate_session_limits(&input)), input);
}

#[test]
fn f17_session_limits_unknown_key_rejected() {
    let e = refused(validate_session_limits(&map(vec![("nonsense", int(1))])));
    assert!(refusal_is(&e, "session_limits_invalid"), "{e:?}");
}

#[test]
fn f17_session_limits_unknown_role_rejected() {
    let input = map(vec![("max_turn_minutes", map(vec![("intern", int(10))]))]);
    let e = refused(validate_session_limits(&input));
    assert!(refusal_is(&e, "session_limits_invalid"), "{e:?}");
}

#[test]
fn f17_session_limits_non_positive_rejected() {
    for input in [
        map(vec![("stall_minutes", int(0))]),
        map(vec![("max_turn_minutes", map(vec![("worker", int(0))]))]),
    ] {
        let e = refused(validate_session_limits(&input));
        assert!(refusal_is(&e, "session_limits_invalid"), "{e:?}");
    }
    let null_stall = map(vec![("stall_minutes", JsonValue::Null)]);
    assert_eq!(accepted(validate_session_limits(&null_stall)), null_stall);
}

#[test]
fn f17_session_limits_compact_option_is_obsolete() {
    let e = refused(validate_session_limits(&map(vec![(
        "compact_on_new_task",
        text("yes"),
    )])));
    assert!(refusal_is(&e, "session_limits_invalid"), "{e:?}");
}

#[test]
fn f17_turn_limits_configured_role() {
    let limits = map(vec![(
        "session",
        map(vec![
            ("max_turn_minutes", map(vec![("worker", int(30))])),
            ("stall_minutes", int(5)),
        ]),
    )]);
    let got = session_turn_limits_of(&limits, AgentRole::Worker);
    assert_eq!(got.max_turn_ms, Some(1_800_000));
    assert_eq!(got.stall_ms, Some(300_000));
}

#[test]
fn f17_turn_limits_unconfigured_role_none() {
    let limits = map(vec![(
        "session",
        map(vec![
            ("max_turn_minutes", map(vec![("worker", int(30))])),
            ("stall_minutes", int(5)),
        ]),
    )]);
    let reviewer = session_turn_limits_of(&limits, AgentRole::Reviewer);
    assert_eq!(reviewer.max_turn_ms, None);
    assert_eq!(reviewer.stall_ms, Some(300_000));
    let nulled = map(vec![(
        "session",
        map(vec![(
            "max_turn_minutes",
            map(vec![("worker", JsonValue::Null)]),
        )]),
    )]);
    assert_eq!(
        session_turn_limits_of(&nulled, AgentRole::Worker).max_turn_ms,
        None
    );
}

#[test]
fn f17_turn_limits_no_session_section_none() {
    let got = session_turn_limits_of(&map(vec![]), AgentRole::Leader);
    assert_eq!(got.max_turn_ms, None);
    assert_eq!(got.stall_ms, None);
}

#[test]
fn turn_timeouts_keep_valid_overrides_and_omitted_defaults() {
    let limits = map(vec![(
        "timeouts",
        map(vec![
            ("firstEventMs", int(360_000)),
            ("idleMs", int(1_000)),
            ("totalMs", int(86_400_000)),
        ]),
    )]);
    let timeouts = turn_timeouts_of(&validate_limits(&limits).unwrap());
    assert_eq!(timeouts.first_event_ms, 360_000);
    assert_eq!(timeouts.idle_ms, 1_000);
    assert_eq!(timeouts.tool_ms, 3_600_000);
    assert_eq!(timeouts.total_ms, 86_400_000);
    for role in [AgentRole::Worker, AgentRole::Leader, AgentRole::Reviewer] {
        assert_eq!(session_turn_limits_of(&limits, role).max_turn_ms, None);
    }
}

#[test]
fn f17_maintenance_defaults() {
    let expected = map(vec![
        ("interval_hours", int(6)),
        ("reprobe_hours", int(12)),
        ("models", text("dry")),
    ]);
    assert_eq!(maintenance_defaults(), expected);
}

#[test]
fn f17_idle_reminder_defaults() {
    let expected = map(vec![
        ("enabled", JsonValue::Bool(false)),
        ("idle_hours", int(8)),
        ("min_remaining_percent", int(50)),
        ("repeat_hours", int(8)),
        ("runtimes", JsonValue::Null),
        ("notify", arr(vec![text("leader")])),
    ]);
    assert_eq!(idle_reminder_defaults(), expected);
}

#[test]
fn f17_usage_defaults() {
    let expected = map(vec![
        ("check_minutes", int(30)),
        ("step_percent", int(10)),
        ("weekly_step_percent", int(5)),
        ("runtimes", JsonValue::Null),
        ("block_on_exhausted", JsonValue::Bool(true)),
        ("reset_countdown_hours", int(5)),
        ("idle_reminder", idle_reminder_defaults()),
    ]);
    assert_eq!(usage_defaults(), expected);
}

#[test]
fn f17_heartbeat_bounds_accepted() {
    assert_eq!(accepted(validate_heartbeat_limit(&int(0))), int(0));
    assert_eq!(accepted(validate_heartbeat_limit(&int(3600))), int(3600));
}

#[test]
fn f17_heartbeat_out_of_range_rejected() {
    for value in [int(3601), int(-1), float(1.5)] {
        let e = refused(validate_heartbeat_limit(&value));
        assert!(refusal_is(&e, "heartbeat_invalid"), "{e:?}");
    }
}

#[test]
fn review_start_retry_bounds_accepted() {
    for value in [int(1), int(3600), float(2.0)] {
        let input = map(vec![("review", map(vec![("start_retry_s", value)]))]);
        assert_eq!(accepted(validate_limits(&input)), input);
    }
}

#[test]
fn review_start_retry_out_of_range_rejected() {
    for value in [int(0), int(3601), int(-1), float(1.5), text("60")] {
        let input = map(vec![("review", map(vec![("start_retry_s", value)]))]);
        let e = refused(validate_limits(&input));
        assert!(refusal_is(&e, "review_limits_invalid"), "{e:?}");
    }
}

#[test]
fn edge_limits_empty_map_accepted() {
    assert_eq!(accepted(validate_limits(&map(vec![]))), map(vec![]));
}

#[test]
fn edge_limits_blank_runtime_refused() {
    let input = map(vec![("runtime_rpm", map(vec![(" ", int(1))]))]);
    assert!(refusal_is(
        &refused(validate_limits(&input)),
        "runtime_rpm_invalid"
    ));
}

#[test]
fn edge_limits_absent_section_not_stored() {
    let input = map(vec![("retry", map(vec![("maxAttempts", int(3))]))]);
    let out = accepted(validate_limits(&input));
    assert_eq!(out, input);
    assert_eq!(at(&out, "timeouts"), None);
}

#[test]
fn edge_limits_unknown_session_role_refused() {
    let input = map(vec![(
        "session",
        map(vec![("max_turn_minutes", map(vec![("intern", int(5))]))]),
    )]);
    assert!(refusal_is(
        &refused(validate_limits(&input)),
        "session_limits_invalid"
    ));
}

#[test]
fn edge_limits_runtime_rpm_one_below_max_accepted() {
    let input = map(vec![("runtime_rpm", map(vec![("example.rt", int(9999))]))]);
    assert_eq!(accepted(validate_limits(&input)), input);
}

#[test]
fn edge_limits_runtime_rpm_one_above_max_refused() {
    let input = map(vec![("runtime_rpm", map(vec![("example.rt", int(10001))]))]);
    let e = refused(validate_limits(&input));
    assert!(refusal_is(&e, "runtime_rpm_invalid"), "{e:?}");
    assert_eq!(e.details.get("runtime"), Some(&text("example.rt")));
}

#[test]
fn edge_limits_non_ascii_runtime_accepted() {
    let input = map(vec![("runtime_rpm", map(vec![("\u{e9}", int(1))]))]);
    assert_eq!(accepted(validate_limits(&input)), input);
}

#[test]
fn edge_limits_timeouts_one_below_max_accepted() {
    let input = map(vec![("timeouts", map(vec![("idleMs", int(86399999))]))]);
    assert_eq!(accepted(validate_limits(&input)), input);
}

#[test]
fn edge_limits_timeouts_one_above_max_refused() {
    let input = map(vec![("timeouts", map(vec![("idleMs", int(86400001))]))]);
    let e = refused(validate_limits(&input));
    assert!(refusal_is(&e, "timeouts_invalid"), "{e:?}");
    assert!(key_is(&e, "idleMs"), "{e:?}");
}

#[test]
fn edge_limits_steer_burst_min_neighbours_accepted() {
    for value in [1, 2] {
        let input = map(vec![("steer", map(vec![("burst", int(value))]))]);
        assert_eq!(accepted(validate_limits(&input)), input);
    }
}

#[test]
fn edge_limits_steer_burst_one_below_max_accepted() {
    let input = map(vec![("steer", map(vec![("burst", int(99))]))]);
    assert_eq!(accepted(validate_limits(&input)), input);
}

#[test]
fn edge_limits_steer_burst_at_max_accepted() {
    let input = map(vec![("steer", map(vec![("burst", int(100))]))]);
    assert_eq!(accepted(validate_limits(&input)), input);
}

#[test]
fn edge_limits_retry_one_below_max_accepted() {
    let input = map(vec![("retry", map(vec![("maxAttempts", int(9))]))]);
    assert_eq!(accepted(validate_limits(&input)), input);
}

#[test]
fn edge_limits_retry_one_above_max_refused() {
    let input = map(vec![("retry", map(vec![("maxAttempts", int(11))]))]);
    let e = refused(validate_limits(&input));
    assert!(refusal_is(&e, "retry_invalid"), "{e:?}");
    assert!(key_is(&e, "maxAttempts"), "{e:?}");
}

#[test]
fn edge_session_stall_min_neighbours_accepted() {
    for value in [1, 2] {
        let input = map(vec![("stall_minutes", int(value))]);
        assert_eq!(accepted(validate_session_limits(&input)), input);
    }
}

#[test]
fn edge_session_empty_map_accepted() {
    assert_eq!(accepted(validate_session_limits(&map(vec![]))), map(vec![]));
}

#[test]
fn edge_session_blank_role_refused() {
    let input = map(vec![("max_turn_minutes", map(vec![(" ", int(5))]))]);
    assert!(refusal_is(
        &refused(validate_session_limits(&input)),
        "session_limits_invalid"
    ));
}

#[test]
fn edge_session_absent_keys_accepted() {
    let input = map(vec![("stall_minutes", int(5))]);
    assert_eq!(accepted(validate_session_limits(&input)), input);
}

#[test]
fn edge_session_negative_stall_refused() {
    let input = map(vec![("stall_minutes", int(-1))]);
    assert!(refusal_is(
        &refused(validate_session_limits(&input)),
        "session_limits_invalid"
    ));
}

#[test]
fn edge_session_non_ascii_role_refused() {
    let input = map(vec![("max_turn_minutes", map(vec![("\u{e9}", int(5))]))]);
    assert!(refusal_is(
        &refused(validate_session_limits(&input)),
        "session_limits_invalid"
    ));
}

#[test]
fn edge_turn_limits_empty_session_none() {
    let got = session_turn_limits_of(&map(vec![("session", map(vec![]))]), AgentRole::Worker);
    assert_eq!(got.max_turn_ms, None);
    assert_eq!(got.stall_ms, None);
}

#[test]
fn edge_turn_limits_unknown_session_key_ignored() {
    let limits = map(vec![(
        "session",
        map(vec![
            ("other", int(1)),
            ("max_turn_minutes", map(vec![("worker", int(2))])),
        ]),
    )]);
    assert_eq!(
        session_turn_limits_of(&limits, AgentRole::Worker).max_turn_ms,
        Some(120_000)
    );
}

#[test]
fn edge_turn_limits_negative_stall_none() {
    let limits = map(vec![("session", map(vec![("stall_minutes", int(-1))]))]);
    assert_eq!(
        session_turn_limits_of(&limits, AgentRole::Worker).stall_ms,
        None
    );
}

#[test]
fn edge_turn_limits_string_stall_none() {
    let limits = map(vec![("session", map(vec![("stall_minutes", text("5"))]))]);
    assert_eq!(
        session_turn_limits_of(&limits, AgentRole::Worker).stall_ms,
        None
    );
}

#[test]
fn edge_turn_limits_non_ascii_role_ignored() {
    let limits = map(vec![(
        "session",
        map(vec![("max_turn_minutes", map(vec![("\u{e9}", int(5))]))]),
    )]);
    assert_eq!(
        session_turn_limits_of(&limits, AgentRole::Worker).max_turn_ms,
        None
    );
}

#[test]
fn edge_turn_limits_each_role_key() {
    let limits = map(vec![(
        "session",
        map(vec![(
            "max_turn_minutes",
            map(vec![
                ("leader", int(20)),
                ("reviewer", int(5)),
                ("worker", int(45)),
            ]),
        )]),
    )]);
    assert_eq!(
        session_turn_limits_of(&limits, AgentRole::Leader).max_turn_ms,
        Some(1_200_000)
    );
    assert_eq!(
        session_turn_limits_of(&limits, AgentRole::Reviewer).max_turn_ms,
        Some(300_000)
    );
    assert_eq!(
        session_turn_limits_of(&limits, AgentRole::Worker).max_turn_ms,
        Some(2_700_000)
    );
}

#[test]
fn edge_turn_limits_unknown_role_key_ignored() {
    let limits = map(vec![(
        "session",
        map(vec![("max_turn_minutes", map(vec![("intern", int(5))]))]),
    )]);
    assert_eq!(
        session_turn_limits_of(&limits, AgentRole::Worker).max_turn_ms,
        None
    );
}

#[test]
fn edge_heartbeat_3599_accepted() {
    assert_eq!(accepted(validate_heartbeat_limit(&int(3599))), int(3599));
}

#[test]
fn edge_heartbeat_empty_map_refused() {
    assert!(refusal_is(
        &refused(validate_heartbeat_limit(&map(vec![]))),
        "heartbeat_invalid"
    ));
}

#[test]
fn edge_heartbeat_object_refused() {
    assert!(refusal_is(
        &refused(validate_heartbeat_limit(&map(vec![("x", int(1))]))),
        "heartbeat_invalid"
    ));
}

#[test]
fn edge_heartbeat_negative_refused() {
    assert!(refusal_is(
        &refused(validate_heartbeat_limit(&int(-2))),
        "heartbeat_invalid"
    ));
}

#[test]
fn edge_heartbeat_zero_accepted() {
    assert_eq!(accepted(validate_heartbeat_limit(&int(0))), int(0));
}

#[test]
fn edge_limits_non_object_refused() {
    for value in [text(""), int(0), int(-1)] {
        let e = refused(validate_limits(&value));
        assert!(refusal_is(&e, "limits_invalid"), "{e:?}");
    }
}

#[test]
fn edge_turn_limits_non_object_none() {
    for value in [text(""), text("  "), int(0)] {
        let got = session_turn_limits_of(&value, AgentRole::Worker);
        assert_eq!(got.max_turn_ms, None);
        assert_eq!(got.stall_ms, None);
    }
}

#[test]
fn edge_heartbeat_text_refused() {
    for value in [text(""), text(" "), text("60"), text("\u{ff13}")] {
        let e = refused(validate_heartbeat_limit(&value));
        assert!(refusal_is(&e, "heartbeat_invalid"), "{e:?}");
    }
}

#[test]
fn skills_link_top_k_default_is_six() {
    assert_eq!(skills_link_top_k_default(), 6);
    assert_eq!(skills_link_top_k_of(&map(vec![])), 6);
    assert_eq!(skills_link_top_k_of(&text("nope")), 6);
}

#[test]
fn skills_link_top_k_configured_value_is_read() {
    let limits = map(vec![("skills", map(vec![("link_top_k", int(4))]))]);
    assert_eq!(skills_link_top_k_of(&limits), 4);
    let stored = accepted(validate_limits(&limits));
    assert_eq!(skills_link_top_k_of(&stored), 4);
}

/// Projects have stored 9 and 10: they stay valid, and 8 skills are used.
#[test]
fn skills_link_top_k_stored_above_eight_stays_valid() {
    for top in [8, 9, 10] {
        let limits = map(vec![("skills", map(vec![("link_top_k", int(top))]))]);
        assert_eq!(skills_link_top_k_of(&accepted(validate_limits(&limits))), 8);
    }
}

#[test]
fn skills_link_top_k_out_of_range_falls_back_to_default() {
    for top in [int(0), int(11), text("many")] {
        let limits = map(vec![("skills", map(vec![("link_top_k", top)]))]);
        let e = refused(validate_limits(&limits));
        assert!(refusal_is(&e, "skills_invalid"), "{e:?}");
        assert!(key_is(&e, "link_top_k"), "{e:?}");
    }
    for top in [int(0), int(11)] {
        let limits = map(vec![("skills", map(vec![("link_top_k", top)]))]);
        assert_eq!(skills_link_top_k_of(&limits), 6);
    }
}

#[test]
fn skills_unknown_subkey_refused() {
    let limits = map(vec![("skills", map(vec![("links", int(6))]))]);
    let e = refused(validate_limits(&limits));
    assert!(refusal_is(&e, "skills_invalid"), "{e:?}");
    assert!(key_is(&e, "links"), "{e:?}");
}

#[test]
fn edge_session_non_object_refused() {
    for value in [text(""), int(0)] {
        let e = refused(validate_session_limits(&value));
        assert!(refusal_is(&e, "session_limits_invalid"), "{e:?}");
    }
}

#[test]
fn mem_defaults_cover_worker_and_reviewer() {
    use wefton_policy_rules::policy_limits::{
        MEMORY_CEILING_BYTES, MEMORY_FLOOR_BYTES, memory_defaults, memory_effective, memory_of,
        parse_memory_bytes,
    };
    assert_eq!(MEMORY_FLOOR_BYTES, 256 * 1024 * 1024);
    assert_eq!(MEMORY_CEILING_BYTES, 32 * 1024 * 1024 * 1024);
    let defaults = memory_defaults();
    assert_eq!(memory_of(&defaults, "worker"), Some("6g".to_string()));
    assert_eq!(memory_of(&defaults, "engineer"), Some("6g".to_string()));
    assert_eq!(memory_of(&defaults, "researcher"), Some("6g".to_string()));
    assert_eq!(memory_of(&defaults, "reviewer"), Some("2g".to_string()));
    assert_eq!(memory_of(&defaults, "dispatcher"), Some("2g".to_string()));
    assert_eq!(memory_of(&defaults, "intern"), None);
    assert_eq!(
        parse_memory_bytes(&memory_of(&defaults, "worker").unwrap()),
        Some(6 * 1024 * 1024 * 1024)
    );
    assert_eq!(
        parse_memory_bytes(&memory_of(&defaults, "reviewer").unwrap()),
        Some(2 * 1024 * 1024 * 1024)
    );
    assert_eq!(parse_memory_bytes("512m"), Some(512 * 1024 * 1024));
    assert_eq!(parse_memory_bytes("6g"), Some(6 * 1024 * 1024 * 1024));
    let merged = memory_effective(None, false);
    assert_eq!(memory_of(&merged, "worker"), Some("6g".to_string()));
    assert_eq!(memory_of(&merged, "reviewer"), Some("2g".to_string()));
    // A review that may build resolves the worker's budget, so the shown
    // reviewer default is the worker's; a stored reviewer value still wins.
    // memory_of reads a full limits object, so the section is wrapped.
    let builds = memory_effective(None, true);
    assert_eq!(
        memory_of(&map(vec![("memory", builds)]), "reviewer"),
        Some("6g".to_string())
    );
    let stored = memory_effective(Some(&map(vec![("reviewer", text("3g"))])), true);
    assert_eq!(
        memory_of(&map(vec![("memory", stored)]), "reviewer"),
        Some("3g".to_string())
    );
}

#[test]
fn mem_set_and_show_round_trip() {
    let input = map(vec![("memory", map(vec![("worker", text("4g"))]))]);
    let stored = accepted(validate_limits(&input));
    assert_eq!(stored, input);
    use wefton_policy_rules::policy_limits::{memory_of, parse_memory_bytes};
    assert_eq!(memory_of(&stored, "worker"), Some("4g".to_string()));
    assert_eq!(memory_of(&stored, "reviewer"), Some("2g".to_string()));
    assert_eq!(
        parse_memory_bytes(&memory_of(&stored, "worker").unwrap()),
        Some(4 * 1024 * 1024 * 1024)
    );
}

#[test]
fn mem_invalid_shape_refused_bilingual() {
    for value in [
        text("6g"),
        text("huge"),
        int(6),
        map(vec![("worker", text("6x"))]),
        map(vec![("worker", text("0g"))]),
        map(vec![("worker", text("64g"))]),
        map(vec![("worker", text("128m"))]),
        map(vec![("worker", text("33g"))]),
    ] {
        let e = refused(validate_limits(&map(vec![("memory", value)])));
        assert!(refusal_is(&e, "memory_invalid"), "{e:?}");
        assert!(e.message.contains("256m"), "{}", e.message);
        assert!(e.message.contains("必須"), "{}", e.message);
    }
    let unknown = refused(validate_limits(&map(vec![(
        "memory",
        map(vec![("boss", text("6g"))]),
    )])));
    assert!(refusal_is(&unknown, "memory_invalid"), "{unknown:?}");
    assert!(unknown.message.contains("已知設定"), "{}", unknown.message);
    assert_eq!(
        unknown.details.get("key"),
        Some(&text("boss")),
        "{unknown:?}"
    );
    for value in ["256m", "512m", "2g", "6g", "8g", "32g"] {
        let input = map(vec![("memory", map(vec![("worker", text(value))]))]);
        assert_eq!(accepted(validate_limits(&input)), input);
    }
    let both = map(vec![(
        "memory",
        map(vec![("worker", text("8g")), ("reviewer", text("4g"))]),
    )]);
    assert_eq!(accepted(validate_limits(&both)), both);
}

#[test]
fn disk_defaults_cover_worker_and_reviewer() {
    use wefton_policy_rules::policy_limits::{
        DISK_CEILING_BYTES, DISK_FLOOR_BYTES, disk_defaults, disk_effective, disk_of,
        parse_memory_bytes,
    };
    assert_eq!(DISK_FLOOR_BYTES, 1024 * 1024 * 1024);
    assert_eq!(DISK_CEILING_BYTES, 1024 * 1024 * 1024 * 1024);
    let defaults = disk_defaults();
    assert_eq!(disk_of(&defaults, "worker"), Some("8g".to_string()));
    assert_eq!(disk_of(&defaults, "engineer"), Some("8g".to_string()));
    assert_eq!(disk_of(&defaults, "researcher"), Some("8g".to_string()));
    assert_eq!(disk_of(&defaults, "reviewer"), Some("8g".to_string()));
    assert_eq!(disk_of(&defaults, "dispatcher"), Some("8g".to_string()));
    assert_eq!(disk_of(&defaults, "intern"), None);
    assert_eq!(
        parse_memory_bytes(&disk_of(&defaults, "worker").unwrap()),
        Some(8 * 1024 * 1024 * 1024)
    );
    let merged = disk_effective(None);
    assert_eq!(disk_of(&merged, "reviewer"), Some("8g".to_string()));
}

#[test]
fn disk_set_and_show_round_trip() {
    let input = map(vec![("disk", map(vec![("worker", text("16g"))]))]);
    let stored = accepted(validate_limits(&input));
    assert_eq!(stored, input);
    use wefton_policy_rules::policy_limits::{disk_of, parse_memory_bytes};
    assert_eq!(disk_of(&stored, "worker"), Some("16g".to_string()));
    assert_eq!(disk_of(&stored, "reviewer"), Some("8g".to_string()));
    assert_eq!(
        parse_memory_bytes(&disk_of(&stored, "worker").unwrap()),
        Some(16 * 1024 * 1024 * 1024)
    );
}

#[test]
fn cpu_keys_accept_cores_and_halves() {
    use wefton_policy_rules::policy_limits::{cpu_default_cores, cpu_effective};
    for (key, value) in [
        ("worker", int(6)),
        ("reviewer", float(1.5)),
        ("check", text("2")),
        ("worker", float(0.5)),
        ("reviewer", int(64)),
    ] {
        let input = map(vec![("cpu", map(vec![(key, value)]))]);
        assert_eq!(accepted(validate_limits(&input)), input);
    }
    // Show merges stored values over the machine defaults: 26 threads,
    // 2 allowed agents, so the worker defaults to 8 and the check to 4.
    assert_eq!(cpu_default_cores(26, 2, "worker"), 8.0);
    assert_eq!(cpu_default_cores(26, 2, "reviewer"), 4.0);
    assert_eq!(cpu_default_cores(26, 2, "check"), 4.0);
    assert_eq!(cpu_default_cores(26, 8, "worker"), 3.0);
    assert_eq!(cpu_default_cores(26, 8, "reviewer"), 1.5);
    // The pool rides along: the stored total, else the computed pool.
    let threads = wefton_policy_rules::policy_limits::cpu_threads();
    let pool = cpu_effective(None, threads, 8);
    assert_eq!(
        at(&pool, "total"),
        Some(&wefton_policy_rules::policy_limits::cores_json(
            wefton_policy_rules::policy_limits::cpu_machine_pool_cores(threads)
        ))
    );
    let total = cpu_effective(Some(&map(vec![("total", int(2))])), threads, 8);
    assert_eq!(at(&total, "total"), Some(&int(2)));
    let shown = cpu_effective(Some(&map(vec![("worker", int(6))])), 26, 2);
    assert_eq!(at(&shown, "worker"), Some(&int(6)));
    // A check without a value of its own takes the worker's, as the next
    // launch does; its own value wins.
    assert_eq!(at(&shown, "check"), Some(&int(6)));
    let own = map(vec![("worker", int(6)), ("check", int(1))]);
    let shown = cpu_effective(Some(&own), 26, 2);
    assert_eq!(at(&shown, "check"), Some(&int(1)));
}

#[test]
fn cpu_total_key_accepts_threads_and_refuses_the_rest() {
    use wefton_policy_rules::policy_limits::cpu_threads;
    let threads = cpu_threads();
    for value in [int(1), int(threads.max(1) as i64), float(1.5)] {
        let input = map(vec![("cpu", map(vec![("total", value)]))]);
        assert_eq!(accepted(validate_limits(&input)), input);
    }
    for value in [
        int(0),
        float(0.5),
        float(1.25),
        int(threads.max(1) as i64 + 1),
    ] {
        let e = refused(validate_limits(&map(vec![(
            "cpu",
            map(vec![("total", value)]),
        )])));
        assert!(refusal_is(&e, "cpu_invalid"), "{e:?}");
        assert!(
            e.message.contains("policy.limits.cpu.total"),
            "{}",
            e.message
        );
        assert!(e.message.contains("必須"), "{}", e.message);
    }
}

#[test]
fn cpu_invalid_shape_refused_bilingual() {
    for value in [
        text("6x"),
        text("six"),
        int(0),
        float(0.25),
        float(6.25),
        int(65),
        arr(vec![int(6)]),
    ] {
        let e = refused(validate_limits(&map(vec![(
            "cpu",
            map(vec![("worker", value)]),
        )])));
        assert!(refusal_is(&e, "cpu_invalid"), "{e:?}");
        assert!(e.message.contains("policy.limits.cpu"), "{}", e.message);
        assert!(e.message.contains("必須"), "{}", e.message);
    }
    let unknown = refused(validate_limits(&map(vec![(
        "cpu",
        map(vec![("boss", int(6))]),
    )])));
    assert!(refusal_is(&unknown, "cpu_invalid"), "{unknown:?}");
    assert!(unknown.message.contains("已知設定"), "{}", unknown.message);
}

#[test]
fn entries_keys_accept_counts() {
    use wefton_policy_rules::policy_limits::entries_effective;
    for (key, value) in [
        ("worker", int(5000)),
        ("reviewer", text("2000000")),
        ("worker", int(1000)),
        ("reviewer", int(100000000)),
    ] {
        let input = map(vec![("entries", map(vec![(key, value)]))]);
        assert_eq!(accepted(validate_limits(&input)), input);
    }
    let shown = entries_effective(Some(&map(vec![("worker", int(5000))])));
    assert_eq!(at(&shown, "worker"), Some(&int(5000)));
    assert_eq!(
        at(&shown, "reviewer"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(2000000)))
    );
}

#[test]
fn entries_invalid_shape_refused_bilingual() {
    for value in [
        text("2M"),
        text("many"),
        int(999),
        int(100000001),
        float(1.5),
        arr(vec![int(6)]),
    ] {
        let e = refused(validate_limits(&map(vec![(
            "entries",
            map(vec![("worker", value)]),
        )])));
        assert!(refusal_is(&e, "entries_invalid"), "{e:?}");
        assert!(e.message.contains("policy.limits.entries"), "{}", e.message);
        assert!(e.message.contains("必須"), "{}", e.message);
    }
    let unknown = refused(validate_limits(&map(vec![(
        "entries",
        map(vec![("boss", int(6))]),
    )])));
    assert!(refusal_is(&unknown, "entries_invalid"), "{unknown:?}");
    assert!(unknown.message.contains("已知設定"), "{}", unknown.message);
}

#[test]
fn disk_invalid_shape_refused_bilingual() {
    for value in [
        text("8g"),
        text("huge"),
        int(8),
        map(vec![("worker", text("8x"))]),
        map(vec![("worker", text("0g"))]),
        map(vec![("worker", text("512m"))]),
        map(vec![("worker", text("2048g"))]),
    ] {
        let e = refused(validate_limits(&map(vec![("disk", value)])));
        assert!(refusal_is(&e, "disk_invalid"), "{e:?}");
        assert!(e.message.contains("policy.limits.disk"), "{}", e.message);
        assert!(e.message.contains("必須"), "{}", e.message);
    }
    let unknown = refused(validate_limits(&map(vec![(
        "disk",
        map(vec![("boss", text("8g"))]),
    )])));
    assert!(refusal_is(&unknown, "disk_invalid"), "{unknown:?}");
    assert!(unknown.message.contains("已知設定"), "{}", unknown.message);
    for value in ["1g", "8g", "16g", "1024g"] {
        let input = map(vec![("disk", map(vec![("worker", text(value))]))]);
        assert_eq!(accepted(validate_limits(&input)), input);
    }
}

#[test]
fn cargo_home_shape_refused_bilingual() {
    use wefton_policy_rules::policy_limits::{CARGO_HOME_CEILING_BYTES, CARGO_HOME_FLOOR_BYTES};
    assert_eq!(CARGO_HOME_FLOOR_BYTES, 256 * 1024 * 1024);
    assert_eq!(CARGO_HOME_CEILING_BYTES, 32 * 1024 * 1024 * 1024);
    for value in [
        text("2g"),
        text("huge"),
        int(8),
        map(vec![("worker", text("8x"))]),
        map(vec![("worker", text("0g"))]),
        map(vec![("worker", text("128m"))]),
        map(vec![("worker", text("64g"))]),
    ] {
        let e = refused(validate_limits(&map(vec![("cargo_home", value)])));
        assert!(refusal_is(&e, "cargo_home_invalid"), "{e:?}");
        assert!(
            e.message.contains("policy.limits.cargo_home"),
            "{}",
            e.message
        );
        assert!(e.message.contains("必須"), "{}", e.message);
    }
    let unknown = refused(validate_limits(&map(vec![(
        "cargo_home",
        map(vec![("boss", text("2g"))]),
    )])));
    assert!(refusal_is(&unknown, "cargo_home_invalid"), "{unknown:?}");
    assert!(unknown.message.contains("已知設定"), "{}", unknown.message);
    for value in ["256m", "512m", "2g", "32g"] {
        let input = map(vec![("cargo_home", map(vec![("worker", text(value))]))]);
        assert_eq!(accepted(validate_limits(&input)), input);
    }
}

#[test]
fn runner_idle_exit_minutes_range_kept_and_stay_resident_accepted() {
    let input = map(vec![(
        "runner",
        map(vec![
            ("idle_exit_minutes", int(10)),
            ("stay_resident", JsonValue::Bool(true)),
        ]),
    )]);
    assert_eq!(accepted(validate_limits(&input)), input);
    for minutes in [1, 1440] {
        let input = map(vec![(
            "runner",
            map(vec![("idle_exit_minutes", int(minutes))]),
        )]);
        assert_eq!(accepted(validate_limits(&input)), input);
    }
    for minutes in [0, 1441] {
        let e = refused(validate_limits(&map(vec![(
            "runner",
            map(vec![("idle_exit_minutes", int(minutes))]),
        )])));
        assert!(refusal_is(&e, "runner_invalid"), "{e:?}");
        assert!(key_is(&e, "idle_exit_minutes"), "{e:?}");
    }
    let e = refused(validate_limits(&map(vec![(
        "runner",
        map(vec![("stay_resident", text("yes"))]),
    )])));
    assert!(refusal_is(&e, "runner_invalid"), "{e:?}");
    assert!(key_is(&e, "stay_resident"), "{e:?}");
}

#[test]
fn runner_memory_floor_mb_range_accepted() {
    for mb in [0, 2048, 1_048_576] {
        let input = map(vec![("runner", map(vec![("memory_floor_mb", int(mb))]))]);
        assert_eq!(accepted(validate_limits(&input)), input);
    }
    for mb in [-1, 1_048_577] {
        let e = refused(validate_limits(&map(vec![(
            "runner",
            map(vec![("memory_floor_mb", int(mb))]),
        )])));
        assert!(refusal_is(&e, "runner_invalid"), "{e:?}");
        assert!(key_is(&e, "memory_floor_mb"), "{e:?}");
    }
}

#[test]
fn library_model_turns_per_run_bounds() {
    for turns in [0, 20, 1000] {
        let input = map(vec![(
            "library",
            map(vec![("model_turns_per_run", int(turns))]),
        )]);
        assert_eq!(accepted(validate_limits(&input)), input);
    }
    for turns in [int(-1), int(1001), float(2.5), text("many")] {
        let e = refused(validate_limits(&map(vec![(
            "library",
            map(vec![("model_turns_per_run", turns)]),
        )])));
        assert!(refusal_is(&e, "library_limits_invalid"), "{e:?}");
        assert!(key_is(&e, "model_turns_per_run"), "{e:?}");
    }
    let e = refused(validate_limits(&map(vec![(
        "library",
        map(vec![("other", int(1))]),
    )])));
    assert!(refusal_is(&e, "library_limits_invalid"), "{e:?}");
    assert!(key_is(&e, "other"), "{e:?}");
}
