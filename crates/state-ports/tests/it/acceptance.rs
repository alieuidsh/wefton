use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_foundation::redact::{
    HeldValueRegistry, held_value_registry, register_held_value, unregister_held_value,
};
use wefton_state_ports::audit::{sanitize_audit_event, sanitized_audit_event_value};
use wefton_state_ports::credentials::{credential_reference, credential_reference_text};
use wefton_state_ports::store::default_lock_options;

const HEX: &str = "0123456789ABCDEF0123456789ABCDEF";
const MASK: &str = "***";
const NUL: JsonValue = JsonValue::Null;

fn s(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}

fn n(value: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(value))
}

fn obj(pairs: &[(&str, JsonValue)]) -> JsonValue {
    let map = pairs.iter().map(|(k, v)| (k.to_string(), v.clone()));
    JsonValue::Object(map.collect())
}

fn list(items: &[JsonValue]) -> JsonValue {
    JsonValue::Array(items.to_vec())
}

fn nest(count: usize, leaf: JsonValue) -> JsonValue {
    let mut value = leaf;
    for _ in 0..count {
        let mut map = BTreeMap::new();
        map.insert("a".to_string(), value);
        value = JsonValue::Object(map);
    }
    value
}

fn nest_arrays(count: usize, leaf: JsonValue) -> JsonValue {
    let mut value = leaf;
    for _ in 0..count {
        value = JsonValue::Array(vec![value]);
    }
    value
}

fn dismantle(value: JsonValue) {
    let mut stack = vec![value];
    while let Some(node) = stack.pop() {
        match node {
            JsonValue::Array(items) => stack.extend(items),
            JsonValue::Object(map) => stack.extend(map.into_values()),
            _ => {}
        }
    }
}

fn held_with(values: &[&str]) -> HeldValueRegistry {
    let mut registry = held_value_registry();
    for value in values {
        register_held_value(&mut registry, value);
    }
    registry
}

fn run(
    names: (&str, &str),
    fields: (&JsonValue, &JsonValue, &JsonValue),
    held: &HeldValueRegistry,
) -> Result<JsonValue, WeftonError> {
    let (actor, action) = names;
    let (scope, correlation_id, data) = fields;
    sanitize_audit_event(actor, action, scope, correlation_id, data, held)
        .map(|event| sanitized_audit_event_value(&event).clone())
}

fn expect_ok(result: Result<JsonValue, WeftonError>) -> JsonValue {
    match result {
        Ok(value) => value,
        Err(error) => panic!("expected Ok, got {error:?}"),
    }
}

fn event_value(scope: &JsonValue, correlation_id: &JsonValue, data: &JsonValue) -> JsonValue {
    let names = ("human:test", "config.set");
    expect_ok(run(
        names,
        (scope, correlation_id, data),
        &held_value_registry(),
    ))
}

fn data_value(data: &JsonValue) -> JsonValue {
    event_value(&NUL, &NUL, data)
}

fn held_value(held: &HeldValueRegistry, data: &JsonValue) -> JsonValue {
    expect_ok(run(("human:test", "config.set"), (&NUL, &NUL, data), held))
}

fn refusal(scope: &JsonValue, correlation_id: &JsonValue, data: &JsonValue) -> WeftonError {
    let names = ("human:test", "config.set");
    match run(names, (scope, correlation_id, data), &held_value_registry()) {
        Err(error) => error,
        Ok(value) => panic!("expected Err, got {value:?}"),
    }
}

fn data_refusal_code(data: &JsonValue) -> ErrorCode {
    refusal(&NUL, &NUL, data).code
}

fn at<'a>(value: &'a JsonValue, path: &[&str]) -> Option<&'a JsonValue> {
    let mut current = value;
    for step in path {
        current = match current {
            JsonValue::Object(map) => map.get(*step)?,
            JsonValue::Array(items) => items.get(step.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

fn keys(value: &JsonValue) -> Vec<String> {
    match value {
        JsonValue::Object(map) => map.keys().cloned().collect(),
        _ => Vec::new(),
    }
}

fn text(value: &JsonValue) -> String {
    format!("{value:?}")
}

fn details_text(error: &WeftonError) -> String {
    let parts: Vec<String> = error.details.values().map(text).collect();
    parts.join(" ")
}

fn is_object(value: Option<&JsonValue>) -> bool {
    matches!(value, Some(JsonValue::Object(_)))
}

fn ref_error(input: &str) -> WeftonError {
    match credential_reference(input) {
        Err(error) => error,
        Ok(_) => panic!("a reference that must be refused was accepted"),
    }
}

fn ref_code(input: &str) -> ErrorCode {
    ref_error(input).code
}

fn with_prefix(suffix: &str) -> String {
    format!("WEFTON_SAVED_API_{suffix}")
}

#[test]
fn f3_masks_credential_key_in_data() {
    let v = data_value(&obj(&[("password", s("hunter2")), ("note", s("ok"))]));
    assert_eq!(at(&v, &["data", "password"]), Some(&s(MASK)));
    assert_eq!(at(&v, &["data", "note"]), Some(&s("ok")));
    let names = vec!["note".to_string(), "password".to_string()];
    assert_eq!(at(&v, &["data"]).map(keys), Some(names));
}

#[test]
fn f3_masks_credential_key_recursively() {
    let nested = obj(&[("password", s("p")), ("ok", n(1))]);
    let v = data_value(&obj(&[("apiToken", s("abc")), ("nested", nested)]));
    assert_eq!(at(&v, &["data", "apiToken"]), Some(&s(MASK)));
    assert_eq!(at(&v, &["data", "nested", "password"]), Some(&s(MASK)));
    assert_eq!(at(&v, &["data", "nested", "ok"]), Some(&n(1)));
}

#[test]
fn f3_masks_credential_key_inside_array_element() {
    let items = [obj(&[("Authorization", s("z"))]), obj(&[("keep", s("y"))])];
    let v = data_value(&obj(&[("list", list(&items))]));
    assert_eq!(
        at(&v, &["data", "list", "0", "Authorization"]),
        Some(&s(MASK))
    );
    assert_eq!(at(&v, &["data", "list", "1", "keep"]), Some(&s("y")));
}

#[test]
fn f3_masks_widened_key_set_case_insensitive() {
    let masked = [
        "authorization",
        "auth",
        "cookie",
        "accessKey",
        "access_key",
        "dsn",
        "connection_string",
        "credential",
        "credentials",
        "AUTHORIZATION",
    ];
    let mut pairs: Vec<(&str, JsonValue)> = masked.iter().map(|k| (*k, s("value"))).collect();
    pairs.push(("visible", n(1)));
    let v = data_value(&obj(&pairs));
    for key in masked {
        assert_eq!(at(&v, &["data", key]), Some(&s(MASK)), "key {key}");
    }
    assert_eq!(at(&v, &["data", "visible"]), Some(&n(1)));
}

#[test]
fn f3_masks_credential_key_whole_value() {
    let token = obj(&[("a", n(1)), ("b", list(&[n(2)]))]);
    let v = data_value(&obj(&[("token", token)]));
    assert_eq!(at(&v, &["data", "token"]), Some(&s(MASK)));
}

#[test]
fn f3_masks_broad_substring_keys() {
    let v = data_value(&obj(&[("max_tokens", n(9)), ("author", s("x"))]));
    assert_eq!(at(&v, &["data", "max_tokens"]), Some(&s(MASK)));
    assert_eq!(at(&v, &["data", "author"]), Some(&s(MASK)));
}

#[test]
fn f3_keeps_token_count_metrics() {
    let pairs = [
        ("tokensBefore", n(120)),
        ("tokensAfter", n(80)),
        ("promptEstimatedTokens", n(5)),
    ];
    let v = data_value(&obj(&pairs));
    assert_eq!(at(&v, &["data", "tokensBefore"]), Some(&n(120)));
    assert_eq!(at(&v, &["data", "tokensAfter"]), Some(&n(80)));
    assert_eq!(at(&v, &["data", "promptEstimatedTokens"]), Some(&n(5)));
}

#[test]
fn f3_masks_prompt_metric_when_not_plain_count() {
    let path = ["data", "promptEstimatedTokens"];
    let negative = data_value(&obj(&[("promptEstimatedTokens", n(-1))]));
    assert_eq!(at(&negative, &path), Some(&s(MASK)));
    let as_text = data_value(&obj(&[("promptEstimatedTokens", s("5"))]));
    assert_eq!(at(&as_text, &path), Some(&s(MASK)));
}

#[test]
fn f3_keeps_non_credential_values_verbatim() {
    let data = obj(&[
        ("count", n(2)),
        ("ok", JsonValue::Bool(true)),
        ("none", NUL),
        ("list", list(&[n(1), s("a")])),
        ("visible", s("plain text")),
    ]);
    let v = data_value(&data);
    assert_eq!(at(&v, &["data"]), Some(&data));
}

#[test]
fn f3_scrubs_bearer_in_data_strings() {
    let data = obj(&[
        ("note", s("sent Bearer abc.DEF-123_x~+/=== to peer")),
        ("nested", list(&[s("Bearer tok1")])),
    ]);
    let v = data_value(&data);
    assert_eq!(
        at(&v, &["data", "note"]),
        Some(&s("sent Bearer *** to peer"))
    );
    assert_eq!(at(&v, &["data", "nested", "0"]), Some(&s("Bearer ***")));
}

#[test]
fn f3_masks_passphrase_pwd_and_scrubs_strings() {
    let ghp = "ghp\x5fabcdefghijklmnopqrstuvwxyz0123456789";
    let data = obj(&[
        ("passphrase", s("correct horse")),
        ("PWD", s("x")),
        ("note", s("login with password=hunter2 then retry")),
        ("url", s("clone https://user:s3cretpw@example.com/repo.git")),
        ("list", list(&[s(&format!("token {ghp}"))])),
        ("visible", s("plain text")),
    ]);
    let v = data_value(&data);
    assert_eq!(at(&v, &["data", "passphrase"]), Some(&s(MASK)));
    assert_eq!(at(&v, &["data", "PWD"]), Some(&s(MASK)));
    assert_eq!(at(&v, &["data", "visible"]), Some(&s("plain text")));
    let rendered = text(&v);
    for secret in ["correct horse", "hunter2", "s3cretpw", ghp] {
        assert!(!rendered.contains(secret), "{secret} leaked");
    }
}

#[test]
fn f3_scrubs_actor_and_action() {
    let names = ("agent:Bearer abc.DEF-123_x", "login password=hunter2");
    let v = expect_ok(run(names, (&NUL, &NUL, &NUL), &held_value_registry()));
    let rendered = text(&v);
    assert!(!rendered.contains("abc.DEF-123_x"));
    assert!(!rendered.contains("hunter2"));
}

#[test]
fn f3_scrubs_scope_and_correlation_strings() {
    let scope = s("clone https://user:s3cretpw@example.com/repo.git");
    let ghp = "ghp\x5fabcdefghijklmnopqrstuvwxyz0123456789";
    let rendered = text(&event_value(&scope, &s(ghp), &NUL));
    assert!(!rendered.contains("s3cretpw"));
    assert!(!rendered.contains(ghp));
}

#[test]
fn f3_masks_credential_key_in_scope_object() {
    let inner = obj(&[("api_key", s("k")), ("ok", n(2))]);
    let scope = obj(&[("password", s("p")), ("n", inner)]);
    let v = event_value(&scope, &NUL, &NUL);
    assert_eq!(at(&v, &["scope", "password"]), Some(&s(MASK)));
    assert_eq!(at(&v, &["scope", "n", "api_key"]), Some(&s(MASK)));
    assert_eq!(at(&v, &["scope", "n", "ok"]), Some(&n(2)));
}

#[test]
fn f3_masks_credential_key_in_correlation_object() {
    let v = event_value(&NUL, &obj(&[("token", s("t")), ("id", s("c-1"))]), &NUL);
    assert_eq!(at(&v, &["correlationId", "token"]), Some(&s(MASK)));
    assert_eq!(at(&v, &["correlationId", "id"]), Some(&s("c-1")));
}

#[test]
fn f3_scrubs_held_value_in_data_string() {
    let held = held_with(&["zz-held-9917"]);
    let v = held_value(&held, &obj(&[("note", s("before zz-held-9917 after"))]));
    assert_eq!(at(&v, &["data", "note"]), Some(&s("before *** after")));
}

#[test]
fn f3_scrubs_held_value_in_actor() {
    let held = held_with(&["zz-held-9917"]);
    let v = expect_ok(run(
        ("zz-held-9917", "config.set"),
        (&NUL, &NUL, &NUL),
        &held,
    ));
    assert_eq!(at(&v, &["actor"]), Some(&s(MASK)));
}

#[test]
fn f3_empty_registry_leaves_held_text_alone() {
    let v = data_value(&obj(&[("note", s("before zz-held-9917 after"))]));
    assert_eq!(
        at(&v, &["data", "note"]),
        Some(&s("before zz-held-9917 after"))
    );
}

#[test]
fn f3_keys_are_not_scrubbed() {
    let held = held_with(&["zz-held-9917"]);
    let v = held_value(&held, &obj(&[("zz-held-9917", n(1))]));
    let names = vec!["zz-held-9917".to_string()];
    assert_eq!(at(&v, &["data"]).map(keys), Some(names));
    assert_eq!(at(&v, &["data", "zz-held-9917"]), Some(&n(1)));
}

#[test]
fn f3_event_value_has_five_named_fields() {
    let v = data_value(&obj(&[]));
    assert!(matches!(v, JsonValue::Object(_)));
    let names = ["action", "actor", "correlationId", "data", "scope"];
    assert_eq!(keys(&v), names);
    assert_eq!(at(&v, &["actor"]), Some(&s("human:test")));
    assert_eq!(at(&v, &["action"]), Some(&s("config.set")));
}

#[test]
fn f3_null_scope_and_correlation_stay_null() {
    let v = data_value(&obj(&[]));
    assert_eq!(at(&v, &["scope"]), Some(&NUL));
    assert_eq!(at(&v, &["correlationId"]), Some(&NUL));
}

#[test]
fn f3_null_data_becomes_empty_object() {
    let v = data_value(&NUL);
    assert_eq!(at(&v, &["data"]), Some(&obj(&[])));
    assert_eq!(at(&v, &["data"]).map(keys), Some(Vec::new()));
}

#[test]
fn f3_keeps_proto_key_as_plain_data() {
    let v = data_value(&obj(&[("__proto__", obj(&[("k", n(1))]))]));
    let names = vec!["__proto__".to_string()];
    assert_eq!(at(&v, &["data"]).map(keys), Some(names));
    assert_eq!(at(&v, &["data", "__proto__"]), Some(&obj(&[("k", n(1))])));
}

#[test]
fn f3_nonfinite_float_in_array_becomes_null() {
    let nan = JsonValue::Number(JsonNumber::Float(f64::NAN));
    let infinity = JsonValue::Number(JsonNumber::Float(f64::INFINITY));
    let v = data_value(&obj(&[("arr", list(&[nan, n(2), infinity]))]));
    assert_eq!(at(&v, &["data", "arr"]), Some(&list(&[NUL, n(2), NUL])));
}

#[test]
fn f3_keeps_u64_max_unnarrowed() {
    let big = JsonValue::Number(JsonNumber::Unsigned(u64::MAX));
    let v = data_value(&obj(&[("id", big.clone())]));
    assert_eq!(at(&v, &["data", "id"]), Some(&big));
    let found = at(&v, &["data", "id"]);
    assert!(matches!(
        found,
        Some(JsonValue::Number(JsonNumber::Unsigned(u64::MAX)))
    ));
}

#[test]
fn f3_data_at_depth_limit_accepted() {
    let data = nest(64, obj(&[]));
    let v = data_value(&data);
    assert!(is_object(at(&v, &["data"])));
    dismantle(data);
    dismantle(v);
}

#[test]
fn f3_data_one_past_depth_limit_rejected() {
    let data = nest(65, obj(&[]));
    assert_eq!(data_refusal_code(&data), ErrorCode::InvalidInput);
    dismantle(data);
}

#[test]
fn f3_data_64_objects_scalar_leaf_accepted() {
    let data = nest(64, s("leaf"));
    let v = data_value(&data);
    assert!(is_object(at(&v, &["data"])));
    dismantle(data);
    dismantle(v);
}

#[test]
fn f3_data_65_objects_scalar_leaf_rejected() {
    let data = nest(65, s("leaf"));
    assert_eq!(data_refusal_code(&data), ErrorCode::InvalidInput);
    dismantle(data);
}

#[test]
fn f3_array_nesting_counts_like_object_nesting() {
    let data = obj(&[("x", nest_arrays(64, n(1)))]);
    assert_eq!(data_refusal_code(&data), ErrorCode::InvalidInput);
    dismantle(data);
}

#[test]
fn f3_very_deep_data_rejected_without_overflow() {
    let control = nest(64, NUL);
    let passing = data_value(&control);
    assert!(is_object(at(&passing, &["data"])));
    dismantle(control);
    dismantle(passing);
    let data = nest(5000, NUL);
    assert_eq!(data_refusal_code(&data), ErrorCode::InvalidInput);
    dismantle(data);
}

#[test]
fn f3_null_leaf_at_limit_accepted() {
    let data = nest(64, NUL);
    let v = data_value(&data);
    assert!(is_object(at(&v, &["data"])));
    dismantle(data);
    dismantle(v);
}

#[test]
fn f3_scope_over_depth_rejected() {
    let scope = nest(65, s("leaf"));
    let correlation = nest(64, s("leaf"));
    let data = nest(64, s("leaf"));
    assert_eq!(
        refusal(&scope, &correlation, &data).code,
        ErrorCode::InvalidInput
    );
    dismantle(scope);
    dismantle(correlation);
    dismantle(data);
}

#[test]
fn f3_correlation_id_over_depth_rejected() {
    let (scope, correlation) = (nest(64, s("leaf")), nest(65, s("leaf")));
    let data = nest(64, s("leaf"));
    let error = refusal(&scope, &correlation, &data);
    assert_eq!(error.code, ErrorCode::InvalidInput);
    dismantle(scope);
    dismantle(correlation);
    dismantle(data);
}

#[test]
fn f3_depth_limit_is_per_field_not_summed() {
    let leaf = s("leaf");
    let (scope, correlation) = (nest(64, leaf.clone()), nest(64, leaf.clone()));
    let data = nest(64, leaf);
    let v = event_value(&scope, &correlation, &data);
    assert!(is_object(at(&v, &["scope"])));
    assert!(is_object(at(&v, &["correlationId"])));
    assert!(is_object(at(&v, &["data"])));
    for value in [scope, correlation, data, v] {
        dismantle(value);
    }
}

#[test]
fn f3_depth_error_carries_no_input_text() {
    let secret = "sk\x2dABCDEFGHIJKLMNOPQRSTUV";
    let control = nest(64, s(secret));
    let passing = data_value(&control);
    assert!(is_object(at(&passing, &["data"])));
    dismantle(control);
    dismantle(passing);
    let data = nest(65, s(secret));
    let error = refusal(&NUL, &NUL, &data);
    assert_eq!(error.code, ErrorCode::InvalidInput);
    for part in [secret, "ABCDEFGHIJKLMNOPQRSTUV", "sk-"] {
        assert!(!error.message.contains(part), "message holds {part}");
        assert!(!details_text(&error).contains(part), "details hold {part}");
    }
    dismantle(data);
}

#[test]
fn f3_secret_leaf_at_limit_accepted() {
    let secret = "sk\x2dABCDEFGHIJKLMNOPQRSTUV";
    let data = nest(64, s(secret));
    let v = data_value(&data);
    assert!(is_object(at(&v, &["data"])));
    dismantle(data);
    dismantle(v);
}

#[test]
fn f5_default_lock_options_are_10s_and_5s() {
    let options = default_lock_options();
    assert_eq!(options.timeout, std::time::Duration::from_secs(10));
    assert_eq!(options.stale_after, std::time::Duration::from_secs(5));
}

#[test]
fn f4_cred_ref_accepts_32_upper_hex_and_returns_text() {
    let input = with_prefix(HEX);
    assert_eq!(accepted_text(&input), input);
}

#[test]
fn f4_cred_ref_rejects_lowercase_hex() {
    let input = with_prefix(&HEX.to_lowercase());
    assert_eq!(ref_code(&input), ErrorCode::InvalidInput);
}

#[test]
fn f4_cred_ref_rejects_wrong_hex_length() {
    assert_eq!(ref_code(&with_prefix(&HEX[..31])), ErrorCode::InvalidInput);
    assert_eq!(
        ref_code(&with_prefix(&format!("{HEX}0"))),
        ErrorCode::InvalidInput
    );
}

#[test]
fn f4_cred_ref_rejects_non_hex_char() {
    let input = with_prefix(&format!("{}G", &HEX[..31]));
    assert_eq!(input.len(), "WEFTON_SAVED_API_".len() + 32);
    assert_eq!(ref_code(&input), ErrorCode::InvalidInput);
}

#[test]
fn f4_cred_ref_rejects_missing_prefix() {
    assert_eq!(ref_code(HEX), ErrorCode::InvalidInput);
}

#[test]
fn f4_cred_ref_rejects_lowercase_prefix() {
    let input = format!("wefton_saved_api_{HEX}");
    assert_eq!(ref_code(&input), ErrorCode::InvalidInput);
}

#[test]
fn f4_cred_ref_rejects_empty() {
    assert_eq!(ref_code(""), ErrorCode::InvalidInput);
}

#[test]
fn f4_cred_ref_rejects_surrounding_whitespace() {
    let good = with_prefix(HEX);
    assert_eq!(ref_code(&format!(" {good}")), ErrorCode::InvalidInput);
    assert_eq!(ref_code(&format!("{good}\n")), ErrorCode::InvalidInput);
}

#[test]
fn f4_cred_ref_rejects_store_file_name() {
    let input = format!("{}.dpapi", with_prefix(HEX));
    assert_eq!(ref_code(&input), ErrorCode::InvalidInput);
}

#[test]
fn f4_cred_ref_rejects_relative_path_forms() {
    let good = with_prefix(HEX);
    assert_eq!(
        ref_code(&format!("api-keys/{good}")),
        ErrorCode::InvalidInput
    );
    assert_eq!(ref_code(&format!("../{good}")), ErrorCode::InvalidInput);
}

#[test]
fn f4_cred_ref_rejects_absolute_path_form() {
    let input = format!("C:\\Users\\u\\{}", with_prefix(HEX));
    assert_eq!(ref_code(&input), ErrorCode::InvalidInput);
}

#[test]
fn f4_cred_ref_rejects_secret_and_does_not_echo() {
    let input = "sk\x2dlive-0123456789abcdef0123456789abcdef";
    let error = ref_error(input);
    assert_eq!(error.code, ErrorCode::InvalidInput);
    for part in [input, "sk-live", "0123456789abcdef"] {
        assert!(!error.message.contains(part), "message holds {part}");
        assert!(!details_text(&error).contains(part), "details hold {part}");
    }
}

fn in_every_field(value: &JsonValue) -> Vec<Option<JsonValue>> {
    let found = |v: JsonValue, field: &str| at(&v, &[field]).cloned();
    vec![
        found(event_value(value, &NUL, &NUL), "scope"),
        found(event_value(&NUL, value, &NUL), "correlationId"),
        found(event_value(&NUL, &NUL, value), "data"),
    ]
}

fn actor_and_action(name: &str) -> (Option<JsonValue>, Option<JsonValue>) {
    let v = expect_ok(run(
        (name, name),
        (&NUL, &NUL, &NUL),
        &held_value_registry(),
    ));
    (at(&v, &["actor"]).cloned(), at(&v, &["action"]).cloned())
}

fn kept_everywhere(value: &JsonValue) -> Vec<Option<JsonValue>> {
    vec![Some(value.clone()); 3]
}

#[test]
fn f3_text_edge_values_kept() {
    for text_value in ["", "  \t ", "代理:é"] {
        let both = (Some(s(text_value)), Some(s(text_value)));
        assert_eq!(actor_and_action(text_value), both);
        assert_eq!(
            in_every_field(&s(text_value)),
            kept_everywhere(&s(text_value))
        );
    }
}

#[test]
fn f3_empty_containers_kept() {
    assert_eq!(in_every_field(&obj(&[])), kept_everywhere(&obj(&[])));
    assert_eq!(in_every_field(&list(&[])), kept_everywhere(&list(&[])));
}

#[test]
fn f3_number_and_bool_values_kept() {
    for value in [n(0), n(-5), n(7), JsonValue::Bool(true)] {
        assert_eq!(in_every_field(&value), kept_everywhere(&value));
    }
}

#[test]
fn f3_depth_one_below_limit_accepted() {
    let value = nest(63, s("leaf"));
    for (field, v) in ["scope", "correlationId", "data"]
        .iter()
        .zip(in_every_field(&value))
    {
        assert!(is_object(v.as_ref()), "field {field}");
    }
    dismantle(value);
}

#[test]
fn f3_scope_at_limit_accepted() {
    let scope = nest(64, s("leaf"));
    let v = event_value(&scope, &NUL, &NUL);
    assert!(is_object(at(&v, &["scope"])));
    dismantle(scope);
    dismantle(v);
}

#[test]
fn f3_array_nesting_at_limit_accepted() {
    let data = obj(&[("x", nest_arrays(63, n(1)))]);
    let v = data_value(&data);
    assert!(matches!(at(&v, &["data", "x"]), Some(JsonValue::Array(_))));
    dismantle(data);
    dismantle(v);
}

#[test]
fn f3_duplicate_array_elements_kept() {
    let value = list(&[n(1), n(1), s("a"), s("a")]);
    assert_eq!(in_every_field(&value), kept_everywhere(&value));
}

#[test]
fn f3_null_correlation_id_stays_null() {
    let v = data_value(&obj(&[]));
    assert_eq!(at(&v, &["correlationId"]), Some(&NUL));
}

#[test]
fn f3_unrelated_keys_kept_in_scope_and_correlation_id() {
    let value = obj(&[("k", n(1)), ("z", s("v"))]);
    let found = in_every_field(&value);
    assert_eq!(found[..2], kept_everywhere(&value)[..2]);
}

#[test]
fn f3_registry_emptied_by_unregister_masks_nothing() {
    let data = obj(&[("note", s("a zz-held-9917 b"))]);
    let mut held = held_value_registry();
    let slot = register_held_value(&mut held, "zz-held-9917");
    let masked = held_value(&held, &data);
    assert_eq!(at(&masked, &["data", "note"]), Some(&s("a *** b")));
    unregister_held_value(&mut held, slot);
    let kept = held_value(&held, &data);
    assert_eq!(at(&kept, &["data", "note"]), Some(&s("a zz-held-9917 b")));
}

#[test]
fn f3_empty_held_value_registers_nothing() {
    let v = held_value(&held_with(&[""]), &obj(&[("note", s("before after"))]));
    assert_eq!(at(&v, &["data", "note"]), Some(&s("before after")));
}

#[test]
fn f3_whitespace_and_non_ascii_held_values_masked() {
    let spaces = held_value(&held_with(&["  "]), &obj(&[("note", s("a  b"))]));
    assert_eq!(at(&spaces, &["data", "note"]), Some(&s("a***b")));
    let non_ascii = obj(&[("note", s("x 密碼-é9 y"))]);
    let v = held_value(&held_with(&["密碼-é9"]), &non_ascii);
    assert_eq!(at(&v, &["data", "note"]), Some(&s("x *** y")));
}

#[test]
fn f3_held_value_registered_twice_masks_once() {
    let held = held_with(&["zz-held-9917", "zz-held-9917"]);
    let v = held_value(&held, &obj(&[("note", s("a zz-held-9917 b zz-held-9917"))]));
    assert_eq!(at(&v, &["data", "note"]), Some(&s("a *** b ***")));
}

fn accepted_text(input: &str) -> String {
    match credential_reference(input) {
        Ok(reference) => credential_reference_text(&reference).to_string(),
        Err(error) => panic!("expected Ok, got {error:?}"),
    }
}

#[test]
fn f4_cred_ref_text_returns_exact_reference() {
    let input = with_prefix("FEDCBA98765432100123456789ABCDEF");
    assert_eq!(accepted_text(&input), input);
}

#[test]
fn f4_cred_ref_accepts_exactly_32_mixed_hex_digits() {
    for digits in ["0".repeat(32), "F".repeat(32)] {
        let input = with_prefix(&digits);
        assert_eq!(accepted_text(&input), input);
    }
}

#[test]
fn f4_cred_ref_rejects_31_hex_digits() {
    assert_eq!(ref_code(&with_prefix(&HEX[..31])), ErrorCode::InvalidInput);
}

#[test]
fn f4_cred_ref_rejects_whitespace_only() {
    assert_eq!(ref_code(" "), ErrorCode::InvalidInput);
    assert_eq!(ref_code("\t\n "), ErrorCode::InvalidInput);
}

#[test]
fn f4_cred_ref_rejects_non_ascii_digits() {
    let wide = with_prefix(&"０".repeat(32));
    assert_eq!(ref_code(&wide), ErrorCode::InvalidInput);
    let two_byte = with_prefix(&"é".repeat(16));
    assert_eq!(two_byte.len(), "WEFTON_SAVED_API_".len() + 32);
    assert_eq!(ref_code(&two_byte), ErrorCode::InvalidInput);
}

#[test]
fn assignee_held_by_old_history_survives_set_clear_and_return() {
    use wefton_state_ports::assignee::{clear_assignee, set_holder};
    let mut fields = BTreeMap::from([
        ("assignee".into(), s("current")),
        ("reportedBy".into(), s("reporter")),
        ("reworkWorkerSwappedFrom".into(), s("swapped")),
        (
            "handovers".into(),
            list(&[
                obj(&[("fromSeat", s("first")), ("toSeat", s("middle"))]),
                obj(&[("fromSeat", s("middle")), ("toSeat", s("current"))]),
            ]),
        ),
    ]);
    set_holder(&mut fields, "next", JsonValue::Null, None).unwrap();
    assert_eq!(
        fields.get("heldBy"),
        Some(&list(&[
            s("current"),
            s("first"),
            s("middle"),
            s("reporter"),
            s("swapped")
        ]))
    );
    set_holder(&mut fields, "first", JsonValue::Null, None).unwrap();
    assert_eq!(fields.get("assignee"), Some(&s("first")));
    assert_eq!(
        fields.get("heldBy"),
        Some(&list(&[
            s("current"),
            s("middle"),
            s("next"),
            s("reporter"),
            s("swapped")
        ]))
    );
    clear_assignee(&mut fields).unwrap();
    assert_eq!(fields.get("assignee"), Some(&JsonValue::Null));
    assert_eq!(
        fields.get("heldBy"),
        Some(&list(&[
            s("current"),
            s("first"),
            s("middle"),
            s("next"),
            s("reporter"),
            s("swapped")
        ]))
    );
    let saved = fields.clone();
    clear_assignee(&mut fields).unwrap();
    assert_eq!(fields, saved);
}

#[test]
fn held_by_handover_destination_is_not_a_previous_holder() {
    let mut fields = BTreeMap::from([
        ("assignee".into(), s("old")),
        (
            "handovers".into(),
            list(&[obj(&[("fromSeat", s("old")), ("toSeat", s("new"))])]),
        ),
    ]);
    let earlier = wefton_state_ports::assignee::earlier_holders(&fields).unwrap();
    assert!(earlier.contains("old"));
    assert!(!earlier.contains("new"));
    wefton_state_ports::assignee::set_holder(&mut fields, "new", JsonValue::Null, None).unwrap();
    assert_eq!(fields.get("heldBy"), Some(&list(&[s("old")])));
}
