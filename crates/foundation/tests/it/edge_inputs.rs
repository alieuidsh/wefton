use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_foundation::core_ids::{
    is_task_id, new_id, opaque_id_text, task_id_pattern, validate_id,
};
use wefton_foundation::core_path_key::{path_key, path_key_text, paths_case_insensitive};
use wefton_foundation::name_bounds::{
    Check, agent_name_max, agent_name_text, check_agent_name, check_identifier, identifier_text,
    max_criteria, max_criterion_chars, max_dependencies, max_model_id_chars, max_permission_chars,
    max_permissions, max_report_items, max_required_checks, max_worktree_chars, require_int,
    require_string, require_text, validate_checks,
};
use wefton_foundation::redact::{held_value_registry, register_held_value};
use wefton_foundation::server_depth::{exceeds_json_depth, max_json_depth};

const HEX32: &str = "0123456789abcdef0123456789abcdef";
const IDENTIFIER_MESSAGE: &str = "identifier must match /^[A-Za-z0-9._:-]{1,128}$/";
const NAME_LOOKS_LIKE_ID: &str = "a name must not look like an id (a lowercase prefix, _ and hex digits) (reason: name_looks_like_id)";
const CHECK_ITEM: &str = "each check needs a name and an integer exitCode";
const CHECK_LIST: &str = "checks must be an array of at most 100 objects";
const RANGE_1_5: &str = "n must be an integer in [1, 5]";

fn s(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}

fn int(n: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(n))
}

fn unsigned(n: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(n))
}

fn float(f: f64) -> JsonValue {
    JsonValue::Number(JsonNumber::Float(f))
}

fn obj(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn check(name: JsonValue, exit_code: JsonValue) -> JsonValue {
    obj(vec![("name", name), ("exitCode", exit_code)])
}

fn one_check(name: &str, exit_code: i64) -> Vec<Check> {
    vec![Check {
        name: name.to_string(),
        exit_code,
    }]
}

fn invalid(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

fn nested(levels: usize) -> JsonValue {
    let mut value = JsonValue::Array(Vec::new());
    for _ in 1..levels {
        value = JsonValue::Array(vec![value]);
    }
    value
}

#[test]
fn edge_wefton_error_empty_message_and_details() {
    let held = held_value_registry();
    let err = wefton_error(ErrorCode::NotFound, "", &BTreeMap::new(), &held);
    let expected = (ErrorCode::NotFound, String::new(), BTreeMap::new());
    assert_eq!((err.code, err.message, err.details), expected);
    let details = [("reason".to_string(), s("disk"))].into_iter().collect();
    let err = wefton_error(ErrorCode::IoError, "disk failed", &details, &held);
    assert_eq!(err.message, "disk failed");
    assert_eq!(err.details, details);
    let message = "login password=hunter2";
    let err = wefton_error(ErrorCode::IoError, message, &BTreeMap::new(), &held);
    assert_eq!(err.message, "login password=***");
}

#[test]
fn edge_new_id_long_prefix() {
    let prefix = "a".repeat(64);
    let id = new_id(&prefix).expect("any lowercase-letter prefix");
    let text = opaque_id_text(&id);
    assert_eq!(text.len(), 64 + 33);
    assert_eq!(&text[..64], prefix);
    assert_eq!(&text[64..65], "_");
    assert_eq!(text.len(), 65 + 32);
    assert!(
        text[65..]
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "suffix is 32 lowercase hex digits: {text}"
    );
}

#[test]
fn edge_new_id_empty_prefix_below_one_letter() {
    assert_eq!(new_id("").err(), Some(invalid("invalid id prefix: ")));
}

#[test]
fn edge_new_id_rejects_whitespace_prefix() {
    assert_eq!(new_id(" ").err(), Some(invalid("invalid id prefix:  ")));
}

#[test]
fn edge_new_id_rejects_non_ascii_letter() {
    let err = Some(invalid("invalid id prefix: \u{e9}"));
    assert_eq!(new_id("\u{e9}").err(), err);
}

fn id_refusal(value: &str) -> Result<(), WeftonError> {
    Err(invalid(&format!("invalid id: {value}")))
}

#[test]
fn ctl_validate_id_one_letter_prefix() {
    assert_eq!(validate_id(&format!("a_{HEX32}")), Ok(()));
}

#[test]
fn edge_validate_id_rejects_whitespace() {
    assert_eq!(validate_id("  "), Err(invalid("invalid id:   ")));
}

#[test]
fn edge_validate_id_rejects_33_hex() {
    let value = format!("task_{HEX32}0");
    assert_eq!(validate_id(&value), id_refusal(&value));
}

#[test]
fn edge_validate_id_rejects_missing_prefix() {
    let value = format!("_{HEX32}");
    assert_eq!(validate_id(&value), id_refusal(&value));
}

#[test]
fn edge_validate_id_rejects_non_ascii_prefix() {
    let value = format!("\u{e9}_{HEX32}");
    assert_eq!(validate_id(&value), id_refusal(&value));
}

#[test]
fn ctl_is_task_id_lowercase_last_hex() {
    assert!(is_task_id(&format!("task_{}a", &HEX32[..31])));
}

#[test]
fn edge_is_task_id_rejects_whitespace() {
    assert!(!is_task_id("  "));
}

#[test]
fn edge_is_task_id_rejects_empty() {
    assert!(!is_task_id(""));
}

#[test]
fn edge_is_task_id_rejects_uppercase_hex() {
    assert!(!is_task_id(&format!("task_{}A", &HEX32[..31])));
}

#[test]
fn edge_is_task_id_rejects_31_hex() {
    assert!(!is_task_id(&format!("task_{}", &HEX32[..31])));
}

#[test]
fn edge_is_task_id_rejects_33_hex() {
    assert!(!is_task_id(&format!("task_{HEX32}0")));
}

#[test]
fn edge_is_task_id_rejects_non_ascii() {
    assert!(!is_task_id(&format!("task_{}\u{e9}", &HEX32[..31])));
}

#[test]
fn edge_accessor_values() {
    assert_eq!(task_id_pattern(), "^task_[0-9a-f]{32}$");
    let bounds = [
        max_criteria(),
        max_criterion_chars(),
        max_dependencies(),
        max_report_items(),
        max_permissions(),
        max_permission_chars(),
        max_model_id_chars(),
        max_worktree_chars(),
        max_required_checks(),
        agent_name_max(),
        max_json_depth(),
    ];
    assert_eq!(bounds, [50, 2000, 50, 100, 50, 200, 200, 1024, 20, 64, 64]);
}

#[test]
fn edge_paths_case_insensitive_empty_and_uppercase() {
    assert!(!paths_case_insensitive(""));
    assert!(!paths_case_insensitive("WIN32"));
}

#[test]
fn edge_paths_case_insensitive_blank_and_non_ascii() {
    assert!(!paths_case_insensitive(" "));
    assert!(!paths_case_insensitive("w\u{ed}n32"));
}

#[test]
fn edge_path_key_blank_path() {
    assert_eq!(path_key_text(&path_key(" A ", "win32")), " a ");
    assert_eq!(path_key_text(&path_key(" ", "linux")), " ");
}

#[test]
fn edge_path_key_platform_cases() {
    assert_eq!(path_key_text(&path_key("/A", " ")), "/A");
    assert_eq!(path_key_text(&path_key("/A", "plan9")), "/A");
    assert_eq!(path_key_text(&path_key("/A", "w\u{ed}n32")), "/A");
}

#[test]
fn edge_path_key_empty_unknown_platform_and_non_ascii() {
    assert_eq!(path_key_text(&path_key("", "win32")), "");
    assert_eq!(path_key_text(&path_key("/A", "")), "/A");
    assert_eq!(path_key_text(&path_key("/\u{c9}", "darwin")), "/\u{e9}");
}

#[test]
fn edge_check_identifier_accepts_127_chars() {
    let value = "a".repeat(127);
    let checked = check_identifier(&value).expect("127 characters are allowed");
    assert_eq!(identifier_text(&checked), value);
}

#[test]
fn edge_check_identifier_rejects_whitespace_only() {
    assert_eq!(
        check_identifier("  ").err(),
        Some(invalid(IDENTIFIER_MESSAGE))
    );
}

#[test]
fn edge_check_identifier_rejects_non_ascii() {
    let err = Some(invalid(IDENTIFIER_MESSAGE));
    assert_eq!(check_identifier("\u{e9}").err(), err);
}

#[test]
fn edge_check_agent_name_accepts_63_chars() {
    let name = "a".repeat(63);
    let checked = check_agent_name(&name).expect("63 characters are allowed");
    assert_eq!(agent_name_text(&checked), name);
}

#[test]
fn ctl_check_agent_name_five_char_non_hex_suffix() {
    let checked = check_agent_name("task_beefz").expect("not id-shaped");
    assert_eq!(agent_name_text(&checked), "task_beefz");
}

#[test]
fn edge_check_agent_name_rejects_whitespace_only() {
    let mut err =
        invalid("name must be 1 to 64 characters of letters, digits, . _ - (reason: name_invalid)");
    err.details.insert("reason".to_string(), s("name_invalid"));
    assert_eq!(check_agent_name("  ").err(), Some(err));
}

#[test]
fn edge_check_agent_name_rejects_five_hex() {
    let mut err = invalid(NAME_LOOKS_LIKE_ID);
    err.details
        .insert("reason".to_string(), s("name_looks_like_id"));
    assert_eq!(check_agent_name("task_beefa").err(), Some(err));
}

#[test]
fn edge_require_string_rejects_empty() {
    let err = invalid("title must be a non-empty string");
    assert_eq!(require_string(&s(""), "title"), Err(err));
}

#[test]
fn edge_require_string_rejects_null() {
    let err = invalid("title must be a non-empty string");
    assert_eq!(require_string(&JsonValue::Null, "title"), Err(err));
}

#[test]
fn edge_require_string_empty_name() {
    assert_eq!(require_string(&s("x"), ""), Ok("x".to_string()));
}

#[test]
fn edge_require_string_empty_name_null_value() {
    let err = invalid(" must be a non-empty string");
    assert_eq!(require_string(&JsonValue::Null, ""), Err(err));
}

#[test]
fn edge_require_string_blank_and_non_ascii_name() {
    assert_eq!(require_string(&s("x"), "  "), Ok("x".to_string()));
    assert_eq!(require_string(&s("x"), "\u{6a19}"), Ok("x".to_string()));
}

#[test]
fn ctl_require_string_title_name() {
    assert_eq!(require_string(&s("x"), "title"), Ok("x".to_string()));
}

#[test]
fn edge_require_string_rejects_non_string_json() {
    let err = Err(invalid("title must be a non-empty string"));
    let values = [
        JsonValue::Array(Vec::new()),
        int(0),
        int(-1),
        JsonValue::Array(vec![s("x"), s("x")]),
        obj(vec![("x", s("y"))]),
    ];
    for value in values {
        assert_eq!(require_string(&value, "title"), err, "{value:?}");
    }
}

#[test]
fn edge_require_string_accepts_non_ascii() {
    assert_eq!(
        require_string(&s("\u{9810}"), "title"),
        Ok("\u{9810}".to_string())
    );
}

#[test]
fn edge_require_string_rejects_ideographic_space() {
    let err = invalid("title must be a non-empty string");
    assert_eq!(require_string(&s("\u{3000}"), "title"), Err(err));
}

#[test]
fn ctl_require_text_one_char_max_one() {
    assert_eq!(require_text(&s("a"), "summary", 1), Ok("a".to_string()));
}

#[test]
fn edge_require_text_below_max() {
    assert_eq!(require_text(&s("ab"), "summary", 3), Ok("ab".to_string()));
}

#[test]
fn edge_require_text_max_zero() {
    let err = invalid("summary must be at most 0 characters");
    assert_eq!(require_text(&s("a"), "summary", 0), Err(err));
}

#[test]
fn edge_require_text_rejects_non_string() {
    let err = invalid("summary must be a non-empty string");
    assert_eq!(require_text(&int(3), "summary", 10), Err(err));
}

#[test]
fn edge_require_text_empty_name() {
    assert_eq!(require_text(&s("a"), "", 1), Ok("a".to_string()));
}

#[test]
fn edge_require_text_empty_name_over_max() {
    let err = invalid(" must be at most 1 characters");
    assert_eq!(require_text(&s("ab"), "", 1), Err(err));
}

#[test]
fn edge_require_text_blank_and_non_ascii_name() {
    assert_eq!(require_text(&s("a"), "  ", 1), Ok("a".to_string()));
    assert_eq!(require_text(&s("a"), "\u{6a19}", 1), Ok("a".to_string()));
}

#[test]
fn edge_require_text_whitespace_only() {
    let err = invalid("summary must be a non-empty string");
    assert_eq!(require_text(&s("  "), "summary", 10), Err(err));
}

#[test]
fn edge_require_text_rejects_non_string_json() {
    let err = Err(invalid("summary must be a non-empty string"));
    let values = [
        JsonValue::Null,
        JsonValue::Array(Vec::new()),
        int(0),
        int(-1),
        JsonValue::Array(vec![s("a"), s("a")]),
        obj(vec![("x", s("y"))]),
    ];
    for value in values {
        assert_eq!(require_text(&value, "summary", 10), err, "{value:?}");
    }
}

#[test]
fn ctl_require_int_unsigned_five() {
    assert_eq!(require_int(&unsigned(5), "n", 0, None), Ok(5));
}

#[test]
fn edge_require_int_accepts_zero() {
    assert_eq!(require_int(&int(0), "n", 0, Some(5)), Ok(0));
}

#[test]
fn edge_require_int_inside_bounds() {
    assert_eq!(require_int(&int(2), "n", 1, Some(5)), Ok(2));
    assert_eq!(require_int(&int(4), "n", 1, Some(5)), Ok(4));
    let below_default = 9_007_199_254_740_990;
    assert_eq!(
        require_int(&int(below_default), "n", 0, None),
        Ok(below_default)
    );
}

#[test]
fn edge_require_int_empty_name() {
    assert_eq!(require_int(&int(1), "", 1, Some(5)), Ok(1));
}

#[test]
fn edge_require_int_empty_name_out_of_range() {
    let err = invalid(" must be an integer in [1, 5]");
    assert_eq!(require_int(&int(0), "", 1, Some(5)), Err(err));
}

#[test]
fn edge_require_int_blank_and_non_ascii_name() {
    assert_eq!(require_int(&int(1), "  ", 1, Some(5)), Ok(1));
    assert_eq!(require_int(&int(1), "\u{6a19}", 1, Some(5)), Ok(1));
}

#[test]
fn edge_require_int_rejects_non_number_json() {
    let values = [
        s(""),
        s(" "),
        JsonValue::Array(Vec::new()),
        JsonValue::Array(vec![int(3), int(3)]),
        obj(vec![("n", int(3))]),
        s("\u{ff13}"),
    ];
    for value in values {
        let got = require_int(&value, "n", 1, Some(5));
        assert_eq!(got, Err(invalid(RANGE_1_5)), "{value:?}");
    }
}

#[test]
fn edge_require_int_at_max_five() {
    assert_eq!(require_int(&int(5), "n", 1, Some(5)), Ok(5));
}

#[test]
fn edge_require_int_min_below_value() {
    assert_eq!(require_int(&int(3), "n", 2, Some(5)), Ok(3));
}

#[test]
fn edge_require_int_min_at_value() {
    assert_eq!(require_int(&int(3), "n", 3, Some(5)), Ok(3));
}

#[test]
fn edge_require_int_min_above_value() {
    let err = invalid("n must be an integer in [4, 5]");
    assert_eq!(require_int(&int(3), "n", 4, Some(5)), Err(err));
}

#[test]
fn edge_require_int_max_below_value() {
    let err = invalid("n must be an integer in [1, 2]");
    assert_eq!(require_int(&int(3), "n", 1, Some(2)), Err(err));
}

#[test]
fn edge_require_int_max_at_value() {
    assert_eq!(require_int(&int(3), "n", 1, Some(3)), Ok(3));
}

#[test]
fn edge_require_int_max_above_value() {
    assert_eq!(require_int(&int(3), "n", 1, Some(4)), Ok(3));
}

#[test]
fn edge_require_int_zero_and_negative_max() {
    assert_eq!(require_int(&int(0), "n", 0, Some(0)), Ok(0));
    assert_eq!(require_int(&int(-3), "n", -5, Some(-2)), Ok(-3));
}

#[test]
fn edge_require_int_negative_in_range() {
    assert_eq!(require_int(&int(-1), "n", -5, Some(5)), Ok(-1));
}

#[test]
fn edge_require_int_rejects_huge_unsigned() {
    let err = invalid("n must be an integer in [0, 9007199254740991]");
    assert_eq!(require_int(&unsigned(u64::MAX), "n", 0, None), Err(err));
}

#[test]
fn edge_require_int_rejects_nan() {
    let err = Err(invalid(RANGE_1_5));
    assert_eq!(require_int(&float(f64::NAN), "n", 1, Some(5)), err);
}

#[test]
fn edge_require_int_rejects_infinity() {
    let err = Err(invalid(RANGE_1_5));
    assert_eq!(require_int(&float(f64::INFINITY), "n", 1, Some(5)), err);
}

#[test]
fn edge_require_int_rejects_null() {
    let err = Err(invalid(RANGE_1_5));
    assert_eq!(require_int(&JsonValue::Null, "n", 1, Some(5)), err);
}

#[test]
fn edge_require_int_rejects_swapped_bounds() {
    let err = invalid("n must be an integer in [5, 1]");
    assert_eq!(require_int(&int(1), "n", 5, Some(1)), Err(err));
}

#[test]
fn edge_validate_checks_empty_array() {
    let empty = JsonValue::Array(Vec::new());
    assert_eq!(validate_checks(&empty), Ok(Vec::new()));
}

#[test]
fn edge_validate_checks_accepts_99_duplicate_items() {
    let checks = JsonValue::Array((0..99).map(|_| check(s("build"), int(0))).collect());
    let expected: Vec<Check> = (0..99).flat_map(|_| one_check("build", 0)).collect();
    assert_eq!(validate_checks(&checks), Ok(expected));
}

#[test]
fn edge_validate_checks_rejects_scalar_lists() {
    for value in [s(""), s(" "), int(0), int(-1)] {
        assert_eq!(
            validate_checks(&value),
            Err(invalid(CHECK_LIST)),
            "{value:?}"
        );
    }
}

#[test]
fn edge_validate_checks_rejects_bad_names() {
    for name in [s(""), JsonValue::Array(Vec::new()), int(0), int(-1)] {
        let checks = JsonValue::Array(vec![check(name.clone(), int(0))]);
        assert_eq!(
            validate_checks(&checks),
            Err(invalid(CHECK_ITEM)),
            "{name:?}"
        );
    }
}

#[test]
fn edge_validate_checks_rejects_bad_exit_codes() {
    for exit in [s(""), s(" "), JsonValue::Array(Vec::new()), s("\u{ff10}")] {
        let checks = JsonValue::Array(vec![check(s("build"), exit.clone())]);
        assert_eq!(
            validate_checks(&checks),
            Err(invalid(CHECK_ITEM)),
            "{exit:?}"
        );
    }
}

#[test]
fn edge_validate_checks_exit_below_i64_max() {
    let checks = JsonValue::Array(vec![check(s("build"), int(i64::MAX - 1))]);
    assert_eq!(
        validate_checks(&checks),
        Ok(one_check("build", i64::MAX - 1))
    );
}

#[test]
fn edge_validate_checks_exit_at_i64_min() {
    let checks = JsonValue::Array(vec![check(s("build"), int(i64::MIN))]);
    assert_eq!(validate_checks(&checks), Ok(one_check("build", i64::MIN)));
}

#[test]
fn edge_validate_checks_exit_above_i64_min() {
    let checks = JsonValue::Array(vec![check(s("build"), int(i64::MIN + 1))]);
    assert_eq!(
        validate_checks(&checks),
        Ok(one_check("build", i64::MIN + 1))
    );
}

#[test]
fn edge_validate_checks_rejects_exit_below_i64() {
    let below = -9_223_372_036_854_777_856.0;
    let checks = JsonValue::Array(vec![check(s("build"), float(below))]);
    assert_eq!(validate_checks(&checks), Err(invalid(CHECK_ITEM)));
}

#[test]
fn edge_validate_checks_rejects_null() {
    assert_eq!(validate_checks(&JsonValue::Null), Err(invalid(CHECK_LIST)));
}

#[test]
fn edge_validate_checks_float_and_negative_exit() {
    let checks = JsonValue::Array(vec![check(s("a"), float(2.0)), check(s("b"), int(-1))]);
    let mut expected = one_check("a", 2);
    expected.extend(one_check("b", -1));
    assert_eq!(validate_checks(&checks), Ok(expected));
}

#[test]
fn edge_validate_checks_rejects_fractional_exit() {
    let checks = JsonValue::Array(vec![check(s("build"), float(1.5))]);
    assert_eq!(validate_checks(&checks), Err(invalid(CHECK_ITEM)));
}

#[test]
fn edge_validate_checks_exit_at_i64_max() {
    let checks = JsonValue::Array(vec![check(s("build"), unsigned(i64::MAX as u64))]);
    assert_eq!(validate_checks(&checks), Ok(one_check("build", i64::MAX)));
}

#[test]
fn edge_validate_checks_rejects_exit_above_i64() {
    let checks = JsonValue::Array(vec![check(s("build"), unsigned(i64::MAX as u64 + 1))]);
    assert_eq!(validate_checks(&checks), Err(invalid(CHECK_ITEM)));
}

#[test]
fn edge_validate_checks_rejects_number_name() {
    let checks = JsonValue::Array(vec![check(int(1), int(0))]);
    assert_eq!(validate_checks(&checks), Err(invalid(CHECK_ITEM)));
}

#[test]
fn edge_validate_checks_rejects_missing_exit() {
    let checks = JsonValue::Array(vec![obj(vec![("name", s("build"))])]);
    assert_eq!(validate_checks(&checks), Err(invalid(CHECK_ITEM)));
}

#[test]
fn edge_validate_checks_non_ascii_name_and_extra_key() {
    let checks = JsonValue::Array(vec![check(s("\u{9810}"), int(0))]);
    assert_eq!(validate_checks(&checks), Ok(one_check("\u{9810}", 0)));
    let extra = obj(vec![
        ("name", s("build")),
        ("exitCode", int(0)),
        ("extra", int(1)),
    ]);
    let checks = JsonValue::Array(vec![extra]);
    assert_eq!(validate_checks(&checks), Ok(one_check("build", 0)));
}

#[test]
fn edge_exceeds_json_depth_scalars_and_limits() {
    assert!(!exceeds_json_depth(&JsonValue::Null, Some(0)));
    assert!(!exceeds_json_depth(&s("x"), None));
    assert!(exceeds_json_depth(&JsonValue::Array(Vec::new()), Some(0)));
    assert!(!exceeds_json_depth(&JsonValue::Array(Vec::new()), Some(1)));
    assert!(!exceeds_json_depth(
        &JsonValue::Object(BTreeMap::new()),
        None
    ));
}

#[test]
fn edge_exceeds_json_depth_flat_values() {
    let flat = [
        s(""),
        s(" "),
        int(0),
        int(-1),
        JsonValue::Bool(true),
        s("\u{9810}"),
        JsonValue::Array(vec![int(1), int(1)]),
        obj(vec![("a", int(1)), ("b", int(1))]),
    ];
    for value in flat {
        assert!(!exceeds_json_depth(&value, None), "{value:?}");
    }
    for value in [
        JsonValue::Array(vec![int(1), int(1)]),
        obj(vec![("a", int(1)), ("b", int(1))]),
    ] {
        assert!(exceeds_json_depth(&value, Some(0)));
        assert!(!exceeds_json_depth(&value, Some(1)));
    }
}

#[test]
fn edge_exceeds_json_depth_caller_limit_around_depth() {
    let three = nested(3);
    assert!(exceeds_json_depth(&three, Some(2)));
    assert!(!exceeds_json_depth(&three, Some(3)));
    assert!(!exceeds_json_depth(&three, Some(4)));
}

#[test]
fn edge_wefton_error_whitespace_and_non_ascii_message() {
    let held = held_value_registry();
    let err = wefton_error(ErrorCode::IoError, "  ", &BTreeMap::new(), &held);
    assert_eq!(err.message, "  ");
    let message = "\u{9810} password=x";
    let err = wefton_error(ErrorCode::IoError, message, &BTreeMap::new(), &held);
    assert_eq!(err.message, "\u{9810} password=***");
}

#[test]
fn edge_wefton_error_details_value_cases() {
    let held = held_value_registry();
    let kept = [
        ("empty", s("")),
        ("blank", s("  ")),
        ("zero", int(0)),
        ("absent", JsonValue::Null),
        ("extra", s("v")),
        ("negative", int(-1)),
        ("note", s("\u{9810}")),
        ("first", s("x")),
        ("second", s("x")),
    ];
    let details: BTreeMap<String, JsonValue> = kept
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect();
    let err = wefton_error(ErrorCode::IoError, "m", &details, &held);
    assert_eq!(err.details, details);
    let list = JsonValue::Array(vec![obj(vec![("token", s("x"))])]);
    let details = [("list".to_string(), list)].into_iter().collect();
    let err = wefton_error(ErrorCode::IoError, "m", &details, &held);
    let masked = JsonValue::Array(vec![obj(vec![("token", s("***"))])]);
    assert_eq!(err.details.get("list"), Some(&masked));
}

#[test]
fn edge_wefton_error_duplicate_held_value() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "s3cr3t-v");
    register_held_value(&mut held, "s3cr3t-v");
    let err = wefton_error(ErrorCode::IoError, "x s3cr3t-v", &BTreeMap::new(), &held);
    assert_eq!(err.message, "x ***");
}

#[test]
// gitrepo-reviewed: listjoin_person_argument_b
fn listjoin_person_argument_b() {
    let path = std::path::Path::new("/listjoin-person-b");
    let repo = wefton_foundation::git_repo::GitRepo::person_argument(path);
    assert_eq!(repo.known_source(), Some(path));
}
