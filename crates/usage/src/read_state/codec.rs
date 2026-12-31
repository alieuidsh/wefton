use super::*;
use std::time::SystemTime;
use wefton_state_ports::store::StoredRecord;

pub(super) fn time_to_millis(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(span) => span.as_millis().min(i64::MAX as u128) as i64,
        Err(before) => -(before.duration().as_millis().min(i64::MAX as u128) as i64),
    }
}

pub(super) fn millis_to_time(millis: i64) -> SystemTime {
    if millis >= 0 {
        UNIX_EPOCH + Duration::from_millis(millis as u64)
    } else {
        UNIX_EPOCH - Duration::from_millis(millis.unsigned_abs())
    }
}

pub(super) fn field_text(record: &StoredRecord, name: &str) -> Option<String> {
    match record.fields.get(name) {
        Some(JsonValue::String(text)) => Some(text.clone()),
        _ => None,
    }
}

fn corrupt() -> WeftonError {
    port_error(
        ErrorCode::IntegrityFailure,
        "usage read state record is corrupt",
    )
}

fn s(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn os(value: &Option<String>) -> JsonValue {
    match value {
        Some(text) => s(text),
        None => JsonValue::Null,
    }
}

fn u(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn i(value: i64) -> JsonValue {
    JsonValue::Number(JsonNumber::from_i64(value))
}

fn oi(value: Option<i64>) -> JsonValue {
    match value {
        Some(millis) => i(millis),
        None => JsonValue::Null,
    }
}

fn of(value: Option<f64>) -> JsonValue {
    match value {
        Some(percent) => JsonValue::Number(JsonNumber::Float(percent)),
        None => JsonValue::Null,
    }
}

fn b(value: bool) -> JsonValue {
    JsonValue::Bool(value)
}

fn t(value: SystemTime) -> JsonValue {
    i(time_to_millis(value))
}

fn ot(value: Option<SystemTime>) -> JsonValue {
    match value {
        Some(time) => t(time),
        None => JsonValue::Null,
    }
}

fn arr(items: Vec<JsonValue>) -> JsonValue {
    JsonValue::Array(items)
}

fn obj(fields: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        fields
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect(),
    )
}

fn req_map(value: &JsonValue) -> Result<&BTreeMap<String, JsonValue>, WeftonError> {
    match value {
        JsonValue::Object(fields) => Ok(fields),
        _ => Err(corrupt()),
    }
}

fn req_str(map: &BTreeMap<String, JsonValue>, name: &str) -> Result<String, WeftonError> {
    match map.get(name) {
        Some(JsonValue::String(value)) => Ok(value.clone()),
        _ => Err(corrupt()),
    }
}

fn opt_str(map: &BTreeMap<String, JsonValue>, name: &str) -> Result<Option<String>, WeftonError> {
    match map.get(name) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::String(value)) => Ok(Some(value.clone())),
        _ => Err(corrupt()),
    }
}

fn req_u64(map: &BTreeMap<String, JsonValue>, name: &str) -> Result<u64, WeftonError> {
    match map.get(name) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Ok(*value),
        _ => Err(corrupt()),
    }
}

fn req_i64(map: &BTreeMap<String, JsonValue>, name: &str) -> Result<i64, WeftonError> {
    match map.get(name) {
        Some(JsonValue::Number(JsonNumber::Signed(value))) => Ok(*value),
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => {
            i64::try_from(*value).map_err(|_| corrupt())
        }
        _ => Err(corrupt()),
    }
}

fn opt_seq(map: &BTreeMap<String, JsonValue>, name: &str) -> u64 {
    match map.get(name) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
        Some(JsonValue::Number(JsonNumber::Signed(value))) if *value >= 0 => *value as u64,
        _ => 0,
    }
}

fn opt_i64(map: &BTreeMap<String, JsonValue>, name: &str) -> Result<Option<i64>, WeftonError> {
    match map.get(name) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::Number(JsonNumber::Signed(value))) => Ok(Some(*value)),
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => {
            i64::try_from(*value).map(Some).map_err(|_| corrupt())
        }
        _ => Err(corrupt()),
    }
}

fn opt_f64(map: &BTreeMap<String, JsonValue>, name: &str) -> Result<Option<f64>, WeftonError> {
    match map.get(name) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::Number(JsonNumber::Float(value))) => Ok(Some(*value)),
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) if *value <= (1u64 << 53) => {
            Ok(Some(*value as f64))
        }
        Some(JsonValue::Number(JsonNumber::Signed(value)))
            if value.unsigned_abs() <= (1u64 << 53) =>
        {
            Ok(Some(*value as f64))
        }
        _ => Err(corrupt()),
    }
}

fn req_bool(map: &BTreeMap<String, JsonValue>, name: &str) -> Result<bool, WeftonError> {
    match map.get(name) {
        Some(JsonValue::Bool(value)) => Ok(*value),
        _ => Err(corrupt()),
    }
}

fn req_time(map: &BTreeMap<String, JsonValue>, name: &str) -> Result<SystemTime, WeftonError> {
    Ok(millis_to_time(req_i64(map, name)?))
}

fn opt_time(
    map: &BTreeMap<String, JsonValue>,
    name: &str,
) -> Result<Option<SystemTime>, WeftonError> {
    Ok(opt_i64(map, name)?.map(millis_to_time))
}

pub(super) fn decode_binding(record: Option<&StoredRecord>) -> Result<BindingData, WeftonError> {
    let Some(record) = record else {
        return Ok(BindingData::fresh());
    };
    let mut data = BindingData::fresh();
    if let Some(JsonValue::String(project)) = record.fields.get("project_id") {
        data.project_id = project.clone();
    }
    if let Some(JsonValue::String(runtime)) = record.fields.get("runtime_or_route_id") {
        data.runtime_or_route_id = runtime.clone();
    }
    if let Some(JsonValue::String(source)) = record.fields.get("opaque_source_binding") {
        data.opaque_source_binding = source.clone();
    }
    if let Some(JsonValue::Number(JsonNumber::Unsigned(next))) = record.fields.get("next_sequence")
    {
        data.next_sequence = (*next).max(1);
    }
    // Records of an older program without the numbers count as 0.
    data.asked_seq = opt_seq(&record.fields, "asked_seq");
    data.answered_seq = opt_seq(&record.fields, "answered_seq");
    data.failed_seq = opt_seq(&record.fields, "failed_seq");
    data.last_observed_ms = opt_i64(&record.fields, "last_observed_ms")?;
    data.last_turn_ms = opt_i64(&record.fields, "last_turn_ms")?;
    data.whole_asked_ms = opt_i64(&record.fields, "whole_asked_ms")?;
    if let Some(JsonValue::String(mode)) = record.fields.get("pay_as_you_go") {
        data.pay_as_you_go = Some(mode.clone());
    }
    if let Some(JsonValue::Number(JsonNumber::Unsigned(cents))) =
        record.fields.get("pay_as_you_go_used_cents")
    {
        data.pay_as_you_go_used_cents = Some(*cents);
    }
    if let Some(JsonValue::String(attempt)) = record.fields.get("pay_as_you_go_attempt") {
        data.pay_as_you_go_attempt = Some(attempt.clone());
    }
    if let Some(JsonValue::Array(pools)) = record.fields.get("unreadable") {
        data.unreadable = pools
            .iter()
            .filter_map(|pool| match pool {
                JsonValue::String(pool) => Some(pool.clone()),
                _ => None,
            })
            .collect();
    }
    data.unlimited = matches!(record.fields.get("unlimited"), Some(JsonValue::Bool(true)));
    if let Some(JsonValue::Array(blocking)) = record.fields.get("unknown_blocking") {
        for entry in blocking {
            match entry {
                JsonValue::String(window) => data.unknown_blocking.push(window.clone()),
                _ => return Err(corrupt()),
            }
        }
    }
    for list in ["readings", "last_good"] {
        if let Some(JsonValue::Array(entries)) = record.fields.get(list) {
            for entry in entries {
                let reading = decode_reading(entry)?;
                if list == "readings" {
                    data.readings.push(reading);
                } else {
                    data.last_good.push(reading);
                }
            }
        }
    }
    if let Some(JsonValue::Array(entries)) = record.fields.get("attempts") {
        for entry in entries {
            data.attempts.push(decode_attempt(entry)?);
        }
    }
    if let Some(health) = record.fields.get("health")
        && !matches!(health, JsonValue::Null)
    {
        data.health = Some(decode_health(health)?);
    }
    if let Some(JsonValue::Object(history)) = record.fields.get("history") {
        for (key, samples) in history {
            let JsonValue::Array(samples) = samples else {
                return Err(corrupt());
            };
            let mut decoded: Vec<rec::QuotaReading> = Vec::new();
            for entry in samples {
                decoded.push(decode_reading(entry)?);
            }
            data.history.insert(key.clone(), decoded);
        }
    }
    Ok(data)
}

fn decode_attempt(value: &JsonValue) -> Result<rec::ReadAttempt, WeftonError> {
    let fields = req_map(value)?;
    let status = match fields.get("status") {
        Some(JsonValue::String(status)) if status == "success" => rec::ReadAttemptStatus::Success,
        Some(JsonValue::String(status)) if status == "partial" => rec::ReadAttemptStatus::Partial,
        Some(JsonValue::String(status)) if status == "failed" => rec::ReadAttemptStatus::Failed,
        _ => return Err(corrupt()),
    };
    let reason = match fields.get("reason") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(reason)) => Some(reason.clone()),
        _ => return Err(corrupt()),
    };
    Ok(rec::ReadAttempt {
        attempt_id: req_str(fields, "attempt_id")?,
        observed_at_utc: req_time(fields, "observed_ms")?,
        status,
        reason,
    })
}

fn decode_health(value: &JsonValue) -> Result<rec::UsageBindingHealth, WeftonError> {
    let fields = req_map(value)?;
    Ok(rec::UsageBindingHealth {
        project_id: req_str(fields, "project_id")?,
        opaque_source_binding: req_str(fields, "opaque_source_binding")?,
        latest_attempt: match fields.get("latest_attempt") {
            Some(attempt) => decode_attempt(attempt)?,
            None => return Err(corrupt()),
        },
        last_success_at: opt_time(fields, "last_success_ms")?,
        failure_episode_id: opt_str(fields, "failure_episode_id")?,
    })
}

fn decode_reading(value: &JsonValue) -> Result<rec::QuotaReading, WeftonError> {
    let fields = req_map(value)?;
    let quota = match fields.get("quota") {
        Some(quota) => decode_quota(quota)?,
        None => return Err(corrupt()),
    };
    let source_evidence = match fields.get("source") {
        Some(source) => decode_evidence(source)?,
        None => return Err(corrupt()),
    };
    let reset_semantics = match fields.get("reset_semantics") {
        Some(JsonValue::String(v)) if v == "fixed_reset" => rec::ResetSemantics::FixedReset,
        Some(JsonValue::String(v)) if v == "rolling" => rec::ResetSemantics::Rolling,
        Some(JsonValue::String(v)) if v == "unknown" => rec::ResetSemantics::Unknown,
        _ => return Err(corrupt()),
    };
    let basis = match fields.get("basis") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(v)) if v == "measured" => Some(rec::MeasurementBasis::Measured),
        Some(JsonValue::String(v)) if v == "estimated" => Some(rec::MeasurementBasis::Estimated),
        _ => return Err(corrupt()),
    };
    let completeness = match fields.get("completeness") {
        Some(JsonValue::String(v)) if v == "complete" => rec::ReadingCompleteness::Complete,
        Some(JsonValue::String(v)) if v == "partial" => rec::ReadingCompleteness::Partial,
        Some(JsonValue::String(v)) if v == "unknown" => rec::ReadingCompleteness::Unknown,
        _ => return Err(corrupt()),
    };
    let validity = match fields.get("validity") {
        Some(JsonValue::String(v)) if v == "valid" => rec::ReadingValidity::Valid,
        Some(JsonValue::String(v)) if v == "stale" => rec::ReadingValidity::Stale,
        Some(JsonValue::String(v)) if v == "invalid" => rec::ReadingValidity::Invalid,
        Some(JsonValue::String(v)) if v == "unknown" => rec::ReadingValidity::Unknown,
        _ => return Err(corrupt()),
    };
    Ok(rec::QuotaReading {
        quota,
        record_id: req_str(fields, "record_id")?,
        sequence: req_u64(fields, "sequence")?,
        observed_at_utc: req_time(fields, "observed_ms")?,
        used_percent: opt_f64(fields, "used_percent")?,
        remaining_percent: opt_f64(fields, "remaining_percent")?,
        reset_at_utc: opt_time(fields, "reset_ms")?,
        reset_semantics,
        quota_episode_id: req_str(fields, "quota_episode_id")?,
        source_evidence,
        basis,
        completeness,
        validity,
        reason: opt_str(fields, "reason")?,
        history_incomplete: req_bool(fields, "history_incomplete")?,
    })
}

fn decode_quota(value: &JsonValue) -> Result<rec::QuotaIdentity, WeftonError> {
    let fields = req_map(value)?;
    Ok(rec::QuotaIdentity {
        project_id: req_str(fields, "project_id")?,
        runtime_or_route_id: req_str(fields, "runtime_or_route_id")?,
        opaque_source_id: req_str(fields, "opaque_source_id")?,
        pool: req_str(fields, "pool")?,
        window: req_str(fields, "window")?,
        model_scope: opt_str(fields, "model_scope")?,
    })
}

fn decode_evidence(value: &JsonValue) -> Result<rec::UsageSourceEvidence, WeftonError> {
    let fields = req_map(value)?;
    let mut evidence_refs: Vec<String> = Vec::new();
    match fields.get("evidence_refs") {
        Some(JsonValue::Array(refs)) => {
            for entry in refs {
                match entry {
                    JsonValue::String(reference) => evidence_refs.push(reference.clone()),
                    _ => return Err(corrupt()),
                }
            }
        }
        _ => return Err(corrupt()),
    }
    Ok(rec::UsageSourceEvidence {
        source_id: req_str(fields, "source_id")?,
        source_version: opt_str(fields, "source_version")?,
        runtime_version: opt_str(fields, "runtime_version")?,
        probed_at: opt_time(fields, "probed_ms")?,
        evidence_refs,
    })
}

pub(super) fn encode_binding(data: &BindingData) -> BTreeMap<String, JsonValue> {
    let mut fields: BTreeMap<String, JsonValue> = BTreeMap::new();
    fields.insert("project_id".to_string(), s(&data.project_id));
    fields.insert(
        "runtime_or_route_id".to_string(),
        s(&data.runtime_or_route_id),
    );
    fields.insert(
        "opaque_source_binding".to_string(),
        s(&data.opaque_source_binding),
    );
    fields.insert("next_sequence".to_string(), u(data.next_sequence));
    fields.insert("asked_seq".to_string(), u(data.asked_seq));
    fields.insert("answered_seq".to_string(), u(data.answered_seq));
    fields.insert("failed_seq".to_string(), u(data.failed_seq));
    fields.insert("last_observed_ms".to_string(), oi(data.last_observed_ms));
    fields.insert("last_turn_ms".to_string(), oi(data.last_turn_ms));
    fields.insert("whole_asked_ms".to_string(), oi(data.whole_asked_ms));
    if let Some(mode) = &data.pay_as_you_go {
        fields.insert("pay_as_you_go".to_string(), JsonValue::String(mode.clone()));
    }
    if let Some(cents) = data.pay_as_you_go_used_cents {
        fields.insert("pay_as_you_go_used_cents".to_string(), u(cents));
    }
    if let Some(attempt) = &data.pay_as_you_go_attempt {
        fields.insert("pay_as_you_go_attempt".to_string(), s(attempt));
    }
    fields.insert(
        "unreadable".to_string(),
        JsonValue::Array(
            data.unreadable
                .iter()
                .map(|pool| JsonValue::String(pool.clone()))
                .collect(),
        ),
    );
    if data.unlimited {
        fields.insert("unlimited".to_string(), JsonValue::Bool(true));
    }
    fields.insert(
        "unknown_blocking".to_string(),
        arr(data
            .unknown_blocking
            .iter()
            .map(|window| s(window))
            .collect()),
    );
    fields.insert(
        "readings".to_string(),
        arr(data.readings.iter().map(encode_reading).collect()),
    );
    fields.insert(
        "last_good".to_string(),
        arr(data.last_good.iter().map(encode_reading).collect()),
    );
    fields.insert(
        "attempts".to_string(),
        arr(data.attempts.iter().map(encode_attempt).collect()),
    );
    fields.insert(
        "health".to_string(),
        data.health
            .as_ref()
            .map(encode_health)
            .unwrap_or(JsonValue::Null),
    );
    let mut history: BTreeMap<String, JsonValue> = BTreeMap::new();
    for (key, samples) in &data.history {
        history.insert(
            key.clone(),
            arr(samples.iter().map(encode_reading).collect()),
        );
    }
    fields.insert("history".to_string(), JsonValue::Object(history));
    fields
}

fn encode_attempt(attempt: &rec::ReadAttempt) -> JsonValue {
    obj(vec![
        ("attempt_id", s(&attempt.attempt_id)),
        ("observed_ms", t(attempt.observed_at_utc)),
        (
            "status",
            s(match attempt.status {
                rec::ReadAttemptStatus::Success => "success",
                rec::ReadAttemptStatus::Partial => "partial",
                rec::ReadAttemptStatus::Failed => "failed",
            }),
        ),
        ("reason", os(&attempt.reason)),
    ])
}

fn encode_health(health: &rec::UsageBindingHealth) -> JsonValue {
    obj(vec![
        ("project_id", s(&health.project_id)),
        ("opaque_source_binding", s(&health.opaque_source_binding)),
        ("latest_attempt", encode_attempt(&health.latest_attempt)),
        ("last_success_ms", ot(health.last_success_at)),
        ("failure_episode_id", os(&health.failure_episode_id)),
    ])
}

fn encode_reading(reading: &rec::QuotaReading) -> JsonValue {
    obj(vec![
        (
            "quota",
            obj(vec![
                ("project_id", s(&reading.quota.project_id)),
                ("runtime_or_route_id", s(&reading.quota.runtime_or_route_id)),
                ("opaque_source_id", s(&reading.quota.opaque_source_id)),
                ("pool", s(&reading.quota.pool)),
                ("window", s(&reading.quota.window)),
                ("model_scope", os(&reading.quota.model_scope)),
            ]),
        ),
        ("record_id", s(&reading.record_id)),
        ("sequence", u(reading.sequence)),
        ("observed_ms", t(reading.observed_at_utc)),
        ("used_percent", of(reading.used_percent)),
        ("remaining_percent", of(reading.remaining_percent)),
        ("reset_ms", ot(reading.reset_at_utc)),
        (
            "reset_semantics",
            s(match reading.reset_semantics {
                rec::ResetSemantics::FixedReset => "fixed_reset",
                rec::ResetSemantics::Rolling => "rolling",
                rec::ResetSemantics::Unknown => "unknown",
            }),
        ),
        ("quota_episode_id", s(&reading.quota_episode_id)),
        (
            "source",
            obj(vec![
                ("source_id", s(&reading.source_evidence.source_id)),
                (
                    "source_version",
                    os(&reading.source_evidence.source_version),
                ),
                (
                    "runtime_version",
                    os(&reading.source_evidence.runtime_version),
                ),
                ("probed_ms", ot(reading.source_evidence.probed_at)),
                (
                    "evidence_refs",
                    arr(reading
                        .source_evidence
                        .evidence_refs
                        .iter()
                        .map(|r| s(r))
                        .collect()),
                ),
            ]),
        ),
        (
            "basis",
            match reading.basis {
                Some(rec::MeasurementBasis::Measured) => s("measured"),
                Some(rec::MeasurementBasis::Estimated) => s("estimated"),
                None => JsonValue::Null,
            },
        ),
        (
            "completeness",
            s(match reading.completeness {
                rec::ReadingCompleteness::Complete => "complete",
                rec::ReadingCompleteness::Partial => "partial",
                rec::ReadingCompleteness::Unknown => "unknown",
            }),
        ),
        (
            "validity",
            s(match reading.validity {
                rec::ReadingValidity::Valid => "valid",
                rec::ReadingValidity::Stale => "stale",
                rec::ReadingValidity::Invalid => "invalid",
                rec::ReadingValidity::Unknown => "unknown",
            }),
        ),
        ("reason", os(&reading.reason)),
        ("history_incomplete", b(reading.history_incomplete)),
    ])
}
