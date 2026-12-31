mod lifecycle;
mod registry_reader;
mod shipped_routing;
mod text;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestFormat {
    Yaml,
    Json,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestKind {
    AgentRuntimePlugin,
    ModelProviderPlugin,
    ToolPlugin,
    FrontendPlugin,
    McpConnectorPlugin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpConnectorManifest {
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub endpoint_url: String,
    pub transport: String,
    pub auth: String,
    pub source_url: String,
    pub terms_url: String,
}

pub fn connector_catalog() -> Vec<crate::manifest::McpConnectorManifest> {
    vec![McpConnectorManifest {
        id: "perplexity.computer-mcp".into(),
        name: "Perplexity Computer MCP".into(),
        publisher: "Perplexity".into(),
        endpoint_url: "https://www.perplexity.ai/rest/computer/mcp".into(),
        transport: "http".into(),
        auth: "provider_oauth_via_cli".into(),
        source_url:
            "https://docs.perplexity.ai/docs/getting-started/integrations/computer-mcp-server"
                .into(),
        terms_url: "https://www.perplexity.ai/en-GB/hub/legal/terms-of-service".into(),
    }]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShippedRoutingTier {
    Top,
    High,
    Mid,
    Low,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutingSourceKind {
    Shipped,
    Researched,
    Ledger,
    Human,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ShippedRoutingPrice {
    Amount(wefton_foundation::core_error::JsonNumber),
    NotApplicable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShippedRoutingEnvelope<T> {
    pub value: T,
    pub source_kind: crate::manifest::RoutingSourceKind,
    pub source_ref: String,
    pub date: String,
    pub verified: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShippedRoutingRecord {
    pub runtime_key: String,
    pub canonical_model_id: String,
    pub tier: crate::manifest::ShippedRoutingEnvelope<crate::manifest::ShippedRoutingTier>,
    pub input_price: crate::manifest::ShippedRoutingEnvelope<crate::manifest::ShippedRoutingPrice>,
    pub output_price: crate::manifest::ShippedRoutingEnvelope<crate::manifest::ShippedRoutingPrice>,
    pub currency: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ShippedRoutingTable {
    Missing,
    Invalid { reason: String },
    Records(Vec<Result<crate::manifest::ShippedRoutingRecord, String>>),
}

pub fn decode_shipped_model_routing(
    _manifest: &wefton_foundation::core_error::JsonValue,
) -> crate::manifest::ShippedRoutingTable {
    shipped_routing::decode(_manifest)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BillingChannel {
    Subscription,
    Free,
    Api,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginTransition {
    pub from: wefton_contracts::proto_vocab::PluginState,
    pub to: wefton_contracts::proto_vocab::PluginState,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeRegistry {
    pub runtimes: Vec<wefton_foundation::core_error::JsonValue>,
}

impl RuntimeRegistry {
    pub fn from_json_text(_text: &str) -> Result<Self, wefton_foundation::core_error::WeftonError> {
        registry_reader::read(_text)
    }
}

pub fn api_version() -> String {
    "wefton.dev/v1alpha1".to_owned()
}

pub fn max_manifest_bytes() -> usize {
    262_144
}

pub fn prompt_placeholder() -> String {
    "{prompt}".to_owned()
}

pub fn parse_manifest_text(
    _text: &str,
    _format: crate::manifest::ManifestFormat,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    text::parse(_text, _format)
}

pub fn manifest_category(
    _kind: crate::manifest::ManifestKind,
) -> wefton_contracts::proto_vocab::PluginCategory {
    use wefton_contracts::proto_vocab::PluginCategory;
    match _kind {
        ManifestKind::AgentRuntimePlugin => PluginCategory::AgentRuntime,
        ManifestKind::ModelProviderPlugin => PluginCategory::ModelProvider,
        ManifestKind::ToolPlugin => PluginCategory::Tool,
        ManifestKind::FrontendPlugin => PluginCategory::Frontend,
        ManifestKind::McpConnectorPlugin => PluginCategory::McpConnector,
    }
}

pub fn digest_of(_data: &[u8]) -> String {
    use std::fmt::Write;

    use sha2::{Digest, Sha256};

    let mut result = String::with_capacity(64);
    for byte in Sha256::digest(_data) {
        let _ = write!(result, "{byte:02x}");
    }
    result
}

pub fn manifest_hash(_manifest: &wefton_foundation::core_error::JsonValue) -> String {
    digest_of(canonical_json_bytes(&without_root_digest(_manifest)).as_slice())
}

pub fn channel_of(
    _manifest_or_record: &wefton_foundation::core_error::JsonValue,
    _env: &wefton_contracts::child_env::ChildEnvironment,
) -> Option<crate::manifest::BillingChannel> {
    use wefton_foundation::core_error::JsonValue;
    let manifest = match _manifest_or_record {
        JsonValue::Object(fields) => match fields.get("manifest") {
            Some(record) => record,
            None => _manifest_or_record,
        },
        _ => _manifest_or_record,
    };
    let billing = match manifest {
        JsonValue::Object(fields) => match fields.get("spec") {
            Some(JsonValue::Object(spec)) => match spec.get("billing") {
                Some(JsonValue::Object(billing)) => Some(billing),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    };
    if let Some(billing) = billing
        && let Some(JsonValue::String(key)) = billing.get("api_key_env")
        && !key.is_empty()
        && _env.get(key).is_some_and(|value| !value.is_empty())
    {
        return Some(crate::manifest::BillingChannel::Api);
    }
    if let Some(billing) = billing
        && let Some(JsonValue::String(channel)) = billing.get("channel")
    {
        match channel.as_str() {
            "subscription" => return Some(crate::manifest::BillingChannel::Subscription),
            "free" => return Some(crate::manifest::BillingChannel::Free),
            "api" => return Some(crate::manifest::BillingChannel::Api),
            _ => {}
        }
    }
    None
}

pub fn lifecycle_transitions() -> Vec<crate::manifest::PluginTransition> {
    lifecycle::transitions()
}

pub fn can_transition(
    _from: wefton_contracts::proto_vocab::PluginState,
    _to: wefton_contracts::proto_vocab::PluginState,
) -> bool {
    lifecycle::can_transition(_from, _to)
}

pub fn assert_transition(
    _from: wefton_contracts::proto_vocab::PluginState,
    _to: wefton_contracts::proto_vocab::PluginState,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    lifecycle::assert_transition(_from, _to)
}

pub fn changed_manifest_fields(
    _before: &wefton_foundation::core_error::JsonValue,
    _after: &wefton_foundation::core_error::JsonValue,
) -> Vec<String> {
    let mut fields = Vec::new();
    diff_value(Some(_before), Some(_after), String::new(), &mut fields);
    fields
}

pub fn shipped_changed_manifest_fields(
    _before: &wefton_foundation::core_error::JsonValue,
    _after: &wefton_foundation::core_error::JsonValue,
) -> Vec<String> {
    changed_manifest_fields(&without_root_digest(_before), &without_root_digest(_after))
}

fn diff_value(
    _before: Option<&wefton_foundation::core_error::JsonValue>,
    _after: Option<&wefton_foundation::core_error::JsonValue>,
    _prefix: String,
    _fields: &mut Vec<String>,
) {
    use wefton_foundation::core_error::JsonValue;
    if let (Some(before), Some(after)) = (_before, _after) {
        if canonical_json_bytes(before) == canonical_json_bytes(after) {
            return;
        }
        if let (JsonValue::Object(before), JsonValue::Object(after)) = (before, after) {
            let mut keys = std::collections::BTreeSet::new();
            keys.extend(before.keys());
            keys.extend(after.keys());
            for key in keys {
                let prefix = if _prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{_prefix}.{key}")
                };
                diff_value(before.get(key), after.get(key), prefix, _fields);
            }
            return;
        }
    }
    _fields.push(if _prefix.is_empty() {
        "manifest".to_owned()
    } else {
        _prefix
    });
}

fn without_root_digest(
    _manifest: &wefton_foundation::core_error::JsonValue,
) -> wefton_foundation::core_error::JsonValue {
    use wefton_foundation::core_error::JsonValue;
    match _manifest {
        JsonValue::Object(fields) => JsonValue::Object(
            fields
                .iter()
                .filter(|(key, _)| key.as_str() != "digest")
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        ),
        _ => _manifest.clone(),
    }
}

fn js_float_bytes(_value: f64) -> Vec<u8> {
    let text = serde_json::Number::from_f64(_value)
        .map(|number| number.to_string())
        .unwrap_or_else(|| "null".to_owned());
    let mut out = text.into_bytes();
    if let Some(pos) = out.iter().position(|b| *b == b'e' || *b == b'E')
        && out.get(pos + 1).is_some_and(|b| b.is_ascii_digit())
    {
        out.insert(pos + 1, b'+');
    }
    out
}

fn canonical_json_bytes(_value: &wefton_foundation::core_error::JsonValue) -> Vec<u8> {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    fn escape(_out: &mut Vec<u8>, _text: &str) {
        _out.push(b'"');
        for c in _text.chars() {
            match c {
                '"' => _out.extend_from_slice(b"\\\""),
                '\\' => _out.extend_from_slice(b"\\\\"),
                '\u{8}' => _out.extend_from_slice(b"\\b"),
                '\u{c}' => _out.extend_from_slice(b"\\f"),
                '\n' => _out.extend_from_slice(b"\\n"),
                '\r' => _out.extend_from_slice(b"\\r"),
                '\t' => _out.extend_from_slice(b"\\t"),
                c if (c as u32) < 0x20 => {
                    const HEX: &[u8; 16] = b"0123456789abcdef";
                    let n = c as usize;
                    _out.extend_from_slice(&[b'\\', b'u', b'0', b'0', HEX[n >> 4], HEX[n & 15]]);
                }
                c => {
                    let mut buf = [0; 4];
                    _out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
            }
        }
        _out.push(b'"');
    }
    fn encode(_out: &mut Vec<u8>, _value: &JsonValue) {
        match _value {
            JsonValue::Null => _out.extend_from_slice(b"null"),
            JsonValue::Bool(true) => _out.extend_from_slice(b"true"),
            JsonValue::Bool(false) => _out.extend_from_slice(b"false"),
            JsonValue::Number(JsonNumber::Signed(n)) => {
                _out.extend_from_slice(n.to_string().as_bytes())
            }
            JsonValue::Number(JsonNumber::Unsigned(n)) => {
                _out.extend_from_slice(n.to_string().as_bytes())
            }
            JsonValue::Number(JsonNumber::Float(n)) => {
                if n.is_finite() && n.fract() == 0.0 && n.abs() < 1e21 {
                    _out.extend_from_slice(&js_integer_bytes(*n));
                } else if n.is_finite() {
                    _out.extend_from_slice(&js_float_bytes(*n));
                } else {
                    _out.extend_from_slice(b"null");
                }
            }
            JsonValue::String(text) => escape(_out, text),
            JsonValue::Array(values) => {
                _out.push(b'[');
                for (i, value) in values.iter().enumerate() {
                    if i != 0 {
                        _out.push(b',');
                    }
                    encode(_out, value);
                }
                _out.push(b']');
            }
            JsonValue::Object(fields) => {
                _out.push(b'{');
                for (i, (key, value)) in fields.iter().enumerate() {
                    if i != 0 {
                        _out.push(b',');
                    }
                    escape(_out, key);
                    _out.push(b':');
                    encode(_out, value);
                }
                _out.push(b'}');
            }
        }
    }
    let mut out = Vec::new();
    encode(&mut out, _value);
    out
}

fn js_integer_bytes(_value: f64) -> Vec<u8> {
    if _value == 0.0 {
        return b"0".to_vec();
    }
    let text = js_float_bytes(_value);
    let mut mantissa_end = text.len();
    if let Some(pos) = text.iter().position(|b| *b == b'e' || *b == b'E') {
        mantissa_end = pos;
    }
    let mut exponent: i64 = 0;
    let mut exponent_negative = false;
    if mantissa_end < text.len() {
        for b in &text[mantissa_end + 1..] {
            if *b == b'-' {
                exponent_negative = true;
            } else if b.is_ascii_digit() {
                exponent = exponent
                    .saturating_mul(10)
                    .saturating_add(i64::from(*b - b'0'));
            }
        }
        if exponent_negative {
            exponent = -exponent;
        }
    }
    let mut digits = Vec::with_capacity(mantissa_end);
    let mut int_len = 0_usize;
    let mut seen_dot = false;
    let mut negative = false;
    for b in &text[..mantissa_end] {
        match b {
            b'-' => negative = true,
            b'.' => seen_dot = true,
            _ => {
                digits.push(*b);
                if !seen_dot {
                    int_len += 1;
                }
            }
        }
    }
    let point = int_len as i64 + exponent;
    if point <= 0 {
        return text;
    }
    let point = point as usize;
    let mut out = Vec::with_capacity(digits.len() + 2);
    if negative {
        out.push(b'-');
    }
    if point >= digits.len() {
        out.extend_from_slice(&digits);
        out.extend(std::iter::repeat_n(b'0', point - digits.len()));
    } else {
        let (head, tail) = digits.split_at(point);
        if tail.iter().any(|b| *b != b'0') {
            return text;
        }
        out.extend_from_slice(head);
    }
    out
}

pub fn reprobe_commands(
    _plugin_id: &str,
    _project: Option<&str>,
    _actor: &str,
    _approve: &str,
) -> Vec<String> {
    let target = match _project {
        Some(project) if !project.is_empty() => format!("--project {project}"),
        _ => "--project <id>|--sandbox <file.json>".to_owned(),
    };
    vec![
        format!("wefton.cmd plugins probe {_plugin_id} {target} --actor {_actor}"),
        format!("wefton.cmd plugins enable {_plugin_id} --approve {_approve}"),
    ]
}

pub fn load_embedded_runtime_registry()
-> Result<crate::manifest::RuntimeRegistry, wefton_foundation::core_error::WeftonError> {
    registry_reader::read_embedded(include_str!("../../../assets/runtimes/registry.json"))
}
