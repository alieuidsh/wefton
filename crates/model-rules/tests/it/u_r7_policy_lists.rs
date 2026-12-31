use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_model_rules::model_policy::{ModelPolicy, decode_model_policy, validate_model_policy};

fn json(value: serde_json::Value) -> JsonValue {
    match value {
        serde_json::Value::Null => JsonValue::Null,
        serde_json::Value::Bool(v) => JsonValue::Bool(v),
        serde_json::Value::Number(v) => {
            JsonValue::Number(JsonNumber::Unsigned(v.as_u64().unwrap()))
        }
        serde_json::Value::String(v) => JsonValue::String(v),
        serde_json::Value::Array(v) => JsonValue::Array(v.into_iter().map(json).collect()),
        serde_json::Value::Object(v) => {
            JsonValue::Object(v.into_iter().map(|(k, v)| (k, json(v))).collect())
        }
    }
}

fn base() -> serde_json::Value {
    serde_json::json!({
        "catalog": [
            {"cli": "r1", "model": "m/x", "efforts": ["high"]},
            {"cli": "r2", "model": "y", "efforts": ["high"]}
        ],
        "assignments": {"leader": null},
        "revision": 1
    })
}

fn decode(value: serde_json::Value) -> Result<ModelPolicy, WeftonError> {
    decode_model_policy(&json(value))
}

fn valid(key: &str) -> serde_json::Value {
    let mut value = base();
    value[key] = serde_json::json!(["r2/y"]);
    value
}

fn error_matches(error: WeftonError, key: &str) -> bool {
    error.code == ErrorCode::InvalidInput
        && error.details.get("reason") == Some(&JsonValue::String("limits_invalid".into()))
        && error.details.get("key") == Some(&JsonValue::String(key.into()))
}

#[test]
fn absent_lists() {
    let policy = decode(base()).unwrap();
    assert_eq!(policy.allowed_models, Vec::<String>::new());
    assert_eq!(policy.denied_models, Vec::<String>::new());
    assert_eq!(policy.revision, 1);
    assert_eq!(policy.catalog[0].cli, "r1");
    assert_eq!(policy.catalog[0].model, "m/x");
    assert_eq!(policy.assignments.leader, None);
    assert_eq!(policy.leader_agent_id, None);
    assert_eq!(policy.agent_overrides, Default::default());
    assert_eq!(policy.task_tier_map, None);
}

#[test]
fn empty_lists() {
    let mut value = base();
    value["allowed_models"] = serde_json::json!([]);
    value["denied_models"] = serde_json::json!([]);
    let policy = decode(value).unwrap();
    assert_eq!(policy.allowed_models, Vec::<String>::new());
    assert_eq!(policy.denied_models, Vec::<String>::new());
}

#[test]
fn valid_lists() {
    let mut value = base();
    value["allowed_models"] = serde_json::json!(["r1/m/x", "r2/y"]);
    value["denied_models"] = serde_json::json!(["r1/m/x", "r9/z"]);
    let policy = decode(value).unwrap();
    assert_eq!(policy.allowed_models, vec!["r1/m/x", "r2/y"]);
    assert_eq!(policy.denied_models, vec!["r1/m/x", "r9/z"]);
    assert_eq!(validate_model_policy(&policy), Ok(()));
}

#[test]
fn allowed_control() {
    let policy = decode(valid("allowed_models")).unwrap();
    assert_eq!(policy.allowed_models, vec!["r2/y"]);
    assert_eq!(validate_model_policy(&policy), Ok(()));
}

#[test]
fn model_list_edge_cases() {
    for (name, key, entries, message) in [
        (
            "allowed_null",
            "allowed_models",
            serde_json::json!(null),
            "null",
        ),
        (
            "allowed_object",
            "allowed_models",
            serde_json::json!({}),
            "object",
        ),
        (
            "allowed_number",
            "allowed_models",
            serde_json::json!([1]),
            "number",
        ),
        (
            "allowed_empty",
            "allowed_models",
            serde_json::json!([""]),
            "empty",
        ),
        (
            "allowed_no_slash",
            "allowed_models",
            serde_json::json!(["r1"]),
            "no_slash",
        ),
        (
            "allowed_empty_runtime",
            "allowed_models",
            serde_json::json!(["/y"]),
            "empty_runtime",
        ),
        (
            "allowed_empty_model",
            "allowed_models",
            serde_json::json!(["r1/"]),
            "empty_model",
        ),
        (
            "allowed_leading_space",
            "allowed_models",
            serde_json::json!([" r1/y"]),
            "leading_space",
        ),
        (
            "allowed_trailing_space",
            "allowed_models",
            serde_json::json!(["r2/y "]),
            "trailing_space",
        ),
        (
            "allowed_model_wildcard",
            "allowed_models",
            serde_json::json!(["r1/*"]),
            "model_wildcard",
        ),
        (
            "allowed_runtime_wildcard",
            "allowed_models",
            serde_json::json!(["*/y"]),
            "runtime_wildcard",
        ),
        (
            "allowed_duplicate",
            "allowed_models",
            serde_json::json!(["r2/y", "r2/y"]),
            "duplicate",
        ),
        (
            "denied_null",
            "denied_models",
            serde_json::json!(null),
            "null",
        ),
        (
            "denied_object",
            "denied_models",
            serde_json::json!({}),
            "object",
        ),
        (
            "denied_number",
            "denied_models",
            serde_json::json!([1]),
            "number",
        ),
        (
            "denied_empty",
            "denied_models",
            serde_json::json!([""]),
            "empty",
        ),
        (
            "denied_no_slash",
            "denied_models",
            serde_json::json!(["r1"]),
            "no_slash",
        ),
        (
            "denied_empty_runtime",
            "denied_models",
            serde_json::json!(["/y"]),
            "empty_runtime",
        ),
        (
            "denied_empty_model",
            "denied_models",
            serde_json::json!(["r1/"]),
            "empty_model",
        ),
        (
            "denied_leading_space",
            "denied_models",
            serde_json::json!([" r1/y"]),
            "leading_space",
        ),
        (
            "denied_trailing_space",
            "denied_models",
            serde_json::json!(["r2/y "]),
            "trailing_space",
        ),
        (
            "denied_model_wildcard",
            "denied_models",
            serde_json::json!(["r1/*"]),
            "model_wildcard",
        ),
        (
            "denied_runtime_wildcard",
            "denied_models",
            serde_json::json!(["*/y"]),
            "runtime_wildcard",
        ),
        (
            "denied_duplicate",
            "denied_models",
            serde_json::json!(["r2/y", "r2/y"]),
            "duplicate",
        ),
        (
            "decode_wrong_shape",
            "denied_models",
            serde_json::json!(true),
            "boolean list",
        ),
        (
            "decode_duplicate_class",
            "denied_models",
            serde_json::json!(["r2/y", "r2/y"]),
            "duplicate",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        let mut value = valid(key);
        value[key] = entries;
        let error = decode(value).unwrap_err();
        assert!(error_matches(error, key), "case {name}: {message}");
    }
}

#[test]
fn allowed_case() {
    let mut value = valid("allowed_models");
    value["allowed_models"] = serde_json::json!(["R2/y"]);
    let policy = decode(value).unwrap();
    assert_eq!(policy.allowed_models, vec!["R2/y"]);
    let error = validate_model_policy(&policy).unwrap_err();
    assert!(error_matches(error, "allowed_models"), "case");
}

#[test]
fn denied_control() {
    let policy = decode(valid("denied_models")).unwrap();
    assert_eq!(policy.denied_models, vec!["r2/y"]);
    assert_eq!(validate_model_policy(&policy), Ok(()));
}

#[test]
fn denied_case() {
    let mut value = valid("denied_models");
    value["denied_models"] = serde_json::json!(["R2/y"]);
    let policy = decode(value).unwrap();
    assert_eq!(policy.denied_models, vec!["R2/y"]);
    let error = validate_model_policy(&policy).unwrap_err();
    assert!(error_matches(error, "denied_models"), "case");
}

#[test]
fn both_faulty() {
    let mut value = base();
    value["allowed_models"] = serde_json::json!([""]);
    value["denied_models"] = serde_json::json!([""]);
    let error = decode(value).unwrap_err();
    assert!(error_matches(error, "allowed_models"), "allowed wins");
}

#[test]
fn typed_fault() {
    let mut policy = decode(base()).unwrap();
    policy.denied_models = vec!["r1/".into()];
    let error = validate_model_policy(&policy).unwrap_err();
    assert!(
        error_matches(error, "denied_models"),
        "typed invalid member"
    );
}

#[test]
fn unknown_root_alone() {
    let mut value = valid("allowed_models");
    value["unknown"] = serde_json::json!(true);
    let error = decode(value).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("policy_invalid".into()))
    );
    assert_eq!(error.details.get("key"), None);
}

#[test]
fn unknown_root_first() {
    let mut value = valid("allowed_models");
    value["allowed_models"] = serde_json::json!([""]);
    value["unknown"] = serde_json::json!(true);
    let error = decode(value).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("policy_invalid".into()))
    );
    assert_eq!(error.details.get("key"), None);
}

#[test]
fn decode_missing_key() {
    let policy = decode(valid("denied_models")).unwrap();
    assert_eq!(policy.allowed_models, Vec::<String>::new());
    assert_eq!(policy.denied_models, vec!["r2/y"]);
}

#[test]
fn decode_extra_field() {
    let mut value = valid("allowed_models");
    value["allowed_models"] = serde_json::json!({"extra": "r2/y"});
    let error = decode(value).unwrap_err();
    assert!(
        error_matches(error, "allowed_models"),
        "object with extra field"
    );
}

#[test]
fn decode_unknown_id() {
    let mut value = valid("allowed_models");
    value["allowed_models"] = serde_json::json!(["r9/z"]);
    let policy = decode(value).unwrap();
    assert_eq!(policy.allowed_models, vec!["r9/z"]);
}

#[test]
fn decode_negative() {
    let mut value = json(valid("allowed_models"));
    if let JsonValue::Object(ref mut object) = value {
        object.insert(
            "allowed_models".into(),
            JsonValue::Array(vec![JsonValue::Number(JsonNumber::Signed(-1))]),
        );
    }
    let error = decode_model_policy(&value).unwrap_err();
    assert!(error_matches(error, "allowed_models"), "negative member");
}

#[test]
fn decode_unicode() {
    let mut value = valid("denied_models");
    value["denied_models"] = serde_json::json!(["r2/模型"]);
    let policy = decode(value).unwrap();
    assert_eq!(policy.denied_models, vec!["r2/模型"]);
}

#[test]
fn decode_valid_class() {
    let policy = decode(valid("allowed_models")).unwrap();
    assert_eq!(policy.allowed_models, vec!["r2/y"]);
}

#[test]
fn validate_empty_list() {
    let mut policy = decode(valid("allowed_models")).unwrap();
    policy.allowed_models.clear();
    assert_eq!(policy.allowed_models, Vec::<String>::new());
    assert_eq!(validate_model_policy(&policy), Ok(()));
}

#[test]
fn validate_whitespace() {
    let mut policy = decode(valid("allowed_models")).unwrap();
    policy.allowed_models = vec!["   ".into()];
    let error = validate_model_policy(&policy).unwrap_err();
    assert!(error_matches(error, "allowed_models"), "whitespace member");
}

#[test]
fn validate_unknown_id() {
    let mut policy = decode(valid("allowed_models")).unwrap();
    policy.allowed_models = vec!["r9/z".into()];
    assert_eq!(validate_model_policy(&policy), Ok(()));
    assert_eq!(policy.allowed_models, vec!["r9/z"]);
}

#[test]
fn validate_unicode() {
    let mut policy = decode(valid("denied_models")).unwrap();
    policy.denied_models = vec!["r2/模型".into()];
    assert_eq!(validate_model_policy(&policy), Ok(()));
    assert_eq!(policy.denied_models, vec!["r2/模型"]);
}

#[test]
fn validate_duplicate_class() {
    let mut policy = decode(valid("denied_models")).unwrap();
    policy.denied_models.push("r2/y".into());
    let error = validate_model_policy(&policy).unwrap_err();
    assert!(error_matches(error, "denied_models"), "duplicate");
}

#[test]
fn validate_valid_class() {
    let policy = decode(valid("denied_models")).unwrap();
    assert_eq!(policy.denied_models, vec!["r2/y"]);
    assert_eq!(validate_model_policy(&policy), Ok(()));
}
