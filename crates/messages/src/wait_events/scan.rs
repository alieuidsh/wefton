use std::collections::BTreeMap;
use wefton_contracts::outside_text::{Outside, Screen};
use wefton_feature_ports::task_wait::{
    ReviewWait, question_statement, review_situation, review_statement,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_state_ports::store::StoredRecord;

pub(crate) fn held() -> wefton_foundation::redact::HeldValueRegistry {
    wefton_foundation::redact::held_value_registry()
}

pub(crate) fn scrub_text(text: &str) -> String {
    wefton_foundation::redact::scrub_secrets(text, &held())
}

pub(crate) fn scrub_value(value: &JsonValue) -> JsonValue {
    match value {
        JsonValue::String(text) => {
            JsonValue::String(wefton_foundation::redact::scrub_secrets(text, &held()))
        }
        JsonValue::Array(items) => JsonValue::Array(items.iter().map(scrub_value).collect()),
        JsonValue::Object(map) => JsonValue::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), scrub_value(item)))
                .collect(),
        ),
        other => other.clone(),
    }
}

pub(crate) fn refusal(code: ErrorCode, reason: &str, message: &str) -> WeftonError {
    wefton_error(
        code,
        message,
        &BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]),
        &held(),
    )
}

pub(crate) fn text_of(value: &JsonValue) -> Option<&str> {
    match value {
        JsonValue::String(text) => Some(text.as_str()),
        _ => None,
    }
}

pub(crate) fn u64_field(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<u64> {
    match fields.get(key) {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(value))) => {
            Some(*value)
        }
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(value))) => {
            u64::try_from(*value).ok()
        }
        _ => None,
    }
}

pub(crate) fn system_ms(at: std::time::SystemTime) -> u64 {
    u128::min(
        at.duration_since(std::time::UNIX_EPOCH)
            .map(|span| span.as_millis())
            .unwrap_or(u64::MAX as u128),
        u64::MAX as u128,
    ) as u64
}

pub(crate) fn parse_iso_ms(text: &str) -> Option<u64> {
    let (date, time) = text.strip_suffix('Z')?.split_once('T')?;
    let mut date = date.split('-');
    let (year, month, day): (i64, i64, i64) = (
        date.next()?.parse().ok()?,
        date.next()?.parse().ok()?,
        date.next()?.parse().ok()?,
    );
    if date.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (clock, frac) = match time.split_once('.') {
        Some((clock, frac)) => (clock, frac),
        None => (time, ""),
    };
    let mut clock = clock.split(':');
    let (hour, min, sec): (i64, i64, i64) = (
        clock.next()?.parse().ok()?,
        clock.next()?.parse().ok()?,
        clock.next()?.parse().ok()?,
    );
    if clock.next().is_some() || hour > 23 || min > 59 || sec > 61 {
        return None;
    }
    if !frac.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let mut padded = frac.to_string();
    while padded.len() < 3 {
        padded.push('0');
    }
    let millis: i64 = if frac.is_empty() {
        0
    } else {
        padded[..3].parse().ok()?
    };
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let secs = (era * 146097 + doe - 719468)
        .checked_mul(86400)?
        .checked_add(hour * 3600 + min * 60 + sec)?;
    if secs < 0 {
        return None;
    }
    u64::try_from(secs)
        .ok()?
        .checked_mul(1000)?
        .checked_add(u64::try_from(millis).ok()?)
}

pub(crate) fn agent_name(
    store: &dyn wefton_state_ports::store::StorePort,
    id: &str,
) -> Result<String, WeftonError> {
    let agent = store
        .get("agents", id)
        .map_err(|e| crate::reader::read_error("agents", e))?;
    Ok(Screen::label(Outside::read(
        agent
            .as_ref()
            .and_then(|r| r.fields.get("name"))
            .and_then(text_of)
            .unwrap_or(id),
    )))
}

pub(super) use crate::reader::rows as bounded_rows;

pub(crate) fn ahead(current: &crate::wait_events::WaitCursor) -> WeftonError {
    refusal(
        ErrorCode::Conflict,
        "wait_cursor_ahead",
        &format!(
            "wait cursor ahead of source heads / 等待游標已超前來源: {}",
            crate::wait_events::format_wait_cursor(current)
        ),
    )
}

pub(crate) fn kind_label(kind: &crate::wait_events::WaitEventKind) -> &'static str {
    match kind {
        crate::wait_events::WaitEventKind::Message => "message",
        crate::wait_events::WaitEventKind::UsageAlert => "usage_alert",
        crate::wait_events::WaitEventKind::TaskReported => "task_reported",
        crate::wait_events::WaitEventKind::TaskBlocked => "task_blocked",
        crate::wait_events::WaitEventKind::TaskFailed => "task_failed",
        crate::wait_events::WaitEventKind::Escalation => "escalation",
        crate::wait_events::WaitEventKind::RunDone => "run_done",
        crate::wait_events::WaitEventKind::RunFailed => "run_failed",
    }
}

pub(crate) fn event_ms(event: &crate::wait_events::WaitEvent) -> u64 {
    event.at.map(system_ms).unwrap_or(0)
}

pub(crate) fn event_rank(event: &crate::wait_events::WaitEvent) -> u64 {
    match event.seq.chars().next() {
        Some('m') => 0,
        Some('a') => 1,
        _ => 2,
    }
}

pub(crate) fn event_seq(event: &crate::wait_events::WaitEvent) -> u64 {
    event.seq[1..].parse().unwrap_or(u64::MAX)
}

pub(crate) fn message_head(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    since: Option<u64>,
) -> Result<u64, WeftonError> {
    let live_head = bounded_rows(store, "messages", &|_| true)?
        .iter()
        .map(crate::msg_send::message_sequence)
        .max()
        .unwrap_or(0);
    // An issued cursor can outlive its message. For a new wait the counter
    // may include an in-flight send that has yet to write its message.
    let Some(since) = since.filter(|seq| *seq > live_head) else {
        return Ok(live_head);
    };
    let durable_head = store
        .get(crate::msg_send::MESSAGE_SEQUENCES, project_id)?
        .as_ref()
        .map_or(0, crate::msg_send::message_sequence);
    if since <= durable_head {
        return Ok(durable_head);
    }
    // Older follow-ups could be archived without advancing the counter.
    let archived_head = bounded_rows(store, "messages-archive", &|row| {
        crate::msg_send::message_sequence(row) >= since
    })?
    .iter()
    .map(crate::msg_send::message_sequence)
    .max()
    .unwrap_or(0);
    Ok(live_head.max(durable_head).max(archived_head))
}

pub(crate) fn audit_head(
    audit: &dyn wefton_state_ports::audit::AuditPort,
) -> Result<u64, WeftonError> {
    Ok(audit
        .read_tail(1, &mut |_| {})?
        .last()
        .map(|record| record.seq)
        .unwrap_or(0))
}

pub(crate) fn run_head(
    store: &dyn wefton_state_ports::store::StorePort,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
) -> Result<u64, WeftonError> {
    let now_ms = system_ms(clock.now());
    Ok(super::runs::run_ends(store, now_ms)?.head_ms)
}

pub(crate) fn is_terminal_row(row: &StoredRecord) -> bool {
    let kind = row.fields.get("kind").and_then(text_of).unwrap_or("");
    let result = row.fields.get("result").and_then(text_of).unwrap_or("");
    (kind == "cleanup" && result == "verified_stopped")
        || (kind == "native-rpc"
            && matches!(
                result,
                "completed" | "timed_out" | "cancelled" | "failed" | "error"
            ))
}

pub(super) fn leader_notice(
    notice: wefton_state_ports::leader_inbox::Notice,
) -> crate::wait_events::WaitEvent {
    crate::wait_events::WaitEvent {
        seq: format!("i{}", scrub_text(&notice.id)),
        kind: crate::wait_events::WaitEventKind::Message,
        agent: Screen::label(Outside::read(&notice.agent)),
        text: Screen::words(Outside::read(&notice.text), None, usize::MAX),
        at: std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_millis(notice.at_ms)),
        record: scrub_value(&JsonValue::Object(BTreeMap::from([
            ("id".into(), JsonValue::String(notice.id)),
            ("kind".into(), JsonValue::String(notice.kind)),
            ("agentId".into(), JsonValue::String(notice.agent)),
            ("text".into(), JsonValue::String(notice.text)),
        ]))),
    }
}

/// Unread BLOCKERs a fresh wait carries along, newest kept past the cap.
const UNREAD_BLOCKER_CAP: usize = 20;

/// A BLOCKER nobody answered yet: never acknowledged, never withdrawn.
/// Reading it through `wait` or `inbox` leaves the state alone, so an
/// unread BLOCKER keeps surfacing on fresh waits until it is answered.
fn is_unread_blocker(fields: &BTreeMap<String, JsonValue>) -> bool {
    if text_of(fields.get("type").unwrap_or(&JsonValue::Null)) != Some("BLOCKER") {
        return false;
    }
    let read = text_of(fields.get("delivery_state").unwrap_or(&JsonValue::Null))
        .map(|state| state.to_ascii_uppercase())
        .is_some_and(|state| state == "ACKNOWLEDGED" || state == "WITHDRAWN");
    !read
}

pub(crate) fn scan_messages(
    store: &dyn wefton_state_ports::store::StorePort,
    agent: Option<&str>,
    after: u64,
    project_id: &str,
    actor_ref: &str,
    reader: &crate::reader::Reader<'_>,
    since: Option<&str>,
) -> Result<Vec<crate::wait_events::WaitEvent>, WeftonError> {
    let unread_failures = since.is_none();
    // A bare sequence explicitly requests history (including the full
    // text link printed for a shortened message). Only resume skips receipts.
    let resume = since.is_some_and(|cursor| cursor.starts_with('m'));
    // The wait never wakes for the waiter's own sends: your own dispatches
    // are not news. A leader (or human operator) also skips the office's
    // sends; anyone else skips only their own.
    let mut rows = bounded_rows(store, "messages", &|row| {
        u64_field(&row.fields, "seq").is_none_or(|n| n > after)
            || (unread_failures && is_unread_blocker(&row.fields))
    })?;
    rows.sort_by_key(|row| u64_field(&row.fields, "seq").unwrap_or(u64::MAX));
    let mut events = Vec::new();
    let mut catch_up = Vec::new();
    for stored in &rows {
        if !reader.may_read(Some(stored)) {
            continue;
        }
        let fields = &stored.fields;
        let Some(seq) = u64_field(fields, "seq") else {
            return Err(refusal(
                ErrorCode::IntegrityFailure,
                "wait_message_invalid",
                "stored message has no seq",
            ));
        };
        // A fresh wait carries unread BLOCKERs along whatever the cursor
        // says, so it never reports "no events" while one lies unread.
        let behind = seq <= after;
        if behind && !(unread_failures && is_unread_blocker(fields)) {
            continue;
        }
        // The office may already have received this mail on a run-only
        // or filtered wait whose message cursor did not advance.
        let delivery = fields.get("delivery_state").and_then(text_of);
        if matches!(delivery, Some("Withdrawn" | "WITHDRAWN"))
            || (resume
                && delivery == Some("ACKNOWLEDGED")
                && reader.may_mark()
                && reader.to_office(stored))
        {
            continue;
        }
        let to = text_of(fields.get("to").unwrap_or(&JsonValue::Null)).unwrap_or_default();
        if agent.is_some_and(|want| to != want) {
            continue;
        }
        let from = text_of(fields.get("from").unwrap_or(&JsonValue::Null)).unwrap_or_default();
        if from == actor_ref
            || reader.own_send(from)
            || !wefton_feature_ports::task_wait::delivery_message(store, stored)?
        {
            continue;
        }
        let kind_text = text_of(fields.get("type").unwrap_or(&JsonValue::Null)).unwrap_or("INFO");
        let body = match fields.get("body") {
            Some(JsonValue::Object(map)) => map.clone(),
            _ => BTreeMap::new(),
        };
        let usage = body.get("kind").and_then(text_of) == Some("usage_alert");
        // BLOCKER, QUESTION and these system notices can carry commands.
        // INFO chatter keeps the shorter preview.
        let whole = matches!(kind_text, "BLOCKER" | "QUESTION")
            || matches!(
                body.get("kind").and_then(text_of),
                Some(
                    "runtime_topic_declined"
                        | "worker_report_unregistered"
                        | "task_report_partial"
                        | "worker_processes_running"
                )
            );
        let detail = body
            .get("text")
            .or_else(|| body.get("summary"))
            .and_then(text_of)
            .unwrap_or("");
        let queued_ms = fields
            .get("queued_at")
            .and_then(text_of)
            .and_then(parse_iso_ms)
            .unwrap_or(0);
        let content = Outside::read(format!("{kind_text}: {detail}"));
        let mut screen = Screen::default();
        let limit = if whole { 2000 } else { 299 };
        let short = Screen::exceeds(&content, usize::MAX, limit);
        screen.outside(content, None, limit);
        if short {
            let before = seq.saturating_sub(1);
            let again = wefton_foundation::next_command::PrintedCommand::wefton(&["wait"])
                .flag("project", project_id)
                .flag("actor", actor_ref)
                .flag("since", before.to_string())
                .flag("for", "message")
                .raw("--json")
                .to_string();
            screen.ours(format!("… Full text / 完整訊息: `{again}`"));
        }
        let event = crate::wait_events::WaitEvent {
            seq: format!("m{seq}"),
            kind: if usage {
                crate::wait_events::WaitEventKind::UsageAlert
            } else {
                crate::wait_events::WaitEventKind::Message
            },
            agent: reader.name(from),
            text: screen.render(),
            at: Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(queued_ms)),
            record: scrub_value(&JsonValue::Object(stored.fields.clone())),
        };
        if behind {
            catch_up.push(event);
        } else {
            events.push(event);
        }
    }
    if catch_up.len() > UNREAD_BLOCKER_CAP {
        catch_up.drain(..catch_up.len() - UNREAD_BLOCKER_CAP);
    }
    events.extend(catch_up);
    Ok(events)
}

fn audit_agent(record: &wefton_state_ports::audit::AuditRecord) -> Option<String> {
    match &record.data {
        JsonValue::Object(data) => data.get("agentId").and_then(text_of).map(str::to_string),
        _ => None,
    }
    .or_else(|| record.actor.strip_prefix("agent:").map(str::to_string))
}

fn task_id_of(record: &wefton_state_ports::audit::AuditRecord) -> &str {
    match &record.data {
        JsonValue::Object(map) => map.get("taskId").and_then(text_of),
        _ => None,
    }
    .or_else(|| match &record.scope {
        JsonValue::Object(map) => map.get("taskId").and_then(text_of),
        _ => None,
    })
    .unwrap_or("-")
}

fn refusal_reason(record: &wefton_state_ports::audit::AuditRecord) -> String {
    match &record.data {
        JsonValue::Object(map) => map.get("reason").and_then(text_of),
        _ => None,
    }
    .unwrap_or("-")
    .to_string()
}

/// The blocked-task event text: the shared per-task statement, like
/// `inbox` and `status` show it. Only a task row that is already gone
/// keeps a local fallback naming the audit's worker.
fn blocked_event_text(
    task: Option<&wefton_state_ports::store::StoredRecord>,
    record: &wefton_state_ports::audit::AuditRecord,
    task_id: &str,
    project_id: &str,
    actor_ref: &str,
) -> String {
    if let Some(task) = task {
        let (text, _) = question_statement(task, project_id, Some(actor_ref));
        let command = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"])
            .arg(task_id)
            .flag("project", project_id)
            .flag("actor", actor_ref)
            .to_string();
        return format!(
            "{text}\nthe leader decides / 領導者決定; full report / 完整報告：{command}"
        );
    }
    let worker = audit_agent(record).unwrap_or_else(|| "-".to_string());
    let command = wefton_foundation::next_command::PrintedCommand::wefton(&["message", "send"])
        .arg(&worker)
        .raw("\"<answer>\"")
        .flag("task", task_id)
        .flag("project", project_id)
        .flag("actor", actor_ref)
        .to_string();
    let mut screen = Screen::default();
    screen.ours(format!(
        "Answer with `{command}`: task {task_id} blocked by its worker {worker} / 用 `{command}` 回答：任務 {task_id} 被工作者 {worker} 阻擋"
    ));
    let show = wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"])
        .arg(task_id)
        .flag("project", project_id)
        .flag("actor", actor_ref)
        .to_string();
    screen.ours(format!(
        "the leader decides / 領導者決定; full report / 完整報告：{show}"
    ));
    screen.render()
}

/// True when a run that answers the review request ended inside this
/// poll's run window: its `run_done` names the verdict already, so the
/// `task.review` audit stays silent. A run that ended earlier reported
/// before the verdict existed, so the audit still speaks.
fn run_reports_request(
    store: &dyn wefton_state_ports::store::StorePort,
    request: &str,
    run_after_ms: u64,
    now_ms: u64,
) -> Result<bool, WeftonError> {
    use wefton_state_ports::store::Bounded;
    let runs = match store.list_bounded(
        "runs",
        &|row| row.fields.get("requestMessageId").and_then(text_of) == Some(request),
        512,
        100_000,
    )? {
        Bounded::Complete(runs) => runs,
        Bounded::Exceeded { .. } => {
            return Err(refusal(
                ErrorCode::Unsupported,
                "wait_run_scan_limit",
                "Too many runs to check / 執行紀錄過多，無法檢查",
            ));
        }
    };
    for row in runs {
        if let Some(id) = row.fields.get("runId").and_then(text_of)
            && crate::wait_events::runs::run_ended_ms(store, id, now_ms)?
                .is_some_and(|ended| ended > run_after_ms)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A turn that never starts (a spawn failure downstream) is a
/// human-visible wait event through the audit cursor, not only a
/// leader-inbox notice the leader claims. Same record, same text.
fn turn_waiting_text(data: &JsonValue) -> String {
    let detail = match data {
        JsonValue::Object(map) => map
            .get("text")
            .or_else(|| map.get("reason"))
            .and_then(text_of)
            .unwrap_or(""),
        _ => "",
    };
    let mut screen = Screen::default();
    screen.ours("turn not started:");
    screen.outside(Outside::read(detail), None, usize::MAX);
    screen.render()
}

fn classify_audit(
    record: &wefton_state_ports::audit::AuditRecord,
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    actor_ref: &str,
    run_after_ms: u64,
    now_ms: u64,
    main: &dyn Fn() -> Option<String>,
) -> Result<Option<(crate::wait_events::WaitEventKind, String)>, WeftonError> {
    use crate::wait_events::WaitEventKind::*;
    let action = record.action.as_str();
    let data = &record.data;
    Ok(if action == "task.report" {
        let id = task_id_of(record);
        let show = wefton_feature_ports::task_wait::show_command(id, project_id, Some(actor_ref));
        Some((
            TaskReported,
            format!("task {id} REPORTED. Next: `{show}` / 任務 {id} 已回報。下一步：`{show}`"),
        ))
    } else if action == "task.report_partial" {
        let id = task_id_of(record);
        let show = wefton_foundation::next_command::command(&[
            "task".into(),
            "show".into(),
            id.into(),
            "--project".into(),
            project_id.into(),
            "--actor".into(),
            actor_ref.into(),
        ]);
        let task = store.get("tasks", id)?;
        let continuation = task
            .as_ref()
            .and_then(|task| crate::task_lifecycle::loopguard::continuation_text(&task.fields));
        let superseded = task
            .as_ref()
            .and_then(|task| task.fields.get("state"))
            .and_then(text_of)
            .filter(|state| !matches!(*state, "ASSIGNED" | "IN_PROGRESS"));
        if let Some(next) = continuation {
            Some((
                TaskReported,
                format!("task {id} PARTIAL: {next}; full report / 完整報告：{show}"),
            ))
        } else if let Some(state) = superseded {
            Some((
                TaskReported,
                format!(
                    "task {id} PARTIAL superseded by state {state} / 任務 {id} 的部分報告已由狀態 {state} 取代; full report / 完整報告：{show}"
                ),
            ))
        } else if task
            .as_ref()
            .is_some_and(|row| row.fields.get("blocked") == Some(&JsonValue::Bool(true)))
        {
            let text = blocked_event_text(task.as_ref(), record, id, project_id, actor_ref);
            Some((TaskBlocked, text))
        } else {
            Some((
                TaskReported,
                format!(
                    "task {id} PARTIAL / 任務 {id} 部分報告: the leader decides / 領導者決定; full report / 完整報告：{show}"
                ),
            ))
        }
    } else if action == "task.worker_blocked" {
        let id = task_id_of(record);
        let task = store.get("tasks", id)?;
        let text = blocked_event_text(task.as_ref(), record, id, project_id, actor_ref);
        Some((TaskBlocked, text))
    } else if matches!(
        action,
        "research.report_failed" | "worker.report_unregistered" | "worker.report_missing"
    ) {
        if matches!(data, JsonValue::Object(map) if map.get("leaderNotified") == Some(&JsonValue::Bool(true)))
        {
            return Ok(None);
        }
        // A refused report is a leader-visible event like task_blocked: the
        // leader learns the report did not register, with the reason code
        // and one bilingual next-step line, once per refusal audit record.
        Some((
            TaskBlocked,
            crate::wait_events::refused_report_text(task_id_of(record), &refusal_reason(record)),
        ))
    } else if action == "directive.task_failed"
        || (action.starts_with("task.")
            && matches!(data, JsonValue::Object(map)
                if map.get("to").and_then(text_of) == Some("FAILED")))
    {
        let id = task_id_of(record);
        let show = wefton_feature_ports::task_wait::show_command(id, project_id, Some(actor_ref));
        Some((
            TaskFailed,
            format!("task {id} FAILED. Next: `{show}` / 任務 {id} 失敗。下一步：`{show}`"),
        ))
    } else if action == "runner.escalated" {
        let reason = match data {
            JsonValue::Object(map) => map.get("reason").and_then(text_of).unwrap_or("-"),
            _ => "-",
        };
        let command = super::status_command("runner", project_id, actor_ref);
        Some((
            Escalation,
            alert_text("runner escalation / 執行器上報", reason, &command),
        ))
    } else if action == "runner.turn_waiting" {
        Some((Escalation, turn_waiting_text(data)))
    } else if matches!(action, "task.review" | "task.repair_confirmed") {
        // A recorded verdict reaches the leader with the next step (T11). A
        // run that reported this review names the verdict already (run_done),
        // so only verdicts without a run surface here. The words are the
        // shared per-task statement, like `inbox` and `status` show it.
        let id = task_id_of(record);
        let verdict = match data {
            JsonValue::Object(map) => map.get("verdict").and_then(text_of),
            _ => None,
        };
        let reviewer = match data {
            JsonValue::Object(map) => map.get("reviewerAgentId").and_then(text_of),
            _ => None,
        }
        .unwrap_or("-");
        let request = match data {
            JsonValue::Object(map) => map.get("requestMessageId").and_then(text_of),
            _ => None,
        };
        if let Some(request) = request
            && run_reports_request(store, request, run_after_ms, now_ms)?
        {
            return Ok(None);
        }
        let task = store.get("tasks", id)?;
        if task
            .as_ref()
            .is_some_and(|t| !wefton_feature_ports::task_wait::delivery_task(t))
        {
            return Ok(None);
        }
        if action == "task.review"
            && let Some(task) = task.as_ref()
            && let Some(pass) = wefton_feature_ports::review_freshness::selected_pass(&task.fields)
            && pass.contains_key("repairConfirmedBy")
            && let JsonValue::Object(data) = data
            && data.get("reviewId") == pass.get("id")
        {
            return Ok(None);
        }
        // One source for what waits: when the task still exists, the
        // statement comes from its present state, never from this
        // record's verdict (live 12-28: a replayed PASS said "Next:
        // promote" while the task awaited repair confirmation).
        let situation = match (verdict, task.as_ref()) {
            (_, Some(task)) if wefton_feature_ports::task_wait::repair_wait(task).is_some() => {
                review_situation(store, task)?
            }
            (Some(verdict), Some(task)) => {
                // The record's verdict is only present when the task still
                // waits on the same review request; a moved-on task reads
                // its present state instead of the stale verdict.
                let moved = match (
                    request,
                    task.fields.get("reviewRequestMessageId").and_then(text_of),
                ) {
                    (Some(recorded), Some(current)) => recorded != current,
                    _ => false,
                };
                if moved {
                    review_situation(store, task)?
                } else {
                    let worker = match task.fields.get("assignee") {
                        Some(JsonValue::String(worker)) if !worker.is_empty() => worker.clone(),
                        _ => String::new(),
                    };
                    ReviewWait::Verdict {
                        reviewer: reviewer.to_string(),
                        verdict: verdict.to_string(),
                        worker,
                    }
                }
            }
            (Some(verdict), None) => ReviewWait::Verdict {
                reviewer: reviewer.to_string(),
                verdict: verdict.to_string(),
                worker: String::new(),
            },
            (None, Some(task)) => review_situation(store, task)?,
            (None, None) => ReviewWait::Awaiting {
                reviewer: reviewer.to_string(),
                request: request.unwrap_or("").to_string(),
            },
        };
        let (mut text, _) = review_statement(
            &situation,
            id,
            task.as_ref(),
            project_id,
            Some(actor_ref),
            main,
        );
        if let Some(task) = task.as_ref()
            && let Some(review) = wefton_feature_ports::task_wait::current_review(store, task)?
            && let Some(notice) = wefton_feature_ports::task_wait::repair_refusal_notice(
                &review.fields,
                id,
                project_id,
                Some(actor_ref),
                actor_ref.starts_with("agent:"),
            )
        {
            text.push(' ');
            text.push_str(&notice);
        }
        let text = if matches!(
            situation,
            ReviewWait::RepairConfirmation {
                leader_reason: Some(_),
                ..
            }
        ) {
            text
        } else {
            Screen::line(text)
        };
        Some((TaskReported, text))
    } else if action == "usage.alert" {
        let detail = match data {
            JsonValue::Object(map) => map
                .get("text")
                .or_else(|| map.get("reason"))
                .and_then(text_of)
                .unwrap_or(""),
            _ => "",
        };
        let command = super::status_command("usage", project_id, actor_ref);
        Some((
            UsageAlert,
            alert_text("usage alert / 用量告警", detail, &command),
        ))
    } else {
        None
    })
}

fn alert_text(label: &str, detail: &str, command: &str) -> String {
    let mut screen = Screen::default();
    screen.ours(label);
    screen.outside(Outside::read(detail), None, usize::MAX);
    screen.ours(format!("Next: `{command}`"));
    screen.render()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn scan_audit(
    audit: &dyn wefton_state_ports::audit::AuditPort,
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    agent: Option<&str>,
    cursor: &crate::wait_events::WaitCursor,
    actor_ref: &str,
    now_ms: u64,
    main: &dyn Fn() -> Option<String>,
) -> Result<(Vec<crate::wait_events::WaitEvent>, Option<u64>), WeftonError> {
    let after = cursor.audit_seq.unwrap_or(0);
    let run_after_ms = cursor.run_ended_ms.unwrap_or(0);
    // Read a bounded tail. A burst during the read may fill the tail:
    // re-read a larger window before reporting any cursor gap.
    let mut limit = 64;
    let records = loop {
        let mut records = audit
            .read_tail(limit, &mut |_| {})
            .map_err(|e| crate::reader::read_error("audit", e))?;
        if records.len() < limit
            || records
                .first()
                .is_some_and(|r| r.seq <= after.saturating_add(1))
        {
            records.retain(|record| record.seq > after);
            break records;
        }
        if limit == 65_536 {
            return Err(refusal(
                ErrorCode::LimitExceeded,
                "wait_scan_limit",
                "audit cannot be read: scan limit exceeded",
            ));
        }
        limit *= 4;
    };
    let gap = records
        .first()
        .filter(|first| first.seq > after.saturating_add(1))
        .map(|first| first.seq);
    let mut events = Vec::new();
    for record in &records {
        let scope_project = match &record.scope {
            JsonValue::Object(scope) => scope.get("projectId").and_then(text_of),
            // Refused report emitters use the project id as the entire scope.
            JsonValue::String(project) => Some(project.as_str()),
            _ => None,
        };
        if scope_project != Some(project_id) {
            continue;
        }
        let Some((kind, text)) = classify_audit(
            record,
            store,
            project_id,
            actor_ref,
            run_after_ms,
            now_ms,
            main,
        )?
        else {
            continue;
        };
        if agent.is_some_and(|want| audit_agent(record).as_deref() != Some(want)) {
            continue;
        }
        let who = audit_agent(record).unwrap_or_else(|| record.actor.clone());
        events.push(crate::wait_events::WaitEvent {
            seq: format!("a{}", record.seq),
            agent: agent_name(store, &who)?,
            text: match (record.action.as_str(), &kind) {
                (
                    "runner.escalated"
                    | "runner.turn_waiting"
                    | "usage.alert"
                    | "task.worker_blocked"
                    | "task.review"
                    | "task.repair_confirmed",
                    _,
                )
                | ("task.report_partial", crate::wait_events::WaitEventKind::TaskBlocked) => text,
                _ => Screen::line(text),
            },
            kind,
            at: Some(record.ts),
            record: scrub_value(&record.raw),
        });
    }
    Ok((events, gap))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_state_ports::audit::AuditRecord;
    use wefton_state_ports::store::{
        AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
        StorePort, StoredRecord, VersionedPatch,
    };

    fn record(action: &str, data: JsonValue) -> AuditRecord {
        AuditRecord {
            seq: 7,
            ts: std::time::SystemTime::UNIX_EPOCH,
            actor: "system:runner".into(),
            action: action.into(),
            scope: JsonValue::Null,
            correlation_id: JsonValue::Null,
            data,
            prev_hash: String::new(),
            hash: String::new(),
            raw: JsonValue::Null,
        }
    }

    /// The `runner.turn_waiting` path reads nothing; every method refuses.
    struct NoStore(&'static str);

    impl StorePort for NoStore {
        fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            if self.0 == collection || self.0 == "all" {
                return Err(WeftonError {
                    code: ErrorCode::IoError,
                    message: "injected get failure".into(),
                    details: Default::default(),
                });
            }
            Ok(Some(StoredRecord {
                id: id.into(),
                version: 1,
                fields: [("task_id".into(), JsonValue::String("task".into()))].into(),
            }))
        }
        fn list(
            &self,
            collection: &str,
            predicate: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            if self.0 == collection || self.0 == "all" {
                return Err(WeftonError {
                    code: ErrorCode::IoError,
                    message: "injected list failure".into(),
                    details: Default::default(),
                });
            }
            let row = StoredRecord {
                id: "run".into(),
                version: 1,
                fields: [
                    ("runId".into(), JsonValue::String("run".into())),
                    (
                        "requestMessageId".into(),
                        JsonValue::String("message".into()),
                    ),
                ]
                .into(),
            };
            Ok(if collection == "runs" && predicate(&row) {
                vec![row]
            } else {
                vec![]
            })
        }
        fn insert(
            &self,
            _: &str,
            _: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            panic!("turn_waiting reads no store")
        }
        fn update(
            &self,
            _: &str,
            _: &str,
            _: Option<u64>,
            _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            panic!("turn_waiting reads no store")
        }
        fn update_many(
            &self,
            _: &str,
            _: &[VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            panic!("turn_waiting reads no store")
        }
        fn delete(
            &self,
            _: &str,
            _: &str,
            _: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            panic!("turn_waiting reads no store")
        }
        fn prune(
            &self,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: bool,
        ) -> Result<Vec<String>, WeftonError> {
            panic!("turn_waiting reads no store")
        }
        fn archive_and_prune(
            &self,
            _: &str,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            panic!("turn_waiting reads no store")
        }
        fn commit_audited(
            &self,
            _: &[AuditedChange],
            _: &[AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            panic!("turn_waiting reads no store")
        }
        fn acquire_file_lock(
            &self,
            _: &::std::path::Path,
            _: &LockOptions,
        ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
            panic!("turn_waiting reads no store")
        }
    }

    fn classify(
        action: &str,
        data: JsonValue,
    ) -> Option<(crate::wait_events::WaitEventKind, String)> {
        classify_audit(
            &record(action, data),
            &NoStore("all"),
            "project_test",
            "human:tester",
            0,
            0,
            &|| None,
        )
        .unwrap()
    }

    #[test]
    fn read_fault_audit_task_is_not_reported_as_absent() {
        for action in ["task.report_partial", "task.worker_blocked", "task.review"] {
            let audit = record(action, JsonValue::Null);
            let result = classify_audit(
                &audit,
                &NoStore("all"),
                "project",
                "human:op",
                0,
                0,
                &|| None,
            );
            assert!(
                matches!(result, Err(error) if error.code == ErrorCode::IoError),
                "{action}"
            );
        }
    }

    #[test]
    fn read_fault_review_run_list_does_not_duplicate_event() {
        assert!(
            matches!(run_reports_request(&NoStore("all"), "request", 0, 1), Err(error) if error.code == ErrorCode::IoError)
        );
    }

    #[test]
    fn read_fault_run_verdict_reads_do_not_look_absent() {
        for collection in ["runs", "messages", "review-records"] {
            let result = super::super::runs::review_verdict(&NoStore(collection), "run");
            assert!(
                matches!(result, Err(error) if error.code == ErrorCode::IoError),
                "{collection}"
            );
        }
    }

    fn object(fields: &[(&str, &str)]) -> JsonValue {
        JsonValue::Object(
            fields
                .iter()
                .map(|(key, value)| ((*key).to_owned(), JsonValue::String((*value).to_owned())))
                .collect(),
        )
    }

    #[test]
    fn turn_waiting_audit_is_a_human_visible_escalation() {
        // T8: the same record the leader inbox gets also surfaces in a
        // human wait through the audit cursor.
        let (kind, text) = classify(
            "runner.turn_waiting",
            object(&[
                ("reason", "turn_not_started"),
                ("text", "message m1 to a1 is still waiting"),
            ]),
        )
        .expect("turn_waiting classifies");
        assert_eq!(kind, crate::wait_events::WaitEventKind::Escalation);
        assert!(text.contains("turn not started"), "{text}");
        assert!(text.contains("still waiting"), "{text}");
        let (_, fallback) = classify(
            "runner.turn_waiting",
            object(&[("reason", "turn_not_started")]),
        )
        .expect("reason falls back");
        assert!(fallback.contains("turn_not_started"), "{fallback}");
        assert!(classify("runner.something_else", JsonValue::Null).is_none());
    }

    #[test]
    fn a338_and_controls_wait_one_line_full() {
        let secret = concat!("s", "k-", "0123456789abcdefghijklmnopqrstuvwxyz012345");
        let raw = format!("host \x1b[2J\x07\rtoken={secret}\n{}", "x".repeat(1800));
        let cleaned = Screen::words(Outside::read(raw), None, usize::MAX);
        assert!(!cleaned.contains('\x1b'), "{cleaned}");
        assert!(!cleaned.contains('\x07'), "{cleaned}");
        assert!(!cleaned.contains('\r'), "{cleaned}");
        assert!(cleaned.contains("\\x1b[2J"), "{cleaned}");
        assert!(!cleaned.contains(secret), "{cleaned}");
        assert!(cleaned.contains("***"), "{cleaned}");

        let notice = leader_notice(wefton_state_ports::leader_inbox::Notice {
            id: "n1".into(),
            kind: "info".into(),
            agent: "ag\x1b[31m".into(),
            text: format!("line\nFORGED\x1b[2J token={secret}"),
            at_ms: 1,
        });
        assert!(!notice.agent.contains('\x1b'));
        assert!(notice.text.contains("\n| FORGED"));
        assert!(!notice.text.contains('\x1b'));
        assert!(!notice.text.contains(secret));
    }

    /// Canned message rows for the fresh-wait catch-up tests.
    struct VecStore {
        messages: Vec<StoredRecord>,
    }

    impl StorePort for VecStore {
        fn get(&self, _: &str, _: &str) -> Result<Option<StoredRecord>, WeftonError> {
            Ok(None)
        }
        fn list(
            &self,
            collection: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            if collection == "messages" {
                return Ok(self.messages.clone());
            }
            Ok(Vec::new())
        }
        fn insert(
            &self,
            _: &str,
            _: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            panic!("read-only fixture")
        }
        fn update(
            &self,
            _: &str,
            _: &str,
            _: Option<u64>,
            _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            panic!("read-only fixture")
        }
        fn update_many(
            &self,
            _: &str,
            _: &[VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            panic!("read-only fixture")
        }
        fn delete(
            &self,
            _: &str,
            _: &str,
            _: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            panic!("read-only fixture")
        }
        fn prune(
            &self,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: bool,
        ) -> Result<Vec<String>, WeftonError> {
            panic!("read-only fixture")
        }
        fn archive_and_prune(
            &self,
            _: &str,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            panic!("read-only fixture")
        }
        fn commit_audited(
            &self,
            _: &[AuditedChange],
            _: &[AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            panic!("read-only fixture")
        }
        fn acquire_file_lock(
            &self,
            _: &::std::path::Path,
            _: &LockOptions,
        ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
            panic!("read-only fixture")
        }
    }

    fn person(store: &VecStore) -> crate::reader::Reader<'static> {
        crate::reader::Reader::load(
            store,
            "p",
            &wefton_policy_rules::rbac::parse_principal("human:op"),
            || Ok(None),
        )
        .unwrap()
    }
    fn message_row(seq: u64, kind: &str, state: &str) -> StoredRecord {
        use wefton_foundation::core_error::JsonNumber;
        StoredRecord {
            id: format!("m{seq}"),
            version: 1,
            fields: [
                (
                    "seq".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(seq)),
                ),
                ("project_id".to_string(), JsonValue::String("p".into())),
                ("from".to_string(), JsonValue::String("w1".to_string())),
                ("to".to_string(), JsonValue::String("leader1".to_string())),
                ("type".to_string(), JsonValue::String(kind.to_string())),
                (
                    "delivery_state".to_string(),
                    JsonValue::String(state.to_string()),
                ),
                (
                    "body".to_string(),
                    JsonValue::Object(
                        [("text".to_string(), JsonValue::String("failed".to_string()))].into(),
                    ),
                ),
            ]
            .into(),
        }
    }

    #[test]
    fn fresh_wait_carries_unread_blockers_behind_the_cursor() {
        let store = VecStore {
            messages: vec![
                message_row(4, "BLOCKER", "ACKNOWLEDGED"),
                message_row(5, "BLOCKER", "ROUTED"),
                message_row(6, "INFO", "ROUTED"),
                message_row(7, "TASK_ASSIGN", "ROUTED"),
            ],
        };
        let fresh =
            scan_messages(&store, None, 10, "p", "human:op", &person(&store), None).unwrap();
        assert_eq!(fresh.len(), 1, "only the unread BLOCKER: {fresh:?}");
        assert_eq!(fresh[0].seq, "m5");
        assert!(fresh[0].text.contains("BLOCKER"), "{}", fresh[0].text);
        let cursor = scan_messages(
            &store,
            None,
            10,
            "p",
            "human:op",
            &person(&store),
            Some("10"),
        )
        .unwrap();
        assert!(cursor.is_empty(), "a cursor wait stays quiet: {cursor:?}");
    }

    #[test]
    fn fresh_wait_catch_up_keeps_the_newest_twenty() {
        let store = VecStore {
            messages: (1..=25)
                .map(|seq| message_row(seq, "BLOCKER", "ROUTED"))
                .collect(),
        };
        let fresh =
            scan_messages(&store, None, 100, "p", "human:op", &person(&store), None).unwrap();
        assert_eq!(fresh.len(), 20);
        assert_eq!(fresh[0].seq, "m6");
        assert_eq!(fresh[19].seq, "m25");
    }

    /// An explicit cursor pages forward and never brings an
    /// earlier blocker back; a fresh wait still carries it, and the
    /// open work stands in `wait`'s open list.
    #[test]
    fn cursor_wait_leaves_an_earlier_blocker_out_while_a_fresh_wait_carries_it() {
        let store = VecStore {
            messages: vec![
                message_row(5, "BLOCKER", "ROUTED"),
                message_row(6, "INFO", "ROUTED"),
            ],
        };
        let cursor = scan_messages(
            &store,
            None,
            10,
            "p",
            "human:op",
            &person(&store),
            Some("10"),
        )
        .unwrap();
        assert!(
            cursor.is_empty(),
            "an explicit cursor never brings an earlier blocker back: {cursor:?}"
        );
        let fresh =
            scan_messages(&store, None, 10, "p", "human:op", &person(&store), None).unwrap();
        assert_eq!(
            fresh.len(),
            1,
            "a fresh wait still carries the unread BLOCKER: {fresh:?}"
        );
        assert_eq!(fresh[0].seq, "m5");
    }
}

#[cfg(test)]
mod report_preview_tests {
    use super::*;

    #[test]
    fn a_long_blocker_keeps_the_whole_reader_command_after_both_caps() {
        let text = format!("BLOCKER: {}\x1b[2J", "long report line\n漢".repeat(2000));
        let mut screen = Screen::default();
        screen.outside(Outside::read(text), None, 1500);
        let command = wefton_foundation::next_command::command(&[
            "task".into(),
            "show".into(),
            "task_report".into(),
            "--project".into(),
            "project_report".into(),
            "--actor".into(),
            "human:ops team".into(),
        ]);
        screen.ours(format!("Full report / 完整報告：{command}"));
        let preview = screen.render();
        assert!(preview.ends_with(&command), "{preview}");
        assert!(!preview.contains('\x1b'));
        assert!(
            preview.contains(" more\nFull report"),
            "the report really was shortened"
        );
    }

    #[test]
    fn an_older_partial_does_not_ask_the_leader_to_act_on_a_finished_task() {
        use wefton_state_ports::store::{InsertRecord, StorePort};
        let store = wefton_testkit::store::FakeStore::new();
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "task_report".into(),
                    fields: [("state".into(), JsonValue::String("DONE".into()))].into(),
                },
            )
            .unwrap();
        let record = wefton_state_ports::audit::AuditRecord {
            seq: 1,
            ts: std::time::UNIX_EPOCH,
            actor: "agent:worker".into(),
            action: "task.report_partial".into(),
            scope: JsonValue::Null,
            correlation_id: JsonValue::Null,
            data: JsonValue::Object(
                [("taskId".into(), JsonValue::String("task_report".into()))].into(),
            ),
            prev_hash: String::new(),
            hash: String::new(),
            raw: JsonValue::Null,
        };
        let (kind, text) =
            classify_audit(&record, &store, "project_report", "human:op", 0, 0, &|| {
                None
            })
            .unwrap()
            .unwrap();
        assert!(matches!(
            kind,
            crate::wait_events::WaitEventKind::TaskReported
        ));
        assert!(text.contains("superseded by state DONE"), "{text}");
        assert!(
            !text.contains("leader decides") && !text.contains("waiting_on_human"),
            "{text}"
        );
        assert!(
            text.ends_with(
                "wefton task show task_report --project project_report --actor human:op"
            ),
            "{text}"
        );
    }
}
