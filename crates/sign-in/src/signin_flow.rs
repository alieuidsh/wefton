pub(crate) fn flow_error(
    code: wefton_foundation::core_error::ErrorCode,
    message: &str,
    reason: &str,
) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code,
        message: message.to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(reason.to_string()),
        )]),
    }
}

pub fn login_folder_name_pattern() -> String {
    "^[a-z0-9][a-z0-9._-]{0,63}$".to_string()
}

pub fn validate_login_folder_name(
    name: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    static NAME_CHECK: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let check = NAME_CHECK.get_or_init(|| {
        regex::Regex::new(&format!("(?:{})\\z", login_folder_name_pattern()))
            .expect("login folder name pattern is valid")
    });
    if check.is_match(name) {
        Ok(())
    } else {
        Err(flow_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "the login folder name must be a plain lower-case folder name (letters, digits, dot, dash, underscore) / 登入資料夾名稱必須使用小寫英文字母、數字、點、連字號或底線",
            "login_folder_name_invalid",
        ))
    }
}

pub fn is_protected_login_folder(name: &str, protected_folders: &[String]) -> bool {
    let lower = name.to_lowercase();
    protected_folders
        .iter()
        .any(|folder| folder.to_lowercase() == lower)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginFolderItem {
    pub name: String,
    pub directory: bool,
    pub symlink: bool,
    pub empty: bool,
}

pub fn leftover_login_items(items: &[crate::signin_flow::LoginFolderItem]) -> Vec<String> {
    items
        .iter()
        .filter(|item| {
            let ignorable = item.directory
                && !item.symlink
                && item.empty
                && (item.name == "log" || item.name == "tmp");
            !ignorable
        })
        .map(|item| item.name.clone())
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginNetwork {
    Full,
    Allowlist,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginHelperOutput {
    pub exit_code: i32,
    pub stdout: String,
}

pub trait PtyOwner {
    fn start(&mut self, argv: &[String]) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn write_stdin(
        &mut self,
        bytes: &[u8],
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn close_stdin(&mut self) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn read_stdout(
        &mut self,
        buf: &mut [u8],
    ) -> Result<usize, wefton_foundation::core_error::WeftonError>;
    fn try_wait(&mut self) -> Result<Option<i32>, wefton_foundation::core_error::WeftonError>;
    fn terminate(&mut self) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn kill(&mut self) -> Result<(), wefton_foundation::core_error::WeftonError>;
}

pub fn allowlist_login_sandbox(
    sandbox: Option<&wefton_isolation_rules::iso_policy::SandboxPolicy>,
    login_domains: &[String],
    log_only: bool,
) -> Result<
    wefton_isolation_rules::iso_policy::SandboxPolicy,
    wefton_foundation::core_error::WeftonError,
> {
    let Some(sandbox) = sandbox else {
        return Err(flow_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "wefton login needs a sandbox",
            "sandbox_policy_required",
        ));
    };
    const FIELD: &str = "sandbox.egress.allow";
    if login_domains.len() > 64 {
        let mut error = flow_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "sandbox.egress.allow must be an array of at most 64 domains",
            "egress_invalid",
        );
        error.details.insert(
            "field".to_string(),
            wefton_foundation::core_error::JsonValue::String(FIELD.to_string()),
        );
        return Err(error);
    }
    let mut allow: Vec<String> = Vec::with_capacity(login_domains.len());
    for domain in login_domains {
        match wefton_isolation_rules::egress_rules::normalize_allow_domain(domain) {
            Ok(normalized) => {
                if !allow.contains(&normalized) {
                    allow.push(normalized);
                }
            }
            Err(mut error) => {
                error.details.insert(
                    "field".to_string(),
                    wefton_foundation::core_error::JsonValue::String(FIELD.to_string()),
                );
                return Err(error);
            }
        }
    }
    let mut next = sandbox.clone();
    next.network = wefton_contracts::platform_policy_records::NetworkMode::Allowlist;
    next.egress = Some(wefton_isolation_rules::iso_policy::EgressPolicy {
        allow,
        per_runtime: std::collections::BTreeMap::new(),
        ports: vec![443],
        proxy_port: 3128,
        dns: Vec::new(),
        max_labels: 6,
        log_only,
    });
    Ok(next)
}

fn header_str<'a>(value: &'a wefton_foundation::core_error::JsonValue, key: &str) -> &'a str {
    match value {
        wefton_foundation::core_error::JsonValue::Object(map) => match map.get(key) {
            Some(wefton_foundation::core_error::JsonValue::String(text)) => text,
            _ => "",
        },
        _ => "",
    }
}

pub fn login_header_lines(
    plugin_id: &str,
    spec: &wefton_foundation::core_error::JsonValue,
    folder: &str,
    network: crate::signin_flow::LoginNetwork,
    dry_run: bool,
    image: Option<&str>,
    image_from: Option<&str>,
) -> Vec<String> {
    let mount = header_str(spec, "mount");
    let status_text = match spec {
        wefton_foundation::core_error::JsonValue::Object(map) => match map.get("status") {
            Some(status) => header_str(status, "text"),
            None => "",
        },
        _ => "",
    };
    let instructions: Vec<&str> = match spec {
        wefton_foundation::core_error::JsonValue::Object(map) => match map.get("instructions") {
            Some(wefton_foundation::core_error::JsonValue::Array(lines)) => lines
                .iter()
                .filter_map(|line| match line {
                    wefton_foundation::core_error::JsonValue::String(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    };
    let network_name = match network {
        crate::signin_flow::LoginNetwork::Full => "full",
        crate::signin_flow::LoginNetwork::Allowlist => "allowlist",
    };
    let mut lines = vec![format!(
        "container login for {plugin_id}{}",
        if dry_run {
            " (dry run: nothing is started)"
        } else {
            ""
        }
    )];
    if let Some(image) = image {
        lines.push(format!(
            "  image: {image}{}",
            image_from
                .map(|from| format!(" ({from})"))
                .unwrap_or_default()
        ));
    }
    lines.push(format!(
        "  login folder: {folder} (mounted read-write at {mount} in the container)"
    ));
    lines.push(format!(
        "  network: {network_name}{}",
        if network == crate::signin_flow::LoginNetwork::Full {
            " (a person is present and the container lives only for this login)"
        } else {
            " (egress proxy with the login domains)"
        }
    ));
    lines.push("  what you do:".to_string());
    for line in instructions {
        lines.push(format!("    - {line}"));
    }
    lines.push(
        "  the credential stays in the login folder; Wefton never reads or prints it.".to_string(),
    );
    lines.push(format!(
        "  afterwards Wefton runs the status check ({status_text}) and prints READY or NOT LOGGED IN."
    ));
    lines
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SigninEndPath {
    Succeeded,
    ProviderFailure,
    EarlyExit,
    Cancelled,
    DeadlineExpired,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigninEnd {
    pub outcome: crate::signin_flow::SigninEndPath,
    pub reason_code: String,
}

use wefton_foundation::core_error::JsonValue;

pub(crate) fn object_map(
    value: &JsonValue,
) -> Option<&std::collections::BTreeMap<String, JsonValue>> {
    match value {
        JsonValue::Object(map) => Some(map),
        _ => None,
    }
}

pub(crate) fn json_str(value: &JsonValue) -> Option<&str> {
    match value {
        JsonValue::String(text) => Some(text),
        _ => None,
    }
}

pub(crate) fn json_to_serde(value: &JsonValue) -> serde_json::Value {
    match value {
        JsonValue::Null => serde_json::Value::Null,
        JsonValue::Bool(bit) => serde_json::Value::Bool(*bit),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n)) => {
            serde_json::Value::from(*n)
        }
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n)) => {
            serde_json::Value::from(*n)
        }
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Float(n)) => {
            serde_json::Number::from_f64(*n)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null)
        }
        JsonValue::String(text) => serde_json::Value::String(text.clone()),
        JsonValue::Array(items) => {
            serde_json::Value::Array(items.iter().map(json_to_serde).collect())
        }
        JsonValue::Object(map) => serde_json::Value::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), json_to_serde(item)))
                .collect(),
        ),
    }
}
