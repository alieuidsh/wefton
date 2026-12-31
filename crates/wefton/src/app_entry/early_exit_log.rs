//! Latest early-exit diagnostic per runtime under `<data_dir>/logs/`.
//!
//! Written atomically when a runtime exits before answering `initialize`,
//! `session/new`, or its first turn request, and removed when that runtime
//! succeeds. Surfaced by `wefton doctor` as `lastEarlyExit`.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};

const MAX_STDERR_TAIL_BYTES: usize = 2048;

fn safe_name(runtime: &str) -> String {
    runtime
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn path_for(data_dir: &Path, runtime: &str) -> PathBuf {
    data_dir
        .join("logs")
        .join(format!("early-exit-{}.json", safe_name(runtime)))
}

pub(crate) fn clean_tail(raw: &str) -> String {
    let scrubbed = wefton_foundation::redact::scrub_secrets(
        raw,
        &wefton_foundation::redact::held_value_registry(),
    );
    let collapsed = scrubbed
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" | ");
    let collapsed = wefton_contracts::outside_text::escape_control_chars_oneline(collapsed.trim());
    if collapsed.len() <= MAX_STDERR_TAIL_BYTES {
        collapsed
    } else {
        let cut = collapsed.len() - MAX_STDERR_TAIL_BYTES;
        let boundary = (cut..collapsed.len())
            .find(|idx| collapsed.is_char_boundary(*idx))
            .unwrap_or(collapsed.len());
        collapsed[boundary..].to_owned()
    }
}

pub(crate) fn record_error(data_dir: &Path, runtime: &str, error: &WeftonError) {
    let exit_code = match error.details.get("exitCode") {
        Some(JsonValue::Number(JsonNumber::Signed(n))) => Some(*n),
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => i64::try_from(*n).ok(),
        _ => None,
    };
    let signal = match error.details.get("signal") {
        Some(JsonValue::String(s)) if !s.is_empty() => Some(s.as_str()),
        _ => None,
    };
    let method = match error.details.get("method") {
        Some(JsonValue::String(s)) if !s.is_empty() => Some(s.as_str()),
        _ => None,
    };
    let stderr_tail = match error.details.get("stderrTail") {
        Some(JsonValue::String(s)) => clean_tail(s),
        _ => String::new(),
    };
    let reason = match error.details.get("reason") {
        Some(JsonValue::String(s)) => Some(s.as_str()),
        _ => None,
    };
    if matches!(reason, Some("process_exited" | "write_failed"))
        || exit_code.is_some()
        || !stderr_tail.is_empty()
    {
        record(
            data_dir,
            runtime,
            method,
            exit_code,
            signal,
            (!stderr_tail.is_empty()).then_some(stderr_tail.as_str()),
        );
    }
}

pub(crate) fn record(
    data_dir: &Path,
    runtime: &str,
    method: Option<&str>,
    exit_code: Option<i64>,
    signal: Option<&str>,
    stderr_tail: Option<&str>,
) {
    let target = path_for(data_dir, runtime);
    let Some(parent) = target.parent() else {
        return;
    };
    let Ok(pin) = wefton_storage::st_must_exist::pin_data_dir(data_dir) else {
        return;
    };
    if pin.create_below(parent).is_err() {
        return;
    }
    let at_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let tail = stderr_tail.map(clean_tail).filter(|text| !text.is_empty());
    let entry = serde_json::json!({
        "runtime": runtime,
        "method": method,
        "exitCode": exit_code,
        "signal": signal,
        "stderrTail": tail,
        "atUnix": at_unix,
    });
    let Ok(bytes) = serde_json::to_vec(&entry) else {
        return;
    };
    let tmp = parent.join(format!(
        "early-exit-{}.{}.tmp",
        safe_name(runtime),
        std::process::id()
    ));
    if std::fs::write(&tmp, wefton_foundation::redact::scrub_bytes(&bytes)).is_ok() {
        let _ = std::fs::rename(&tmp, &target);
    }
}

pub(crate) fn clear(data_dir: &Path, runtime: &str) {
    let _ = std::fs::remove_file(path_for(data_dir, runtime));
}

pub(crate) fn read(data_dir: &Path, runtime: &str) -> Option<serde_json::Value> {
    let bytes = std::fs::read(path_for(data_dir, runtime)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Also surface the most recent early exit recorded in project run stores
/// (`isolation` or `native-rpc` rows carrying `stderrTail` or a non-zero
/// `exitCode`) when no newer log file exists.
pub(crate) fn latest_for_doctor(data_dir: &Path, runtime: &str) -> Option<serde_json::Value> {
    if let Some(entry) = read(data_dir, runtime) {
        return Some(entry);
    }
    if !data_dir.join("sandbox.json").is_file() {
        return None;
    }
    let state = crate::web_fetch::open_state_ports(data_dir).ok()?;
    let projects = state.store().list("projects", &|_| true).ok()?;
    let mut best: Option<(String, serde_json::Value)> = None;
    for project in projects {
        let Ok(store) = state.project_store(&project.id) else {
            continue;
        };
        for collection in ["isolation", "native-rpc"] {
            let Ok(rows) = store.list(collection, &|row| {
                matches!(row.fields.get("runtimeId"), Some(JsonValue::String(id)) if id == runtime)
                    && matches!(row.fields.get("reason"), Some(JsonValue::String(r)) if r == "process_exited" || r == "write_failed")
            }) else {
                continue;
            };
            for row in rows {
                let at = match row.fields.get("updatedAt") {
                    Some(JsonValue::String(s)) => s.clone(),
                    _ => String::new(),
                };
                if best.as_ref().is_some_and(|(prev, _)| prev >= &at) {
                    continue;
                }
                let exit_code = match row.fields.get("exitCode") {
                    Some(JsonValue::Number(JsonNumber::Signed(n))) => Some(*n),
                    Some(JsonValue::Number(JsonNumber::Unsigned(n))) => i64::try_from(*n).ok(),
                    _ => None,
                };
                let signal = match row.fields.get("signal") {
                    Some(JsonValue::String(s)) if !s.is_empty() => Some(s.clone()),
                    _ => None,
                };
                let method = match row.fields.get("earlyExitMethod") {
                    Some(JsonValue::String(s)) if !s.is_empty() => Some(s.clone()),
                    _ => None,
                };
                let stderr_tail = match row.fields.get("stderrTail") {
                    Some(JsonValue::String(s)) => {
                        let cleaned = clean_tail(s);
                        (!cleaned.is_empty()).then_some(cleaned)
                    }
                    _ => None,
                };
                best = Some((
                    at,
                    serde_json::json!({
                        "runtime": runtime,
                        "method": method,
                        "exitCode": exit_code,
                        "signal": signal,
                        "stderrTail": stderr_tail,
                    }),
                ));
            }
        }
    }
    best.map(|(_, value)| value)
}
