//! The project-scoped queue for notices addressed to the office of leader.
//! The store keeps every notice; each wait delivers one page, oldest
//! first, and the rest stays for the next wait. Nothing is ever lost.
use crate::stall_zero::{insert, replace, stall_error};
use crate::store::{AuditedChange, StorePort, StoredRecord};
use serde::{Deserialize, Serialize};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

pub const LEADER_RECORD: &str = "leader-record";
const COLLECTION: &str = "leader-inbox";
const BAD_COLLECTION: &str = "leader-inbox-bad";
/// Notices delivered per wait, oldest first. What waits beyond the page
/// stays in the store; the next wait delivers it.
const CAPACITY: usize = 64;
const TEXT_LIMIT: usize = 4096;
const FIELD_LIMIT: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    pub id: String,
    pub kind: String,
    pub agent: String,
    pub text: String,
    pub at_ms: u64,
}

#[derive(Default, Deserialize, Serialize)]
struct Inbox {
    /// Every waiting notice, oldest first. Unbounded: more than the page
    /// holds stays here, and the next wait delivers it.
    pending: Vec<Notice>,
}

/// The retired writer put up to 64 notices beside (or instead of) the
/// payload. Read both from this version. The next normal replacement
/// writes just the payload, including any notices still waiting.
fn decode(row: &StoredRecord) -> Result<Inbox, WeftonError> {
    let invalid = || stall_error(ErrorCode::IntegrityFailure, "invalid stored leader inbox");
    let mut inbox: Inbox = if row.fields.contains_key("payload") {
        crate::stall_zero::decode(row)?
    } else {
        Inbox::default()
    };
    let Some(JsonValue::Array(entries)) = row.fields.get("pending") else {
        return if row.fields.contains_key("payload") {
            Ok(inbox)
        } else {
            Err(invalid())
        };
    };
    if entries.is_empty() || entries.len() > CAPACITY {
        return Err(invalid());
    }
    let overflow = match row.fields.get("overflow") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => *n,
        None if row.fields.contains_key("payload") => 0,
        _ => return Err(invalid()),
    };
    for entry in entries {
        let JsonValue::Object(fields) = entry else {
            return Err(invalid());
        };
        let string = |key: &str| match fields.get(key) {
            Some(JsonValue::String(s)) => Ok(s.as_str()),
            _ => Err(invalid()),
        };
        let id = string("id")?;
        let Some(JsonValue::Number(JsonNumber::Unsigned(at_ms))) = fields.get("at_ms") else {
            return Err(invalid());
        };
        if string("kind")? != "split_proposal" || !id.starts_with("split:") {
            return Err(invalid());
        }
        let original = string("text")?;
        let summary = original
            .split_once(". Accept with ")
            .map_or(original, |(parts, _)| parts);
        let mut notice = Notice {
            id: id.into(),
            kind: "worker_question".into(),
            agent: string("agent")?.into(),
            text: format!(
                "{} — Answer the worker about the scope. / 請回覆工作者任務範圍。",
                summary.trim_start_matches("task_split_proposed: ")
            ),
            at_ms: *at_ms,
        };
        truncate_notice(&mut notice);
        inbox.pending.push(notice);
    }
    if overflow > 0 {
        inbox.pending.push(Notice {
            id: format!("lost-scope-notices:{}", row.id),
            kind: "warning".into(),
            agent: "human:runner".into(),
            text: format!("The previous writer omitted {overflow} notices. Check blocked tasks. / 舊版漏存了 {overflow} 則通知，請檢查受阻任務。"),
            at_ms: 0,
        });
    }
    Ok(inbox)
}

/// The overflow line, shared by delivery (`take`) and display (`peek`
/// readers), so both name the same count the same way: how many wait
/// beyond this page, and the wait that delivers them.
pub fn overflow_text(project: &str, count: u64) -> String {
    let wait =
        wefton_foundation::next_command::PrintedCommand::wefton(&["wait"]).flag("project", project);
    format!(
        "leader_inbox_overflow: {count} additional notices wait beyond this page; run `{wait}` for the next page, nothing was lost. / 另有 {count} 則通知在本頁之外等候；請執行 `{wait}` 接收下一頁，沒有遺失。"
    )
}

/// Commit a batch that carries a notice. All notices of a project share one
/// row, so another notice at the same moment refuses the batch although nothing
/// else changed: it is built again from what is stored now. A conflict that
/// stays is a real one.
pub fn tell(
    store: &dyn StorePort,
    mut build: impl FnMut() -> Result<Vec<AuditedChange>, WeftonError>,
) -> Result<(), WeftonError> {
    let mut left = 8;
    loop {
        left -= 1;
        let changes = build()?;
        if changes.is_empty() {
            return Ok(());
        }
        match store.commit_batch(&changes) {
            Err(error) if error.code == ErrorCode::Conflict && left > 0 => {}
            result => return result.map(drop),
        }
    }
}

/// Address for messages that follow the recorded holder even during a vacancy.
pub fn leader_of_record(
    store: &dyn StorePort,
    project: &str,
) -> Result<Option<String>, WeftonError> {
    resolve_leader(store, project, None)
}

/// An existing lease takes precedence over the routing record, even when
/// it no longer grants anyone the right to claim the office inbox.
pub fn office_leader(
    store: &dyn StorePort,
    project: &str,
    now: std::time::SystemTime,
) -> Result<Option<String>, WeftonError> {
    resolve_leader(store, project, Some(now))
}

fn resolve_leader(
    store: &dyn StorePort,
    project: &str,
    claim_at: Option<std::time::SystemTime>,
) -> Result<Option<String>, WeftonError> {
    if let Some(row) = store.get("leases", project)? {
        if let Some(now) = claim_at {
            let Some(JsonValue::String(expiry)) = row.fields.get("expiresAt") else {
                return Ok(None);
            };
            if row.fields.get("released") == Some(&JsonValue::Bool(true))
                || expiry.len() != 24
                || wefton_foundation::runtime_time::parse_iso_time(expiry)
                    .is_none_or(|end| end <= now)
            {
                return Ok(None);
            }
        }
        for key in ["holderId", "leaderId"] {
            if let Some(JsonValue::String(id)) = row.fields.get(key)
                && !id.is_empty()
            {
                return Ok(Some(id.clone()));
            }
        }
        if claim_at.is_some() {
            return Ok(None);
        }
    }
    let row = store.get(LEADER_RECORD, project)?;
    Ok(row.and_then(|row| match row.fields.get("leaderId") {
        Some(JsonValue::String(id)) if !id.is_empty() => Some(id.clone()),
        _ => None,
    }))
}

/// Include this change in the same batch as the originating event. A version
/// conflict requires the caller to recompute the change from the current inbox;
/// `tell` does it. Every notice is kept: more than the page holds stays in
/// the store, and the next wait delivers it.
pub fn enqueue(
    store: &dyn StorePort,
    project: &str,
    notice: Notice,
) -> Result<AuditedChange, WeftonError> {
    plan_enqueue(pending_row(store, project)?, project, notice)
}

/// A receipt can accompany this change only when it retains the payload in
/// the pending list. The store keeps every notice, so the payload is always
/// retained and the change is always `Some`.
pub fn enqueue_payload(
    store: &dyn StorePort,
    project: &str,
    notice: Notice,
) -> Result<Option<AuditedChange>, WeftonError> {
    enqueue(store, project, notice).map(Some)
}

fn pending_row(
    store: &dyn StorePort,
    project: &str,
) -> Result<(Option<StoredRecord>, Inbox), WeftonError> {
    let row = store.get(COLLECTION, project)?;
    let inbox = row.as_ref().map(decode).transpose()?.unwrap_or_default();
    Ok((row, inbox))
}

/// For producers with one stable id per outstanding notice. Check every
/// page on the very version being replaced, including on conflict retry.
pub fn tell_once(store: &dyn StorePort, project: &str, notice: &Notice) -> Result<(), WeftonError> {
    tell(store, || {
        let current = pending_row(store, project)?;
        if current.1.pending.iter().any(|n| n.id == notice.id) {
            return Ok(Vec::new());
        }
        Ok(vec![plan_enqueue(current, project, notice.clone())?])
    })
}

fn truncate_notice(notice: &mut Notice) {
    for (value, limit) in [
        (&mut notice.text, TEXT_LIMIT),
        (&mut notice.agent, FIELD_LIMIT),
        (&mut notice.kind, FIELD_LIMIT),
        (&mut notice.id, FIELD_LIMIT),
    ] {
        if value.len() > limit {
            value.truncate(value.floor_char_boundary(limit));
        }
    }
}

fn plan_enqueue(
    (row, mut inbox): (Option<StoredRecord>, Inbox),
    project: &str,
    mut notice: Notice,
) -> Result<AuditedChange, WeftonError> {
    truncate_notice(&mut notice);
    inbox.pending.push(notice);
    match row {
        Some(row) => replace(COLLECTION, &row, &inbox),
        None => insert(COLLECTION, project, &inbox),
    }
}

/// Resolve against the same version of the inbox that will be replaced.
/// Duplicate notice ids do not make the other notice a match.
pub fn clear_task(
    store: &dyn StorePort,
    project: &str,
    task: &str,
) -> Result<Option<AuditedChange>, WeftonError> {
    let Some(row) = store.get(COLLECTION, project)? else {
        return Ok(None);
    };
    let mut inbox: Inbox = decode(&row)?;
    let mut kept = Vec::new();
    let mut changed = false;
    for notice in inbox.pending {
        if crate::reminders::all_subjects_closed(store, &notice, Some(task))? {
            changed = true;
        } else {
            kept.push(notice);
        }
    }
    inbox.pending = kept;
    changed
        .then(|| replace(COLLECTION, &row, &inbox))
        .transpose()
}

/// Drop the pending notices a predicate selects (a dropped task's own),
/// as one change for the caller's batch. `None` when nothing matches.
/// The overflow count is history and stays.
pub fn remove_where(
    store: &dyn StorePort,
    project: &str,
    mut drop_notice: impl FnMut(&Notice) -> bool,
) -> Result<Option<AuditedChange>, WeftonError> {
    let Some(row) = store.get(COLLECTION, project)? else {
        return Ok(None);
    };
    let mut inbox: Inbox = decode(&row)?;
    let before = inbox.pending.len();
    inbox.pending.retain(|notice| !drop_notice(notice));
    if inbox.pending.len() == before {
        return Ok(None);
    }
    Ok(Some(replace(COLLECTION, &row, &inbox)?))
}

/// The timer item one notice warns about: a timer alert id is
/// `{kind}:{item}:{step}` (one notice per alert step), and the same
/// stuck item must show once. `None` for any other notice.
fn timer_item(notice: &Notice) -> Option<(&str, &str, &str)> {
    if notice.kind != "timer_alert" {
        return None;
    }
    let (kind, item) = crate::reminders::timer_cause(&notice.id)?;
    Some((kind, item, &notice.agent))
}

fn timer_order(notice: &Notice) -> (u64, u64) {
    let step = notice
        .id
        .rsplit_once(':')
        .and_then(|(_, step)| step.parse().ok())
        .unwrap_or(0);
    (notice.at_ms, step)
}

/// One notice per waiting thing: timer alerts about the same item
/// collapse to the newest (latest enqueue, then highest step), so a
/// message stuck for days shows once, not once per alert step. Every
/// other notice passes through in order; the collapsed survivors keep
/// the position of their newest member.
pub fn collapse_timer_alerts(notices: Vec<Notice>) -> Vec<Notice> {
    use std::collections::{BTreeMap, BTreeSet};
    let mut newest = BTreeMap::new();
    for (index, notice) in notices.iter().enumerate() {
        let Some(key) = timer_item(notice) else {
            continue;
        };
        let better = match newest.get(&key) {
            None => true,
            Some(&kept) => timer_order(notice) > timer_order(&notices[kept]),
        };
        if better {
            newest.insert(key, index);
        }
    }
    if newest.len() == notices.iter().filter(|n| timer_item(n).is_some()).count() {
        return notices;
    }
    let keep: BTreeSet<usize> = newest.into_values().collect();
    notices
        .into_iter()
        .enumerate()
        .filter(|(index, notice)| timer_item(notice).is_none() || keep.contains(index))
        .map(|(_, notice)| notice)
        .collect()
}

/// Read the pending notices without claiming them, oldest first, plus the
/// overflow count. `status` and `inbox` show what waits; `wait` delivers it.
pub fn peek(store: &dyn StorePort, project: &str) -> (Vec<Notice>, u64) {
    peek_result(store, project).unwrap_or_default()
}

/// Retention needs dependencies from the whole pending queue, including
/// notices beyond the first delivery page. None means defer the sweep.
pub fn pending_bounded(
    store: &dyn StorePort,
    project: &str,
    max_notices: usize,
) -> Result<Option<Vec<Notice>>, WeftonError> {
    let Some(row) = store.get(COLLECTION, project)? else {
        return Ok(Some(Vec::new()));
    };
    if matches!(row.fields.get("payload"), Some(JsonValue::String(s)) if s.len() > 16 * 1024 * 1024)
    {
        return Ok(None);
    }
    let pending = decode(&row)?.pending;
    Ok((pending.len() <= max_notices).then_some(pending))
}

/// The same read, with a store or decode error kept as an error: a
/// reader that must never show a broken store as an empty inbox.
pub fn peek_result(
    store: &dyn StorePort,
    project: &str,
) -> Result<(Vec<Notice>, u64), WeftonError> {
    peek_matching(store, project, |_| true)
}

/// Select and coalesce before paging. Otherwise a full page of unrelated
/// notices can permanently hide a watched seat or a later timer step.
pub fn peek_matching(
    store: &dyn StorePort,
    project: &str,
    keep: impl Fn(&Notice) -> bool,
) -> Result<(Vec<Notice>, u64), WeftonError> {
    let Some(row) = store.get(COLLECTION, project)? else {
        return Ok((Vec::new(), 0));
    };
    let inbox: Inbox = decode(&row)?;
    let pending = inbox
        .pending
        .into_iter()
        .filter(keep)
        .filter_map(|notice| present(store, &notice).map(|(shown, _)| shown))
        .collect();
    let mut pending = collapse_timer_alerts(pending);
    let more = pending.len().saturating_sub(CAPACITY);
    pending.truncate(CAPACITY);
    Ok((pending, more as u64))
}

/// Never let an unreadable reminder hide the others. A malformed
/// reminder is quarantined only after its warning has been delivered.
fn present(store: &dyn StorePort, notice: &Notice) -> Option<(Notice, bool)> {
    let problem = if crate::reminders::is_notice_kind(&notice.kind)
        && crate::reminders::malformed_id(&notice.id)
    {
        "Malformed reminder ID".to_owned()
    } else {
        match crate::reminders::relevant(store, notice) {
            Ok(true) => return Some((notice.clone(), false)),
            Ok(false) => return None,
            Err(error) => format!("Unreadable reminder: {}", error.message),
        }
    };
    let mut shown = notice.clone();
    shown.text = format!("{problem} {:?}: {}", notice.id, notice.text);
    Some((shown, true))
}

/// Contribute the exact displayed occurrences to the caller's one
/// post-flush batch. Match the whole occurrence: replacing text under
/// an old id or appending to a full inbox must not lose the new words.
pub fn plan_seen(
    store: &dyn StorePort,
    project: &str,
    notices: &[&Notice],
    _overflow: u64,
    messages: &[&str],
    writes: &mut Vec<AuditedChange>,
) -> Result<(), WeftonError> {
    let Some(row) = store.get(COLLECTION, project)? else {
        return Ok(());
    };
    let mut inbox: Inbox = decode(&row)?;
    let mut shown = notices.to_vec();
    // A displayed timer stands for earlier steps only if its exact
    // occurrence is still here. Never receipt an append after that step.
    let mut timers = std::collections::BTreeMap::new();
    for seen in notices {
        if let Some(key) = timer_item(seen)
            && let Some(index) = inbox.pending.iter().position(|n| n == *seen)
        {
            timers.insert(key, (index, timer_order(seen)));
        }
    }
    let mut changed = false;
    let mut rest = Vec::new();
    for (index, notice) in inbox.pending.into_iter().enumerate() {
        if notice.kind == "leader_identity_only"
            && notice
                .id
                .strip_prefix("leader-waiting:")
                .is_some_and(|id| messages.contains(&id))
        {
            changed = true;
            continue;
        }
        let Some((candidate, bad)) = present(store, &notice) else {
            // Stale reminders occupy real slots. Recheck them on this
            // version before reclaiming capacity.
            if notice.kind == "leader_identity_only" {
                rest.push(notice);
            } else {
                changed = true;
            }
            continue;
        };
        if !bad
            && let Some(key) = timer_item(&notice)
            && let Some(&(end, order)) = timers.get(&key)
            && index < end
            && timer_order(&notice) < order
        {
            changed = true;
            continue;
        }
        let Some(position) = shown.iter().position(|n| **n == candidate) else {
            rest.push(notice);
            continue;
        };
        shown.swap_remove(position);
        if bad {
            let id = format!("{project}:{}:{index}", row.version);
            writes.push(insert(BAD_COLLECTION, &id, &notice)?);
        }
        changed = true;
    }
    inbox.pending = rest;
    if changed {
        writes.push(replace(COLLECTION, &row, &inbox)?);
    }
    Ok(())
}
