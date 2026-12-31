use std::collections::BTreeMap;
use std::io::Write;

use wefton_feature_ports::intake::{IntakeState, ProjectAccess, ServerTransport};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_foundation::redact::{HeldValueRegistry, held_value_registry, scrub_secrets};

use crate::cli_output::edit_distance;

const MCP_SUBCOMMANDS: [&str; 5] = ["propose", "decide", "revoke", "replay", "list"];
const PROPOSE_VALUE_FLAGS: &[&str] = &[
    "project",
    "actor",
    "name",
    "purpose",
    "transport",
    "command",
    "arg",
    "url",
    "env",
    "tool",
    "network",
    "project-access",
    "lang",
];
const TTL_DEFAULT: u64 = 3600;
const TTL_MIN: u64 = 1;
const TTL_MAX: u64 = 86400;

#[derive(Clone, PartialEq, Eq)]
pub struct McpProposeArgs {
    pub project: String,
    pub actor: String,
    pub name: String,
    pub purpose: String,
    pub transport: wefton_feature_ports::intake::ServerTransport,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub env_names: Vec<String>,
    pub tools: Vec<String>,
    pub network: bool,
    pub project_access: ProjectAccess,
    pub lang: crate::cli_output::Language,
}

impl std::fmt::Debug for McpProposeArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpProposeArgs")
            .field("project", &self.project)
            .field("actor", &self.actor)
            .field("name", &self.name)
            .field("purpose", &self.purpose)
            .field("transport", &self.transport)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("url", &format_args!("<redacted>"))
            .field("env_names", &self.env_names)
            .field("tools", &self.tools)
            .field("lang", &self.lang)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecideArgs {
    pub id: String,
    pub principal: String,
    pub decision: wefton_feature_ports::intake::IntakeState,
    pub rationale: Option<String>,
    pub lang: crate::cli_output::Language,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevokeArgs {
    pub id: String,
    pub principal: String,
    pub rationale: Option<String>,
    pub lang: crate::cli_output::Language,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayArgs {
    pub project: String,
    pub actor: String,
    pub lang: crate::cli_output::Language,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListArgs {
    pub project: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentTokenIssueArgs {
    pub project: String,
    pub agent: String,
    pub ttl: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpCommand {
    Propose(crate::mcp_intake_cli::McpProposeArgs),
    Decide(crate::mcp_intake_cli::DecideArgs),
    Revoke(crate::mcp_intake_cli::RevokeArgs),
    Replay(crate::mcp_intake_cli::ReplayArgs),
    List(crate::mcp_intake_cli::ListArgs),
}

pub fn parse_mcp_command(
    argv: &[String],
) -> Result<crate::mcp_intake_cli::McpCommand, wefton_foundation::core_error::WeftonError> {
    let (sub, rest) = split_sub(argv);
    match sub {
        Some("propose") => parse_propose(rest),
        Some("decide") => parse_decide(rest),
        Some("revoke") => parse_revoke(rest),
        Some("replay") => parse_replay(rest),
        Some("list") => parse_list(rest),
        _ => Err(unknown_subcommand("mcp-server", sub, &MCP_SUBCOMMANDS)),
    }
}

pub fn parse_agent_token_issue(
    argv: &[String],
) -> Result<crate::mcp_intake_cli::AgentTokenIssueArgs, wefton_foundation::core_error::WeftonError>
{
    let (sub, rest) = split_sub(argv);
    if sub != Some("issue") {
        return Err(unknown_subcommand("agent-token", sub, &["issue"]));
    }
    let parsed = scan(rest, &["project", "agent", "ttl"], &[], &[])?;
    let (Some(project), Some(agent)) = (
        required(parsed.last("project")),
        required(parsed.last("agent")),
    ) else {
        return Err(usage("agent-token issue needs --project and --agent"));
    };
    let ttl = match parsed.last("ttl") {
        Some(raw) => parse_ttl(raw)?,
        None => TTL_DEFAULT,
    };
    Ok(crate::mcp_intake_cli::AgentTokenIssueArgs {
        project: project.to_string(),
        agent: agent.to_string(),
        ttl,
    })
}

pub fn emit_mcp_output(
    confirmation: Option<&str>,
    record: &wefton_foundation::core_error::JsonValue,
    held: &wefton_foundation::redact::HeldValueRegistry,
    stdout: &mut dyn std::io::Write,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let mut text = String::new();
    if let Some(line) = confirmation {
        text.push_str(line);
        text.push('\n');
    }
    encode_json(&scrub_value(record, held), 0, &mut text);
    text.push('\n');
    write_text(stdout, &text, held)
}

pub fn emit_agent_token(
    token: &str,
    stdout: &mut dyn std::io::Write,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let text = format!("{token}\n");
    write_text(stdout, &text, &held_value_registry())
}

struct Words {
    values: Vec<(String, String)>,
    switches: Vec<String>,
    positionals: Vec<String>,
}

impl Words {
    fn last(&self, name: &str) -> Option<&str> {
        self.values
            .iter()
            .rev()
            .find(|(flag, _)| flag == name)
            .map(|(_, value)| value.as_str())
    }

    fn all(&self, name: &str) -> Vec<String> {
        self.values
            .iter()
            .filter(|(flag, _)| flag == name)
            .map(|(_, value)| value.clone())
            .collect()
    }

    fn has(&self, name: &str) -> bool {
        self.switches.iter().any(|flag| flag == name)
    }
}

fn usage(message: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("usage_error".to_string()),
    );
    wefton_foundation::core_error::wefton_error(
        ErrorCode::InvalidInput,
        message,
        &details,
        &held_value_registry(),
    )
}

fn split_sub(argv: &[String]) -> (Option<&str>, &[String]) {
    match argv.split_first() {
        Some((first, rest)) => (Some(first.as_str()), rest),
        None => (None, &[]),
    }
}

fn required(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}

fn scan(
    words: &[String],
    values: &[&str],
    switches: &[&str],
    repeat: &[&str],
) -> Result<Words, WeftonError> {
    let mut parsed = Words {
        values: Vec::new(),
        switches: Vec::new(),
        positionals: Vec::new(),
    };
    // An option given twice is refused, as on every command: only the
    // listed repeatable options (`arg`, `env`, `tool` on propose) may
    // repeat; every other option takes one value.
    let mut seen: Vec<String> = Vec::new();
    let mut index = 0;
    while index < words.len() {
        let word = words[index].as_str();
        index += 1;
        let Some(body) = word.strip_prefix("--") else {
            parsed.positionals.push(word.to_string());
            continue;
        };
        let (name, inline) = match body.split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_string())),
            None => (body, None),
        };
        if name == "json" && inline.is_none() {
            if seen.iter().any(|seen| seen == name) {
                return Err(usage("option --json takes one value"));
            }
            seen.push(name.to_string());
            parsed.switches.push(name.to_string());
        } else if name == "data-dir" || values.contains(&name) {
            let value = match inline {
                Some(value) => value,
                None => match words.get(index) {
                    Some(next) if !next.starts_with("--") => {
                        index += 1;
                        next.clone()
                    }
                    _ => return Err(usage(&format!("option --{name} needs a value"))),
                },
            };
            if !repeat.contains(&name) && seen.iter().any(|seen| seen == name) {
                return Err(usage(&format!("option --{name} takes one value")));
            }
            seen.push(name.to_string());
            parsed.values.push((name.to_string(), value));
        } else if switches.contains(&name) && inline.is_none() {
            if seen.iter().any(|seen| seen == name) {
                return Err(usage(&format!("option --{name} takes one value")));
            }
            seen.push(name.to_string());
            parsed.switches.push(name.to_string());
        } else {
            let accepted: Vec<String> = std::iter::once("data-dir")
                .chain(values.iter().copied())
                .chain(switches.iter().copied())
                .map(|flag| format!("--{flag}"))
                .collect();
            return Err(usage(&format!(
                "unknown option --{name}; accepted flags: {} / 未知選項 --{name}；可接受的旗標：{}",
                accepted.join(", "),
                accepted.join(", ")
            )));
        }
    }
    Ok(parsed)
}

fn mcp_lang(
    value: Option<&str>,
    command: &str,
) -> Result<crate::cli_output::Language, WeftonError> {
    match value {
        None | Some("en") => Ok(crate::cli_output::Language::En),
        Some("zh-TW") => Ok(crate::cli_output::Language::ZhTw),
        Some(_) => Err(usage(&format!("{command} needs --lang en or --lang zh-TW"))),
    }
}

fn parse_propose(words: &[String]) -> Result<McpCommand, WeftonError> {
    let parsed = scan(words, PROPOSE_VALUE_FLAGS, &[], &["arg", "env", "tool"])?;
    let lang = mcp_lang(parsed.last("lang"), "mcp-server propose")?;
    let (Some(project), Some(actor), Some(name), Some(purpose), Some(transport)) = (
        required(parsed.last("project")),
        required(parsed.last("actor")),
        required(parsed.last("name")),
        required(parsed.last("purpose")),
        required(parsed.last("transport")),
    ) else {
        return Err(usage(
            "mcp-server propose needs --project, --actor, --name, --purpose and --transport",
        ));
    };
    let transport = match transport {
        "stdio" => ServerTransport::Stdio,
        "http" => ServerTransport::Http,
        "sse" => ServerTransport::Sse,
        _ => return Err(usage("--transport must be one of stdio, http, sse")),
    };
    let env_names = parsed.all("env");
    if env_names.iter().any(|name| name.contains('=')) {
        return Err(usage("--env takes a variable name, not an assignment"));
    }
    let network = match parsed.last("network") {
        Some("full") => true,
        None | Some("none") => false,
        Some(_) => return Err(usage("--network must be full or none")),
    };
    let project_access = match parsed.last("project-access") {
        None => ProjectAccess::None,
        Some(text) => ProjectAccess::parse(text)
            .ok_or_else(|| usage("--project-access must be none, read or write"))?,
    };
    Ok(McpCommand::Propose(McpProposeArgs {
        project: project.to_string(),
        actor: actor.to_string(),
        name: name.to_string(),
        purpose: purpose.to_string(),
        transport,
        command: parsed.last("command").map(str::to_string),
        args: parsed.all("arg"),
        url: parsed.last("url").map(str::to_string),
        env_names,
        tools: parsed.all("tool"),
        network,
        project_access,
        lang,
    }))
}

fn parse_decide(words: &[String]) -> Result<McpCommand, WeftonError> {
    let parsed = scan(
        words,
        &["principal", "rationale", "lang"],
        &["approve", "deny"],
        &[],
    )?;
    let lang = mcp_lang(parsed.last("lang"), "mcp-server decide")?;
    let id = parsed
        .positionals
        .first()
        .map(String::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| usage("missing argument: mcp-server decide <id>"))?;
    let (approve, deny) = (parsed.has("approve"), parsed.has("deny"));
    if approve == deny {
        return Err(usage(
            "mcp-server decide needs exactly one of --approve or --deny",
        ));
    }
    let principal = required(parsed.last("principal"))
        .ok_or_else(|| usage("mcp-server decide needs --principal human:<name>|agent:<leader>"))?;
    let decision = if approve {
        IntakeState::Approved
    } else {
        IntakeState::Denied
    };
    Ok(McpCommand::Decide(DecideArgs {
        id: id.to_string(),
        principal: principal.to_string(),
        decision,
        rationale: parsed.last("rationale").map(str::to_string),
        lang,
    }))
}

fn parse_revoke(words: &[String]) -> Result<McpCommand, WeftonError> {
    let parsed = scan(words, &["principal", "rationale", "lang"], &[], &[])?;
    let lang = mcp_lang(parsed.last("lang"), "mcp-server revoke")?;
    let id = parsed
        .positionals
        .first()
        .map(String::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| usage("missing argument: mcp-server revoke <id>"))?;
    let principal = required(parsed.last("principal"))
        .ok_or_else(|| usage("mcp-server revoke needs --principal human:<name>|agent:<leader>"))?;
    Ok(McpCommand::Revoke(RevokeArgs {
        id: id.to_string(),
        principal: principal.to_string(),
        rationale: parsed.last("rationale").map(str::to_string),
        lang,
    }))
}

fn parse_replay(words: &[String]) -> Result<McpCommand, WeftonError> {
    let parsed = scan(words, &["project", "actor", "lang"], &[], &[])?;
    let lang = mcp_lang(parsed.last("lang"), "mcp-server replay")?;
    let (Some(project), Some(actor)) = (
        required(parsed.last("project")),
        required(parsed.last("actor")),
    ) else {
        return Err(usage(
            "mcp-server replay needs --project and --actor human:<name>|agent:<leader>",
        ));
    };
    Ok(McpCommand::Replay(ReplayArgs {
        project: project.to_string(),
        actor: actor.to_string(),
        lang,
    }))
}

fn parse_list(words: &[String]) -> Result<McpCommand, WeftonError> {
    let parsed = scan(words, &["project"], &[], &[])?;
    let project =
        required(parsed.last("project")).ok_or_else(|| usage("mcp-server list needs --project"))?;
    Ok(McpCommand::List(ListArgs {
        project: project.to_string(),
    }))
}

fn parse_ttl(raw: &str) -> Result<u64, WeftonError> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(usage(&format!("invalid --ttl: {raw}")));
    }
    match raw.parse::<u64>() {
        Ok(seconds) if (TTL_MIN..=TTL_MAX).contains(&seconds) => Ok(seconds),
        _ => Err(usage(&format!(
            "--ttl must be an integer from {TTL_MIN} to {TTL_MAX}"
        ))),
    }
}

fn unknown_subcommand(group: &str, sub: Option<&str>, valid: &[&str]) -> WeftonError {
    let mut message = format!(
        "unknown {group} subcommand: {}; valid subcommands: {}",
        sub.unwrap_or("(none)"),
        valid.join(", ")
    );
    if let Some(word) = sub.filter(|text| !text.is_empty()) {
        let closest = valid.iter().copied().reduce(|best, candidate| {
            if edit_distance(word, candidate) < edit_distance(word, best) {
                candidate
            } else {
                best
            }
        });
        if let Some(closest) = closest {
            message.push_str(&format!("; closest spelling: {closest}"));
        }
    }
    usage(&message)
}

fn scrub_value(value: &JsonValue, held: &HeldValueRegistry) -> JsonValue {
    match value {
        JsonValue::String(text) => JsonValue::String(scrub_secrets(text, held)),
        JsonValue::Array(items) => {
            JsonValue::Array(items.iter().map(|item| scrub_value(item, held)).collect())
        }
        JsonValue::Object(members) => JsonValue::Object(
            members
                .iter()
                .map(|(key, item)| (key.clone(), scrub_value(item, held)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn write_text(
    stdout: &mut dyn Write,
    text: &str,
    held: &HeldValueRegistry,
) -> Result<(), WeftonError> {
    stdout.write_all(text.as_bytes()).map_err(|error| {
        wefton_foundation::core_error::wefton_error(
            ErrorCode::IoError,
            &error.to_string(),
            &BTreeMap::new(),
            held,
        )
    })
}

pub(crate) fn encode_json(value: &JsonValue, depth: usize, out: &mut String) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        JsonValue::Number(number) => encode_number(*number, out),
        JsonValue::String(text) => encode_string(text, out),
        JsonValue::Array(items) if items.is_empty() => out.push_str("[]"),
        JsonValue::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                out.push_str(if index == 0 { "\n" } else { ",\n" });
                push_indent(out, depth + 1);
                encode_json(item, depth + 1, out);
            }
            out.push('\n');
            push_indent(out, depth);
            out.push(']');
        }
        JsonValue::Object(members) if members.is_empty() => out.push_str("{}"),
        JsonValue::Object(members) => {
            out.push('{');
            for (index, (key, item)) in members.iter().enumerate() {
                out.push_str(if index == 0 { "\n" } else { ",\n" });
                push_indent(out, depth + 1);
                encode_string(key, out);
                out.push_str(": ");
                encode_json(item, depth + 1, out);
            }
            out.push('\n');
            push_indent(out, depth);
            out.push('}');
        }
    }
}

fn push_indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

fn encode_number(number: JsonNumber, out: &mut String) {
    match number {
        JsonNumber::Signed(value) => out.push_str(&value.to_string()),
        JsonNumber::Unsigned(value) => out.push_str(&value.to_string()),
        JsonNumber::Float(value) if value.is_finite() => out.push_str(&value.to_string()),
        JsonNumber::Float(_) => out.push_str("null"),
    }
}

fn encode_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            control if (control as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", control as u32));
            }
            other => out.push(other),
        }
    }
    out.push('"');
}
