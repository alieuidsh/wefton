#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistryConfidence {
    Curated,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryEntry {
    pub runtime_key: String,
    pub canonical_model_id: String,
    pub tier: Option<wefton_feature_ports::model_choice::Tier>,
    pub source_ref: Option<String>,
    pub basis: String,
    pub observed_at: Option<std::time::SystemTime>,
    pub revised_at: std::time::SystemTime,
    pub rule: String,
    pub version: String,
    pub confidence: crate::tier_registry::RegistryConfidence,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierRegistry {
    pub version: u32,
    pub revision: String,
    pub revised_at: std::time::SystemTime,
    pub entries: Vec<crate::tier_registry::RegistryEntry>,
}

pub fn load_registry(
    _bytes: &[u8],
) -> Result<crate::tier_registry::TierRegistry, wefton_foundation::core_error::WeftonError> {
    let text = std::str::from_utf8(_bytes).map_err(|_| error("not_utf8", None))?;
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|_| error("not_json", None))?;
    let root = object(
        &value,
        &["version", "revision", "revised_at", "entries"],
        None,
    )?;
    if root["version"].as_u64() != Some(1) {
        return Err(error(
            if root["version"].is_number() {
                "version"
            } else {
                "shape"
            },
            None,
        ));
    }
    let revision = id(&root["revision"], None)?;
    let revised_at = time(&root["revised_at"], None)?;
    let rows = root["entries"]
        .as_array()
        .ok_or_else(|| error("shape", None))?;
    let mut entries = Vec::new();
    for (index, value) in rows.iter().enumerate() {
        let idx = Some(index);
        let row = object(
            value,
            &[
                "runtime_key",
                "canonical_model_id",
                "tier",
                "source_ref",
                "basis",
                "observed_at",
                "revised_at",
                "rule",
                "version",
                "confidence",
                "reason",
            ],
            idx,
        )?;
        let tier = if row["tier"].is_null() {
            None
        } else {
            let value = wire_string(&row["tier"], idx)?;
            Some(crate::model_policy::decode::tier(&wire(value)).map_err(|_| error("tier", idx))?)
        };
        let confidence = match wire_string(&row["confidence"], idx)? {
            "curated" => RegistryConfidence::Curated,
            "unknown" => RegistryConfidence::Unknown,
            _ => return Err(error("confidence", idx)),
        };
        entries.push(RegistryEntry {
            runtime_key: id(&row["runtime_key"], idx)?,
            canonical_model_id: id(&row["canonical_model_id"], idx)?,
            tier,
            source_ref: optional_id(&row["source_ref"], idx)?,
            basis: wire_string(&row["basis"], idx)?.to_owned(),
            observed_at: if row["observed_at"].is_null() {
                None
            } else {
                Some(time(&row["observed_at"], idx)?)
            },
            revised_at: time(&row["revised_at"], idx)?,
            rule: id(&row["rule"], idx)?,
            version: id(&row["version"], idx)?,
            confidence,
            reason: optional_id(&row["reason"], idx)?,
        });
    }
    let registry = TierRegistry {
        version: 1,
        revision,
        revised_at,
        entries,
    };
    validate_registry(&registry)?;
    Ok(registry)
}

pub fn validate_registry(
    _registry: &crate::tier_registry::TierRegistry,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if _registry.version != 1 {
        return Err(error("version", None));
    }
    let mut seen = std::collections::BTreeSet::new();
    for (index, row) in _registry.entries.iter().enumerate() {
        if !seen.insert((&row.runtime_key, &row.canonical_model_id)) {
            return Err(error("duplicate_key", Some(index)));
        }
        match row.confidence {
            RegistryConfidence::Curated => {
                if row.tier.is_none()
                    || row.source_ref.is_none()
                    || row.observed_at.is_none()
                    || row.reason.is_some()
                {
                    return Err(error("classified_row", Some(index)));
                }
            }
            RegistryConfidence::Unknown => {
                if row.tier.is_some()
                    || row.source_ref.is_some()
                    || row.observed_at.is_some()
                    || row.reason.as_deref() != Some("classification_evidence_missing")
                {
                    return Err(error("unknown_row", Some(index)));
                }
            }
        }
        if row.basis.is_empty() {
            return Err(error("basis", Some(index)));
        }
        if let Some(source) = &row.source_ref
            && let Some((scheme, rest)) = source.split_once("://")
            && (scheme != "https" || !valid_https_authority(rest))
        {
            return Err(error("source_ref", Some(index)));
        }
        if [
            &row.runtime_key,
            &row.canonical_model_id,
            &row.rule,
            &row.version,
        ]
        .into_iter()
        .chain(row.source_ref.iter())
        .chain(row.reason.iter())
        .any(|s| !valid_id(s))
        {
            return Err(error("id", Some(index)));
        }
    }
    if !valid_id(&_registry.revision) {
        return Err(error("id", None));
    }
    Ok(())
}

fn valid_https_authority(rest: &str) -> bool {
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty()
        || authority.contains('@')
        || authority
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let (host, port) = if authority.starts_with('[') {
        let Some(end) = authority.find(']') else {
            return false;
        };
        (&authority[..=end], &authority[end + 1..])
    } else if let Some((host, _)) = authority.split_once(':') {
        (host, &authority[host.len()..])
    } else {
        (authority, "")
    };
    let valid_host = if host.starts_with('[') && host.ends_with(']') {
        let literal = &host[1..host.len() - 1];
        !literal.is_empty() && !literal.contains(['[', ']'])
    } else {
        !host.is_empty() && !host.contains(['[', ']'])
    };
    let valid_port = port.is_empty()
        || port.strip_prefix(':').is_some_and(|digits| {
            !digits.is_empty() && digits.len() <= 5 && digits.bytes().all(|b| b.is_ascii_digit())
        });
    valid_host && valid_port
}

type RegistryError = wefton_foundation::core_error::WeftonError;
fn error(cause: &str, index: Option<usize>) -> RegistryError {
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".into(),
        JsonValue::String("registry_invalid".into()),
    );
    details.insert("cause".into(), JsonValue::String(cause.into()));
    if let Some(index) = index {
        details.insert(
            "index".into(),
            JsonValue::Number(JsonNumber::Unsigned(index as u64)),
        );
    }
    RegistryError {
        code: ErrorCode::InvalidInput,
        message: "model tier registry is invalid".into(),
        details,
    }
}
fn object<'a>(
    value: &'a serde_json::Value,
    keys: &[&str],
    index: Option<usize>,
) -> Result<&'a serde_json::Map<String, serde_json::Value>, RegistryError> {
    let object = value.as_object().ok_or_else(|| error("shape", index))?;
    if object.len() != keys.len() || keys.iter().any(|key| !object.contains_key(*key)) {
        return Err(error("shape", index));
    }
    Ok(object)
}
fn wire_string(value: &serde_json::Value, index: Option<usize>) -> Result<&str, RegistryError> {
    value.as_str().ok_or_else(|| error("shape", index))
}
fn valid_id(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}
fn id(value: &serde_json::Value, index: Option<usize>) -> Result<String, RegistryError> {
    let text = wire_string(value, index)?;
    if !valid_id(text) {
        return Err(error("id", index));
    }
    Ok(text.to_owned())
}
fn optional_id(
    value: &serde_json::Value,
    index: Option<usize>,
) -> Result<Option<String>, RegistryError> {
    if value.is_null() {
        Ok(None)
    } else {
        id(value, index).map(Some)
    }
}
fn wire(value: &str) -> wefton_foundation::core_error::JsonValue {
    wefton_foundation::core_error::JsonValue::String(value.to_owned())
}
fn time(
    value: &serde_json::Value,
    index: Option<usize>,
) -> Result<std::time::SystemTime, RegistryError> {
    let value = wire_string(value, index)?;
    crate::model_policy::decode::time(&wire(value)).map_err(|_| error("time", index))
}
