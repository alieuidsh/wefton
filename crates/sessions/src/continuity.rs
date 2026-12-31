use std::collections::BTreeMap;
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};
use wefton_execution_ports::transport::RuntimeWriteAccess;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeIdentityField {
    Transport,
    PluginVersion,
    Model,
    Effort,
    WriteAccess,
    Cwd,
}

#[derive(Clone, PartialEq, Eq)]
pub struct RuntimeSessionRecord {
    pub transport: String,
    pub runtime_session_id: String,
    pub plugin_version: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub write_access: wefton_execution_ports::transport::RuntimeWriteAccess,
    pub cwd: std::path::PathBuf,
    pub instructions_digest: String,
    pub role_prompt_sent: bool,
    pub updated_at: String,
}

impl std::fmt::Debug for RuntimeSessionRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeSessionRecord")
            .field("transport", &self.transport)
            .field("runtime_session_id", &format_args!("<redacted>"))
            .field("plugin_version", &self.plugin_version)
            .field("model", &self.model)
            .field("effort", &self.effort)
            .field("write_access", &self.write_access)
            .field("cwd", &self.cwd)
            .field("instructions_digest", &self.instructions_digest)
            .field("role_prompt_sent", &self.role_prompt_sent)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSessionExpected {
    pub transport: String,
    pub plugin_version: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub write_access: wefton_execution_ports::transport::RuntimeWriteAccess,
    pub cwd: std::path::PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContinuityReason {
    NoRecord,
    Expired,
    FieldMismatch(crate::continuity::RuntimeIdentityField),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeComparison {
    pub ok: bool,
    pub reason: Option<crate::continuity::ContinuityReason>,
}

const RECORD_EXPIRY_MS: u64 = 7 * 24 * 60 * 60 * 1000;
fn system_time_ms(time: std::time::SystemTime) -> Option<u64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as u64)
}

fn parse_timestamp_part(text: &str, width: usize) -> Option<i64> {
    if text.len() != width || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

pub(crate) fn parse_updated_at_ms(text: &str) -> Option<u64> {
    let (date, time) = text.trim().split_once('T')?;
    let mut date_parts = date.split('-');
    let year = parse_timestamp_part(date_parts.next()?, 4)?;
    let month = parse_timestamp_part(date_parts.next()?, 2)?;
    let day = parse_timestamp_part(date_parts.next()?, 2)?;
    if date_parts.next().is_some() || !(1970..=9999).contains(&year) {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if !(1..=days_in_month).contains(&day) {
        return None;
    }
    let time = time.strip_suffix('Z')?;
    let (time, millis) = match time.split_once('.') {
        Some((base, fraction)) => (base, parse_timestamp_part(fraction, 3)?),
        None => (time, 0),
    };
    let mut time_parts = time.split(':');
    let hour = parse_timestamp_part(time_parts.next()?, 2)?;
    let minute = parse_timestamp_part(time_parts.next()?, 2)?;
    let second = parse_timestamp_part(time_parts.next()?, 2)?;
    if time_parts.next().is_some() || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let days = unix_days_from_civil(year, month, day)?;
    let seconds = days
        .checked_mul(86_400)?
        .checked_add(hour.checked_mul(3_600)?)?
        .checked_add(minute.checked_mul(60)?)?
        .checked_add(second)?;
    u64::try_from(seconds)
        .ok()?
        .checked_mul(1_000)?
        .checked_add(u64::try_from(millis).ok()?)
}

fn unix_days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
    let y = if month <= 2 {
        year.checked_sub(1)?
    } else {
        year
    };
    let era = y / 400;
    let yoe = y.checked_sub(era.checked_mul(400)?)?;
    let shifted_month = if month > 2 {
        month.checked_sub(3)?
    } else {
        month.checked_add(9)?
    };
    let doy = 153_i64
        .checked_mul(shifted_month)?
        .checked_add(2)?
        .checked_div(5)?
        .checked_add(day)?
        .checked_sub(1)?;
    let doe = yoe
        .checked_mul(365)?
        .checked_add(yoe / 4)?
        .checked_sub(yoe / 100)?
        .checked_add(doy)?;
    era.checked_mul(146_097)?
        .checked_add(doe)?
        .checked_sub(719_468)
}

fn is_viable_record(record: &RuntimeSessionRecord) -> bool {
    !record.runtime_session_id.is_empty()
}

fn fields_match(
    record: &RuntimeSessionRecord,
    expected: &RuntimeSessionExpected,
    field: &RuntimeIdentityField,
) -> bool {
    match field {
        RuntimeIdentityField::Transport => record.transport == expected.transport,
        RuntimeIdentityField::PluginVersion => record.plugin_version == expected.plugin_version,
        RuntimeIdentityField::Model => record.model == expected.model,
        RuntimeIdentityField::Effort => record.effort == expected.effort,
        RuntimeIdentityField::WriteAccess => record.write_access == expected.write_access,
        RuntimeIdentityField::Cwd => record.cwd == expected.cwd,
    }
}

pub fn compare(
    record: Option<&crate::continuity::RuntimeSessionRecord>,
    expected: &crate::continuity::RuntimeSessionExpected,
    now: std::time::SystemTime,
) -> crate::continuity::RuntimeComparison {
    let Some(record) = record else {
        return RuntimeComparison {
            ok: false,
            reason: Some(ContinuityReason::NoRecord),
        };
    };
    if !is_viable_record(record) {
        return RuntimeComparison {
            ok: false,
            reason: Some(ContinuityReason::NoRecord),
        };
    }
    if is_expired(record, now) {
        return RuntimeComparison {
            ok: false,
            reason: Some(ContinuityReason::Expired),
        };
    }
    for field in match_fields() {
        if !fields_match(record, expected, &field) {
            return RuntimeComparison {
                ok: false,
                reason: Some(ContinuityReason::FieldMismatch(field)),
            };
        }
    }
    RuntimeComparison {
        ok: true,
        reason: None,
    }
}

pub fn is_expired(
    record: &crate::continuity::RuntimeSessionRecord,
    now: std::time::SystemTime,
) -> bool {
    let Some(updated) = parse_updated_at_ms(&record.updated_at) else {
        return true;
    };
    let Some(now_ms) = system_time_ms(now) else {
        return true;
    };
    now_ms.saturating_sub(updated) > RECORD_EXPIRY_MS
}

pub fn record_expiry_ms() -> u64 {
    RECORD_EXPIRY_MS
}

pub(crate) const CONTEXT_MESSAGE: &str = "contextMessageId";
pub(crate) const CONTEXT_DECISION: &str = "contextDecision";
pub(crate) const CONVERSATION_SKILLS: &str = "conversationSkillIds";
pub(crate) const PLUGIN_DIGEST: &str = "pluginDigest";

pub(crate) fn matches_plugin_digest(fields: &BTreeMap<String, JsonValue>, digest: &str) -> bool {
    fields
        .get(PLUGIN_DIGEST)
        .is_none_or(|saved| matches!(saved, JsonValue::String(id) if id == digest))
}

pub fn runtime_sessions_collection() -> String {
    wefton_feature_ports::sessions::RUNTIME_SESSIONS.to_owned()
}

pub fn match_fields() -> Vec<crate::continuity::RuntimeIdentityField> {
    vec![
        RuntimeIdentityField::Transport,
        RuntimeIdentityField::PluginVersion,
        RuntimeIdentityField::Model,
        RuntimeIdentityField::Effort,
        RuntimeIdentityField::WriteAccess,
        RuntimeIdentityField::Cwd,
    ]
}

pub fn hash_id(runtime_session_id: &str) -> String {
    let digest = Sha256::digest(runtime_session_id.as_bytes());
    let mut out = String::with_capacity(12);
    for byte in digest.iter().take(6) {
        out.push(hex_char(byte >> 4));
        out.push(hex_char(byte & 0x0f));
    }
    out
}

fn hex_char(nibble: u8) -> char {
    match nibble {
        0..=9 => char::from(b'0' + nibble),
        10..=15 => char::from(b'a' + (nibble - 10)),
        _ => '0',
    }
}

fn write_access_to_json(access: RuntimeWriteAccess) -> JsonValue {
    let text = match access {
        RuntimeWriteAccess::Read => "read",
        RuntimeWriteAccess::Write => "write",
    };
    JsonValue::String(text.to_string())
}

fn write_access_from_json(value: &JsonValue) -> Option<RuntimeWriteAccess> {
    match value {
        JsonValue::String(text) if text == "read" => Some(RuntimeWriteAccess::Read),
        JsonValue::String(text) if text == "write" => Some(RuntimeWriteAccess::Write),
        _ => None,
    }
}

fn optional_string(value: &JsonValue) -> Option<Option<String>> {
    match value {
        JsonValue::Null => Some(None),
        JsonValue::String(text) => Some(Some(text.clone())),
        _ => None,
    }
}

pub(crate) fn record_to_fields(record: &RuntimeSessionRecord) -> BTreeMap<String, JsonValue> {
    let mut fields = BTreeMap::new();
    fields.insert(
        "transport".into(),
        JsonValue::String(record.transport.clone()),
    );
    fields.insert(
        "runtimeSessionId".into(),
        JsonValue::String(record.runtime_session_id.clone()),
    );
    fields.insert(
        "pluginVersion".into(),
        record
            .plugin_version
            .as_ref()
            .map(|s| JsonValue::String(s.clone()))
            .unwrap_or(JsonValue::Null),
    );
    fields.insert(
        "model".into(),
        record
            .model
            .as_ref()
            .map(|s| JsonValue::String(s.clone()))
            .unwrap_or(JsonValue::Null),
    );
    fields.insert(
        "effort".into(),
        record
            .effort
            .as_ref()
            .map(|s| JsonValue::String(s.clone()))
            .unwrap_or(JsonValue::Null),
    );
    fields.insert(
        "writeAccess".into(),
        write_access_to_json(record.write_access.clone()),
    );
    fields.insert(
        "cwd".into(),
        JsonValue::String(record.cwd.to_string_lossy().into_owned()),
    );
    fields.insert(
        "instructionsDigest".into(),
        JsonValue::String(record.instructions_digest.clone()),
    );
    fields.insert(
        "updatedAt".into(),
        JsonValue::String(record.updated_at.clone()),
    );
    fields.insert(
        "rolePromptSent".into(),
        JsonValue::Bool(record.role_prompt_sent),
    );
    fields
}

pub(crate) fn record_from_fields(
    fields: &BTreeMap<String, JsonValue>,
) -> Option<RuntimeSessionRecord> {
    let transport = match fields.get("transport")? {
        JsonValue::String(s) => s.clone(),
        _ => return None,
    };
    let runtime_session_id = match fields.get("runtimeSessionId")? {
        JsonValue::String(s) => s.clone(),
        _ => return None,
    };
    let plugin_version = optional_string(fields.get("pluginVersion")?)?;
    let model = optional_string(fields.get("model")?)?;
    let effort = optional_string(fields.get("effort")?)?;
    let write_access = write_access_from_json(fields.get("writeAccess")?)?;
    let cwd = match fields.get("cwd")? {
        JsonValue::String(s) => std::path::PathBuf::from(s),
        _ => return None,
    };
    let instructions_digest = match fields.get("instructionsDigest")? {
        JsonValue::String(s) => s.clone(),
        _ => return None,
    };
    let updated_at = match fields.get("updatedAt")? {
        JsonValue::String(s) => s.clone(),
        _ => return None,
    };
    Some(RuntimeSessionRecord {
        transport,
        runtime_session_id,
        plugin_version,
        model,
        effort,
        write_access,
        cwd,
        instructions_digest,
        role_prompt_sent: match fields.get("rolePromptSent") {
            None => true,
            Some(JsonValue::Bool(value)) => *value,
            _ => return None,
        },
        updated_at,
    })
}

pub(crate) fn fields_match_record(
    fields: &BTreeMap<String, JsonValue>,
    record: &RuntimeSessionRecord,
) -> bool {
    let mut expected = record_to_fields(record);
    if !fields.contains_key("rolePromptSent") && record.role_prompt_sent {
        expected.remove("rolePromptSent");
    }
    for key in [
        CONTEXT_MESSAGE,
        PLUGIN_DIGEST,
        CONTEXT_DECISION,
        CONVERSATION_SKILLS,
    ] {
        if let Some(value) = fields.get(key) {
            expected.insert(key.into(), value.clone());
        }
    }
    fields == &expected
}

pub fn get(
    store: &dyn wefton_state_ports::store::StorePort,
    agent_id: &str,
) -> Result<
    Option<(crate::continuity::RuntimeSessionRecord, u64)>,
    wefton_foundation::core_error::WeftonError,
> {
    let stored = store.get(&runtime_sessions_collection(), agent_id)?;
    let Some(stored) = stored else {
        return Ok(None);
    };
    let Some(record) = record_from_fields(&stored.fields) else {
        return Ok(None);
    };
    if !is_viable_record(&record) {
        return Ok(None);
    }
    Ok(Some((record, stored.version)))
}

pub fn find_session_owner(
    store: &dyn wefton_state_ports::store::StorePort,
    runtime_session_id: &str,
) -> Result<(String, RuntimeSessionRecord), WeftonError> {
    fn error(code: ErrorCode, reason: &str) -> WeftonError {
        WeftonError {
            code,
            message: "Turn continuity context is unavailable".into(),
            details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
        }
    }
    if runtime_session_id.is_empty() {
        return Err(error(
            ErrorCode::InvalidInput,
            "turn_runtime_session_missing",
        ));
    }
    let rows = store.list(&runtime_sessions_collection(), &|row| {
        matches!(row.fields.get("runtimeSessionId"), Some(JsonValue::String(id)) if id == runtime_session_id)
    })?;
    if rows.is_empty() {
        return Err(error(
            ErrorCode::Unsupported,
            "turn_session_owner_unavailable",
        ));
    }
    if rows.len() != 1 || rows[0].id.is_empty() {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "turn_session_owner_ambiguous",
        ));
    }
    let owner = rows[0].id.clone();
    let Some((record, version)) = get(store, &owner)? else {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "turn_continuity_record_invalid",
        ));
    };
    if version != rows[0].version || record.runtime_session_id != runtime_session_id {
        return Err(error(ErrorCode::Conflict, "turn_continuity_changed"));
    }
    Ok((owner, record))
}

mod mutation;
pub(crate) use mutation::{acquire_project_lock, clear_version, mark_prompt_sent};
pub use mutation::{clear, put};
