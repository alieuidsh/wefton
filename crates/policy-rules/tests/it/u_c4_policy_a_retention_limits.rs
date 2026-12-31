use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_policy_rules::policy_limits::validate_limits;

#[test]
fn retention_present_defaults() {
    let input = setting_object_empty();
    let output = validate_limits(&input).expect("valid retention");
    assert!(output == input, "present empty retention remains unchanged");
}

fn setting(key: &str, value: JsonValue) -> JsonValue {
    let mut retention = BTreeMap::new();
    retention.insert(key.to_string(), value);
    let mut limits = BTreeMap::new();
    limits.insert("retention".to_string(), JsonValue::Object(retention));
    JsonValue::Object(limits)
}

fn field(value: &JsonValue, key: &str) -> Option<JsonValue> {
    let JsonValue::Object(limits) = value else {
        return None;
    };
    let Some(JsonValue::Object(retention)) = limits.get("retention") else {
        return None;
    };
    retention.get(key).cloned()
}

fn number(n: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(n))
}

fn refusal(key: &str, value: JsonValue, what: &str) -> bool {
    let Err(error) = validate_limits(&setting(key, value)) else {
        return false;
    };
    error.code == ErrorCode::InvalidInput
        && error.message == format!("policy.limits.retention.{key} {what}")
        && error.details.get("reason") == Some(&JsonValue::String("retention_invalid".to_string()))
        && error.details.get("key") == Some(&JsonValue::String(key.to_string()))
}

#[test]
fn missing_section_defaults() {
    let input = JsonValue::Object(BTreeMap::new());
    let output = validate_limits(&input).expect("empty limits");
    assert!(output == input, "missing retention remains absent");
}

#[test]
fn retention_all_overrides() {
    let mut retention = BTreeMap::new();
    for (key, value) in [
        ("auto", JsonValue::Bool(false)),
        ("keep_image_tags", number(100)),
        ("orphan_volume_days", number(3650)),
        ("run_log_days", number(1)),
        ("temp_days", number(1)),
        ("cache_days", number(1)),
        (
            "disk_warn_percent",
            JsonValue::Number(JsonNumber::Float(0.5)),
        ),
        ("disk_warn_gb", JsonValue::Number(JsonNumber::Float(1.5))),
        (
            "disk_floor_percent",
            JsonValue::Number(JsonNumber::Float(0.25)),
        ),
        ("disk_floor_gb", JsonValue::Number(JsonNumber::Float(0.5))),
    ] {
        retention.insert(key.to_string(), value);
    }
    let mut limits = BTreeMap::new();
    limits.insert(
        "retention".to_string(),
        JsonValue::Object(retention.clone()),
    );
    let output = validate_limits(&JsonValue::Object(limits)).expect("valid overrides");
    for (key, value) in retention {
        assert_eq!(field(&output, &key), Some(value));
    }
}

#[test]
fn keep_image_tags_valid_cases() {
    for (name, value) in [
        ("edge_min", number(1)),
        ("edge_middle", number(50)),
        ("edge_max", number(100)),
        ("edge_unsigned", JsonValue::Number(JsonNumber::Unsigned(1))),
        ("edge_bound_below", number(99)),
        ("edge_bound_at", number(100)),
    ] {
        let _case_name = crate::CaseName(name);
        let input = value;
        let result =
            validate_limits(&setting("keep_image_tags", input.clone())).expect("valid count");
        assert_eq!(
            field(&result, "keep_image_tags"),
            Some(input),
            "case {name}"
        );
    }
}

#[test]
fn refusal_cases() {
    for (name, field, value, message) in [
        (
            "edge_zero",
            "keep_image_tags",
            number(0),
            "must be a whole number from 1 to 100",
        ),
        (
            "edge_negative",
            "keep_image_tags",
            number(-1),
            "must be a whole number from 1 to 100",
        ),
        (
            "edge_bound_above",
            "keep_image_tags",
            number(101),
            "must be a whole number from 1 to 100",
        ),
        (
            "edge_fraction",
            "keep_image_tags",
            JsonValue::Number(JsonNumber::Float(1.5)),
            "must be a whole number from 1 to 100",
        ),
        (
            "edge_string",
            "keep_image_tags",
            JsonValue::String("1".to_string()),
            "must be a whole number from 1 to 100",
        ),
        (
            "edge_null",
            "keep_image_tags",
            JsonValue::Null,
            "must be a whole number from 1 to 100",
        ),
        (
            "edge_huge",
            "keep_image_tags",
            JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
            "must be a whole number from 1 to 100",
        ),
        (
            "edge_min_signed",
            "keep_image_tags",
            number(i64::MIN),
            "must be a whole number from 1 to 100",
        ),
        (
            "edge_float_integral",
            "keep_image_tags",
            JsonValue::Number(JsonNumber::Float(1.0)),
            "must be a whole number from 1 to 100",
        ),
        (
            "reject_keep_image_tags_zero",
            "keep_image_tags",
            number(0),
            "must be a whole number from 1 to 100",
        ),
        (
            "reject_keep_image_tags_negative",
            "keep_image_tags",
            number(-1),
            "must be a whole number from 1 to 100",
        ),
        (
            "reject_keep_image_tags_above",
            "keep_image_tags",
            number(101),
            "must be a whole number from 1 to 100",
        ),
        (
            "reject_keep_image_tags_min",
            "keep_image_tags",
            number(i64::MIN),
            "must be a whole number from 1 to 100",
        ),
        (
            "reject_keep_image_tags_unsigned_max",
            "keep_image_tags",
            JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
            "must be a whole number from 1 to 100",
        ),
        (
            "reject_keep_image_tags_fraction",
            "keep_image_tags",
            JsonValue::Number(JsonNumber::Float(1.5)),
            "must be a whole number from 1 to 100",
        ),
        (
            "reject_keep_image_tags_nan",
            "keep_image_tags",
            JsonValue::Number(JsonNumber::Float(f64::NAN)),
            "must be a whole number from 1 to 100",
        ),
        (
            "reject_keep_image_tags_infinity",
            "keep_image_tags",
            JsonValue::Number(JsonNumber::Float(f64::INFINITY)),
            "must be a whole number from 1 to 100",
        ),
        (
            "reject_keep_image_tags_string",
            "keep_image_tags",
            JsonValue::String("1".to_string()),
            "must be a whole number from 1 to 100",
        ),
        (
            "reject_keep_image_tags_null",
            "keep_image_tags",
            JsonValue::Null,
            "must be a whole number from 1 to 100",
        ),
        (
            "reject_orphan_volume_days_zero",
            "orphan_volume_days",
            number(0),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_orphan_volume_days_negative",
            "orphan_volume_days",
            number(-1),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_orphan_volume_days_above",
            "orphan_volume_days",
            number(3651),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_orphan_volume_days_min",
            "orphan_volume_days",
            number(i64::MIN),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_orphan_volume_days_unsigned_max",
            "orphan_volume_days",
            JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_orphan_volume_days_fraction",
            "orphan_volume_days",
            JsonValue::Number(JsonNumber::Float(1.5)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_orphan_volume_days_nan",
            "orphan_volume_days",
            JsonValue::Number(JsonNumber::Float(f64::NAN)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_orphan_volume_days_infinity",
            "orphan_volume_days",
            JsonValue::Number(JsonNumber::Float(f64::INFINITY)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_orphan_volume_days_string",
            "orphan_volume_days",
            JsonValue::String("1".to_string()),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_orphan_volume_days_null",
            "orphan_volume_days",
            JsonValue::Null,
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_run_log_days_zero",
            "run_log_days",
            number(0),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_run_log_days_negative",
            "run_log_days",
            number(-1),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_run_log_days_above",
            "run_log_days",
            number(3651),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_run_log_days_min",
            "run_log_days",
            number(i64::MIN),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_run_log_days_unsigned_max",
            "run_log_days",
            JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_run_log_days_fraction",
            "run_log_days",
            JsonValue::Number(JsonNumber::Float(1.5)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_run_log_days_nan",
            "run_log_days",
            JsonValue::Number(JsonNumber::Float(f64::NAN)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_run_log_days_infinity",
            "run_log_days",
            JsonValue::Number(JsonNumber::Float(f64::INFINITY)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_run_log_days_string",
            "run_log_days",
            JsonValue::String("1".to_string()),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_run_log_days_null",
            "run_log_days",
            JsonValue::Null,
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_temp_days_zero",
            "temp_days",
            number(0),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_temp_days_negative",
            "temp_days",
            number(-1),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_temp_days_above",
            "temp_days",
            number(3651),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_temp_days_min",
            "temp_days",
            number(i64::MIN),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_temp_days_unsigned_max",
            "temp_days",
            JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_temp_days_fraction",
            "temp_days",
            JsonValue::Number(JsonNumber::Float(1.5)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_temp_days_nan",
            "temp_days",
            JsonValue::Number(JsonNumber::Float(f64::NAN)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_temp_days_infinity",
            "temp_days",
            JsonValue::Number(JsonNumber::Float(f64::INFINITY)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_temp_days_string",
            "temp_days",
            JsonValue::String("1".to_string()),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_temp_days_null",
            "temp_days",
            JsonValue::Null,
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_cache_days_zero",
            "cache_days",
            number(0),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_cache_days_negative",
            "cache_days",
            number(-1),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_cache_days_above",
            "cache_days",
            number(3651),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_cache_days_min",
            "cache_days",
            number(i64::MIN),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_cache_days_unsigned_max",
            "cache_days",
            JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_cache_days_fraction",
            "cache_days",
            JsonValue::Number(JsonNumber::Float(1.5)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_cache_days_nan",
            "cache_days",
            JsonValue::Number(JsonNumber::Float(f64::NAN)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_cache_days_infinity",
            "cache_days",
            JsonValue::Number(JsonNumber::Float(f64::INFINITY)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_cache_days_string",
            "cache_days",
            JsonValue::String("1".to_string()),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_cache_days_null",
            "cache_days",
            JsonValue::Null,
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_disk_warn_percent_zero",
            "disk_warn_percent",
            number(0),
            "must be a finite number greater than 0 and less than 100",
        ),
        (
            "reject_disk_warn_percent_hundred",
            "disk_warn_percent",
            number(100),
            "must be a finite number greater than 0 and less than 100",
        ),
        (
            "reject_disk_warn_percent_negative",
            "disk_warn_percent",
            number(-1),
            "must be a finite number greater than 0 and less than 100",
        ),
        (
            "reject_disk_warn_percent_nan",
            "disk_warn_percent",
            JsonValue::Number(JsonNumber::Float(f64::NAN)),
            "must be a finite number greater than 0 and less than 100",
        ),
        (
            "reject_disk_warn_percent_infinity",
            "disk_warn_percent",
            JsonValue::Number(JsonNumber::Float(f64::INFINITY)),
            "must be a finite number greater than 0 and less than 100",
        ),
        (
            "reject_disk_warn_percent_string",
            "disk_warn_percent",
            JsonValue::String("10".to_string()),
            "must be a finite number greater than 0 and less than 100",
        ),
        (
            "reject_disk_warn_percent_null",
            "disk_warn_percent",
            JsonValue::Null,
            "must be a finite number greater than 0 and less than 100",
        ),
        (
            "reject_disk_warn_gb_zero",
            "disk_warn_gb",
            number(0),
            "must be a finite number greater than 0",
        ),
        (
            "reject_disk_warn_gb_negative",
            "disk_warn_gb",
            number(-1),
            "must be a finite number greater than 0",
        ),
        (
            "reject_disk_warn_gb_nan",
            "disk_warn_gb",
            JsonValue::Number(JsonNumber::Float(f64::NAN)),
            "must be a finite number greater than 0",
        ),
        (
            "reject_disk_warn_gb_infinity",
            "disk_warn_gb",
            JsonValue::Number(JsonNumber::Float(f64::INFINITY)),
            "must be a finite number greater than 0",
        ),
        (
            "reject_disk_warn_gb_string",
            "disk_warn_gb",
            JsonValue::String("1".to_string()),
            "must be a finite number greater than 0",
        ),
        (
            "reject_disk_warn_gb_null",
            "disk_warn_gb",
            JsonValue::Null,
            "must be a finite number greater than 0",
        ),
        (
            "reject_auto_type",
            "auto",
            number(1),
            "must be true or false",
        ),
        (
            "reject_unknown",
            "unknown",
            JsonValue::Bool(true),
            "is not a known setting",
        ),
        (
            "reject_keep_image_tags_negative_infinity",
            "keep_image_tags",
            JsonValue::Number(JsonNumber::Float(f64::NEG_INFINITY)),
            "must be a whole number from 1 to 100",
        ),
        (
            "reject_orphan_volume_days_negative_infinity",
            "orphan_volume_days",
            JsonValue::Number(JsonNumber::Float(f64::NEG_INFINITY)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_run_log_days_negative_infinity",
            "run_log_days",
            JsonValue::Number(JsonNumber::Float(f64::NEG_INFINITY)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_temp_days_negative_infinity",
            "temp_days",
            JsonValue::Number(JsonNumber::Float(f64::NEG_INFINITY)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_cache_days_negative_infinity",
            "cache_days",
            JsonValue::Number(JsonNumber::Float(f64::NEG_INFINITY)),
            "must be a whole number from 1 to 3650",
        ),
        (
            "reject_disk_warn_percent_negative_infinity",
            "disk_warn_percent",
            JsonValue::Number(JsonNumber::Float(f64::NEG_INFINITY)),
            "must be a finite number greater than 0 and less than 100",
        ),
        (
            "reject_disk_warn_gb_negative_infinity",
            "disk_warn_gb",
            JsonValue::Number(JsonNumber::Float(f64::NEG_INFINITY)),
            "must be a finite number greater than 0",
        ),
        (
            "percent_float_at_upper_bound",
            "disk_warn_percent",
            JsonValue::Number(JsonNumber::Float(100.0)),
            "must be a finite number greater than 0 and less than 100",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        assert!(refusal(field, value, message), "refusal for case {name}");
    }
}

#[test]
fn control_valid_cases() {
    for (name, key, value) in [
        ("control_keep_image_tags", "keep_image_tags", number(1)),
        (
            "control_orphan_volume_days",
            "orphan_volume_days",
            number(1),
        ),
        ("control_run_log_days", "run_log_days", number(1)),
        ("control_temp_days", "temp_days", number(1)),
        ("control_cache_days", "cache_days", number(1)),
        ("control_auto", "auto", JsonValue::Bool(true)),
        ("control_disk_warn_percent", "disk_warn_percent", number(10)),
    ] {
        let _case_name = crate::CaseName(name);
        let input = value;
        let result = validate_limits(&setting(key, input.clone())).expect("valid value");
        assert_eq!(field(&result, key), Some(input), "case {name}");
    }
}

#[test]
fn control_disk_warn_gb() {
    let input = number(1);
    let mut limits = setting("disk_warn_gb", input.clone());
    if let JsonValue::Object(root) = &mut limits
        && let Some(JsonValue::Object(retention)) = root.get_mut("retention")
    {
        retention.insert(
            "disk_floor_gb".into(),
            JsonValue::Number(JsonNumber::Float(0.5)),
        );
    }
    let result = validate_limits(&limits).expect("valid value");
    assert_eq!(field(&result, "disk_warn_gb"), Some(input));
}

#[test]
fn old_section_retained_with_resolved_retention() {
    let mut project = BTreeMap::new();
    project.insert("max_bases".to_string(), number(8));
    let mut limits = BTreeMap::new();
    limits.insert("project_env".to_string(), JsonValue::Object(project));
    let mut retention = BTreeMap::new();
    retention.insert("auto".to_string(), JsonValue::Bool(false));
    limits.insert("retention".to_string(), JsonValue::Object(retention));
    let input = JsonValue::Object(limits);
    let output = validate_limits(&input).expect("valid old and retention sections");
    assert!(output == input, "both sections remain unchanged");
}

#[test]
fn percent_just_below_upper_bound() {
    let value = JsonValue::Number(JsonNumber::Float(f64::from_bits(100.0_f64.to_bits() - 1)));
    let result =
        validate_limits(&setting("disk_warn_percent", value.clone())).expect("percent below 100");
    assert_eq!(field(&result, "disk_warn_percent"), Some(value));
}

#[test]
fn disk_gb_unsigned_max_is_finite() {
    let value = JsonValue::Number(JsonNumber::Unsigned(u64::MAX));
    let result =
        validate_limits(&setting("disk_warn_gb", value.clone())).expect("finite positive number");
    assert_eq!(field(&result, "disk_warn_gb"), Some(value));
}

#[test]
fn ruling_absent_retention_unchanged() {
    let input = JsonValue::Object(BTreeMap::new());
    let output = validate_limits(&input).expect("empty limits are valid");
    assert!(output == input, "absent retention remains absent");
}

#[test]
fn ruling_empty_retention_unchanged() {
    let input = setting_object_empty();
    let output = validate_limits(&input).expect("empty retention is valid");
    assert!(output == input, "empty retention remains empty");
}

fn folders(names: &[&str]) -> JsonValue {
    JsonValue::Array(
        names
            .iter()
            .map(|name| JsonValue::String(name.to_string()))
            .collect(),
    )
}

#[test]
fn copy_build_folders_valid_cases() {
    for (name, value) in [
        ("null_means_builtin_only", JsonValue::Null),
        ("one_folder", folders(&["_build"])),
        ("two_folders", folders(&["_build", ".next"])),
    ] {
        let _case_name = crate::CaseName(name);
        let result =
            validate_limits(&setting("copy_build_folders", value.clone())).expect("valid folders");
        assert_eq!(
            field(&result, "copy_build_folders"),
            Some(value),
            "case {name}"
        );
    }
    let many: Vec<String> = (0..32).map(|n| format!("build{n}")).collect();
    let many = JsonValue::Array(many.into_iter().map(JsonValue::String).collect());
    let result =
        validate_limits(&setting("copy_build_folders", many.clone())).expect("32 folders fit");
    assert_eq!(field(&result, "copy_build_folders"), Some(many));
}

#[test]
fn copy_build_folders_refusals() {
    let what = "must be null or an array of 1 to 32 distinct folder names";
    let many: Vec<String> = (0..33).map(|n| format!("build{n}")).collect();
    let too_long = JsonValue::Array(vec![JsonValue::String("b".repeat(65))]);
    for (name, value) in [
        ("scalar", JsonValue::String("_build".to_string())),
        ("empty", JsonValue::Array(Vec::new())),
        (
            "thirty_three",
            JsonValue::Array(many.into_iter().map(JsonValue::String).collect()),
        ),
        ("duplicate", folders(&["_build", "_build"])),
        ("with_slash", folders(&["a/b"])),
        ("with_backslash", folders(&["a\\b"])),
        ("dot", folders(&["."])),
        ("dotdot", folders(&[".."])),
        ("blank", folders(&["  "])),
        ("too_long", too_long),
        (
            "not_a_string",
            JsonValue::Array(vec![JsonValue::Number(JsonNumber::Unsigned(3))]),
        ),
    ] {
        let _case_name = crate::CaseName(name);
        assert!(
            refusal("copy_build_folders", value, what),
            "case {name} is refused"
        );
    }
}

fn setting_object_empty() -> JsonValue {
    let mut limits = BTreeMap::new();
    limits.insert("retention".to_string(), JsonValue::Object(BTreeMap::new()));
    JsonValue::Object(limits)
}
