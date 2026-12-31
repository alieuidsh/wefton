//! Typed agent retrieval tools (3+1), role profiles, and the shared
//! actionable error envelope.
//!
//! Single source of truth for the agent-facing surface: the MCP stdio
//! projection and the slim CLI verbs (`wefton search|relations|outline|
//! index-status`) are both projected from these definitions, so the two
//! channels cannot drift apart.

/// The four typed retrieval tools, in offered order.
pub const TYPED_TOOLS: [&str; 4] = [
    "wefton_search",
    "wefton_relations",
    "wefton_outline",
    "wefton_status",
];

/// Default `byte_budget` for `wefton_search` / `wefton_relations`;
/// the final value is set by experiment, not by preference.
pub const DEFAULT_BYTE_BUDGET: u64 = 4000;
/// Allowed `byte_budget` range for the typed tools.
pub const MIN_BYTE_BUDGET: u64 = 512;
pub const MAX_BYTE_BUDGET: u64 = 32000;

/// MCP surface selection (`--mcp-surface legacy|v1`, experiment switch).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McpSurface {
    /// Typed 3+1 surface with role filtering (V1 default).
    #[default]
    V1,
    /// Legacy untyped `args: string[]` surface over every registry group
    /// (experiment Arm B and host debugging only).
    Legacy,
}

impl McpSurface {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "v1" => Some(Self::V1),
            "legacy" => Some(Self::Legacy),
            _ => None,
        }
    }
}

/// Role a launched agent runs as; drives the static tool filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AgentProfile {
    Worker,
    Engineer,
    Reviewer,
    Researcher,
    Dispatcher,
    Integrator,
    /// Host-side controlling leader (trimmed 13-tool surface).
    #[default]
    Leader,
    /// Unfiltered host surface (human terminal / tests); never injected
    /// into a launched agent.
    Host,
}

impl AgentProfile {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "worker" => Some(Self::Worker),
            "engineer" => Some(Self::Engineer),
            "reviewer" => Some(Self::Reviewer),
            "researcher" => Some(Self::Researcher),
            "dispatcher" => Some(Self::Dispatcher),
            "integrator" => Some(Self::Integrator),
            "leader" => Some(Self::Leader),
            "host" => Some(Self::Host),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Worker => "worker",
            Self::Engineer => "engineer",
            Self::Reviewer => "reviewer",
            Self::Researcher => "researcher",
            Self::Dispatcher => "dispatcher",
            Self::Integrator => "integrator",
            Self::Leader => "leader",
            Self::Host => "host",
        }
    }

    /// True for every agent wefton launches (never the host leader/human).
    pub fn is_launched_agent(self) -> bool {
        !matches!(self, Self::Leader | Self::Host)
    }

    /// Typed retrieval tools this profile may see *and* call. The filter
    /// refuses calls to tools outside this list; hiding alone is not the
    /// boundary.
    pub fn typed_tools(self) -> &'static [&'static str] {
        match self {
            Self::Worker | Self::Engineer | Self::Reviewer => &TYPED_TOOLS[..3],
            Self::Researcher | Self::Integrator | Self::Leader | Self::Host => &TYPED_TOOLS,
            Self::Dispatcher => &[],
        }
    }

    /// Legacy orchestration groups kept on the MCP surface for this
    /// profile (leader: 9 trimmed groups; integrator: review + status).
    pub fn orchestration_groups(self) -> &'static [&'static str] {
        match self {
            Self::Leader | Self::Host => &[
                "status", "agent", "task", "wait", "message", "result", "review", "project",
                "usage",
            ],
            Self::Integrator => &["review", "status"],
            _ => &[],
        }
    }

    pub fn allows_typed(self, tool: &str) -> bool {
        self.typed_tools().contains(&tool)
    }

    pub fn allows_group(self, group: &str) -> bool {
        self.orchestration_groups().contains(&group)
    }
}

/// Read-only annotations shared by every typed tool.
pub fn tool_annotations() -> serde_json::Value {
    serde_json::json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false,
    })
}

fn budget_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "integer",
        "minimum": MIN_BYTE_BUDGET,
        "maximum": MAX_BYTE_BUDGET,
        "default": DEFAULT_BYTE_BUDGET,
    })
}

/// Strict input schema for a typed tool (`additionalProperties: false`).
pub fn tool_input_schema(name: &str) -> Option<serde_json::Value> {
    let schema = match name {
        "wefton_search" => serde_json::json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["query"],
            "properties": {
                "query": {"type": "string", "minLength": 1, "maxLength": 1024},
                "source": {"type": "string", "enum": ["auto", "code", "docs"], "default": "auto"},
                "code_kind": {"type": "string", "enum": ["all", "symbol", "text", "file"], "default": "all"},
                "docs_mode": {"type": "string", "enum": ["hybrid", "keyword", "vector"], "default": "hybrid"},
                "path_glob": {"type": "string", "maxLength": 256},
                "libraries": {"type": "array", "items": {"type": "string"}, "maxItems": 16},
                "byte_budget": budget_schema(),
                "cursor": {"type": "string", "maxLength": 8192},
                "response_format": {"type": "string", "enum": ["concise", "detailed"], "default": "concise"},
            },
        }),
        "wefton_relations" => serde_json::json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["symbol"],
            "properties": {
                "symbol": {"type": "string", "minLength": 1, "maxLength": 512},
                "kind": {"type": "string", "enum": ["callers", "callees", "refs", "impact"], "default": "callers"},
                "path": {"type": "string", "maxLength": 1024},
                "depth": {"type": "integer", "minimum": 1, "maximum": 6, "default": 3},
                "min_confidence": {"type": "string", "enum": ["high", "medium", "lead"]},
                "allow_ambiguous": {"type": "boolean", "default": false},
                "byte_budget": budget_schema(),
                "cursor": {"type": "string", "maxLength": 8192},
                "response_format": {"type": "string", "enum": ["concise", "detailed"], "default": "concise"},
            },
        }),
        "wefton_outline" => serde_json::json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["paths"],
            "properties": {
                "paths": {"type": "array", "items": {"type": "string", "minLength": 1, "maxLength": 1024}, "minItems": 1, "maxItems": 5},
                "kinds": {"type": "array", "items": {"type": "string"}, "maxItems": 16},
                "byte_budget": budget_schema(),
                "response_format": {"type": "string", "enum": ["concise", "detailed"], "default": "concise"},
            },
        }),
        "wefton_status" => serde_json::json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "repo": {"type": "string", "maxLength": 256},
            },
        }),
        _ => return None,
    };
    Some(schema)
}

/// One-line description plus when to use the host's own tools instead.
pub fn tool_description(name: &str) -> Option<&'static str> {
    Some(match name {
        "wefton_search" => {
            "Search code and documents; returns labelled ## code / ## docs sections. \
             Use for symbols and cross-file or document questions; use the host file tools for one known file. \
             Example: {\"query\":\"retry backoff\",\"source\":\"auto\"}"
        }
        "wefton_relations" => {
            "Callers, callees, references or impact for one symbol; ambiguous names return candidates to disambiguate with path. \
             Example: {\"symbol\":\"run_loop\",\"kind\":\"callers\"}"
        }
        "wefton_outline" => {
            "Line ranges and one-line signatures for 1-5 files; pair with the host read tool at those ranges. \
             Example: {\"paths\":[\"src/main.rs\"]}"
        }
        "wefton_status" => {
            "Index commit, coverage, skipped counts and library state in one read. Example: {}"
        }
        _ => return None,
    })
}

/// The Chinese half of a bilingual `message`, or the standard fallback
/// when it has none: like every other refusal, `messageZh` is Chinese.
fn message_zh(message: &str, reason: &str) -> String {
    message
        .rsplit_once(" / ")
        .map(|(_, rest)| rest)
        .filter(|rest| rest.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)))
        .map_or_else(
            || format!("指令被拒絕（原因代碼：{reason}）；英文說明見 message"),
            str::to_owned,
        )
}

/// The unified actionable error envelope. Permission refusals must pass an
/// empty `next_step`: they name no way around the refusal.
pub fn error_envelope(
    code: &str,
    reason: &str,
    retryable: bool,
    message: &str,
    next_step: &str,
    details: serde_json::Value,
) -> serde_json::Value {
    serde_json::json!({
        "ok": false,
        "code": code,
        "reason": reason,
        "retryable": retryable,
        "message": message,
        "messageZh": message_zh(message, reason),
        "next_step": next_step,
        "details": details,
    })
}

/// Refusal for a tool the caller's role may not use. No bypass hint.
/// The reason token plus both languages travel with every host refusal.
pub fn forbidden_envelope(profile: AgentProfile, tool: &str) -> serde_json::Value {
    error_envelope(
        "Forbidden",
        "tool_not_allowed_for_role",
        false,
        &format!(
            "tool `{tool}` is not available to role `{}` / 角色 `{}` 無法使用工具 `{tool}`",
            profile.as_str(),
            profile.as_str(),
        ),
        "",
        serde_json::json!({"tool": tool, "role": profile.as_str()}),
    )
}

/// Refusal when no role could be verified for a retrieval verb. The
/// agent-facing verbs fail closed: an absent or unverifiable role is
/// never promoted to the host surface. No bypass hint.
pub fn role_required_envelope() -> serde_json::Value {
    error_envelope(
        "Forbidden",
        "agent_role_required",
        false,
        "a verified agent role is required for this tool / 需要已驗證的代理角色才能使用此工具",
        "",
        serde_json::json!({}),
    )
}

/// Refusal for the all-projects scope from a launched agent. No bypass hint.
pub fn all_scope_envelope() -> serde_json::Value {
    error_envelope(
        "Forbidden",
        "library_scope_all_forbidden",
        false,
        "the all-projects scope is not available to launched agents; only the default scope (own project plus global) applies / 啟動的代理不可使用全部專案範圍；僅適用預設範圍（本專案加全域）",
        "",
        serde_json::json!({"scope": "all"}),
    )
}

fn closest_match(bad: &str, valid: &[&str]) -> Option<String> {
    valid
        .iter()
        .min_by_key(|v| crate::cli_output::edit_distance_pub(bad, v))
        .map(|v| (*v).to_owned())
}

fn invalid(message: &str, next_step: &str, details: serde_json::Value) -> serde_json::Value {
    error_envelope(
        "InvalidArgument",
        "invalid_argument",
        false,
        message,
        next_step,
        details,
    )
}

fn allowed_keys(schema: &serde_json::Value) -> Vec<String> {
    schema["properties"]
        .as_object()
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default()
}

fn check_keys(
    tool: &str,
    args: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), serde_json::Value> {
    let schema = tool_input_schema(tool).expect("typed tool schema");
    let valid = allowed_keys(&schema);
    for key in args.keys() {
        if !valid.iter().any(|v| v == key) {
            let valid_refs: Vec<&str> = valid.iter().map(String::as_str).collect();
            return Err(invalid(
                &format!("unknown argument `{key}` for {tool}"),
                "remove the unknown argument and retry with only the listed arguments",
                serde_json::json!({
                    "argument": key,
                    "valid_values": valid,
                    "closest_match": closest_match(key, &valid_refs),
                }),
            ));
        }
    }
    Ok(())
}

fn req_string(
    args: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    max_bytes: usize,
) -> Result<String, serde_json::Value> {
    match args.get(key) {
        Some(serde_json::Value::String(s)) if !s.is_empty() && s.len() <= max_bytes => {
            Ok(s.clone())
        }
        Some(serde_json::Value::String(s)) if s.is_empty() => Err(invalid(
            &format!("argument `{key}` must not be empty"),
            &format!("pass a non-empty `{key}` and retry"),
            serde_json::json!({"argument": key}),
        )),
        Some(_) => Err(invalid(
            &format!("argument `{key}` must be a string of at most {max_bytes} bytes"),
            &format!("pass `{key}` as a short string and retry"),
            serde_json::json!({"argument": key}),
        )),
        None => Err(invalid(
            &format!("missing required argument `{key}`"),
            &format!("pass `{key}` and retry"),
            serde_json::json!({"argument": key}),
        )),
    }
}

fn opt_enum(
    args: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    valid: &[&str],
    default: &str,
) -> Result<String, serde_json::Value> {
    match args.get(key) {
        None => Ok(default.to_owned()),
        Some(serde_json::Value::String(s)) if valid.contains(&s.as_str()) => Ok(s.clone()),
        Some(serde_json::Value::String(s)) => Err(invalid(
            &format!("argument `{key}` has unsupported value `{s}`"),
            &format!("use one of the listed values for `{key}` and retry"),
            serde_json::json!({"argument": key, "valid_values": valid, "closest_match": closest_match(s, valid)}),
        )),
        Some(_) => Err(invalid(
            &format!("argument `{key}` must be a string"),
            &format!("use one of the listed values for `{key}` and retry"),
            serde_json::json!({"argument": key, "valid_values": valid}),
        )),
    }
}

fn opt_budget(args: &serde_json::Map<String, serde_json::Value>) -> Result<u64, serde_json::Value> {
    match args.get("byte_budget") {
        None => Ok(DEFAULT_BYTE_BUDGET),
        Some(v) => match v.as_u64() {
            Some(n) if (MIN_BYTE_BUDGET..=MAX_BYTE_BUDGET).contains(&n) => Ok(n),
            Some(n) => Err(invalid(
                &format!("byte_budget {n} is out of range"),
                &format!(
                    "use a byte_budget between {MIN_BYTE_BUDGET} and {MAX_BYTE_BUDGET} and retry"
                ),
                serde_json::json!({"argument": "byte_budget", "minimum": MIN_BYTE_BUDGET, "maximum": MAX_BYTE_BUDGET}),
            )),
            None => Err(invalid(
                "argument `byte_budget` must be an integer",
                &format!(
                    "use a byte_budget between {MIN_BYTE_BUDGET} and {MAX_BYTE_BUDGET} and retry"
                ),
                serde_json::json!({"argument": "byte_budget"}),
            )),
        },
    }
}

fn opt_string(
    args: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    max_bytes: usize,
) -> Result<Option<String>, serde_json::Value> {
    match args.get(key) {
        None => Ok(None),
        Some(serde_json::Value::String(s)) if s.len() <= max_bytes => Ok(Some(s.clone())),
        Some(_) => Err(invalid(
            &format!("argument `{key}` must be a string of at most {max_bytes} bytes"),
            &format!("shorten `{key}` and retry"),
            serde_json::json!({"argument": key}),
        )),
    }
}

/// Validate typed-tool arguments for `profile` and translate them to the
/// slim CLI argv (first word is the CLI verb). The same translation backs
/// the CLI parser, so channel and CLI meanings cannot drift.
pub fn typed_call_to_argv(
    profile: AgentProfile,
    tool: &str,
    args: &serde_json::Map<String, serde_json::Value>,
) -> Result<Vec<String>, serde_json::Value> {
    if !TYPED_TOOLS.contains(&tool) {
        return Err(invalid(
            &format!("unknown typed tool `{tool}`"),
            "call one of the offered tools and retry",
            serde_json::json!({"valid_values": TYPED_TOOLS}),
        ));
    }
    if !profile.allows_typed(tool) {
        return Err(forbidden_envelope(profile, tool));
    }
    // The all-projects scope is refused for launched agents even when
    // asked for directly; it is never merely hidden.
    if profile.is_launched_agent()
        && args
            .get("scope")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("all"))
    {
        return Err(all_scope_envelope());
    }
    check_keys(tool, args)?;
    match tool {
        "wefton_search" => {
            let query = req_string(args, "query", 1024)?;
            let source = opt_enum(args, "source", &["auto", "code", "docs"], "auto")?;
            let code_kind = opt_enum(args, "code_kind", &["all", "symbol", "text", "file"], "all")?;
            let docs_mode = opt_enum(
                args,
                "docs_mode",
                &["hybrid", "keyword", "vector"],
                "hybrid",
            )?;
            let budget = opt_budget(args)?;
            let format = opt_enum(args, "response_format", &["concise", "detailed"], "concise")?;
            let mut argv = vec![
                "search".to_owned(),
                query,
                "--source".into(),
                source,
                "--code-kind".into(),
                code_kind,
                "--docs-mode".into(),
                docs_mode,
                "--byte-budget".into(),
                budget.to_string(),
                "--response-format".into(),
                format,
            ];
            if let Some(glob) = opt_string(args, "path_glob", 256)? {
                argv.push("--path-glob".into());
                argv.push(glob);
            }
            if let Some(list) = args.get("libraries") {
                let items = list.as_array().ok_or_else(|| {
                    invalid(
                        "argument `libraries` must be an array of strings",
                        "pass `libraries` as an array of library ids and retry",
                        serde_json::json!({"argument": "libraries"}),
                    )
                })?;
                if items.len() > 16 {
                    return Err(invalid(
                        "argument `libraries` has too many entries",
                        "pass at most 16 library ids and retry",
                        serde_json::json!({"argument": "libraries"}),
                    ));
                }
                for item in items {
                    let id = item.as_str().ok_or_else(|| {
                        invalid(
                            "argument `libraries` must be an array of strings",
                            "pass `libraries` as an array of library ids and retry",
                            serde_json::json!({"argument": "libraries"}),
                        )
                    })?;
                    argv.push("--library".into());
                    argv.push(id.to_owned());
                }
            }
            if let Some(cursor) = opt_string(args, "cursor", 8192)? {
                argv.push("--cursor".into());
                argv.push(cursor);
            }
            Ok(argv)
        }
        "wefton_relations" => {
            let symbol = req_string(args, "symbol", 512)?;
            let kind = opt_enum(
                args,
                "kind",
                &["callers", "callees", "refs", "impact"],
                "callers",
            )?;
            let budget = opt_budget(args)?;
            let format = opt_enum(args, "response_format", &["concise", "detailed"], "concise")?;
            let depth = match args.get("depth") {
                None => 3u64,
                Some(v) => v.as_u64().filter(|n| (1..=6).contains(n)).ok_or_else(|| {
                    invalid(
                        "argument `depth` must be an integer between 1 and 6",
                        "use a depth between 1 and 6 and retry",
                        serde_json::json!({"argument": "depth"}),
                    )
                })?,
            };
            let mut argv = vec![
                "relations".to_owned(),
                symbol,
                "--kind".into(),
                kind,
                "--depth".into(),
                depth.to_string(),
                "--byte-budget".into(),
                budget.to_string(),
                "--response-format".into(),
                format,
            ];
            if let Some(path) = opt_string(args, "path", 1024)? {
                argv.push("--path".into());
                argv.push(path);
            }
            if args.contains_key("min_confidence") {
                let conf = opt_enum(args, "min_confidence", &["high", "medium", "lead"], "high")?;
                argv.push("--min-confidence".into());
                argv.push(conf);
            }
            if args
                .get("allow_ambiguous")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
            {
                argv.push("--allow-ambiguous".into());
            }
            if let Some(cursor) = opt_string(args, "cursor", 8192)? {
                argv.push("--cursor".into());
                argv.push(cursor);
            }
            Ok(argv)
        }
        "wefton_outline" => {
            let paths = args
                .get("paths")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| {
                    invalid(
                        "missing required argument `paths`",
                        "pass `paths` with 1 to 5 file paths and retry",
                        serde_json::json!({"argument": "paths"}),
                    )
                })?;
            if paths.is_empty() || paths.len() > 5 {
                return Err(invalid(
                    "argument `paths` must hold 1 to 5 file paths",
                    "pass 1 to 5 file paths and retry",
                    serde_json::json!({"argument": "paths"}),
                ));
            }
            let budget = opt_budget(args)?;
            let format = opt_enum(args, "response_format", &["concise", "detailed"], "concise")?;
            let mut argv = vec!["outline".to_owned()];
            for item in paths {
                let p = item
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 1024)
                    .ok_or_else(|| {
                        invalid(
                            "argument `paths` must hold non-empty path strings",
                            "pass 1 to 5 file paths and retry",
                            serde_json::json!({"argument": "paths"}),
                        )
                    })?;
                argv.push(p.to_owned());
            }
            argv.push("--byte-budget".into());
            argv.push(budget.to_string());
            argv.push("--response-format".into());
            argv.push(format);
            if let Some(kinds) = args.get("kinds") {
                let items = kinds.as_array().ok_or_else(|| {
                    invalid(
                        "argument `kinds` must be an array of strings",
                        "pass `kinds` as an array and retry",
                        serde_json::json!({"argument": "kinds"}),
                    )
                })?;
                for item in items {
                    let k = item.as_str().ok_or_else(|| {
                        invalid(
                            "argument `kinds` must be an array of strings",
                            "pass `kinds` as an array and retry",
                            serde_json::json!({"argument": "kinds"}),
                        )
                    })?;
                    argv.push("--kind".into());
                    argv.push(k.to_owned());
                }
            }
            Ok(argv)
        }
        "wefton_status" => {
            let mut argv = vec!["index-status".to_owned()];
            if let Some(repo) = opt_string(args, "repo", 256)? {
                argv.push("--repo".into());
                argv.push(repo);
            }
            Ok(argv)
        }
        _ => unreachable!(),
    }
}

/// The CLI verb a typed tool projects to.
pub fn verb_of(tool: &str) -> Option<&'static str> {
    match tool {
        "wefton_search" => Some("search"),
        "wefton_relations" => Some("relations"),
        "wefton_outline" => Some("outline"),
        "wefton_status" => Some("index-status"),
        _ => None,
    }
}

/// The typed tool a CLI verb projects from, if any.
pub fn tool_of_verb(verb: &str) -> Option<&'static str> {
    match verb {
        "search" => Some("wefton_search"),
        "relations" => Some("wefton_relations"),
        "outline" => Some("wefton_outline"),
        "index-status" => Some("wefton_status"),
        _ => None,
    }
}

/// Whether a CLI verb may run for `profile` at all. The fallback CLI
/// enforces the same filter as the channel; it is not a bypass.
pub fn cli_verb_allowed(profile: AgentProfile, verb: &str) -> bool {
    match tool_of_verb(verb) {
        Some(tool) => profile.allows_typed(tool),
        None => false,
    }
}

/// The typed input schema for one orchestration-group tool,
/// generated from the command catalog so it can never drift from the CLI:
/// `subcommand` picks the route (with each route's `about`), one property
/// per flag in `snake_case` (`boolean` for switches, `string` for valued
/// flags), and `args` carries positional words, in order. `None` when the
/// group is not in the catalog (the caller keeps the legacy `args`-only
/// schema then).
pub(crate) fn group_tool_input_schema(group: &str) -> Option<serde_json::Value> {
    use wefton_feature_ports::commands::catalog;
    let spec = catalog::group(group)?;
    let mut properties = serde_json::Map::new();
    properties.insert(
        "args".to_owned(),
        serde_json::json!({
            "type": "array",
            "items": {"type": "string"},
            "description": "Positional words, in order. / 位置參數，依序。",
        }),
    );
    let suffixes: Vec<(&str, Option<&str>)> = spec
        .routes
        .iter()
        .filter(|route| cfg!(windows) || !route.windows_only)
        .map(|route| (route_suffix(group, route.route), route.about))
        .collect();
    if suffixes.iter().any(|(suffix, _)| !suffix.is_empty()) {
        let one_of: Vec<serde_json::Value> = suffixes
            .iter()
            .filter(|(suffix, _)| !suffix.is_empty())
            .map(|(suffix, about)| {
                let mut entry = serde_json::Map::from_iter([(
                    "const".to_owned(),
                    serde_json::Value::String((*suffix).to_owned()),
                )]);
                if let Some(about) = about {
                    entry.insert(
                        "description".to_owned(),
                        serde_json::Value::String((*about).to_owned()),
                    );
                }
                serde_json::Value::Object(entry)
            })
            .collect();
        properties.insert(
            "subcommand".to_owned(),
            serde_json::json!({
                "type": "string",
                "description": "Route within the group. / 群組內的路線。",
                "oneOf": one_of,
            }),
        );
    }
    for (snake, kebab, kind) in group_flag_union(spec) {
        let schema_type: serde_json::Value = match kind {
            FlagKind::Switch => "boolean".into(),
            FlagKind::Valued => "string".into(),
            FlagKind::Mixed => serde_json::json!(["boolean", "string"]),
        };
        let mut property = serde_json::Map::from_iter([("type".to_owned(), schema_type)]);
        if let Some(blurb) = crate::help_detail::flag_blurb(&kebab) {
            property.insert(
                "description".to_owned(),
                serde_json::Value::String(blurb.to_owned()),
            );
        }
        properties.insert(snake, serde_json::Value::Object(property));
    }
    let mut required = Vec::new();
    if !spec.routes.is_empty() && suffixes.iter().all(|(suffix, _)| !suffix.is_empty()) {
        required.push(serde_json::Value::String("subcommand".to_owned()));
    }
    for (snake, kebab, _kind) in group_flag_union(spec) {
        let on_every_route = spec.routes.iter().all(|route| {
            route
                .flags
                .iter()
                .any(|flag| flag.name == kebab && flag.required)
        });
        if on_every_route {
            required.push(serde_json::Value::String(snake));
        }
    }
    let mut schema = serde_json::Map::from_iter([
        (
            "type".to_owned(),
            serde_json::Value::String("object".to_owned()),
        ),
        (
            "properties".to_owned(),
            serde_json::Value::Object(properties),
        ),
        (
            "additionalProperties".to_owned(),
            serde_json::Value::Bool(false),
        ),
    ]);
    if !required.is_empty() {
        schema.insert("required".to_owned(), serde_json::Value::Array(required));
    }
    Some(serde_json::Value::Object(schema))
}

/// The words after the group name in a catalog route (`""` for the bare
/// group route, `"ledger verify"` for `review ledger verify`).
fn route_suffix<'a>(group: &str, route: &'a str) -> &'a str {
    route
        .strip_prefix(group)
        .map(|rest| rest.strip_prefix(' ').unwrap_or(rest))
        .unwrap_or(route)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlagKind {
    Switch,
    Valued,
    Mixed,
}

/// One row per flag name of the group, in first-seen catalog order:
/// `(snake_case, kebab-case, kind)`.
fn group_flag_union(
    spec: &wefton_feature_ports::commands::catalog::GroupSpec,
) -> Vec<(String, String, FlagKind)> {
    let mut union: Vec<(String, String, FlagKind)> = Vec::new();
    for route in spec.routes {
        for flag in route.flags {
            let snake = flag.name.replace('-', "_");
            if let Some(row) = union.iter_mut().find(|row| row.0 == snake) {
                let kind = if flag.value.is_some() {
                    FlagKind::Valued
                } else {
                    FlagKind::Switch
                };
                if row.2 != kind {
                    row.2 = FlagKind::Mixed;
                }
            } else {
                union.push((
                    snake,
                    flag.name.to_owned(),
                    if flag.value.is_some() {
                        FlagKind::Valued
                    } else {
                        FlagKind::Switch
                    },
                ));
            }
        }
    }
    union
}

/// Translate structured group arguments (the shape
/// `group_tool_input_schema` advertises) back to CLI words:
/// `[group, ...subcommand, --flag value, ..., ...args]`. `None` on any
/// unknown key or mistyped value, so the call fails as invalid params
/// instead of running something the model did not mean.
pub(crate) fn structured_group_argv(
    group: &str,
    arguments: &serde_json::Map<String, serde_json::Value>,
) -> Option<Vec<String>> {
    use wefton_feature_ports::commands::catalog;
    let spec = catalog::group(group)?;
    let union = group_flag_union(spec);
    for key in arguments.keys() {
        if key != "subcommand" && key != "args" && !union.iter().any(|(snake, _, _)| snake == key) {
            return None;
        }
    }
    let mut argv = vec![group.to_owned()];
    match arguments.get("subcommand") {
        None => {
            if spec
                .routes
                .iter()
                .all(|route| !route_suffix(group, route.route).is_empty())
            {
                return None;
            }
        }
        Some(serde_json::Value::String(suffix)) => {
            if !spec.routes.iter().any(|route| {
                route_suffix(group, route.route) == suffix
                    || (suffix.is_empty() && route.route == group)
            }) {
                return None;
            }
            argv.extend(suffix.split_whitespace().map(str::to_owned));
        }
        Some(_) => return None,
    }
    for (snake, kebab, kind) in &union {
        let Some(value) = arguments.get(snake) else {
            continue;
        };
        let flag = format!("--{kebab}");
        match (kind, value) {
            (FlagKind::Switch, serde_json::Value::Bool(true))
            | (FlagKind::Mixed, serde_json::Value::Bool(true)) => argv.push(flag),
            (FlagKind::Switch, serde_json::Value::Bool(false))
            | (FlagKind::Mixed, serde_json::Value::Bool(false)) => {}
            (FlagKind::Valued, serde_json::Value::String(text))
            | (FlagKind::Mixed, serde_json::Value::String(text)) => {
                argv.push(flag);
                argv.push(text.clone());
            }
            _ => return None,
        }
    }
    if let Some(words) = arguments.get("args") {
        for word in words.as_array()? {
            argv.push(word.as_str()?.to_owned());
        }
    }
    Some(argv)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(s: &str) -> serde_json::Map<String, serde_json::Value> {
        serde_json::from_str::<serde_json::Value>(s)
            .unwrap()
            .as_object()
            .unwrap()
            .clone()
    }

    #[test]
    fn role_surfaces_match_the_design() {
        assert_eq!(AgentProfile::Worker.typed_tools().len(), 3);
        assert_eq!(AgentProfile::Researcher.typed_tools().len(), 4);
        assert!(AgentProfile::Dispatcher.typed_tools().is_empty());
        assert_eq!(AgentProfile::Leader.typed_tools().len(), 4);
        assert_eq!(AgentProfile::Leader.orchestration_groups().len(), 9);
    }

    #[test]
    fn filter_refuses_not_only_hides() {
        let err =
            typed_call_to_argv(AgentProfile::Worker, "wefton_status", &obj("{}")).unwrap_err();
        assert_eq!(err["reason"], "tool_not_allowed_for_role");
        assert_eq!(err["next_step"], "");
        let err = typed_call_to_argv(
            AgentProfile::Dispatcher,
            "wefton_search",
            &obj("{\"query\":\"x\"}"),
        )
        .unwrap_err();
        assert_eq!(err["code"], "Forbidden");
    }

    #[test]
    fn all_scope_is_refused_for_launched_agents() {
        // `scope` is not a typed-tool argument, so the refusal must fire
        // before the unknown-argument check.
        let err = typed_call_to_argv(
            AgentProfile::Worker,
            "wefton_search",
            &obj("{\"query\":\"x\",\"scope\":\"all\"}"),
        )
        .unwrap_err();
        assert_eq!(err["reason"], "library_scope_all_forbidden");
    }

    #[test]
    fn unknown_argument_names_valid_values_and_closest_match() {
        let err = typed_call_to_argv(
            AgentProfile::Worker,
            "wefton_search",
            &obj("{\"query\":\"x\",\"sourc\":\"code\"}"),
        )
        .unwrap_err();
        assert_eq!(err["code"], "InvalidArgument");
        assert_eq!(err["details"]["closest_match"], "source");
    }

    #[test]
    fn refusal_carries_a_reason_token_and_both_languages() {
        let err = forbidden_envelope(AgentProfile::Worker, "index-status");
        assert_eq!(err["reason"], "tool_not_allowed_for_role");
        let message = err["message"].as_str().unwrap();
        assert!(message.contains(" / "), "{message}");
        assert!(message.contains("index-status"), "{message}");
        assert!(message.contains("worker"), "{message}");
        assert_eq!(err["next_step"], "");
    }

    #[test]
    fn error_envelope_carries_chinese_on_its_own() {
        let bilingual = error_envelope(
            "Forbidden",
            "tool_not_allowed_for_role",
            false,
            "tool `t` is not available to role `worker` / 角色 `worker` 無法使用工具 `t`",
            "",
            serde_json::json!({}),
        );
        assert_eq!(bilingual["messageZh"], "角色 `worker` 無法使用工具 `t`");
        let english = error_envelope(
            "InvalidArgument",
            "invalid_argument",
            false,
            "unknown argument `x` for tool",
            "retry",
            serde_json::json!({}),
        );
        assert_eq!(
            english["messageZh"],
            "指令被拒絕（原因代碼：invalid_argument）；英文說明見 message"
        );
        let split = error_envelope(
            "Forbidden",
            "tool_not_allowed_for_role",
            false,
            "input / output / 輸入輸出",
            "",
            serde_json::json!({}),
        );
        assert_eq!(split["messageZh"], "輸入輸出");
    }

    #[test]
    fn search_translates_to_the_slim_cli_verb() {
        let argv = typed_call_to_argv(
            AgentProfile::Researcher,
            "wefton_search",
            &obj("{\"query\":\"retry\",\"source\":\"docs\"}"),
        )
        .unwrap();
        assert_eq!(argv[0], "search");
        assert_eq!(argv[1], "retry");
        assert!(argv.windows(2).any(|w| w == ["--source", "docs"]));
    }

    #[test]
    fn group_schema_names_routes_flags_and_positionals() {
        let schema = group_tool_input_schema("agent").expect("agent schema");
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], false);
        let properties = schema["properties"].as_object().unwrap();
        assert_eq!(properties["args"]["type"], "array");
        let subcommand = &properties["subcommand"];
        assert_eq!(subcommand["type"], "string");
        let consts: Vec<&str> = subcommand["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["const"].as_str().unwrap())
            .collect();
        assert!(consts.contains(&"ask"), "{consts:?}");
        assert!(consts.contains(&"spawn"), "{consts:?}");
        assert!(properties["task_text"]["type"] == "string");
        assert!(properties["task_title"]["type"] == "string");
        assert!(properties["seat"]["type"] == "boolean");
        assert!(properties["project"]["type"] == "string");
        let required = schema["required"].as_array().unwrap();
        assert!(required.contains(&serde_json::json!("subcommand")));
    }

    #[test]
    fn group_schema_omits_subcommand_for_bare_groups() {
        let schema = group_tool_input_schema("setup").expect("setup schema");
        assert!(schema["properties"].get("subcommand").is_none());
        assert!(schema.get("required").is_none());
        assert!(schema["properties"].get("args").is_some());
    }

    #[test]
    fn group_schema_is_none_off_catalog() {
        assert!(group_tool_input_schema("no-such-group").is_none());
    }

    #[test]
    fn login_schema_offers_revoke_only_where_it_runs() {
        let schema = group_tool_input_schema("login").expect("login schema");
        let consts: Vec<&str> = schema["properties"]["subcommand"]["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["const"].as_str().unwrap())
            .collect();
        if cfg!(windows) {
            assert!(consts.contains(&"revoke codex"), "{consts:?}");
        } else {
            assert!(!consts.contains(&"revoke codex"), "{consts:?}");
            assert!(consts.contains(&"status"), "{consts:?}");
        }
    }

    #[test]
    fn structured_arguments_translate_to_cli_words() {
        let argv = structured_group_argv(
            "task",
            &obj("{\"subcommand\":\"create\",\"brief_file\":\"brief.md\",\"project\":\"demo\"}"),
        )
        .unwrap();
        // Flag order follows the catalog union (first-seen route order);
        // CLI parsing does not depend on it.
        assert_eq!(
            argv,
            vec![
                "task",
                "create",
                "--project",
                "demo",
                "--brief-file",
                "brief.md"
            ]
        );
        let argv = structured_group_argv(
            "agent",
            &obj("{\"subcommand\":\"spawn\",\"seat\":true,\"name\":\"w\",\"task_title\":\"t\"}"),
        )
        .unwrap();
        assert!(argv.starts_with(&["agent".to_owned(), "spawn".to_owned()]));
        assert!(argv.contains(&"--seat".to_owned()));
        assert!(!argv.iter().any(|word| word == "false"));
        let argv = structured_group_argv(
            "message",
            &obj("{\"subcommand\":\"send\",\"args\":[\"w\",\"hi there\"],\"project\":\"demo\"}"),
        )
        .unwrap();
        assert_eq!(
            argv,
            vec!["message", "send", "--project", "demo", "w", "hi there"]
        );
    }

    #[test]
    fn structured_arguments_refuse_unknown_or_mistyped() {
        assert!(structured_group_argv("task", &obj("{\"subcommand\":\"frobnicate\"}")).is_none());
        assert!(structured_group_argv("task", &obj("{\"subcommand\":7}")).is_none());
        assert!(structured_group_argv("task", &obj("{\"nope\":1}")).is_none());
        assert!(structured_group_argv("agent", &obj("{\"seat\":\"yes\"}")).is_none());
        assert!(structured_group_argv("task", &obj("{\"project\":7}")).is_none());
        assert!(structured_group_argv("task", &obj("{\"args\":[7]}")).is_none());
        assert!(structured_group_argv("task", &obj("{\"args\":\"x\"}")).is_none());
        // Every task route has a suffix, so the subcommand is required.
        assert!(structured_group_argv("task", &obj("{\"project\":\"demo\"}")).is_none());
        // Bare groups run without one.
        assert_eq!(
            structured_group_argv("setup", &obj("{\"defaults\":true}")).unwrap(),
            vec!["setup", "--defaults"]
        );
        assert!(structured_group_argv("no-such-group", &obj("{}")).is_none());
    }

    #[test]
    fn no_group_mixes_a_flag_kind_or_a_reserved_key() {
        use wefton_feature_ports::commands::catalog;
        for spec in catalog::GROUPS {
            for (snake, kebab, kind) in group_flag_union(spec) {
                assert!(
                    kind != FlagKind::Mixed,
                    "{}: --{kebab} is a switch on one route and valued on another",
                    spec.group
                );
                assert!(
                    snake != "subcommand" && snake != "args",
                    "{}: --{kebab} collides with a reserved schema key",
                    spec.group
                );
            }
            let mut spellings = std::collections::BTreeMap::new();
            for route in spec.routes {
                for flag in route.flags {
                    let key = flag.name.replace('-', "_");
                    match spellings.get(&key) {
                        None => {
                            spellings.insert(key, flag.name);
                        }
                        Some(prev) => assert!(
                            *prev == flag.name,
                            "{}: --{prev} and --{} map to one schema key",
                            spec.group,
                            flag.name
                        ),
                    }
                }
            }
        }
    }
}
