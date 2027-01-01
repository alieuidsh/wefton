//! Merge-queue admission and batch records.
//!
//! `review` owns integration state: a task enters the queue once, at its
//! first fresh final PASS, under a project sequence counter. A leader
//! priority change bumps the queue generation without renumbering rows.
//! Batch records persist plan, stack, gate receipt and promotion state so
//! `status` reports durable truth after a restart.

use std::collections::BTreeMap;

use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StatePorts, StoredRecord};

pub const QUEUE: &str = "integration-queue";
pub const META: &str = "integration-meta";
pub const BATCHES: &str = "integration-batches";
pub const OWED: &str = "integration-owed";
pub const FLAKES: &str = "integration-flakes";
pub const META_QUEUE_ID: &str = "queue";
pub const MAX_QUEUE_ROWS: usize = 512;

fn field<'a>(record: &'a StoredRecord, name: &str) -> Option<&'a str> {
    match record.fields.get(name) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    }
}

fn field_u64(record: &StoredRecord, name: &str) -> Option<u64> {
    match record.fields.get(name) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        Some(JsonValue::Number(JsonNumber::Signed(value))) => u64::try_from(*value).ok(),
        _ => None,
    }
}

fn bounded_rows(
    store: &dyn wefton_state_ports::store::StorePort,
    collection: &str,
    filter: impl Fn(&StoredRecord) -> bool,
) -> Result<Vec<StoredRecord>, WeftonError> {
    let mut cursor = String::new();
    let mut out = Vec::new();
    for _ in 0..=8192 {
        let page = store.list_page(collection, &cursor, 128)?;
        let Some(last) = page.last() else {
            return Ok(out);
        };
        if last.id <= cursor {
            break;
        }
        cursor.clone_from(&last.id);
        out.extend(page.into_iter().filter(&filter));
        if out.len() > MAX_QUEUE_ROWS {
            break;
        }
    }
    Err(WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Conflict,
        message: "Integration scan exceeds the supported bound.".into(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("integration_scan_incomplete".into()),
        )]),
    })
}
/// One queued row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueRow {
    pub task: String,
    pub sequence: u64,
    pub priority: bool,
}

/// Queue counter state: next sequence to hand out and priority generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueMeta {
    pub next_sequence: u64,
    pub generation: u64,
}

fn meta_of(record: &StoredRecord) -> QueueMeta {
    QueueMeta {
        next_sequence: field_u64(record, "nextSequence").unwrap_or(1),
        generation: field_u64(record, "generation").unwrap_or(0),
    }
}

/// Read queue meta, defaulting to a fresh counter.
pub fn queue_meta(state: &dyn StatePorts, project: &str) -> Result<QueueMeta, WeftonError> {
    let store = state.project_store(project)?;
    Ok(store
        .get(META, META_QUEUE_ID)?
        .map(|record| meta_of(&record))
        .unwrap_or(QueueMeta {
            next_sequence: 1,
            generation: 0,
        }))
}

/// Prepare queue changes for the same transaction as the task approval.
/// Planner repair uses the identical admission check while holding the project lock.
/// Shared admission-eligibility predicate: a task of this project with no
/// batch attachment, a final REPORTED/DONE state, a PASS, a policy omission
/// or a waiver for the present report, and no reported restack. Queue
/// membership is checked separately by each caller (the store row for
/// `admission`, the queued-id set for read-path scans), so all three agree
/// on which tasks count.
pub fn admission_eligible(task: &StoredRecord, project: &str) -> bool {
    admission_eligible_on_main(task, project, task.fields.contains_key("integratedBatch"))
}

/// The planner can admit a report with no corresponding promotion on current
/// main, even if another report for that task was promoted.
pub fn admission_eligible_on_main(
    task: &StoredRecord,
    project: &str,
    report_promoted: bool,
) -> bool {
    field(task, "projectId") == Some(project)
        // An advisory review never represents work to be promoted. Treat even
        // a malformed marker as advisory rather than admitting it by mistake.
        && !task.fields.contains_key("second_look_of")
        && !report_promoted
        && !task.fields.contains_key("resolutionBatch")
        && matches!(field(task, "state"), Some("REPORTED" | "DONE"))
        && (wefton_feature_ports::review_freshness::selected_pass(&task.fields).is_some()
            || wefton_feature_ports::messages::delivered_review_skip(&task.fields).is_some()
            || wefton_feature_ports::messages::review_waiver_for_current(&task.fields).is_some())
        && !matches!(task.fields.get("restack"),Some(JsonValue::Object(r)) if r.get("state")==Some(&JsonValue::String("reported".into())))
}

pub(crate) fn admission(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    task: &StoredRecord,
) -> Result<Vec<wefton_state_ports::store::AuditedChange>, WeftonError> {
    admission_on_main(
        store,
        project,
        task,
        task.fields.contains_key("integratedBatch"),
    )
}

pub(crate) fn admission_on_main(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    task: &StoredRecord,
    work_on_current_main: bool,
) -> Result<Vec<wefton_state_ports::store::AuditedChange>, WeftonError> {
    use wefton_state_ports::store::AuditedChange;
    if !admission_eligible_on_main(task, project, work_on_current_main)
        || store.get(QUEUE, &task.id)?.is_some()
    {
        return Ok(vec![]);
    }
    let meta = store.get(META, META_QUEUE_ID)?;
    let sequence = meta.as_ref().map(meta_of).map_or(1, |m| m.next_sequence);
    let next = sequence.checked_add(1).ok_or_else(|| WeftonError {
        code: wefton_foundation::core_error::ErrorCode::LimitExceeded,
        message: "Queue sequence exhausted".into(),
        details: Default::default(),
    })?;
    let mut fields = meta.as_ref().map(|r| r.fields.clone()).unwrap_or_else(|| {
        BTreeMap::from([
            ("projectId".into(), JsonValue::String(project.into())),
            (
                "generation".into(),
                JsonValue::Number(JsonNumber::Unsigned(0)),
            ),
        ])
    });
    fields.insert(
        "nextSequence".into(),
        JsonValue::Number(JsonNumber::Unsigned(next)),
    );
    let counter = if let Some(mut record) = meta {
        record.fields = fields;
        AuditedChange::Replace {
            collection: META.into(),
            record,
        }
    } else {
        AuditedChange::Insert {
            collection: META.into(),
            record: InsertRecord {
                id: META_QUEUE_ID.into(),
                fields,
            },
        }
    };
    Ok(vec![
        counter,
        AuditedChange::Insert {
            collection: QUEUE.into(),
            record: InsertRecord {
                id: task.id.clone(),
                fields: BTreeMap::from([
                    ("projectId".into(), JsonValue::String(project.into())),
                    ("task".into(), JsonValue::String(task.id.clone())),
                    (
                        "sequence".into(),
                        JsonValue::Number(JsonNumber::Unsigned(sequence)),
                    ),
                    ("priority".into(), JsonValue::Bool(false)),
                ]),
            },
        },
    ])
}

pub fn enqueue_at_pass(
    state: &dyn StatePorts,
    project: &str,
    task: &str,
) -> Result<bool, WeftonError> {
    wefton_state_ports::store::project_command(
        state.project_store(project)?,
        project,
        false,
        || {
            let on_main = state
                .project_store(project)?
                .get("tasks", task)?
                .is_some_and(|row| row.fields.contains_key("integratedBatch"));
            enqueue_under_project_lock(state, project, task, on_main)
        },
    )
}

/// The planner owns the project lock for its entire snapshot scan.
/// `work_on_current_main` is Git's answer for this task's recorded tip.
pub fn enqueue_under_project_lock(
    state: &dyn StatePorts,
    project: &str,
    task: &str,
    work_on_current_main: bool,
) -> Result<bool, WeftonError> {
    let store = state.project_store(project)?;
    let Some(current) = store.get("tasks", task)? else {
        return Ok(false);
    };
    let changes = admission_on_main(store, project, &current, work_on_current_main)?;
    if changes.is_empty() {
        return Ok(false);
    }
    store.commit_batch(&changes)?;
    Ok(true)
}

/// Set or clear user priority for a queued task. Bumps the queue
/// generation; row positions never change. Returns the new generation.
pub fn set_priority(
    state: &dyn StatePorts,
    project: &str,
    task: &str,
    priority: bool,
    completion: wefton_state_ports::store::AuditedChange,
) -> Result<u64, WeftonError> {
    let store = state.project_store(project)?;
    let current = store.get(QUEUE, task)?;
    let Some(current) = current else {
        return Ok(queue_meta(state, project)?.generation);
    };
    use wefton_state_ports::store::AuditedChange;
    let mut current = current;
    current
        .fields
        .insert("priority".into(), JsonValue::Bool(priority));
    let mut counter = store.get(META, META_QUEUE_ID)?.ok_or_else(|| {
        wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Conflict,
            message: "Queue counter missing".into(),
            details: Default::default(),
        }
    })?;
    let mut meta = meta_of(&counter);
    meta.generation = meta.generation.saturating_add(1);
    counter.fields.insert(
        "generation".into(),
        JsonValue::Number(JsonNumber::Unsigned(meta.generation)),
    );
    store.commit_batch(&[
        completion,
        AuditedChange::Replace {
            collection: QUEUE.into(),
            record: current,
        },
        AuditedChange::Replace {
            collection: META.into(),
            record: counter,
        },
    ])?;
    Ok(meta.generation)
}

/// All queue rows for a project, in enqueue order.
pub fn queue_rows(state: &dyn StatePorts, project: &str) -> Result<Vec<QueueRow>, WeftonError> {
    let store = state.project_store(project)?;
    let records = bounded_rows(store, QUEUE, |record| {
        field(record, "projectId") == Some(project)
    })?;
    let mut rows: Vec<QueueRow> = records
        .iter()
        .filter_map(|record| {
            let task = field(record, "task")?.to_string();
            let sequence = field_u64(record, "sequence")?;
            let priority = matches!(record.fields.get("priority"), Some(JsonValue::Bool(true)));
            Some(QueueRow {
                task,
                sequence,
                priority,
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        a.sequence
            .cmp(&b.sequence)
            .then_with(|| a.task.cmp(&b.task))
    });

    Ok(rows)
}

/// Remove a task from the queue (promotion consumes it exactly once).
pub fn dequeue(state: &dyn StatePorts, project: &str, task: &str) -> Result<(), WeftonError> {
    let store = state.project_store(project)?;
    if store.get(QUEUE, task)?.is_some() {
        store.delete(QUEUE, task, None)?;
    }
    Ok(())
}

/// Batch id derived from the integration ref (last path segment).
pub fn batch_id(integration: &str) -> String {
    integration
        .rsplit('/')
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(integration)
        .to_string()
}

/// Load a batch record by integration ref, when present.
pub fn load_batch(
    state: &dyn StatePorts,
    project: &str,
    integration: &str,
) -> Result<Option<StoredRecord>, WeftonError> {
    let store = state.project_store(project)?;
    let id = batch_id(integration);
    Ok(store
        .get(BATCHES, &id)?
        .filter(|record| field(record, "integrationRef") == Some(integration)))
}

/// Page through history, retaining only batches that can still affect the project.
pub fn active_batches(
    state: &dyn StatePorts,
    project: &str,
) -> Result<Vec<StoredRecord>, WeftonError> {
    let store = state.project_store(project)?;
    let mut records = bounded_rows(store, BATCHES, |record| {
        field(record, "projectId") == Some(project)
            && !matches!(field(record, "state"), Some("promoted" | "superseded"))
    })?;
    records.sort_by(|a, b| a.id.cmp(&b.id));

    Ok(records)
}

/// Insert or replace an owed platform check record.
pub fn save_owed(
    state: &dyn StatePorts,
    project: &str,
    id: &str,
    fields: BTreeMap<String, JsonValue>,
) -> Result<StoredRecord, WeftonError> {
    let store = state.project_store(project)?;
    match store.get(OWED, id)? {
        None => Ok(store
            .insert(
                OWED,
                &InsertRecord {
                    id: id.to_string(),
                    fields,
                },
            )?
            .value),
        Some(current) => {
            let version = current.version;
            let merged = fields.clone();
            Ok(store
                .update(OWED, id, Some(version), &mut |record| {
                    record.fields = merged.clone();
                    Ok(Some(record.clone()))
                })?
                .value)
        }
    }
}

/// Load one owed platform check record by id.
pub fn load_owed(
    state: &dyn StatePorts,
    project: &str,
    id: &str,
) -> Result<Option<StoredRecord>, WeftonError> {
    let store = state.project_store(project)?;
    Ok(store
        .get(OWED, id)?
        .filter(|record| field(record, "projectId") == Some(project)))
}

/// List owed platform check records for a project, optionally filtered by batch id.
pub fn list_owed(
    state: &dyn StatePorts,
    project: &str,
    batch_id_filter: Option<&str>,
) -> Result<Vec<StoredRecord>, WeftonError> {
    let store = state.project_store(project)?;
    let mut records = bounded_rows(store, OWED, |record| {
        field(record, "projectId") == Some(project)
            && batch_id_filter.map_or_else(
                || field(record, "state") != Some("passed"),
                |b| field(record, "batch") == Some(b),
            )
    })?;
    records.sort_by(|a, b| a.id.cmp(&b.id));

    Ok(records)
}

/// Deterministic record id for a scoped flake waiver keyed by `(check, tip)`.
fn flake_id(project: &str, check_id: &str, tip: &str) -> String {
    let digest =
        wefton_foundation::sha256_hex(format!("flake:{project}:{check_id}:{tip}").as_bytes());
    format!("flake_{}", &digest[..16])
}

/// True when a scoped `flake_passed` waiver already exists for `(check_id, tip)`.
pub fn has_flake_waiver(
    state: &dyn StatePorts,
    project: &str,
    check_id: &str,
    tip: &str,
) -> Result<bool, WeftonError> {
    let store = state.project_store(project)?;
    let id = flake_id(project, check_id, tip);
    Ok(store.get(FLAKES, &id)?.is_some_and(|rec| {
        field(&rec, "checkId") == Some(check_id) && field(&rec, "tip") == Some(tip)
    }))
}

/// Record a scoped `flake_passed` waiver for exactly `(check_id, tip)`.
pub fn record_flake_waiver(
    state: &dyn StatePorts,
    project: &str,
    check_id: &str,
    tip: &str,
    batch_id: &str,
    actor: &str,
) -> Result<(), WeftonError> {
    let store = state.project_store(project)?;
    let id = flake_id(project, check_id, tip);
    if store.get(FLAKES, &id)?.is_some() {
        return Ok(());
    }
    let mut fields = BTreeMap::new();
    fields.insert("projectId".into(), JsonValue::String(project.to_string()));
    fields.insert("checkId".into(), JsonValue::String(check_id.to_string()));
    fields.insert("tip".into(), JsonValue::String(tip.to_string()));
    fields.insert("batch".into(), JsonValue::String(batch_id.to_string()));
    fields.insert("outcome".into(), JsonValue::String("flake_passed".into()));
    fields.insert("recordedBy".into(), JsonValue::String(actor.to_string()));
    store.insert(FLAKES, &InsertRecord { id, fields })?;
    Ok(())
}

#[cfg(test)]
mod second_look_tests {
    use super::*;

    #[test]
    fn second_look_is_never_eligible_for_integration() {
        let string = |value: &str| JsonValue::String(value.into());
        let revision = JsonValue::Number(JsonNumber::Unsigned(1));
        let mut task = StoredRecord {
            id: "task_advisory".into(),
            version: 1,
            fields: BTreeMap::from([
                ("projectId".into(), string("project")),
                ("state".into(), string("REPORTED")),
                ("reportRevision".into(), revision.clone()),
                (
                    "reviews".into(),
                    JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([
                        ("verdict".into(), string("PASS")),
                        ("reportRevision".into(), revision),
                    ]))]),
                ),
            ]),
        };
        assert!(admission_eligible(&task, "project"));
        task.fields
            .insert("second_look_of".into(), string("task_original"));
        assert!(!admission_eligible(&task, "project"));
        assert!(!admission_eligible_on_main(&task, "project", false));
        task.fields.insert("second_look_of".into(), JsonValue::Null);
        assert!(!admission_eligible(&task, "project"));
    }
}
