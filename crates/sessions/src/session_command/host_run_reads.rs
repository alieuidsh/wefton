use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{StatePorts, StorePort, StoredRecord};

use super::host_run_record::COLLECTION;

fn field_string<'a>(row: &'a StoredRecord, name: &str) -> Option<&'a str> {
    match row.fields.get(name) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    }
}

fn unsigned(value: u64) -> JsonValue {
    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(value))
}

pub fn read_error(code: ErrorCode, reason: &str, en: &str, zh: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".into(), JsonValue::String(reason.into()));
    WeftonError {
        code,
        message: format!("{en} / {zh} (reason: {reason})"),
        details,
    }
}

pub fn require_project_id(project_id: &str) -> Result<(), WeftonError> {
    if project_id.is_empty() {
        return Err(read_error(
            ErrorCode::InvalidInput,
            "project_id_missing",
            "project id is required",
            "需要專案編號",
        ));
    }
    Ok(())
}

fn field_u64(row: &StoredRecord, name: &str) -> Option<u64> {
    match row.fields.get(name) {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(v))) => Some(*v),
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(v))) => {
            u64::try_from(*v).ok()
        }
        Some(JsonValue::String(v)) => v.parse().ok(),
        _ => None,
    }
}

fn field_i64(row: &StoredRecord, name: &str) -> Option<i64> {
    match row.fields.get(name) {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(v))) => {
            i64::try_from(*v).ok()
        }
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(v))) => Some(*v),
        Some(JsonValue::String(v)) => v.parse().ok(),
        _ => None,
    }
}

fn field_strings(row: &StoredRecord, name: &str) -> Vec<String> {
    match row.fields.get(name) {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|v| match v {
                JsonValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

pub fn parse_record_time(value: &str) -> Option<std::time::SystemTime> {
    let (date, time) = value.split_once('T')?;
    let time = time.strip_suffix('Z').unwrap_or(time);
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    if d.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (clock, frac) = time.split_once('.').unwrap_or((time, ""));
    let mut t = clock.split(':');
    let hour: u64 = t.next()?.parse().ok()?;
    let min: u64 = t.next()?.parse().ok()?;
    let sec: u64 = t.next()?.parse().ok()?;
    if t.next().is_some() || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let millis: u64 = if frac.is_empty() {
        0
    } else {
        let mut padded = frac.to_string();
        while padded.len() < 3 {
            padded.push('0');
        }
        padded.chars().take(3).collect::<String>().parse().ok()?
    };
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let secs = days.checked_mul(86400)? + (hour * 3600 + min * 60 + sec) as i64;
    if secs < 0 {
        return None;
    }
    Some(std::time::UNIX_EPOCH + std::time::Duration::new(secs as u64, (millis * 1_000_000) as u32))
}

fn row_time(row: &StoredRecord) -> Option<std::time::SystemTime> {
    field_string(row, "at").and_then(parse_record_time)
}

fn collect(
    store: &dyn StorePort,
    run_id: Option<&str>,
) -> Result<BTreeMap<String, Vec<StoredRecord>>, WeftonError> {
    let rows = store.list(COLLECTION, &|row| {
        run_id.is_none_or(|id| field_string(row, "runId") == Some(id))
    })?;
    let mut grouped: BTreeMap<String, Vec<StoredRecord>> = BTreeMap::new();
    for row in rows {
        let Some(id) = field_string(&row, "runId") else {
            continue;
        };
        grouped.entry(id.to_string()).or_default().push(row);
    }
    Ok(grouped)
}

fn latest_of_kind<'a>(rows: &'a [StoredRecord], kind: &str) -> Option<&'a StoredRecord> {
    rows.iter()
        .filter(|r| field_string(r, "kind") == Some(kind))
        .max_by(|a, b| (row_time(a), a.id.as_str()).cmp(&(row_time(b), b.id.as_str())))
}

pub(super) fn current_attempt_rows(rows: &[StoredRecord]) -> Vec<&StoredRecord> {
    let attempt = rows
        .iter()
        .max_by(|a, b| (row_time(a), a.id.as_str()).cmp(&(row_time(b), b.id.as_str())))
        .and_then(|row| field_string(row, "attemptId"));
    rows.iter()
        .filter(|row| field_string(row, "attemptId") == attempt)
        .collect()
}

/// The newest row of the newest attempt, in the same `(time, id)` order the
/// run reader uses. Writers that close a run must pick through this so the
/// close lands on the attempt the reader reports.
pub(super) fn latest_current_attempt_row(rows: &[StoredRecord]) -> Option<&StoredRecord> {
    current_attempt_rows(rows)
        .into_iter()
        .max_by(|a, b| (row_time(a), a.id.as_str()).cmp(&(row_time(b), b.id.as_str())))
}

// The answer and the native result commit together. The sweep removes the
// checkpoint only after settlement, and may keep it longer for report work.
// Check the receipt for this very turn, never an older reply to its request.
fn delivery_pending(
    store: &dyn StorePort,
    run: &str,
    native: &StoredRecord,
) -> Result<bool, WeftonError> {
    let Some(turn) = field_string(native, "turnId") else {
        return Ok(false);
    };
    let Some(kept) = store.get(super::research_report::intent::COLLECTION, turn)? else {
        return Ok(false);
    };
    if field_string(&kept, "runId") != Some(run)
        || field_string(&kept, "agentId") != field_string(native, "agentId")
        || field_string(&kept, "projectId") != field_string(native, "projectId")
    {
        return Ok(false);
    }
    let (Some(session), Some(message)) = (
        field_string(&kept, "sessionId"),
        field_string(&kept, "messageId"),
    ) else {
        return Ok(true);
    };
    Ok(!super::terminal_notice::settled_for_ids(
        store, session, turn, message,
    )?)
}

fn project_run(
    store: &dyn StorePort,
    run_id: &str,
    rows: &[StoredRecord],
) -> Result<wefton_feature_ports::sessions::RunRecord, WeftonError> {
    use wefton_feature_ports::sessions::{RunFailureSummary, RunLastEvent, RunStatus};
    let invalid = || {
        read_error(
            ErrorCode::IntegrityFailure,
            "run_record_invalid",
            "run record is malformed",
            "執行記錄格式不正確",
        )
    };
    if rows.is_empty() {
        return Err(invalid());
    }
    let rows_owned: Vec<StoredRecord> = current_attempt_rows(rows).into_iter().cloned().collect();
    let rows = rows_owned.as_slice();
    let latest = rows
        .iter()
        .max_by(|a, b| (row_time(a), a.id.as_str()).cmp(&(row_time(b), b.id.as_str())))
        .ok_or_else(invalid)?;
    let agent_id = field_string(latest, "agentId")
        .ok_or_else(invalid)?
        .to_string();
    let project_id = field_string(latest, "projectId").map(str::to_string);
    let model = match latest.fields.get("model") {
        Some(JsonValue::String(v)) => Some(v.clone()),
        _ => None,
    };
    let effort = match latest.fields.get("effort") {
        Some(JsonValue::String(v)) => Some(v.clone()),
        _ => None,
    };
    let started_at = rows.iter().filter_map(row_time).min();
    let last_activity_at = rows.iter().filter_map(row_time).max();
    let iso = latest_of_kind(rows, "isolation");
    let native = latest_of_kind(rows, "native-rpc");
    let delivery = latest_of_kind(rows, super::host_run_record::REPLY_DELIVERY);
    let cleanup = latest_of_kind(rows, "cleanup");
    let owned = latest_of_kind(rows, "owned-process-tree");
    let event = delivery.or(native);
    let event_result = event.and_then(|r| field_string(r, "result"));
    let event_phase = event.and_then(|r| field_string(r, "kind"));
    let terminal = cleanup.is_some_and(|r| field_string(r, "result") == Some("verified_stopped"))
        || matches!(
            event_result,
            Some("completed" | "timed_out" | "cancelled" | "failed" | "error")
        );
    // An end-of-run close that could not be confirmed fails the run but does not
    // hold the seat: every sandbox starts with --unshare-pid and
    // --die-with-parent, so nothing inside it outlives the process that ran it.
    let unconfirmed =
        cleanup.is_some_and(|r| field_string(r, "result") == Some("cleanup_unconfirmed"));
    let pending = match (delivery, native, event_result) {
        (None, Some(row), Some("completed")) if !unconfirmed => {
            delivery_pending(store, run_id, row)?
        }
        _ => false,
    };
    let status = if unconfirmed {
        RunStatus::Failed
    } else if pending {
        RunStatus::Running
    } else if let Some(result) = event_result {
        match result {
            "completed" => RunStatus::Done,
            _ => RunStatus::Failed,
        }
    } else if terminal || iso.is_some_and(|r| field_string(r, "result") == Some("refused")) {
        RunStatus::Failed
    } else {
        RunStatus::Running
    };
    let ended_at = if terminal && !pending {
        delivery
            .and_then(row_time)
            .or_else(|| cleanup.and_then(row_time))
            .or_else(|| native.and_then(row_time))
    } else {
        None
    };
    let exit_code = native.and_then(|r| field_i64(r, "exitCode"));
    let request_ids = native
        .map(|r| field_strings(r, "requestMessageIds"))
        .unwrap_or_default();
    let mut natives: Vec<&StoredRecord> = rows
        .iter()
        .filter(|r| field_string(r, "kind") == Some("native-rpc"))
        .collect();
    natives.sort_by_key(|r| row_time(r));
    let turn_ids: Vec<String> = natives
        .iter()
        .filter_map(|r| field_string(r, "turnId").map(str::to_string))
        .collect();
    let pending_reason = pending.then_some("reply_delivery_pending");
    let event_result = pending_reason.or(event_result);
    let reason_code = if let Some(reason) = pending_reason {
        Some(reason.to_owned())
    } else {
        [delivery, native, iso, cleanup]
            .into_iter()
            .flatten()
            .find_map(|r| match field_string(r, "reason") {
                Some(v) if v != "none" => Some(v.to_string()),
                _ => None,
            })
    };
    let failure_summary = if status == RunStatus::Failed {
        Some(RunFailureSummary {
            phase: event_phase.unwrap_or("run").to_string(),
            exit_code,
            exit_code_hex: None,
            exit_code_name: None,
            run_id: run_id.to_string(),
            log_path: String::new(),
            last_event: Some(RunLastEvent {
                event: event_result.map(str::to_string),
                at: event.and_then(|r| field_string(r, "at").map(str::to_string)),
                phase: Some(event_phase.unwrap_or("native-rpc").into()),
                reason: reason_code.clone(),
            }),
            message_outcome: reason_code.clone().unwrap_or_else(|| "unknown".into()),
            write_state: cleanup
                .and_then(|r| field_string(r, "result"))
                .unwrap_or("not_closed")
                .to_string(),
            status: "failed".into(),
        })
    } else {
        None
    };
    let mut details = BTreeMap::from([
        (
            "sessionId".into(),
            JsonValue::String(
                field_string(latest, "sessionId")
                    .unwrap_or_default()
                    .to_string(),
            ),
        ),
        (
            "attemptId".into(),
            JsonValue::String(
                field_string(latest, "attemptId")
                    .unwrap_or_default()
                    .to_string(),
            ),
        ),
        (
            "runtimeId".into(),
            JsonValue::String(
                field_string(latest, "runtimeId")
                    .unwrap_or_default()
                    .to_string(),
            ),
        ),
        (
            "turnIds".into(),
            JsonValue::Array(turn_ids.iter().cloned().map(JsonValue::String).collect()),
        ),
        (
            "requestMessageIds".into(),
            JsonValue::Array(request_ids.iter().cloned().map(JsonValue::String).collect()),
        ),
    ]);
    if let Some(native) = native {
        for name in [
            "packLayer1Bytes",
            "packLayer2Bytes",
            "packLayer3InlinedBytes",
            "packLayer3AvailableBytes",
            "packFramingBytes",
        ] {
            if let Some(value) = field_u64(native, name) {
                details.insert(name.into(), unsigned(value));
            }
        }
    }
    let details = JsonValue::Object(details);
    Ok(wefton_feature_ports::sessions::RunRecord {
        model,
        effort,
        run_id: run_id.to_string(),
        project_id,
        agent_id,
        status,
        started_at,
        last_activity_at,
        last_event: event_result.map(str::to_string),
        failure_summary,
        ended_at,
        exit_code,
        held: false,
        held_reason: None,
        request_message_id: request_ids.first().cloned(),
        reply_message_id: None,
        reply: None,
        reply_type: None,
        task_status: None,
        older_reply: false,
        pid: owned
            .and_then(|r| field_u64(r, "rootPid"))
            .and_then(|v| u32::try_from(v).ok()),
        log_path: None,
        reason_code,
        next_step: None,
        withdrawal_reason: None,
        message: None,
        details,
    })
}

pub fn read_run(
    store: &dyn StorePort,
    run_id: &str,
) -> Result<Option<wefton_feature_ports::sessions::RunRecord>, WeftonError> {
    let grouped = collect(store, Some(run_id))?;
    match grouped.get(run_id) {
        Some(rows) => Ok(Some(project_run(store, run_id, rows)?)),
        None => Ok(None),
    }
}

pub fn list_runs(
    store: &dyn StorePort,
) -> Result<Vec<wefton_feature_ports::sessions::RunRecord>, WeftonError> {
    let grouped = collect(store, None)?;
    let mut runs = Vec::new();
    for (run_id, rows) in &grouped {
        runs.push(project_run(store, run_id, rows)?);
    }
    runs.sort_by(|a, b| {
        (b.last_activity_at, b.run_id.clone()).cmp(&(a.last_activity_at, a.run_id.clone()))
    });
    Ok(runs)
}

pub fn run_durations_for(
    store: &dyn StorePort,
    run_ids: &[String],
) -> Result<Vec<wefton_feature_ports::sessions::RunDuration>, WeftonError> {
    let grouped = collect(store, None)?;
    let mut out = Vec::new();
    for run_id in run_ids {
        let Some(rows) = grouped.get(run_id) else {
            out.push(wefton_feature_ports::sessions::RunDuration {
                run_id: run_id.clone(),
                turn_ids: Vec::new(),
                started_at: None,
                ended_at: None,
                duration_ms: None,
                reason: Some("run_record_missing".into()),
            });
            continue;
        };
        let record = project_run(store, run_id, rows)?;
        let mut natives: Vec<&StoredRecord> = current_attempt_rows(rows)
            .into_iter()
            .filter(|r| field_string(r, "kind") == Some("native-rpc"))
            .collect();
        natives.sort_by_key(|r| row_time(r));
        let turn_ids: Vec<String> = natives
            .iter()
            .filter_map(|r| field_string(r, "turnId").map(str::to_string))
            .collect();
        let mut total: Option<u64> = None;
        for row in &natives {
            if let Some(ms) = field_u64(row, "durationMs") {
                total = Some(total.unwrap_or(0).saturating_add(ms));
            }
        }
        out.push(wefton_feature_ports::sessions::RunDuration {
            run_id: run_id.clone(),
            turn_ids,
            started_at: record.started_at,
            ended_at: record.ended_at,
            duration_ms: total,
            reason: if total.is_none() {
                Some("run_duration_missing".into())
            } else {
                None
            },
        });
    }
    Ok(out)
}

pub const USAGE_EVENT_COLLECTION: &str = "usage-lifecycle-events";

pub fn latest_event_for(
    store: &dyn StorePort,
    project_id: &str,
) -> Result<Option<wefton_contracts::usage_outcome_records::UsageLifecycleEvent>, WeftonError> {
    use wefton_contracts::usage_outcome_records::{UsageLifecycleEvent, UsageLifecycleKind};
    let invalid = || {
        read_error(
            ErrorCode::IntegrityFailure,
            "usage_event_invalid",
            "usage lifecycle event is malformed",
            "用量生命週期事件格式不正確",
        )
    };
    let rows = store.list(USAGE_EVENT_COLLECTION, &|row| {
        field_string(row, "projectId") == Some(project_id)
    })?;
    let Some(row) = rows.into_iter().max_by(|a, b| {
        (
            field_string(a, "observedAt").and_then(parse_record_time),
            a.id.clone(),
        )
            .cmp(&(
                field_string(b, "observedAt").and_then(parse_record_time),
                b.id.clone(),
            ))
    }) else {
        return Ok(None);
    };
    let event = match field_string(&row, "kind") {
        Some("runner_tick") => UsageLifecycleKind::RunnerTick,
        Some("leader_turn_start") => UsageLifecycleKind::LeaderTurnStart,
        _ => return Err(invalid()),
    };
    let observed_at_utc = field_string(&row, "observedAt")
        .and_then(parse_record_time)
        .ok_or_else(invalid)?;
    let evaluation_id = field_string(&row, "evaluationId")
        .filter(|value| !value.is_empty())
        .ok_or_else(invalid)?
        .to_string();
    let current_leader_id = match row.fields.get("currentLeaderId") {
        Some(JsonValue::String(value)) => Some(value.clone()),
        Some(JsonValue::Null) | None => None,
        _ => return Err(invalid()),
    };
    let active_work = match row.fields.get("activeWork") {
        Some(JsonValue::Bool(value)) => Some(*value),
        Some(JsonValue::Null) | None => None,
        _ => return Err(invalid()),
    };
    Ok(Some(UsageLifecycleEvent {
        event_id: field_string(&row, "eventId")
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| row.id.clone()),
        project_id: project_id.to_string(),
        event,
        current_leader_id,
        active_work,
        evaluation_id,
        observed_at_utc,
    }))
}

pub fn request_status_for(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    request_message_id: &str,
) -> Result<Option<JsonValue>, WeftonError> {
    let store = state.project_store(project_id)?;
    let refused = store
        .get("messages", request_message_id)?
        .is_some_and(|row| {
            row.fields.get("project_id") == Some(&JsonValue::String(project_id.into()))
                && row.fields.get("delivery_state") == Some(&JsonValue::String("FAILED".into()))
                && row.fields.get("outcome") == Some(&JsonValue::String("model_not_found".into()))
                && wefton_state_ports::stall_zero::ModelFlags::message_names_choice(&row.fields)
        });
    let runs = list_runs(store)?;
    let (reply_id, older_reply) =
        wefton_messages::msg_query::request_reply(state.store(), project_id, request_message_id)?;
    if !refused && runs.is_empty() && reply_id.is_none() && !older_reply {
        return Ok(None);
    }
    let state = |r: &wefton_feature_ports::sessions::RunRecord| match r.status {
        wefton_feature_ports::sessions::RunStatus::Running => "running",
        wefton_feature_ports::sessions::RunStatus::Done => "done",
        wefton_feature_ports::sessions::RunStatus::Failed => "failed",
        wefton_feature_ports::sessions::RunStatus::Skipped => "skipped",
    };
    let has_request = |r: &wefton_feature_ports::sessions::RunRecord| {
        r.request_message_id.as_deref() == Some(request_message_id)
            || matches!(&r.details, JsonValue::Object(fields) if matches!(fields.get("requestMessageIds"), Some(JsonValue::Array(ids)) if ids.iter().any(|v| v == &JsonValue::String(request_message_id.into()))))
    };
    let run = runs.iter().find(|r| has_request(r));
    let state_text = if refused {
        "failed"
    } else if reply_id.is_some() {
        run.map_or("done", state)
    } else if let Some(run) = run {
        state(run)
    } else if older_reply {
        "older_reply"
    } else {
        "unknown"
    };
    Ok(Some(JsonValue::Object(BTreeMap::from([
        ("project_id".into(), JsonValue::String(project_id.into())),
        (
            "request_message_id".into(),
            JsonValue::String(request_message_id.into()),
        ),
        (
            "reply_message_id".into(),
            reply_id.map_or(JsonValue::Null, JsonValue::String),
        ),
        ("task_status".into(), JsonValue::Null),
        ("older_reply".into(), JsonValue::Bool(older_reply)),
        (
            "run_id".into(),
            run.map_or(JsonValue::Null, |run| JsonValue::String(run.run_id.clone())),
        ),
        ("state".into(), JsonValue::String(state_text.into())),
    ]))))
}

pub fn runner_summary_for(
    store: &dyn StorePort,
    project_id: &str,
) -> Result<JsonValue, WeftonError> {
    let runs = list_runs(store)?;
    let count = |want: wefton_feature_ports::sessions::RunStatus| {
        runs.iter().filter(|r| r.status == want).count() as u64
    };
    use wefton_feature_ports::sessions::RunStatus;
    let running: Vec<JsonValue> = runs
        .iter()
        .filter(|r| r.status == RunStatus::Running)
        .map(|r| JsonValue::String(r.run_id.clone()))
        .collect();
    Ok(JsonValue::Object(BTreeMap::from([
        ("project_id".into(), JsonValue::String(project_id.into())),
        ("running".into(), JsonValue::Array(running.clone())),
        (
            "running_count".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                running.len() as u64,
            )),
        ),
        (
            "total_runs".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                runs.len() as u64,
            )),
        ),
        (
            "by_status".into(),
            JsonValue::Object(BTreeMap::from([
                ("running".into(), unsigned(count(RunStatus::Running))),
                ("done".into(), unsigned(count(RunStatus::Done))),
                ("failed".into(), unsigned(count(RunStatus::Failed))),
                ("skipped".into(), unsigned(count(RunStatus::Skipped))),
            ])),
        ),
        ("active_work".into(), JsonValue::Bool(!running.is_empty())),
    ])))
}

pub fn find_run(
    state: &dyn StatePorts,
    project_ids: &[String],
    run_id: &str,
) -> Result<Option<wefton_feature_ports::sessions::RunRecord>, WeftonError> {
    for project in project_ids {
        let store = state.project_store(project)?;
        if let Some(record) = read_run(store, run_id)? {
            return Ok(Some(record));
        }
    }
    Ok(None)
}

pub fn find_run_projects(
    state: &dyn StatePorts,
    projects: Vec<wefton_feature_ports::projects::ProjectRecord>,
    run_id: &str,
) -> Result<Option<wefton_feature_ports::sessions::RunRecord>, WeftonError> {
    let ids: Vec<String> = projects.into_iter().map(|project| project.id).collect();
    find_run(state, &ids, run_id)
}

pub fn project_ids_for(
    explicit: Option<&str>,
    all: Vec<String>,
) -> Result<Vec<String>, WeftonError> {
    match explicit {
        Some(value) if !value.is_empty() => Ok(vec![value.to_string()]),
        Some(_) => Err(read_error(
            ErrorCode::InvalidInput,
            "project_id_missing",
            "project id is required",
            "需要專案編號",
        )),
        None => Ok(all),
    }
}

pub fn agent_runs_for(
    state: &dyn StatePorts,
    project_ids: &[String],
    agent: Option<&str>,
    finalize: Option<&str>,
) -> Result<Vec<wefton_feature_ports::sessions::RunListRow>, WeftonError> {
    use wefton_feature_ports::sessions::{FinalizeOutcome, RunListRow, RunStatus};
    let mut runs = Vec::new();
    for project in project_ids {
        let store = state.project_store(project)?;
        for run in list_runs(store)? {
            if agent.is_none_or(|want| run.agent_id == want) {
                runs.push(run);
            }
        }
    }
    runs.sort_by(|a, b| {
        (b.last_activity_at, b.run_id.clone()).cmp(&(a.last_activity_at, a.run_id.clone()))
    });
    if let Some(target) = finalize {
        let run = runs
            .into_iter()
            .find(|run| run.run_id == target)
            .ok_or_else(|| {
                read_error(
                    ErrorCode::NotFound,
                    "run_not_found",
                    "run not found",
                    "找不到執行記錄",
                )
            })?;
        let outcome = if run.status == RunStatus::Running {
            FinalizeOutcome::NotRequested
        } else {
            FinalizeOutcome::AlreadyFinal
        };
        return Ok(vec![RunListRow {
            run,
            finalize: outcome,
        }]);
    }
    Ok(runs
        .into_iter()
        .map(|run| RunListRow {
            run,
            finalize: FinalizeOutcome::NotRequested,
        })
        .collect())
}
