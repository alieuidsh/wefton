use super::config::{json_str, json_u64};
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_foundation::core_ids::{new_id, opaque_id_text};
use wefton_foundation::redact::held_value_registry;
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StorePort, StoredRecord,
};

pub(super) const LEDGER_COLLECTION: &str = "budget_reservations";
const MAX_TS_MILLIS: u64 = 253_402_300_799_999;

pub(super) struct ActiveState {
    pub(super) epoch: u64,
    pub(super) items: Vec<StoredRecord>,
    pub(super) window_start: Option<u64>,
    pub(super) window_ends: Option<u64>,
    pub(super) oldest_ts: Option<u64>,
}

pub(super) fn millis(time: SystemTime) -> u64 {
    let millis = time
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    u64::try_from(millis).unwrap_or(u64::MAX)
}

pub(super) fn ts_text(ms: u64) -> Result<String, WeftonError> {
    if ms > MAX_TS_MILLIS {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "timestamp out of range".into(),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("ts_out_of_range".into()),
            )]),
        });
    }
    let days = (ms / 86_400_000) as i64;
    let within_day = ms % 86_400_000;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += if month <= 2 { 1 } else { 0 };
    let hour = within_day / 3_600_000;
    let minute = within_day / 60_000 % 60;
    let second = within_day / 1_000 % 60;
    let millisecond = within_day % 1_000;
    Ok(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millisecond:03}Z"
    ))
}

pub(super) fn field_ts_ms(row: &StoredRecord, key: &str) -> Option<u64> {
    let JsonValue::String(value) = row.fields.get(key)? else {
        return None;
    };
    let bytes = value.as_bytes();
    if bytes.len() != 24
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'.'
        || bytes[23] != b'Z'
    {
        return None;
    }
    let digits = |range: std::ops::Range<usize>| -> Option<i64> {
        bytes[range].iter().try_fold(0i64, |value, byte| {
            byte.is_ascii_digit()
                .then(|| value * 10 + i64::from(*byte - b'0'))
        })
    };
    let year = digits(0..4)?;
    let month = digits(5..7)?;
    let day = digits(8..10)?;
    let hour = digits(11..13)?;
    let minute = digits(14..16)?;
    let second = digits(17..19)?;
    let millisecond = digits(20..23)?;
    if year < 1970
        || !(1..=12).contains(&month)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=59).contains(&second)
    {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=days_in_month).contains(&day) {
        return None;
    }
    let adjusted_year = year - if month <= 2 { 1 } else { 0 };
    let era = adjusted_year.div_euclid(400);
    let year_of_era = adjusted_year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Some(
        ((days as u64 * 24 + hour as u64) * 60 + minute as u64) * 60_000
            + second as u64 * 1_000
            + millisecond as u64,
    )
}

fn system_time_millis(ms: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(ms)
}

fn ledger_lock_options() -> LockOptions {
    LockOptions {
        timeout: Duration::from_secs(budget_lock_timeout_seconds()),
        stale_after: Duration::from_secs(5),
    }
}

fn lock_path(project_id: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(format!("budget/{project_id}/reservations.jsonl.lock"))
}

fn is_lock_open_failure(error: &WeftonError) -> bool {
    error.code == ErrorCode::IoError
        && error.details.get("reason") == Some(&JsonValue::String("lock_open_failed".into()))
}

fn ensure_ledger_dir(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
) -> Result<(), WeftonError> {
    use std::path::Path;
    use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind};
    let unavailable = || WeftonError {
        code: ErrorCode::IoError,
        message: "budget directory unavailable".into(),
        details: BTreeMap::new(),
    };
    let data_dir = state.filesystem().bound_data_root()?;
    let pinned = state.filesystem().checked_path(&data_dir, false)?;
    pinned.check()?;
    pinned.check_parents()?;
    let identity = pinned.identity().ok_or_else(unavailable)?;
    if !matches!(identity.kind, EntryKind::Directory) {
        return Err(unavailable());
    }
    let boundary = state.filesystem().acquire(&AcquisitionRequest {
        registered_source: data_dir,
        authorized_identity: identity,
    })?;
    let made = (|| {
        for relative in ["budget".to_string(), format!("budget/{project_id}")] {
            let path = Path::new(&relative);
            if boundary.stat(path)?.is_none()
                && let Err(error) = boundary.create_private_directory(path)
                && boundary.stat(path)?.is_none()
            {
                return Err(error);
            }
        }
        Ok(())
    })();
    let closed = boundary.close();
    let _ = pinned.close();
    made.and(closed)
}

pub(super) fn validate_project_id(project_id: &str) -> Result<(), WeftonError> {
    if project_id.is_empty()
        || project_id == "."
        || project_id.contains(['/', '\\', '\0'])
        || project_id.contains("..")
    {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "invalid project id".into(),
            details: BTreeMap::new(),
        });
    }
    Ok(())
}

fn pool_lock_path(pool_key: &str) -> std::path::PathBuf {
    let mut hex = String::with_capacity(pool_key.len() * 2);
    for byte in pool_key.bytes().take(64) {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    std::path::PathBuf::from(format!("budget/_pool/pool-{hex}.lock"))
}

pub(super) fn with_pool_lock<R>(
    ledger: &BudgetLedger,
    pool_key: Option<&str>,
    op: impl FnOnce() -> Result<R, WeftonError>,
) -> Result<R, WeftonError> {
    let Some(pool_key) = pool_key.filter(|k| !k.is_empty()) else {
        return op();
    };
    let store = ledger._state.store();
    let lock_rel = pool_lock_path(pool_key);
    let lock: Box<dyn AdvisoryLock> =
        match store.acquire_file_lock(&lock_rel, &ledger_lock_options()) {
            Err(error) if is_lock_open_failure(&error) => {
                if super::ensure_pool_dir(ledger._state.as_ref()).is_err() {
                    return Err(error);
                }
                store.acquire_file_lock(&lock_rel, &ledger_lock_options())?
            }
            other => other?,
        };
    let out = op();
    let _ = lock.release();
    out
}

pub(super) fn with_ledger_lock<R>(
    ledger: &BudgetLedger,
    project_id: &str,
    op: impl FnOnce(&dyn StorePort) -> Result<R, WeftonError>,
) -> Result<R, WeftonError> {
    validate_project_id(project_id)?;
    let store = ledger._state.store();
    let lock: Box<dyn AdvisoryLock> =
        match store.acquire_file_lock(&lock_path(project_id), &ledger_lock_options()) {
            Err(error) if is_lock_open_failure(&error) => {
                if ensure_ledger_dir(ledger._state.as_ref(), project_id).is_err() {
                    return Err(error);
                }
                store.acquire_file_lock(&lock_path(project_id), &ledger_lock_options())?
            }
            other => other?,
        };
    let out = ledger._state.project_store(project_id).and_then(op);
    let _ = lock.release();
    out
}

pub(super) fn list_ledger(
    store: &dyn StorePort,
    project_id: &str,
) -> Result<Vec<StoredRecord>, WeftonError> {
    let mut rows = Vec::new();
    let mut cursor = String::new();
    loop {
        let page = store.list_page(LEDGER_COLLECTION, &cursor, 256)?;
        let Some(last) = page.last() else {
            return Ok(rows);
        };
        if last.id <= cursor || rows.len() + page.len() > 1_000_000 {
            return Err(WeftonError {
                code: ErrorCode::LimitExceeded,
                message: "Budget ledger scan incomplete".into(),
                details: BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("budget_scan_incomplete".into()),
                )]),
            });
        }
        cursor.clone_from(&last.id);
        for row in page {
            let owner = row.fields.get("projectId").and_then(json_str);
            if matches!(
                field_str(&row, "kind").as_deref(),
                Some("reservation" | "refund")
            ) && owner != Some(project_id)
            {
                return Err(WeftonError {
                    code: ErrorCode::IntegrityFailure,
                    message: "Invalid shared pool accounting".into(),
                    details: BTreeMap::from([(
                        "reason".into(),
                        JsonValue::String("budget_owner_mismatch".into()),
                    )]),
                });
            }
            if owner == Some(project_id) {
                rows.push(row)
            }
        }
    }
}

pub(super) fn field_str(row: &StoredRecord, key: &str) -> Option<String> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        None if key == "id" => Some(row.id.clone()),
        _ => None,
    }
}

pub(super) fn field_u64(row: &StoredRecord, key: &str) -> Option<u64> {
    row.fields.get(key).and_then(json_u64)
}

pub(super) fn field_u32(row: &StoredRecord, key: &str) -> Option<u32> {
    field_u64(row, key).and_then(|n| u32::try_from(n).ok())
}

pub(super) fn validate_reservations(rows: &[StoredRecord]) -> Result<(), WeftonError> {
    let invalid = || WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "invalid budget reservation history".into(),
        details: BTreeMap::new(),
    };
    for row in rows {
        let Some(kind) = field_str(row, "kind") else {
            return Err(invalid());
        };
        if !matches!(
            kind.as_str(),
            "reservation" | "refund" | "epoch" | "notice" | "notice_failed" | "notice_final"
        ) {
            return Err(invalid());
        }
    }
    let mut ids = BTreeSet::new();
    let mut keys = BTreeSet::new();
    for row in rows
        .iter()
        .filter(|r| field_str(r, "kind").as_deref() == Some("reservation"))
    {
        let required = |name| {
            field_str(row, name)
                .filter(|value| !value.is_empty())
                .ok_or_else(invalid)
        };
        let id = required("id")?;
        let project = required("projectId")?;
        let runtime = required("runtimePluginId")?;
        let agent = required("agentId")?;
        let message = required("messageId")?;
        let attempt = match row.fields.get("attempt") {
            Some(JsonValue::Number(JsonNumber::Unsigned(n))) => {
                u32::try_from(*n).map_err(|_| invalid())?
            }
            _ => return Err(invalid()),
        };
        if let Some(pool) = row.fields.get("poolKey")
            && !matches!(pool, JsonValue::String(v) if !v.is_empty())
        {
            return Err(invalid());
        }
        if let Some(mode) = row.fields.get("admissionMode")
            && !matches!(mode, JsonValue::String(v) if matches!(v.as_str(), "live" | "fallback"))
        {
            return Err(invalid());
        }
        if !matches!(
            row.fields.get("epoch"),
            Some(JsonValue::Number(JsonNumber::Unsigned(_)))
        ) || field_ts_ms(row, "ts").is_none()
            || !ids.insert(id)
            || !keys.insert((project, runtime, agent, message, attempt))
        {
            return Err(invalid());
        }
    }
    Ok(())
}

pub(super) fn active_state(
    rows: &[StoredRecord],
    runtime_plugin_id: &str,
    config: &BudgetConfig,
    now: u64,
) -> ActiveState {
    let epoch = rows
        .iter()
        .filter(|r| field_str(r, "kind") == Some("epoch".into()))
        .filter(|r| field_str(r, "runtimePluginId").as_deref() == Some(runtime_plugin_id))
        .filter_map(|r| field_u64(r, "epoch"))
        .max()
        .unwrap_or(0);
    let window_start = config
        .window_minutes
        .map(|m| now.saturating_sub(m.saturating_mul(60_000)));
    let items: Vec<StoredRecord> = rows
        .iter()
        .filter(|r| field_str(r, "kind") == Some("reservation".into()))
        .filter(|r| field_str(r, "runtimePluginId").as_deref() == Some(runtime_plugin_id))
        .filter(|reservation| {
            let Some(id) = field_str(reservation, "id") else {
                return false;
            };
            !rows.iter().any(|refund| {
                field_str(refund, "kind").as_deref() == Some("refund")
                    && field_str(refund, "reservationId").as_deref() == Some(id.as_str())
                    && [
                        "projectId",
                        "runtimePluginId",
                        "agentId",
                        "messageId",
                        "attempt",
                        "epoch",
                    ]
                    .iter()
                    .all(|key| {
                        reservation.fields.contains_key(*key)
                            && reservation.fields.get(*key) == refund.fields.get(*key)
                    })
            })
        })
        .cloned()
        .collect();
    let oldest_ts = items.iter().filter_map(|r| field_ts_ms(r, "ts")).min();

    let outside_window_or_epoch = items.iter().any(|r| {
        field_u64(r, "epoch") != Some(epoch)
            || window_start.is_some_and(|start| field_ts_ms(r, "ts").is_none_or(|ts| ts <= start))
    });
    let window_ends = match (config.window_minutes, oldest_ts, outside_window_or_epoch) {
        (Some(mins), Some(oldest), false) => {
            Some(oldest.saturating_add(mins.saturating_mul(60_000)))
        }
        _ => None,
    };
    ActiveState {
        epoch,
        items,
        window_start,
        window_ends,
        oldest_ts,
    }
}

pub(super) fn insert_ledger(
    store: &dyn StorePort,
    project_id: &str,
    fields: BTreeMap<String, JsonValue>,
) -> Result<(), WeftonError> {
    let mut merged = fields;
    merged.insert("projectId".into(), JsonValue::String(project_id.into()));
    let id = match merged.remove("id") {
        Some(JsonValue::String(id)) => id,
        Some(_) => {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: "invalid budget reservation id".into(),
                details: BTreeMap::new(),
            });
        }
        None => opaque_id_text(&new_id("reservation")?).to_string(),
    };
    let _record: DurableCommit<StoredRecord> =
        store.insert(LEDGER_COLLECTION, &InsertRecord { id, fields: merged })?;
    Ok(())
}

pub(super) fn append_audit(
    ledger: &BudgetLedger,
    actor: &str,
    action: &str,
    project_id: &str,
    data: JsonValue,
) -> Result<(), WeftonError> {
    let held = held_value_registry();
    let scope = JsonValue::String(project_id.into());
    let correlation_id = JsonValue::Null;
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        action,
        &scope,
        &correlation_id,
        &data,
        &held,
    )?;
    let _record = ledger._state.audit().append(&event, &mut |_| {})?;
    Ok(())
}

fn runtime_channel(runtime_plugin_id: &str) -> Option<String> {
    match runtime_plugin_id.split('.').next()? {
        "subscription" | "free" | "api" => Some(runtime_plugin_id.split('.').next()?.to_string()),
        _ => None,
    }
}

#[path = "reserve.rs"]
mod reserve;
pub(super) use reserve::{
    is_refunded_row, matches_pool_row, refund_by_attempt_key, refund_start_failure, reserve_turn,
    reserve_with_project_proof, reserve_with_proof,
};
pub(super) fn turn_counts(
    ledger: &crate::budget::BudgetLedger,
    project_id: &str,
) -> Result<BTreeMap<String, u64>, WeftonError> {
    validate_project_id(project_id)?;
    let store = ledger._state.project_store(project_id)?;
    let rows = list_ledger(store, project_id)?;
    validate_reservations(&rows)?;
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    for row in rows
        .iter()
        .filter(|r| field_str(r, "kind").as_deref() == Some("reservation"))
    {
        let Some(runtime) = field_str(row, "runtimePluginId") else {
            continue;
        };
        let Some(id) = field_str(row, "id") else {
            continue;
        };
        let refunded = rows.iter().any(|refund| {
            field_str(refund, "kind").as_deref() == Some("refund")
                && field_str(refund, "reservationId").as_deref() == Some(id.as_str())
                && [
                    "projectId",
                    "runtimePluginId",
                    "agentId",
                    "messageId",
                    "attempt",
                    "epoch",
                ]
                .iter()
                .all(|key| {
                    row.fields.contains_key(*key) && row.fields.get(*key) == refund.fields.get(*key)
                })
        });
        if !refunded {
            *counts.entry(runtime).or_insert(0) += 1;
        }
    }
    Ok(counts)
}

/// One unrefunded turn reservation, read-only: the same refund match as
/// `turn_counts` and `active_state`, with no window filtering, no lock file
/// and no write of any kind. The report path groups these turns; the counts
/// per runtime always equal `turn_counts` for the same ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TurnDetail {
    pub(super) id: String,
    pub(super) agent_id: String,
    pub(super) runtime: String,
    pub(super) message_id: String,
    pub(super) attempt: u32,
    pub(super) started_at: SystemTime,
}

pub(super) fn turn_details(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
) -> Result<Vec<TurnDetail>, WeftonError> {
    validate_project_id(project_id)?;
    let store = state.project_store(project_id)?;
    let rows = list_ledger(store, project_id)?;
    validate_reservations(&rows)?;
    let mut details = Vec::new();
    for row in rows
        .iter()
        .filter(|r| field_str(r, "kind").as_deref() == Some("reservation"))
    {
        let Some(runtime) = field_str(row, "runtimePluginId") else {
            continue;
        };
        let Some(id) = field_str(row, "id") else {
            continue;
        };
        let refunded = rows.iter().any(|refund| {
            field_str(refund, "kind").as_deref() == Some("refund")
                && field_str(refund, "reservationId").as_deref() == Some(id.as_str())
                && [
                    "projectId",
                    "runtimePluginId",
                    "agentId",
                    "messageId",
                    "attempt",
                    "epoch",
                ]
                .iter()
                .all(|key| {
                    row.fields.contains_key(*key) && row.fields.get(*key) == refund.fields.get(*key)
                })
        });
        if refunded {
            continue;
        }
        let (Some(agent_id), Some(message_id), started_ms) = (
            field_str(row, "agentId"),
            field_str(row, "messageId"),
            field_ts_ms(row, "ts"),
        ) else {
            continue;
        };
        let attempt = match row.fields.get("attempt") {
            Some(JsonValue::Number(JsonNumber::Unsigned(n))) => u32::try_from(*n).ok(),
            _ => None,
        };
        let (Some(attempt), Some(started_ms)) = (attempt, started_ms) else {
            continue;
        };
        details.push(TurnDetail {
            id,
            agent_id,
            runtime,
            message_id,
            attempt,
            started_at: system_time_millis(started_ms),
        });
    }
    details.sort_by(|a, b| {
        (a.started_at, &a.id)
            .partial_cmp(&(b.started_at, &b.id))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(details)
}

pub(super) fn budget_usage(
    ledger: &crate::budget::BudgetLedger,
    project_id: &str,
    runtime_plugin_id: &str,
    limits: &crate::budget::BudgetLimits,
    now: std::time::SystemTime,
) -> Result<crate::budget::BudgetStatus, wefton_foundation::core_error::WeftonError> {
    let policy = budget_config_for(limits, runtime_plugin_id);
    let config = policy.clone().unwrap_or(BudgetConfig {
        max_turns: u64::MAX,
        per_agent_max_turns: None,
        window_minutes: None,
    });
    let channel = runtime_channel(runtime_plugin_id);
    let now_ms = millis(now);
    with_ledger_lock(ledger, project_id, |store| {
        let rows = list_ledger(store, project_id)?;
        validate_reservations(&rows)?;
        let state = active_state(&rows, runtime_plugin_id, &config, now_ms);
        let mut per_agent = BTreeMap::new();
        for item in &state.items {
            if let Some(agent) = field_str(item, "agentId") {
                *per_agent.entry(agent).or_insert(0) += 1;
            }
        }
        let used = state.items.len() as u64;
        let remaining = policy.as_ref().and_then(|c| c.max_turns.checked_sub(used));
        Ok(BudgetStatus {
            channel,
            used,
            max: policy.as_ref().map(|c| c.max_turns),
            remaining,
            window_start: state.window_start.map(system_time_millis),
            window_ends: state.window_ends.map(system_time_millis),
            per_agent,
            held_messages: Vec::new(),
        })
    })
}

pub(super) fn budget_by_channel(
    status: &std::collections::BTreeMap<String, crate::budget::BudgetStatus>,
) -> std::collections::BTreeMap<String, crate::budget::BudgetChannelGroup> {
    let mut groups: BTreeMap<String, BudgetChannelGroup> = BTreeMap::new();
    for (runtime, row) in status {
        let channel = row.channel.clone().unwrap_or_else(|| "unknown".into());
        let entry = groups.entry(channel).or_insert_with(|| BudgetChannelGroup {
            runtimes: Vec::new(),
            used: 0,
            max: 0,
        });
        entry.runtimes.push(runtime.clone());
        entry.used = entry.used.saturating_add(row.used);
        if let Some(max) = row.max {
            entry.max = entry.max.saturating_add(max);
        }
    }
    for group in groups.values_mut() {
        group.runtimes.sort();
    }
    groups
}

#[path = "reset.rs"]
mod reset;
pub(super) use reset::{reset_budget, reset_budget_with_held_lock};
