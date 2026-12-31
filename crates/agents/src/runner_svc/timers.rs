use super::*;
use std::collections::BTreeSet;
use std::sync::Arc;
use wefton_state_ports::store::{RecordReader, StorePort};

pub const DEFAULT_FIRST_MINUTES: u64 = 15;
pub const DEFAULT_REPEAT_CAP_MINUTES: u64 = 120;

const COLL_MESSAGES: &str = "messages";
const COLL_TASKS: &str = "tasks";
const COLL_ALERTS: &str = "runner-alerts";
const COLL_AGENTS: &str = "agents";

const KIND_REVIEW: &str = "review_request";
const KIND_REWORK: &str = "rework_request";
const KIND_MESSAGE: &str = "message";
const KIND_SEAT_WAIT: &str = "seat_wait";
const KIND_UNPROMOTED: &str = "unpromoted_pass";

/// Waits without an end repeat on their own schedule: the first notice
/// went out when the wait began, the second follows after 30 minutes,
/// then every 4 hours while the wait stands.
const ENDLESS_FIRST_MINUTES: u64 = 30;
const ENDLESS_REPEAT_MINUTES: u64 = 240;

const KIND_TIMER_ALERT: &str = "timer_alert";

/// Waiting reasons that name a stand, not a transient: while one holds the
/// recipient, the sweeps below alert once per cause instead of every step.
/// A paused agent is deliberately not here: its mail keeps the step
/// schedule the timer tests pin.
const HOLD_REASONS: [&str; 4] = [
    "quota_exhausted",
    "rate_limited",
    "held",
    "budget_exhausted",
];

const NOTICE_KINDS: [&str; 6] = [
    "report_held",
    "task_already_done",
    "task_already_open",
    "review_inconclusive",
    "relay_already_open",
    "reviewer_not_assignable",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerdictRetry {
    Recorded,
    NoVerdict,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimerAlert {
    pub key: String,
    pub item_kind: String,
    pub item_id: String,
    pub step_minutes: u64,
    pub from: String,
    pub sender: String,
    pub to: Option<String>,
    pub task_id: Option<String>,
    pub text: String,
    pub clear_command: String,
}

pub type TimerSend = Arc<dyn Fn(&TimerAlert) -> Result<String, WeftonError> + Send + Sync>;

pub type TimerRetry = Arc<dyn Fn(&str, &str, &str) -> VerdictRetry + Send + Sync>;

pub type LoopSweep = Arc<dyn Fn(&str, SystemTime) -> Result<(), WeftonError> + Send + Sync>;

#[derive(Clone)]
pub struct TimersConfig {
    pub first_minutes: u64,
    pub repeat_cap_minutes: u64,
    pub send: TimerSend,
    pub retry: TimerRetry,
    pub loop_sweep: Option<LoopSweep>,
}

impl RunnerService {
    pub fn with_timers(mut self, timers: TimersConfig) -> Self {
        self.timers = Some(timers);
        self
    }
}

pub(super) fn timers_round(runner: &RunnerService, project_id: &str) -> Result<(), WeftonError> {
    let Some(timers) = &runner.timers else {
        return Ok(());
    };
    let now = now_ms(runner, project_id)?;
    let live = live_runs(RecordReader::Store(runner._state.store()), project_id)?;
    // The wake step of this same round wrote these, so a hold the sweeps
    // see is current as of this round.
    let waiting = waiting_reasons(runner._state.store(), project_id);
    sweep_review_requests(runner, project_id, timers, now, &live, &waiting)?;
    sweep_reported_tasks(runner, project_id, timers, now, &live, &waiting)?;
    sweep_rework_requests(runner, project_id, timers, now, &live, &waiting)?;
    sweep_messages(runner, project_id, timers, now, &live, &waiting)?;
    sweep_endless_waits(runner, project_id, timers, now)?;
    if let Some(loop_sweep) = &timers.loop_sweep {
        loop_sweep(project_id, runner._clock.now())?;
    }
    Ok(())
}

/// The reason token each waiting agent waits with, by agent id. An
/// unreadable row map reads as no waits: the sweeps then alert by step,
/// as if the wait were not classified yet.
fn waiting_reasons(
    store: &dyn StorePort,
    project_id: &str,
) -> std::collections::BTreeMap<String, String> {
    super::wake::read_waiting_rows(RecordReader::Store(store), project_id)
        .unwrap_or_default()
        .into_iter()
        .map(|row| {
            (
                row.agent_id,
                super::wake::waiting_reason_text(&row.reason).to_string(),
            )
        })
        .collect()
}

/// The hold standing over this recipient, if the reason names a stand.
fn hold_over<'a>(
    waiting: &'a std::collections::BTreeMap<String, String>,
    recipient: &str,
) -> Option<&'a str> {
    waiting
        .get(recipient)
        .filter(|reason| HOLD_REASONS.contains(&reason.as_str()))
        .map(String::as_str)
}

/// One alert per cause: the key names the wait instead of a step, so while
/// the hold stands no repeat fires. It never collides with a step key: a
/// step is a number, this is not.
fn hold_alert_key(kind: &str, item: &str, reason: &str) -> String {
    format!("{kind}:{item}:waiting:{reason}")
}

/// Forget this item's hold alerts: the wait changed (or cleared), so a
/// later hold alerts anew. Runs when a step alert fires for the item and
/// when the item is seen unheld, so a hold that flaps inside one step
/// interval still alerts on its return.
fn forget_hold_keys(store: &dyn StorePort, kind: &str, item: &str) -> Result<(), WeftonError> {
    for reason in HOLD_REASONS {
        let key = hold_alert_key(kind, item, reason);
        let Some(row) = store.get(COLL_ALERTS, &key)? else {
            continue;
        };
        match store.delete(COLL_ALERTS, &key, Some(row.version)) {
            Ok(_) => {}
            Err(error) if matches!(error.code, ErrorCode::Conflict | ErrorCode::NotFound) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn hold_status_command(project_id: &str) -> String {
    wefton_foundation::next_command::PrintedCommand::wefton(&["status"])
        .flag("project", project_id)
        .to_string()
}

/// The one alert for a held item: it names the wait and where it stands,
/// never `runner start` — the runner that writes this already runs.
fn hold_text(item_en: &str, item_zh: &str, reason: &str, status: &str) -> String {
    format!(
        "Timers: {item_en} waits ({reason}); the runner already runs, so this alerts once until the wait changes. See `{status}` / 定時器：{item_zh}等待中（{reason}）；執行器已在運行，在等待改變前只告警一次。請見 `{status}`"
    )
}

fn live_runs(store: RecordReader<'_>, project_id: &str) -> Result<BTreeSet<String>, WeftonError> {
    let rows = store.list(COLL_RUNNING, &|row| {
        field_str(row, "project_id").as_deref() == Some(project_id)
    })?;
    Ok(rows
        .iter()
        .filter_map(|row| field_str(row, "message_id"))
        .filter(|id| !id.is_empty())
        .collect())
}

fn timer_thresholds(runner: &RunnerService) -> (u64, u64) {
    match &runner.timers {
        Some(timers) => (
            timers.first_minutes.max(1),
            timers.repeat_cap_minutes.max(1),
        ),
        None => (DEFAULT_FIRST_MINUTES, DEFAULT_REPEAT_CAP_MINUTES),
    }
}

/// True while a timer sweep still watches an item whose alert has not fired:
/// either the item is younger than the first alert step, or its latest due
/// step has no recorded alert. The runner must stay resident until the alert
/// fires; after that the item stops counting until a later step comes due.
/// Endless reminders keep the runner resident between alerts too.
/// Items without a timestamp are skipped, exactly like the sweeps skip them.
pub(super) fn timer_work_pending(
    runner: &RunnerService,
    store: RecordReader<'_>,
    project_id: &str,
) -> Result<bool, WeftonError> {
    let (first, cap) = timer_thresholds(runner);
    let now = super::now_ms(runner, project_id)?;
    let live = live_runs(store, project_id)?;
    let created_at = |row: &StoredRecord| field_str(row, "queued_at");
    let pending_due = |kind: &str, item: &str, created: &str| -> Result<bool, WeftonError> {
        let start = match time_from_iso(created) {
            Some(start) => start,
            None => return Ok(false),
        };
        let age = now.saturating_sub(
            u64::try_from(
                start
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or_default(),
            )
            .unwrap_or(u64::MAX),
        ) / 60_000;
        if age < first {
            return Ok(true);
        }
        let step = match latest_due_step(age, first, cap) {
            Some(step) => step,
            None => return Ok(false),
        };
        Ok(store
            .get(COLL_ALERTS, &alert_key(kind, item, step))?
            .is_none())
    };
    for row in store.list(COLL_MESSAGES, &|row| {
        (is_kind(row, KIND_REVIEW) || is_kind(row, KIND_REWORK)) && is_queued(row)
    })? {
        let id = message_id_of(&row);
        if live.contains(&id) {
            continue;
        }
        if recipient_never_runs(store, &field_str(&row, "to").unwrap_or_default()) {
            continue;
        }
        if field_str(&row, "from").is_none_or(|from| from.is_empty()) {
            continue;
        }
        let kind = if is_kind(&row, KIND_REVIEW) {
            KIND_REVIEW
        } else {
            KIND_REWORK
        };
        if kind == KIND_REVIEW {
            let task_id = task_of(&row);
            let reviewer = field_str(&row, "to").unwrap_or_default();
            if recorded_verdict(store, task_id.as_deref(), &reviewer)? {
                continue;
            }
        } else if let Some(task) =
            task_of(&row).and_then(|task| store.get(COLL_TASKS, &task).transpose())
        {
            let task = task?;
            let rework_rev = body_u64(&row, "reportRevision").unwrap_or(0);
            if field_u64(&task, "reportRevision").unwrap_or(0) > rework_rev
                || field_str(&task, "state").as_deref() != Some("IN_PROGRESS")
            {
                continue;
            }
        }
        let Some(created) = created_at(&row) else {
            continue;
        };
        if pending_due(kind, &id, &created)? {
            return Ok(true);
        }
    }
    for task in store.list(COLL_TASKS, &|row| {
        field_str(row, "state").as_deref() == Some("REPORTED")
    })? {
        let Some(request) = field_str(&task, "reviewRequestMessageId").filter(|id| !id.is_empty())
        else {
            continue;
        };
        let reviewer = field_str(&task, "reviewerAgentId").unwrap_or_default();
        if recipient_never_runs(store, &reviewer) {
            continue;
        }
        if recorded_verdict(store, Some(&task.id), &reviewer)? {
            continue;
        }
        let request_row = store.get(COLL_MESSAGES, &request)?;
        if request_row.as_ref().is_some_and(is_queued) {
            continue;
        }
        if live.contains(&request) {
            continue;
        }
        let created = request_row
            .as_ref()
            .and_then(|row| field_str(row, "queued_at"))
            .or_else(|| field_str(&task, "updatedAt"));
        let Some(created) = created else {
            continue;
        };
        if pending_due(KIND_REVIEW, &request, &created)? {
            return Ok(true);
        }
    }
    for row in store.list(COLL_MESSAGES, &|row| {
        if !actionable_message(row) {
            return false;
        }
        if let Some(task_id) = field_str(row, "task_id")
            && store
                .get("tasks", &task_id)
                .ok()
                .flatten()
                .and_then(|task| field_str(&task, "state"))
                .as_deref()
                == Some("PENDING")
        {
            return false;
        }
        !matches!(
            body_kind(row).as_deref(),
            Some(KIND_REVIEW | KIND_REWORK | KIND_TIMER_ALERT)
        )
    })? {
        let id = message_id_of(&row);
        if live.contains(&id) {
            continue;
        }
        if recipient_never_runs(store, &field_str(&row, "to").unwrap_or_default()) {
            continue;
        }
        let Some(created) = created_at(&row) else {
            continue;
        };
        if pending_due(KIND_MESSAGE, &id, &created)? {
            return Ok(true);
        }
    }
    // Delivery advances the reminder schedule but never ends it. Only
    // losing eligibility ends the wait, including between two alerts.
    for task in store.list(COLL_TASKS, &|row| {
        field_str(row, "state").as_deref() == Some("REPORTED")
    })? {
        if promotion_reminder_start(&task).is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn latest_due_step(age: u64, first: u64, cap: u64) -> Option<u64> {
    if first == 0 || cap == 0 || age < first {
        return None;
    }
    let mut step = first;
    let mut interval = first;
    while interval < cap {
        interval = interval.saturating_mul(2).min(cap);
        if interval == cap {
            break;
        }
        if interval > age {
            return Some(step);
        }
        step = interval;
    }
    if age < step.saturating_add(cap) {
        return Some(step);
    }
    Some(step + ((age - step) / cap) * cap)
}

fn message_id_of(row: &StoredRecord) -> String {
    field_str(row, "message_id").unwrap_or_else(|| row.id.clone())
}

fn body_kind(row: &StoredRecord) -> Option<String> {
    match row.fields.get("body") {
        Some(JsonValue::Object(body)) => match body.get("kind") {
            Some(JsonValue::String(kind)) => Some(kind.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn is_kind(row: &StoredRecord, kind: &str) -> bool {
    body_kind(row).as_deref() == Some(kind)
}

fn is_queued(row: &StoredRecord) -> bool {
    row.fields.get("delivery_state") == Some(&JsonValue::String("QUEUED".into()))
}

fn body_u64(row: &StoredRecord, key: &str) -> Option<u64> {
    match row.fields.get("body") {
        Some(JsonValue::Object(body)) => match body.get(key) {
            Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
            Some(JsonValue::Number(JsonNumber::Signed(n))) if *n >= 0 => u64::try_from(*n).ok(),
            _ => None,
        },
        _ => None,
    }
}

fn task_of(row: &StoredRecord) -> Option<String> {
    field_str(row, "task_id")
        .filter(|id| !id.is_empty())
        .or_else(|| match row.fields.get("body") {
            Some(JsonValue::Object(body)) => match body.get("taskId") {
                Some(JsonValue::String(id)) if !id.is_empty() => Some(id.clone()),
                _ => None,
            },
            _ => None,
        })
}

fn recorded_verdict(
    store: RecordReader<'_>,
    task_id: Option<&str>,
    reviewer: &str,
) -> Result<bool, WeftonError> {
    let Some(task_id) = task_id else {
        return Ok(false);
    };
    if reviewer.is_empty() {
        return Ok(false);
    }
    let Some(task) = store.get(COLL_TASKS, task_id)? else {
        return Ok(false);
    };
    let revision = field_u64(&task, "reportRevision").unwrap_or(1);
    let Some(JsonValue::Array(reviews)) = task.fields.get("reviews") else {
        return Ok(false);
    };
    Ok(reviews.iter().any(|review| {
        let JsonValue::Object(entry) = review else {
            return false;
        };
        entry.get("reviewerAgentId") == Some(&JsonValue::String(reviewer.into()))
            && match entry.get("reportRevision") {
                Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n == revision,
                Some(JsonValue::Number(JsonNumber::Signed(n))) => {
                    u64::try_from(*n).ok() == Some(revision)
                }
                _ => false,
            }
    }))
}

fn due_step(now_ms: u64, created_at: &str, first: u64, cap: u64) -> Option<u64> {
    let start = time_from_iso(created_at)?;
    let start_ms = u64::try_from(start.duration_since(UNIX_EPOCH).ok()?.as_millis()).ok()?;
    latest_due_step(now_ms.saturating_sub(start_ms) / 60_000, first, cap)
}

fn alert_key(kind: &str, item: &str, step: u64) -> String {
    format!("{kind}:{item}:{step}")
}

fn send_alert(
    runner: &RunnerService,
    project_id: &str,
    timers: &TimersConfig,
    alert: &TimerAlert,
) -> Result<(), WeftonError> {
    let store = runner._state.store();
    if store.get(COLL_ALERTS, &alert.key)?.is_some() {
        return Ok(());
    }
    if alert.to.is_none() {
        let text = wefton_foundation::redact::scrub_secrets(
            &alert.text,
            &wefton_foundation::redact::held_value_registry(),
        );
        let event = wefton_state_ports::store::AuditedChange::Insert {
            collection: COLL_ALERTS.into(),
            record: InsertRecord {
                id: alert.key.clone(),
                fields: BTreeMap::from([
                    ("kind".into(), JsonValue::String(alert.item_kind.clone())),
                    ("item".into(), JsonValue::String(alert.item_id.clone())),
                    (
                        "step".into(),
                        JsonValue::Number(JsonNumber::Unsigned(alert.step_minutes)),
                    ),
                    ("text".into(), JsonValue::String(text.clone())),
                ]),
            },
        };
        let inbox = wefton_state_ports::leader_inbox::enqueue(
            store,
            project_id,
            wefton_state_ports::leader_inbox::Notice {
                id: alert.key.clone(),
                kind: "timer_alert".into(),
                agent: alert.from.clone(),
                text,
                at_ms: now_ms(runner, project_id)?,
            },
        )?;
        return match store.commit_batch(&[event, inbox]) {
            Err(error)
                if error.code == ErrorCode::Conflict
                    && store.get(COLL_ALERTS, &alert.key)?.is_some() =>
            {
                Ok(())
            }
            result => result.map(|_| ()),
        };
    }
    let crashed = store.list(COLL_MESSAGES, &|row| {
        row.fields.get("idempotency_key") == Some(&JsonValue::String(alert.key.clone()))
    })?;
    let message_id = if let Some(existing) = crashed.into_iter().next() {
        message_id_of(&existing)
    } else {
        match (timers.send)(alert) {
            Ok(id) => id,
            Err(error) => {
                let mut data = BTreeMap::new();
                data.insert("key".into(), JsonValue::String(alert.key.clone()));
                let code = error.code;
                let message = error.message.clone();
                data.insert(
                    "reason".into(),
                    JsonValue::String(format!("{message} ({code:?})")),
                );
                let _ = super::daemon::record_audit(
                    runner,
                    "system:runner",
                    "runner.timer_alert_failed",
                    project_id,
                    data,
                );
                return Ok(());
            }
        }
    };
    let fields = BTreeMap::from([
        (
            "kind".to_string(),
            JsonValue::String(alert.item_kind.clone()),
        ),
        ("item".to_string(), JsonValue::String(alert.item_id.clone())),
        (
            "step".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(alert.step_minutes)),
        ),
        ("message_id".to_string(), JsonValue::String(message_id)),
    ]);
    match store.insert(
        COLL_ALERTS,
        &InsertRecord {
            id: alert.key.clone(),
            fields,
        },
    ) {
        Ok(_) => Ok(()),
        Err(error) if error.code == ErrorCode::Conflict => Ok(()),
        Err(error) => Err(error),
    }
}

fn review_text(request: &str, task: &str, reviewer: &str, step: u64, clear: &str) -> String {
    format!(
        "Timers: review request {request} for task {task} to reviewer {reviewer} is unconsumed for at least {step} min (alert step {step} min). Inspect the task and follow up with the reviewer. Run `{clear}` / 定時器：審查請求 {request}（任務 {task}，審查者 {reviewer}）已至少 {step} 分鐘無人處理（告警級別 {step} 分鐘）。請查看任務並向審查者追問：`{clear}`"
    )
}

fn review_inspect(project: &str, task: &str) -> String {
    wefton_foundation::next_command::PrintedCommand::wefton(&["task", "show"])
        .arg(task)
        .flag("project", project)
        .to_string()
}

#[allow(clippy::too_many_lines)]
fn sweep_review_requests(
    runner: &RunnerService,
    project_id: &str,
    timers: &TimersConfig,
    now_ms: u64,
    live: &BTreeSet<String>,
    waiting: &std::collections::BTreeMap<String, String>,
) -> Result<(), WeftonError> {
    let store = runner._state.store();
    let rows = store.list(COLL_MESSAGES, &|row| {
        is_kind(row, KIND_REVIEW) && is_queued(row)
    })?;
    for row in rows {
        let id = message_id_of(&row);
        if live.contains(&id) {
            continue;
        }
        let reviewer = field_str(&row, "to").unwrap_or_default();
        if recipient_never_runs(RecordReader::Store(store), &reviewer) {
            continue;
        }
        let task_id = task_of(&row);
        if recorded_verdict(RecordReader::Store(store), task_id.as_deref(), &reviewer)? {
            continue;
        }
        let Some(created) = field_str(&row, "queued_at") else {
            continue;
        };
        let task_name = task_id.as_deref().unwrap_or(id.as_str());
        // A hold over the reviewer: one alert per cause until the wait
        // changes, never a step repeat. A settled reply still records
        // first and ends the wait without any alert.
        if let Some(reason) = hold_over(waiting, &reviewer) {
            if due_step(
                now_ms,
                &created,
                timers.first_minutes,
                timers.repeat_cap_minutes,
            )
            .is_none()
            {
                continue;
            }
            if let Some(task) = task_id.as_deref()
                && matches!(
                    (timers.retry)(project_id, task, &id),
                    VerdictRetry::Recorded
                )
            {
                continue;
            }
            let Some(requester) = field_str(&row, "from").filter(|from| !from.is_empty()) else {
                continue;
            };
            let status = hold_status_command(project_id);
            let text = hold_text(
                &format!("review request {id} for task {task_name} to reviewer {reviewer}"),
                &format!("審查請求 {id}（任務 {task_name}，審查者 {reviewer}）"),
                reason,
                &status,
            );
            send_alert(
                runner,
                project_id,
                timers,
                &TimerAlert {
                    key: hold_alert_key(KIND_REVIEW, &id, reason),
                    item_kind: KIND_REVIEW.into(),
                    item_id: id.clone(),
                    step_minutes: 0,
                    from: if reviewer.is_empty() {
                        requester.clone()
                    } else {
                        reviewer.clone()
                    },
                    sender: requester.clone(),
                    to: Some(requester),
                    task_id,
                    text,
                    clear_command: status,
                },
            )?;
            continue;
        }
        forget_hold_keys(store, KIND_REVIEW, &id)?;
        let Some(step) = due_step(
            now_ms,
            &created,
            timers.first_minutes,
            timers.repeat_cap_minutes,
        ) else {
            continue;
        };
        let key = alert_key(KIND_REVIEW, &id, step);
        if store.get(COLL_ALERTS, &key)?.is_some() {
            continue;
        }
        if let Some(task) = task_id.as_deref()
            && matches!(
                (timers.retry)(project_id, task, &id),
                VerdictRetry::Recorded
            )
        {
            continue;
        }
        let Some(requester) = field_str(&row, "from").filter(|from| !from.is_empty()) else {
            continue;
        };
        let clear = review_inspect(project_id, task_name);
        let text = review_text(&id, task_name, &reviewer, step, &clear);
        send_alert(
            runner,
            project_id,
            timers,
            &TimerAlert {
                key,
                item_kind: KIND_REVIEW.into(),
                item_id: id.clone(),
                step_minutes: step,
                from: if reviewer.is_empty() {
                    requester.clone()
                } else {
                    reviewer.clone()
                },
                sender: requester.clone(),
                to: Some(requester),
                task_id,
                text,
                clear_command: clear,
            },
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn sweep_reported_tasks(
    runner: &RunnerService,
    project_id: &str,
    timers: &TimersConfig,
    now_ms: u64,
    live: &BTreeSet<String>,
    waiting: &std::collections::BTreeMap<String, String>,
) -> Result<(), WeftonError> {
    let store = runner._state.store();
    let tasks = store.list(COLL_TASKS, &|row| {
        field_str(row, "state").as_deref() == Some("REPORTED")
    })?;
    for task in tasks {
        let Some(request) = field_str(&task, "reviewRequestMessageId").filter(|id| !id.is_empty())
        else {
            continue;
        };
        let reviewer = field_str(&task, "reviewerAgentId").unwrap_or_default();
        if recipient_never_runs(RecordReader::Store(store), &reviewer) {
            continue;
        }
        if recorded_verdict(RecordReader::Store(store), Some(&task.id), &reviewer)? {
            continue;
        }
        let request_row = store.get(COLL_MESSAGES, &request)?;
        if request_row.as_ref().is_some_and(is_queued) {
            continue;
        }
        if live.contains(&request) {
            continue;
        }
        let created = request_row
            .as_ref()
            .and_then(|row| field_str(row, "queued_at"))
            .or_else(|| field_str(&task, "updatedAt"));
        let Some(created) = created else {
            continue;
        };
        // A hold over the reviewer: one alert per cause until the wait
        // changes, never a step repeat.
        if let Some(reason) = hold_over(waiting, &reviewer) {
            if due_step(
                now_ms,
                &created,
                timers.first_minutes,
                timers.repeat_cap_minutes,
            )
            .is_none()
            {
                continue;
            }
            if matches!(
                (timers.retry)(project_id, &task.id, &request),
                VerdictRetry::Recorded
            ) {
                continue;
            }
            let requester = request_row
                .as_ref()
                .and_then(|row| field_str(row, "from"))
                .filter(|from| !from.is_empty())
                .or_else(|| field_str(&task, "creator").filter(|creator| !creator.is_empty()));
            let Some(requester) = requester else {
                continue;
            };
            let status = hold_status_command(project_id);
            let text = hold_text(
                &format!(
                    "review request {request} for task {} to reviewer {reviewer}",
                    task.id
                ),
                &format!("審查請求 {request}（任務 {}，審查者 {reviewer}）", task.id),
                reason,
                &status,
            );
            send_alert(
                runner,
                project_id,
                timers,
                &TimerAlert {
                    key: hold_alert_key(KIND_REVIEW, &request, reason),
                    item_kind: KIND_REVIEW.into(),
                    item_id: request.clone(),
                    step_minutes: 0,
                    from: if reviewer.is_empty() {
                        requester.clone()
                    } else {
                        reviewer.clone()
                    },
                    sender: requester.clone(),
                    to: Some(requester),
                    task_id: Some(task.id.clone()),
                    text,
                    clear_command: status,
                },
            )?;
            continue;
        }
        forget_hold_keys(store, KIND_REVIEW, &request)?;
        let Some(step) = due_step(
            now_ms,
            &created,
            timers.first_minutes,
            timers.repeat_cap_minutes,
        ) else {
            continue;
        };
        let key = alert_key(KIND_REVIEW, &request, step);
        if store.get(COLL_ALERTS, &key)?.is_some() {
            continue;
        }
        if matches!(
            (timers.retry)(project_id, &task.id, &request),
            VerdictRetry::Recorded
        ) {
            continue;
        }
        let requester = request_row
            .as_ref()
            .and_then(|row| field_str(row, "from"))
            .filter(|from| !from.is_empty())
            .or_else(|| field_str(&task, "creator").filter(|creator| !creator.is_empty()));
        let Some(requester) = requester else {
            continue;
        };
        let clear = review_inspect(project_id, &task.id);
        send_alert(
            runner,
            project_id,
            timers,
            &TimerAlert {
                key,
                item_kind: KIND_REVIEW.into(),
                item_id: request.clone(),
                step_minutes: step,
                from: if reviewer.is_empty() {
                    requester.clone()
                } else {
                    reviewer.clone()
                },
                sender: requester.clone(),
                to: Some(requester),
                task_id: Some(task.id.clone()),
                text: review_text(&request, &task.id, &reviewer, step, &clear),
                clear_command: clear,
            },
        )?;
    }
    Ok(())
}

fn rework_text(
    request: &str,
    task: &str,
    round: u64,
    worker: &str,
    step: u64,
    inspect: &str,
) -> String {
    format!(
        "Timers: rework request {request} for task {task} (round {round}) to worker {worker} is unanswered for at least {step} min (alert step {step} min). Check why the turn is waiting with: `{inspect}` / 定時器：重做請求 {request}（任務 {task}，第 {round} 輪，工作者 {worker}）已至少 {step} 分鐘無回應（告警級別 {step} 分鐘）。請查看回合等待原因：`{inspect}`"
    )
}

fn sweep_rework_requests(
    runner: &RunnerService,
    project_id: &str,
    timers: &TimersConfig,
    now_ms: u64,
    live: &BTreeSet<String>,
    waiting: &std::collections::BTreeMap<String, String>,
) -> Result<(), WeftonError> {
    let store = runner._state.store();
    let rows = store.list(COLL_MESSAGES, &|row| {
        is_kind(row, KIND_REWORK) && is_queued(row)
    })?;
    for row in rows {
        let id = message_id_of(&row);
        if live.contains(&id) {
            continue;
        }
        let rework_rev = body_u64(&row, "reportRevision").unwrap_or(0);
        let round = body_u64(&row, "round").unwrap_or(0);
        let answered = match task_of(&row).and_then(|task| store.get(COLL_TASKS, &task).transpose())
        {
            Some(Ok(task)) => {
                field_u64(&task, "reportRevision").unwrap_or(0) > rework_rev
                    || field_str(&task, "state").as_deref() != Some("IN_PROGRESS")
            }
            Some(Err(error)) => return Err(error),
            None => false,
        };
        if answered {
            continue;
        }
        let Some(created) = field_str(&row, "queued_at") else {
            continue;
        };
        let Some(step) = due_step(
            now_ms,
            &created,
            timers.first_minutes,
            timers.repeat_cap_minutes,
        ) else {
            continue;
        };
        let Some(requester) = field_str(&row, "from").filter(|from| !from.is_empty()) else {
            continue;
        };
        let worker = field_str(&row, "to").unwrap_or_default();
        if recipient_never_runs(RecordReader::Store(store), &worker) {
            continue;
        }
        let task_id = task_of(&row);
        let task_name = task_id.as_deref().unwrap_or(id.as_str());
        // A hold over the worker: one alert per cause until the wait
        // changes, never a step repeat.
        if let Some(reason) = hold_over(waiting, &worker) {
            if due_step(
                now_ms,
                &created,
                timers.first_minutes,
                timers.repeat_cap_minutes,
            )
            .is_none()
            {
                continue;
            }
            let status = hold_status_command(project_id);
            let text = hold_text(
                &format!(
                    "rework request {id} for task {task_name} (round {round}) to worker {worker}"
                ),
                &format!("重做請求 {id}（任務 {task_name}，第 {round} 輪，工作者 {worker}）"),
                reason,
                &status,
            );
            send_alert(
                runner,
                project_id,
                timers,
                &TimerAlert {
                    key: hold_alert_key(KIND_REWORK, &id, reason),
                    item_kind: KIND_REWORK.into(),
                    item_id: id.clone(),
                    step_minutes: 0,
                    from: if worker.is_empty() {
                        requester.clone()
                    } else {
                        worker.clone()
                    },
                    sender: requester.clone(),
                    to: Some(requester.clone()),
                    task_id: task_id.clone(),
                    text,
                    clear_command: status,
                },
            )?;
            continue;
        }
        forget_hold_keys(store, KIND_REWORK, &id)?;
        let clear = hold_status_command(project_id);
        let text = rework_text(&id, task_name, round, &worker, step, &clear);
        send_alert(
            runner,
            project_id,
            timers,
            &TimerAlert {
                key: alert_key(KIND_REWORK, &id, step),
                item_kind: KIND_REWORK.into(),
                item_id: id.clone(),
                step_minutes: step,
                from: if worker.is_empty() {
                    requester.clone()
                } else {
                    worker.clone()
                },
                sender: requester.clone(),
                to: Some(requester),
                task_id,
                text,
                clear_command: clear,
            },
        )?;
    }
    Ok(())
}

// A leader is the user's own agent: its mail waits for the user, never for
// the runner, so it is not a stall warning. Only a stored identity-only
// role is excused; unknown recipients and store errors keep alerting.
fn recipient_never_runs(store: RecordReader<'_>, recipient: &str) -> bool {
    !recipient.is_empty()
        && store
            .get(COLL_AGENTS, recipient)
            .ok()
            .flatten()
            .and_then(|agent| field_str(&agent, "role"))
            .is_some_and(|role| wefton_isolation_rules::iso_policy::role_never_runs(&role))
}

fn actionable_message(row: &StoredRecord) -> bool {
    if !is_queued(row) {
        return false;
    }
    let from = field_str(row, "from").unwrap_or_default();
    let to = field_str(row, "to").unwrap_or_default();
    if from.is_empty() || from == to {
        return false;
    }
    if field_str(row, "type").as_deref() == Some("HEARTBEAT") {
        return false;
    }
    if let Some(kind) = body_kind(row)
        && NOTICE_KINDS.contains(&kind.as_str())
    {
        return false;
    }
    true
}

fn message_text(id: &str, sender: &str, recipient: &str, step: u64, inspect: &str) -> String {
    // The sweep runs inside the runner, so "start the runner" is never
    // the fix (live 12-28): the alert names the status that shows why
    // the message waits.
    format!(
        "Timers: message {id} from {sender} to {recipient} sits QUEUED unconsumed for at least {step} min (alert step {step} min). Check why the turn is waiting with: `{inspect}` / 定時器：訊息 {id}（發送者 {sender}，接收者 {recipient}）已在佇列中至少 {step} 分鐘無人處理（告警級別 {step} 分鐘）。請查看回合等待原因：`{inspect}`"
    )
}

fn sweep_messages(
    runner: &RunnerService,
    project_id: &str,
    timers: &TimersConfig,
    now_ms: u64,
    live: &BTreeSet<String>,
    waiting: &std::collections::BTreeMap<String, String>,
) -> Result<(), WeftonError> {
    let store = runner._state.store();
    let rows = store.list(COLL_MESSAGES, &|row| {
        if !actionable_message(row) {
            return false;
        }
        if let Some(task_id) = field_str(row, "task_id")
            && store
                .get("tasks", &task_id)
                .ok()
                .flatten()
                .and_then(|task| field_str(&task, "state"))
                .as_deref()
                == Some("PENDING")
        {
            return false;
        }
        !matches!(
            body_kind(row).as_deref(),
            Some(KIND_REVIEW | KIND_REWORK | KIND_TIMER_ALERT)
        )
    })?;
    for row in rows {
        let id = message_id_of(&row);
        if live.contains(&id) {
            continue;
        }
        let recipient = field_str(&row, "to").unwrap_or_default();
        if recipient_never_runs(RecordReader::Store(store), &recipient) {
            continue;
        }
        let Some(created) = field_str(&row, "queued_at") else {
            continue;
        };
        let sender = field_str(&row, "from").unwrap_or_default();
        // A hold over the recipient: one alert per cause until the wait
        // changes, never a step repeat.
        if let Some(reason) = hold_over(waiting, &recipient) {
            if due_step(
                now_ms,
                &created,
                timers.first_minutes,
                timers.repeat_cap_minutes,
            )
            .is_none()
            {
                continue;
            }
            let status = hold_status_command(project_id);
            let text = hold_text(
                &format!("message {id} from {sender} to {recipient}"),
                &format!("訊息 {id}（發送者 {sender}，接收者 {recipient}）"),
                reason,
                &status,
            );
            send_alert(
                runner,
                project_id,
                timers,
                &TimerAlert {
                    key: hold_alert_key(KIND_MESSAGE, &id, reason),
                    item_kind: KIND_MESSAGE.into(),
                    item_id: id.clone(),
                    step_minutes: 0,
                    from: recipient.clone(),
                    sender: sender.clone(),
                    to: None,
                    task_id: None,
                    text,
                    clear_command: status,
                },
            )?;
            continue;
        }
        forget_hold_keys(store, KIND_MESSAGE, &id)?;
        let Some(step) = due_step(
            now_ms,
            &created,
            timers.first_minutes,
            timers.repeat_cap_minutes,
        ) else {
            continue;
        };
        let clear = hold_status_command(project_id);
        send_alert(
            runner,
            project_id,
            timers,
            &TimerAlert {
                key: alert_key(KIND_MESSAGE, &id, step),
                item_kind: KIND_MESSAGE.into(),
                item_id: id.clone(),
                step_minutes: step,
                from: recipient.clone(),
                sender: sender.clone(),
                to: None,
                task_id: None,
                text: message_text(&id, &sender, &recipient, step, &clear),
                clear_command: clear,
            },
        )?;
    }
    Ok(())
}

/// When the review of this report round started waiting for a seat of
/// another vendor, or `None` when it waits for nothing now. A wish of an
/// older round, a wish beside a recorded verdict, or a wish whose stored
/// reason is a failed start rather than the vendor wait, is not a wait.
fn seat_wait_since(task: &StoredRecord, revision: u64) -> Option<u64> {
    let wish = match task.fields.get("reviewSeatWait") {
        Some(JsonValue::Object(wish)) => wish,
        _ => return None,
    };
    if wish.get("reason")
        != Some(&JsonValue::String(
            wefton_contracts::review_wait::NO_OTHER_VENDOR_SEAT_REASON.into(),
        ))
    {
        return None;
    }
    let wished = match wish.get("revision") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
        Some(JsonValue::Number(JsonNumber::Signed(n))) => u64::try_from(*n).ok()?,
        _ => return None,
    };
    if wished != revision {
        return None;
    }
    match wish.get("since") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
        Some(JsonValue::Number(JsonNumber::Signed(n))) => u64::try_from(*n).ok(),
        _ => None,
    }
}

/// The same question `promote` asks: a selected PASS for the current
/// revision — no advisory verdict, matching revision and parts, eligible
/// reviewer — and the task not promoted yet. Answers close instead of
/// promoting, so they never count. Returns the selected pass.
fn promotable_pass(task: &StoredRecord) -> Option<BTreeMap<String, JsonValue>> {
    use wefton_feature_ports::{review_freshness, task_wait};
    // Not promoted yet: every promote path records the batch on the task.
    if task.fields.contains_key("integratedBatch") {
        return None;
    }
    // Promote's own routing: answers close, only work promotes.
    if task_wait::delivery_step(task) != task_wait::DeliveryStep::PromoteWork {
        return None;
    }
    // Promote's own verdict, not a guess: no advisory, matching, eligible.
    review_freshness::selected_pass(&task.fields).cloned()
}

/// The pass's time in ms since the epoch: its own stamp, else the task's
/// update time. `None` when neither names a readable time.
fn pass_time_ms(task: &StoredRecord, pass: &BTreeMap<String, JsonValue>) -> Option<u64> {
    let at = match pass.get("at") {
        Some(JsonValue::String(at)) => Some(at.clone()),
        _ => None,
    };
    at.as_deref()
        .and_then(time_from_iso)
        .and_then(|at| u64::try_from(at.duration_since(UNIX_EPOCH).ok()?.as_millis()).ok())
        .or_else(|| {
            field_str(task, "updatedAt")
                .and_then(|at| time_from_iso(&at))
                .and_then(|at| u64::try_from(at.duration_since(UNIX_EPOCH).ok()?.as_millis()).ok())
        })
}

fn promotion_reminder_start(task: &StoredRecord) -> Option<u64> {
    pass_time_ms(task, &promotable_pass(task)?)
}

fn endless_step(age: u64) -> Option<u64> {
    let elapsed = age.checked_sub(ENDLESS_FIRST_MINUTES)?;
    Some(age - elapsed % ENDLESS_REPEAT_MINUTES)
}

fn seat_wait_text(task: &str, step: u64, retry: &str) -> String {
    format!(
        "Timers: review of {task} still waits for a reviewer seat of another vendor ({step} min). Run `{retry}` to see the seat command again; the review starts by itself when a seat exists / 定時器：{task} 的審查仍在等待另一廠商的審查席位（{step} 分鐘）。執行 `{retry}` 重看席位命令；有席位後審查會自動開始"
    )
}

fn unpromoted_text(task: &str, step: u64, status: &str) -> String {
    format!(
        "Timers: task {task} passed its review {step} min ago and is still REPORTED. Promote it, then close it; `{status}` shows the exact promote command / 定時器：任務 {task} 已通過審查 {step} 分鐘，仍是已回報。請推進再關閉；`{status}` 會顯示確切的推進命令"
    )
}

/// Waits without an end: a review held for want of a reviewer seat of
/// another vendor, and a PASS that nobody promotes. Both were told once
/// when they began; this repeats while they stand. The seat wait ends by
/// itself when a seat exists (the wish goes with the assignment); the
/// promote wait ends when the task leaves REPORTED.
fn sweep_endless_waits(
    runner: &RunnerService,
    project_id: &str,
    timers: &TimersConfig,
    now_ms: u64,
) -> Result<(), WeftonError> {
    let store = runner._state.store();
    let tasks = store.list(COLL_TASKS, &|row| {
        field_str(row, "state").as_deref() == Some("REPORTED")
    })?;
    for task in tasks {
        let revision = field_u64(&task, "reportRevision").unwrap_or(1);
        let item = format!("{}:{revision}", task.id);
        // A verdict for this round ends the seat wait: whatever waits now
        // is the verdict's own wait, not the seat's.
        let verdict = recorded_verdict_any(&task, revision);
        if !verdict
            && field_str(&task, "reviewerAgentId").is_none_or(|id| id.is_empty())
            && let Some(since) = seat_wait_since(&task, revision)
        {
            let age = now_ms.saturating_sub(since) / 60_000;
            if let Some(step) = endless_step(age) {
                let key = alert_key(KIND_SEAT_WAIT, &item, step);
                if store.get(COLL_ALERTS, &key)?.is_none() {
                    let retry = wefton_foundation::next_command::PrintedCommand::wefton(&[
                        "review", "assign",
                    ])
                    .flag("task", &task.id)
                    .flag("project", project_id)
                    .to_string();
                    let from = field_str(&task, "assignee").unwrap_or_default();
                    send_alert(
                        runner,
                        project_id,
                        timers,
                        &TimerAlert {
                            key,
                            item_kind: KIND_SEAT_WAIT.into(),
                            item_id: item.clone(),
                            step_minutes: step,
                            from: from.clone(),
                            sender: from,
                            to: None,
                            task_id: Some(task.id.clone()),
                            text: seat_wait_text(&task.id, step, &retry),
                            clear_command: retry,
                        },
                    )?;
                }
            }
        }
        if let Some(created) = promotion_reminder_start(&task) {
            let age = now_ms.saturating_sub(created) / 60_000;
            let Some(step) = endless_step(age) else {
                continue;
            };
            let key = alert_key(KIND_UNPROMOTED, &item, step);
            if store.get(COLL_ALERTS, &key)?.is_some() {
                continue;
            }
            // The exact promote command comes from the live review and Git
            // settlement decision, which only project status knows; the
            // reminder points there instead of guessing the main oid.
            let status = wefton_foundation::next_command::PrintedCommand::wefton(&["status"])
                .flag("project", project_id)
                .to_string();
            let from = field_str(&task, "assignee").unwrap_or_default();
            send_alert(
                runner,
                project_id,
                timers,
                &TimerAlert {
                    key,
                    item_kind: KIND_UNPROMOTED.into(),
                    item_id: item.clone(),
                    step_minutes: step,
                    from: from.clone(),
                    sender: from,
                    to: None,
                    task_id: Some(task.id.clone()),
                    text: unpromoted_text(&task.id, step, &status),
                    clear_command: status,
                },
            )?;
        }
    }
    Ok(())
}

/// Whether any review entry records a verdict for this report round.
fn recorded_verdict_any(task: &StoredRecord, revision: u64) -> bool {
    let Some(JsonValue::Array(reviews)) = task.fields.get("reviews") else {
        return false;
    };
    reviews.iter().any(|review| {
        let JsonValue::Object(entry) = review else {
            return false;
        };
        let entry_rev = match entry.get("reportRevision") {
            Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
            Some(JsonValue::Number(JsonNumber::Signed(n))) => u64::try_from(*n).unwrap_or(u64::MAX),
            _ => return false,
        };
        entry_rev == revision && matches!(entry.get("verdict"), Some(JsonValue::String(_)))
    })
}

#[cfg(feature = "stall-zero-c")]
pub(super) fn consumption_round(runner: &RunnerService, project: &str) -> Result<(), WeftonError> {
    use wefton_contracts::stall_zero::*;
    use wefton_state_ports::stall_zero::{
        CONSUMPTION, DispatchLedger, EVENTS, WAKE_OBLIGATIONS, decode, insert, replace,
    };

    let store = runner._state.store();
    let now = now_ms(runner, project)?;
    let interval = 60_000 * runner.consumption_minutes;
    let ledger = DispatchLedger::new(store, project);
    for row in store.list(CONSUMPTION, &|_| true)? {
        let result: PendingConsumptionV1 = decode(&row)?;
        if result.project != project || !super::board_impl::pending(&result) {
            continue;
        }
        let elapsed = now.saturating_sub(result.recorded_at);
        let stages = if elapsed >= 3 * interval {
            3..=3
        } else {
            1..=2
        };
        for stage in stages {
            if elapsed < stage * interval {
                break;
            }
            let event_id = format!("consumption:{}:{stage}", result.result_id);
            if store.get(EVENTS, &event_id)?.is_some() {
                continue;
            }
            let Some(current) = store.get(CONSUMPTION, &row.id)? else {
                continue;
            };
            let current_result: PendingConsumptionV1 = decode(&current)?;
            if !super::board_impl::pending(&current_result) {
                break;
            }
            let leader = if stage < 3 {
                wefton_state_ports::leader_inbox::leader_of_record(store, project)?
                    .map(|id| format!("agent:{id}"))
            } else {
                None
            };
            let safe_id = |value: &str| -> String {
                value
                    .chars()
                    .take(128)
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || "-_:".contains(c) {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect()
            };
            let prompt = format!(
                "consumption_reminder: Result {} for task {} revision {} is awaiting disposition. Review it with result ack or act on the task. / 結果仍待處置。請檢視結果並確認處理方式。",
                safe_id(&result.result_id),
                safe_id(&result.task_id),
                result.revision
            );
            let mut writes = vec![replace(CONSUMPTION, &current, &current_result)?];
            if stage < 3 {
                writes.push(wefton_state_ports::leader_inbox::enqueue(
                    store,
                    project,
                    wefton_state_ports::leader_inbox::Notice {
                        id: event_id.clone(),
                        kind: "consumption_reminder".into(),
                        agent: "system:runner".into(),
                        text: prompt.clone(),
                        at_ms: now,
                    },
                )?);
            }
            let wake_dispatch = leader.as_ref().map(|_| format!("wake:{event_id}"));
            if let (Some(leader), Some(dispatch_id)) = (&leader, &wake_dispatch) {
                let wake = WakeObligationV1 {
                    project: project.into(),
                    event_id: event_id.clone(),
                    dispatch_id: dispatch_id.clone(),
                    leader: leader.clone(),
                    prompt_ref: prompt.clone(),
                    deadline: now.saturating_add(ADMISSION_MAX_MS),
                    state: WakeState::Pending,
                };
                writes.push(insert(WAKE_OBLIGATIONS, &event_id, &wake)?);
            }
            let owner = leader.is_none();
            let event = ProjectEventV1 {
                event_id: event_id.clone(),
                project_seq: 0,
                schema_version: SCHEMA_VERSION,
                project: project.into(),
                observed_at: now,
                kind: if owner {
                    ProjectEventKind::OwnerEscalation
                } else {
                    ProjectEventKind::ConsumptionReminder
                },
                audience: EventAudienceV1 {
                    principals: leader.into_iter().collect(),
                    owner,
                },
                dispatch_id: wake_dispatch,
                result_id: Some(result.result_id.clone()),
                prompt_ref: Some(prompt),
            };
            if let Err(error) = ledger.append_event(event, &writes)
                && (error.code != ErrorCode::Conflict
                    || (store.get(EVENTS, &event_id)?.is_none()
                        && store
                            .get(CONSUMPTION, &row.id)?
                            .is_some_and(|row| row.version == current.version)))
            {
                return Err(error);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::latest_due_step;

    #[test]
    fn latest_only_and_repeat_cap() {
        for (age, expected) in [
            (14, None),
            (16, Some(15)),
            (31, Some(30)),
            (61, Some(60)),
            (179, Some(60)),
            (180, Some(180)),
            (240, Some(180)),
            (300, Some(300)),
            (420, Some(420)),
        ] {
            assert_eq!(latest_due_step(age, 15, 120), expected, "age {age}");
        }
    }

    #[test]
    fn non_power_of_two_cap_and_large_age() {
        assert_eq!(latest_due_step(99, 10, 35), Some(90));
        assert_eq!(latest_due_step(u64::MAX, 1, 120), Some(u64::MAX - 71));
        assert_eq!(latest_due_step(200, 150, 60), Some(150));
        assert_eq!(latest_due_step(210, 150, 60), Some(210));
        assert_eq!(latest_due_step(15, 0, 120), None);
        assert_eq!(latest_due_step(15, 15, 0), None);
    }
}
