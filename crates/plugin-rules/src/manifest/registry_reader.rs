use super::{ManifestFormat, RuntimeRegistry, parse_manifest_text};
use std::collections::{BTreeMap, BTreeSet};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn error(reason: &str, message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_owned(),
        details: BTreeMap::from([(
            "reason".to_owned(),
            JsonValue::String(format!("registry_{reason}")),
        )]),
    }
}

fn refusal(reason: &str) -> WeftonError {
    let message = match reason {
        "too_large" => "Embedded asset exceeds 262144 bytes.",
        "bad_json" => "Embedded asset is not valid JSON.",
        "wrong_root" => "Embedded asset root must be an object.",
        "unknown_key" => "Embedded asset contains an unknown key.",
        "missing_field" => "Embedded asset is missing a required field.",
        "wrong_type" => "Embedded asset field has the wrong type.",
        "invalid_value" => "Embedded asset field has an invalid value.",
        "duplicate_id" => "Embedded asset contains a duplicate identity.",
        _ => "Embedded asset field has an invalid value.",
    };
    error(reason, message)
}

fn object(value: &JsonValue) -> Result<&BTreeMap<String, JsonValue>, WeftonError> {
    match value {
        JsonValue::Object(fields) => Ok(fields),
        _ => Err(refusal("wrong_type")),
    }
}

fn required<'a>(
    fields: &'a BTreeMap<String, JsonValue>,
    key: &str,
) -> Result<&'a JsonValue, WeftonError> {
    fields.get(key).ok_or_else(|| refusal("missing_field"))
}

fn string(value: &JsonValue) -> Result<&str, WeftonError> {
    match value {
        JsonValue::String(value) => Ok(value),
        _ => Err(refusal("wrong_type")),
    }
}

fn valid_id(id: &str) -> bool {
    let mut parts = id.split('.');
    let valid_part = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    matches!((parts.next(), parts.next(), parts.next()), (Some(a), Some(b), None)
        if valid_part(a) && valid_part(b))
}

/// Reviewer (read-only) args must not select a planning mode: a reviewer
/// started in planning mode only writes a plan and returns no verdict.
/// Read-only is enforced by the mount, not by the mode.
fn planning_mode(args: &[JsonValue]) -> bool {
    let words: Vec<&str> = args
        .iter()
        .filter_map(|arg| match arg {
            JsonValue::String(word) => Some(word.as_str()),
            _ => None,
        })
        .collect();
    words.iter().enumerate().any(|(index, word)| {
        let mode = if *word == "--mode" {
            words.get(index + 1).copied()
        } else {
            word.strip_prefix("--mode=")
        };
        matches!(mode, Some(value) if value.eq_ignore_ascii_case("plan") || value.eq_ignore_ascii_case("planning"))
    })
}

fn check_reviewer_args(fields: &BTreeMap<String, JsonValue>) -> Result<(), WeftonError> {
    let bad = || {
        error(
            "reviewer_planning_mode",
            "Reviewer args select a planning mode / 審查員參數選擇規劃模式",
        )
    };
    let spec = object(required(fields, "spec")?)?;
    let mut arg_sets: Vec<&JsonValue> = Vec::new();
    if let Some(transport) = spec.get("transport") {
        if let Ok(transport) = object(transport) {
            if let Some(args) = transport.get("args") {
                arg_sets.push(args);
            }
            if let Some(continuity) = transport.get("continuity") {
                if let Ok(continuity) = object(continuity) {
                    if let Some(args) = continuity.get("args") {
                        arg_sets.push(args);
                    }
                } else {
                    return Err(refusal("wrong_type"));
                }
            }
        } else {
            return Err(refusal("wrong_type"));
        }
    }
    if let Some(args) = spec.get("argv_template") {
        arg_sets.push(args);
    }
    if let Some(args) = fields.get("argv_template") {
        arg_sets.push(args);
    }
    for args in arg_sets {
        let JsonValue::Array(words) = args else {
            return Err(refusal("wrong_type"));
        };
        if planning_mode(words) {
            return Err(bad());
        }
    }
    Ok(())
}

fn row_id(value: &JsonValue) -> Result<&str, WeftonError> {
    let fields = object(value)?;
    for key in ["kind", "metadata", "spec"] {
        required(fields, key)?;
    }
    if string(required(fields, "kind")?)? != "AgentRuntimePlugin" {
        return Err(refusal("invalid_value"));
    }
    let metadata = object(required(fields, "metadata")?)?;
    let id = string(required(metadata, "id")?)?;
    if !valid_id(id) {
        return Err(refusal("invalid_value"));
    }
    object(required(fields, "spec")?)?;
    check_reviewer_args(fields)?;
    Ok(id)
}

pub(super) fn read(text: &str) -> Result<RuntimeRegistry, WeftonError> {
    if text.len() > 262_144 {
        return Err(refusal("too_large"));
    }
    let value = parse_manifest_text(text, ManifestFormat::Json).map_err(|_| refusal("bad_json"))?;
    let JsonValue::Object(mut fields) = value else {
        return Err(refusal("wrong_root"));
    };
    if fields.keys().any(|key| key != "runtimes") {
        return Err(refusal("unknown_key"));
    }
    let Some(runtimes) = fields.remove("runtimes") else {
        return Err(refusal("missing_field"));
    };
    let JsonValue::Array(runtimes) = runtimes else {
        return Err(refusal("wrong_type"));
    };
    let mut ids = Vec::new();
    for row in &runtimes {
        ids.push(row_id(row)?);
    }
    let mut unique = BTreeSet::new();
    for id in ids {
        if !unique.insert(id) {
            return Err(refusal("duplicate_id"));
        }
    }
    Ok(RuntimeRegistry { runtimes })
}

pub(super) fn read_embedded(text: &str) -> Result<RuntimeRegistry, WeftonError> {
    let mut registry = read(text)?;
    for row in &mut registry.runtimes {
        let Some(model) = wefton_contracts::runtime_start::record(row_id(row)?)
            .and_then(|record| record.get("model"))
        else {
            continue;
        };
        let JsonValue::Object(fields) = row else {
            return Err(refusal("wrong_type"));
        };
        let Some(JsonValue::Object(spec)) = fields.get_mut("spec") else {
            return Err(refusal("wrong_type"));
        };
        spec.insert("model".into(), super::text::from_json(model.clone()));
    }
    Ok(registry)
}
