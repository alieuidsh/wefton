use wefton_foundation::core_error::JsonValue;

const PROTOCOL_VERSION: &str = "2024-11-05";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpcErrorCode {
    ParseError,
    InvalidRequest,
    MethodNotFound,
    InvalidParams,
    InternalError,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RpcId {
    Null,
    Number(wefton_foundation::core_error::JsonNumber),
    String(String),
}

#[derive(Clone, PartialEq, Eq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl std::fmt::Debug for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RpcError")
            .field("code", &self.code)
            .field("message", &format_args!("<redacted>"))
            .finish()
    }
}

#[derive(Clone, PartialEq)]
pub struct RpcResultFrame {
    pub jsonrpc: String,
    pub id: crate::proto_mcp_wire::RpcId,
    pub result: wefton_foundation::core_error::JsonValue,
}

impl std::fmt::Debug for RpcResultFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RpcResultFrame")
            .field("jsonrpc", &self.jsonrpc)
            .field("id", &self.id)
            .field("result", &format_args!("<redacted>"))
            .finish()
    }
}

#[derive(Clone, PartialEq)]
pub struct RpcErrorFrame {
    pub jsonrpc: String,
    pub id: crate::proto_mcp_wire::RpcId,
    pub error: crate::proto_mcp_wire::RpcError,
}

impl std::fmt::Debug for RpcErrorFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RpcErrorFrame")
            .field("jsonrpc", &self.jsonrpc)
            .field("id", &self.id)
            .field("error", &self.error)
            .finish()
    }
}

#[derive(Clone, PartialEq)]
pub enum DateBearingValue {
    Null,
    Bool(bool),
    Number(wefton_foundation::core_error::JsonNumber),
    String(String),
    Date(std::time::SystemTime),
    Array(Vec<crate::proto_mcp_wire::DateBearingValue>),
    Object(std::collections::BTreeMap<String, crate::proto_mcp_wire::DateBearingValue>),
}

impl std::fmt::Debug for DateBearingValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let variant = match self {
            Self::Null => return f.write_str("Null"),
            Self::Bool(_) => "Bool",
            Self::Number(_) => "Number",
            Self::String(_) => "String",
            Self::Date(_) => "Date",
            Self::Array(_) => "Array",
            Self::Object(_) => "Object",
        };
        f.debug_tuple(variant)
            .field(&format_args!("<redacted>"))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextContentKind {
    Text,
}

#[derive(Clone, PartialEq, Eq)]
pub struct TextContentItem {
    pub content_type: crate::proto_mcp_wire::TextContentKind,
    pub text: String,
}

impl std::fmt::Debug for TextContentItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextContentItem")
            .field("content_type", &self.content_type)
            .field("text", &format_args!("<redacted>"))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextContent {
    pub content: Vec<crate::proto_mcp_wire::TextContentItem>,
    pub is_error: bool,
}

pub fn protocol_version() -> String {
    PROTOCOL_VERSION.to_string()
}

pub fn server_info() -> crate::proto_mcp_wire::ServerInfo {
    ServerInfo {
        name: "wefton".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

pub fn rpc_error_number(code: crate::proto_mcp_wire::RpcErrorCode) -> i64 {
    match code {
        RpcErrorCode::ParseError => -32700,
        RpcErrorCode::InvalidRequest => -32600,
        RpcErrorCode::MethodNotFound => -32601,
        RpcErrorCode::InvalidParams => -32602,
        RpcErrorCode::InternalError => -32603,
    }
}

pub fn rpc_result(
    id: crate::proto_mcp_wire::RpcId,
    result: wefton_foundation::core_error::JsonValue,
) -> crate::proto_mcp_wire::RpcResultFrame {
    RpcResultFrame {
        jsonrpc: "2.0".to_string(),
        id,
        result,
    }
}

pub fn rpc_error(
    id: crate::proto_mcp_wire::RpcId,
    code: i64,
    message: &str,
) -> crate::proto_mcp_wire::RpcErrorFrame {
    RpcErrorFrame {
        jsonrpc: "2.0".to_string(),
        id,
        error: RpcError {
            code,
            message: message.to_string(),
        },
    }
}

pub fn is_notification(message: &wefton_foundation::core_error::JsonValue) -> bool {
    matches!(message, JsonValue::Object(members) if !members.contains_key("id"))
}

pub fn negotiate_version(requested: &str) -> String {
    if requested == PROTOCOL_VERSION {
        requested.to_string()
    } else {
        PROTOCOL_VERSION.to_string()
    }
}

fn iso_text(date: std::time::SystemTime) -> String {
    let epoch = std::time::UNIX_EPOCH;
    let millis: i128 = match date.duration_since(epoch) {
        Ok(after) => after.as_nanos() as i128 / 1_000_000,
        Err(before) => -((before.duration().as_nanos() as i128 + 999_999) / 1_000_000),
    };
    let days = millis.div_euclid(86_400_000) as i64;
    let in_day = millis.rem_euclid(86_400_000) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let year_text = match year {
        0..=9999 => format!("{year:04}"),
        _ if year < 0 => format!("-{:06}", -year),
        _ => format!("+{year:06}"),
    };
    let (h, m, s, ms) = (
        in_day / 3_600_000,
        in_day / 60_000 % 60,
        in_day / 1000 % 60,
        in_day % 1000,
    );
    format!("{year_text}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}.{ms:03}Z")
}

pub fn to_plain(
    value: &crate::proto_mcp_wire::DateBearingValue,
) -> wefton_foundation::core_error::JsonValue {
    match value {
        DateBearingValue::Null => JsonValue::Null,
        DateBearingValue::Bool(flag) => JsonValue::Bool(*flag),
        DateBearingValue::Number(number) => JsonValue::Number(*number),
        DateBearingValue::String(text) => JsonValue::String(text.clone()),
        DateBearingValue::Date(date) => JsonValue::String(iso_text(*date)),
        DateBearingValue::Array(items) => JsonValue::Array(items.iter().map(to_plain).collect()),
        DateBearingValue::Object(members) => JsonValue::Object(
            members
                .iter()
                .map(|(key, item)| (key.clone(), to_plain(item)))
                .collect(),
        ),
    }
}

pub fn text_content(text: &str, is_error: bool) -> crate::proto_mcp_wire::TextContent {
    TextContent {
        content: vec![TextContentItem {
            content_type: TextContentKind::Text,
            text: text.to_string(),
        }],
        is_error,
    }
}
