use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_policy_rules::policy_limits::{usage_defaults, validate_limits};

fn int(value: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(value))
}

fn object(key: &str, value: JsonValue) -> JsonValue {
    JsonValue::Object([(key.to_string(), value)].into_iter().collect())
}

fn usage(key: &str, value: i64) -> JsonValue {
    object("usage", object(key, int(value)))
}

#[test]
fn e_cd2_1_weekly_step_default_is_5() {
    let JsonValue::Object(defaults) = usage_defaults() else {
        panic!("usage defaults must be an object");
    };
    assert_eq!(defaults.get("weekly_step_percent"), Some(&int(5)));
    assert_eq!(defaults.get("step_percent"), Some(&int(10)));
}

#[test]
fn e_cd2_1_weekly_step_bounds() {
    for value in [0, 51] {
        let weekly = validate_limits(&usage("weekly_step_percent", value)).unwrap_err();
        let ordinary = validate_limits(&usage("step_percent", value)).unwrap_err();
        assert_eq!(weekly.code, ErrorCode::InvalidInput);
        assert_eq!(weekly.code, ordinary.code);
        assert_eq!(weekly.details.get("reason"), ordinary.details.get("reason"));
        assert_eq!(
            weekly.details.get("key"),
            Some(&JsonValue::String("weekly_step_percent".into()))
        );
        assert_eq!(
            ordinary.details.get("key"),
            Some(&JsonValue::String("step_percent".into()))
        );
    }
    for value in [1, 5, 50] {
        let input = usage("weekly_step_percent", value);
        assert_eq!(validate_limits(&input).unwrap(), input);
    }
}

#[test]
fn e_cd2_1_unknown_usage_key_still_refused() {
    let error = validate_limits(&usage("unrelated_key", 5)).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("usage_limits_invalid".into()))
    );
    assert_eq!(
        error.details.get("key"),
        Some(&JsonValue::String("unrelated_key".into()))
    );
}
