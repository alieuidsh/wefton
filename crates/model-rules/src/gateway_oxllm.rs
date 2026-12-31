#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderRow {
    pub id: String,
    pub base_url: String,
    pub key_env: String,
    pub default_model: String,
    pub api: String,
    pub compat_supports_store: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiCompatFlags {
    pub supports_store: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerKnobs {
    pub port: u16,
    pub circuit_failure_threshold: u32,
    pub circuit_base_cooldown_secs: u64,
    pub rate_limit_fallback_secs: u64,
}

impl ServerKnobs {
    pub fn with_port(port: u16) -> crate::gateway_oxllm::ServerKnobs {
        crate::gateway_oxllm::ServerKnobs {
            port,
            circuit_failure_threshold: 3,
            circuit_base_cooldown_secs: 60,
            rate_limit_fallback_secs: 30,
        }
    }
}

const VIRTUAL_MODEL_NAME: &str = "wefton-free";

const BIND_FAMILY: &str = "ipv4";
const UPSTREAM_TIMEOUT_SECS: u64 = 40;

/// Token limits of a route or key that names none of its own: a brake against
/// a runaway, not a ration. One place for every reader.
///
/// They count input that was not cached, cache writes and output. Measured on
/// 428 coding turns of three days (December 2026): 57,000 such tokens in the
/// middle turn, 87,000 on average, 271,000 at the 95th percentile and 831,000
/// in the largest; 10 to 14.5 million on a whole day of several agents. A turn
/// may use about ten times the 95th percentile, a day more than the busiest
/// one measured.
///
/// Nearly all input of those turns was cached (3 million tokens in the middle
/// turn). Where a provider does not report cached input everything counts, and
/// an ordinary turn comes near the limit: `api-route` says so.
pub const DEFAULT_TURN_TOKENS: u64 = 3_000_000;
/// See [`DEFAULT_TURN_TOKENS`].
pub const DEFAULT_DAY_TOKENS: u64 = 20_000_000;

/// Whether a model is known to cost nothing. A model of which that is not
/// known counts as one that costs.
pub fn free_model(provider: &str, model: &str) -> bool {
    provider == "openrouter" && model.ends_with(":free")
}

fn table_error(message: &str) -> wefton_foundation::core_error::WeftonError {
    crate::model_policy::policy_error("gateway_provider_table_invalid", message)
}

fn config_error(reason: &str, message: &str) -> wefton_foundation::core_error::WeftonError {
    crate::model_policy::policy_error(reason, message)
}

pub(crate) fn credential_looking(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "key", "token", "secret", "password", "bearer", "sk-", "aiza",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn valid_key_env(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.ends_with("_API_KEY")
        && value.bytes().next().is_some_and(|b| b.is_ascii_uppercase())
        && value
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

fn valid_authority(authority: &str) -> bool {
    if authority.is_empty() || !authority.is_ascii() {
        return false;
    }
    if authority.bytes().any(|b| {
        b.is_ascii_whitespace()
            || matches!(b, b'@' | b'[' | b']' | b'/' | b'?' | b'#' | b'"' | b'\\')
    }) {
        return false;
    }
    let host = match authority.rsplit_once(':') {
        Some((host, port)) => {
            if port.is_empty() || port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            match port.parse::<u32>() {
                Ok(parsed) if parsed <= 65535 => {}
                _ => return false,
            }
            host
        }
        None => authority,
    };
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
        && !host.starts_with('-')
        && !host.starts_with('.')
        && !host.ends_with('-')
        && !host.ends_with('.')
        && !host.contains("..")
}

fn valid_base_url(value: &str) -> bool {
    if value
        .bytes()
        .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return false;
    }
    let Some(rest) = value.strip_prefix("https://") else {
        return false;
    };
    let Some(authority) = rest.split(['/', '?', '#']).next() else {
        return false;
    };
    if !valid_authority(authority) {
        return false;
    }
    if value.contains('?') || value.contains('#') || value.contains('@') {
        return false;
    }
    rest.contains('/') && valid_url_path(rest)
}

const CREDENTIAL_PATH_PREFIXES: &[&str] = &[
    "sk-",
    "gsk_",
    "nvapi-",
    "aiza",
    "xai-",
    "ghp_",
    "github_pat_",
];

fn credential_looking_path_segment(segment: &str) -> bool {
    let lower = segment.to_lowercase();
    if CREDENTIAL_PATH_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        return true;
    }
    segment.len() >= 24
        && segment.bytes().any(|b| b.is_ascii_alphabetic())
        && segment.bytes().any(|b| b.is_ascii_digit())
}

fn valid_url_path(rest: &str) -> bool {
    let path = match rest.split_once('/') {
        Some((_, path)) => path,
        None => return false,
    };
    let mut count = 0u8;
    for segment in path.split('/') {
        if segment.is_empty() {
            continue;
        }
        count += 1;
        if count > 4
            || segment.len() > 32
            || !segment.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
            })
            || credential_looking_path_segment(segment)
        {
            return false;
        }
    }
    true
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn valid_model(value: &str) -> bool {
    !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

pub(crate) fn validate_provider_row(
    row: &crate::gateway_oxllm::ProviderRow,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if !valid_id(&row.id)
        || !valid_base_url(&row.base_url)
        || !valid_key_env(&row.key_env)
        || !valid_model(&row.default_model)
        || (row.api != "openai" && row.api != "anthropic")
    {
        return Err(table_error("gateway provider table row is invalid"));
    }
    Ok(())
}

pub fn provider_table_from_json(
    text: &str,
) -> Result<Vec<crate::gateway_oxllm::ProviderRow>, wefton_foundation::core_error::WeftonError> {
    let invalid = || table_error("gateway provider table row is invalid");
    let value: serde_json::Value = serde_json::from_str(text).map_err(|_| invalid())?;
    let rows = value.as_array().ok_or_else(invalid)?;
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for row in rows {
        let fields = row.as_object().ok_or_else(invalid)?;
        let names = [
            "id",
            "base_url",
            "key_env",
            "default_model",
            "api",
            "compat",
        ];
        if fields.len() != names.len() || !names.iter().all(|k| fields.contains_key(*k)) {
            return Err(invalid());
        }
        let string = |key: &str| {
            fields
                .get(key)
                .and_then(serde_json::Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
                .ok_or_else(invalid)
        };
        let id = string("id")?;
        let base_url = string("base_url")?;
        let key_env = string("key_env")?;
        let default_model = string("default_model")?;
        let api = string("api")?;
        let compat = fields.get("compat").ok_or_else(invalid)?;
        let compat_object = compat.as_object().ok_or_else(invalid)?;
        let mut supports_store = None;
        for (key, flag) in compat_object {
            if key != "supportsStore" {
                return Err(invalid());
            }
            supports_store = Some(flag.as_bool().ok_or_else(invalid)?);
        }
        if !seen.insert(id.clone()) {
            return Err(invalid());
        }
        let row = crate::gateway_oxllm::ProviderRow {
            id,
            base_url,
            key_env,
            default_model,
            api,
            compat_supports_store: supports_store,
        };
        validate_provider_row(&row)?;
        out.push(row);
    }
    Ok(out)
}

pub fn provider_table()
-> Result<Vec<crate::gateway_oxllm::ProviderRow>, wefton_foundation::core_error::WeftonError> {
    provider_table_from_json(include_str!("../data/gateway_providers.json"))
}

pub fn virtual_model_names() -> Vec<String> {
    vec![VIRTUAL_MODEL_NAME.to_string()]
}

pub fn pi_compat_flags(
    table: &[crate::gateway_oxllm::ProviderRow],
    provider_id: &str,
) -> Option<crate::gateway_oxllm::PiCompatFlags> {
    table
        .iter()
        .find(|row| row.id == provider_id)
        .map(|row| crate::gateway_oxllm::PiCompatFlags {
            supports_store: row.compat_supports_store,
        })
}

pub(crate) fn toml_basic(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn render_oxllm_config(
    table: &[crate::gateway_oxllm::ProviderRow],
    config: &crate::gateway_config::GatewayConfig,
    present_key_envs: &[String],
    server: &crate::gateway_oxllm::ServerKnobs,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    render_inner(table, config, present_key_envs, server, &[], None)
}

pub fn render_oxllm_config_with_inbound_key(
    table: &[crate::gateway_oxllm::ProviderRow],
    config: &crate::gateway_config::GatewayConfig,
    present_key_envs: &[String],
    server: &crate::gateway_oxllm::ServerKnobs,
    inbound_key_env: Option<&str>,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    render_inner(
        table,
        config,
        present_key_envs,
        server,
        &[],
        inbound_key_env,
    )
}

pub fn render_oxllm_config_with_discovered(
    table: &[crate::gateway_oxllm::ProviderRow],
    config: &crate::gateway_config::GatewayConfig,
    present_key_envs: &[String],
    server: &crate::gateway_oxllm::ServerKnobs,
    discovered: &[(String, String)],
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    render_inner(table, config, present_key_envs, server, discovered, None)
}

fn valid_inbound_key_env(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.bytes().next().is_some_and(|b| b.is_ascii_uppercase())
        && value
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

fn render_inner(
    table: &[crate::gateway_oxllm::ProviderRow],
    config: &crate::gateway_config::GatewayConfig,
    present_key_envs: &[String],
    server: &crate::gateway_oxllm::ServerKnobs,
    discovered: &[(String, String)],
    inbound_key_env: Option<&str>,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    if let Some(name) = inbound_key_env
        && !valid_inbound_key_env(name)
    {
        return Err(config_error(
            "gateway_config_invalid",
            "gateway_config_invalid: inbound key env name is invalid",
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for row in table {
        if !seen.insert(row.id.clone()) {
            return Err(table_error("gateway provider table row is invalid"));
        }
        validate_provider_row(row)?;
    }
    let ids: std::collections::BTreeSet<String> = table.iter().map(|row| row.id.clone()).collect();
    crate::gateway_config::validate_config_against_ids(config, &ids)?;
    let mut kept: Vec<(&crate::gateway_oxllm::ProviderRow, &str)> = Vec::new();
    for entry in &config.providers {
        let Some(row) = table.iter().find(|row| row.id == entry.provider_id) else {
            return Err(config_error(
                "gateway_config_invalid",
                "gateway_config_invalid: configured provider is not in the provider table",
            ));
        };
        if present_key_envs.iter().any(|key| key == &row.key_env) {
            kept.push((row, entry.model_id.as_str()));
        }
    }
    for (row, model) in &kept {
        if *model == row.default_model {
            continue;
        }
        let listed = discovered
            .iter()
            .any(|(provider, discovered_model)| provider == &row.id && discovered_model == *model);
        if !listed {
            return Err(config_error(
                "gateway_model_not_reviewed",
                "gateway_model_not_reviewed: model id is not the reviewed default or a discovered model for its provider",
            ));
        }
    }
    let mut distinct = std::collections::BTreeSet::new();
    for (row, _) in &kept {
        distinct.insert(row.id.clone());
    }
    if distinct.len() < 2 {
        return Err(config_error(
            "gateway_route_single_provider",
            "gateway_route_single_provider: gateway route needs at least 2 distinct providers with present keys",
        ));
    }
    let mut out = String::new();
    out.push_str("[server]\n");
    out.push_str("host = \"127.0.0.1\"\n");
    out.push_str(&format!("port = {}\n", server.port));
    out.push_str(&format!("bind_family = {}\n", toml_basic(BIND_FAMILY)));
    out.push_str(&format!(
        "upstream_timeout_secs = {UPSTREAM_TIMEOUT_SECS}\n"
    ));
    out.push_str(&format!(
        "circuit_failure_threshold = {}\n",
        server.circuit_failure_threshold
    ));
    out.push_str(&format!(
        "circuit_base_cooldown_secs = {}\n",
        server.circuit_base_cooldown_secs
    ));
    out.push_str(&format!(
        "rate_limit_fallback_secs = {}\n",
        server.rate_limit_fallback_secs
    ));
    if let Some(name) = inbound_key_env {
        out.push_str(&format!(
            "api_keys = [{}]\n",
            toml_basic(&format!("${{{name}}}"))
        ));
    }
    for (row, model) in &kept {
        out.push_str("\n[[providers]]\n");
        out.push_str(&format!("name = {}\n", toml_basic(&row.id)));
        out.push_str("enabled = true\n");
        out.push_str(&format!("base_url = {}\n", toml_basic(&row.base_url)));
        out.push_str(&format!(
            "api_key = {}\n",
            toml_basic(&format!("${{{}}}", row.key_env))
        ));
        out.push_str(&format!("models = [{}]\n", toml_basic(model)));
        out.push_str(&format!("api = {}\n", toml_basic(&row.api)));
        if let Some(supports_store) = row.compat_supports_store {
            out.push_str("[providers.compat]\n");
            out.push_str(&format!("supports_store = {supports_store}\n"));
        }
    }
    out.push_str("\n[virtual_models]\n");
    out.push_str(&virtual_model_names()[0]);
    out.push_str(" = [");
    let mut first = true;
    for (row, model) in &kept {
        if !first {
            out.push_str(", ");
        }
        first = false;
        out.push_str(&format!(
            "{{ provider = {}, model = {} }}",
            toml_basic(&row.id),
            toml_basic(model)
        ));
    }
    out.push_str("]\n");
    Ok(out)
}

#[cfg(test)]
#[path = "gateway_oxllm_tests.rs"]
mod gateway_oxllm_tests;
