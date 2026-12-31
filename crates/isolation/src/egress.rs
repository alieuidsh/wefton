use std::collections::BTreeMap;

use wefton_contracts::platform_policy_records::NetworkMode;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

const EGRESS_ACTIONS: [&str; 6] = [
    "egress.proxy_started",
    "egress.proxy_reused",
    "egress.proxy_stopped",
    "egress.denied",
    "egress.allowed_summary",
    "egress.policy_changed",
];
const MAX_COUNT: u64 = 1_000_000_000;
const MAX_ALLOW_COUNT: u32 = 1000;
const MAX_PORTS: usize = 16;
const MAX_DOMAINS: usize = 64;

fn held() -> wefton_foundation::redact::HeldValueRegistry {
    held_value_registry()
}

fn egress_event_invalid(action: &str, field: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("egress_event_invalid".to_string()),
    );
    details.insert("action".to_string(), JsonValue::String(action.to_string()));
    details.insert("field".to_string(), JsonValue::String(field.to_string()));
    wefton_error(
        ErrorCode::InvalidInput,
        &format!("egress record {action}: field {field} is not an accepted value"),
        &details,
        &held(),
    )
}

fn unknown_action(action: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("egress_event_invalid".to_string()),
    );
    details.insert("action".to_string(), JsonValue::String(action.to_string()));
    wefton_error(
        ErrorCode::InvalidInput,
        "not an egress audit action",
        &details,
        &held(),
    )
}

fn invalid_project_id() -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("invalid_project_id".to_string()),
    );
    wefton_error(
        ErrorCode::InvalidInput,
        "projectId must be 1 to 101 letters, digits, dots, dashes or underscores, starting with a letter or digit",
        &details,
        &held(),
    )
}

fn egress_invalid(message: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("egress_invalid".to_string()),
    );
    wefton_error(ErrorCode::InvalidInput, message, &details, &held())
}

fn unsupported(fn_name: &str) -> WeftonError {
    wefton_error(
        ErrorCode::Unsupported,
        &format!("{fn_name} is not available in this build"),
        &BTreeMap::new(),
        &held(),
    )
}

fn valid_project_id(project_id: &str) -> bool {
    let mut chars = project_id.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() || project_id.len() > 101 {
        return false;
    }
    project_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
}

fn object(data: &JsonValue) -> Option<&BTreeMap<String, JsonValue>> {
    match data {
        JsonValue::Object(map) => Some(map),
        _ => None,
    }
}

fn json_u64(value: &JsonValue) -> Option<u64> {
    match value {
        JsonValue::Number(JsonNumber::Signed(n)) if *n >= 0 => Some(*n as u64),
        JsonValue::Number(JsonNumber::Unsigned(n)) => Some(*n),
        JsonValue::Number(JsonNumber::Float(n))
            if *n >= 0.0 && *n <= MAX_COUNT as f64 && n.fract() == 0.0 =>
        {
            Some(*n as u64)
        }
        _ => None,
    }
}

fn json_u32(value: &JsonValue) -> Option<u32> {
    json_u64(value).and_then(|n| u32::try_from(n).ok())
}

fn json_u16(value: &JsonValue) -> Option<u16> {
    json_u64(value).and_then(|n| u16::try_from(n).ok())
}

fn two_digits(bytes: &[u8], at: usize) -> u32 {
    u32::from(bytes[at] - b'0') * 10 + u32::from(bytes[at + 1] - b'0')
}

fn iso_ranges_ok(bytes: &[u8]) -> bool {
    let (month, day) = (two_digits(bytes, 5), two_digits(bytes, 8));
    let (hour, minute, second) = (
        two_digits(bytes, 11),
        two_digits(bytes, 14),
        two_digits(bytes, 17),
    );
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || minute > 59 || second > 59 {
        return false;
    }
    let frac_zero = bytes[19..bytes.len() - 1]
        .iter()
        .all(|b| matches!(b, b'.' | b'0'));
    hour <= 23 || (hour == 24 && minute == 0 && second == 0 && frac_zero)
}

fn is_iso(text: &str) -> bool {
    is_iso_shape(text) && iso_ranges_ok(text.as_bytes())
}

fn is_iso_shape(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 20 || bytes.last() != Some(&b'Z') {
        return false;
    }
    let mut i = 0usize;
    let take_digit = |i: &mut usize, n: usize| -> bool {
        if *i + n > bytes.len() {
            return false;
        }
        if !bytes[*i..*i + n].iter().all(|b| b.is_ascii_digit()) {
            return false;
        }
        *i += n;
        true
    };
    if !take_digit(&mut i, 4) || bytes[i] != b'-' {
        return false;
    }
    i += 1;
    if !take_digit(&mut i, 2) || bytes[i] != b'-' {
        return false;
    }
    i += 1;
    if !take_digit(&mut i, 2) || bytes[i] != b'T' {
        return false;
    }
    i += 1;
    if !take_digit(&mut i, 2) || bytes[i] != b':' {
        return false;
    }
    i += 1;
    if !take_digit(&mut i, 2) || bytes[i] != b':' {
        return false;
    }
    i += 1;
    if !take_digit(&mut i, 2) {
        return false;
    }
    if bytes[i] == b'.' {
        i += 1;
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        let frac = i - start;
        if !(1..=3).contains(&frac) {
            return false;
        }
    }
    if bytes[i] != b'Z' {
        return false;
    }
    true
}

fn host_label(label: &str) -> bool {
    let b = label.as_bytes();
    if b.is_empty() || b.len() > 63 {
        return false;
    }
    if !b[0].is_ascii_alphanumeric() || !b[b.len() - 1].is_ascii_alphanumeric() {
        return false;
    }
    b.iter()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

fn is_host(text: &str) -> bool {
    if text.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = text.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    labels.iter().all(|label| host_label(label))
}

fn is_host_or_other(text: &str) -> bool {
    text == "other" || is_host(text)
}

fn deny_token(token: &str) -> Option<DenyReason> {
    match token {
        "not_allowed" => Some(DenyReason::NotAllowed),
        "ip_literal" => Some(DenyReason::IpLiteral),
        "port" => Some(DenyReason::Port),
        "private_address" => Some(DenyReason::PrivateAddress),
        "depth" => Some(DenyReason::Depth),
        "invalid_host" => Some(DenyReason::InvalidHost),
        "resolve_failed" => Some(DenyReason::ResolveFailed),
        "connect_failed" => Some(DenyReason::ConnectFailed),
        "connect_timeout" => Some(DenyReason::ConnectTimeout),
        "bad_request" => Some(DenyReason::BadRequest),
        "method_not_allowed" => Some(DenyReason::MethodNotAllowed),
        "header_timeout" => Some(DenyReason::HeaderTimeout),
        "header_too_large" => Some(DenyReason::HeaderTooLarge),
        "overload" => Some(DenyReason::Overload),
        "other" => Some(DenyReason::Other),
        _ => None,
    }
}

fn deny_reason_token(reason: DenyReason) -> &'static str {
    match reason {
        DenyReason::NotAllowed => "not_allowed",
        DenyReason::IpLiteral => "ip_literal",
        DenyReason::Port => "port",
        DenyReason::PrivateAddress => "private_address",
        DenyReason::Depth => "depth",
        DenyReason::InvalidHost => "invalid_host",
        DenyReason::ResolveFailed => "resolve_failed",
        DenyReason::ConnectFailed => "connect_failed",
        DenyReason::ConnectTimeout => "connect_timeout",
        DenyReason::BadRequest => "bad_request",
        DenyReason::MethodNotAllowed => "method_not_allowed",
        DenyReason::HeaderTimeout => "header_timeout",
        DenyReason::HeaderTooLarge => "header_too_large",
        DenyReason::Overload => "overload",
        DenyReason::Other => "other",
    }
}

fn is_network_name(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("wefton-egress-") else {
        return false;
    };
    let mut chars = rest.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() || rest.len() > 101 {
        return false;
    }
    rest.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
}

fn is_stop_token(text: &str) -> bool {
    !text.is_empty() && text.len() <= 40 && text.chars().all(|c| matches!(c, 'a'..='z' | '_'))
}

fn string_field(map: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match map.get(key) {
        Some(JsonValue::String(text)) => Some(text.clone()),
        _ => None,
    }
}

fn parse_domains(value: &JsonValue) -> Option<Vec<String>> {
    let JsonValue::Array(items) = value else {
        return None;
    };
    if items.len() > MAX_DOMAINS {
        return None;
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let JsonValue::String(host) = item else {
            return None;
        };
        if !is_host(host) {
            return None;
        }
        out.push(host.clone());
    }
    Some(out)
}

fn parse_ports(value: &JsonValue) -> Option<Vec<u16>> {
    let JsonValue::Array(items) = value else {
        return None;
    };
    if items.is_empty() || items.len() > MAX_PORTS {
        return None;
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let port = json_u16(item)?;
        if port == 0 {
            return None;
        }
        out.push(port);
    }
    Some(out)
}

fn parse_port_option(value: &JsonValue) -> Option<Option<u16>> {
    match value {
        JsonValue::Null => Some(None),
        _ => {
            let port = json_u16(value)?;
            if port == 0 { None } else { Some(Some(port)) }
        }
    }
}

fn require_fields(
    action: &str,
    map: &BTreeMap<String, JsonValue>,
    keys: &[&str],
) -> Result<(), WeftonError> {
    let allowed: BTreeMap<&str, ()> = keys.iter().map(|k| (*k, ())).collect();
    for key in map.keys() {
        if !allowed.contains_key(key.as_str()) {
            return Err(egress_event_invalid(action, key));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DenyReason {
    NotAllowed,
    IpLiteral,
    Port,
    PrivateAddress,
    Depth,
    InvalidHost,
    ResolveFailed,
    ConnectFailed,
    ConnectTimeout,
    BadRequest,
    MethodNotAllowed,
    HeaderTimeout,
    HeaderTooLarge,
    Overload,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EgressEvent {
    ProxyStarted {
        network: String,
        allow_count: u32,
        ports: Vec<u16>,
    },
    ProxyReused {
        network: String,
        allow_count: u32,
        ports: Vec<u16>,
    },
    ProxyStopped {
        reason: String,
    },
    Denied {
        host: String,
        port: Option<u16>,
        reason: crate::egress::DenyReason,
        count: u64,
        first_at: String,
        last_at: String,
    },
    AllowedSummary {
        host: String,
        connections: u64,
    },
    PolicyChanged {
        added: Vec<String>,
        removed: Vec<String>,
    },
}

pub fn check_egress_event(
    action: &str,
    data: &wefton_foundation::core_error::JsonValue,
) -> Result<crate::egress::EgressEvent, wefton_foundation::core_error::WeftonError> {
    if !EGRESS_ACTIONS.contains(&action) {
        return Err(unknown_action(action));
    }
    let Some(map) = object(data) else {
        return Err(egress_event_invalid(action, "data"));
    };
    match action {
        "egress.proxy_started" | "egress.proxy_reused" => {
            let keys = ["network", "allowCount", "ports"];
            require_fields(action, map, &keys)?;
            let network = string_field(map, "network")
                .filter(|n| is_network_name(n))
                .ok_or_else(|| egress_event_invalid(action, "network"))?;
            let allow_count = map
                .get("allowCount")
                .and_then(json_u32)
                .filter(|c| *c <= MAX_ALLOW_COUNT)
                .ok_or_else(|| egress_event_invalid(action, "allowCount"))?;
            let ports = map
                .get("ports")
                .and_then(parse_ports)
                .ok_or_else(|| egress_event_invalid(action, "ports"))?;
            let started = EgressEvent::ProxyStarted {
                network: network.clone(),
                allow_count,
                ports: ports.clone(),
            };
            Ok(if action.ends_with("reused") {
                EgressEvent::ProxyReused {
                    network,
                    allow_count,
                    ports,
                }
            } else {
                started
            })
        }
        "egress.proxy_stopped" => {
            require_fields(action, map, &["reason"])?;
            let reason = string_field(map, "reason")
                .filter(|r| is_stop_token(r))
                .ok_or_else(|| egress_event_invalid(action, "reason"))?;
            Ok(EgressEvent::ProxyStopped { reason })
        }
        "egress.denied" => {
            let keys = ["host", "port", "reason", "count", "firstAt", "lastAt"];
            require_fields(action, map, &keys)?;
            let host = string_field(map, "host")
                .filter(|h| is_host_or_other(h))
                .ok_or_else(|| egress_event_invalid(action, "host"))?;
            let port = map
                .get("port")
                .and_then(parse_port_option)
                .ok_or_else(|| egress_event_invalid(action, "port"))?;
            let reason = string_field(map, "reason")
                .and_then(|t| deny_token(&t))
                .ok_or_else(|| egress_event_invalid(action, "reason"))?;
            let count = map
                .get("count")
                .and_then(json_u64)
                .filter(|c| *c <= MAX_COUNT)
                .ok_or_else(|| egress_event_invalid(action, "count"))?;
            let first_at = string_field(map, "firstAt")
                .filter(|t| is_iso(t))
                .ok_or_else(|| egress_event_invalid(action, "firstAt"))?;
            let last_at = string_field(map, "lastAt")
                .filter(|t| is_iso(t))
                .ok_or_else(|| egress_event_invalid(action, "lastAt"))?;
            Ok(EgressEvent::Denied {
                host,
                port,
                reason,
                count,
                first_at,
                last_at,
            })
        }
        "egress.allowed_summary" => {
            require_fields(action, map, &["host", "connections"])?;
            let host = string_field(map, "host")
                .filter(|h| is_host(h))
                .ok_or_else(|| egress_event_invalid(action, "host"))?;
            let connections = map
                .get("connections")
                .and_then(json_u64)
                .filter(|c| *c <= MAX_COUNT)
                .ok_or_else(|| egress_event_invalid(action, "connections"))?;
            Ok(EgressEvent::AllowedSummary { host, connections })
        }
        "egress.policy_changed" => {
            require_fields(action, map, &["added", "removed"])?;
            let added = map
                .get("added")
                .and_then(parse_domains)
                .ok_or_else(|| egress_event_invalid(action, "added"))?;
            let removed = map
                .get("removed")
                .and_then(parse_domains)
                .ok_or_else(|| egress_event_invalid(action, "removed"))?;
            Ok(EgressEvent::PolicyChanged { added, removed })
        }
        _ => Err(unknown_action(action)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkPresence {
    Present,
    Absent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyState {
    Running,
    Stopped,
    Absent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressStatus {
    pub network: crate::egress::NetworkPresence,
    pub proxy: crate::egress::ProxyState,
    pub config_hash: Option<String>,
    pub log_only: Option<bool>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct EgressStart {
    pub network: String,
    pub proxy_name: String,
    pub proxy_url: String,
    pub started: bool,
    pub effective: wefton_isolation_rules::egress_rules::EffectiveAllowlist,
}

impl std::fmt::Debug for EgressStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EgressStart")
            .field("network", &self.network)
            .field("proxy_name", &self.proxy_name)
            .field("proxy_url", &format_args!("<redacted>"))
            .field("started", &self.started)
            .field("effective", &self.effective)
            .finish()
    }
}

fn has_allowlist_egress(sandbox: &wefton_isolation_rules::iso_policy::SandboxPolicy) -> bool {
    sandbox.network == NetworkMode::Allowlist && sandbox.egress.is_some()
}

pub fn ensure_egress(
    _engine: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    sandbox: &wefton_isolation_rules::iso_policy::SandboxPolicy,
    project_id: &str,
    _runtime_plugin_ids: &[String],
    _api_route_hosts: &[String],
    _on_event: &mut dyn FnMut(crate::egress::EgressEvent),
) -> Result<crate::egress::EgressStart, wefton_foundation::core_error::WeftonError> {
    if !valid_project_id(project_id) {
        return Err(invalid_project_id());
    }
    if !has_allowlist_egress(sandbox) {
        return Err(egress_invalid(
            "ensureEgress needs a sandbox with network allowlist",
        ));
    }
    Err(unsupported("ensure_egress"))
}

pub fn egress_for_launch(
    _engine: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    sandbox: &wefton_isolation_rules::iso_policy::SandboxPolicy,
    _project_id: &str,
    _runtime_plugin_ids: &[String],
    _api_route_hosts: &[String],
    _on_event: &mut dyn FnMut(crate::egress::EgressEvent),
) -> Result<Option<crate::egress::EgressStart>, wefton_foundation::core_error::WeftonError> {
    match sandbox.network {
        NetworkMode::Full | NetworkMode::None => Ok(None),
        NetworkMode::Allowlist => Err(unsupported("egress_for_launch")),
    }
}

pub fn egress_status(
    _engine: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    project_id: &str,
) -> Result<crate::egress::EgressStatus, wefton_foundation::core_error::WeftonError> {
    if !valid_project_id(project_id) {
        return Err(invalid_project_id());
    }
    Err(unsupported("egress_status"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressStop {
    pub proxy_removed: bool,
    pub network_removed: bool,
    pub errors: Vec<String>,
}

pub fn stop_egress(
    _engine: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    project_id: &str,
) -> Result<crate::egress::EgressStop, wefton_foundation::core_error::WeftonError> {
    if !valid_project_id(project_id) {
        return Err(invalid_project_id());
    }
    Err(unsupported("stop_egress"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressLeftovers {
    pub proxies: Vec<String>,
    pub networks: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftoverRemoval {
    pub removed: Vec<String>,
    pub failed: Vec<String>,
}

pub fn list_egress_leftovers(
    _engine: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
) -> Result<crate::egress::EgressLeftovers, wefton_foundation::core_error::WeftonError> {
    Err(unsupported("list_egress_leftovers"))
}

pub fn remove_egress_leftovers(
    _engine: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    _keep_project_ids: &[String],
) -> Result<crate::egress::LeftoverRemoval, wefton_foundation::core_error::WeftonError> {
    Err(unsupported("remove_egress_leftovers"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityRow {
    pub host: String,
    pub port: Option<u16>,
    pub reason: String,
    pub count: u64,
    pub first_at: Option<String>,
    pub last_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedHost {
    pub host: String,
    pub connections: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressActivity {
    pub allowed: Vec<crate::egress::AllowedHost>,
    pub denied: Vec<crate::egress::ActivityRow>,
    pub would_deny: Vec<crate::egress::ActivityRow>,
    pub errors: Vec<crate::egress::ActivityRow>,
}

pub fn collect_egress_activity(
    _engine: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    project_id: &str,
    _since: std::time::SystemTime,
) -> Result<crate::egress::EgressActivity, wefton_foundation::core_error::WeftonError> {
    if !valid_project_id(project_id) {
        return Err(invalid_project_id());
    }
    Err(unsupported("collect_egress_activity"))
}

pub fn egress_summary_max() -> usize {
    20
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressSummary {
    pub allowed: Vec<crate::egress::AllowedHost>,
    pub denied: Vec<crate::egress::ActivityRow>,
    pub allowed_dropped: u64,
}

fn fold_denied(rows: &[ActivityRow]) -> ActivityRow {
    let count = rows.iter().fold(0u64, |sum, r| sum.saturating_add(r.count));
    let first_at = rows
        .iter()
        .filter_map(|r| r.first_at.as_deref())
        .min()
        .map(str::to_string);
    let last_at = rows
        .iter()
        .filter_map(|r| r.last_at.as_deref())
        .max()
        .map(str::to_string);
    ActivityRow {
        host: "other".to_string(),
        port: None,
        reason: deny_reason_token(DenyReason::Other).to_string(),
        count,
        first_at,
        last_at,
    }
}

pub fn egress_summary_of(
    allowed: &[crate::egress::AllowedHost],
    denied: &[crate::egress::ActivityRow],
) -> crate::egress::EgressSummary {
    let max = egress_summary_max();
    let denied_out = if denied.len() > max {
        let mut out = denied[..max - 1].to_vec();
        out.push(fold_denied(&denied[max - 1..]));
        out
    } else {
        denied.to_vec()
    };
    let mut sorted: Vec<AllowedHost> = allowed.to_vec();
    sorted.sort_by(|a, b| {
        b.connections
            .cmp(&a.connections)
            .then_with(|| a.host.cmp(&b.host))
    });
    let allowed_dropped = sorted.len().saturating_sub(max) as u64;
    let allowed_out = sorted.into_iter().take(max).collect();
    EgressSummary {
        allowed: allowed_out,
        denied: denied_out,
        allowed_dropped,
    }
}

pub fn egress_blocked_message(project_id: &str, denied: &[crate::egress::ActivityRow]) -> String {
    let targets: Vec<String> = denied
        .iter()
        .take(5)
        .map(|row| match row.port {
            Some(port) => format!("{}:{port}", row.host),
            None => row.host.clone(),
        })
        .collect();
    let more = if denied.len() > 5 {
        format!(" (and {} more)", denied.len() - 5)
    } else {
        String::new()
    };
    let first_host = denied
        .first()
        .map(|row| row.host.as_str())
        .unwrap_or("example.com");
    let allow =
        wefton_foundation::next_command::PrintedCommand::wefton(&["sandbox", "egress", "allow"])
            .arg(first_host)
            .flag("project", project_id)
            .flag_raw("actor", "human:<name>");
    format!(
        "agent tried to reach {targets}{more} and was blocked. If this is legitimate, a human can run \
\"{allow}\". \
The agent cannot change it.",
        targets = targets.join(", "),
        more = more,
    )
}

pub fn egress_for_connector_launch(
    engine: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    sandbox: &wefton_isolation_rules::iso_policy::SandboxPolicy,
    project_id: &str,
    proxy: &wefton_isolation_rules::egress_rules::ProxyConfigResult,
    explicit_denies: &[String],
    connector_hosts: &[String],
    on_event: &mut dyn FnMut(crate::egress::EgressEvent),
) -> Result<Option<crate::egress::EgressStart>, wefton_foundation::core_error::WeftonError> {
    if sandbox.network != NetworkMode::Allowlist {
        return Ok(None);
    }
    let _merged = wefton_isolation_rules::egress_rules::merge_connector_hosts(
        sandbox,
        explicit_denies,
        proxy,
        connector_hosts,
    )?;

    let _ = (engine, project_id, on_event);
    Err(unsupported("egress_for_connector_launch"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn debug_redacts_proxy_url() {
        let record = crate::egress::EgressStart {
            network: "network".to_string(),
            proxy_name: "proxy".to_string(),
            proxy_url: "http://user:SYNTH_URL_SECRET@example.test".to_string(),
            started: true,
            effective: wefton_isolation_rules::egress_rules::EffectiveAllowlist {
                domains: Vec::new(),
                sources: std::collections::BTreeMap::new(),
                missing: Vec::new(),
                unverified: std::collections::BTreeMap::new(),
                verified: std::collections::BTreeMap::new(),
            },
        };
        let debug = format!("{record:?}");
        assert!(!debug.contains("SYNTH_URL_SECRET"));
        assert!(debug.contains("<redacted>"));
    }
}
