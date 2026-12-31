use crate::acp_profiles::{Mcp, profile_for};
use crate::rpc_client::to_json;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::{HeldValueRegistry, held_value_registry, register_held_value};

pub(crate) fn check_support(runtime_id: &str, servers: &[JsonValue]) -> Result<(), WeftonError> {
    if servers.is_empty() {
        return Ok(());
    }
    let (reason, message) = match profile_for(runtime_id).map(|profile| profile.mcp) {
        Some(Mcp::Http) => (
            "mcp_http_endpoint_not_available",
            "The ACP runtime requires a host HTTP MCP endpoint",
        ),
        Some(Mcp::None) => (
            "mcp_not_supported_for_runtime",
            "The ACP runtime does not accept MCP servers",
        ),
        Some(Mcp::Stdio) | None => return Ok(()),
    };
    Err(wefton_error(
        ErrorCode::Unsupported,
        message,
        &BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
        &held_value_registry(),
    ))
}

pub(crate) fn session_params(
    cwd: &str,
    servers: &[JsonValue],
    held: &mut HeldValueRegistry,
) -> Value {
    let servers: Vec<_> = servers.iter().map(to_json).collect();
    for server in &servers {
        match &server["env"] {
            Value::Array(entries) => {
                for value in entries.iter().filter_map(|entry| entry["value"].as_str()) {
                    register_held_value(held, value);
                }
            }
            Value::Object(entries) => {
                for value in entries.values().filter_map(Value::as_str) {
                    register_held_value(held, value);
                }
            }
            _ => {}
        }
    }
    json!({"cwd": cwd, "mcpServers": servers})
}
