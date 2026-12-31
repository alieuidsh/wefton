use std::collections::BTreeMap;
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::proto_mcp_wire::{
    DateBearingValue, RpcId, TextContentItem, TextContentKind, is_notification, negotiate_version,
    rpc_error, rpc_result, text_content, to_plain,
};
use wefton_foundation::core_error::{JsonNumber, JsonValue};

const OWN: &str = "2024-11-05";

fn s(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}

fn int(n: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::Signed(n))
}

fn obj(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

#[test]
fn edge_rpc_result_id_variants() {
    let result = JsonValue::Null;
    let ids = [
        RpcId::String("a-1".to_string()),
        RpcId::String(String::new()),
        RpcId::String("  ".to_string()),
        RpcId::Number(JsonNumber::Signed(0)),
        RpcId::Number(JsonNumber::Signed(-1)),
        RpcId::String("\u{6a19}\u{8b58}".to_string()),
        RpcId::Null,
    ];
    for id in ids {
        let frame = rpc_result(id.clone(), result.clone());
        assert_eq!(frame.id, id);
        assert_eq!(frame.jsonrpc, "2.0");
    }
}

#[test]
fn edge_rpc_result_result_variants() {
    let cases = [
        s(""),
        s("  "),
        JsonValue::Array(vec![]),
        obj(vec![]),
        int(0),
        int(-1),
        JsonValue::Null,
        s("\u{6a19}"),
        JsonValue::Array(vec![int(1), int(1)]),
        obj(vec![(
            "a",
            JsonValue::Array(vec![obj(vec![("b", int(2))])]),
        )]),
    ];
    for result in cases {
        assert_eq!(rpc_result(RpcId::Null, result.clone()).result, result);
    }
}

#[test]
fn edge_rpc_error_id_variants() {
    let ids = [
        RpcId::String("a-1".to_string()),
        RpcId::String(String::new()),
        RpcId::String("  ".to_string()),
        RpcId::Number(JsonNumber::Signed(0)),
        RpcId::Number(JsonNumber::Signed(-1)),
        RpcId::Number(JsonNumber::Unsigned(u64::MAX)),
        RpcId::String("\u{6a19}\u{8b58}".to_string()),
    ];
    for id in ids {
        assert_eq!(rpc_error(id.clone(), -32603, "x").id, id);
    }
}

#[test]
fn edge_rpc_error_code_variants() {
    for code in [0, -1, 1, i64::MIN, i64::MAX] {
        let frame = rpc_error(RpcId::Null, code, "m");
        assert_eq!(frame.error.code, code);
        assert_eq!(frame.jsonrpc, "2.0");
    }
}

#[test]
fn edge_rpc_error_message_variants() {
    for message in ["", "  ", "\u{932f}\u{8aa4}", "Method not found"] {
        assert_eq!(rpc_error(RpcId::Null, 1, message).error.message, message);
    }
}

#[test]
fn edge_is_notification_object_cases() {
    assert!(is_notification(&obj(vec![])));
    assert!(is_notification(&obj(vec![
        ("method", s("x")),
        ("extra", int(1))
    ])));
    assert!(is_notification(&obj(vec![("Id", int(1))])));
    assert!(is_notification(&obj(vec![("\u{ef}d", int(1))])));
    assert!(!is_notification(&obj(vec![("id", int(0))])));
    assert!(!is_notification(&obj(vec![("id", int(-1))])));
    assert!(!is_notification(&obj(vec![("id", s(""))])));
    assert!(!is_notification(&obj(vec![
        ("id", int(1)),
        ("extra", int(1))
    ])));
}

#[test]
fn edge_is_notification_non_object_cases() {
    assert!(!is_notification(&s("")));
    assert!(!is_notification(&s("  ")));
    assert!(!is_notification(&s("\u{6a19}")));
    assert!(!is_notification(&int(0)));
    assert!(!is_notification(&obj(vec![("id", int(0))])));
    assert!(!is_notification(&int(-1)));
    assert!(!is_notification(&JsonValue::Bool(false)));
    assert!(!is_notification(&JsonValue::Array(vec![obj(vec![])])));
}

#[test]
fn edge_negotiate_version_text_cases() {
    for requested in [
        "  ",
        " 2024-11-05",
        "2024-11-05 ",
        "\u{ff12}024-11-05",
        "2024-11-06",
        "0",
    ] {
        assert_eq!(negotiate_version(requested), OWN, "requested {requested:?}");
    }
}

#[test]
fn edge_to_plain_scalar_cases() {
    let cases = [
        (DateBearingValue::String(String::new()), s("")),
        (DateBearingValue::String("  ".to_string()), s("  ")),
        (
            DateBearingValue::String("\u{6a19}".to_string()),
            s("\u{6a19}"),
        ),
        (DateBearingValue::Number(JsonNumber::Signed(0)), int(0)),
        (DateBearingValue::Number(JsonNumber::Signed(-1)), int(-1)),
        (DateBearingValue::Array(vec![]), JsonValue::Array(vec![])),
        (DateBearingValue::Object(BTreeMap::new()), obj(vec![])),
        (DateBearingValue::Bool(false), JsonValue::Bool(false)),
    ];
    for (input, expected) in cases {
        assert_eq!(to_plain(&input), expected);
    }
}

#[test]
fn edge_to_plain_date_cases() {
    assert_eq!(
        to_plain(&DateBearingValue::Number(JsonNumber::Signed(0))),
        int(0)
    );
    assert_eq!(
        to_plain(&DateBearingValue::Number(JsonNumber::Signed(-1))),
        int(-1)
    );
    let at = |secs: u64| DateBearingValue::Date(UNIX_EPOCH + Duration::from_secs(secs));
    let before = |millis: u64| DateBearingValue::Date(UNIX_EPOCH - Duration::from_millis(millis));
    let cases = [
        (
            DateBearingValue::Date(UNIX_EPOCH),
            "1970-01-01T00:00:00.000Z",
        ),
        (before(1), "1969-12-31T23:59:59.999Z"),
        (before(2_208_988_800_000), "1900-01-01T00:00:00.000Z"),
        (at(951_782_400), "2000-02-29T00:00:00.000Z"),
        (at(4_107_542_400), "2100-03-01T00:00:00.000Z"),
    ];
    for (input, expected) in cases {
        assert_eq!(to_plain(&input), s(expected));
    }
    let twice = DateBearingValue::Array(vec![at(951_782_400), at(951_782_400)]);
    let want = JsonValue::Array(vec![s("2000-02-29T00:00:00.000Z"); 2]);
    assert_eq!(to_plain(&twice), want);
}

#[test]
fn edge_to_plain_nested_and_non_ascii() {
    let day = UNIX_EPOCH + Duration::from_secs(951_782_400);
    let deep = DateBearingValue::Array(vec![DateBearingValue::Object(BTreeMap::from([
        ("\u{65e5}".to_string(), DateBearingValue::Date(day)),
        (
            "text".to_string(),
            DateBearingValue::String("\u{6a19}".to_string()),
        ),
        ("".to_string(), DateBearingValue::Object(BTreeMap::new())),
    ]))]);
    let want = JsonValue::Array(vec![obj(vec![
        ("", obj(vec![])),
        ("\u{65e5}", s("2000-02-29T00:00:00.000Z")),
        ("text", s("\u{6a19}")),
    ])]);
    assert_eq!(to_plain(&deep), want);
}

#[test]
fn edge_text_content_text_cases() {
    for text in ["", "  ", "\u{6a19}\u{8b58}", "line\nbreak"] {
        let got = text_content(text, false);
        let item = TextContentItem {
            content_type: TextContentKind::Text,
            text: text.to_string(),
        };
        assert_eq!(got.content, vec![item]);
        assert!(!got.is_error);
    }
}
