use crate::structured_cli::{EventMap, JsonMap, ParseMode, normalize_json_map};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn invalid(field: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("invalid {field}"),
        details: Default::default(),
    }
}

struct AdapterFlags {
    model_flag: &'static str,
    effort_flag: &'static str,
}

fn adapter_flags(kind: &str) -> Option<AdapterFlags> {
    match kind {
        "pi" => Some(AdapterFlags {
            model_flag: "--model",
            effort_flag: "--thinking",
        }),
        _ => None,
    }
}

pub(crate) fn unfilled_placeholder(value: &str) -> Option<String> {
    for (start, _) in value.match_indices("__") {
        if let Some(end) = value[start + 2..].find("__") {
            let name = &value[start..start + end + 4];
            let inner = &name[2..name.len() - 2];
            if !inner.is_empty()
                && inner
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
            {
                return Some(name.to_owned());
            }
        }
    }
    None
}

fn refused_placeholder(field: &str, value: &str) -> Result<(), WeftonError> {
    if unfilled_placeholder(value).is_some() {
        return Err(invalid(&format!("{field} placeholder")));
    }
    Ok(())
}

pub(crate) fn model_effort_flags(
    manifest: &JsonValue,
    options: &crate::session_oneshot::OneShotSessionOptions,
) -> Result<Vec<String>, WeftonError> {
    let JsonValue::Object(fields) = manifest else {
        return Err(invalid("manifest"));
    };
    let table = match fields.get("adapter") {
        None => None,
        Some(JsonValue::String(kind)) => {
            Some(adapter_flags(kind).ok_or_else(|| invalid("model_flags"))?)
        }
        Some(_) => return Err(invalid("model_flags")),
    };
    let mut placed = Vec::new();
    for (option_field, option, legacy_field, table_flag) in [
        (
            "model",
            &options.model,
            "model_flag",
            table.as_ref().map(|flags| flags.model_flag),
        ),
        (
            "effort",
            &options.effort,
            "effort_flag",
            table.as_ref().map(|flags| flags.effort_flag),
        ),
    ] {
        if let Some(value) = option {
            refused_placeholder(option_field, value)?;
            let flag = match fields.get(legacy_field) {
                Some(JsonValue::String(flag)) => flag.clone(),
                Some(_) => return Err(invalid(legacy_field)),
                None => match table_flag {
                    Some(flag) => flag.to_owned(),
                    None => return Err(invalid(legacy_field)),
                },
            };
            refused_placeholder(legacy_field, &flag)?;
            placed.push(flag);
            placed.push(value.clone());
        }
    }
    Ok(placed)
}

pub(crate) enum NestedOutputMap {
    Events(EventMap),
    Json(JsonMap),
}

pub(crate) fn output_descriptor(
    manifest: &JsonValue,
) -> Result<Option<NestedOutputMap>, WeftonError> {
    let JsonValue::Object(fields) = manifest else {
        return Err(invalid("manifest"));
    };
    let Some(output) = fields.get("output") else {
        return Ok(None);
    };
    let JsonValue::Object(block) = output else {
        return Err(invalid("output"));
    };
    if !matches!(block.get("format"), Some(JsonValue::String(format))
        if ["text", "json", "jsonl", "events"].contains(&format.as_str()))
    {
        return Err(invalid("output"));
    }
    let event_map = block.get("event_map");
    let json_map = block.get("json_map");
    if event_map.is_none() && json_map.is_none() {
        return Ok(None);
    }
    const ALLOWED: [&str; 3] = ["format", "event_map", "json_map"];
    if block.keys().any(|key| !ALLOWED.contains(&key.as_str())) {
        return Err(invalid("output"));
    }
    match (
        crate::session_oneshot::parse_of_output(output),
        event_map,
        json_map,
    ) {
        (ParseMode::Events, Some(map), None) => {
            normalize_event_map(map).map(|map| Some(NestedOutputMap::Events(map)))
        }
        (ParseMode::Json, None, Some(map)) => normalize_json_map(map)
            .map(|map| Some(NestedOutputMap::Json(map)))
            .map_err(|_| invalid("output")),
        _ => Err(invalid("output")),
    }
}

fn normalize_event_map(map: &JsonValue) -> Result<EventMap, WeftonError> {
    let JsonValue::Object(fields) = map else {
        return Err(invalid("output"));
    };
    const STRINGS: [&str; 8] = [
        "event_type_field",
        "result_event",
        "text_event",
        "error_event",
        "fallback_type_field",
        "content_field",
        "result_text_field",
        "error_message_field",
    ];
    const ALLOWED: [&str; 10] = [
        "event_type_field",
        "result_event",
        "text_event",
        "error_event",
        "fallback_type_field",
        "content_field",
        "session_fields",
        "result_text_field",
        "error_message_field",
        "ignore_parent_tool_call_id",
    ];
    if fields.keys().any(|key| !ALLOWED.contains(&key.as_str())) {
        return Err(invalid("output"));
    }
    let named = |name: &str| -> Result<Option<String>, WeftonError> {
        match fields.get(name) {
            None => Ok(None),
            Some(JsonValue::String(value)) => Ok(Some(value.clone())),
            Some(_) => Err(invalid("output")),
        }
    };
    let mut strings = std::collections::BTreeMap::new();
    for name in STRINGS {
        if let Some(value) = named(name)? {
            strings.insert(name, value);
        }
    }
    let session_fields = match fields.get("session_fields") {
        None => Vec::new(),
        Some(JsonValue::Array(items)) => items
            .iter()
            .map(|item| match item {
                JsonValue::String(field) => Ok(field.clone()),
                _ => Err(invalid("output")),
            })
            .collect::<Result<Vec<String>, WeftonError>>()?,
        Some(_) => return Err(invalid("output")),
    };
    let ignore_parent_tool_call_id = match fields.get("ignore_parent_tool_call_id") {
        None => false,
        Some(JsonValue::Bool(flag)) => *flag,
        Some(_) => return Err(invalid("output")),
    };
    let mut take = |name: &str| strings.remove(name);
    Ok(EventMap {
        event_type_field: take("event_type_field"),
        result_event: take("result_event"),
        text_event: take("text_event"),
        error_event: take("error_event"),
        fallback_type_field: take("fallback_type_field"),
        content_field: take("content_field"),

        content_candidates: Vec::new(),
        session_fields,
        result_text_field: take("result_text_field"),
        error_message_field: take("error_message_field"),
        ignore_parent_tool_call_id,
        append_text_deltas: false,
    })
}
