//! ACCEPTANCE:
use super::harness::{turn, unopened_adapter};
use super::reason_of;
use serde_json::{Value, json};
use wefton_contracts::turn_contract::TurnEventKind;
use wefton_execution_ports::transport::TransportPort;
use wefton_foundation::core_error::{ErrorCode, JsonValue};

const FIXTURE_VALUE: &str = "opaque-fixture-value";

fn servers() -> Value {
    json!([
        {
            "name": "first",
            "command": "fixture-command",
            "args": ["--name", "two words"],
            "env": [{"name": "SETTING", "value": FIXTURE_VALUE}]
        },
        {
            "name": "second",
            "command": "other-command",
            "args": [],
            "env": []
        }
    ])
}

fn fixture_json(value: Value) -> JsonValue {
    match value {
        Value::String(text) => JsonValue::String(text),
        Value::Array(items) => JsonValue::Array(items.into_iter().map(fixture_json).collect()),
        Value::Object(fields) => JsonValue::Object(
            fields
                .into_iter()
                .map(|(name, item)| (name, fixture_json(item)))
                .collect(),
        ),
        _ => panic!("unexpected fixture value"),
    }
}

fn exercise(mode: &str, runtime_id: &str, servers: Value, resume: Option<&str>) {
    let mut params = json!({"cwd": std::env::temp_dir(), "mcpServers": servers});
    let method = if let Some(id) = resume {
        params["sessionId"] = json!(id);
        "session/load"
    } else {
        "session/new"
    };
    let args = [json!({"method": method, "params": params}).to_string()];
    let (_graph, adapter, request) = unopened_adapter(
        mode,
        runtime_id,
        servers
            .as_array()
            .unwrap()
            .iter()
            .cloned()
            .map(fixture_json)
            .collect(),
        args,
    );
    match (mode, resume) {
        ("mcp_error", _) => {
            let error = adapter.open_runtime(&request).unwrap_err();
            assert_eq!(error.message, "***");
            assert!(!format!("{error:?}").contains(FIXTURE_VALUE));
        }
        ("mcp_echo" | "mcp_split", _) => {
            let id = adapter.open_runtime(&request).unwrap();
            let mut events = Vec::new();
            let result = adapter
                .send_turn(&turn(&id), &mut |event| events.push(event.event))
                .unwrap();
            assert_eq!(result.reply.as_deref(), Some("***"));
            assert!(matches!(
                events.last(),
                Some(TurnEventKind::Completed { reply }) if reply == "***"
            ));
            let streamed: String = events
                .iter()
                .filter_map(|event| match event {
                    TurnEventKind::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(streamed, "***");
            assert!(!format!("{events:?}").contains(FIXTURE_VALUE));
        }
        (_, Some(id)) => {
            assert_eq!(adapter.resume_runtime(id, &request).unwrap(), id);
        }
        _ => {
            adapter.open_runtime(&request).unwrap();
        }
    }
}

fn refused(runtime_id: &str, reason: &str) {
    let (_graph, adapter, request) = unopened_adapter(
        "normal",
        runtime_id,
        vec![fixture_json(
            json!({"name": "fixture", "command": "fixture-command", "args": [], "env": []}),
        )],
        [],
    );
    for result in [
        adapter.open_runtime(&request),
        adapter.resume_runtime("previous-session", &request),
    ] {
        let error = result.expect_err("runtime accepted MCP servers");
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(reason_of(&error), reason);
    }
}

#[test]
fn acp_mcp_stdio() {
    for runtime in ["codex", "copilot", "grok", "agy"] {
        exercise("mcp", runtime, servers(), None);
        exercise("mcp", runtime, servers(), Some("previous-session"));
    }
}

#[test]
fn acp_mcp_http_refused() {
    refused("muse", "mcp_http_endpoint_not_available");
}

#[test]
fn acp_mcp_none_refused() {
    refused("pi", "mcp_not_supported_for_runtime");
}

#[test]
fn acp_mcp_empty() {
    for runtime in ["codex", "muse", "pi"] {
        exercise("mcp", runtime, json!([]), None);
        exercise("mcp", runtime, json!([]), Some("previous-session"));
    }
}

#[test]
fn acp_mcp_redaction() {
    exercise("mcp_error", "codex", servers(), None);
    exercise("mcp_echo", "codex", servers(), None);
    exercise("mcp_split", "codex", servers(), None);
}
