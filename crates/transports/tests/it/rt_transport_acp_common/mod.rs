pub mod doubles;

use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_transports::acp_permission::{ReadRoot, read_root};

pub fn s(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

pub fn object(pairs: &[(&str, JsonValue)]) -> JsonValue {
    JsonValue::Object(
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), value.clone()))
            .collect(),
    )
}

pub fn array(items: Vec<JsonValue>) -> JsonValue {
    JsonValue::Array(items)
}

pub fn option(id: &str, kind: &str) -> JsonValue {
    object(&[("optionId", s(id)), ("kind", s(kind))])
}

pub fn options_pair() -> JsonValue {
    array(vec![
        option("allow-once", "allow_once"),
        option("reject-once", "reject_once"),
    ])
}

pub fn request(tool_call: JsonValue) -> JsonValue {
    object(&[
        ("sessionId", s("s1")),
        ("toolCall", tool_call),
        ("options", options_pair()),
    ])
}

pub fn tool_call(fields: &[(&str, JsonValue)]) -> JsonValue {
    let mut all = vec![("toolCallId", s("tc1")), ("status", s("pending"))];
    all.extend_from_slice(fields);
    object(&all)
}

pub fn roots(list: &[&str]) -> Vec<ReadRoot> {
    list.iter()
        .map(|root| read_root(root).expect("fixture root must normalize"))
        .collect()
}

pub fn reason_of(error: &WeftonError) -> &str {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.as_str(),
        other => panic!("expected string reason, got {other:?}"),
    }
}
