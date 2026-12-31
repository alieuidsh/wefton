use super::{ManifestFormat, max_manifest_bytes};
use std::collections::{BTreeMap, HashMap};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use yaml_rust2::parser::{Event, Parser, Tag};
use yaml_rust2::scanner::TScalarStyle;
const ALIAS_EXPANSION_NODE_BUDGET: usize = 100_000;
const ALIAS_EXPANSION_BYTE_BUDGET: usize = 16_777_216;
fn error(format: &str, reason: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("manifest is not valid {format}"),
        details: BTreeMap::from([("reason".to_owned(), JsonValue::String(reason))]),
    }
}
pub(super) fn parse(text: &str, format: ManifestFormat) -> Result<JsonValue, WeftonError> {
    if text.len() > max_manifest_bytes() {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "manifest is larger than 262144 bytes".to_owned(),
            details: BTreeMap::new(),
        });
    }
    match format {
        ManifestFormat::Json => json(text).map_err(|reason| error("json", reason)),
        ManifestFormat::Yaml => yaml(text).map_err(|reason| error("yaml", reason)),
    }
}
fn json(text: &str) -> Result<JsonValue, String> {
    let mut depth = 0_usize;
    let mut quoted = false;
    let mut escape = false;
    for ch in text.chars() {
        if quoted {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                quoted = false;
            }
        } else if ch == '"' {
            quoted = true;
        } else if ch == '[' || ch == '{' {
            depth += 1;
            if depth > 64 {
                return Err("nesting too deep".to_owned());
            }
        } else if ch == ']' || ch == '}' {
            depth = depth.saturating_sub(1);
        }
    }
    let value: serde_json::Value = serde_json::from_str(text).map_err(|err| err.to_string())?;
    Ok(from_json(value))
}
pub(super) fn from_json(value: serde_json::Value) -> JsonValue {
    match value {
        serde_json::Value::Null => JsonValue::Null,
        serde_json::Value::Bool(value) => JsonValue::Bool(value),
        serde_json::Value::Number(value) => {
            let number = if let Some(value) = value.as_u64() {
                JsonNumber::from_u64(value)
            } else if let Some(value) = value.as_i64() {
                JsonNumber::from_i64(value)
            } else {
                JsonNumber::Float(value.as_f64().unwrap_or_default())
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
fn yaml(text: &str) -> Result<JsonValue, String> {
    let mut parser = Parser::new(text.chars());
    let mut events = Vec::new();
    let mut depth = 0_usize;
    let mut documents = 0_usize;
    loop {
        let (event, _) = parser.next_token().map_err(|err| {
            if err.info().contains("unknown anchor") {
                "unresolved alias".to_owned()
            } else {
                err.to_string()
            }
        })?;
        match event {
            Event::StreamEnd => break,
            Event::DocumentStart => {
                documents += 1;
                if documents > 1 {
                    return Err("multiple documents".to_owned());
                }
            }
            Event::SequenceStart(..) | Event::MappingStart(..) => {
                depth += 1;
                if depth > 64 {
                    return Err("nesting too deep".to_owned());
                }
                events.push(event);
            }
            Event::SequenceEnd | Event::MappingEnd => {
                depth = depth.saturating_sub(1);
                events.push(event);
            }
            Event::Scalar(..) | Event::Alias(..) => events.push(event),
            _ => {}
        }
    }
    if events.is_empty() {
        return Ok(JsonValue::Null);
    }
    let mut expansion_nodes = 0;
    let mut expansion_bytes = 0;
    node(
        &mut events.into_iter().peekable(),
        &mut HashMap::new(),
        &mut expansion_nodes,
        &mut expansion_bytes,
        0,
    )
    .map(|(value, _)| value)
}
fn charge_alias_expansion(total: &mut usize, count: usize, budget: usize) -> Result<(), String> {
    let next = total.saturating_add(count);
    if next > budget {
        return Err("alias expansion too large".to_owned());
    }
    *total = next;
    Ok(())
}
fn payload_bytes(value: &JsonValue) -> usize {
    match value {
        JsonValue::String(value) => value.len(),
        JsonValue::Array(values) => values.iter().fold(0_usize, |total, value| {
            total.saturating_add(payload_bytes(value))
        }),
        JsonValue::Object(values) => values.iter().fold(0_usize, |total, (key, value)| {
            total
                .saturating_add(key.len())
                .saturating_add(payload_bytes(value))
        }),
        _ => 0,
    }
}
fn node(
    events: &mut std::iter::Peekable<std::vec::IntoIter<Event>>,
    anchors: &mut HashMap<usize, (JsonValue, usize, usize)>,
    expansion_nodes: &mut usize,
    expansion_bytes: &mut usize,
    depth: usize,
) -> Result<(JsonValue, usize), String> {
    let (value, count, anchor) = match events.next() {
        Some(Event::Alias(id)) => {
            let (value, count, bytes) = anchors
                .get(&id)
                .ok_or_else(|| "unresolved alias".to_owned())?;
            charge_alias_expansion(expansion_nodes, *count, ALIAS_EXPANSION_NODE_BUDGET)?;
            charge_alias_expansion(expansion_bytes, *bytes, ALIAS_EXPANSION_BYTE_BUDGET)?;
            let mut pending = vec![(value, depth)];
            while let Some((item, level)) = pending.pop() {
                if level >= 64 && matches!(item, JsonValue::Array(_) | JsonValue::Object(_)) {
                    return Err("nesting too deep".to_owned());
                }
                match item {
                    JsonValue::Array(items) => pending.extend(items.iter().map(|v| (v, level + 1))),
                    JsonValue::Object(xs) => pending.extend(xs.values().map(|v| (v, level + 1))),
                    _ => {}
                }
            }
            return Ok((value.clone(), *count));
        }
        Some(Event::Scalar(value, style, id, tag)) => (scalar(value, style, tag)?, 1, id),
        Some(Event::SequenceStart(id, _)) => {
            let mut values = Vec::new();
            let mut count = 1_usize;
            loop {
                if events.peek() == Some(&Event::SequenceEnd) {
                    events.next();
                    break;
                }
                let (value, child_count) =
                    node(events, anchors, expansion_nodes, expansion_bytes, depth + 1)?;
                count = count.saturating_add(child_count);
                values.push(value);
            }
            (JsonValue::Array(values), count, id)
        }
        Some(Event::MappingStart(id, _)) => {
            let mut values = BTreeMap::new();
            let mut count = 1_usize;
            loop {
                if events.peek() == Some(&Event::MappingEnd) {
                    events.next();
                    break;
                }
                let (key, _) = node(events, anchors, expansion_nodes, expansion_bytes, depth + 1)?;
                let JsonValue::String(key) = key else {
                    return Err("mapping key is not a string".to_owned());
                };
                let (value, child_count) =
                    node(events, anchors, expansion_nodes, expansion_bytes, depth + 1)?;
                count = count.saturating_add(child_count);
                if values.insert(key, value).is_some() {
                    return Err("duplicate mapping key".to_owned());
                }
            }
            (JsonValue::Object(values), count, id)
        }
        _ => return Err("incomplete document".to_owned()),
    };
    if anchor != 0 {
        let bytes = payload_bytes(&value);
        charge_alias_expansion(expansion_nodes, count, ALIAS_EXPANSION_NODE_BUDGET)?;
        charge_alias_expansion(expansion_bytes, bytes, ALIAS_EXPANSION_BYTE_BUDGET)?;
        anchors.insert(anchor, (value.clone(), count, bytes));
    }
    Ok((value, count))
}
fn scalar(value: String, style: TScalarStyle, tag: Option<Tag>) -> Result<JsonValue, String> {
    if style != TScalarStyle::Plain || tag.as_ref().is_some_and(|tag| tag.suffix == "str") {
        return Ok(JsonValue::String(value));
    }
    match value.as_str() {
        "" | "~" | "null" | "Null" | "NULL" => return Ok(JsonValue::Null),
        "true" | "True" | "TRUE" => return Ok(JsonValue::Bool(true)),
        "false" | "False" | "FALSE" => return Ok(JsonValue::Bool(false)),
        ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF" | "-.inf" | "-.Inf" | "-.INF"
        | ".nan" | ".NaN" | ".NAN" => return Err("non-finite number".to_owned()),
        _ => {}
    }
    let unsigned = value.trim_start_matches(['+', '-']);
    let (radix, digits) = if let Some(digits) = unsigned.strip_prefix("0x") {
        (16, digits)
    } else if let Some(digits) = unsigned.strip_prefix("0o") {
        (8, digits)
    } else {
        (10, unsigned)
    };
    if !digits.is_empty() && digits.chars().all(|c| c.is_digit(radix)) {
        let magnitude = u64::from_str_radix(digits, radix).map_err(|_| "number out of range")?;
        let number = if value.starts_with('-') {
            if magnitude == (i64::MAX as u64) + 1 {
                JsonNumber::from_i64(i64::MIN)
            } else {
                JsonNumber::from_i64(-i64::try_from(magnitude).map_err(|_| "number out of range")?)
            }
        } else {
            JsonNumber::from_u64(magnitude)
        };
        return Ok(JsonValue::Number(number));
    }
    if (value.contains('.') || value.contains('e') || value.contains('E'))
        && let Ok(number) = value.parse::<f64>()
    {
        if !number.is_finite() {
            return Err("non-finite number".to_owned());
        }
        return Ok(JsonValue::Number(JsonNumber::Float(number)));
    }
    Ok(JsonValue::String(value))
}
