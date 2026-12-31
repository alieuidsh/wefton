use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_policy_rules::policy_limits::validate_limits;

fn object(key: &str, value: JsonValue) -> JsonValue {
    JsonValue::Object([(key.to_string(), value)].into_iter().collect())
}

fn input(key: &str, value: JsonValue) -> JsonValue {
    object("routing", object(key, value))
}

fn number(n: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(n))
}

fn refused(input: &JsonValue, key: &str, message: &str) -> bool {
    let Err(error) = validate_limits(input) else {
        return false;
    };
    error.code == ErrorCode::InvalidInput
        && error.details.get("reason") == Some(&JsonValue::String("limits_invalid".to_string()))
        && error.details.get("key") == Some(&JsonValue::String(key.to_string()))
        && error.message == message
}

#[test]
fn edge_whitespace() {
    let input = input("handback_after", JsonValue::String(" ".to_string()));
    assert!(refused(
        &input,
        "routing.handback_after",
        "policy.limits.routing.handback_after must be a whole number from 2 to 5",
    ));
}

#[test]
fn r1b_edge_zero() {
    let input = input("handback_after", number(0));
    assert!(refused(
        &input,
        "routing.handback_after",
        "policy.limits.routing.handback_after must be a whole number from 2 to 5",
    ));
}

#[test]
fn r1b_edge_null() {
    let input = input("handback_after", JsonValue::Null);
    assert!(refused(
        &input,
        "routing.handback_after",
        "policy.limits.routing.handback_after must be a whole number from 2 to 5",
    ));
}

#[test]
fn r1b_edge_negative() {
    let input = input("handback_after", number(-1));
    assert!(refused(
        &input,
        "routing.handback_after",
        "policy.limits.routing.handback_after must be a whole number from 2 to 5",
    ));
}

#[test]
fn r1b_edge_huge() {
    let input = input(
        "handback_after",
        JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
    );
    assert!(refused(
        &input,
        "routing.handback_after",
        "policy.limits.routing.handback_after must be a whole number from 2 to 5",
    ));
}

#[test]
fn r1b_edge_bound_below() {
    let input = input("handback_after", number(1));
    assert!(refused(
        &input,
        "routing.handback_after",
        "policy.limits.routing.handback_after must be a whole number from 2 to 5",
    ));
}

#[test]
fn r1b_edge_bound_at() {
    let input = input("handback_after", number(2));
    let output = validate_limits(&input).expect("valid edge input");
    assert!(output == input, "edge input remains unchanged");
}

#[test]
fn r1b_edge_bound_above() {
    let input = input("handback_after", number(3));
    let output = validate_limits(&input).expect("valid edge input");
    assert!(output == input, "edge input remains unchanged");
}

#[test]
fn r1b_edge_fraction() {
    let input = input("handback_after", JsonValue::Number(JsonNumber::Float(2.5)));
    assert!(refused(
        &input,
        "routing.handback_after",
        "policy.limits.routing.handback_after must be a whole number from 2 to 5",
    ));
}

#[test]
fn edge_wrong_shape() {
    let input = input("handback_after", object("x", number(1)));
    assert!(refused(
        &input,
        "routing.handback_after",
        "policy.limits.routing.handback_after must be a whole number from 2 to 5",
    ));
}

#[test]
fn edge_unicode() {
    let input = input("å", JsonValue::Bool(true));
    assert!(refused(
        &input,
        "routing.å",
        "policy.limits.routing.å is not a known setting",
    ));
}

#[test]
fn edge_unknown() {
    let input = input("unknown", JsonValue::Bool(true));
    assert!(refused(
        &input,
        "routing.unknown",
        "policy.limits.routing.unknown is not a known setting",
    ));
}

#[test]
fn edge_section_null() {
    let input = object("routing", JsonValue::Null);
    assert!(refused(
        &input,
        "routing",
        "policy.limits.routing must be an object",
    ));
}
