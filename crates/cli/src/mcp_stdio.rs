use std::io::{BufRead, Read, Write};
use wefton_feature_ports::commands::{CommandRegistry, GlobalContext};
use wefton_foundation::core_error::WeftonError;

type ResolveContext<'a> = dyn Fn(&[String]) -> Result<GlobalContext, WeftonError> + 'a;

const MAX_FRAME_BYTES: usize = 1024 * 1024;

/// Default per-session cap on `tools/call` requests served by one MCP stdio
/// session. The production entry (`wefton mcp`) may override it with the
/// `WEFTON_MCP_MAX_CALLS` environment variable.
pub const DEFAULT_MAX_TOOL_CALLS: u64 = 1000;

/// File name (inside the data dir) of the append-only MCP audit log: one
/// JSON record per `tools/call`, written before its reply frame is sent.
pub const MCP_AUDIT_FILE: &str = "mcp-audit.jsonl";

/// Stable reason code reported when a call exceeds the session cap.
pub const CALL_CAP_REASON: &str = "mcp_call_cap_exceeded";

/// Warning code accompanying the original result if the audit write fails.
pub const AUDIT_WRITE_REASON: &str = "mcp_audit_write_failed";

std::thread_local! {
    static IN_MCP_STDIO: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// True while the current thread serves a `wefton mcp` stdio session: stdin
/// is owned by [`run_loop`], so a command that blocks reading stdin (such as
/// `review integrate --json` without a piped payload) must fail fast with a
/// coded refusal instead of waiting on a mutex it can never acquire.
#[must_use]
pub fn in_mcp_stdio() -> bool {
    IN_MCP_STDIO.with(|flag| flag.get())
}

struct McpStdioGuard;
impl McpStdioGuard {
    fn enter() -> Self {
        IN_MCP_STDIO.with(|flag| flag.set(true));
        Self
    }
}
impl Drop for McpStdioGuard {
    fn drop(&mut self) {
        IN_MCP_STDIO.with(|flag| flag.set(false));
    }
}

/// Per-session limits for [`run_loop`], supplied by the production entry.
#[derive(Clone)]
pub struct McpSessionConfig {
    /// Refresh the acting leader only for a successful tool call.
    pub after_success: fn(&[String], &GlobalContext),
    /// Maximum number of `tools/call` requests counted in this session;
    /// further calls are refused and never dispatched.
    pub max_tool_calls: u64,
    /// Audit log path inside the data dir, or `None` when no data dir is
    /// configured (the call is then served without an audit record).
    pub audit_path: Option<std::path::PathBuf>,
    /// Process binding resolved by the entry point, never a tool argument.
    pub audit_caller: String,
    /// Language for user-visible refusal text (EN / zh-TW).
    pub lang: wefton_feature_ports::skills::SkillLanguage,
    /// Role hint for the typed surface: shapes the offered tool list.
    /// On the host the session profile also role-checks calls; inside
    /// a sandbox calls are only shape-checked here and decided by the
    /// host when they ride the turn's channel.
    pub profile: crate::agent_tools::AgentProfile,
    /// Typed V1 surface or the legacy untyped surface (experiment switch).
    pub surface: crate::agent_tools::McpSurface,
}

impl McpSessionConfig {
    /// A session with the default cap, no audit file and English text.
    #[must_use]
    pub fn unconfigured() -> Self {
        Self {
            after_success: |_, _| {},
            max_tool_calls: DEFAULT_MAX_TOOL_CALLS,
            audit_path: None,
            audit_caller: "unbound".into(),
            lang: wefton_feature_ports::skills::SkillLanguage::En,
            profile: crate::agent_tools::AgentProfile::Leader,
            surface: crate::agent_tools::McpSurface::V1,
        }
    }

    /// Explicit legacy registry for tests of host command groups.
    #[must_use]
    pub fn legacy() -> Self {
        Self {
            profile: crate::agent_tools::AgentProfile::Host,
            surface: crate::agent_tools::McpSurface::Legacy,
            ..Self::unconfigured()
        }
    }

    /// A typed V1 session for `profile` with the default cap and no audit.
    #[must_use]
    pub fn typed(profile: crate::agent_tools::AgentProfile) -> Self {
        Self {
            profile,
            ..Self::unconfigured()
        }
    }
}

pub fn run_loop(
    input: &mut dyn BufRead,
    output: &mut dyn Write,
    registry: &dyn CommandRegistry,
    resolve: &ResolveContext<'_>,
    config: &McpSessionConfig,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let _mcp = McpStdioGuard::enter();
    // The legacy surface carries no role filter, so a launched
    // agent's session is always served the typed surface, whatever
    // surface was requested for it.
    let normalized;
    let config = if config.profile.is_launched_agent()
        && config.surface == crate::agent_tools::McpSurface::Legacy
    {
        normalized = McpSessionConfig {
            surface: crate::agent_tools::McpSurface::V1,
            ..config.clone()
        };
        &normalized
    } else {
        config
    };
    let mut session_used: u64 = 0;
    let mut raw = Vec::new();
    loop {
        raw.clear();
        let read = (&mut *input)
            .take((MAX_FRAME_BYTES + 1) as u64)
            .read_until(b'\n', &mut raw)
            .map_err(io_error)?;
        if read == 0 {
            break;
        }
        let frame = if read > MAX_FRAME_BYTES {
            if raw.last() != Some(&b'\n') {
                input.skip_until(b'\n').map_err(io_error)?;
            }
            Some(error_frame(None, -32700, "Frame too large"))
        } else {
            match std::str::from_utf8(&raw) {
                Ok(line) => handle_line(line, registry, resolve, config, &mut session_used),
                Err(_) => Some(error_frame(None, -32700, "Parse error")),
            }
        };
        if let Some(frame) = frame {
            let mut text = serde_json::to_string(&frame).map_err(json_error)?;
            text.push('\n');
            output.write_all(text.as_bytes()).map_err(io_error)?;
            output.flush().map_err(io_error)?;
        }
    }
    output.flush().map_err(io_error)?;
    Ok(())
}

// Value keeps the last occurrence. Check the original setup envelope and
// its option names before the collapsed arguments can reach a handler.
fn unique_setup_options(line: &str) -> bool {
    #[derive(serde::Deserialize)]
    struct Call {
        #[serde(rename = "params")]
        _params: Params,
    }
    #[derive(serde::Deserialize)]
    struct Params {
        #[serde(rename = "name")]
        _name: String,
        #[serde(default, rename = "arguments", deserialize_with = "options")]
        _arguments: (),
    }
    fn options<'de, D: serde::Deserializer<'de>>(input: D) -> Result<(), D::Error> {
        struct Options;
        impl<'de> serde::de::Visitor<'de> for Options {
            type Value = ();
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("unique setup options")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
                let mut seen = std::collections::BTreeSet::new();
                while let Some(key) = map.next_key::<String>()? {
                    if !seen.insert(key) {
                        return Err(serde::de::Error::custom("duplicate setup option"));
                    }
                    map.next_value::<serde::de::IgnoredAny>()?;
                }
                Ok(())
            }
        }
        input.deserialize_map(Options)
    }
    serde_json::from_str::<Call>(line).is_ok()
}

fn handle_line(
    line: &str,
    registry: &dyn CommandRegistry,
    resolve: &ResolveContext<'_>,
    config: &McpSessionConfig,
    session_used: &mut u64,
) -> Option<serde_json::Value> {
    let line = line.strip_prefix('\u{feff}').unwrap_or(line);
    if line.trim().is_empty() {
        return None;
    }
    let message: serde_json::Value = match serde_json::from_str(line) {
        Ok(message) => message,
        Err(_) => return Some(error_frame(None, -32700, "Parse error")),
    };
    let body = match message.as_object() {
        Some(body) => body,
        None => return Some(error_frame(None, -32600, "Invalid Request")),
    };
    if body.get("jsonrpc").is_none_or(|version| version != "2.0") {
        return Some(error_frame(id_of(body), -32600, "Invalid Request"));
    }
    let method = match body.get("method") {
        Some(serde_json::Value::String(method)) => method.as_str(),
        _ => return Some(error_frame(id_of(body), -32600, "Invalid Request")),
    };
    let id = match body.get("id") {
        None => return None,
        Some(serde_json::Value::Null) => serde_json::Value::Null,
        Some(id @ (serde_json::Value::String(_) | serde_json::Value::Number(_))) => id.clone(),
        Some(_) => return Some(error_frame(None, -32600, "Invalid Request")),
    };
    if method == "tools/call" && message["params"]["name"] == "setup" && !unique_setup_options(line)
    {
        return Some(error_frame(
            Some(&id),
            -32602,
            "duplicate or invalid setup option",
        ));
    }
    match method {
        "initialize" => Some(result_frame(id, initialize_result())),
        "ping" => Some(result_frame(id, serde_json::json!({}))),
        "tools/list" => Some(result_frame(id, tools_list(registry, config))),
        "tools/call" => Some(call_tool(
            body.get("params"),
            &id,
            registry,
            resolve,
            config,
            session_used,
        )),
        _ => Some(error_frame(Some(&id), -32601, "Method not found")),
    }
}

fn id_of(body: &serde_json::Map<String, serde_json::Value>) -> Option<&serde_json::Value> {
    match body.get("id") {
        Some(id @ (serde_json::Value::String(_) | serde_json::Value::Number(_))) => Some(id),
        _ => None,
    }
}

fn initialize_result() -> serde_json::Value {
    let info = wefton_contracts::proto_mcp_wire::server_info();
    serde_json::json!({
        "protocolVersion": wefton_contracts::proto_mcp_wire::protocol_version(),
        "capabilities": {"tools": {}},
        "serverInfo": {"name": info.name, "version": info.version},
        // The MCP server gives the leader guide as its
        // instructions, the same text `wefton guide` prints.
        "instructions": crate::help_detail::leader_guide_text(),
    })
}

/// One sentence per tool, then its usage lines (the usage
/// list stays the shared source with CLI help).
fn group_tool_description(name: &str, usage: &[String]) -> String {
    let body = if usage.is_empty() {
        name.to_owned()
    } else {
        usage.join("\n")
    };
    match (crate::help_detail::group_sentence(name), usage.is_empty()) {
        (Some(sentence), false) => format!("{sentence}\n{body}"),
        _ => body,
    }
}

fn legacy_tool_input_schema(name: &str) -> serde_json::Value {
    let args_schema = serde_json::json!({
        "type": "array",
        "items": {"type": "string"},
    });
    // `wefton_find` and `wefton_library_status` accept the structured object
    // form handled by `structured_library_args`; advertise exactly those keys
    // so schema-validating clients can discover and legally send them.
    // Every other catalog group gets its typed schema from the catalog
    // Only off-catalog tools keep `args`-only.
    if name != "wefton_find"
        && name != "wefton_library_status"
        && let Some(schema) = crate::agent_tools::group_tool_input_schema(name)
    {
        return schema;
    }
    let mut properties = serde_json::Map::from_iter([("args".to_owned(), args_schema)]);
    match name {
        "wefton_find" => {
            for (key, schema) in [
                ("query", serde_json::json!({"type": "string"})),
                ("scope", serde_json::json!({"type": "string"})),
                ("mode", serde_json::json!({"type": "string"})),
                ("project", serde_json::json!({"type": "string"})),
                (
                    "library",
                    serde_json::json!({"type": ["string", "array"], "items": {"type": "string"}}),
                ),
                ("k", serde_json::json!({"type": "integer", "minimum": 0})),
                (
                    "limit",
                    serde_json::json!({"type": "integer", "minimum": 0}),
                ),
                (
                    "byte_budget",
                    serde_json::json!({"type": "integer", "minimum": 0}),
                ),
            ] {
                properties.insert(key.to_owned(), schema);
            }
        }
        "wefton_library_status" => {
            for (key, schema) in [
                ("library", serde_json::json!({"type": "string"})),
                ("id", serde_json::json!({"type": "string"})),
                ("project", serde_json::json!({"type": "string"})),
            ] {
                properties.insert(key.to_owned(), schema);
            }
        }
        _ => {}
    }
    serde_json::json!({
        "type": "object",
        "properties": properties,
        "additionalProperties": false,
    })
}

fn tools_list(registry: &dyn CommandRegistry, config: &McpSessionConfig) -> serde_json::Value {
    use crate::agent_tools::McpSurface;
    if config.surface == McpSurface::Legacy {
        let mut tools = Vec::new();
        for spec in registry.commands() {
            let name = spec
                .group
                .split_whitespace()
                .next()
                .unwrap_or(spec.group.as_str())
                .to_owned();
            if name.is_empty() || name == "update" {
                continue;
            }
            let description = group_tool_description(&name, &spec.usage);
            tools.push(serde_json::json!({
                "name": name,
                "description": description,
                "inputSchema": legacy_tool_input_schema(&name),
            }));
        }
        return serde_json::json!({"tools": tools});
    }
    // V1: typed retrieval tools for the role, then the profile's trimmed
    // orchestration groups that the registry actually serves. The removed
    // overlapping names (`wefton_find`, `wefton_library_status`) and the
    // host debug groups (`find`, `library`, `index`) are never offered.
    let mut tools = Vec::new();
    for name in config.profile.typed_tools() {
        tools.push(serde_json::json!({
            "name": name,
            "description": crate::agent_tools::tool_description(name).unwrap_or(name),
            "inputSchema": crate::agent_tools::tool_input_schema(name).unwrap_or_default(),
            "annotations": crate::agent_tools::tool_annotations(),
        }));
    }
    for spec in registry.commands() {
        let name = spec
            .group
            .split_whitespace()
            .next()
            .unwrap_or(spec.group.as_str())
            .to_owned();
        if name.is_empty() || !config.profile.allows_group(&name) {
            continue;
        }
        let description = group_tool_description(&name, &spec.usage);
        tools.push(serde_json::json!({
            "name": name,
            "description": description,
            "inputSchema": legacy_tool_input_schema(&name),
        }));
    }
    serde_json::json!({"tools": tools})
}

struct CallSettlement {
    frame: serde_json::Value,
    outcome: &'static str,
    reason: Option<&'static str>,
}

fn call_tool(
    params: Option<&serde_json::Value>,
    id: &serde_json::Value,
    registry: &dyn CommandRegistry,
    resolve: &ResolveContext<'_>,
    config: &McpSessionConfig,
    session_used: &mut u64,
) -> serde_json::Value {
    let started = std::time::Instant::now();
    let started_unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    *session_used = session_used.saturating_add(1);
    let seq = *session_used;
    let parsed = tool_argv(params);
    let tool_name = call_name(params)
        .map(|name| bounded_audit_name(&name))
        .or_else(|| parsed.as_ref().map(|(name, _)| bounded_audit_name(name)));
    let settlement = if seq > config.max_tool_calls {
        let text = serde_json::json!({
            "code": CALL_CAP_REASON,
            "message": crate::ui_text::pick_lang(
                config.lang.clone(),
                "MCP tool call cap exceeded for this session",
                "此工作階段的 MCP 工具呼叫次數已超過上限",
            ),
            "limit": config.max_tool_calls,
            "seq": seq,
        })
        .to_string();
        CallSettlement {
            frame: result_frame(id.clone(), tool_result(&text, true)),
            outcome: "refused",
            reason: Some(CALL_CAP_REASON),
        }
    } else if config.surface == crate::agent_tools::McpSurface::V1 {
        call_tool_v1(params, id, registry, resolve, config)
    } else {
        match parsed {
            None => CallSettlement {
                frame: error_frame(Some(id), -32602, "Invalid params"),
                outcome: "refused",
                reason: Some("invalid_params"),
            },
            Some((name, args)) => {
                if name == "update"
                    || !registry
                        .commands()
                        .iter()
                        .any(|spec| spec.group.split_whitespace().next() == Some(name.as_str()))
                {
                    CallSettlement {
                        frame: error_frame(Some(id), -32602, "unknown tool"),
                        outcome: "refused",
                        reason: Some("unknown_tool"),
                    }
                } else {
                    dispatch_call(name, args, id, registry, resolve, config)
                }
            }
        }
    };
    let duration_ms = started.elapsed().as_millis();
    let mut frame = settlement.frame;
    let Some(path) = config.audit_path.as_deref() else {
        return frame;
    };
    let record = serde_json::json!({
        "event": "mcp.tool_call",
        "seq": seq,
        "started_unix_ms": started_unix_ms,
        "duration_ms": duration_ms,
        "caller": scrub(&config.audit_caller),
        "tool": tool_name,
        "arguments": argument_sizes(params),
        "outcome": settlement.outcome,
        "reason": settlement.reason,
        "max_tool_calls": config.max_tool_calls,
    });
    // Dispatch has settled. A failed append must never invite a replay.
    if append_audit_record(path, &record).is_err() {
        let warning = serde_json::json!({
            "code": AUDIT_WRITE_REASON,
            "message": crate::ui_text::pick_lang(
                config.lang.clone(),
                "MCP audit record could not be written. Do not retry because of this warning.",
                "無法寫入 MCP 稽核記錄。請勿因本警告而重試。",
            ),
            "seq": seq,
        });
        if let Some(content) = frame
            .pointer_mut("/result/content")
            .and_then(serde_json::Value::as_array_mut)
        {
            content.push(serde_json::json!({"type":"text","text":warning.to_string()}));
        } else {
            frame["error"]["data"] = warning;
        }
    }
    frame
}

/// Only top-level names and byte counts. Nested keys and argv entries
/// are values too. Bound the metadata even for malformed requests.
fn argument_sizes(params: Option<&serde_json::Value>) -> serde_json::Value {
    let mut sizes = serde_json::Map::new();
    if let Some(args) = params
        .and_then(|p| p.get("arguments"))
        .and_then(serde_json::Value::as_object)
    {
        for (name, value) in args.iter().take(64) {
            let bytes = match value {
                serde_json::Value::String(text) => text.len(),
                _ => value.to_string().len(),
            };
            sizes.insert(bounded_audit_name(name), bytes.into());
        }
    }
    serde_json::Value::Object(sizes)
}

fn call_name(params: Option<&serde_json::Value>) -> Option<String> {
    let name = params?.as_object()?.get("name")?.as_str()?;
    if name.is_empty() {
        return None;
    }
    Some(name.to_owned())
}

fn envelope_settlement(
    id: &serde_json::Value,
    envelope: &serde_json::Value,
    reason: &'static str,
) -> CallSettlement {
    CallSettlement {
        frame: result_frame(id.clone(), tool_result(&envelope.to_string(), true)),
        outcome: "refused",
        reason: Some(reason),
    }
}

/// V1 `tools/call`: typed tools are validated before dispatch; on the
/// host the session profile also role-checks the call, while inside a
/// sandbox the call is only shape-checked and then dispatched (the
/// facade forwards it to the turn's channel, and the host decides from
/// the role it bound at launch). An unknown name keeps the protocol
/// `-32602` answer.
fn call_tool_v1(
    params: Option<&serde_json::Value>,
    id: &serde_json::Value,
    registry: &dyn CommandRegistry,
    resolve: &ResolveContext<'_>,
    config: &McpSessionConfig,
) -> CallSettlement {
    use crate::agent_tools::TYPED_TOOLS;
    let Some(name) = call_name(params) else {
        return CallSettlement {
            frame: error_frame(Some(id), -32602, "Invalid params"),
            outcome: "refused",
            reason: Some("invalid_params"),
        };
    };
    let empty = serde_json::Map::new();
    let arguments = params
        .and_then(|p| p.get("arguments"))
        .and_then(serde_json::Value::as_object)
        .unwrap_or(&empty);
    if TYPED_TOOLS.contains(&name.as_str()) {
        // Inside a sandbox the session profile is only a hint for the
        // offered list: validate the call shape without role-checking
        // it, and let the host decide when the facade forwards it.
        let profile = if crate::sandbox_role::in_sandbox() {
            crate::agent_tools::AgentProfile::Host
        } else {
            config.profile
        };
        return match crate::agent_tools::typed_call_to_argv(profile, &name, arguments) {
            Ok(argv) => dispatch_typed(argv, id, registry, resolve, config),
            Err(envelope) => {
                let reason = if envelope["reason"] == "tool_not_allowed_for_role"
                    || envelope["reason"] == "library_scope_all_forbidden"
                {
                    "forbidden"
                } else {
                    "invalid_argument"
                };
                envelope_settlement(id, &envelope, reason)
            }
        };
    }
    let known_group = registry
        .commands()
        .iter()
        .any(|spec| spec.group.split_whitespace().next() == Some(name.as_str()));
    if known_group && config.profile.allows_group(&name) {
        return match tool_argv(params) {
            Some((group, args)) => dispatch_call(group, args, id, registry, resolve, config),
            None => CallSettlement {
                frame: error_frame(Some(id), -32602, "Invalid params"),
                outcome: "refused",
                reason: Some("invalid_params"),
            },
        };
    }
    if known_group {
        // The tool exists but this role may not use it: refuse by filter.
        let envelope = crate::agent_tools::forbidden_envelope(config.profile, &name);
        return envelope_settlement(id, &envelope, "forbidden");
    }
    CallSettlement {
        frame: error_frame(Some(id), -32602, "unknown tool"),
        outcome: "refused",
        reason: Some("unknown_tool"),
    }
}

/// Dispatch a translated typed call and project the facade JSON into
/// `content[0].text` (compact Markdown-KV) plus `structuredContent`.
fn dispatch_typed(
    argv: Vec<String>,
    id: &serde_json::Value,
    registry: &dyn CommandRegistry,
    resolve: &ResolveContext<'_>,
    config: &McpSessionConfig,
) -> CallSettlement {
    // The facade answers JSON (with a compact `text` field) when asked;
    // the channel always asks, so `structuredContent` is available.
    let mut argv = argv;
    if !argv.iter().any(|arg| arg == "--json") {
        argv.push("--json".to_owned());
    }
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let outcome = resolve(&argv).and_then(|context| {
        crate::cli_dispatch::dispatch(&argv, registry, &context, &mut stdout, &mut stderr)
            .map(|exit| (exit, context))
    });
    let result = match outcome {
        Ok((exit, context)) => {
            let text = String::from_utf8_lossy(&stdout).into_owned();
            let success = exit == crate::cli_output::ExitCode::Success;
            let result = typed_result(&text, success);
            if result["isError"] == false {
                (config.after_success)(&argv, &context);
            }
            result
        }
        Err(error) => tool_result(&tool_error_json(&error), true),
    };
    CallSettlement {
        outcome: if result["isError"] == true {
            "error"
        } else {
            "success"
        },
        frame: result_frame(id.clone(), result),
        reason: None,
    }
}

fn typed_result(text: &str, success: bool) -> serde_json::Value {
    let trimmed = text.trim();
    if let Ok(mut value) = serde_json::from_str::<serde_json::Value>(trimmed)
        && let Some(object) = value.as_object_mut()
    {
        let compact = object
            .remove("text")
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| trimmed.to_owned());
        let is_error = !success || object.get("ok") == Some(&serde_json::Value::Bool(false));
        return serde_json::json!({
            "content": [{"type": "text", "text": compact}],
            "structuredContent": value,
            "isError": is_error,
        });
    }
    tool_result(text, !success)
}

fn dispatch_call(
    name: String,
    args: Vec<String>,
    id: &serde_json::Value,
    registry: &dyn CommandRegistry,
    resolve: &ResolveContext<'_>,
    config: &McpSessionConfig,
) -> CallSettlement {
    let mut argv = vec![name];
    argv.extend(wefton_foundation::redact::scrub_args(&args));
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let outcome = resolve(&argv).and_then(|context| {
        crate::cli_dispatch::dispatch(&argv, registry, &context, &mut stdout, &mut stderr)
            .map(|exit| (exit, context))
    });
    let (result, outcome_name, reason) = match outcome {
        Ok((exit, context)) => {
            let text = String::from_utf8_lossy(&stdout).into_owned();
            if exit == crate::cli_output::ExitCode::Success {
                (config.after_success)(&argv, &context);
                (tool_result(&text, false), "success", None)
            } else {
                let diagnostic = String::from_utf8_lossy(&stderr).into_owned();
                let text = if text.is_empty() { diagnostic } else { text };
                (tool_result(&text, true), "error", None)
            }
        }
        Err(error) => (tool_result(&tool_error_json(&error), true), "error", None),
    };
    CallSettlement {
        frame: result_frame(id.clone(), result),
        outcome: outcome_name,
        reason,
    }
}

/// Tool and argument names in audit records are scrubbed and bounded so a hostile or
/// oversized name cannot grow the audit log without limit.
fn bounded_audit_name(name: &str) -> String {
    scrub(name).chars().take(128).collect()
}

fn append_audit_record(
    path: &std::path::Path,
    record: &serde_json::Value,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let mut line = serde_json::to_string(record).map_err(json_error)?;
    line.push('\n');
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
        #[cfg(target_os = "linux")]
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut file = options.open(path).map_err(io_error)?;
    if !file.metadata().map_err(io_error)?.is_file() {
        return Err(io_error(std::io::Error::other("expected an audit file")));
    }
    file.write_all(line.as_bytes()).map_err(io_error)?;
    file.flush().map_err(io_error)
}

fn push_checked_arg(args: &mut Vec<String>, value: &str) -> Option<()> {
    if value.contains('\0') {
        return None;
    }
    args.push(value.to_owned());
    Some(())
}

fn structured_library_args(
    name: &str,
    arguments: &serde_json::Map<String, serde_json::Value>,
) -> Option<Vec<String>> {
    let mut args = Vec::new();
    match name {
        "wefton_find" => {
            // Only find has a legacy result shape.
            args.push("--structured".to_owned());
            for (k, v) in arguments {
                match k.as_str() {
                    "query" => {
                        let s = v.as_str()?;
                        args.push("--query".into());
                        push_checked_arg(&mut args, s)?;
                    }
                    "scope" => {
                        let s = v.as_str()?;
                        args.push("--scope".into());
                        push_checked_arg(&mut args, s)?;
                    }
                    "mode" => {
                        let s = v.as_str()?;
                        args.push("--mode".into());
                        push_checked_arg(&mut args, s)?;
                    }
                    "project" => {
                        let s = v.as_str()?;
                        args.push("--project".into());
                        push_checked_arg(&mut args, s)?;
                    }
                    "library" => {
                        if let Some(s) = v.as_str() {
                            args.push("--library".into());
                            push_checked_arg(&mut args, s)?;
                        } else {
                            let arr = v.as_array()?;
                            for item in arr {
                                let s = item.as_str()?;
                                args.push("--library".into());
                                push_checked_arg(&mut args, s)?;
                            }
                        }
                    }
                    "k" => {
                        let n = v.as_u64()?;
                        args.push("--k".into());
                        args.push(n.to_string());
                    }
                    "limit" => {
                        let n = v.as_u64()?;
                        args.push("--limit".into());
                        args.push(n.to_string());
                    }
                    "byte_budget" => {
                        let n = v.as_u64()?;
                        args.push("--byte-budget".into());
                        args.push(n.to_string());
                    }
                    _ => return None,
                }
            }
            Some(args)
        }
        "wefton_library_status" => {
            for (k, v) in arguments {
                match k.as_str() {
                    "library" | "id" => {
                        let s = v.as_str()?;
                        args.push("--library".into());
                        push_checked_arg(&mut args, s)?;
                    }
                    "project" => {
                        let s = v.as_str()?;
                        args.push("--project".into());
                        push_checked_arg(&mut args, s)?;
                    }
                    _ => return None,
                }
            }
            Some(args)
        }
        _ => None,
    }
}

fn tool_argv(params: Option<&serde_json::Value>) -> Option<(String, Vec<String>)> {
    let params = params?.as_object()?;
    let name = params.get("name")?.as_str()?.to_owned();
    if name.is_empty() {
        return None;
    }
    let mut args = Vec::new();
    if let Some(arguments) = params.get("arguments") {
        let arguments = arguments.as_object()?;
        if arguments.is_empty() || arguments.keys().all(|key| key == "args") {
            if let Some(words) = arguments.get("args") {
                for word in words.as_array()? {
                    let word = word.as_str()?;
                    push_checked_arg(&mut args, word)?;
                }
            }
            return Some((name, args));
        }
        // Structured group arguments translate back to CLI
        // words; anything else stays invalid params, as before.
        if !arguments.contains_key("args")
            && let Some(structured) = structured_library_args(&name, arguments)
        {
            return Some((name, structured));
        }
        if let Some(converted) = crate::agent_tools::structured_group_argv(&name, arguments) {
            for word in &converted[1..] {
                push_checked_arg(&mut args, word)?;
            }
            return Some((name, args));
        }
        return None;
    }
    Some((name, args))
}

fn tool_result(text: &str, is_error: bool) -> serde_json::Value {
    serde_json::json!({
        "content": [{"type": "text", "text": text}],
        "isError": is_error,
    })
}

fn tool_error_json(error: &wefton_foundation::core_error::WeftonError) -> String {
    let mut details = serde_json::Map::new();
    for (key, value) in &error.details {
        details.insert(scrub(key), detail_value(value));
    }
    serde_json::json!({
        "code": format!("{:?}", error.code),
        "message": scrub(&error.message),
        "details": details,
    })
    .to_string()
}

fn scrub(text: &str) -> String {
    use wefton_foundation::redact::{held_value_registry, scrub_secrets};
    scrub_secrets(text, &held_value_registry())
}

fn detail_value(value: &wefton_foundation::core_error::JsonValue) -> serde_json::Value {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    match value {
        JsonValue::Null => serde_json::Value::Null,
        JsonValue::Bool(flag) => serde_json::Value::Bool(*flag),
        JsonValue::Number(JsonNumber::Signed(number)) => serde_json::Value::from(*number),
        JsonValue::Number(JsonNumber::Unsigned(number)) => serde_json::Value::from(*number),
        JsonValue::Number(JsonNumber::Float(number)) => match serde_json::Number::from_f64(*number)
        {
            Some(number) => serde_json::Value::Number(number),
            None => serde_json::Value::Null,
        },
        JsonValue::String(text) => serde_json::Value::String(scrub(text)),
        JsonValue::Array(items) => {
            serde_json::Value::Array(items.iter().map(detail_value).collect())
        }
        JsonValue::Object(members) => {
            let mut object = serde_json::Map::new();
            for (key, item) in members {
                object.insert(scrub(key), detail_value(item));
            }
            serde_json::Value::Object(object)
        }
    }
}

fn result_frame(id: serde_json::Value, result: serde_json::Value) -> serde_json::Value {
    serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error_frame(id: Option<&serde_json::Value>, code: i64, message: &str) -> serde_json::Value {
    let id = id.cloned().unwrap_or(serde_json::Value::Null);
    serde_json::json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn io_error(error: std::io::Error) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message: error.to_string(),
        details: std::collections::BTreeMap::new(),
    }
}

fn json_error(error: serde_json::Error) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message: error.to_string(),
        details: std::collections::BTreeMap::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_feature_ports::commands::CommandSpec;

    fn probe_registry() -> crate::command_registry::RegisteredCommands {
        use crate::command_registry::{command_registry, register_output_group};
        let context = GlobalContext {
            data_dir: std::path::PathBuf::new(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let registry = command_registry(
            context,
            std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
        );
        register_output_group(
            &registry,
            CommandSpec {
                group: "probe".into(),
                subcommands: vec!["run".into()],
                usage: vec!["probe run [options]".into()],
            },
            probe_handler,
        )
        .unwrap();
        register_output_group(
            &registry,
            CommandSpec {
                group: "broken".into(),
                subcommands: Vec::new(),
                usage: Vec::new(),
            },
            broken_handler,
        )
        .unwrap();
        registry
    }

    fn probe_handler(
        argv: &[String],
        _context: &GlobalContext,
        stdout: &mut dyn Write,
    ) -> Result<crate::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
        assert_eq!(argv.first().map(String::as_str), Some("probe"));
        if argv.get(1).is_some_and(|word| word == "slow") {
            writeln!(stdout, "start").map_err(io_error)?;
            std::thread::sleep(std::time::Duration::from_millis(100));
            writeln!(stdout, "finish").map_err(io_error)?;
            return Ok(crate::cli_output::ExitCode::Success);
        }
        if argv.get(1).is_some_and(|word| word == "echo") {
            writeln!(stdout, "{}", argv.get(2).map(String::as_str).unwrap_or(""))
                .map_err(io_error)?;
            return Ok(crate::cli_output::ExitCode::Success);
        }
        if argv.get(1).is_some_and(|word| word == "big") {
            stdout
                .write_all(&vec![b'x'; 2 * 1024 * 1024])
                .map_err(io_error)?;
            return Ok(crate::cli_output::ExitCode::Success);
        }
        writeln!(stdout, "probe-output").map_err(|error| {
            wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IoError,
                message: error.to_string(),
                details: std::collections::BTreeMap::new(),
            }
        })?;
        Ok(crate::cli_output::ExitCode::Success)
    }

    fn broken_handler(
        _argv: &[String],
        _context: &GlobalContext,
        _stdout: &mut dyn Write,
    ) -> Result<crate::cli_output::ExitCode, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::NotFound,
            message: "missing probe record".into(),
            details: std::collections::BTreeMap::from([(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String("probe_absent".into()),
            )]),
        })
    }

    fn round_trip(lines: &[&str]) -> Vec<serde_json::Value> {
        let registry = probe_registry();
        let context = registry.global_context();
        let input = lines.join("\n") + "\n";
        let mut output = Vec::new();
        let mut reader = std::io::BufReader::new(input.as_bytes());
        run_loop(
            &mut reader,
            &mut output,
            &registry,
            &|_| Ok(context.clone()),
            &McpSessionConfig::legacy(),
        )
        .unwrap();
        String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn temp_audit(label: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("wefton-mcp-unit-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let audit = dir.join(MCP_AUDIT_FILE);
        (dir, audit)
    }

    fn capped_round_trip(lines: &[&str], config: &McpSessionConfig) -> Vec<serde_json::Value> {
        let registry = probe_registry();
        let context = registry.global_context();
        let input = lines.join("\n") + "\n";
        let mut output = Vec::new();
        let mut reader = std::io::BufReader::new(input.as_bytes());
        run_loop(
            &mut reader,
            &mut output,
            &registry,
            &|_| Ok(context.clone()),
            config,
        )
        .unwrap();
        String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn cap_refuses_beyond_limit_in_both_languages_and_audits_each_call_once() {
        use wefton_feature_ports::skills::SkillLanguage;
        for (lang, expected, other) in [
            (
                SkillLanguage::En,
                "MCP tool call cap exceeded for this session",
                "此工作階段的 MCP 工具呼叫次數已超過上限",
            ),
            (
                SkillLanguage::ZhTw,
                "此工作階段的 MCP 工具呼叫次數已超過上限",
                "MCP tool call cap exceeded",
            ),
        ] {
            let (dir, audit) = temp_audit("cap");
            let config = McpSessionConfig {
                max_tool_calls: 1,
                audit_path: Some(audit.clone()),
                lang: lang.clone(),
                ..McpSessionConfig::legacy()
            };
            let frames = capped_round_trip(
                &[
                    r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"probe","arguments":{"args":["run"]}}}"#,
                    r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"probe","arguments":{"args":["run"]}}}"#,
                ],
                &config,
            );
            assert_eq!(frames.len(), 2, "{lang:?}");
            assert_eq!(frames[0]["result"]["isError"], false, "{frames:?}");
            assert_eq!(frames[1]["result"]["isError"], true, "{frames:?}");
            let refusal: serde_json::Value =
                serde_json::from_str(frames[1]["result"]["content"][0]["text"].as_str().unwrap())
                    .unwrap();
            assert_eq!(refusal["code"], CALL_CAP_REASON);
            assert_eq!(refusal["message"], expected);
            assert!(!refusal["message"].as_str().unwrap().contains(other));
            assert_eq!(refusal["limit"], 1);
            let records: Vec<serde_json::Value> = std::fs::read_to_string(&audit)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(records.len(), 2, "{records:?}");
            assert_eq!(records[0]["seq"], 1);
            assert_eq!(records[0]["tool"], "probe");
            assert_eq!(records[0]["outcome"], "success");
            assert_eq!(records[0]["reason"], serde_json::Value::Null);
            assert_eq!(records[1]["seq"], 2);
            assert_eq!(records[1]["outcome"], "refused");
            assert_eq!(records[1]["reason"], CALL_CAP_REASON);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn effect_authorization_frames_carry_only_service_allowlisted_details() {
        // The MCP serializer emits the details it is given; the service
        // allowlists effect-authorization errors (reason, operation, lock,
        // retryable) before they can reach this path, so a caller-supplied
        // verifier detail can never appear in a frame. This pins that
        // contract for a representative effect-authorization error.
        use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
        let error = WeftonError {
            code: ErrorCode::IoError,
            message: "session.run effect authorization failed / session.run 效果授權失敗".into(),
            details: [
                ("reason".into(), JsonValue::String("lock_timeout".into())),
                ("operation".into(), JsonValue::String("session.run".into())),
                (
                    "lock".into(),
                    JsonValue::String("effect-authorization".into()),
                ),
                ("retryable".into(), JsonValue::Bool(true)),
            ]
            .into(),
        };
        let frame: serde_json::Value = serde_json::from_str(&tool_error_json(&error)).unwrap();
        assert_eq!(frame["code"], "IoError");
        assert_eq!(
            frame["message"],
            "session.run effect authorization failed / session.run 效果授權失敗"
        );
        assert_eq!(frame["details"]["reason"], "lock_timeout");
        assert_eq!(frame["details"]["operation"], "session.run");
        assert_eq!(frame["details"]["lock"], "effect-authorization");
        assert_eq!(frame["details"]["retryable"], true);
        assert_eq!(frame["details"].as_object().unwrap().len(), 4);
    }
    #[test]
    fn audit_write_failure_preserves_the_call_result() {
        use wefton_feature_ports::skills::SkillLanguage;
        let missing = std::env::temp_dir()
            .join(format!("wefton-mcp-unit-missing-{}", std::process::id()))
            .join("no-such-dir")
            .join(MCP_AUDIT_FILE);
        let config = McpSessionConfig {
            max_tool_calls: 10,
            audit_path: Some(missing),
            lang: SkillLanguage::En,
            ..McpSessionConfig::legacy()
        };
        let frames = capped_round_trip(
            &[
                r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"probe","arguments":{"args":["run"]}}}"#,
            ],
            &config,
        );
        assert_eq!(frames[0]["result"]["isError"], false);
        assert_eq!(frames[0]["result"]["content"][0]["text"], "probe-output\n");
        let text = frames[0]["result"]["content"][1]["text"].as_str().unwrap();
        assert!(text.contains(AUDIT_WRITE_REASON), "{text}");
    }

    #[test]
    fn malformed_frames_recover_and_slow_output_stays_in_one_frame() {
        let oversized = "X".repeat(MAX_FRAME_BYTES + 1);
        let frames = round_trip(&[
            &oversized,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"probe","arguments":{"arg":[]}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"probe","arguments":{"args":["\u0000"]}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"probe","arguments":{"args":["slow"]}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
        ]);
        assert_eq!(frames.len(), 5);
        assert_eq!(frames[0]["error"]["message"], "Frame too large");
        assert_eq!(frames[1]["error"]["code"], -32602);
        assert_eq!(frames[2]["error"]["code"], -32602);
        assert_eq!(frames[3]["id"], 3);
        assert_eq!(frames[3]["result"]["content"][0]["text"], "start\nfinish\n");
        assert_eq!(frames[4]["id"], 4);
    }

    #[test]
    fn protocol_edges_answer_without_touching_services() {
        let frames = round_trip(&[
            "",
            "\u{feff}{\"jsonrpc\": \"2.0\", \"id\": 1, \"method\": \"initialize\", \"params\": {}}",
            "not json",
            "[1, 2]",
            "{\"jsonrpc\": \"2.0\", \"method\": \"notifications/initialized\", \"params\": {}}",
            "{\"jsonrpc\": \"2.0\", \"id\": 2, \"method\": \"no-such-method\"}",
            "{\"jsonrpc\": \"1.0\", \"id\": 3, \"method\": \"tools/list\"}",
            "{\"jsonrpc\": \"2.0\", \"id\": 4, \"method\": \"tools/call\", \"params\": {}}",
            "{\"jsonrpc\": \"2.0\", \"id\": 5, \"method\": \"tools/call\", \"params\": {\"name\": \"nope\", \"arguments\": {}}}",
            "{\"jsonrpc\": \"2.0\", \"id\": 6, \"method\": \"tools/call\", \"params\": {\"name\": \"probe\", \"arguments\": {\"args\": [\"run\"]}}}",
            "{\"jsonrpc\": \"2.0\", \"id\": 7, \"method\": \"tools/call\", \"params\": {\"name\": \"broken\", \"arguments\": {}}}",
            "{\"jsonrpc\": \"2.0\", \"id\": null, \"method\": \"tools/list\"}",
        ]);
        assert_eq!(frames.len(), 10);
        assert_eq!(frames[0]["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(frames[0]["result"]["serverInfo"]["name"], "wefton");
        assert_eq!(frames[0]["id"], 1);
        assert_eq!(frames[1]["error"]["code"], -32700);
        assert_eq!(frames[2]["error"]["code"], -32600);
        assert_eq!(frames[3]["error"]["code"], -32601);
        assert_eq!(frames[3]["id"], 2);
        assert_eq!(frames[4]["error"]["code"], -32600);
        assert_eq!(frames[5]["error"]["code"], -32602);
        assert_eq!(frames[6]["error"]["code"], -32602);
        assert_eq!(frames[7]["result"]["isError"], false);
        assert_eq!(frames[7]["result"]["content"][0]["text"], "probe-output\n");
        assert_eq!(frames[8]["result"]["isError"], true);
        assert!(
            frames[8]["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("probe_absent")
        );
        let names: Vec<&str> = frames[9]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["probe", "broken"]);
        assert_eq!(
            frames[9]["result"]["tools"][0]["description"],
            "probe run [options]"
        );
        assert_eq!(frames[9]["result"]["tools"][1]["description"], "broken");
    }

    fn raw_round_trip(input: &[u8]) -> Vec<serde_json::Value> {
        let registry = probe_registry();
        let context = registry.global_context();
        let mut output = Vec::new();
        let mut reader = std::io::BufReader::new(input);
        run_loop(
            &mut reader,
            &mut output,
            &registry,
            &|_| Ok(context.clone()),
            &McpSessionConfig::legacy(),
        )
        .unwrap();
        String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn windows_line_ends_and_utf8_survive_the_round_trip() {
        // A Windows-side client speaks CRLF; JSON must still parse, and
        // CJK/emoji arguments must come back byte-identical.
        let word = "沙盒測試🚀";
        let call = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {"name": "probe", "arguments": {"args": ["echo", word]}},
        });
        let mut input = serde_json::to_string(&serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {},
        }))
        .unwrap();
        input.push_str("\r\n");
        input.push_str(&serde_json::to_string(&call).unwrap());
        input.push_str("\r\n");
        let frames = raw_round_trip(input.as_bytes());
        assert_eq!(frames.len(), 2, "{frames:?}");
        assert_eq!(frames[0]["id"], 1);
        assert_eq!(frames[1]["id"], 7);
        assert_eq!(frames[1]["result"]["isError"], false);
        let text = frames[1]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(word), "{text}");
    }

    #[test]
    fn long_answers_leave_whole() {
        // Replies carry no size cap: a 2 MiB answer arrives as one frame.
        let call = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "probe", "arguments": {"args": ["big"]}},
        });
        let input = serde_json::to_string(&call).unwrap() + "\n";
        let frames = raw_round_trip(input.as_bytes());
        assert_eq!(frames.len(), 1);
        let text = frames[0]["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(text.len(), 2 * 1024 * 1024, "the whole answer arrives");
    }

    #[test]
    fn oversized_frames_are_refused_without_killing_the_session() {
        let big = "x".repeat(MAX_FRAME_BYTES + 16);
        let bad =
            format!("{{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"ping\",\"pad\":\"{big}\"}}\n");
        let good = "{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"ping\"}\n";
        let frames = raw_round_trip(format!("{bad}{good}").as_bytes());
        assert_eq!(frames.len(), 2, "{frames:?}");
        assert_eq!(frames[0]["error"]["code"], -32700);
        assert_eq!(frames[1]["id"], 10);
    }
}
