pub fn max_line_bytes() -> usize {
    16 * 1024 * 1024
}

pub fn frame_preview_chars() -> usize {
    120
}

#[derive(Clone, PartialEq, Eq)]
pub struct NdjsonDecoder {
    pending: Vec<u8>,
    discarding: bool,
}

impl std::fmt::Debug for NdjsonDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NdjsonDecoder")
            .field("pending", &format_args!("<redacted>"))
            .field("discarding", &self.discarding)
            .finish()
    }
}

pub fn ndjson_decoder() -> crate::framing::NdjsonDecoder {
    NdjsonDecoder {
        pending: Vec::new(),
        discarding: false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodedFrame {
    Line(String),
    LineTooLarge { limit: usize },
}

pub fn decode_chunk(
    decoder: &mut crate::framing::NdjsonDecoder,
    chunk: &[u8],
) -> Vec<crate::framing::DecodedFrame> {
    let mut frames = Vec::new();
    let mut rest = chunk;
    while !rest.is_empty() {
        let newline = rest.iter().position(|&byte| byte == b'\n');
        let end = newline.unwrap_or(rest.len());
        if decoder.discarding {
            if newline.is_some() {
                decoder.discarding = false;
            }
        } else if end > max_line_bytes() - decoder.pending.len() {
            decoder.pending.clear();
            frames.push(DecodedFrame::LineTooLarge {
                limit: max_line_bytes(),
            });
            decoder.discarding = newline.is_none();
        } else {
            decoder.pending.extend_from_slice(&rest[..end]);
            if newline.is_some() {
                if decoder.pending.last() == Some(&b'\r') {
                    decoder.pending.pop();
                }
                let line = String::from_utf8_lossy(&decoder.pending);
                if !line.chars().all(is_js_space) {
                    frames.push(DecodedFrame::Line(line.into_owned()));
                }
                decoder.pending.clear();
            }
        }
        match newline {
            Some(_) => rest = &rest[end + 1..],
            None => break,
        }
    }
    frames
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameProblem {
    MalformedLine,
    InvalidMessage,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ParsedFrame {
    Message(wefton_foundation::core_error::JsonValue),
    Malformed {
        problem: crate::framing::FrameProblem,
        length: usize,
        preview: String,
    },
}

pub fn parse_frame(line: &str) -> crate::framing::ParsedFrame {
    let problem = match serde_json::from_str::<serde_json::Value>(line) {
        Ok(serde_json::Value::Object(map)) => {
            if map.contains_key("method") || map.contains_key("id") {
                return ParsedFrame::Message(from_json(serde_json::Value::Object(map)));
            }
            FrameProblem::InvalidMessage
        }
        Ok(_) => FrameProblem::InvalidMessage,
        Err(_) => FrameProblem::MalformedLine,
    };
    let prefix: Vec<u16> = line.encode_utf16().take(frame_preview_chars()).collect();
    let options = wefton_foundation::output_sanitize::OutputSanitizeOptions {
        csi_pattern: wefton_foundation::output_sanitize::CsiPattern::Output,
        osc_newline: wefton_foundation::output_sanitize::OscNewline::Span,
    };
    ParsedFrame::Malformed {
        problem,
        length: line.encode_utf16().count(),
        preview: wefton_foundation::output_sanitize::sanitize_output_text(
            &String::from_utf16_lossy(&prefix),
            &options,
        ),
    }
}

pub fn encode_frame(message: &wefton_foundation::core_error::JsonValue) -> Vec<u8> {
    let mut bytes = to_json(message).to_string().into_bytes();
    bytes.push(b'\n');
    bytes
}

use wefton_foundation::name_bounds::is_js_space;

fn from_json(value: serde_json::Value) -> wefton_foundation::core_error::JsonValue {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    match value {
        serde_json::Value::Null => JsonValue::Null,
        serde_json::Value::Bool(value) => JsonValue::Bool(value),
        serde_json::Value::Number(number) => {
            let number = if let Some(value) = number.as_u64() {
                JsonNumber::from_u64(value)
            } else if let Some(value) = number.as_i64() {
                JsonNumber::from_i64(value)
            } else {
                JsonNumber::Float(number.as_f64().unwrap_or(0.0))
            };
            JsonValue::Number(number)
        }
        serde_json::Value::String(value) => JsonValue::String(value),
        serde_json::Value::Array(values) => {
            JsonValue::Array(values.into_iter().map(from_json).collect())
        }
        serde_json::Value::Object(values) => JsonValue::Object(
            values
                .into_iter()
                .map(|(key, value)| (key, from_json(value)))
                .collect(),
        ),
    }
}

fn to_json(value: &wefton_foundation::core_error::JsonValue) -> serde_json::Value {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    match value {
        JsonValue::Null => serde_json::Value::Null,
        JsonValue::Bool(value) => serde_json::Value::Bool(*value),
        JsonValue::Number(JsonNumber::Signed(value)) => (*value).into(),
        JsonValue::Number(JsonNumber::Unsigned(value)) => (*value).into(),
        JsonValue::Number(JsonNumber::Float(value)) => serde_json::Number::from_f64(*value)
            .map_or(serde_json::Value::Null, serde_json::Value::Number),
        JsonValue::String(value) => serde_json::Value::String(value.clone()),
        JsonValue::Array(values) => serde_json::Value::Array(values.iter().map(to_json).collect()),
        JsonValue::Object(values) => serde_json::Value::Object(
            values
                .iter()
                .map(|(key, value)| (key.clone(), to_json(value)))
                .collect(),
        ),
    }
}
