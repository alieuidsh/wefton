use serde_json::Value;
use std::collections::BTreeMap;
use std::net::Ipv6Addr;
use url::{Host, Url};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_foundation::core_ids::{new_id, opaque_id_text};
use wefton_foundation::name_bounds::require_string;
use wefton_foundation::redact::held_value_registry;

type Reason = A2aFailureReason;

pub fn default_a2a_timeout_ms() -> u64 {
    30000
}

fn refuse(code: ErrorCode, message: &str) -> WeftonError {
    wefton_error(code, message, &BTreeMap::new(), &held_value_registry())
}

fn invalid(message: &str) -> WeftonError {
    refuse(ErrorCode::InvalidInput, message)
}

fn bad_url(_: url::ParseError) -> WeftonError {
    invalid("baseUrl must be an absolute URL")
}

fn fail(reason: Reason, extra: Option<(&str, JsonValue)>) -> WeftonError {
    let code = match reason {
        Reason::NonPublicAddress => ErrorCode::Forbidden,
        _ => ErrorCode::IoError,
    };
    let mut name = String::new();
    for (i, c) in format!("{reason:?}").chars().enumerate() {
        if c.is_ascii_uppercase() && i > 0 {
            name.push('_');
        }
        name.push(c.to_ascii_lowercase());
    }
    let mut details = BTreeMap::from([("reason".to_string(), JsonValue::String(name.clone()))]);
    details.extend(extra.map(|(key, value)| (key.to_string(), value)));
    let message = format!("A2A request failed ({})", name.replace('_', " "));
    wefton_error(code, &message, &details, &held_value_registry())
}

fn is_loopback(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "[::1]" | "::1")
}

#[derive(Clone, PartialEq, Eq)]
pub struct A2aClientOptions {
    pub base_url: String,
    pub token: Option<String>,
    pub timeout_ms: u64,
    pub allow_private_network: bool,
}

impl std::fmt::Debug for A2aClientOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("A2aClientOptions")
            .field("base_url", &format_args!("<redacted>"))
            .field("token", &format_args!("<redacted>"))
            .field("timeout_ms", &self.timeout_ms)
            .field("allow_private_network", &self.allow_private_network)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpRange {
    Loopback,
    Private,
    LinkLocal,
    Unspecified,
    Public,
}

pub fn ip_literal_kind(hostname: &str) -> Option<crate::xport_a2a::IpRange> {
    match (hostname.parse::<Ipv6Addr>(), Host::parse(hostname)) {
        (Ok(addr), _) | (_, Ok(Host::Ipv6(addr))) => Some(classify_v6(addr.segments())),
        (_, Ok(Host::Ipv4(addr))) => Some(classify_v4(addr.octets())),
        (_, Ok(Host::Domain(_))) => None,
        (_, Err(_)) => {
            let numeric = hostname.ends_with(|c: char| c.is_ascii_digit());
            (hostname.starts_with('[') || numeric).then_some(IpRange::Private)
        }
    }
}

fn classify_v4(octets: [u8; 4]) -> IpRange {
    match octets {
        [0, ..] => IpRange::Unspecified,
        [127, ..] => IpRange::Loopback,
        [169, 254, ..] => IpRange::LinkLocal,
        [10, ..] | [192, 168, ..] | [172, 16..=31, ..] | [100, 64..=127, ..] => IpRange::Private,
        _ => IpRange::Public,
    }
}

fn classify_v6(g: [u16; 8]) -> IpRange {
    let [a, b] = g[6].to_be_bytes();
    let [c, d] = g[7].to_be_bytes();
    match g {
        [0, 0, 0, 0, 0, 0, 0, 0] => IpRange::Unspecified,
        [0, 0, 0, 0, 0, 0, 0, 1] => IpRange::Loopback,
        [0, 0, 0, 0, 0, 0xffff, ..] | [0x64, 0xff9b, 0, 0, 0, 0, ..] => classify_v4([a, b, c, d]),
        [h, ..] if h & 0xfe00 == 0xfc00 || h & 0xffc0 == 0xfec0 => IpRange::Private,
        [h, ..] if h & 0xffc0 == 0xfe80 => IpRange::LinkLocal,
        _ => IpRange::Public,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum A2aFailureReason {
    IdMismatch,
    RpcError,
    Timeout,
    HttpStatus,
    InvalidResponse,
    InvalidJson,
    Network,
    NonPublicAddress,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
}

#[derive(Clone, PartialEq, Eq)]
pub struct A2aHttpRequest {
    pub url: String,
    pub method: crate::xport_a2a::HttpMethod,
    pub headers: std::collections::BTreeMap<String, String>,
    pub body: Option<Vec<u8>>,
    pub timeout_ms: u64,
}

impl std::fmt::Debug for A2aHttpRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("A2aHttpRequest")
            .field("url", &format_args!("<redacted>"))
            .field("method", &self.method)
            .field("headers", &format_args!("<redacted>"))
            .field("body", &format_args!("<redacted>"))
            .field("timeout_ms", &self.timeout_ms)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct A2aHttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

impl std::fmt::Debug for A2aHttpResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("A2aHttpResponse")
            .field("status", &self.status)
            .field("body", &format_args!("<redacted>"))
            .finish()
    }
}

pub trait A2aFetch {
    fn fetch(
        &self,
        _request: &crate::xport_a2a::A2aHttpRequest,
    ) -> Result<crate::xport_a2a::A2aHttpResponse, wefton_foundation::core_error::WeftonError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct A2aClient {
    _options: crate::xport_a2a::A2aClientOptions,
}

pub fn new_a2a_client(
    mut options: crate::xport_a2a::A2aClientOptions,
) -> Result<crate::xport_a2a::A2aClient, wefton_foundation::core_error::WeftonError> {
    let url = Url::parse(&options.base_url).map_err(bad_url)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(refuse(ErrorCode::Forbidden, "A2A baseUrl must use https"));
    }
    if !url.username().is_empty() || url.password().is_some_and(|p| !p.is_empty()) {
        return Err(invalid("A2A baseUrl must not embed user information"));
    }
    let host = url.host_str().unwrap_or_default();
    let loopback = is_loopback(host);
    if !loopback && url.scheme() != "https" {
        return Err(refuse(ErrorCode::Forbidden, "remote A2A requires https"));
    }
    let kind = ip_literal_kind(host).filter(|k| *k != IpRange::Public);
    let allowed = options.allow_private_network || (kind == Some(IpRange::Loopback) && loopback);
    if let Some(kind) = kind.filter(|_| !allowed) {
        let range = Some(("range", JsonValue::String(format!("{kind:?}"))));
        return Err(fail(Reason::NonPublicAddress, range));
    }
    options.token = options.token.take().filter(|t| !t.is_empty());
    options.base_url = String::from(url);
    Ok(A2aClient { _options: options })
}

fn request(
    client: &A2aClient,
    fetch: &dyn A2aFetch,
    body: Option<Vec<u8>>,
) -> Result<Value, WeftonError> {
    let options = &client._options;
    let mut url = Url::parse(&options.base_url).map_err(bad_url)?;
    url.set_fragment(None);
    if options.token.is_none() && !is_loopback(url.host_str().unwrap_or_default()) {
        return Err(refuse(
            ErrorCode::Forbidden,
            "remote A2A calls need authentication",
        ));
    }
    let json = "application/json".to_string();
    let mut headers = BTreeMap::from([("accept".to_string(), json.clone())]);
    let mut method = HttpMethod::Get;
    if body.is_some() {
        method = HttpMethod::Post;
        headers.insert("content-type".to_string(), json);
    } else {
        let path = url.path().trim_end_matches('/').to_string();
        url.set_path(&format!("{path}/.well-known/agent-card.json"));
    }
    if let Some(token) = &options.token {
        headers.insert("authorization".to_string(), format!("Bearer {token}"));
    }
    let request = A2aHttpRequest {
        url: url.into(),
        method,
        headers,
        body,
        timeout_ms: options.timeout_ms,
    };
    let response = fetch
        .fetch(&request)
        .map_err(|err| match err.details.get("reason") {
            Some(JsonValue::String(reason)) if reason == "timeout" => fail(Reason::Timeout, None),
            _ => fail(Reason::Network, None),
        })?;
    if !(200..=299).contains(&response.status) {
        let status = response.status.to_string();
        let extra = options
            .token
            .as_deref()
            .filter(|token| status.contains(token))
            .is_none()
            .then(|| {
                (
                    "status",
                    JsonValue::Number(JsonNumber::from_i64(response.status.into())),
                )
            });
        return Err(fail(Reason::HttpStatus, extra));
    }
    let text = String::from_utf8_lossy(&response.body);
    serde_json::from_str(&text).map_err(|_| fail(Reason::InvalidJson, None))
}

fn to_json(value: Value) -> JsonValue {
    match value {
        Value::Null => JsonValue::Null,
        Value::Bool(flag) => JsonValue::Bool(flag),
        Value::Number(n) => JsonValue::Number(match (n.as_u64(), n.as_i64()) {
            (Some(unsigned), _) => JsonNumber::from_u64(unsigned),
            (None, Some(signed)) => JsonNumber::from_i64(signed),
            _ => JsonNumber::Float(n.as_f64().unwrap_or_default()),
        }),
        Value::String(text) => JsonValue::String(text),
        Value::Array(items) => JsonValue::Array(items.into_iter().map(to_json).collect()),
        Value::Object(map) => {
            JsonValue::Object(map.into_iter().map(|(k, v)| (k, to_json(v))).collect())
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct AgentCard {
    pub name: String,
    pub url: String,
}

impl std::fmt::Debug for AgentCard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentCard")
            .field("name", &self.name)
            .field("url", &format_args!("<redacted>"))
            .finish()
    }
}

pub fn fetch_agent_card(
    client: &crate::xport_a2a::A2aClient,
    fetch: &dyn crate::xport_a2a::A2aFetch,
) -> Result<crate::xport_a2a::AgentCard, wefton_foundation::core_error::WeftonError> {
    let card = request(client, fetch, None)?;
    let field = |key: &str| card[key].as_str().map(str::to_string);
    match (field("name"), field("url")) {
        (Some(name), Some(url)) => Ok(AgentCard { name, url }),
        _ => Err(invalid("agent card must contain name and url")),
    }
}

pub fn send_message(
    client: &crate::xport_a2a::A2aClient,
    fetch: &dyn crate::xport_a2a::A2aFetch,
    text: &str,
    task_id: Option<&str>,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    let text = require_string(&JsonValue::String(text.to_string()), "text")?;
    let (message_id, rpc_id) = (new_id("msg")?, new_id("rpc")?);
    let rpc_id = opaque_id_text(&rpc_id);
    let mut rpc = serde_json::json!({
        "jsonrpc": "2.0",
        "id": rpc_id,
        "method": "message/send",
        "params": { "message": {
            "role": "user",
            "parts": [{ "kind": "text", "text": text }],
            "messageId": opaque_id_text(&message_id),
        } },
    });
    if let Some(task_id) = task_id {
        rpc["params"]["message"]["taskId"] = task_id.into();
    }
    let mut response = request(client, fetch, Some(rpc.to_string().into_bytes()))?;
    if !response.is_object() && !response.is_array() {
        return Err(fail(Reason::InvalidResponse, None));
    }
    if response["id"].as_str() != Some(rpc_id) {
        return Err(fail(Reason::IdMismatch, None));
    }
    let falsy = |e: &Value| {
        let empty = e.as_str() == Some("") || e.as_f64() == Some(0.0);
        e.is_null() || e.as_bool() == Some(false) || empty
    };
    let error = &response["error"];
    if !falsy(error) {
        let code = &error["code"];
        let extra = (code.is_number()
            && client
                ._options
                .token
                .as_deref()
                .filter(|token| code.to_string().contains(token))
                .is_none())
        .then(|| ("code", to_json(code.clone())));
        return Err(fail(Reason::RpcError, extra));
    }
    match response.get_mut("result") {
        Some(result) => Ok(to_json(result.take())),
        None => Err(fail(Reason::InvalidResponse, None)),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn debug_redacts_message_body() {
        let record = crate::xport_a2a::A2aHttpResponse {
            status: 200,
            body: b"SYNTH_BODY_SECRET".to_vec(),
        };
        let debug = format!("{record:?}");
        assert!(!debug.contains("SYNTH_BODY_SECRET"));
        assert!(debug.contains("<redacted>"));
    }
}
