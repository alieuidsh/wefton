use super::refusal;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

pub const CANONICAL_SYSTEM_NAMES: [&str; 5] =
    ["SystemRoot", "windir", "ComSpec", "PATHEXT", "PATH"];
pub const PROXY_ENV_NAMES: [&str; 3] = ["HTTPS_PROXY", "HTTP_PROXY", "NO_PROXY"];
pub const CODEX_HOME_NAME: &str = "CODEX_HOME";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvValue {
    Plain(String),
    Protected(wefton_transports::windows_login::ProtectedSecret),
}

impl EnvValue {
    fn materialize(&self) -> String {
        match self {
            EnvValue::Plain(value) => value.clone(),
            EnvValue::Protected(secret) => secret.expose_for_host_bridge().to_string(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CanonicalEnv {
    entries: Vec<(String, EnvValue)>,
}

impl CanonicalEnv {
    pub fn names(&self) -> Vec<String> {
        self.entries.iter().map(|(name, _)| name.clone()).collect()
    }

    pub fn has(&self, name: &str) -> bool {
        self.entries
            .iter()
            .any(|(key, _)| key.eq_ignore_ascii_case(name))
    }

    pub fn materialize_for_final_spawn(&self) -> wefton_contracts::child_env::ChildEnvironment {
        self.entries
            .iter()
            .map(|(name, value)| (name.clone(), value.materialize()))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeCredential {
    None,
    CodexHome(String),
    MuseKey(wefton_transports::windows_login::ProtectedSecret),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalEnvSpec {
    pub system_root: String,
    pub comspec: String,
    pub pathext: String,
    pub system_path: String,
    pub proxy_url: Option<String>,
    pub credential: RuntimeCredential,
}

fn clean_env_value(value: &str) -> bool {
    !value.is_empty() && !value.bytes().any(|b| b == 0) && !value.chars().any(|c| c.is_control())
}

pub(crate) fn absolute_windows_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    if value.starts_with(r"\\") && value.len() > 2 {
        return true;
    }
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

pub fn check_proxy_url(url: &str) -> Result<(), WeftonError> {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .ok_or_else(|| {
            refusal(
                ErrorCode::InvalidInput,
                "proxy_url_denied",
                "the proxy URL is not an http(s) loopback URL",
            )
        })?;
    let host_port = rest.split(['/', '?', '#']).next().unwrap_or("");
    let (host, port) = host_port.rsplit_once(':').ok_or_else(|| {
        refusal(
            ErrorCode::InvalidInput,
            "proxy_url_denied",
            "the proxy URL carries no explicit port",
        )
    })?;
    let loopback = host.eq_ignore_ascii_case("127.0.0.1")
        || host.eq_ignore_ascii_case("localhost")
        || host.eq_ignore_ascii_case("::1")
        || host.eq_ignore_ascii_case("[::1]");
    let port: u16 = port.parse().unwrap_or(0);
    if !loopback || port == 0 {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "proxy_url_denied",
            "the proxy URL is not an http(s) loopback URL with an explicit port",
        ));
    }
    Ok(())
}

pub fn canonical_runtime_env(spec: &CanonicalEnvSpec) -> Result<CanonicalEnv, WeftonError> {
    for value in [
        &spec.system_root,
        &spec.comspec,
        &spec.pathext,
        &spec.system_path,
    ] {
        if !clean_env_value(value) {
            return Err(refusal(
                ErrorCode::InvalidInput,
                "env_value_denied",
                "a canonical system value is empty or carries control bytes",
            ));
        }
    }
    if !absolute_windows_path(&spec.system_root) {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "env_system_root_denied",
            "the verified system root is not an absolute Windows path",
        ));
    }
    let mut entries: Vec<(String, EnvValue)> = vec![
        (
            "SystemRoot".to_string(),
            EnvValue::Plain(spec.system_root.clone()),
        ),
        (
            "windir".to_string(),
            EnvValue::Plain(spec.system_root.clone()),
        ),
        ("ComSpec".to_string(), EnvValue::Plain(spec.comspec.clone())),
        ("PATHEXT".to_string(), EnvValue::Plain(spec.pathext.clone())),
        (
            "PATH".to_string(),
            EnvValue::Plain(spec.system_path.clone()),
        ),
    ];
    if let Some(url) = &spec.proxy_url {
        check_proxy_url(url)?;
        entries.push(("HTTPS_PROXY".to_string(), EnvValue::Plain(url.clone())));
        entries.push(("HTTP_PROXY".to_string(), EnvValue::Plain(url.clone())));
        entries.push(("NO_PROXY".to_string(), EnvValue::Plain(String::new())));
    }
    match &spec.credential {
        RuntimeCredential::None => {}
        RuntimeCredential::CodexHome(home) => {
            if !clean_env_value(home) || !absolute_windows_path(home) {
                return Err(refusal(
                    ErrorCode::InvalidInput,
                    "env_codex_home_denied",
                    "CODEX_HOME is not an approved absolute directory",
                ));
            }
            entries.push((CODEX_HOME_NAME.to_string(), EnvValue::Plain(home.clone())));
        }
        RuntimeCredential::MuseKey(key) => {
            entries.push((
                wefton_transports::windows_login::META_API_KEY_NAME.to_string(),
                EnvValue::Protected(key.clone()),
            ));
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    for (name, _) in &entries {
        if !seen.insert(name.to_ascii_uppercase()) {
            return Err(refusal(
                ErrorCode::InvalidInput,
                "env_alias_denied",
                "the canonical block carries no duplicate or alias names",
            ));
        }
    }
    Ok(CanonicalEnv { entries })
}
