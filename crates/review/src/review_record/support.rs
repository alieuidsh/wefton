use std::collections::BTreeMap;
use std::time::SystemTime;

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord};

pub(crate) const TASKS: &str = "tasks";
pub(crate) const MESSAGES: &str = "messages";

pub(crate) fn iso_time(at: SystemTime) -> Option<String> {
    let millis = i64::try_from(at.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_millis()).ok()?;
    let days = millis.div_euclid(86_400_000);
    let rest = millis.rem_euclid(86_400_000);
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_part = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_part + 2) / 5 + 1;
    let month = if month_part < 10 {
        month_part + 3
    } else {
        month_part - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    if !(0..=9999).contains(&year) {
        return None;
    }
    Some(format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3_600_000,
        rest / 60_000 % 60,
        rest / 1000 % 60,
        rest % 1000
    ))
}

pub(crate) fn refuse(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_foundation::core_error::wefton_error(
        code,
        message,
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

pub(crate) fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

pub(crate) fn unsigned(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

pub(crate) fn str_of(fields: &BTreeMap<String, JsonValue>, key: &str) -> String {
    match fields.get(key) {
        Some(JsonValue::String(value)) => value.clone(),
        _ => String::new(),
    }
}

pub(crate) fn as_u64(value: &JsonValue) -> Option<u64> {
    match value {
        JsonValue::Number(JsonNumber::Unsigned(n)) => Some(*n),
        JsonValue::Number(JsonNumber::Signed(n)) => u64::try_from(*n).ok(),
        _ => None,
    }
}

pub(crate) fn u64_of(fields: &BTreeMap<String, JsonValue>, key: &str, default: u64) -> u64 {
    fields.get(key).and_then(as_u64).unwrap_or(default)
}

pub(crate) fn as_object(value: &JsonValue) -> Option<&BTreeMap<String, JsonValue>> {
    match value {
        JsonValue::Object(map) => Some(map),
        _ => None,
    }
}

pub(crate) fn record_json(record: &StoredRecord) -> JsonValue {
    let mut map = record.fields.clone();
    map.insert("id".to_string(), text(&record.id));
    JsonValue::Object(map)
}

pub(crate) struct Queued<'a> {
    pub(crate) project_id: &'a str,
    pub(crate) from: &'a str,
    pub(crate) to: &'a str,
    pub(crate) kind: &'a str,
    pub(crate) body: BTreeMap<String, JsonValue>,
    pub(crate) key: &'a str,
    pub(crate) task_id: &'a str,
    pub(crate) now: SystemTime,
}

pub(crate) fn queue_message(
    store: &dyn StorePort,
    queued: Queued<'_>,
) -> Result<String, WeftonError> {
    // Both callers already hold the project lock. Use the ordinary send
    // counter here without acquiring that lock a second time.
    const COUNTERS: &str = "message-sequences";
    use wefton_messages::msg_send::message_sequence;
    if let Some(found) = store
        .find_by_fields(
            MESSAGES,
            &[
                ("project_id", queued.project_id),
                ("idempotency_key", queued.key),
            ],
        )?
        .first()
    {
        return Ok(found.id.clone());
    }
    let counter = store.get(COUNTERS, queued.project_id)?;
    let previous = if let Some(counter) = &counter {
        message_sequence(counter)
    } else {
        let wefton_state_ports::store::Bounded::Complete(rows) = store.list_bounded(
            MESSAGES,
            &|row| str_of(&row.fields, "project_id") == queued.project_id,
            50_000,
            50_000,
        )?
        else {
            return Err(refuse(
                ErrorCode::Conflict,
                "Too many messages to initialize the sequence / 訊息過多，無法初始化序號",
                "message_sequence_limit",
            ));
        };
        rows.iter().map(message_sequence).max().unwrap_or(0)
    };
    let seq = previous.checked_add(1).ok_or_else(|| {
        refuse(
            ErrorCode::Conflict,
            "message sequence exhausted",
            "message_seq_exhausted",
        )
    })?;
    if let Some(counter) = counter {
        store.update(
            COUNTERS,
            queued.project_id,
            Some(counter.version),
            &mut |current| {
                current.fields.insert("seq".to_string(), unsigned(seq));
                Ok(Some(current.clone()))
            },
        )?;
    } else {
        store.insert(
            COUNTERS,
            &InsertRecord {
                id: queued.project_id.to_string(),
                fields: BTreeMap::from([("seq".to_string(), unsigned(seq))]),
            },
        )?;
    }
    let stamp = iso_time(queued.now).ok_or_else(|| {
        refuse(
            ErrorCode::InvalidInput,
            "clock time is out of range",
            "clock_out_of_range",
        )
    })?;
    let id_value = wefton_foundation::core_ids::new_id("msg")?;
    let message_id = wefton_foundation::core_ids::opaque_id_text(&id_value).to_string();
    let mut fields = BTreeMap::new();
    fields.insert(
        "schema_version".to_string(),
        text(&wefton_contracts::proto_vocab::schema_version()),
    );
    fields.insert("message_id".to_string(), text(&message_id));
    fields.insert("project_id".to_string(), text(queued.project_id));
    fields.insert("from".to_string(), text(queued.from));
    fields.insert("to".to_string(), text(queued.to));
    fields.insert("type".to_string(), text(queued.kind));
    fields.insert("body".to_string(), JsonValue::Object(queued.body));
    fields.insert("idempotency_key".to_string(), text(queued.key));
    fields.insert("task_id".to_string(), text(queued.task_id));
    fields.insert("thread_id".to_string(), JsonValue::Null);
    fields.insert("correlation_id".to_string(), JsonValue::Null);
    fields.insert("priority".to_string(), text("normal"));
    fields.insert("response_required".to_string(), JsonValue::Bool(false));
    fields.insert("contextPolicy".to_string(), JsonValue::Null);
    fields.insert("seq".to_string(), unsigned(seq));
    fields.insert("delivery_state".to_string(), text("QUEUED"));
    fields.insert("queued_at".to_string(), text(&stamp));
    fields.insert("outcome".to_string(), JsonValue::Null);
    store.insert(
        MESSAGES,
        &InsertRecord {
            id: message_id.clone(),
            fields,
        },
    )?;
    Ok(message_id)
}
