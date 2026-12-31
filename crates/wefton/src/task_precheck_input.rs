use super::*;
pub(super) struct ParsedPrecheckJson {
    pub(super) task: String,
    pub(super) project: Option<String>,
    pub(super) actor: Option<String>,
    pub(super) tip: Option<String>,
    pub(super) version: Option<u64>,
    pub(super) key: Option<String>,
    pub(super) payload_digest: String,
}

pub(super) fn parse_precheck_json(bytes: &[u8]) -> Result<ParsedPrecheckJson, WeftonError> {
    let text = std::str::from_utf8(bytes).map_err(|_| {
        invalid_reason(
            "invalid_json_encoding",
            "precheck JSON payload must be valid UTF-8 / 前置檢查 JSON 負載必須為有效的 UTF-8",
        )
    })?;
    let parsed = wefton_storage::st_state_files::parse_json_text(text).map_err(|_| {
        invalid_reason(
            "invalid_json_payload",
            "precheck payload must be a valid JSON object / 前置檢查負載必須為有效的 JSON 物件",
        )
    })?;
    let JsonValue::Object(ref map) = parsed else {
        return Err(invalid_reason(
            "invalid_json_payload",
            "precheck payload must be a JSON object / 前置檢查負載必須為 JSON 物件",
        ));
    };
    const ALLOWED_KEYS: &[&str] = &["v", "task", "tip", "version", "key", "project", "actor"];
    for key in map.keys() {
        if !ALLOWED_KEYS.contains(&key.as_str()) {
            return Err(invalid_reason(
                "unknown_json_field",
                &format!("Unknown precheck JSON field `{key}` / 未知的前置檢查 JSON 欄位 `{key}`"),
            ));
        }
    }
    let v = match map.get("v") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
        Some(JsonValue::Number(JsonNumber::Signed(n))) if *n >= 0 => Some(*n as u64),
        _ => None,
    };
    if v != Some(1) {
        return Err(invalid_reason(
            "unsupported_schema_version",
            "precheck JSON field `v` must equal 1 / 前置檢查 JSON 欄位 `v` 必須為 1",
        ));
    }
    let task = match map.get("task") {
        Some(JsonValue::String(s)) if !s.trim().is_empty() && !s.chars().any(char::is_control) => {
            s.clone()
        }
        _ => {
            return Err(invalid_reason(
                "missing_task_id",
                "precheck JSON field `task` must be a non-empty string / 前置檢查 JSON 欄位 `task` 必須為非空字串",
            ));
        }
    };
    let optional_str = |field: &str| -> Result<Option<String>, WeftonError> {
        match map.get(field) {
            None | Some(JsonValue::Null) => Ok(None),
            Some(JsonValue::String(s)) if !s.is_empty() && !s.chars().any(char::is_control) => {
                Ok(Some(s.clone()))
            }
            _ => Err(invalid_reason(
                "invalid_json_field",
                &format!(
                    "precheck JSON field `{field}` must be a non-empty string / 前置檢查 JSON 欄位 `{field}` 必須為非空字串"
                ),
            )),
        }
    };
    let tip = optional_str("tip")?;
    let key = optional_str("key")?;
    if key.as_ref().is_some_and(|k| k.len() > 128) {
        return Err(invalid_reason(
            "invalid_idempotency_key",
            "precheck key exceeds 128 characters / 冪等鍵長度不可超過 128 字元",
        ));
    }
    let project = optional_str("project")?;
    let actor = optional_str("actor")?;
    let version = match map.get("version") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) if *n > 0 => Some(*n),
        Some(JsonValue::Number(JsonNumber::Signed(n))) if *n > 0 => Some(*n as u64),
        _ => {
            return Err(invalid_reason(
                "invalid_version",
                "precheck JSON field `version` must be a positive integer / 前置檢查 JSON 欄位 `version` 必須為正整數",
            ));
        }
    };
    let payload_digest = wefton_review::check_plan::json_sha256(&parsed);
    Ok(ParsedPrecheckJson {
        task,
        project,
        actor,
        tip,
        version,
        key,
        payload_digest,
    })
}
