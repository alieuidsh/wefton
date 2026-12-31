use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StoredRecord};

use super::st_store::FileStore;
use crate::st_record_retention::{
    ProtectSet, busy, message_timestamp, protected_fields, referenced_message, terminal,
};

pub const MESSAGES: &str = "messages";
pub const MESSAGE_ARCHIVE: &str = "messages-archive";
pub const MESSAGE_ARCHIVE_HOURS_DEFAULT: u64 = 24;
pub const MESSAGE_ARCHIVE_PRUNE_DAYS_DEFAULT: u64 = 7;

#[derive(Debug, Default, Clone)]
pub struct MessageArchiveReport {
    pub moved: Vec<String>,
    pub archive_pruned: Vec<String>,

    pub skipped_conflicts: Vec<String>,
    pub archive_skipped: Option<String>,
}

fn string<'a>(fields: &'a BTreeMap<String, JsonValue>, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|name| match fields.get(*name) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    })
}

fn retention_map(limits: &JsonValue) -> Option<&BTreeMap<String, JsonValue>> {
    match limits {
        JsonValue::Object(root) => match root.get("retention") {
            Some(JsonValue::Object(nested)) => Some(nested),
            Some(_) => None,
            None => Some(root),
        },
        _ => None,
    }
}

fn limit(limits: &JsonValue, key: &str, default: u64) -> u64 {
    let map = match retention_map(limits) {
        Some(map) => map,
        None => return default,
    };
    match map.get(key) {
        Some(JsonValue::Number(number)) => number.as_u64().unwrap_or(default),
        _ => default,
    }
}

pub fn archive_hours(effective_limits: &JsonValue) -> u64 {
    limit(
        effective_limits,
        "message_archive_hours",
        MESSAGE_ARCHIVE_HOURS_DEFAULT,
    )
}

fn archive_days(effective_limits: &JsonValue) -> u64 {
    limit(
        effective_limits,
        "messages_days",
        MESSAGE_ARCHIVE_PRUNE_DAYS_DEFAULT,
    )
}

fn now_nanos(now: SystemTime) -> i128 {
    match now.duration_since(UNIX_EPOCH) {
        Ok(span) => span.as_nanos() as i128,
        Err(overflow) => -(overflow.duration().as_nanos() as i128),
    }
}

fn open_guards(tasks: &[StoredRecord]) -> (BTreeSet<String>, BTreeSet<String>) {
    let open: BTreeSet<String> = tasks
        .iter()
        .filter(|task| !terminal(task, "tasks"))
        .map(|task| task.id.clone())
        .collect();
    let referenced: BTreeSet<String> = tasks
        .iter()
        .filter(|task| open.contains(&task.id))
        .filter_map(referenced_message)
        .map(str::to_owned)
        .collect();
    (open, referenced)
}

fn open_task(
    record: &StoredRecord,
    open: &BTreeSet<String>,
    referenced: &BTreeSet<String>,
) -> bool {
    string(&record.fields, &["taskId", "task_id"]).is_some_and(|id| open.contains(id))
        || referenced.contains(&record.id)
}

pub fn maintain_message_archive(
    store: &FileStore,
    effective_limits: &JsonValue,
    protect: &ProtectSet,
    now: SystemTime,
) -> Result<MessageArchiveReport, WeftonError> {
    let tasks = match super::st_store::sqlite_prune::snapshot(store, "tasks") {
        Ok(tasks) => tasks,
        Err(error) if error.message.contains("retention record limit reached") => {
            return Ok(MessageArchiveReport {
                archive_skipped: Some("open_task_snapshot_over_cap".into()),
                ..MessageArchiveReport::default()
            });
        }
        Err(error) => return Err(error),
    };
    let (open, referenced) = open_guards(&tasks);
    let now_ns = now_nanos(now);
    let archive_cutoff = i128::from(archive_hours(effective_limits)) * 3_600_000_000_000;
    let mut moved = Vec::new();
    let mut skipped_conflicts: Vec<String> = Vec::new();

    let mut start = 0;
    loop {
        let batch = super::st_store::sqlite_prune::archive_and_prune_tolerant(
            store,
            MESSAGES,
            MESSAGE_ARCHIVE,
            start,
            &|record| {
                let fields = &record.fields;
                if protected_fields(fields) || busy(fields, protect) {
                    return false;
                }
                if open_task(record, &open, &referenced) {
                    return false;
                }
                if !terminal(record, MESSAGES) {
                    return false;
                }
                match message_timestamp(record) {
                    None => false,
                    Some(stamp) => now_ns.saturating_sub(stamp) > archive_cutoff,
                }
            },
            &mut |record| {
                Ok(InsertRecord {
                    id: record.id.clone(),
                    fields: record.fields.clone(),
                })
            },
        )?;
        let batch = batch.value;
        for id in batch.skipped {
            if !skipped_conflicts.contains(&id) {
                skipped_conflicts.push(id);
            }
        }
        moved.extend(batch.moved);
        start = batch.next;
        if batch.done {
            break;
        }
    }
    let days = archive_days(effective_limits);
    let cutoff = i128::from(days) * 86_400_000_000_000;

    let mut pruned = Vec::new();
    let mut start = 0;
    loop {
        match super::st_store::sqlite_prune::prune_window(
            store,
            MESSAGE_ARCHIVE,
            start,
            &|record| {
                let fields = &record.fields;
                if protected_fields(fields) || busy(fields, protect) {
                    return false;
                }
                if open_task(record, &open, &referenced) {
                    return false;
                }
                if !terminal(record, MESSAGES) {
                    return false;
                }
                match message_timestamp(record) {
                    None => false,
                    Some(stamp) => now_ns.saturating_sub(stamp) > cutoff,
                }
            },
        ) {
            Ok(batch) => {
                let batch = batch.value;
                pruned.extend(batch.removed);
                start = batch.next;
                if batch.done {
                    break;
                }
            }
            Err(error) if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "audit_pending_sources_unavailable") =>
            {
                return Ok(MessageArchiveReport {
                    moved,
                    archive_pruned: pruned,
                    skipped_conflicts,
                    archive_skipped: Some("unknown_pending".into()),
                });
            }
            Err(error) => return Err(error),
        }
    }
    Ok(MessageArchiveReport {
        moved,
        archive_pruned: pruned,
        skipped_conflicts,
        archive_skipped: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dg_msglog_archive_hours_default() {
        let defaults = JsonValue::Object(Default::default());
        assert_eq!(archive_hours(&defaults), 24);
        assert_eq!(archive_days(&defaults), 7);
    }
}
