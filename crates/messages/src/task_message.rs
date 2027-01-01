//! What every message the program makes to start a turn carries: the task's
//! ownership generation and the ids of the leader's words its seat has not
//! heard yet. Also when such a message can never be delivered any more.
//!
//! A word sent by the leader to the current holder of a task is stamped
//! `forWorkOf: <task id>` when written. Words to non-holders carry no stamp
//! and are never carried. A stamped request to the holder keeps the ids of
//! stamped words no holder has heard yet, oldest first. A word is heard only
//! when delivered directly or carried in an ACKNOWLEDGED worker request.
//! Whole words ride until 16,000 chars (first rides whole past that); the
//! rest waits for the next request with `carriedWordsMore`.

use std::collections::{BTreeMap, BTreeSet};
use std::time::SystemTime;

use wefton_contracts::outside_text::{OutsideText, PersonStyle};
use wefton_contracts::proto_vocab::DeliveryState;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{StorePort, StoredRecord};

/// The kinds of message the program makes to start a turn on a task.
pub const WORK_KINDS: [&str; 6] = [
    "rework_request",
    "task_rework",
    "worker_completion",
    "loopguard_followup",
    "verdict_correction",
    "review_request",
];
/// Those that send the worker back to the work itself.
const WORKER_KINDS: [&str; 4] = [
    "rework_request",
    "task_rework",
    "worker_completion",
    "loopguard_followup",
];
const WORD_HEAD: &str = "The leader's words on this task, the oldest first; where they differ from what follows, they decide / 領導者對本任務的指示（舊的在前），與下文不一致時以此為準:\n";
const WORD_END: &str = "\n--- end of the leader's word / 領導者指示結束 ---\n";
const WORD_MAX_CHARS: usize = 16_000;
const CARRIED_WORD_IDS: &str = "carriedWordIds";
const CARRIED_WORDS_MORE: &str = "carriedWordsMore";
pub const FOR_WORK_OF: &str = "forWorkOf";
/// The task this message reopened from REPORTED, when the send did:
/// the reopen commits with the message, so the sender reads it from
/// the stored row instead of tracking it across calls.
pub const REOPENED_TASK: &str = "reopenedTask";

pub const STEER_KIND: &str = "steer";
pub const RUNNING_TURN: &str = "runningTurn";
pub const RUNNING_TURN_MESSAGE: &str = "runningTurnMessageId";
/// An unscoped answer can be attached to the recipient's one blocked task.
/// Its inferred context does not restrict live steering like `--task` does.
pub const INFERRED_STEER_TASK: &str = "inferredSteerTask";

/// The host holds this lock while accepting messages. The announcement names
/// the turn and its request, and the lock expires with the host.
pub fn lock_steering(
    store: &dyn StorePort,
    agent: &str,
) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
    let id = wefton_foundation::sha256_hex(agent.as_bytes());
    let path = std::path::PathBuf::from(format!("locks/steer-{id}.lock"));
    let options = wefton_state_ports::store::LockOptions {
        timeout: std::time::Duration::ZERO,
        ..wefton_state_ports::store::default_lock_options()
    };
    store.acquire_file_lock(&path, &options)
}

/// Reads the review request with a live host. The sender holds the project lock
/// so it sees the lock and the announcement from the same turn.
pub(super) fn running_review_request(
    store: &dyn StorePort,
    project: &str,
    recipient: &str,
    task: &StoredRecord,
) -> Result<Option<String>, WeftonError> {
    let Some(agent) = store.get("agents", recipient)? else {
        return Ok(None);
    };
    let Some(message) = string(&agent.fields, RUNNING_TURN_MESSAGE) else {
        return Ok(None);
    };
    if string(&agent.fields, "projectId") != Some(project) {
        return Ok(None);
    }
    match lock_steering(store, recipient) {
        Ok(inactive) => {
            inactive.release()?;
            return Ok(None);
        }
        Err(error) if string(&error.details, "reason") == Some("lock_timeout") => {}
        Err(error) => return Err(error),
    }
    let Some(row) = store.get("messages", message)? else {
        return Ok(None);
    };
    let fields = &row.fields;
    let revision = wefton_feature_ports::required_checks::revision(&task.fields);
    let Some(body) = body_of(fields) else {
        return Ok(None);
    };
    if string(fields, "project_id") != Some(project)
        || string(fields, "to") != Some(recipient)
        || string(fields, "task_id") != Some(task.id.as_str())
        || revision == 0
        || number(body, "reportRevision") != Some(revision)
    {
        return Ok(None);
    }
    Ok(match string(body, "kind") {
        Some("review_request") => Some(row.id),
        Some("verdict_correction") => string(fields, "correlation_id").map(str::to_owned),
        _ => None,
    })
}

fn string<'a>(fields: &'a BTreeMap<String, JsonValue>, name: &str) -> Option<&'a str> {
    match fields.get(name) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

fn number(fields: &BTreeMap<String, JsonValue>, name: &str) -> Option<u64> {
    match fields.get(name) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        Some(JsonValue::Number(JsonNumber::Signed(value))) => u64::try_from(*value).ok(),
        _ => None,
    }
}

fn body_of(fields: &BTreeMap<String, JsonValue>) -> Option<&BTreeMap<String, JsonValue>> {
    match fields.get("body") {
        Some(JsonValue::Object(body)) => Some(body),
        _ => None,
    }
}

pub(crate) fn kind_of(fields: &BTreeMap<String, JsonValue>) -> Option<&str> {
    body_of(fields).and_then(|body| string(body, "kind"))
}

/// Fills in a stored message before it is written. Other messages are left as
/// they are.
pub fn stamp(
    store: &dyn StorePort,
    fields: &mut BTreeMap<String, JsonValue>,
) -> Result<(), WeftonError> {
    let work_kind = kind_of(fields).is_some_and(|kind| WORK_KINDS.contains(&kind));
    // An assignment is the seat's request for the task: the first one
    // and a hand-over carry words like a work message. Anything else
    // untyped (plain words, consults) is never stamped.
    let assignment = !work_kind
        && kind_of(fields).is_none()
        && string(fields, "type") == Some("TASK_ASSIGN")
        && string(fields, "to").is_some();
    if !work_kind && !assignment {
        return stamp_leader_word(store, fields);
    }
    let Some(task_id) = string(fields, "task_id").map(str::to_string) else {
        return Ok(());
    };
    let Some(task) = store.get("tasks", &task_id)? else {
        return Ok(());
    };
    let carries_for_holder = !matches!(
        kind_of(fields),
        Some("review_request" | "verdict_correction")
    );
    let (carried, more) = match (
        carries_for_holder,
        string(fields, "project_id"),
        string(fields, "to"),
    ) {
        (true, Some(project), Some(to)) => carry_words(store, project, &task_id, &task, to)?,
        _ => (Vec::new(), 0),
    };
    // The present generation rides work messages (TASK_ASSIGN gets its
    // top-level ownerEpoch from send_transaction).
    if work_kind {
        let epoch = JsonValue::Number(JsonNumber::Unsigned(
            number(&task.fields, "ownerEpoch").unwrap_or(0),
        ));
        fields.insert("ownerEpoch".into(), epoch.clone());
        if let Some(JsonValue::Object(body)) = fields.get_mut("body") {
            body.insert("ownerEpoch".into(), epoch);
        }
    }
    // Words ride every vehicle, each once per seat, with the first
    // assignment too — as fields, never cut and never as a command:
    // the ids of the words that stand in it whole, oldest first, with
    // how many more come with the next request. The message keeps its
    // own text; the frame is made where the request is shown to the
    // seat, from these ids, so hearing is a fact about the request.
    if !carried.is_empty() {
        fields.insert(
            CARRIED_WORD_IDS.into(),
            JsonValue::Array(carried.into_iter().map(JsonValue::String).collect()),
        );
    }
    if more > 0 {
        fields.insert(
            CARRIED_WORDS_MORE.into(),
            JsonValue::Number(JsonNumber::Unsigned(more)),
        );
    }
    Ok(())
}

/// A seat id without its `agent:` prefix, for comparing senders and
/// recipients that may carry it on either side.
fn seat_id(value: &str) -> &str {
    value.trim_start_matches("agent:")
}

/// Stamps a leader's word with `forWorkOf: <task id>` when addressed to the
/// task's current holder. Only what the leading agent or the person really
/// wrote — a `steer` from `message send`, the only writer of that kind —
/// is stamped. What the program sends by itself (rework requests,
/// follow-ups, assignments, untyped notices) never holds a report, even
/// when it speaks with the leader's id. Words to non-holders receive no
/// stamp either.
fn stamp_leader_word(
    store: &dyn StorePort,
    fields: &mut BTreeMap<String, JsonValue>,
) -> Result<(), WeftonError> {
    if wefton_state_ports::stall_zero::ModelFlags::message_names_choice(fields)
        || !quotable_kind(kind_of(fields))
    {
        return Ok(());
    }
    let (Some(project), Some(task_id), Some(from), Some(to)) = (
        string(fields, "project_id"),
        string(fields, "task_id"),
        string(fields, "from"),
        string(fields, "to"),
    ) else {
        return Ok(());
    };
    let Some(leader) = wefton_state_ports::leader_inbox::leader_of_record(store, project)? else {
        return Ok(());
    };
    if seat_id(from) != leader {
        return Ok(());
    }
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(());
    };
    if string(&task.fields, "projectId").is_some_and(|p| p != project) {
        return Ok(());
    }
    if string(&task.fields, "assignee")
        .map(seat_id)
        .filter(|s| !s.is_empty())
        == Some(seat_id(to))
    {
        fields.insert(FOR_WORK_OF.into(), JsonValue::String(task_id.to_owned()));
    }
    Ok(())
}

/// Body kinds that count as the leader's own words for quoting: steers
/// sent with `message send`, and nothing else. `message send` only speaks
/// for the leader or the person, so its kind is the proof of authorship.
/// Work messages carry quotes already (quoting them would nest them), and
/// untyped and system kinds are the program's own voice, never the
/// leader's words.
fn quotable_kind(kind: Option<&str>) -> bool {
    matches!(kind, Some("steer"))
}

/// One leader's word: a metadata line naming who spoke, to whom and when,
/// then the body quoted via [`OutsideText::quoted_for_agent`] (every line
/// prefixed with `> `, controls escaped, secrets scrubbed, never cut).
fn render_word(row: &StoredRecord, said_to_former_seat: bool) -> String {
    let held = wefton_foundation::redact::held_value_registry();
    let clean =
        |raw: &str| OutsideText::new(raw).plain_for_person(&held, PersonStyle::OneLine, 128);
    let mut header = String::from("[leader / 領導者");
    if let Some(from) = string(&row.fields, "from")
        .map(seat_id)
        .filter(|s| !s.is_empty())
    {
        header.push(' ');
        header.push_str(&clean(from));
    }
    if let Some(to) = string(&row.fields, "to")
        .map(seat_id)
        .filter(|s| !s.is_empty())
    {
        header.push_str(" -> ");
        header.push_str(&clean(to));
    }
    if said_to_former_seat {
        header.push_str("; said to the seat before you / 對前一位席位所說");
    }
    if let Some(at) = string(&row.fields, "queued_at").filter(|s| !s.is_empty()) {
        header.push_str("; ");
        header.push_str(&clean(at));
    }
    header.push(']');
    let text = body_of(&row.fields)
        .and_then(|body| string(body, "text"))
        .unwrap_or("");
    let quoted = OutsideText::new(text).quoted_for_agent(&held, usize::MAX);
    if quoted.is_empty() {
        header
    } else {
        format!("{header}\n{quoted}")
    }
}

fn task_messages(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
) -> Result<Vec<StoredRecord>, WeftonError> {
    store.list("messages", &|row| {
        string(&row.fields, "task_id") == Some(task_id)
            && string(&row.fields, "project_id") == Some(project)
    })
}

fn rendered_pairs(rows: &[StoredRecord], task: &StoredRecord, seat: &str) -> Vec<(String, String)> {
    let mut said = unheard_words(rows, task, seat);
    said.sort_by_key(|(row, _)| number(&row.fields, "seq").unwrap_or(0));
    said.into_iter()
        .filter(|(row, _)| {
            body_of(&row.fields)
                .and_then(|b| string(b, "text"))
                .is_some()
        })
        .map(|(row, former)| (row.id.clone(), render_word(row, former)))
        .collect()
}

/// Unheard leader word ids for `to` (oldest first) and leftover count.
/// Whole words ride up to 16,000 chars; the first rides whole even past that.
fn carry_words(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
    task: &StoredRecord,
    to: &str,
) -> Result<(Vec<String>, u64), WeftonError> {
    let rows = task_messages(store, project, task_id)?;
    let lines = rendered_pairs(&rows, task, seat_id(to));
    if lines.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let (mut used, mut kept) = (0usize, 0usize);
    for (_, line) in &lines {
        let add = line.chars().count() + usize::from(kept > 0);
        if used + add > WORD_MAX_CHARS {
            break;
        }
        used += add;
        kept += 1;
    }
    let kept = kept.max(1);
    let ids = lines[..kept].iter().map(|(id, _)| id.clone()).collect();
    Ok((ids, u64::try_from(lines.len() - kept).unwrap_or(u64::MAX)))
}

/// Rendered unheard leader words for `seat`, oldest first.
pub fn unheard_words_for(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
    seat: &str,
) -> Result<Vec<String>, WeftonError> {
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(Vec::new());
    };
    let rows = task_messages(store, project, task_id)?;
    Ok(rendered_pairs(&rows, &task, seat_id(seat))
        .into_iter()
        .map(|(_, line)| line)
        .collect())
}

/// The current holder's unheard stamped leader words, labeled with `[to <seat>]`.
pub fn unheard_words_all(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
) -> Result<Vec<String>, WeftonError> {
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(Vec::new());
    };
    let Some(holder) = string(&task.fields, "assignee")
        .map(seat_id)
        .filter(|s| !s.is_empty())
    else {
        return Ok(Vec::new());
    };
    let rows = task_messages(store, project, task_id)?;
    Ok(rendered_pairs(&rows, &task, holder)
        .into_iter()
        .map(|(_, line)| format!("[to {holder}] {line}"))
        .collect())
}

fn settled(fields: &BTreeMap<String, JsonValue>) -> bool {
    string(fields, "delivery_state").is_some_and(|state| state.eq_ignore_ascii_case("ACKNOWLEDGED"))
}

/// Whether a stored message is a worker-facing request that carries words.
fn stamped_worker_request(row: &StoredRecord) -> bool {
    kind_of(&row.fields).is_some_and(|kind| WORKER_KINDS.contains(&kind))
        || (kind_of(&row.fields).is_none() && string(&row.fields, "type") == Some("TASK_ASSIGN"))
}

/// The ids of the words a stamped request keeps, oldest first: the
/// words that stand in it whole. A store without ids keeps none.
fn carried_ids(fields: &BTreeMap<String, JsonValue>) -> Vec<&str> {
    match fields.get(CARRIED_WORD_IDS) {
        Some(JsonValue::Array(ids)) => ids
            .iter()
            .filter_map(|id| match id {
                JsonValue::String(id) => Some(id.as_str()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Words stamped `forWorkOf` this task that no holder has heard yet, each
/// with whether it was said to a former holder.
fn unheard_words<'a>(
    rows: &'a [StoredRecord],
    task: &StoredRecord,
    seat: &str,
) -> Vec<(&'a StoredRecord, bool)> {
    if string(&task.fields, "assignee").map(seat_id) != Some(seat) {
        return Vec::new();
    }
    let mut heard = BTreeSet::new();
    for row in rows {
        if !settled(&row.fields) {
            continue;
        }
        if string(&row.fields, FOR_WORK_OF) == Some(task.id.as_str()) {
            heard.insert(row.id.as_str());
        }
        if stamped_worker_request(row) {
            heard.extend(carried_ids(&row.fields));
        }
    }
    rows.iter()
        .filter(|row| {
            string(&row.fields, FOR_WORK_OF) == Some(task.id.as_str())
                && !heard.contains(row.id.as_str())
        })
        .map(|row| {
            let former = string(&row.fields, "to").is_some_and(|to| seat_id(to) != seat);
            (row, former)
        })
        .collect()
}

/// A leader's word for this task that still waits to be heard: stamped
/// `forWorkOf` this task and QUEUED, or claimed (ROUTED/INJECTED) while
/// the seat runs no live turn of this task — e.g. its host died before
/// the poll requeued it. Withdrawn, failed and expired words wait on
/// nothing, and neither does a word a settled worker request already
/// carried. Bounded; over capacity the gate fails closed, never open.
pub fn leader_words_waiting(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
) -> Result<Vec<StoredRecord>, WeftonError> {
    use wefton_state_ports::store::Bounded;
    let rows = store.list_bounded(
        "messages",
        &|row| {
            string(&row.fields, "project_id") == Some(project)
                && string(&row.fields, FOR_WORK_OF) == Some(task_id)
                && matches!(
                    string(&row.fields, "delivery_state"),
                    Some("QUEUED" | "ROUTED" | "INJECTED")
                )
        },
        512,
        100_000,
    )?;
    let Bounded::Complete(rows) = rows else {
        return Err(WeftonError {
            code: ErrorCode::Conflict,
            message: format!(
                "too many waiting words for task {task_id} to verify; retry when the queue drained / 任務 {task_id} 等待中的指示太多，無法核實；請待佇列消化後重試"
            ),
            details: [(
                "reason".to_owned(),
                JsonValue::String("leader_words_unverifiable".into()),
            )]
            .into(),
        });
    };
    if rows.is_empty() {
        return Ok(rows);
    }
    // Words the holder's assignment already carried are heard, as in
    // `unheard_words`: after a hand-over the new seat's settled
    // assignment names them, while the orphaned originals stay QUEUED
    // on the old seat. Counting those would wedge the task forever.
    let heard = carried_by_settled_requests(store, project, task_id, &rows)?;
    let mut waiting = Vec::new();
    let mut live: BTreeMap<String, bool> = BTreeMap::new();
    for row in rows {
        if heard.contains(row.id.as_str()) {
            continue;
        }
        if string(&row.fields, "delivery_state") == Some("QUEUED") {
            waiting.push(row);
            continue;
        }
        let seat = string(&row.fields, "to").unwrap_or_default().to_owned();
        let entry = match live.get(&seat) {
            Some(seen) => *seen,
            None => {
                let seen = turn_live_for_task(store, &seat, task_id)?;
                live.insert(seat, seen);
                seen
            }
        };
        if !entry {
            waiting.push(row);
        }
    }
    waiting.sort_by_key(|row| number(&row.fields, "seq").unwrap_or(u64::MAX));
    Ok(waiting)
}

/// The ids of the words a settled worker request for this task
/// already carried: its seat heard them with the request, even when
/// the orphaned originals still wait on another seat. Bounded like
/// the waiting scan; over capacity the gate fails closed, never open.
fn carried_by_settled_requests(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
    candidates: &[StoredRecord],
) -> Result<BTreeSet<String>, WeftonError> {
    use wefton_state_ports::store::Bounded;
    // Old acknowledgements of unrelated words must not consume the
    // match budget for the current queue.
    let ids: BTreeSet<_> = candidates.iter().map(|row| row.id.as_str()).collect();
    let rows = store.list_bounded(
        "messages",
        &|row| {
            string(&row.fields, "project_id") == Some(project)
                && string(&row.fields, "task_id") == Some(task_id)
                && string(&row.fields, "delivery_state") == Some("ACKNOWLEDGED")
                && stamped_worker_request(row)
                && carried_ids(&row.fields).iter().any(|id| ids.contains(id))
        },
        512,
        100_000,
    )?;
    let Bounded::Complete(rows) = rows else {
        return Err(WeftonError {
            code: ErrorCode::Conflict,
            message: format!(
                "too many waiting words for task {task_id} to verify; retry when the queue drained / 任務 {task_id} 等待中的指示太多，無法核實；請待佇列消化後重試"
            ),
            details: [(
                "reason".to_owned(),
                JsonValue::String("leader_words_unverifiable".into()),
            )]
            .into(),
        });
    };
    let mut heard = BTreeSet::new();
    for row in rows {
        heard.extend(
            carried_ids(&row.fields)
                .into_iter()
                .filter(|id| ids.contains(id))
                .map(str::to_owned),
        );
    }
    Ok(heard)
}

/// Whether the seat runs a live turn of this task now: announced, for
/// this task, and its host still holds the steering lock (the lock
/// expires with the host; the announcement alone can outlive it).
fn turn_live_for_task(
    store: &dyn StorePort,
    seat: &str,
    task_id: &str,
) -> Result<bool, WeftonError> {
    let Some(agent) = store.get("agents", seat_id(seat))? else {
        return Ok(false);
    };
    if string(&agent.fields, RUNNING_TURN).is_none() {
        return Ok(false);
    }
    let Some(message) = string(&agent.fields, RUNNING_TURN_MESSAGE) else {
        return Ok(false);
    };
    let Some(row) = store.get("messages", message)? else {
        return Ok(false);
    };
    if string(&row.fields, "task_id") != Some(task_id) {
        return Ok(false);
    }
    match lock_steering(store, seat_id(seat)) {
        Ok(held) => {
            held.release()?;
            Ok(false)
        }
        Err(error) if string(&error.details, "reason") == Some("lock_timeout") => Ok(true),
        Err(error) => Err(error),
    }
}

/// The leader's added words on this task for the reviewer, oldest
/// first: every word stamped `forWorkOf` this task that was not taken
/// back, heard or not, rendered as the seat sees them. Bounded: at
/// most 32 words and 8,000 chars; what does not fit is named, never
/// silently dropped. `None` when there are none.
pub fn words_for_review(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
) -> Result<Option<String>, WeftonError> {
    use wefton_state_ports::store::Bounded;
    const MAX_WORDS: usize = 32;
    const MAX_CHARS: usize = 8_000;
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(None);
    };
    let seat = string(&task.fields, "assignee").map(seat_id).unwrap_or("");
    let rows = store.list_bounded(
        "messages",
        &|row| {
            string(&row.fields, "project_id") == Some(project)
                && string(&row.fields, FOR_WORK_OF) == Some(task_id)
                && string(&row.fields, "delivery_state") != Some("WITHDRAWN")
        },
        MAX_WORDS + 1,
        200_000,
    )?;
    let Bounded::Complete(mut rows) = rows else {
        return Ok(Some(
            "The leader's added words on this task are too many to quote here; read them on the task before judging / 領導者對本任務的指示太多，此處無法盡錄；請先在任務上讀完再審查"
                .to_string(),
        ));
    };
    rows.sort_by_key(|row| number(&row.fields, "seq").unwrap_or(u64::MAX));
    let over = rows.len().saturating_sub(MAX_WORDS);
    rows.truncate(MAX_WORDS);
    let mut parts = Vec::new();
    let mut used = 0usize;
    let mut cut = 0usize;
    for row in &rows {
        let former = string(&row.fields, "to").is_some_and(|to| seat_id(to) != seat);
        let line = render_word(row, former);
        let add = line.chars().count() + usize::from(!parts.is_empty());
        if used + add > MAX_CHARS && !parts.is_empty() {
            cut += 1;
            continue;
        }
        used += add;
        parts.push(line);
    }
    if parts.is_empty() {
        return Ok(None);
    }
    let mut block = String::from(
        "The leader's added words on this task, oldest first; judge whether the work answers them, and where they differ from the task text they decide / 領導者對本任務的追加指示（舊的在前）；請審查工作是否回應了它們，與任務文字不一致時以它們為準:\n",
    );
    block.push_str(&parts.join("\n"));
    let left = over + cut;
    if left > 0 {
        block.push_str(&format!(
            "\n(+{left} more word(s) on the task / 任務上另有 {left} 則)"
        ));
    }
    Ok(Some(block))
}

/// A body without what [`stamp`] adds, for telling a repeated send from a
/// different one. The stamp adds fields and never cuts text, so only
/// the added generation is set aside before comparing.
pub fn comparable(body: &BTreeMap<String, JsonValue>) -> BTreeMap<String, JsonValue> {
    let mut fields = body.clone();
    fields.remove("ownerEpoch");
    fields
}

/// Whether a stored request carries the leader's words: it keeps their
/// ids, or says more come with the next request.
pub fn carries_words(fields: &BTreeMap<String, JsonValue>) -> bool {
    matches!(fields.get(CARRIED_WORD_IDS), Some(JsonValue::Array(ids)) if !ids.is_empty())
        || number(fields, CARRIED_WORDS_MORE).is_some_and(|more| more > 0)
}

/// One bilingual line when a settled request left more of the leader's
/// words waiting (`carriedWordsMore > 0`), telling the leader how many
/// the worker has not got yet and that the next message brings them.
pub fn leftover_words_notice(fields: &BTreeMap<String, JsonValue>) -> Option<String> {
    let more = number(fields, CARRIED_WORDS_MORE).filter(|more| *more > 0)?;
    let worker = string(fields, "to").map(seat_id).unwrap_or("worker");
    Some(match string(fields, "task_id") {
        Some(task) => format!(
            "{worker} on {task} has not got {more} more word(s) of the leader yet; the next message brings them / {worker}（任務 {task}）尚有 {more} 則領導者指示未收到；下一則訊息會一併帶上"
        ),
        None => format!(
            "{worker} has not got {more} more word(s) of the leader yet; the next message brings them / {worker} 尚有 {more} 則領導者指示未收到；下一則訊息會一併帶上"
        ),
    })
}

/// The request as its seat sees it: its own text, led by the carried words.
pub fn shown_text(
    store: &dyn StorePort,
    fields: &BTreeMap<String, JsonValue>,
) -> Result<String, WeftonError> {
    let own = body_of(fields)
        .and_then(|body| string(body, "text"))
        .unwrap_or("");
    let ids = carried_ids(fields);
    let more = number(fields, CARRIED_WORDS_MORE).unwrap_or(0);
    if ids.is_empty() && more == 0 {
        return Ok(own.to_string());
    }
    let to = string(fields, "to").map(seat_id).unwrap_or("");
    let mut parts = Vec::with_capacity(ids.len() + 1);
    for id in ids {
        match store.get("messages", id)? {
            Some(row) => {
                let former =
                    string(&row.fields, "to").is_some_and(|said_to| seat_id(said_to) != to);
                parts.push(render_word(&row, former));
            }
            // The id outlived its word: say so, never silently drop it.
            None => parts.push(format!(
                "[leader / 領導者; word {id} is no longer stored / 指示已不在]"
            )),
        }
    }
    if more > 0 {
        parts.push(format!(
            "{more} more words of the leader come with the next request"
        ));
    }
    Ok(format!("{WORD_HEAD}{}{WORD_END}{own}", parts.join("\n")))
}

/// Who gets a BLOCKER about a task instead of a dispatcher: a dispatcher takes
/// every message for a brief, so the project's leader has to act on it. A
/// BLOCKER the leader itself sends to a dispatcher is what the leader wanted
/// and stays.
pub fn blocker_recipient(
    store: &dyn StorePort,
    project: &str,
    from: &str,
    to: &str,
) -> Result<Option<String>, WeftonError> {
    let dispatcher = store
        .get("agents", to)?
        .is_some_and(|agent| string(&agent.fields, "role") == Some("dispatcher"));
    if !dispatcher {
        return Ok(None);
    }
    Ok(
        wefton_state_ports::leader_inbox::leader_of_record(store, project)?
            .filter(|leader| leader != from && leader != to),
    )
}

/// The generation a message was made for, where one was written down: at the
/// top, in the body as older records have it, or on the message it answers.
fn made_for(store: &dyn StorePort, message: &StoredRecord) -> Result<Option<u64>, WeftonError> {
    let written = |row: &StoredRecord| {
        number(&row.fields, "ownerEpoch")
            .or_else(|| body_of(&row.fields).and_then(|body| number(body, "ownerEpoch")))
    };
    if let Some(epoch) = written(message) {
        return Ok(Some(epoch));
    }
    Ok(match string(&message.fields, "correlation_id") {
        Some(id) => store.get("messages", id)?.as_ref().and_then(written),
        None => None,
    })
}

/// Why a queued work message can never be delivered any more, or `None` while
/// it can (at once, or after a wait such as a blocked task).
pub fn dead_reason(
    store: &dyn StorePort,
    message: &StoredRecord,
) -> Result<Option<&'static str>, WeftonError> {
    let Some(kind) = kind_of(&message.fields).filter(|kind| WORKER_KINDS.contains(kind)) else {
        return Ok(None);
    };
    let Some(task_id) = string(&message.fields, "task_id") else {
        return Ok(None);
    };
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(Some("task_gone"));
    };
    if string(&task.fields, "assignee") != string(&message.fields, "to") {
        return Ok(Some("task_reassigned"));
    }
    let present = number(&task.fields, "ownerEpoch").unwrap_or(0);
    let stale = match made_for(store, message)? {
        Some(epoch) => epoch != present,
        // Nothing written down: written before the task last changed hands.
        // Both times are of one form; where one is missing it is delivered.
        None => string(&message.fields, "queued_at")
            .zip(string(&task.fields, "assignedAt"))
            .is_some_and(|(written, assigned)| written < assigned),
    };
    if stale {
        return Ok(Some("task_reassigned"));
    }
    let asks_for_report = matches!(kind, "worker_completion" | "loopguard_followup");
    Ok(match string(&task.fields, "state") {
        Some("DONE" | "CANCELLED" | "FAILED" | "VERIFIED") => Some("task_closed"),
        Some("REPORTED") if asks_for_report => Some("task_already_reported"),
        Some("READY" | "PENDING") if asks_for_report => Some("task_not_assigned"),
        _ => None,
    })
}

/// Withdraws a queued message that is dead and writes the audit record of
/// it, the two in one transaction, and says why.
pub fn withdraw_dead(
    store: &dyn StorePort,
    message_id: &str,
    actor: &str,
    now: SystemTime,
) -> Result<Option<&'static str>, WeftonError> {
    let Some(message) = store.get("messages", message_id)? else {
        return Ok(None);
    };
    if string(&message.fields, "delivery_state") != Some("QUEUED") {
        return Ok(None);
    }
    let Some(reason) = dead_reason(store, &message)? else {
        return Ok(None);
    };
    let project = string(&message.fields, "project_id")
        .unwrap_or_default()
        .to_string();
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(store, &project)?;
    if store.get("messages", message_id)?.as_ref() != Some(&message)
        || dead_reason(store, &message)? != Some(reason)
    {
        return Ok(None);
    }
    let JsonValue::Object(mut fields) = wefton_task_rules::msg_state::transition_delivery(
        &JsonValue::Object(message.fields.clone()),
        DeliveryState::Withdrawn,
        Some("withdrawn"),
        now,
    )?
    else {
        return Ok(None);
    };
    fields.insert("withdrawnReason".into(), JsonValue::String(reason.into()));
    let mut row = message.clone();
    row.fields = fields;
    // The key is the event's name in hex, as the other message records have it.
    let hex: String = format!("message.withdrawn_dead:{message_id}:{}", row.version)
        .bytes()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let key = format!("audit.obligation/{hex}");
    let data = JsonValue::Object(BTreeMap::from([
        ("messageId".into(), JsonValue::String(message_id.into())),
        ("reason".into(), JsonValue::String(reason.into())),
        ("outboxKey".into(), JsonValue::String(key.clone())),
    ]));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        "message.withdrawn_dead",
        &JsonValue::String(format!("project:{project}")),
        &JsonValue::String(message_id.into()),
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    let mut changes = Vec::new();
    crate::request::commit_request(
        store,
        &lock,
        &row,
        wefton_contracts::request::Event::Unwanted,
        wefton_state_ports::stall_zero_results::epoch_ms(now),
        &mut changes,
    )?;
    changes.push(wefton_state_ports::store::AuditedChange::Replace {
        collection: "messages".into(),
        record: row,
    });
    store.commit_audited_at_head(
        &changes,
        &[wefton_state_ports::store::AuditObligation {
            key,
            after_seq: 0,
            event,
        }],
    )?;
    lock.release()?;
    Ok(Some(reason))
}

/// The field of a sentence to a running turn that says which tasks it names,
/// each with its generation when the sentence was sent.
pub const NAMED_GENERATIONS: &str = "namedGenerations";

/// Stamps a sentence with the tasks its sender names: `stated`, the task the
/// send was given, and the ids in its words. A task that the host bound to the
/// sentence by itself is not named. A turn that takes the sentence may report
/// the named ones, at that generation and no other.
pub fn name_generations(
    store: &dyn StorePort,
    fields: &mut BTreeMap<String, JsonValue>,
    stated: Option<&str>,
) -> Result<(), WeftonError> {
    let words = match body_of(fields) {
        Some(body) if string(body, "kind") == Some("steer") => {
            string(body, "text").unwrap_or_default()
        }
        _ => return Ok(()),
    };
    let named: std::collections::BTreeSet<String> = words
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|word| word.starts_with("task_"))
        .chain(stated)
        .map(str::to_string)
        .collect();
    let project = string(fields, "project_id").map(str::to_string);
    let mut stamped = BTreeMap::new();
    for id in named {
        if let Some(task) = store.get("tasks", &id)?
            && string(&task.fields, "projectId") == project.as_deref()
        {
            let generation = number(&task.fields, "ownerEpoch").unwrap_or(0);
            stamped.insert(id, JsonValue::Number(JsonNumber::Unsigned(generation)));
        }
    }
    if !stamped.is_empty() {
        fields.insert(NAMED_GENERATIONS.into(), JsonValue::Object(stamped));
    }
    Ok(())
}
