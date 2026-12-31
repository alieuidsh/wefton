use std::collections::BTreeMap;
use wefton_foundation::core_error::{
    ErrorCode, JsonNumber, JsonValue, WeftonError, error_code_text, wefton_error,
};
use wefton_foundation::core_ids::{is_task_id, new_id, opaque_id_text, validate_id};
use wefton_foundation::core_path_key::{path_key, path_key_text, paths_case_insensitive};
use wefton_foundation::name_bounds::{
    Check, agent_name_text, check_agent_name, check_identifier, identifier_text, max_report_items,
    require_int, require_string, require_text, validate_checks,
};
use wefton_foundation::redact::{
    finish_secret_redaction, held_value_registry, redaction_stream, register_held_value,
    scrub_secret_chunk, scrub_secrets, unregister_held_value,
};
use wefton_foundation::server_depth::exceeds_json_depth;

const HEX32: &str = "0123456789abcdef0123456789abcdef";
const IDENTIFIER_MESSAGE: &str = "identifier must match /^[A-Za-z0-9._:-]{1,128}$/";
const NAME_INVALID: &str =
    "name must be 1 to 64 characters of letters, digits, . _ - (reason: name_invalid)";
const NAME_LOOKS_LIKE_ID: &str = "a name must not look like an id (a lowercase prefix, _ and hex digits) (reason: name_looks_like_id)";
const CHECK_ITEM: &str = "each check needs a name and an integer exitCode";
const CHECK_LIST: &str = "checks must be an array of at most 100 objects";

fn s(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}

fn int(n: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(n))
}

fn float(f: f64) -> JsonValue {
    JsonValue::Number(JsonNumber::Float(f))
}

fn check(name: JsonValue, exit_code: JsonValue) -> JsonValue {
    let entries = [
        ("name".to_string(), name),
        ("exitCode".to_string(), exit_code),
    ];
    JsonValue::Object(entries.into_iter().collect())
}

fn invalid(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

fn name_refusal(message: &str, reason: &str) -> Option<WeftonError> {
    let mut err = invalid(message);
    err.details.insert("reason".to_string(), s(reason));
    Some(err)
}

fn accepted_name(name: &str) -> Option<String> {
    check_agent_name(name)
        .ok()
        .map(|n| agent_name_text(&n).to_string())
}

fn accepted_identifier(value: &str) -> Option<String> {
    check_identifier(value)
        .ok()
        .map(|i| identifier_text(&i).to_string())
}

fn nested_arrays(levels: usize) -> JsonValue {
    let mut value = JsonValue::Array(Vec::new());
    for _ in 1..levels {
        value = JsonValue::Array(vec![value]);
    }
    value
}

fn dismantle(mut value: JsonValue) {
    loop {
        let next = match &mut value {
            JsonValue::Array(items) => items.pop(),
            JsonValue::Object(map) => map.pop_first().map(|(_, v)| v),
            _ => None,
        };
        match next {
            Some(inner) => value = inner,
            None => break,
        }
    }
}

fn chunked(chunks: &[&str], held: &wefton_foundation::redact::HeldValueRegistry) -> Vec<String> {
    let mut stream = redaction_stream();
    let mut pieces: Vec<String> = chunks
        .iter()
        .map(|chunk| scrub_secret_chunk(&mut stream, chunk, held))
        .collect();
    pieces.push(finish_secret_redaction(stream, held));
    pieces
}

#[test]
fn e1_7_error_code_has_no_unsafe_member() {
    let arms = |code: ErrorCode| match code {
        ErrorCode::InvalidInput => 1,
        ErrorCode::NotFound => 2,
        ErrorCode::Conflict => 3,
        ErrorCode::Forbidden => 4,
        ErrorCode::ApprovalRequired => 5,
        ErrorCode::LimitExceeded => 6,
        ErrorCode::CycleDetected => 7,
        ErrorCode::InvalidTransition => 8,
        ErrorCode::StaleEpoch => 9,
        ErrorCode::Unsupported => 10,
        ErrorCode::PluginNotReady => 11,
        ErrorCode::Incompatible => 12,
        ErrorCode::IntegrityFailure => 13,
        ErrorCode::IoError => 14,
    };
    let codes = [
        ErrorCode::InvalidInput,
        ErrorCode::NotFound,
        ErrorCode::Conflict,
        ErrorCode::Forbidden,
        ErrorCode::ApprovalRequired,
        ErrorCode::LimitExceeded,
        ErrorCode::CycleDetected,
        ErrorCode::InvalidTransition,
        ErrorCode::StaleEpoch,
        ErrorCode::Unsupported,
        ErrorCode::PluginNotReady,
        ErrorCode::Incompatible,
        ErrorCode::IntegrityFailure,
        ErrorCode::IoError,
    ];
    let numbers: Vec<i32> = codes.iter().map(|c| arms(*c)).collect();
    assert_eq!(numbers, (1..=14).collect::<Vec<_>>());
    for code in codes {
        let text = error_code_text(code);
        for forbidden in [
            "EUNSAFE",
            "EBOUNDARYUNSUPPORTED",
            "filesystem_boundary_unavailable",
        ] {
            assert_ne!(text, forbidden);
        }
    }
}

#[test]
fn ctl_new_id_one_letter_prefix() {
    let id = new_id("a").expect("one lowercase letter is a valid prefix");
    assert_eq!(opaque_id_text(&id).len(), 34);
    assert!(opaque_id_text(&id).starts_with("a_"));
    assert!(
        opaque_id_text(&id)[2..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
}

#[test]
fn ctl_validate_id_task_hex32() {
    assert_eq!(validate_id(&format!("task_{HEX32}")), Ok(()));
}

#[test]
fn ctl_validate_id_lowercase_last_hex() {
    assert_eq!(validate_id(&format!("task_{}a", &HEX32[..31])), Ok(()));
}

#[test]
fn ctl_is_task_id_same_suffix_task_prefix() {
    assert!(is_task_id(&format!("task_{HEX32}")));
}

#[test]
fn ctl_check_agent_name_one_char() {
    assert_eq!(accepted_name("a"), Some("a".to_string()));
    assert_eq!(accepted_name("A"), Some("A".to_string()));
}

#[test]
fn ctl_check_agent_name_badname() {
    assert_eq!(accepted_name("badname"), Some("badname".to_string()));
}

#[test]
fn ctl_check_agent_name_three_ascii() {
    assert_eq!(accepted_name("abc"), Some("abc".to_string()));
}

#[test]
fn ctl_check_agent_name_non_hex_last_suffix_char() {
    let name = format!("agent_{}G", &HEX32[..31]);
    assert_eq!(accepted_name(&name), Some(name.clone()));
}

#[test]
fn ctl_check_identifier_one_char() {
    assert_eq!(accepted_identifier("a"), Some("a".to_string()));
}

#[test]
fn ctl_check_identifier_dots_and_underscores() {
    assert_eq!(
        accepted_identifier(".._.._etc"),
        Some(".._.._etc".to_string())
    );
}

#[test]
fn ctl_check_identifier_underscore() {
    assert_eq!(accepted_identifier("agent_a"), Some("agent_a".to_string()));
}

#[test]
fn ctl_require_string_padded_letter() {
    assert_eq!(require_string(&s(" x "), "title"), Ok(" x ".to_string()));
}

#[test]
fn ctl_require_string_digit_string() {
    assert_eq!(require_string(&s("1"), "title"), Ok("1".to_string()));
}

#[test]
fn ctl_require_text_under_max_ten() {
    assert_eq!(
        require_text(&s("abc"), "summary", 10),
        Ok("abc".to_string())
    );
}

#[test]
fn ctl_require_text_numeric_string() {
    assert_eq!(require_text(&s("3"), "summary", 10), Ok("3".to_string()));
}

#[test]
fn ctl_require_int_equal_bounds() {
    assert_eq!(require_int(&int(1), "n", 1, Some(1)), Ok(1));
}

#[test]
fn ctl_validate_checks_whole_float() {
    let checks = JsonValue::Array(vec![check(s("build"), float(1.0))]);
    let expected = vec![Check {
        name: "build".to_string(),
        exit_code: 1,
    }];
    assert_eq!(validate_checks(&checks), Ok(expected));
}

#[test]
fn ctl_validate_checks_unsigned_exit() {
    let checks = JsonValue::Array(vec![check(
        s("build"),
        JsonValue::Number(JsonNumber::Unsigned(0)),
    )]);
    let expected = vec![Check {
        name: "build".to_string(),
        exit_code: 0,
    }];
    assert_eq!(validate_checks(&checks), Ok(expected));
}

#[test]
fn ctl_validate_checks_numeric_name() {
    let checks = JsonValue::Array(vec![check(s("1"), int(0))]);
    let expected = vec![Check {
        name: "1".to_string(),
        exit_code: 0,
    }];
    assert_eq!(validate_checks(&checks), Ok(expected));
}

#[test]
fn ctl_require_int_whole_float() {
    assert_eq!(require_int(&float(1.0), "n", 1, Some(5)), Ok(1));
}

#[test]
fn ctl_require_int_three() {
    assert_eq!(require_int(&int(3), "n", 1, Some(5)), Ok(3));
}

#[test]
fn f2_new_id_rejects_uppercase_prefix() {
    let err = Some(invalid("invalid id prefix: Task"));
    assert_eq!(new_id("Task").err(), err);
}

#[test]
fn f2_new_id_rejects_hyphen_prefix() {
    let err = Some(invalid("invalid id prefix: task-"));
    assert_eq!(new_id("task-").err(), err);
}

#[test]
fn f2_new_id_rejects_empty_prefix() {
    assert_eq!(new_id("").err(), Some(invalid("invalid id prefix: ")));
}

#[test]
fn f2_new_id_rejects_digit_in_prefix() {
    let err = Some(invalid("invalid id prefix: task1"));
    assert_eq!(new_id("task1").err(), err);
}

fn id_refusal(value: &str) -> Result<(), WeftonError> {
    Err(invalid(&format!("invalid id: {value}")))
}

#[test]
fn f2_validate_id_rejects_uppercase_prefix() {
    let value = format!("Task_{HEX32}");
    assert_eq!(validate_id(&value), id_refusal(&value));
}

#[test]
fn f2_validate_id_rejects_hyphen_separator() {
    let value = format!("task-{HEX32}");
    assert_eq!(validate_id(&value), id_refusal(&value));
}

#[test]
fn f2_validate_id_rejects_empty() {
    assert_eq!(validate_id(""), id_refusal(""));
}

#[test]
fn f2_validate_id_rejects_31_hex_digits() {
    let value = format!("task_{}", &HEX32[..31]);
    assert_eq!(validate_id(&value), id_refusal(&value));
}

#[test]
fn f2_validate_id_rejects_uppercase_hex() {
    let value = format!("task_{}A", &HEX32[..31]);
    assert_eq!(validate_id(&value), id_refusal(&value));
}

#[test]
fn f15_is_task_id_false_for_agent_id() {
    let agent = new_id("agent").expect("valid prefix");
    let suffix = opaque_id_text(&agent).strip_prefix("agent_").unwrap_or("");
    assert!(is_task_id(&format!("task_{suffix}")));
    assert!(!is_task_id(opaque_id_text(&agent)));
    assert!(!is_task_id(&format!("agent_{HEX32}")));
}

#[test]
fn f5_rust_os_names_are_not_case_insensitive() {
    assert!(!paths_case_insensitive("windows"));
    assert!(!paths_case_insensitive("macos"));
    assert_eq!(path_key_text(&path_key("/ABC", "windows")), "/ABC");
    assert_eq!(path_key_text(&path_key("/ABC", "win32")), "/abc");
}

#[test]
fn f15_check_agent_name_rejects_empty() {
    let err = name_refusal(NAME_INVALID, "name_invalid");
    assert_eq!(check_agent_name("").err(), err);
}

#[test]
fn f15_check_agent_name_rejects_65_chars() {
    let err = name_refusal(NAME_INVALID, "name_invalid");
    assert_eq!(check_agent_name(&"a".repeat(65)).err(), err);
}

#[test]
fn f15_check_agent_name_rejects_space() {
    let err = name_refusal(NAME_INVALID, "name_invalid");
    assert_eq!(check_agent_name("bad name").err(), err);
}

#[test]
fn f15_check_agent_name_rejects_non_ascii() {
    let err = name_refusal(NAME_INVALID, "name_invalid");
    assert_eq!(check_agent_name("工程師").err(), err);
}

#[test]
fn f15_check_agent_name_rejects_id_shaped() {
    let err = name_refusal(NAME_LOOKS_LIKE_ID, "name_looks_like_id");
    assert_eq!(check_agent_name(&format!("agent_{HEX32}")).err(), err);
}

#[test]
fn f15_check_agent_name_rejects_four_hex_id_shape() {
    let err = name_refusal(NAME_LOOKS_LIKE_ID, "name_looks_like_id");
    assert_eq!(check_agent_name("task_beef").err(), err);
}

#[test]
fn f15_check_agent_name_accepts_three_hex_suffix() {
    assert_eq!(accepted_name("task_bee"), Some("task_bee".to_string()));
}

#[test]
fn f21_check_identifier_accepts_128_chars() {
    let value = "a".repeat(128);
    let checked = check_identifier(&value).expect("128 characters are allowed");
    assert_eq!(identifier_text(&checked), value);
}

#[test]
fn f21_check_identifier_rejects_129_chars() {
    let err = check_identifier(&"a".repeat(129)).err();
    assert_eq!(err, Some(invalid(IDENTIFIER_MESSAGE)));
}

#[test]
fn f21_check_identifier_rejects_empty() {
    let err = Some(invalid(IDENTIFIER_MESSAGE));
    assert_eq!(check_identifier("").err(), err);
}

#[test]
fn f21_check_identifier_rejects_path_syntax() {
    let err = Some(invalid(IDENTIFIER_MESSAGE));
    assert_eq!(check_identifier("../../etc").err(), err);
}

#[test]
fn f21_check_identifier_rejects_space() {
    let err = Some(invalid(IDENTIFIER_MESSAGE));
    assert_eq!(check_identifier("agent a").err(), err);
}

#[test]
fn f15_require_string_rejects_blank() {
    let err = invalid("title must be a non-empty string");
    assert_eq!(require_string(&s("   "), "title"), Err(err));
}

#[test]
fn f15_require_string_rejects_non_string() {
    let err = invalid("title must be a non-empty string");
    assert_eq!(require_string(&int(1), "title"), Err(err));
}

#[test]
fn f15_require_text_accepts_exactly_max() {
    assert_eq!(require_text(&s("abc"), "summary", 3), Ok("abc".to_string()));
}

#[test]
fn f15_require_text_rejects_over_max() {
    let err = invalid("summary must be at most 3 characters");
    assert_eq!(require_text(&s("abcd"), "summary", 3), Err(err));
}

#[test]
fn f15_require_text_counts_characters_not_bytes() {
    let value = require_text(&s("預設關"), "summary", 3);
    assert_eq!(value, Ok("預設關".to_string()));
}

#[test]
fn f15_require_text_rejects_blank() {
    let err = invalid("summary must be a non-empty string");
    assert_eq!(require_text(&s(""), "summary", 10), Err(err));
}

#[test]
fn f15_require_text_counts_utf16_units() {
    let err = invalid("summary must be at most 3 characters");
    assert_eq!(require_text(&s("ab😀"), "summary", 3), Err(err));
}

#[test]
fn f15_require_int_accepts_inclusive_bounds() {
    assert_eq!(require_int(&int(1), "n", 1, Some(5)), Ok(1));
    assert_eq!(require_int(&int(5), "n", 1, Some(5)), Ok(5));
}

const RANGE_1_5: &str = "n must be an integer in [1, 5]";

#[test]
fn f15_require_int_rejects_below_min() {
    assert_eq!(
        require_int(&int(0), "n", 1, Some(5)),
        Err(invalid(RANGE_1_5))
    );
}

#[test]
fn f15_require_int_rejects_above_max() {
    assert_eq!(
        require_int(&int(6), "n", 1, Some(5)),
        Err(invalid(RANGE_1_5))
    );
}

#[test]
fn f15_require_int_rejects_float() {
    assert_eq!(
        require_int(&float(1.5), "n", 1, Some(5)),
        Err(invalid(RANGE_1_5))
    );
}

#[test]
fn f15_require_int_rejects_numeric_string() {
    assert_eq!(
        require_int(&s("3"), "n", 1, Some(5)),
        Err(invalid(RANGE_1_5))
    );
}

#[test]
fn f15_require_int_default_max_accepts_safe_integer() {
    let max = 9_007_199_254_740_991;
    assert_eq!(require_int(&int(max), "n", 0, None), Ok(max));
}

#[test]
fn f15_require_int_default_max_rejects_above() {
    let err = invalid("n must be an integer in [0, 9007199254740991]");
    assert_eq!(
        require_int(&int(9_007_199_254_740_992), "n", 0, None),
        Err(err)
    );
}

fn valid_checks(n: usize) -> JsonValue {
    JsonValue::Array((0..n).map(|_| check(s("build"), int(0))).collect())
}

#[test]
fn f15_validate_checks_accepts_100_items() {
    let build = Check {
        name: "build".to_string(),
        exit_code: 0,
    };
    let expected = vec![build; max_report_items()];
    assert_eq!(validate_checks(&valid_checks(100)), Ok(expected));
}

#[test]
fn f15_validate_checks_rejects_101_items() {
    assert_eq!(
        validate_checks(&valid_checks(101)),
        Err(invalid(CHECK_LIST))
    );
}

#[test]
fn f15_validate_checks_rejects_non_array() {
    let checks = check(s("build"), int(0));
    assert_eq!(validate_checks(&checks), Err(invalid(CHECK_LIST)));
}

#[test]
fn f15_validate_checks_rejects_non_object_item() {
    let checks = JsonValue::Array(vec![s("build")]);
    assert_eq!(validate_checks(&checks), Err(invalid(CHECK_LIST)));
}

#[test]
fn f15_validate_checks_rejects_missing_name() {
    let item = JsonValue::Object([("exitCode".to_string(), int(0))].into_iter().collect());
    let checks = JsonValue::Array(vec![item]);
    assert_eq!(validate_checks(&checks), Err(invalid(CHECK_ITEM)));
}

#[test]
fn f15_validate_checks_rejects_blank_name() {
    let checks = JsonValue::Array(vec![check(s(" "), int(0))]);
    assert_eq!(validate_checks(&checks), Err(invalid(CHECK_ITEM)));
}

#[test]
fn f15_validate_checks_rejects_string_exit() {
    let checks = JsonValue::Array(vec![check(s("build"), s("0"))]);
    assert_eq!(validate_checks(&checks), Err(invalid(CHECK_ITEM)));
}

#[test]
fn s_scrub_unregistered_value_kept() {
    let mut held = held_value_registry();
    let slot = register_held_value(&mut held, "Held-Value-9x");
    let text = "using Held-Value-9x now";
    assert_eq!(scrub_secrets(text, &held), "using *** now");
    unregister_held_value(&mut held, slot);
    assert_eq!(scrub_secrets(text, &held), text);
}

#[test]
fn s_scrub_truncated_credential_masked_at_finish() {
    let pieces = chunked(&["retry password=hunt"], &held_value_registry());
    assert_eq!(pieces.concat(), "retry password=***");
    assert!(pieces.iter().all(|p| !p.contains("hunt")), "{pieces:?}");
}

#[test]
fn s_scrub_held_value_truncated_at_finish() {
    let mut held = held_value_registry();
    register_held_value(&mut held, "Held-Value-9x");
    let pieces = chunked(&["x Held-Val"], &held);
    assert_eq!(pieces.concat(), "x ***");
    assert!(pieces.iter().all(|p| !p.contains("Held-Val")), "{pieces:?}");
}

#[test]
fn s_scrub_empty_held_value_ignored() {
    let mut held = held_value_registry();
    let slot = register_held_value(&mut held, "");
    let message = "write failed for disk";
    let err = wefton_error(ErrorCode::IoError, message, &BTreeMap::new(), &held);
    assert_eq!(err.message, message);
    assert_eq!(scrub_secrets("plain text", &held), "plain text");
    unregister_held_value(&mut held, slot);
    assert_eq!(scrub_secrets("plain text", &held), "plain text");
}

#[test]
fn edge_depth_63_not_exceeded() {
    let value = nested_arrays(63);
    assert!(!exceeds_json_depth(&value, None));
    dismantle(value);
}

#[test]
fn f39_depth_64_not_exceeded() {
    let value = nested_arrays(64);
    assert!(!exceeds_json_depth(&value, None));
    dismantle(value);
}

#[test]
fn f39_depth_65_exceeded() {
    let value = nested_arrays(65);
    assert!(exceeds_json_depth(&value, None));
    dismantle(value);
}

#[test]
fn f39_object_levels_count() {
    let mut value = JsonValue::Object(BTreeMap::new());
    for _ in 1..64 {
        value = JsonValue::Object([("a".to_string(), value)].into_iter().collect());
    }
    assert!(!exceeds_json_depth(&value, None));
    value = JsonValue::Object([("a".to_string(), value)].into_iter().collect());
    assert!(exceeds_json_depth(&value, None));
    dismantle(value);
}

#[test]
fn f39_depth_10000_iterative() {
    let value = nested_arrays(10_000);
    assert!(exceeds_json_depth(&value, None));
    assert!(!exceeds_json_depth(&value, Some(10_000)));
    assert!(exceeds_json_depth(&value, Some(9_999)));
    dismantle(value);
}
