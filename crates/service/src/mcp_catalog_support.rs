pub(crate) fn mcp_max_bytes() -> usize {
    1_048_576
}

pub(crate) fn mcp_max_servers() -> usize {
    64
}

pub(crate) fn mcp_max_args() -> usize {
    64
}

pub(crate) fn mcp_max_arg_bytes() -> usize {
    4096
}

pub(crate) fn mcp_max_tools() -> usize {
    50
}

pub(crate) fn mcp_max_env_names() -> usize {
    20
}

pub(crate) fn mcp_invalid(
    reason: &str,
    en: &str,
    zh: &str,
    extra: &[(&str, wefton_foundation::core_error::JsonValue)],
) -> wefton_foundation::core_error::WeftonError {
    mcp_error(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        reason,
        en,
        zh,
        extra,
    )
}

pub(crate) fn mcp_limited(
    reason: &str,
    en: &str,
    zh: &str,
    extra: &[(&str, wefton_foundation::core_error::JsonValue)],
) -> wefton_foundation::core_error::WeftonError {
    mcp_error(
        wefton_foundation::core_error::ErrorCode::LimitExceeded,
        reason,
        en,
        zh,
        extra,
    )
}

pub(crate) fn mcp_forbidden(
    reason: &str,
    message: &str,
    extra: &[(&str, wefton_foundation::core_error::JsonValue)],
) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{JsonValue as J, wefton_error};
    let mut details = std::collections::BTreeMap::new();
    details.insert("reason".to_string(), J::String(reason.to_string()));
    for (key, value) in extra {
        details.insert((*key).to_string(), value.clone());
    }
    wefton_error(
        wefton_foundation::core_error::ErrorCode::Forbidden,
        message,
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

pub(crate) fn mcp_error(
    code: wefton_foundation::core_error::ErrorCode,
    reason: &str,
    en: &str,
    zh: &str,
    extra: &[(&str, wefton_foundation::core_error::JsonValue)],
) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{JsonValue as J, wefton_error};
    let mut details = std::collections::BTreeMap::new();
    details.insert("reason".to_string(), J::String(reason.to_string()));
    for (key, value) in extra {
        details.insert((*key).to_string(), value.clone());
    }
    wefton_error(
        code,
        &format!("{en} / {zh}"),
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

pub(crate) fn scrubbed_name(name: &str) -> String {
    wefton_foundation::redact::scrub_secrets(
        name,
        &wefton_foundation::redact::held_value_registry(),
    )
}

pub(crate) fn scrubbed_path(path: &std::path::Path) -> String {
    scrubbed_name(&path.to_string_lossy())
}

pub(crate) fn mcp_config_file(path: &std::path::Path) -> std::path::PathBuf {
    if path.is_dir() {
        path.join("project-mcp-runtimes.json")
    } else {
        path.to_path_buf()
    }
}

pub(crate) fn support_kind(kind: &str) -> Option<crate::mcp_catalog::ProjectMcpSupport> {
    match kind {
        "session-file" => Some(crate::mcp_catalog::ProjectMcpSupport::SessionFile),
        "global-json" => Some(crate::mcp_catalog::ProjectMcpSupport::GlobalJson),
        "global-toml" => Some(crate::mcp_catalog::ProjectMcpSupport::GlobalToml),
        "extension" => Some(crate::mcp_catalog::ProjectMcpSupport::Extension),
        "acp" => Some(crate::mcp_catalog::ProjectMcpSupport::Acp),
        "env-map" => Some(crate::mcp_catalog::ProjectMcpSupport::EnvMap),
        _ => None,
    }
}

pub(crate) fn project_mcp_runtimes_table()
-> std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue> {
    use wefton_foundation::core_error::JsonValue as J;
    let mut table = std::collections::BTreeMap::new();
    for (id, kind, env, target) in [
        ("github.copilot", "session-file", None, None),
        (
            "subscription.mistral-vibe",
            "global-toml",
            None,
            Some("/home/agent/.vibe/config.toml"),
        ),
        (
            "openai.codex",
            "global-toml",
            None,
            Some("/var/lib/wefton-state/config.toml"),
        ),
        ("kilo.kilo", "env-map", Some("KILO_CONFIG_CONTENT"), None),
        ("api.kilo", "env-map", Some("KILO_CONFIG_CONTENT"), None),
        (
            "api.kilo-slim",
            "env-map",
            Some("KILO_CONFIG_CONTENT"),
            None,
        ),
        ("pi.pi", "extension", None, None),
        ("subscription.opencode-go", "extension", None, None),
        ("api.pi", "extension", None, None),
    ] {
        if kind == "session-file" || kind == "extension" {
            table.insert(id.to_string(), J::String(kind.to_string()));
        } else {
            let mut fields = std::collections::BTreeMap::new();
            fields.insert("type".to_string(), J::String(kind.to_string()));
            if let Some(env) = env {
                fields.insert("env".to_string(), J::String(env.to_string()));
            }
            if let Some(target) = target {
                fields.insert("target".to_string(), J::String(target.to_string()));
            }
            table.insert(id.to_string(), J::Object(fields));
        }
    }
    table
}

pub(crate) fn mcp_server_name(server: &crate::mcp_catalog::ProjectMcpServer) -> &str {
    match server {
        crate::mcp_catalog::ProjectMcpServer::Local { name, .. } => name,
        crate::mcp_catalog::ProjectMcpServer::Http { name, .. } => name,
    }
}

pub(crate) fn mcp_server_tools(server: &crate::mcp_catalog::ProjectMcpServer) -> Vec<String> {
    match server {
        crate::mcp_catalog::ProjectMcpServer::Local { tools, .. } => tools.clone(),
        crate::mcp_catalog::ProjectMcpServer::Http { tools, .. } => tools.clone(),
    }
}

pub(crate) fn mcp_sorted(
    servers: &[crate::mcp_catalog::ProjectMcpServer],
) -> Vec<&crate::mcp_catalog::ProjectMcpServer> {
    let mut ordered: Vec<&crate::mcp_catalog::ProjectMcpServer> = servers.iter().collect();
    ordered.sort_by(|a, b| mcp_server_name(a).cmp(mcp_server_name(b)));
    ordered
}

pub(crate) fn mcp_prefixed_tools(server: &str, tools: &[String]) -> Vec<String> {
    if tools == ["*"] {
        return vec!["*".to_string()];
    }
    tools
        .iter()
        .map(|tool| format!("{server}__{tool}"))
        .collect()
}

pub(crate) fn mcp_bound_projection(
    value: &wefton_foundation::core_error::JsonValue,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if mcp_json_bytes(value) > mcp_max_bytes() {
        return Err(mcp_limited(
            "server_mcp_projection_too_large",
            "project MCP projection is too large",
            "專案 MCP 投影過大",
            &[],
        ));
    }
    Ok(())
}

/// Refuse every configured tool that the role allowlist does not name exactly
/// (`<server>__<tool>`; a wildcard server needs `<server>__*`). Every
/// tool-bearing projection calls this before rendering so a tool outside the
/// allowlist is never emitted.
pub(crate) fn enforce_role_allowlist(
    servers: &[crate::mcp_catalog::ProjectMcpServer],
    allowed: &[String],
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    for server in crate::mcp_catalog_support::mcp_sorted(servers) {
        let name = crate::mcp_catalog_support::mcp_server_name(server);
        for tool in crate::mcp_catalog_support::mcp_server_tools(server) {
            let prefixed = format!("{name}__{tool}");
            if !allowed.iter().any(|entry| entry == &prefixed) {
                return Err(mcp_forbidden(
                    "server_mcp_not_allowed",
                    &format!(
                        "project MCP tool {prefixed} is not in the role allowlist / 專案 MCP 工具 {prefixed} 不在角色允許清單中"
                    ),
                    &[
                        ("server", J::String(name.to_string())),
                        ("tool", J::String(tool.clone())),
                    ],
                ));
            }
        }
    }
    Ok(())
}

/// Read a project MCP config file with the byte cap enforced before and
/// during the read. The raw read lives in the foundation layer
/// (`wefton_foundation::fs_probe::read_regular_file_bounded`) because this
/// orchestration crate may not name `std::fs` directly (check-src S2); this
/// wrapper only maps the outcome to the stable MCP reason codes.
pub(crate) fn read_mcp_config_text(
    file: &std::path::Path,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    let bytes = match wefton_foundation::fs_probe::read_regular_file_bounded(
        file,
        mcp_max_bytes() as u64,
    ) {
        Ok(bytes) => bytes,
        Err(wefton_foundation::fs_probe::RegularFileReadError::Unreadable) => {
            return Err(mcp_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                "server_mcp_config_unreadable",
                "project MCP configuration could not be read",
                "無法讀取專案 MCP 設定",
                &[("path", J::String(scrubbed_path(file)))],
            ));
        }
        Err(wefton_foundation::fs_probe::RegularFileReadError::NotRegularFile) => {
            return Err(mcp_invalid(
                "server_mcp_config_invalid",
                "project MCP configuration is not a regular file",
                "專案 MCP 設定不是常規檔案",
                &[("path", J::String(scrubbed_path(file)))],
            ));
        }
        Err(wefton_foundation::fs_probe::RegularFileReadError::TooLarge) => {
            return Err(mcp_limited(
                "server_mcp_file_too_large",
                "project MCP configuration is too large",
                "專案 MCP 設定過大",
                &[("path", J::String(scrubbed_path(file)))],
            ));
        }
    };
    String::from_utf8(bytes).map_err(|_| {
        mcp_invalid(
            "server_mcp_config_invalid",
            "project MCP configuration is invalid",
            "專案 MCP 設定無效",
            &[("path", J::String(scrubbed_path(file)))],
        )
    })
}

pub(crate) fn mcp_json_bytes(value: &wefton_foundation::core_error::JsonValue) -> usize {
    use wefton_foundation::core_error::{JsonNumber, JsonValue as J};
    match value {
        J::Null => 4,
        J::Bool(true) => 4,
        J::Bool(false) => 5,
        J::Number(JsonNumber::Signed(n)) => n.to_string().len(),
        J::Number(JsonNumber::Unsigned(n)) => n.to_string().len(),
        J::Number(JsonNumber::Float(n)) => n.to_string().len(),
        J::String(text) => text.len() + 2,
        J::Array(items) => items.iter().map(mcp_json_bytes).sum::<usize>() + items.len() + 2,
        J::Object(fields) => {
            fields
                .iter()
                .map(|(k, v)| k.len() + 2 + mcp_json_bytes(v))
                .sum::<usize>()
                + 2 * fields.len()
                + 2
        }
    }
}

pub(crate) fn mcp_toml_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04X}", ch as u32));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

pub(crate) fn mcp_toml_string_array(items: &[String]) -> String {
    let rendered: Vec<String> = items.iter().map(|item| mcp_toml_string(item)).collect();
    format!("[{}]", rendered.join(", "))
}

pub(crate) fn mcp_toml_key(name: &str) -> String {
    mcp_toml_string(name)
}

pub(crate) fn mcp_synthetic_env(server: &str, key: &str) -> String {
    let digest = wefton_foundation::sha256_hex(format!("{server}\0{key}").as_bytes());
    format!("PROJECT_MCP_{}", digest[..20].to_ascii_uppercase())
}

pub(crate) struct McpManagedSection {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

pub(crate) fn mcp_section_lead(previous: &str, line_start: usize) -> usize {
    if line_start > 0 && previous.as_bytes()[line_start - 1] == b'\n' {
        line_start - 1
    } else {
        line_start
    }
}

pub(crate) fn mcp_section_hash(line: &str) -> Option<String> {
    let rest = line.strip_prefix("# wefton-project-mcp begin ")?;
    if rest.len() == 64
        && rest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    {
        Some(rest.to_string())
    } else {
        None
    }
}

pub(crate) fn mcp_find_managed_sections(
    previous: &str,
) -> Result<Vec<McpManagedSection>, wefton_foundation::core_error::WeftonError> {
    let bytes = previous.as_bytes();
    let mut sections = Vec::new();
    let mut cursor = 0;
    while cursor <= bytes.len() {
        let line_start = cursor;
        let line_end = previous[cursor..]
            .find('\n')
            .map(|offset| cursor + offset + 1)
            .unwrap_or(bytes.len());
        let line = previous[line_start..line_end].trim_end_matches(['\r', '\n']);
        if let Some(expected) = mcp_section_hash(line) {
            let content_start = line_end;
            let mut close: Option<(usize, usize)> = None;
            let mut scan = content_start;
            while scan <= bytes.len() {
                let inner_end = previous[scan..]
                    .find('\n')
                    .map(|offset| scan + offset + 1)
                    .unwrap_or(bytes.len());
                let inner = previous[scan..inner_end].trim_end_matches(['\r', '\n']);
                if inner == "# wefton-project-mcp end" {
                    close = Some((scan, inner_end));
                    break;
                }
                if scan == bytes.len() {
                    break;
                }
                scan = inner_end;
            }
            let Some((close_start, close_end)) = close else {
                return Err(mcp_invalid(
                    "server_mcp_managed_invalid",
                    "invalid project MCP managed config",
                    "專案 MCP 受管設定無效",
                    &[],
                ));
            };
            let content = &previous[content_start..close_start];
            if wefton_foundation::sha256_hex(content.as_bytes()) != expected {
                return Err(wefton_foundation::core_error::wefton_error(
                    wefton_foundation::core_error::ErrorCode::IntegrityFailure,
                    "project MCP managed config was modified / 專案 MCP 受管設定已被修改",
                    &std::collections::BTreeMap::from([(
                        "reason".to_string(),
                        wefton_foundation::core_error::JsonValue::String(
                            "server_mcp_managed_modified".to_string(),
                        ),
                    )]),
                    &wefton_foundation::redact::held_value_registry(),
                ));
            }
            sections.push(McpManagedSection {
                start: mcp_section_lead(previous, line_start),
                end: close_end,
            });
            cursor = close_end;
            continue;
        }
        if cursor == bytes.len() {
            break;
        }
        cursor = line_end;
    }
    if sections.len() > 1 {
        return Err(mcp_invalid(
            "server_mcp_managed_invalid",
            "invalid project MCP managed config",
            "專案 MCP 受管設定無效",
            &[],
        ));
    }
    Ok(sections)
}

pub(crate) fn mcp_server_record(
    name: &str,
    record: &wefton_foundation::core_error::JsonValue,
    env_names: &[String],
    env: &wefton_contracts::child_env::ChildEnvironment,
) -> Result<crate::mcp_catalog::ProjectMcpServer, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    check_mcp_server_name(name)?;
    let fields = match record {
        J::Object(fields) => fields,
        _ => {
            return Err(mcp_invalid(
                "server_mcp_config_invalid",
                "project MCP server entry is invalid",
                "專案 MCP 伺服器項目無效",
                &[("server", J::String(scrubbed_name(name)))],
            ));
        }
    };
    let command = match fields.get("command") {
        Some(J::String(command)) => Some(command.clone()),
        Some(_) | None => None,
    };
    if fields.contains_key("command") && command.is_none() {
        return Err(mcp_invalid(
            "server_mcp_config_invalid",
            "project MCP server entry is invalid",
            "專案 MCP 伺服器項目無效",
            &[("server", J::String(scrubbed_name(name)))],
        ));
    }
    let url = match fields.get("url") {
        Some(J::String(url)) => Some(url.clone()),
        Some(_) | None => None,
    };
    if fields.contains_key("url") && url.is_none() {
        return Err(mcp_invalid(
            "server_mcp_config_invalid",
            "project MCP server entry is invalid",
            "專案 MCP 伺服器項目無效",
            &[("server", J::String(scrubbed_name(name)))],
        ));
    }
    let tools = mcp_record_tools(name, fields)?;
    match (command, url) {
        (Some(command), None) => {
            check_mcp_command(name, &command)?;
            let args = mcp_record_args(name, fields)?;
            let env_pairs = mcp_record_pairs(name, fields, "env", env_names, env, true)?;
            Ok(crate::mcp_catalog::ProjectMcpServer::Local {
                name: name.to_string(),
                command,
                args,
                env: env_pairs,
                tools,
            })
        }
        (None, Some(url)) => {
            check_mcp_url(name, &url)?;
            if fields.contains_key("command") || fields.contains_key("args") {
                return Err(mcp_invalid(
                    "server_mcp_config_invalid",
                    "project MCP server entry is invalid",
                    "專案 MCP 伺服器項目無效",
                    &[("server", J::String(scrubbed_name(name)))],
                ));
            }
            let headers = mcp_record_pairs(name, fields, "headers", env_names, env, false)?;
            Ok(crate::mcp_catalog::ProjectMcpServer::Http {
                name: name.to_string(),
                url,
                headers,
                tools,
            })
        }
        _ => Err(mcp_invalid(
            "server_mcp_config_invalid",
            "project MCP server entry is invalid",
            "專案 MCP 伺服器項目無效",
            &[("server", J::String(scrubbed_name(name)))],
        )),
    }
}

/// Build server records from an already-parsed config value. The caller reads
/// the file with `read_mcp_config_text` and parses it with `parse_mcp_json`.
pub(crate) fn mcp_servers_from_parsed(
    parsed: &wefton_foundation::core_error::JsonValue,
    file: &std::path::Path,
    env_names: &[String],
    env: &wefton_contracts::child_env::ChildEnvironment,
) -> Result<Vec<crate::mcp_catalog::ProjectMcpServer>, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    let entries = match parsed {
        J::Object(root) => match root.get("mcpServers") {
            Some(J::Object(entries)) => entries.clone(),
            _ => {
                return Err(mcp_invalid(
                    "server_mcp_config_invalid",
                    "project MCP configuration needs mcpServers",
                    "專案 MCP 設定需要 mcpServers",
                    &[("path", J::String(scrubbed_path(file)))],
                ));
            }
        },
        _ => {
            return Err(mcp_invalid(
                "server_mcp_config_invalid",
                "project MCP configuration is invalid",
                "專案 MCP 設定無效",
                &[("path", J::String(scrubbed_path(file)))],
            ));
        }
    };
    let mut servers = Vec::new();
    for (name, record) in &entries {
        if let J::Object(fields) = record
            && fields.get("enabled") == Some(&J::Bool(false))
        {
            continue;
        }
        servers.push(mcp_server_record(name, record, env_names, env)?);
    }
    if servers.len() > mcp_max_servers() {
        return Err(mcp_limited(
            "server_mcp_too_many",
            "too many project MCP servers",
            "專案 MCP 伺服器過多",
            &[(
                "count",
                J::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    servers.len() as u64,
                )),
            )],
        ));
    }
    servers.sort_by(|a, b| mcp_server_name(a).cmp(mcp_server_name(b)));
    Ok(servers)
}

/// A role's MCP config: the tool allowlist and the env allowlist.
pub(crate) type RoleMcpConfig = (Vec<String>, Vec<String>);

/// Read the optional per-role section of a parsed config:
/// `{"roles": {"<role>": {"allow": [...], "env": [...]}}}`. Returns `None`
/// when the file carries no section for the role (the role simply has no MCP
/// configured); role names match case-insensitively. Unknown keys inside a
/// role entry are refused so a typo cannot silently empty the allowlist; list
/// entries only need their JSON shape because inert entries fail closed at
/// load time (an unusable env name surfaces as `server_mcp_env_missing`, an
/// unmatchable tool never renders).
pub(crate) fn mcp_role_config(
    parsed: &wefton_foundation::core_error::JsonValue,
    role: &str,
) -> Result<Option<RoleMcpConfig>, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    let J::Object(root) = parsed else {
        return Err(mcp_invalid(
            "server_mcp_config_invalid",
            "project MCP configuration is invalid",
            "專案 MCP 設定無效",
            &[],
        ));
    };
    let Some(roles) = root.get("roles") else {
        return Ok(None);
    };
    let J::Object(roles) = roles else {
        return Err(mcp_invalid(
            "server_mcp_config_invalid",
            "project MCP roles section is invalid",
            "專案 MCP 角色區段無效",
            &[],
        ));
    };
    let Some((_, entry)) = roles
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(role))
    else {
        return Ok(None);
    };
    let J::Object(cfg) = entry else {
        return Err(mcp_invalid(
            "server_mcp_config_invalid",
            "project MCP role entry is invalid",
            "專案 MCP 角色項目無效",
            &[("role", J::String(scrubbed_name(role)))],
        ));
    };
    for key in cfg.keys() {
        if key != "allow" && key != "env" {
            return Err(mcp_invalid(
                "server_mcp_config_invalid",
                "project MCP role entry is invalid",
                "專案 MCP 角色項目無效",
                &[("role", J::String(scrubbed_name(role)))],
            ));
        }
    }
    let mut lists = Vec::with_capacity(2);
    for key in ["allow", "env"] {
        match cfg.get(key) {
            None => lists.push(Vec::new()),
            Some(J::Array(items)) => {
                let mut values = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        J::String(text) => values.push(text.clone()),
                        _ => {
                            return Err(mcp_invalid(
                                "server_mcp_config_invalid",
                                "project MCP role entry is invalid",
                                "專案 MCP 角色項目無效",
                                &[("role", J::String(scrubbed_name(role)))],
                            ));
                        }
                    }
                }
                lists.push(values);
            }
            Some(_) => {
                return Err(mcp_invalid(
                    "server_mcp_config_invalid",
                    "project MCP role entry is invalid",
                    "專案 MCP 角色項目無效",
                    &[("role", J::String(scrubbed_name(role)))],
                ));
            }
        }
    }
    let mut allowed = lists.remove(0);
    let env_names = lists.remove(0);
    allowed.sort();
    allowed.dedup();
    Ok(Some((allowed, env_names)))
}

pub(crate) fn check_mcp_server_name(
    name: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    let ok = (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    if !ok {
        return Err(mcp_invalid(
            "server_mcp_name_invalid",
            "project MCP server name is invalid",
            "專案 MCP 伺服器名稱無效",
            &[("server", J::String(scrubbed_name(name)))],
        ));
    }
    Ok(())
}

pub(crate) fn check_mcp_command(
    server: &str,
    command: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    if command.is_empty()
        || command.len() > 256
        || command.chars().any(|ch| ch.is_control())
        || command.contains([';', '&', '|', '`', '$'])
    {
        return Err(mcp_invalid(
            "server_mcp_config_invalid",
            "project MCP server command is invalid",
            "專案 MCP 伺服器命令無效",
            &[("server", J::String(scrubbed_name(server)))],
        ));
    }
    Ok(())
}

pub(crate) fn check_mcp_url(
    server: &str,
    url: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    if url.is_empty() || url.len() > 1024 || url.chars().any(|ch| ch.is_control()) {
        return Err(mcp_invalid(
            "server_mcp_config_invalid",
            "project MCP server url is invalid",
            "專案 MCP 伺服器網址無效",
            &[("server", J::String(scrubbed_name(server)))],
        ));
    }
    if mcp_url_has_userinfo(url) || mcp_url_has_credential_param(url) || scrubbed_name(url) != url {
        return Err(mcp_invalid(
            "server_mcp_url_secret_refused",
            "project MCP server url must not contain credentials",
            "專案 MCP 伺服器網址不得包含憑證",
            &[("server", J::String(scrubbed_name(server)))],
        ));
    }
    Ok(())
}

/// Whether `url` carries userinfo (`scheme://user@...` or
/// `scheme://user:pass@...`): an `@` in the authority section. The scrubber
/// only masks the `user:pass@` form, so the bare `user@` form needs this
/// explicit check.
pub(crate) fn mcp_url_has_userinfo(url: &str) -> bool {
    let Some((_, after_scheme)) = url.split_once("://") else {
        return false;
    };
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    authority.contains('@')
}

/// The query and fragment parts of `url`, without decoding.
fn mcp_url_query_fragment(url: &str) -> (&str, &str) {
    let (head, fragment) = match url.split_once('#') {
        Some((head, fragment)) => (head, fragment),
        None => (url, ""),
    };
    let query = match head.split_once('?') {
        Some((_, query)) => query,
        None => "",
    };
    (query, fragment)
}

/// Whether any query or fragment parameter is credential-bearing: a
/// credential-shaped name (`token`, `auth`, `api_key`, ...) or a
/// secret-shaped value the name check would miss.
pub(crate) fn mcp_url_has_credential_param(url: &str) -> bool {
    let (query, fragment) = mcp_url_query_fragment(url);
    [query, fragment].iter().any(|part| {
        part.split('&').any(|param| {
            let Some((name, value)) = param.split_once('=') else {
                return false;
            };
            mcp_url_param_is_credential(name, value)
        })
    })
}

pub(crate) fn mcp_url_param_is_credential(name: &str, value: &str) -> bool {
    // Classify the percent-decoded name: `%74oken` is `token` on the wire.
    // A name that does not decode cleanly is credential-bearing (fail
    // closed). This one check serves load refusal and every projection.
    let Some(decoded) = mcp_percent_decode_name(name) else {
        return true;
    };
    wefton_foundation::redact::is_credential_key(&decoded)
        || crate::intake_mcp::secret_shaped(value)
        || scrubbed_name(value) != value
}

/// Decode `%XX` octets in one URL parameter name. `None` on a dangling
/// `%`, non-hex digits, or bytes that are not valid UTF-8.
fn mcp_percent_decode_name(name: &str) -> Option<String> {
    if !name.contains('%') {
        return Some(name.to_string());
    }
    let bytes = name.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'%' {
            out.push(bytes[index]);
            index += 1;
            continue;
        }
        if index + 2 >= bytes.len() {
            return None;
        }
        let hex = |digit: u8| (digit as char).to_digit(16);
        let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2])) else {
            return None;
        };
        out.push((high * 16 + low) as u8);
        index += 3;
    }
    String::from_utf8(out).ok()
}

/// Redact a configured URL before it reaches any projection: strip userinfo,
/// mask credential-bearing query/fragment parameters, then scrub any
/// remaining secret pattern (token shapes, keyed assignments). Innocent
/// parameters pass through untouched.
pub(crate) fn redacted_mcp_url(url: &str) -> String {
    scrubbed_name(&mask_mcp_url_params(&strip_mcp_url_userinfo(url)))
}

pub(crate) fn strip_mcp_url_userinfo(url: &str) -> String {
    let Some((scheme, after_scheme)) = url.split_once("://") else {
        return url.to_string();
    };
    let authority_len = after_scheme
        .split(['/', '?', '#'])
        .next()
        .map(str::len)
        .unwrap_or(0);
    let authority = &after_scheme[..authority_len];
    let Some(at) = authority.rfind('@') else {
        return url.to_string();
    };
    format!("{scheme}://***@{}", &after_scheme[at + 1..])
}

fn mask_mcp_url_params(url: &str) -> String {
    let (head, fragment) = match url.split_once('#') {
        Some((head, fragment)) => (head, Some(fragment)),
        None => (url, None),
    };
    let (base, query) = match head.split_once('?') {
        Some((base, query)) => (base, Some(query)),
        None => (head, None),
    };
    let mut out = base.to_string();
    if let Some(query) = query {
        out.push('?');
        out.push_str(&mask_mcp_url_param_list(query));
    }
    if let Some(fragment) = fragment {
        out.push('#');
        out.push_str(&mask_mcp_url_param_list(fragment));
    }
    out
}

fn mask_mcp_url_param_list(part: &str) -> String {
    part.split('&')
        .map(|param| match param.split_once('=') {
            Some((name, value)) if mcp_url_param_is_credential(name, value) => {
                format!("{name}=***")
            }
            _ => param.to_string(),
        })
        .collect::<Vec<_>>()
        .join("&")
}

pub(crate) fn mcp_record_args(
    server: &str,
    fields: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{JsonNumber, JsonValue as J};
    let raw = match fields.get("args") {
        None => return Ok(Vec::new()),
        Some(J::Array(items)) => items,
        _ => {
            return Err(mcp_invalid(
                "server_mcp_config_invalid",
                "project MCP server args are invalid",
                "專案 MCP 伺服器參數無效",
                &[("server", J::String(scrubbed_name(server)))],
            ));
        }
    };
    if raw.len() > mcp_max_args() {
        return Err(mcp_limited(
            "server_mcp_too_many",
            "too many project MCP server args",
            "專案 MCP 伺服器參數過多",
            &[
                ("server", J::String(scrubbed_name(server))),
                ("count", J::Number(JsonNumber::Unsigned(raw.len() as u64))),
            ],
        ));
    }
    let mut args = Vec::with_capacity(raw.len());
    for item in raw {
        let text = match item {
            J::String(text) => text.clone(),
            _ => {
                return Err(mcp_invalid(
                    "server_mcp_config_invalid",
                    "project MCP server args are invalid",
                    "專案 MCP 伺服器參數無效",
                    &[("server", J::String(scrubbed_name(server)))],
                ));
            }
        };
        if text.len() > mcp_max_arg_bytes() {
            return Err(mcp_invalid(
                "server_mcp_arg_too_large",
                "project MCP server argument is too large",
                "專案 MCP 伺服器參數過大",
                &[("server", J::String(scrubbed_name(server)))],
            ));
        }
        if text.chars().any(|ch| ch.is_control()) {
            return Err(mcp_invalid(
                "server_mcp_config_invalid",
                "project MCP server args are invalid",
                "專案 MCP 伺服器參數無效",
                &[("server", J::String(scrubbed_name(server)))],
            ));
        }
        if mcp_arg_leaves_project(&text) {
            return Err(mcp_forbidden(
                "server_mcp_dir_not_allowed",
                "project MCP server argument must stay inside the project directory / 專案 MCP 伺服器參數必須位於專案目錄內",
                &[("server", J::String(scrubbed_name(server)))],
            ));
        }
        args.push(text);
    }
    Ok(args)
}

pub(crate) fn mcp_arg_leaves_project(arg: &str) -> bool {
    let lower = arg.to_ascii_lowercase();
    let absolute = arg.starts_with('/')
        || arg.starts_with('\\')
        || (arg.len() >= 3
            && arg.as_bytes()[1] == b':'
            && (arg.as_bytes()[2] == b'/' || arg.as_bytes()[2] == b'\\')
            && arg.as_bytes()[0].is_ascii_alphabetic())
        || lower.starts_with("\\\\")
        || lower.starts_with("\\\\?\\");
    if absolute {
        return true;
    }
    arg.split(['/', '\\']).any(|segment| segment == "..")
}

pub(crate) fn mcp_record_tools(
    server: &str,
    fields: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    let raw = match fields.get("tools") {
        None => return Ok(vec!["*".to_string()]),
        Some(J::Array(items)) => items,
        _ => {
            return Err(mcp_invalid(
                "server_mcp_config_invalid",
                "project MCP server tools are invalid",
                "專案 MCP 伺服器工具無效",
                &[("server", J::String(scrubbed_name(server)))],
            ));
        }
    };
    if raw.len() > mcp_max_tools() {
        return Err(mcp_limited(
            "server_mcp_too_many",
            "too many project MCP server tools",
            "專案 MCP 伺服器工具過多",
            &[("server", J::String(scrubbed_name(server)))],
        ));
    }
    let mut tools = Vec::with_capacity(raw.len());
    for item in raw {
        match item {
            J::String(tool)
                if !tool.is_empty()
                    && tool.len() <= 128
                    && !tool.chars().any(|ch| ch.is_control()) =>
            {
                if tool == "*" && raw.len() > 1 {
                    return Err(mcp_invalid(
                        "server_mcp_config_invalid",
                        "project MCP server tools are invalid",
                        "專案 MCP 伺服器工具無效",
                        &[("server", J::String(scrubbed_name(server)))],
                    ));
                }
                tools.push(tool.clone());
            }
            _ => {
                return Err(mcp_invalid(
                    "server_mcp_config_invalid",
                    "project MCP server tools are invalid",
                    "專案 MCP 伺服器工具無效",
                    &[("server", J::String(scrubbed_name(server)))],
                ));
            }
        }
    }
    tools.sort();
    tools.dedup();
    Ok(tools)
}

pub(crate) fn mcp_record_pairs(
    server: &str,
    fields: &std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    key: &str,
    env_names: &[String],
    env: &wefton_contracts::child_env::ChildEnvironment,
    is_env: bool,
) -> Result<Vec<crate::mcp_catalog::McpPair>, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    let raw = match fields.get(key) {
        None => return Ok(Vec::new()),
        Some(J::Object(entries)) => entries,
        _ => {
            return Err(mcp_invalid(
                "server_mcp_config_invalid",
                "project MCP server entry is invalid",
                "專案 MCP 伺服器項目無效",
                &[("server", J::String(scrubbed_name(server)))],
            ));
        }
    };
    if raw.len() > mcp_max_env_names() {
        return Err(mcp_limited(
            "server_mcp_too_many",
            "too many project MCP environment entries",
            "專案 MCP 環境項目過多",
            &[("server", J::String(scrubbed_name(server)))],
        ));
    }
    let mut pairs = Vec::with_capacity(raw.len());
    for (name, value) in raw {
        if is_env {
            check_mcp_env_key(server, name)?;
        } else {
            check_mcp_header_name(server, name)?;
        }
        let text = match value {
            J::String(text) => text.clone(),
            _ => {
                return Err(mcp_invalid(
                    "server_mcp_env_must_be_name",
                    "project MCP environment entries must be variable names, not values",
                    "專案 MCP 環境項目必須是變數名稱，而非值",
                    &[("server", J::String(scrubbed_name(server)))],
                ));
            }
        };
        let variable = mcp_placeholder_var(server, &text)?;
        if !env_names.iter().any(|entry| entry == &variable) {
            return Err(mcp_forbidden(
                "server_mcp_env_not_allowed",
                "project MCP environment variable is not in the allowlist / 專案 MCP 環境變數不在允許清單中",
                &[
                    ("server", J::String(scrubbed_name(server))),
                    ("variable", J::String(variable)),
                ],
            ));
        }
        if !env.contains_key(&variable) {
            return Err(mcp_invalid(
                "server_mcp_env_missing",
                "project MCP environment variable is unavailable",
                "無法取得專案 MCP 環境變數",
                &[
                    ("server", J::String(scrubbed_name(server))),
                    ("variable", J::String(variable.clone())),
                ],
            ));
        }
        pairs.push(crate::mcp_catalog::McpPair {
            name: name.clone(),
            value: variable,
        });
    }
    pairs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(pairs)
}

pub(crate) fn check_mcp_env_key(
    server: &str,
    name: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    let ok = (1..=64).contains(&name.len())
        && name
            .bytes()
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == b'_')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    if !ok {
        return Err(mcp_invalid(
            "server_mcp_env_must_be_name",
            "project MCP environment entries must be variable names, not values",
            "專案 MCP 環境項目必須是變數名稱，而非值",
            &[("server", J::String(scrubbed_name(server)))],
        ));
    }
    if name.to_ascii_uppercase().starts_with("WEFTON_") {
        return Err(mcp_invalid(
            "server_mcp_env_reserved",
            "project MCP environment name is reserved",
            "專案 MCP 環境名稱為保留字",
            &[("server", J::String(scrubbed_name(server)))],
        ));
    }
    Ok(())
}

pub(crate) fn check_mcp_header_name(
    server: &str,
    name: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    let ok = (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|byte| (0x21..=0x7E).contains(&byte) && byte != b':');
    if !ok {
        return Err(mcp_invalid(
            "server_mcp_config_invalid",
            "project MCP server header name is invalid",
            "專案 MCP 伺服器標頭名稱無效",
            &[("server", J::String(scrubbed_name(server)))],
        ));
    }
    Ok(())
}

pub(crate) fn mcp_placeholder_var(
    server: &str,
    text: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue as J;
    let variable = text
        .strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'));
    let Some(variable) = variable else {
        return Err(mcp_invalid(
            "server_mcp_env_must_be_name",
            "project MCP environment entries must be variable names, not values",
            "專案 MCP 環境項目必須是變數名稱，而非值",
            &[("server", J::String(scrubbed_name(server)))],
        ));
    };
    let ok = (2..=64).contains(&variable.len())
        && variable
            .bytes()
            .next()
            .is_some_and(|first| first.is_ascii_uppercase())
        && variable
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_');
    if !ok {
        return Err(mcp_invalid(
            "server_mcp_env_must_be_name",
            "project MCP environment entries must be variable names, not values",
            "專案 MCP 環境項目必須是變數名稱，而非值",
            &[("server", J::String(scrubbed_name(server)))],
        ));
    }
    Ok(variable.to_string())
}

pub(crate) struct McpJsonParser<'a> {
    bytes: &'a [u8],
    cursor: usize,
    depth: usize,
}

pub(crate) fn parse_mcp_json(text: &str) -> Result<wefton_foundation::core_error::JsonValue, ()> {
    let mut parser = McpJsonParser {
        bytes: text.as_bytes(),
        cursor: 0,
        depth: 0,
    };
    parser.skip_space()?;
    let value = parser.value()?;
    parser.skip_space()?;
    if parser.cursor != parser.bytes.len() {
        return Err(());
    }
    Ok(value)
}

impl<'a> McpJsonParser<'a> {
    pub(crate) fn skip_space(&mut self) -> Result<(), ()> {
        while self.cursor < self.bytes.len() {
            match self.bytes[self.cursor] {
                b' ' | b'\t' | b'\n' | b'\r' => self.cursor += 1,
                _ => break,
            }
        }
        Ok(())
    }

    pub(crate) fn expect(&mut self, word: &[u8]) -> Result<(), ()> {
        if self.bytes.len() - self.cursor >= word.len()
            && &self.bytes[self.cursor..self.cursor + word.len()] == word
        {
            self.cursor += word.len();
            Ok(())
        } else {
            Err(())
        }
    }

    pub(crate) fn value(&mut self) -> Result<wefton_foundation::core_error::JsonValue, ()> {
        use wefton_foundation::core_error::JsonValue as J;
        match self.bytes.get(self.cursor) {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => Ok(J::String(self.string()?)),
            Some(b't') => {
                self.expect(b"true")?;
                Ok(J::Bool(true))
            }
            Some(b'f') => {
                self.expect(b"false")?;
                Ok(J::Bool(false))
            }
            Some(b'n') => {
                self.expect(b"null")?;
                Ok(J::Null)
            }
            Some(ch) if *ch == b'-' || ch.is_ascii_digit() => self.number(),
            _ => Err(()),
        }
    }

    pub(crate) fn object(&mut self) -> Result<wefton_foundation::core_error::JsonValue, ()> {
        use wefton_foundation::core_error::JsonValue as J;
        self.depth += 1;
        if self.depth > 32 {
            return Err(());
        }
        self.cursor += 1;
        let mut fields = std::collections::BTreeMap::new();
        self.skip_space()?;
        if self.bytes.get(self.cursor) == Some(&b'}') {
            self.cursor += 1;
            self.depth -= 1;
            return Ok(J::Object(fields));
        }
        loop {
            self.skip_space()?;
            if self.bytes.get(self.cursor) != Some(&b'"') {
                return Err(());
            }
            let key = self.string()?;
            self.skip_space()?;
            if self.bytes.get(self.cursor) != Some(&b':') {
                return Err(());
            }
            self.cursor += 1;
            self.skip_space()?;
            let value = self.value()?;
            if fields.insert(key, value).is_some() {
                return Err(());
            }
            self.skip_space()?;
            match self.bytes.get(self.cursor) {
                Some(b',') => {
                    self.cursor += 1;
                }
                Some(b'}') => {
                    self.cursor += 1;
                    self.depth -= 1;
                    return Ok(J::Object(fields));
                }
                _ => return Err(()),
            }
        }
    }

    pub(crate) fn array(&mut self) -> Result<wefton_foundation::core_error::JsonValue, ()> {
        use wefton_foundation::core_error::JsonValue as J;
        self.depth += 1;
        if self.depth > 32 {
            return Err(());
        }
        self.cursor += 1;
        let mut items = Vec::new();
        self.skip_space()?;
        if self.bytes.get(self.cursor) == Some(&b']') {
            self.cursor += 1;
            self.depth -= 1;
            return Ok(J::Array(items));
        }
        loop {
            self.skip_space()?;
            items.push(self.value()?);
            self.skip_space()?;
            match self.bytes.get(self.cursor) {
                Some(b',') => {
                    self.cursor += 1;
                }
                Some(b']') => {
                    self.cursor += 1;
                    self.depth -= 1;
                    return Ok(J::Array(items));
                }
                _ => return Err(()),
            }
        }
    }

    pub(crate) fn string(&mut self) -> Result<String, ()> {
        self.cursor += 1;
        let mut out = String::new();
        loop {
            let byte = *self.bytes.get(self.cursor).ok_or(())?;
            match byte {
                b'"' => {
                    self.cursor += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.cursor += 1;
                    let escape = *self.bytes.get(self.cursor).ok_or(())?;
                    self.cursor += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let first = self.hex4()?;
                            if (0xD800..0xDC00).contains(&first) {
                                if self.bytes.get(self.cursor) == Some(&b'\\')
                                    && self.bytes.get(self.cursor + 1) == Some(&b'u')
                                {
                                    self.cursor += 2;
                                    let second = self.hex4()?;
                                    if !(0xDC00..0xE000).contains(&second) {
                                        return Err(());
                                    }
                                    let scalar =
                                        0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00);
                                    out.push(char::from_u32(scalar).ok_or(())?);
                                } else {
                                    return Err(());
                                }
                            } else if (0xDC00..0xE000).contains(&first) {
                                return Err(());
                            } else {
                                out.push(char::from_u32(first).ok_or(())?);
                            }
                        }
                        _ => return Err(()),
                    }
                }
                0x00..=0x1F => return Err(()),
                _ => {
                    let rest = &self.bytes[self.cursor..];
                    let text = std::str::from_utf8(rest).map_err(|_| ())?;
                    let ch = text.chars().next().ok_or(())?;
                    out.push(ch);
                    self.cursor += ch.len_utf8();
                }
            }
        }
    }

    pub(crate) fn hex4(&mut self) -> Result<u32, ()> {
        if self.cursor + 4 > self.bytes.len() {
            return Err(());
        }
        let mut value: u32 = 0;
        for byte in &self.bytes[self.cursor..self.cursor + 4] {
            value = value * 16
                + match byte {
                    b'0'..=b'9' => (byte - b'0') as u32,
                    b'a'..=b'f' => (byte - b'a' + 10) as u32,
                    b'A'..=b'F' => (byte - b'A' + 10) as u32,
                    _ => return Err(()),
                };
        }
        self.cursor += 4;
        Ok(value)
    }

    pub(crate) fn number(&mut self) -> Result<wefton_foundation::core_error::JsonValue, ()> {
        use wefton_foundation::core_error::{JsonNumber, JsonValue as J};
        let start = self.cursor;
        if self.bytes.get(self.cursor) == Some(&b'-') {
            self.cursor += 1;
        }
        let digits = self.cursor;
        while self
            .bytes
            .get(self.cursor)
            .is_some_and(|byte| byte.is_ascii_digit())
        {
            self.cursor += 1;
        }
        if self.cursor == digits {
            return Err(());
        }
        let mut float = false;
        if self.bytes.get(self.cursor) == Some(&b'.') {
            float = true;
            self.cursor += 1;
            let frac = self.cursor;
            while self
                .bytes
                .get(self.cursor)
                .is_some_and(|byte| byte.is_ascii_digit())
            {
                self.cursor += 1;
            }
            if self.cursor == frac {
                return Err(());
            }
        }
        if matches!(self.bytes.get(self.cursor), Some(b'e' | b'E')) {
            float = true;
            self.cursor += 1;
            if matches!(self.bytes.get(self.cursor), Some(b'+' | b'-')) {
                self.cursor += 1;
            }
            let exp = self.cursor;
            while self
                .bytes
                .get(self.cursor)
                .is_some_and(|byte| byte.is_ascii_digit())
            {
                self.cursor += 1;
            }
            if self.cursor == exp {
                return Err(());
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.cursor]).map_err(|_| ())?;
        let _ = float;
        JsonNumber::parse_json_token(text).map(J::Number).ok_or(())
    }
}
