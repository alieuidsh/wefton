use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_state_ports::store::{StorePort, StoredRecord, project_command};
type Fields = BTreeMap<String, JsonValue>;
pub const FIELD: &str = "reviewRecordFailure";
pub fn is_data_error(error: &WeftonError) -> bool {
    error.code == wefton_foundation::core_error::ErrorCode::InvalidInput
        && matches!(error.details.get("reason"), Some(JsonValue::String(reason))
            if reason == "invalid_finding" || reason.starts_with("invalid_finding_"))
}

pub fn key(input: &str) -> String {
    wefton_foundation::sha256_hex(input.as_bytes())
}
pub fn parts_key(fields: &Fields) -> String {
    let revision = fields.get("reportRevision");
    let parts = fields.get("reviewPartVerdicts");
    key(&format!("{revision:?}:{parts:?}"))
}

pub fn current(fields: &Fields) -> Option<&Fields> {
    let JsonValue::Object(failure) = fields.get(FIELD)? else {
        return None;
    };
    (failure.get("parts") == Some(&JsonValue::String(parts_key(fields)))).then_some(failure)
}
pub fn blocked<'a>(fields: &'a Fields, input: &str) -> Option<&'a str> {
    let failure = current(fields)?;
    let JsonValue::String(reason) = failure.get("reason")? else {
        return None;
    };
    (failure.get("input") == Some(&JsonValue::String(input.into()))).then_some(reason.as_str())
}

pub fn remember(
    store: &dyn StorePort,
    (project, observed): (&str, &StoredRecord),
    (input, reviewer, reason): (&str, &str, &str),
) -> Result<(), WeftonError> {
    // Compare evidence under the lock: unchanged data errors must wait for correction.
    project_command(store, project, false, || {
        store
            .update("tasks", &observed.id, None, &mut |row| {
                if parts_key(&row.fields) != parts_key(&observed.fields) {
                    return Ok(None);
                }
                let failure = [("input", input), ("reviewer", reviewer), ("reason", reason)]
                    .into_iter()
                    .map(|(k, v)| (k.into(), JsonValue::String(v.into())))
                    .chain([("parts".into(), JsonValue::String(parts_key(&row.fields)))])
                    .collect();
                row.fields.insert(FIELD.into(), JsonValue::Object(failure));
                Ok(None)
            })
            .map(|_| ())
    })
}
