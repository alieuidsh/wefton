use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};

use super::policy_error;

type Object = BTreeMap<String, JsonValue>;
type Result<T> = std::result::Result<T, WeftonError>;

pub(super) struct Metadata {
    pub(super) available: Option<bool>,
    pub(super) discovery_source: Option<String>,
    pub(super) raw_ids: Vec<String>,
    pub(super) alias_for: Option<String>,
    pub(super) tier_provenance: Option<JsonValue>,
    pub(super) price_provenance: Option<JsonValue>,
    pub(super) usage_provenance: Option<JsonValue>,
    pub(super) research_state: Option<JsonValue>,
    pub(super) probed_at: Option<u64>,
    pub(super) probed_binary_hash: Option<String>,
    pub(super) probed_sign_in: Option<String>,
}

fn invalid() -> WeftonError {
    policy_error(
        "policy_invalid",
        "policy needs a catalog array and an assignments object",
    )
}

pub(super) fn tier(value: &JsonValue) -> Result<wefton_feature_ports::model_choice::Tier> {
    use wefton_feature_ports::model_choice::Tier;
    match value {
        JsonValue::String(s) if s == "high" => Ok(Tier::High),
        JsonValue::String(s) if s == "mid" => Ok(Tier::Mid),
        JsonValue::String(s) if s == "low" => Ok(Tier::Low),
        _ => super::decode::tier(value),
    }
}

fn json_option(value: Option<&JsonValue>) -> Result<Option<JsonValue>> {
    match value {
        None | Some(JsonValue::Null) => Ok(None),
        Some(value) if wefton_foundation::server_depth::exceeds_json_depth(value, None) => {
            Err(invalid())
        }
        Some(value) => Ok(Some(value.clone())),
    }
}

fn uint32(value: Option<&JsonValue>) -> bool {
    match value {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => u32::try_from(*n).is_ok(),
        Some(JsonValue::Number(JsonNumber::Signed(n))) => u32::try_from(*n).is_ok(),
        _ => false,
    }
}

fn timestamp(value: Option<&JsonValue>) -> bool {
    value.is_some_and(|value| super::decode::time(value).is_ok())
}

fn envelope(value: &JsonValue) -> Result<()> {
    let JsonValue::Object(fields) = value else {
        return Err(invalid());
    };
    let names = ["value", "source_kind", "source_ref", "date", "verified"];
    if fields.len() != names.len() || fields.keys().any(|key| !names.contains(&key.as_str())) {
        return Err(invalid());
    }
    let source = matches!(fields.get("source_kind"), Some(JsonValue::String(s))
        if matches!(s.as_str(), "shipped" | "researched" | "ledger" | "human"));
    let reference = matches!(fields.get("source_ref"), Some(JsonValue::String(s))
        if !s.trim().is_empty());
    if !fields.contains_key("value")
        || !source
        || !reference
        || !timestamp(fields.get("date"))
        || !matches!(fields.get("verified"), Some(JsonValue::Bool(_)))
    {
        return Err(invalid());
    }
    Ok(())
}

fn provenance(value: Option<&JsonValue>) -> Result<Option<JsonValue>> {
    let Some(value) = json_option(value)? else {
        return Ok(None);
    };
    envelope(&value)?;
    Ok(Some(value))
}

fn price_provenance(value: Option<&JsonValue>) -> Result<Option<JsonValue>> {
    let Some(value) = json_option(value)? else {
        return Ok(None);
    };
    let JsonValue::Object(fields) = &value else {
        return Err(invalid());
    };
    let names = ["input_price", "output_price", "currency"];
    if fields.len() != names.len() || fields.keys().any(|key| !names.contains(&key.as_str())) {
        return Err(invalid());
    }
    envelope(fields.get("input_price").ok_or_else(invalid)?)?;
    envelope(fields.get("output_price").ok_or_else(invalid)?)?;
    if !matches!(fields.get("currency"), Some(JsonValue::String(_))) {
        return Err(invalid());
    }
    Ok(Some(value))
}

fn research(value: Option<&JsonValue>) -> Result<Option<JsonValue>> {
    let Some(value) = json_option(value)? else {
        return Ok(None);
    };
    let JsonValue::Object(fields) = &value else {
        return Err(invalid());
    };
    let names = [
        "version",
        "task_id",
        "status",
        "started_at",
        "deadline",
        "max_calls",
        "calls_used",
        "proposal_ref",
        "notice_key",
    ];
    if fields.len() != names.len() || fields.keys().any(|key| !names.contains(&key.as_str())) {
        return Err(invalid());
    }
    let version = matches!(
        fields.get("version"),
        Some(JsonValue::Number(JsonNumber::Unsigned(1)))
            | Some(JsonValue::Number(JsonNumber::Signed(1)))
    );
    let status = matches!(fields.get("status"), Some(JsonValue::String(s))
        if matches!(s.as_str(), "pending" | "running" | "complete" | "failed"));
    let text = |key: &str| matches!(fields.get(key), Some(JsonValue::String(_)));
    let nullable_text = |key: &str| {
        matches!(
            fields.get(key),
            Some(JsonValue::String(_)) | Some(JsonValue::Null)
        )
    };
    if !version
        || !status
        || !text("task_id")
        || !timestamp(fields.get("started_at"))
        || !timestamp(fields.get("deadline"))
        || !uint32(fields.get("max_calls"))
        || !uint32(fields.get("calls_used"))
        || !nullable_text("proposal_ref")
        || !nullable_text("notice_key")
    {
        return Err(invalid());
    }
    Ok(Some(value))
}

pub(super) fn decode(row: &Object) -> Result<Metadata> {
    let available = match row.get("available") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::Bool(value)) => Some(*value),
        _ => return Err(invalid()),
    };
    let discovery_source = match row.get("discovery_source") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => return Err(invalid()),
    };
    let raw_ids = match row.get("raw_ids") {
        None => Vec::new(),
        Some(JsonValue::Array(values)) => values
            .iter()
            .map(|value| match value {
                JsonValue::String(value) => Ok(value.clone()),
                _ => Err(invalid()),
            })
            .collect::<Result<Vec<_>>>()?,
        _ => return Err(invalid()),
    };
    let alias_for = match row.get("aliasFor") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(value)) if !value.trim().is_empty() => Some(value.clone()),
        _ => return Err(invalid()),
    };
    let probed_at = match row.get("probed_at") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
        Some(JsonValue::Number(JsonNumber::Signed(n))) if *n >= 0 => Some(*n as u64),
        _ => return Err(invalid()),
    };
    let probed_binary_hash = match row.get("binary_hash") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => return Err(invalid()),
    };
    let probed_sign_in = match row.get("sign_in_hash") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => return Err(invalid()),
    };
    Ok(Metadata {
        available,
        discovery_source,
        raw_ids,
        alias_for,
        tier_provenance: provenance(row.get("tier_provenance"))?,
        price_provenance: price_provenance(row.get("price_provenance"))?,
        usage_provenance: provenance(row.get("usage_provenance"))?,
        research_state: research(row.get("research_state"))?,
        probed_at,
        probed_binary_hash,
        probed_sign_in,
    })
}
