//! ACCEPTANCE:
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_policy_rules::policy_limits::{
    TOKENSAVE_COST_SCORING_DEFAULT, TOKENSAVE_PREFIX_GUARD_DEFAULT, TOKENSAVE_PRUNING_DEFAULT,
    default_limits, tokensave_defaults, validate_limits,
};

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn map(pairs: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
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

fn refused_limits_invalid_naming(input: &JsonValue, key: &str) {
    let e = refused(validate_limits(input));
    assert_eq!(e.code, ErrorCode::InvalidInput, "{e:?}");
    assert_eq!(
        e.details.get("reason"),
        Some(&text("limits_invalid")),
        "{e:?}"
    );
    assert!(
        e.message.contains(key),
        "message {:?} must name {key}",
        e.message
    );
}

#[test]
fn tokensave_every_valid_combination_accepted_and_stored_unchanged() {
    let mut count = 0;
    for cost_scoring in ["enabled", "disabled"] {
        for prefix_guard in ["enforce", "warn", "off"] {
            for pruning in ["off", "role-scoped"] {
                count += 1;
                let input = map(vec![(
                    "tokensave",
                    map(vec![
                        ("cost_scoring", text(cost_scoring)),
                        ("prefix_guard", text(prefix_guard)),
                        ("pruning", text(pruning)),
                    ]),
                )]);
                assert_eq!(accepted(validate_limits(&input)), input);
            }
        }
    }
    assert_eq!(count, 12);
}

#[test]
fn tokensave_partial_members_accepted_and_stored_unchanged() {
    for (key, value) in [
        ("cost_scoring", "enabled"),
        ("prefix_guard", "warn"),
        ("pruning", "role-scoped"),
    ] {
        let input = map(vec![("tokensave", map(vec![(key, text(value))]))]);
        assert_eq!(accepted(validate_limits(&input)), input);
    }
    let empty = map(vec![("tokensave", map(vec![]))]);
    assert_eq!(accepted(validate_limits(&empty)), empty);
}

#[test]
fn tokensave_unknown_member_refused() {
    let input = map(vec![("tokensave", map(vec![("foo", text("enabled"))]))]);
    refused_limits_invalid_naming(&input, "foo");
}

#[test]
fn tokensave_wrong_type_refused() {
    let input = map(vec![(
        "tokensave",
        map(vec![("cost_scoring", JsonValue::Bool(true))]),
    )]);
    refused_limits_invalid_naming(&input, "cost_scoring");
}

#[test]
fn tokensave_wrong_value_refused() {
    let input = map(vec![("tokensave", map(vec![("pruning", text("all"))]))]);
    refused_limits_invalid_naming(&input, "pruning");
}

#[test]
fn tokensave_not_an_object_refused() {
    for value in [text("enabled"), JsonValue::Bool(true), JsonValue::Null] {
        let input = map(vec![("tokensave", value)]);
        refused_limits_invalid_naming(&input, "tokensave");
    }
}

#[test]
fn tokensave_empty_string_value_refused() {
    let input = map(vec![("tokensave", map(vec![("prefix_guard", text(""))]))]);
    refused_limits_invalid_naming(&input, "prefix_guard");
}

#[test]
fn tokensave_wrong_case_refused() {
    let input = map(vec![(
        "tokensave",
        map(vec![("cost_scoring", text("Enabled"))]),
    )]);
    refused_limits_invalid_naming(&input, "cost_scoring");
}

#[test]
fn tokensave_absent_validates_exactly_as_before() {
    let empty = map(vec![]);
    assert_eq!(accepted(validate_limits(&empty)), empty);
    let input = map(vec![(
        "retry",
        map(vec![(
            "maxAttempts",
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(3)),
        )]),
    )]);
    let stored = accepted(validate_limits(&input));
    assert_eq!(stored, input);
    assert_eq!(at(&stored, "tokensave"), None);
    assert_eq!(at(&default_limits(), "tokensave"), None);
}

#[test]
fn tokensave_defaults_exposed_in_one_place() {
    assert_eq!(TOKENSAVE_COST_SCORING_DEFAULT, "enabled");
    assert_eq!(TOKENSAVE_PREFIX_GUARD_DEFAULT, "enforce");
    assert_eq!(TOKENSAVE_PRUNING_DEFAULT, "role-scoped");
    assert_eq!(
        tokensave_defaults(),
        map(vec![
            ("cost_scoring", text(TOKENSAVE_COST_SCORING_DEFAULT)),
            ("prefix_guard", text(TOKENSAVE_PREFIX_GUARD_DEFAULT)),
            ("pruning", text(TOKENSAVE_PRUNING_DEFAULT)),
        ])
    );
}
