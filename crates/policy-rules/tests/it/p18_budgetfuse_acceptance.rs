//! ACCEPTANCE:

use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_policy_rules::policy_limits::validate_limits;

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

fn key_is(e: &WeftonError, key: &str) -> bool {
    e.details.get("key") == Some(&text(key))
}

fn limits_with(section: JsonValue) -> JsonValue {
    map(vec![("task_budget", section)])
}

#[test]
fn task_budget_accepts_explicit_caps_and_omitted_fields() {
    for members in [
        vec![("max_model_calls", int(2)), ("max_tokens", int(100))],
        vec![("max_model_calls", int(2))],
        vec![("max_tokens", int(100))],
        vec![],
    ] {
        let section = JsonValue::Object(
            members
                .iter()
                .map(|(key, value)| (key.to_string(), value.clone()))
                .collect::<BTreeMap<_, _>>(),
        );
        let input = limits_with(section.clone());
        let out = accepted(validate_limits(&input));
        assert_eq!(at(&out, "task_budget"), Some(&section));
    }
    let without = accepted(validate_limits(&map(vec![])));
    assert_eq!(at(&without, "task_budget"), None);
}

#[test]
fn task_budget_refuses_typo_by_nested_key() {
    let input = limits_with(map(vec![("max_model_call", int(2))]));
    let e = refused(validate_limits(&input));
    assert_eq!(e.code, ErrorCode::InvalidInput);
    assert!(key_is(&e, "max_model_call"), "{e:?}");
    assert!(
        e.message
            .contains("policy.limits.task_budget.max_model_call"),
        "{}",
        e.message
    );
}

#[test]
fn task_budget_refuses_invalid_cap_values() {
    for member in ["max_model_calls", "max_tokens"] {
        for bad in [
            int(-1),
            float(1.5),
            text("2"),
            JsonValue::Null,
            JsonValue::Number(JsonNumber::Unsigned(9_007_199_254_740_992)),
            float(9_007_199_254_740_992.0),
        ] {
            let input = limits_with(map(vec![(member, bad)]));
            let e = refused(validate_limits(&input));
            assert_eq!(e.code, ErrorCode::InvalidInput, "{member}: {e:?}");
            assert!(key_is(&e, member), "{member}: {e:?}");
            assert!(
                e.message
                    .contains(&format!("policy.limits.task_budget.{member}")),
                "{member}: {}",
                e.message
            );
        }
    }
}

#[test]
fn task_budget_refuses_non_object_section() {
    for section in [text("2"), JsonValue::Null] {
        let e = refused(validate_limits(&limits_with(section)));
        assert_eq!(e.code, ErrorCode::InvalidInput);
        assert!(
            e.message.contains("policy.limits.task_budget"),
            "{}",
            e.message
        );
    }
}
