//! Reminder fields stay with their task or promise.

use crate::store::{AuditedChange, StoredRecord};
use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonNumber, JsonValue};

pub const PROMISES: &str = "promises";
pub const HANDOVER_PENDING: &str = "handoverReminderPending";
pub(crate) const HANDOVER_MOVE: &str = "handoverMove";

pub fn text<'a>(fields: &'a BTreeMap<String, JsonValue>, key: &str) -> Option<&'a str> {
    match fields.get(key) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

pub fn number(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<i64> {
    match fields.get(key) {
        Some(JsonValue::Number(number)) => number.as_i64(),
        _ => None,
    }
}

pub fn set_due(fields: &mut BTreeMap<String, JsonValue>, due: i64, since: i64) -> bool {
    if number(fields, "dueAt") == Some(due) {
        return false;
    }
    fields.insert("dueAt".into(), JsonValue::Number(JsonNumber::from_i64(due)));
    fields.insert(
        "dueSince".into(),
        JsonValue::Number(JsonNumber::from_i64(since)),
    );
    fields.remove("dueStage");
    true
}

pub fn task_open(fields: &BTreeMap<String, JsonValue>) -> bool {
    matches!(
        text(fields, "state"),
        Some("PENDING" | "READY" | "ASSIGNED" | "IN_PROGRESS" | "REPORTED" | "VERIFIED")
    )
}

pub struct Handover<'a> {
    pub from: &'a str,
    pub to: &'a str,
    pub at: &'a str,
    pub epoch: i64,
}

impl Handover<'_> {
    pub fn at_ms(&self) -> Option<i64> {
        wefton_foundation::deadline::parse(self.at, 0).ok()
    }
}

/// The last move of the current assignment. Explicit hand-overs and dispatch
/// asks already have an entry in the task's history.
pub fn handover(fields: &BTreeMap<String, JsonValue>) -> Option<Handover<'_>> {
    let to = text(fields, "assignee")?;
    let epoch = if fields.contains_key("ownerEpoch") {
        number(fields, "ownerEpoch")?
    } else {
        0
    };
    let entry = if let Some(JsonValue::Object(entry)) = fields.get(HANDOVER_MOVE) {
        entry
    } else {
        let Some(JsonValue::Array(history)) = fields.get("handovers") else {
            return None;
        };
        let Some(JsonValue::Object(last)) = history.last() else {
            return None;
        };
        if text(last, "toSeat") != Some(to) || number(last, "epochTo") != Some(epoch) {
            return None;
        }
        last
    };
    Some(Handover {
        from: text(entry, "fromSeat")?,
        to,
        at: text(entry, "at")?,
        epoch,
    })
}

fn unstarted_handover(fields: &BTreeMap<String, JsonValue>, pending: bool) -> Option<Handover<'_>> {
    if fields.get(HANDOVER_PENDING) != Some(&JsonValue::Bool(pending))
        || !matches!(
            text(fields, "state"),
            Some("PENDING" | "READY" | "ASSIGNED")
        )
    {
        return None;
    }
    handover(fields)
}

pub fn pending_handover(fields: &BTreeMap<String, JsonValue>) -> Option<Handover<'_>> {
    unstarted_handover(fields, true)
}

/// Clear both an unqueued reminder and an already queued notice when the
/// receiving turn accepts this exact assignment.
pub fn accepted(mut row: StoredRecord, seat: &str, epoch: u64) -> Option<AuditedChange> {
    if !matches!(row.fields.get(HANDOVER_PENDING), Some(JsonValue::Bool(_))) {
        return None;
    }
    let moved = handover(&row.fields)?;
    if moved.to != seat || u64::try_from(moved.epoch).ok() != Some(epoch) {
        return None;
    }
    row.fields.remove(HANDOVER_PENDING);
    Some(AuditedChange::Replace {
        collection: "tasks".into(),
        record: row,
    })
}

#[derive(Clone, Copy)]
pub enum Kind {
    TaskDue,
    PromiseDue,
    Handover,
}

pub struct Candidate {
    pub kind: Kind,
    pub row: StoredRecord,
}

/// A bounded range scan over the pending reminders. The handover cutoff uses
/// the runner's interval. The two cutoffs are unbounded for an idle-work probe.
#[derive(Clone, Copy)]
pub struct Query<'a> {
    pub project: &'a str,
    pub due_before: i64,
    pub handover_before: &'a str,
    pub limit: usize,
}

impl Query<'_> {
    pub fn matches_due(self, row: &StoredRecord, task: bool) -> Option<i64> {
        if text(&row.fields, "projectId") != Some(self.project)
            || (task && !task_open(&row.fields))
            || (!task && row.fields.get("done") == Some(&JsonValue::Bool(true)))
        {
            return None;
        }
        let due = number(&row.fields, "dueAt")?;
        let since = number(&row.fields, "dueSince")?;
        let next = match text(&row.fields, "dueStage") {
            Some("overdue") => return None,
            Some("warned") => due,
            _ => due.saturating_sub(due.saturating_sub(since).max(0) / 10),
        };
        (next <= self.due_before).then_some(next)
    }

    pub fn matches_handover(self, row: &StoredRecord) -> bool {
        text(&row.fields, "projectId") == Some(self.project)
            && pending_handover(&row.fields).is_some_and(|moved| moved.at <= self.handover_before)
    }
}

// The SQLite implementation does range scans. This fallback serves in-memory stores.
pub(crate) fn find(
    query: Query<'_>,
    mut list: impl FnMut(
        &str,
        &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, wefton_foundation::core_error::WeftonError>,
) -> Result<Vec<Candidate>, wefton_foundation::core_error::WeftonError> {
    let mut items = Vec::new();
    for (collection, kind) in [("tasks", Kind::TaskDue), (PROMISES, Kind::PromiseDue)] {
        let task = matches!(kind, Kind::TaskDue);
        let mut rows = list(collection, &|row| query.matches_due(row, task).is_some())?;
        rows.sort_by_key(|row| query.matches_due(row, task));
        items.extend(
            rows.into_iter()
                .take(query.limit)
                .map(|row| Candidate { kind, row }),
        );
    }
    let rows = list("tasks", &|row| query.matches_handover(row))?;
    items.extend(rows.into_iter().take(query.limit).map(|row| Candidate {
        kind: Kind::Handover,
        row,
    }));
    Ok(items)
}

pub fn arm_handover(fields: &mut BTreeMap<String, JsonValue>) {
    fields.insert(HANDOVER_PENDING.into(), JsonValue::Bool(true));
}

/// A direct dispatcher move or review swap has no entry in the hand-over
/// history used to attribute reports and review authorship.
pub fn record_handover(fields: &mut BTreeMap<String, JsonValue>, from: &str, at: &JsonValue) {
    fields.insert(
        HANDOVER_MOVE.into(),
        JsonValue::Object(
            [
                ("fromSeat".into(), JsonValue::String(from.into())),
                ("at".into(), at.clone()),
            ]
            .into(),
        ),
    );
    arm_handover(fields);
}

pub fn due_notice_prefix(collection: &str, id: &str) -> String {
    format!("due:{collection}:{id}:")
}

pub fn clear_due_notices(
    store: &dyn crate::store::StorePort,
    project: &str,
    collection: &str,
    id: &str,
) -> Result<Option<AuditedChange>, wefton_foundation::core_error::WeftonError> {
    let prefix = due_notice_prefix(collection, id);
    crate::leader_inbox::remove_where(store, project, |notice| {
        matches!(notice.kind.as_str(), "deadline_soon" | "deadline_overdue")
            && notice.id.starts_with(&prefix)
    })
}

/// The item in `{kind}:{item}:{step}` is a message id or a particular
/// report (`{task}:{revision}`). Both can contain colons.
pub(crate) fn timer_cause(id: &str) -> Option<(&str, &str)> {
    let (kind, rest) = id.split_once(':')?;
    let (item, step) = rest.rsplit_once(':')?;
    if item.is_empty() || step.parse::<u64>().is_err() {
        return None;
    }
    match kind {
        "message" | "review_request" | "rework_request" => {}
        "seat_wait" | "unpromoted_pass" => {
            report_timer(item)?;
        }
        _ => return None,
    }
    Some((kind, item))
}

fn report_timer(item: &str) -> Option<(&str, i64)> {
    let (task, revision) = item.rsplit_once(':')?;
    let revision = revision.parse().ok()?;
    (!task.is_empty() && revision >= 0).then_some((task, revision))
}

fn record_text<'a>(row: &'a crate::store::StoredRecord, key: &str) -> Option<&'a str> {
    text(&row.fields, key)
}

/// Whether the seat named never runs a turn: a leader's mail waits for
/// the user, never for the runner. Mirrors the runner sweep's skip
/// (`wefton_isolation_rules::iso_policy::role_never_runs`, which this
/// crate cannot depend on); only a stored identity-only role excuses.
fn recipient_never_runs(
    store: &dyn crate::store::StorePort,
    recipient: &str,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    if recipient.is_empty() {
        return Ok(false);
    }
    Ok(store
        .get("agents", recipient)?
        .and_then(|agent| record_text(&agent, "role").map(str::to_owned))
        .is_some_and(|role| role == "leader"))
}

fn body_kind(fields: &BTreeMap<String, JsonValue>) -> Option<&str> {
    match fields.get("body") {
        Some(JsonValue::Object(body)) => text(body, "kind"),
        _ => None,
    }
}

/// Delivery notes the timer sweep never warns about, as the sweep lists them.
const TIMER_QUIET_KINDS: [&str; 6] = [
    "report_held",
    "task_already_done",
    "task_already_open",
    "review_inconclusive",
    "relay_already_open",
    "reviewer_not_assignable",
];

/// Whether the runner sweep would still watch this message: queued,
/// addressed, not a heartbeat or a quiet note, and its task (when it
/// names one) not still pending.
fn timer_message_actionable(
    store: &dyn crate::store::StorePort,
    row: &crate::store::StoredRecord,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    if record_text(row, "delivery_state") != Some("QUEUED") {
        return Ok(false);
    }
    let from = record_text(row, "from").unwrap_or_default();
    let to = record_text(row, "to").unwrap_or_default();
    if from.is_empty() || from == to {
        return Ok(false);
    }
    if record_text(row, "type") == Some("HEARTBEAT") {
        return Ok(false);
    }
    if let Some(kind) = body_kind(&row.fields)
        && (TIMER_QUIET_KINDS.contains(&kind)
            || matches!(kind, "review_request" | "rework_request" | "timer_alert"))
    {
        return Ok(false);
    }
    if let Some(task_id) = record_text(row, "task_id")
        && store
            .get("tasks", task_id)?
            .and_then(|task| record_text(&task, "state").map(str::to_owned))
            .as_deref()
            == Some("PENDING")
    {
        return Ok(false);
    }
    Ok(!recipient_never_runs(store, to)?)
}

/// Whether a PASS or FAIL verdict is recorded for a review request: by
/// derived id, by part verdict, or through the task's bound review id.
fn timer_verdict_recorded(
    store: &dyn crate::store::StorePort,
    task: Option<&crate::store::StoredRecord>,
    request: &str,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    let has_verdict = |row: &crate::store::StoredRecord| {
        matches!(record_text(row, "verdict"), Some("PASS" | "FAIL"))
    };
    let digest = wefton_foundation::sha256_hex(request.as_bytes());
    if store
        .get("review-records", &format!("review_{}", &digest[..32]))?
        .is_some_and(|row| has_verdict(&row))
    {
        return Ok(true);
    }
    let Some(task) = task else {
        return Ok(false);
    };
    if let Some(JsonValue::Array(reviews)) = task.fields.get("reviews") {
        for review in reviews.iter().rev().take(256) {
            let JsonValue::Object(fields) = review else {
                continue;
            };
            if text(fields, "requestMessageId") != Some(request) {
                continue;
            }
            if let Some(id) = text(fields, "id")
                && store
                    .get("review-records", id)?
                    .is_some_and(|row| has_verdict(&row))
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Whether a review timer alert still has its cause: the task still
/// awaits this review — reported, this request still current, no
/// verdict recorded, and a reviewer that runs.
fn timer_review_open(
    store: &dyn crate::store::StorePort,
    request: &str,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    let message = store.get("messages", request)?;
    let task_id = message
        .as_ref()
        .and_then(|row| record_text(row, "task_id"))
        .map(str::to_owned)
        .or_else(|| match message.as_ref()?.fields.get("body") {
            Some(JsonValue::Object(body)) => text(body, "taskId").map(str::to_owned),
            _ => None,
        });
    let reviewer = message
        .as_ref()
        .and_then(|row| record_text(row, "to"))
        .unwrap_or_default()
        .to_owned();
    let task = match task_id.as_deref() {
        Some(id) => store.get("tasks", id)?,
        None => None,
    };
    if timer_verdict_recorded(store, task.as_ref(), request)? {
        return Ok(false);
    }
    if recipient_never_runs(store, &reviewer)? {
        return Ok(false);
    }
    let Some(task) = task else {
        return Ok(true);
    };
    if record_text(&task, "state") != Some("REPORTED") {
        return Ok(false);
    }
    // A divided review can have several current requests; the task's
    // single request field names only the most recently assigned part.
    let part = match task.fields.get("reviewParts") {
        Some(JsonValue::Object(parts)) => parts.iter().find_map(|(name, entry)| match entry {
            JsonValue::Object(fields) if text(fields, "request") == Some(request) => Some(name),
            _ => None,
        }),
        _ => None,
    };
    if let Some(part) = part
        && matches!(task.fields.get("reviewPartVerdicts"), Some(JsonValue::Object(verdicts)) if matches!(verdicts.get(part), Some(JsonValue::Object(entry)) if matches!(text(entry, "verdict"), Some("PASS" | "FAIL"))))
        && !matches!(task.fields.get("reviewExportReask"), Some(JsonValue::Object(waiting)) if waiting.contains_key(part))
    {
        return Ok(false);
    }
    if record_text(&task, "reviewRequestMessageId") != Some(request) && part.is_none() {
        return Ok(false);
    }
    Ok(true)
}

/// Whether a rework timer alert still has its cause: its request still
/// queued and the task still on the rework it asked for.
fn timer_rework_open(
    store: &dyn crate::store::StorePort,
    request: &str,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    let Some(message) = store.get("messages", request)? else {
        return Ok(false);
    };
    if record_text(&message, "delivery_state") != Some("QUEUED") {
        return Ok(false);
    }
    let rework_rev = match message.fields.get("body") {
        Some(JsonValue::Object(body)) => match body.get("reportRevision") {
            Some(JsonValue::Number(number)) => number.as_u64().unwrap_or(0),
            _ => 0,
        },
        _ => 0,
    };
    let task_id = record_text(&message, "task_id")
        .map(str::to_owned)
        .or_else(|| match message.fields.get("body") {
            Some(JsonValue::Object(body)) => text(body, "taskId").map(str::to_owned),
            _ => None,
        });
    if let Some(task_id) = task_id
        && let Some(task) = store.get("tasks", &task_id)?
    {
        let reported = match task.fields.get("reportRevision") {
            Some(JsonValue::Number(number)) => number.as_u64().unwrap_or(0),
            _ => 0,
        };
        if reported > rework_rev || record_text(&task, "state") != Some("IN_PROGRESS") {
            return Ok(false);
        }
    }
    let worker = record_text(&message, "to").unwrap_or_default();
    Ok(!recipient_never_runs(store, worker)?)
}

/// Whether a timer alert still has its cause, mirroring the runner
/// sweep's skip conditions: a consumed message, a recorded verdict, an
/// answered rework, a moved request, or a recipient that never runs
/// ends the alert. Anything unreadable keeps it, never drops it.
fn timer_relevant(
    store: &dyn crate::store::StorePort,
    notice: &crate::leader_inbox::Notice,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    let Some((kind, item)) = timer_cause(&notice.id) else {
        return Ok(true);
    };
    match kind {
        "message" => match store.get("messages", item)? {
            Some(row) => timer_message_actionable(store, &row),
            None => Ok(false),
        },
        "review_request" => timer_review_open(store, item),
        "seat_wait" | "unpromoted_pass" => {
            use wefton_contracts::review_wait::{NO_OTHER_VENDOR_SEAT_REASON, SEAT_WAIT};
            let Some((task, revision)) = report_timer(item) else {
                return Ok(true);
            };
            let Some(row) = store.get("tasks", task)? else {
                return Ok(false);
            };
            let fields = &row.fields;
            if text(fields, "state") != Some("REPORTED")
                || number(fields, "reportRevision").unwrap_or(1) != revision
                || fields.contains_key("integratedBatch")
            {
                return Ok(false);
            }
            if kind == "unpromoted_pass" {
                return Ok(true);
            }
            let Some(JsonValue::Object(wish)) = fields.get(SEAT_WAIT) else {
                return Ok(false);
            };
            let reviewed = matches!(fields.get("reviews"), Some(JsonValue::Array(rows))
                if rows.iter().rev().take(256).any(|r| matches!(r, JsonValue::Object(entry)
                    if number(entry, "reportRevision") == Some(revision) && text(entry, "verdict").is_some())));
            Ok(!reviewed
                && text(fields, "reviewerAgentId").is_none_or(str::is_empty)
                && number(wish, "revision") == Some(revision)
                && text(wish, "reason") == Some(NO_OTHER_VENDOR_SEAT_REASON))
        }
        _ => timer_rework_open(store, item),
    }
}

/// An already queued reminder can become irrelevant while the leader is away.
pub(crate) fn relevant(
    store: &dyn crate::store::StorePort,
    notice: &crate::leader_inbox::Notice,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    if let Some(id) = stopped_request(notice)
        && let Some(row) = store.get(wefton_contracts::request::COLLECTION, id)?
        && (text(&row.fields, "told") != Some(notice.id.as_str())
            || text(&row.fields, "state") != Some("stopped"))
    {
        return Ok(false);
    }
    if all_subjects_closed(store, notice, None)? {
        return Ok(false);
    }
    if matches!(notice.kind.as_str(), "deadline_soon" | "deadline_overdue")
        && let Some(key) = notice.id.strip_prefix("due:")
    {
        let mut parts = key.split(':');
        let (Some(collection @ ("tasks" | PROMISES)), Some(id), Some(_), Some(stage)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Ok(false);
        };
        return Ok(store.get(collection, id)?.is_some_and(|row| {
            let open = if collection == "tasks" {
                task_open(&row.fields)
            } else {
                row.fields.get("done") != Some(&JsonValue::Bool(true))
            };
            open && text(&row.fields, "dueStage") == Some(stage)
        }));
    }
    if notice.kind == "leader_identity_only" {
        return Ok(false);
    }
    if notice.kind == "timer_alert" {
        return timer_relevant(store, notice);
    }
    if notice.kind == "handover_unstarted"
        && let Some(key) = notice.id.strip_prefix("handover:")
    {
        let mut parts = key.split(':');
        let (Some(task), Some(epoch), Some(at)) = (parts.next(), parts.next(), parts.next()) else {
            return Ok(false);
        };
        let identity = epoch.parse::<i64>().ok().zip(at.parse::<i64>().ok());
        return Ok(store.get("tasks", task)?.is_some_and(|row| {
            unstarted_handover(&row.fields, false).is_some_and(|moved| {
                moved.to == notice.agent
                    && moved
                        .at_ms()
                        .is_some_and(|at| identity == Some((moved.epoch, at)))
            })
        }));
    }
    Ok(true)
}

/// Stop ids end in two numeric fields. A message id can itself contain colons.
pub fn stopped_request(notice: &crate::leader_inbox::Notice) -> Option<&str> {
    if notice.kind != "request_stopped" {
        return None;
    }
    let mut fields = notice
        .id
        .strip_prefix("leader:request-stopped:")?
        .rsplitn(3, ':');
    fields.next()?.parse::<u64>().ok()?;
    fields.next()?.parse::<u64>().ok()?;
    fields.next().filter(|id| !id.is_empty())
}

/// The only list of notice subjects. A label, arbitrary words, or an
/// agent shared with another task never identifies a task.
pub fn subjects(
    store: &dyn crate::store::StorePort,
    notice: &crate::leader_inbox::Notice,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    if let Some(id) = stopped_request(notice) {
        return Ok(store
            .get(wefton_contracts::request::COLLECTION, id)?
            .and_then(|row| text(&row.fields, "task_id").map(str::to_owned))
            .into_iter()
            .collect());
    }
    use crate::stall_zero::{CONSUMPTION, DISPATCHES, read};
    use wefton_contracts::stall_zero::{LivenessSnapshotV1, PendingConsumptionV1};
    let (prefix, key) = notice.id.split_once(':').unwrap_or_default();
    let mut parts = key.split(':');
    let message_task = |id: Option<&str>| {
        let Some(id) = id.filter(|id| !id.is_empty()) else {
            return Ok(Vec::new());
        };
        Ok(store
            .get("messages", id)?
            .and_then(|row| text(&row.fields, "task_id").map(str::to_owned))
            .into_iter()
            .collect())
    };
    let one = match (notice.kind.as_str(), prefix) {
        ("deadline_soon" | "deadline_overdue", "due") if parts.next() == Some("tasks") => {
            parts.next()
        }
        ("waiting_on_human", "waiting-on-human")
        | ("task_blocked", "task-blocked")
        | ("report_changes_hidden", "report-hidden")
        | ("review_parts_recovery_stopped", "review-parts-recovery-stopped")
        | ("handover_unstarted", "handover")
        | ("upstream_closed", "upstream-closed")
        | ("loopguard_stalled" | "loopguard_hop_limit", "loopguard") => parts.next(),
        ("timer_alert", "message" | "review_request" | "rework_request") => {
            return message_task(key.rsplit_once(':').map(|(message, _)| message));
        }
        ("timer_alert", "seat_wait" | "unpromoted_pass") => timer_cause(&notice.id)
            .and_then(|(_, item)| report_timer(item))
            .map(|(task, _)| task),
        ("turn_not_started", "turn-not-started") => {
            // seat:message:since:digest. A message id may contain colons.
            return message_task(
                key.split_once(':')
                    .and_then(|(_, tail)| tail.rsplitn(3, ':').nth(2)),
            );
        }
        ("uncertain_send", "uncertain_send") => return message_task(parts.next()),
        ("stall_detected", "stall") => {
            let mut fields = key.rsplitn(3, ':');
            let (Some(_), Some(generation), Some(dispatch)) =
                (fields.next(), fields.next(), fields.next())
            else {
                return Ok(Vec::new());
            };
            if let Some(snapshot) = read::<LivenessSnapshotV1>(store, DISPATCHES, dispatch)? {
                return Ok(snapshot.dispatch.task_id.into_iter().collect());
            }
            // The alert can outlive the dispatch. Only the producer's
            // exact header identifies a task, never the following prose.
            notice
                .text
                .strip_prefix(&format!(
                    "stall_detected: Dispatch {dispatch} generation {generation} (task: "
                ))
                .and_then(|tail| tail.split_once(") has stalled."))
                .map(|(task, _)| task)
                .filter(|task| *task != "none")
        }
        ("consumption_reminder", "consumption") => {
            let Some((result, _)) = key.rsplit_once(':') else {
                return Ok(Vec::new());
            };
            if let Some(pending) = read::<PendingConsumptionV1>(store, CONSUMPTION, result)? {
                return Ok(vec![pending.task_id]);
            }
            notice
                .text
                .strip_prefix(&format!("consumption_reminder: Result {result} for task "))
                .and_then(|tail| tail.split_once(" revision "))
                .map(|(task, _)| task)
        }
        ("promoted_unchecked" | "promoted_note", _) => {
            if let Some(batch) = parts.next()
                && let Some(row) = store.get("integration-batches", batch)?
                && let Some(JsonValue::Array(members)) = row.fields.get("members")
            {
                return Ok(members
                    .iter()
                    .filter_map(|m| match m {
                        JsonValue::String(id) => Some(id.clone()),
                        _ => None,
                    })
                    .collect());
            }
            // The notice outlives the batch. Its structured subject ends
            // at the language separator, before any free-form notes.
            return Ok(notice
                .text
                .strip_prefix("Task ")
                .and_then(|line| line.split_once(" / "))
                .map(|(ids, _)| ids.split(',').map(str::trim).map(str::to_owned).collect())
                .unwrap_or_default());
        }
        ("question", "question") => parts.next(),
        // Includes carried_words_more: it concerns undelivered words,
        // even if the message that carried them had a task.
        _ => None,
    };
    Ok(one
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .into_iter()
        .collect())
}

/// A close and the associated inbox update belong to the same batch.
pub(crate) fn all_subjects_closed(
    store: &dyn crate::store::StorePort,
    notice: &crate::leader_inbox::Notice,
    closing: Option<&str>,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    let ids = subjects(store, notice)?;
    if ids.is_empty() || closing.is_some_and(|id| !ids.iter().any(|other| other == id)) {
        return Ok(false);
    }
    for id in ids {
        if Some(id.as_str()) != closing
            && !store
                .get("tasks", &id)?
                .is_some_and(|row| matches!(text(&row.fields, "state"), Some("DONE" | "CANCELLED")))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Recognize malformed reminder identities before looking up the named work.
pub(crate) fn malformed_id(id: &str) -> bool {
    if let Some(key) = id.strip_prefix("due:") {
        let parts: Vec<_> = key.split(':').collect();
        return !matches!(parts.as_slice(), ["tasks" | PROMISES, task, version, "warned" | "overdue"] if !task.is_empty() && version.parse::<u64>().is_ok());
    }
    if let Some(key) = id.strip_prefix("handover:") {
        let parts: Vec<_> = key.split(':').collect();
        return !matches!(parts.as_slice(), [task, epoch, at, version] if !task.is_empty() && epoch.parse::<i64>().is_ok() && at.parse::<i64>().is_ok() && version.parse::<u64>().is_ok());
    }
    false
}

pub fn is_notice_kind(kind: &str) -> bool {
    matches!(
        kind,
        "deadline_soon" | "deadline_overdue" | "handover_unstarted"
    )
}

/// Reminder labels are stored as English and Traditional Chinese on separate
/// lines so user-supplied promise text cannot be mistaken for language markup.
pub fn notice_text(kind: &str, words: &str, agent_reads: bool) -> String {
    if is_notice_kind(kind)
        && let Some((english, chinese)) = words.split_once('\n')
    {
        if agent_reads {
            english.to_owned()
        } else {
            format!("{english} / {chinese}")
        }
    } else {
        words.to_owned()
    }
}
