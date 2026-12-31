//! The one door for changing a task record's holder (`assignee`).

use std::collections::{BTreeMap, BTreeSet};

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

use crate::store::{AuditedChange, StorePort};

/// Begin a new rework cycle (and reset `review_fix_loops`) when the target
/// seat is neither the present holder nor already recorded in `heldBy`.
pub struct FreshCycle<'a>(
    pub &'a dyn StorePort,
    pub &'a str,
    pub &'a dyn Fn() -> Result<u32, WeftonError>,
    pub &'a mut Vec<AuditedChange>,
);

/// The single place in the workspace that writes `"assignee"` and `"assignedBase"`.
fn write_raw(fields: &mut BTreeMap<String, JsonValue>, assignee: JsonValue, base: JsonValue) {
    if fields.get("assignee") != Some(&assignee) {
        fields.remove(crate::reminders::HANDOVER_PENDING);
        fields.remove(crate::reminders::HANDOVER_MOVE);
    }
    fields.insert("assignee".into(), assignee);
    fields.insert("assignedBase".into(), base);
}

const MAX_HOLDERS: usize = 4096;

fn history_limit() -> WeftonError {
    WeftonError { code: ErrorCode::InvalidInput, message: "Task holder history exceeds its limit; no assignment changed / 任務持有人紀錄超過上限；指派未變更".into(), details: BTreeMap::new() }
}

/// Return all known earlier holders, including evidence on records without `heldBy`.
pub fn earlier_holders(
    fields: &BTreeMap<String, JsonValue>,
) -> Result<BTreeSet<String>, WeftonError> {
    holder_history(fields, false)
}

/// Review uses every holder and the reporter, rejecting unreadable holder lists.
pub fn review_authors(
    fields: &BTreeMap<String, JsonValue>,
) -> Result<BTreeSet<String>, WeftonError> {
    holder_history(fields, true)
}

fn holder_history(
    fields: &BTreeMap<String, JsonValue>,
    review: bool,
) -> Result<BTreeSet<String>, WeftonError> {
    let mut held = BTreeSet::new();
    let mut add = |value: Option<&JsonValue>| {
        if let Some(JsonValue::String(id)) = value
            && !id.is_empty()
        {
            held.insert(id.clone());
        }
    };
    let history = fields.get("heldBy");
    if review && history.is_some_and(|value| !matches!(value, JsonValue::Array(items) if items.len() <= MAX_HOLDERS && items.iter().all(|item| matches!(item, JsonValue::String(id) if !id.is_empty())))) {
        return Err(history_limit());
    }
    if let Some(JsonValue::Array(items)) = history {
        if items.len() > MAX_HOLDERS {
            return Err(history_limit());
        }
        for item in items {
            add(Some(item));
        }
    } else {
        if let Some(JsonValue::Array(history)) = fields.get("handovers") {
            if history.len() > MAX_HOLDERS {
                return Err(history_limit());
            }
            for entry in history {
                if let JsonValue::Object(entry) = entry {
                    add(entry.get("fromSeat"));
                }
            }
        }
        add(fields.get("reworkWorkerSwappedFrom"));
    }
    if review || history.is_none_or(|value| !matches!(value, JsonValue::Array(_))) {
        add(fields.get("reportedBy"));
    }
    if held.len() > MAX_HOLDERS {
        return Err(history_limit());
    }
    Ok(held)
}

fn save_holders(fields: &mut BTreeMap<String, JsonValue>, held: BTreeSet<String>) {
    fields.insert(
        "heldBy".into(),
        JsonValue::Array(held.into_iter().map(JsonValue::String).collect()),
    );
}

/// Clear a task's assignee and base, preserving its former holder.
pub fn clear_assignee(fields: &mut BTreeMap<String, JsonValue>) -> Result<(), WeftonError> {
    let mut held = earlier_holders(fields)?;
    if let Some(JsonValue::String(old)) = fields.get("assignee")
        && !old.is_empty()
    {
        held.insert(old.clone());
    }
    if held.len() > MAX_HOLDERS {
        return Err(history_limit());
    }
    save_holders(fields, held);
    write_raw(fields, JsonValue::Null, JsonValue::Null);
    Ok(())
}

/// Change the holder, preserving the earlier holders and beginning a fresh cycle when appropriate.
pub fn set_holder(
    fields: &mut BTreeMap<String, JsonValue>,
    seat: &str,
    base: JsonValue,
    cycle: Option<FreshCycle<'_>>,
) -> Result<bool, WeftonError> {
    let previous = match fields.get("assignee") {
        Some(JsonValue::String(old)) if !old.is_empty() => Some(old.clone()),
        _ => None,
    };
    let mut held = earlier_holders(fields)?;
    let already_held = previous.as_deref() == Some(seat) || held.contains(seat);
    if let Some(old) = previous.filter(|old| old != seat) {
        held.insert(old);
    }
    held.remove(seat);
    if held.len() > MAX_HOLDERS {
        return Err(history_limit());
    }
    save_holders(fields, held);
    write_raw(fields, JsonValue::String(seat.to_owned()), base);
    let Some(FreshCycle(store, task_id, project_limit, changes)) = cycle else {
        return Ok(false);
    };
    if already_held {
        return Ok(false);
    }
    let zero = || JsonValue::Number(JsonNumber::Unsigned(0));
    let no = || JsonValue::Bool(false);
    for (k, v) in [
        ("reworkRound", zero()),
        ("reworkLimitReached", no()),
        ("lastReworkFindings", JsonValue::Null),
        ("lastReworkReviewer", JsonValue::Null),
        ("reworkWorkerSwappedFrom", JsonValue::Null),
        ("reworkWorkerSwapRound", JsonValue::Null),
        ("reworkWorkerSwapReviewId", JsonValue::Null),
        ("reworkWorkerSwapUnavailable", no()),
        ("reworkWorkerSwapEarlier", JsonValue::Null),
    ] {
        fields.insert(k.into(), v);
    }
    if let Some(mut loop_row) = store.get("review_fix_loops", task_id)? {
        let project_limit = project_limit()?;
        let limit = JsonValue::Number(JsonNumber::Unsigned(u64::from(project_limit)));
        for (k, v) in [
            ("charged", zero()),
            ("base_round", zero()),
            ("limit", limit),
            ("status", JsonValue::String("open".into())),
            ("next_round", JsonValue::Null),
            ("owner_notice_emitted", no()),
            ("dispatches", JsonValue::Object(BTreeMap::new())),
            ("verdicts", JsonValue::Object(BTreeMap::new())),
            ("check_failures", JsonValue::Object(BTreeMap::new())),
            ("diverged", no()),
            ("stronger_pair_sent", no()),
        ] {
            loop_row.fields.insert(k.into(), v);
        }
        for k in [
            "takeover",
            "leaderOpenedRounds",
            "syncPending",
            "repair_due_ms",
            "repair_round",
            "verdict_due_ms",
            "verdict_round",
        ] {
            loop_row.fields.remove(k);
        }
        changes.push(AuditedChange::Replace {
            collection: "review_fix_loops".into(),
            record: loop_row,
        });
    }
    Ok(true)
}
