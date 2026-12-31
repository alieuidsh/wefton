use super::*;
pub(super) fn host_claim_error(
    code: wefton_foundation::core_error::ErrorCode,
    reason: &str,
) -> wefton_foundation::core_error::WeftonError {
    let (en, zh) =
        host_retention_reason_text(reason).unwrap_or(("host retention failed", "主機保留失敗"));
    wefton_foundation::core_error::wefton_error(
        code,
        en,
        &std::collections::BTreeMap::from([
            (
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(reason.to_string()),
            ),
            (
                "message_zh_tw".to_string(),
                wefton_foundation::core_error::JsonValue::String(zh.to_string()),
            ),
        ]),
        &wefton_foundation::redact::held_value_registry(),
    )
}

pub(super) fn host_claim_id(
    host_root: &std::path::Path,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    if host_root.as_os_str().is_empty() {
        return Err(host_claim_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "host_retention_invalid_host_root",
        ));
    }
    use sha2::Digest as _;
    let mut hasher = sha2::Sha256::new();
    hasher.update(host_root.to_string_lossy().as_bytes());
    let hash = hasher.finalize();
    Ok(hash.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub(super) fn host_lease_object_id(
    host_root: &std::path::Path,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    Ok(format!("host-retention-{}", host_claim_id(host_root)?))
}

pub(super) fn fresh_host_token() -> Result<String, wefton_foundation::core_error::WeftonError> {
    let mut random = [0_u8; 32];
    getrandom::fill(&mut random).map_err(|_| {
        host_claim_error(
            wefton_foundation::core_error::ErrorCode::IoError,
            "host_retention_token_unavailable",
        )
    })?;
    Ok(random.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Claim field holding this claim's pass tick: the monotonic tick assigned
/// when the current pass started. Absent (or malformed) on rows written
/// before ticks existed, which read as zero.
pub(crate) const HOST_PASS_TICK_FIELD: &str = "pass_tick";

/// The claim's pass tick, or zero when the row predates ticks. Recovery
/// uses this original tick, so an old pass can never clear a failure
/// recorded after that pass started.
pub(crate) fn claim_pass_tick(record: &wefton_state_ports::store::StoredRecord) -> u64 {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    match record.fields.get(HOST_PASS_TICK_FIELD) {
        Some(JsonValue::Number(JsonNumber::Unsigned(tick))) => *tick,
        _ => 0,
    }
}

pub(super) fn is_lease_live(error: &wefton_foundation::core_error::WeftonError) -> bool {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    matches!(error.code, ErrorCode::Conflict)
        && matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "lease_live")
}

pub(super) fn is_store_conflict(error: &wefton_foundation::core_error::WeftonError) -> bool {
    use wefton_foundation::core_error::ErrorCode;
    matches!(error.code, ErrorCode::Conflict | ErrorCode::NotFound)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HostClaim {
    pub(super) token: String,
    pub(super) pid: u32,
    pub(super) started_at: Option<std::time::SystemTime>,
    pub(super) claimed_at: Option<std::time::SystemTime>,
    pub(super) last_pass: Option<std::time::SystemTime>,
}

pub(super) fn host_time_from_parts(
    record: &wefton_state_ports::store::StoredRecord,
    secs_field: &str,
    nanos_field: &str,
) -> Option<std::time::SystemTime> {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let number = |field: &str| match record.fields.get(field) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        _ => None,
    };
    let secs = number(secs_field)?;
    let nanos = number(nanos_field)?;
    let nanos = u32::try_from(nanos)
        .ok()
        .filter(|nanos| *nanos < 1_000_000_000)?;
    std::time::UNIX_EPOCH.checked_add(std::time::Duration::new(secs, nanos))
}

pub(super) fn host_time_from_millis(millis: u64) -> Option<std::time::SystemTime> {
    std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_millis(millis))
}

pub(super) fn host_millis_since_epoch(time: std::time::SystemTime) -> Option<u64> {
    time.duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|span| span.as_millis().min(u128::from(u64::MAX)) as u64)
}

pub(super) fn parse_host_claim(
    record: &wefton_state_ports::store::StoredRecord,
) -> Option<HostClaim> {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let token = match record.fields.get(HOST_TOKEN_FIELD) {
        Some(JsonValue::String(token)) => token.clone(),
        _ => return None,
    };
    let pid = match record.fields.get(HOST_PID_FIELD) {
        Some(JsonValue::Number(JsonNumber::Unsigned(pid))) => u32::try_from(*pid).ok()?,
        _ => return None,
    };
    let started_at = match record.fields.get(HOST_STARTED_MS_FIELD) {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::Number(JsonNumber::Unsigned(millis))) => {
            Some(host_time_from_millis(*millis)?)
        }
        _ => return None,
    };
    let started_at = match record.fields.get("process_start_sub_ms_ns") {
        None | Some(JsonValue::Null) => started_at,
        Some(JsonValue::Number(JsonNumber::Unsigned(ns))) if *ns < 1_000_000 => {
            Some(started_at?.checked_add(std::time::Duration::from_nanos(*ns))?)
        }
        _ => return None,
    };
    let claimed_at = match (
        record.fields.get(HOST_CLAIMED_SECS_FIELD),
        record.fields.get(HOST_CLAIMED_NANOS_FIELD),
    ) {
        (None, None)
        | (None, Some(JsonValue::Null))
        | (Some(JsonValue::Null), None)
        | (Some(JsonValue::Null), Some(JsonValue::Null)) => None,
        _ => Some(host_time_from_parts(
            record,
            HOST_CLAIMED_SECS_FIELD,
            HOST_CLAIMED_NANOS_FIELD,
        )?),
    };
    let last_pass = Some(host_time_from_parts(
        record,
        HOST_LAST_SECS_FIELD,
        HOST_LAST_NANOS_FIELD,
    )?);
    if token.is_empty() {
        if pid != 0 || started_at.is_some() || claimed_at.is_some() {
            return None;
        }
    } else {
        if pid == 0 || claimed_at.is_none() {
            return None;
        }
    }
    Some(HostClaim {
        token,
        pid,
        started_at,
        claimed_at,
        last_pass,
    })
}

pub(super) fn host_claim_fields(
    claim: &HostClaim,
) -> std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue> {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    let mut fields = std::collections::BTreeMap::from([
        (
            HOST_TOKEN_FIELD.to_string(),
            JsonValue::String(claim.token.clone()),
        ),
        (
            HOST_PID_FIELD.to_string(),
            JsonValue::Number(JsonNumber::Unsigned(u64::from(claim.pid))),
        ),
    ]);
    match claim.started_at.and_then(host_millis_since_epoch) {
        Some(millis) => {
            fields.insert(
                HOST_STARTED_MS_FIELD.to_string(),
                JsonValue::Number(JsonNumber::Unsigned(millis)),
            );
        }
        None => {
            fields.insert(HOST_STARTED_MS_FIELD.to_string(), JsonValue::Null);
        }
    }
    let remainder = claim
        .started_at
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|elapsed| {
            JsonValue::Number(JsonNumber::Unsigned(u64::from(
                elapsed.subsec_nanos() % 1_000_000,
            )))
        })
        .unwrap_or(JsonValue::Null);
    fields.insert("process_start_sub_ms_ns".into(), remainder);
    match claim.claimed_at.and_then(|at| {
        at.duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|elapsed| (elapsed.as_secs(), u64::from(elapsed.subsec_nanos())))
    }) {
        Some((secs, nanos)) => {
            fields.insert(
                HOST_CLAIMED_SECS_FIELD.to_string(),
                JsonValue::Number(JsonNumber::Unsigned(secs)),
            );
            fields.insert(
                HOST_CLAIMED_NANOS_FIELD.to_string(),
                JsonValue::Number(JsonNumber::Unsigned(nanos)),
            );
        }
        None => {
            fields.insert(HOST_CLAIMED_SECS_FIELD.to_string(), JsonValue::Null);
            fields.insert(HOST_CLAIMED_NANOS_FIELD.to_string(), JsonValue::Null);
        }
    }
    if let Some(last) = claim.last_pass.and_then(|at| {
        at.duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|elapsed| (elapsed.as_secs(), u64::from(elapsed.subsec_nanos())))
    }) {
        fields.insert(
            HOST_LAST_SECS_FIELD.to_string(),
            JsonValue::Number(JsonNumber::Unsigned(last.0)),
        );
        fields.insert(
            HOST_LAST_NANOS_FIELD.to_string(),
            JsonValue::Number(JsonNumber::Unsigned(last.1)),
        );
    }
    fields
}

pub(super) fn host_interval_hours(
    project: &wefton_feature_ports::projects::ProjectRecord,
) -> Result<u64, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    let limits = match &project.policy {
        JsonValue::Object(policy) => policy.get("limits").cloned().unwrap_or(JsonValue::Null),
        _ => JsonValue::Null,
    };
    let value = match &limits {
        JsonValue::Object(map) => match map.get("maintenance") {
            Some(JsonValue::Object(section)) => section.get("interval_hours").cloned(),
            _ => None,
        },
        _ => None,
    };
    match value {
        None => Ok(HOST_RETENTION_INTERVAL_DEFAULT_HOURS),
        Some(value) => crate::ops_schedule::whole_hours(&value).ok_or_else(|| {
            host_claim_error(
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                "host_retention_policy_invalid",
            )
        }),
    }
}

pub(super) fn host_due(
    last_pass: std::time::SystemTime,
    now: std::time::SystemTime,
    interval: std::time::Duration,
) -> bool {
    match now.duration_since(last_pass) {
        Ok(elapsed) => elapsed >= interval,
        // A backward wall-clock jump reads as due: otherwise host retention
        // wedges until wall time catches up with the recorded pass.
        Err(_) => true,
    }
}

#[cfg(test)]
mod host_due_tests {
    use super::host_due;

    #[test]
    fn host_retention_reads_a_backward_clock_jump_as_due() {
        use std::time::{Duration, UNIX_EPOCH};
        let base = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let ahead = base + Duration::from_secs(86_400);
        let interval = Duration::from_secs(6 * 3600);
        assert!(
            host_due(ahead, base, interval),
            "host retention reads a backward jump as due"
        );
        assert!(
            !host_due(base, base + Duration::from_secs(60), interval),
            "a fresh host pass reads not due"
        );
    }
}
