use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort, StoredRecord};

fn invalid() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "invalid review sampling state".into(),
        details: BTreeMap::new(),
    }
}
fn unsigned(value: Option<&JsonValue>) -> Option<u64> {
    match value {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        Some(JsonValue::Number(JsonNumber::Signed(value))) => u64::try_from(*value).ok(),
        _ => None,
    }
}
fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn decision(
    decisions: &BTreeMap<String, JsonValue>,
    task: &str,
    revision: u64,
) -> Result<Option<bool>, WeftonError> {
    if let Some(JsonValue::Object(decision)) = decisions.get(task)
        && unsigned(decision.get("revision")) == Some(revision)
    {
        return match decision.get("sampled") {
            Some(JsonValue::Bool(value)) => Ok(Some(*value)),
            _ => Err(invalid()),
        };
    }
    Ok(None)
}

pub(crate) fn already_sampled(
    store: &dyn StorePort,
    project: &str,
    task: &str,
    revision: u64,
) -> Result<bool, WeftonError> {
    let Some(row) = store.get("review-sampling", project)? else {
        return Ok(true);
    };
    let Some(JsonValue::Object(decisions)) = row.fields.get("decisions") else {
        return Err(invalid());
    };
    // An absent decision cannot authorize skipping a review.
    Ok(decision(decisions, task, revision)?.unwrap_or(true))
}

pub(super) fn sample_review(
    state: &dyn StatePorts,
    project: &str,
    task_id: &str,
    revision: u64,
) -> Result<bool, WeftonError> {
    let store = state.project_store(project)?;
    let task = store.get("tasks", task_id)?.ok_or_else(invalid)?;
    if task.fields.get("projectId") != Some(&JsonValue::String(project.into()))
        || unsigned(task.fields.get("reportRevision")) != Some(revision)
        || !matches!(task.fields.get("reviewPlan"), Some(JsonValue::Object(plan)) if plan.get("review") == Some(&JsonValue::String("sampled".into())))
    {
        return Err(invalid());
    }
    let round = unsigned(task.fields.get("reworkRound")).unwrap_or(0);
    let existing = store.get("review-sampling", project)?;
    let mut fields = existing
        .as_ref()
        .map(|r| r.fields.clone())
        .unwrap_or_else(|| {
            BTreeMap::from([
                ("count".into(), number(0)),
                ("decisions".into(), JsonValue::Object(BTreeMap::new())),
            ])
        });
    let count = unsigned(fields.get("count"))
        .filter(|value| *value < 5)
        .ok_or_else(invalid)?;
    let Some(JsonValue::Object(decisions)) = fields.get_mut("decisions") else {
        return Err(invalid());
    };
    if let Some(sampled) = decision(decisions, task_id, revision)? {
        return Ok(sampled);
    }
    let sampled = round > 0 || count == 4;
    decisions.insert(
        task_id.into(),
        JsonValue::Object(BTreeMap::from([
            ("revision".into(), number(revision)),
            ("sampled".into(), JsonValue::Bool(sampled)),
        ])),
    );
    fields.insert("count".into(), number(if sampled { 0 } else { count + 1 }));
    if let Some(record) = existing {
        store.update(
            "review-sampling",
            project,
            Some(record.version),
            &mut |row: &mut StoredRecord| {
                row.fields = fields.clone();
                Ok(Some(row.clone()))
            },
        )?;
    } else {
        store.insert(
            "review-sampling",
            &InsertRecord {
                id: project.into(),
                fields,
            },
        )?;
    }
    Ok(sampled)
}
