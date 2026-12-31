use std::collections::BTreeMap;
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::proto_envelope::{
    Envelope, EnvelopeInput, assert_valid_envelope, create_envelope, envelope_problems,
};
use wefton_contracts::proto_mcp_wire::{
    DateBearingValue, RpcErrorCode, RpcId, TextContentItem, TextContentKind, is_notification,
    negotiate_version, protocol_version, rpc_error, rpc_error_number, rpc_result, server_info,
    text_content, to_plain,
};
use wefton_contracts::proto_vocab::{ContextPolicy, MessagePriority, MessageType};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};

fn s(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}

fn obj(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn body() -> BTreeMap<String, JsonValue> {
    BTreeMap::from([("text".to_string(), s("hi"))])
}

fn input() -> EnvelopeInput {
    EnvelopeInput {
        project_id: "project-001".to_string(),
        from: "agent-a".to_string(),
        to: "agent-b".to_string(),
        message_type: MessageType::Info,
        body: body(),
        idempotency_key: "key-1".to_string(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    }
}

fn wire(env: &Envelope) -> JsonValue {
    let type_text = match env.message_type {
        MessageType::Info => "INFO",
        MessageType::Question => "QUESTION",
        MessageType::Answer => "ANSWER",
        MessageType::TaskAssign => "TASK_ASSIGN",
        MessageType::TaskResult => "TASK_RESULT",
        MessageType::ReviewRequest => "REVIEW_REQUEST",
        MessageType::ReviewResult => "REVIEW_RESULT",
        MessageType::Blocker => "BLOCKER",
        MessageType::ApprovalRequest => "APPROVAL_REQUEST",
        MessageType::Cancel => "CANCEL",
        MessageType::Heartbeat => "HEARTBEAT",
        MessageType::Handoff => "HANDOFF",
    };
    let priority = match env.priority {
        MessagePriority::Low => "low",
        MessagePriority::Normal => "normal",
        MessagePriority::High => "high",
        MessagePriority::Urgent => "urgent",
    };
    let policy = match env.context_policy {
        None => JsonValue::Null,
        Some(ContextPolicy::Continue) => s("continue"),
        Some(ContextPolicy::Compact) => s("compact"),
        Some(ContextPolicy::Fresh) => s("fresh"),
    };
    let mut entries = vec![
        ("schema_version", s(&env.schema_version)),
        ("message_id", s(&env.message_id)),
        ("project_id", s(&env.project_id)),
        ("from", s(&env.from)),
        ("to", s(&env.to)),
        ("type", s(type_text)),
        ("body", JsonValue::Object(env.body.clone())),
        ("idempotency_key", s(&env.idempotency_key)),
        ("priority", s(priority)),
        ("response_required", JsonValue::Bool(env.response_required)),
        ("contextPolicy", policy),
    ];
    for (key, value) in [
        ("task_id", &env.task_id),
        ("thread_id", &env.thread_id),
        ("correlation_id", &env.correlation_id),
    ] {
        if let Some(text) = value {
            entries.push((key, s(text)));
        }
    }
    obj(entries)
}

fn valid() -> JsonValue {
    let given = EnvelopeInput {
        message_id: Some("msg-0001".to_string()),
        ..input()
    };
    wire(&create_envelope(given).unwrap())
}

fn with(key: &str, value: JsonValue) -> JsonValue {
    let JsonValue::Object(mut members) = valid() else {
        return JsonValue::Null;
    };
    members.insert(key.to_string(), value);
    JsonValue::Object(members)
}

fn leads(json: &JsonValue) -> Vec<String> {
    let first = |p: &String| p.split(" ").next().unwrap_or("").to_string();
    envelope_problems(json).iter().map(first).collect()
}

#[test]
fn f21_create_envelope_fills_version_and_defaults() {
    let env = create_envelope(input()).unwrap();
    assert_eq!(env.schema_version, "1.0");
    assert_eq!(env.priority, MessagePriority::Normal);
    assert!(!env.response_required);
    assert_eq!(env.correlation_id.as_deref(), Some(env.message_id.as_str()));
    assert_eq!(env.thread_id, env.correlation_id);
    assert_eq!(env.task_id, None);
    assert_eq!(env.context_policy, None);
    assert_eq!(env.project_id, "project-001");
    assert_eq!(env.body, body());
}

#[test]
fn f21_create_envelope_generates_distinct_valid_message_ids() {
    let first = create_envelope(input()).unwrap();
    let second = create_envelope(input()).unwrap();
    assert!(!first.message_id.is_empty() && !second.message_id.is_empty());
    assert_ne!(first.message_id, second.message_id);
    assert_eq!(envelope_problems(&wire(&first)), Vec::<String>::new());
    assert_eq!(envelope_problems(&wire(&second)), Vec::<String>::new());
}

#[test]
fn f21_create_envelope_thread_defaults_to_given_correlation() {
    let given = EnvelopeInput {
        correlation_id: Some("c-1".to_string()),
        ..input()
    };
    let env = create_envelope(given).unwrap();
    assert_eq!(env.correlation_id.as_deref(), Some("c-1"));
    assert_eq!(env.thread_id.as_deref(), Some("c-1"));
}

#[test]
fn f21_create_envelope_keeps_explicit_members() {
    let given = EnvelopeInput {
        message_id: Some("m-1".to_string()),
        priority: Some(MessagePriority::High),
        response_required: Some(true),
        task_id: Some("t-1".to_string()),
        thread_id: Some("th-1".to_string()),
        context_policy: Some(ContextPolicy::Compact),
        ..input()
    };
    let env = create_envelope(given).unwrap();
    assert_eq!(env.message_id, "m-1");
    assert_eq!(env.priority, MessagePriority::High);
    assert!(env.response_required);
    assert_eq!(env.task_id.as_deref(), Some("t-1"));
    assert_eq!(env.thread_id.as_deref(), Some("th-1"));
    assert_eq!(env.context_policy, Some(ContextPolicy::Compact));
    assert_eq!(env.correlation_id.as_deref(), Some("m-1"));
}

#[test]
fn f21_create_envelope_invalid_result_is_invalid_input() {
    let bad = EnvelopeInput {
        from: "../../etc".to_string(),
        ..input()
    };
    let err = create_envelope(bad).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn f21_envelope_problems_reports_every_problem() {
    let bad = obj(vec![
        ("schema_version", s("0.9")),
        ("type", s("NOPE")),
        ("body", JsonValue::Array(vec![])),
        ("priority", s("loud")),
    ]);
    let problems = envelope_problems(&bad);
    assert!(problems.len() >= 5, "problems: {problems:?}");
    for field in ["schema_version", "type", "body", "priority"] {
        assert!(problems.iter().any(|problem| problem.starts_with(field)));
    }
}

#[test]
fn f21_envelope_problems_rejects_path_like_from() {
    let problems = envelope_problems(&with("from", s("../../etc")));
    assert_eq!(problems.len(), 1, "problems: {problems:?}");
    assert!(problems[0].starts_with("from"), "problem: {}", problems[0]);
}

#[test]
fn f21_assert_valid_envelope_bad_type_is_invalid_input() {
    let err = assert_valid_envelope(&with("type", s("NOPE"))).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn f21_assert_valid_envelope_lists_all_problems() {
    let bad = with("priority", s("loud"));
    let JsonValue::Object(mut members) = bad else {
        return;
    };
    members.insert("response_required".to_string(), s("yes"));
    let err = assert_valid_envelope(&JsonValue::Object(members)).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let Some(JsonValue::Array(list)) = err.details.get("problems") else {
        panic!("details.problems is not a list: {:?}", err.details);
    };
    let texts: Vec<&str> = list
        .iter()
        .map(|p| match p {
            JsonValue::String(t) => t.as_str(),
            _ => "",
        })
        .collect();
    assert_eq!(texts.len(), 2, "problems: {texts:?}");
    assert!(texts.iter().any(|t| t.starts_with("priority")));
    assert!(texts.iter().any(|t| t.starts_with("response_required")));
}

#[test]
fn f21_envelope_problems_non_object_single_problem() {
    let expected = vec!["envelope must be an object".to_string()];
    assert_eq!(envelope_problems(&JsonValue::Array(vec![])), expected);
    assert_eq!(envelope_problems(&JsonValue::Null), expected);
}

#[test]
fn f21_valid_envelope_round_trips_without_problems() {
    let created = create_envelope(input()).unwrap();
    let json = wire(&created);
    assert_eq!(envelope_problems(&json), Vec::<String>::new());
    assert_eq!(assert_valid_envelope(&json), Ok(created));
}

#[test]
fn f21_envelope_id_of_128_chars_accepted() {
    let id: String = "aZ09._:-".chars().cycle().take(128).collect();
    assert_eq!(id.len(), 128);
    assert_eq!(
        envelope_problems(&with("project_id", s(&id))),
        Vec::<String>::new()
    );
}

#[test]
fn f21_envelope_id_of_129_chars_rejected() {
    let id: String = "aZ09._:-".chars().cycle().take(129).collect();
    assert_eq!(id.len(), 129);
    assert_eq!(leads(&with("project_id", s(&id))), vec!["project_id"]);
}

#[test]
fn f21_envelope_empty_id_rejected() {
    assert_eq!(leads(&with("to", s(""))), vec!["to"]);
}

#[test]
fn f21_envelope_principal_and_uuid_ids_accepted() {
    let json = with("from", s("human:alice"));
    let json = {
        let JsonValue::Object(mut members) = json else {
            return;
        };
        members.insert("to".to_string(), s("agent:abc_1"));
        members.insert(
            "message_id".to_string(),
            s("123e4567-e89b-12d3-a456-426614174000"),
        );
        JsonValue::Object(members)
    };
    assert_eq!(envelope_problems(&json), Vec::<String>::new());
}

#[test]
fn f21_envelope_task_id_validated_when_present() {
    assert_eq!(leads(&with("task_id", s("a/b"))), vec!["task_id"]);
}

#[test]
fn f21_envelope_schema_version_must_be_1_0() {
    assert_eq!(
        leads(&with("schema_version", s("1.1"))),
        vec!["schema_version"]
    );
}

#[test]
fn f21_envelope_body_must_be_object() {
    assert_eq!(leads(&with("body", JsonValue::Array(vec![]))), vec!["body"]);
}

#[test]
fn f21_envelope_null_context_policy_accepted() {
    let json = with("contextPolicy", JsonValue::Null);
    assert_eq!(envelope_problems(&json), Vec::<String>::new());
    assert_eq!(assert_valid_envelope(&json).unwrap().context_policy, None);
}

#[test]
fn f21_envelope_unknown_context_policy_rejected() {
    assert_eq!(
        leads(&with("contextPolicy", s("reset"))),
        vec!["contextPolicy"]
    );
}

#[test]
fn f20_envelope_parses_all_message_type_spellings() {
    let expected = [
        ("INFO", MessageType::Info),
        ("QUESTION", MessageType::Question),
        ("ANSWER", MessageType::Answer),
        ("TASK_ASSIGN", MessageType::TaskAssign),
        ("TASK_RESULT", MessageType::TaskResult),
        ("REVIEW_REQUEST", MessageType::ReviewRequest),
        ("REVIEW_RESULT", MessageType::ReviewResult),
        ("BLOCKER", MessageType::Blocker),
        ("APPROVAL_REQUEST", MessageType::ApprovalRequest),
        ("CANCEL", MessageType::Cancel),
        ("HEARTBEAT", MessageType::Heartbeat),
        ("HANDOFF", MessageType::Handoff),
    ];
    for (spelling, variant) in expected {
        let parsed = assert_valid_envelope(&with("type", s(spelling))).unwrap();
        assert_eq!(parsed.message_type, variant, "spelling {spelling}");
    }
}

#[test]
fn f20_envelope_rejects_lowercase_message_type() {
    assert_eq!(leads(&with("type", s("info"))), vec!["type"]);
}

#[test]
fn f20_envelope_parses_priority_spellings() {
    let expected = [
        ("low", MessagePriority::Low),
        ("normal", MessagePriority::Normal),
        ("high", MessagePriority::High),
        ("urgent", MessagePriority::Urgent),
    ];
    for (spelling, variant) in expected {
        let parsed = assert_valid_envelope(&with("priority", s(spelling))).unwrap();
        assert_eq!(parsed.priority, variant, "spelling {spelling}");
    }
}

#[test]
fn f20_envelope_rejects_uppercase_priority() {
    assert_eq!(leads(&with("priority", s("NORMAL"))), vec!["priority"]);
}

#[test]
fn f20_envelope_parses_context_policy_spellings() {
    let expected = [
        ("continue", ContextPolicy::Continue),
        ("compact", ContextPolicy::Compact),
        ("fresh", ContextPolicy::Fresh),
    ];
    for (spelling, variant) in expected {
        let parsed = assert_valid_envelope(&with("contextPolicy", s(spelling))).unwrap();
        assert_eq!(parsed.context_policy, Some(variant), "spelling {spelling}");
    }
}

#[test]
fn f6_protocol_version_is_2024_11_05() {
    assert_eq!(protocol_version(), "2024-11-05");
}

#[test]
fn f6_negotiate_echoes_supported_version() {
    assert_eq!(negotiate_version("2024-11-05"), "2024-11-05");
}

#[test]
fn f6_negotiate_offers_own_version_otherwise() {
    assert_eq!(negotiate_version("2025-03-26"), "2024-11-05");
}

#[test]
fn f6_negotiate_empty_request_offers_own_version() {
    assert_eq!(negotiate_version(""), "2024-11-05");
}

#[test]
fn f6_is_notification_without_id_member() {
    let message = obj(vec![
        ("jsonrpc", s("2.0")),
        ("method", s("notifications/initialized")),
    ]);
    assert!(is_notification(&message));
}

#[test]
fn f6_is_notification_false_for_null_id() {
    let message = obj(vec![
        ("jsonrpc", s("2.0")),
        ("id", JsonValue::Null),
        ("method", s("ping")),
    ]);
    assert!(!is_notification(&message));
}

#[test]
fn f6_is_notification_false_for_numeric_id() {
    let id = JsonValue::Number(JsonNumber::Signed(1));
    let message = obj(vec![
        ("jsonrpc", s("2.0")),
        ("id", id),
        ("method", s("ping")),
    ]);
    assert!(!is_notification(&message));
}

#[test]
fn f6_is_notification_false_for_non_object() {
    assert!(!is_notification(&JsonValue::Array(vec![])));
    assert!(!is_notification(&JsonValue::Null));
    assert!(!is_notification(&s("x")));
}

#[test]
fn f6_rpc_error_frame_shape() {
    let frame = rpc_error(
        RpcId::Number(JsonNumber::Signed(7)),
        -32601,
        "Method not found",
    );
    assert_eq!(frame.jsonrpc, "2.0");
    assert_eq!(frame.id, RpcId::Number(JsonNumber::Signed(7)));
    assert_eq!(frame.error.code, -32601);
    assert_eq!(frame.error.message, "Method not found");
}

#[test]
fn f6_rpc_error_keeps_null_id() {
    let frame = rpc_error(RpcId::Null, -32700, "Parse error");
    assert_eq!(frame.id, RpcId::Null);
    assert_eq!(frame.error.code, -32700);
}

#[test]
fn f6_rpc_result_frame_preserves_id_and_payload() {
    let payload = obj(vec![("tools", JsonValue::Array(vec![]))]);
    let frame = rpc_result(RpcId::String("a-1".to_string()), payload.clone());
    assert_eq!(frame.jsonrpc, "2.0");
    assert_eq!(frame.id, RpcId::String("a-1".to_string()));
    assert_eq!(frame.result, payload);
}

#[test]
fn f6_rpc_error_numbers() {
    assert_eq!(rpc_error_number(RpcErrorCode::ParseError), -32700);
    assert_eq!(rpc_error_number(RpcErrorCode::InvalidRequest), -32600);
    assert_eq!(rpc_error_number(RpcErrorCode::MethodNotFound), -32601);
    assert_eq!(rpc_error_number(RpcErrorCode::InvalidParams), -32602);
    assert_eq!(rpc_error_number(RpcErrorCode::InternalError), -32603);
}

#[test]
fn f6_to_plain_converts_nested_dates_to_iso() {
    let day = UNIX_EPOCH + Duration::from_secs(1_792_195_200);
    let with_millis = day + Duration::from_millis(123);
    let input = DateBearingValue::Object(BTreeMap::from([
        ("at".to_string(), DateBearingValue::Date(day)),
        (
            "list".to_string(),
            DateBearingValue::Array(vec![DateBearingValue::Date(with_millis)]),
        ),
        (
            "nested".to_string(),
            DateBearingValue::Object(BTreeMap::from([(
                "d".to_string(),
                DateBearingValue::Date(day),
            )])),
        ),
    ]));
    let expected = obj(vec![
        ("at", s("2026-10-17T00:00:00.000Z")),
        (
            "list",
            JsonValue::Array(vec![s("2026-10-17T00:00:00.123Z")]),
        ),
        ("nested", obj(vec![("d", s("2026-10-17T00:00:00.000Z"))])),
    ]);
    assert_eq!(to_plain(&input), expected);
}

#[test]
fn f6_to_plain_preserves_non_date_values() {
    let big = JsonNumber::Unsigned(9_007_199_254_740_993);
    let cases = [
        (DateBearingValue::Null, JsonValue::Null),
        (DateBearingValue::Bool(true), JsonValue::Bool(true)),
        (DateBearingValue::Number(big), JsonValue::Number(big)),
        (
            DateBearingValue::Number(JsonNumber::Float(1.5)),
            JsonValue::Number(JsonNumber::Float(1.5)),
        ),
        (DateBearingValue::String("x".to_string()), s("x")),
        (DateBearingValue::Object(BTreeMap::new()), obj(vec![])),
    ];
    for (input, expected) in cases {
        assert_eq!(to_plain(&input), expected);
    }
}

#[test]
fn f6_text_content_single_text_item() {
    let got = text_content("hello", true);
    let item = TextContentItem {
        content_type: TextContentKind::Text,
        text: "hello".to_string(),
    };
    assert_eq!(got.content, vec![item]);
    assert!(got.is_error);
}

#[test]
fn f6_server_info_reference_values() {
    let info = server_info();
    assert_eq!(info.name, "wefton");
    // MCP clients see the same version as `wefton --version`.
    assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
}
