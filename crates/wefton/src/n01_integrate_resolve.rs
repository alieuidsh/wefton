//! Resolve for `review integrate --json`.
//!
//! Stores one integrator resolution for an opaque conflict id. Stored
//! resolutions replay by conflict key on the next run; a conflicting
//! second submission for the same key is refused.

use std::collections::BTreeMap;

use wefton_cli::cli_output::ExitCode;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_state_ports::store::{StatePorts, StoredRecord};

use super::super::{Git, Repo};
use super::{Request, hold_body, refusal, text_field};

const RESOLVE_BYTES_MAX: usize = 1024 * 1024;

pub(super) fn batch_ref(request: &Request) -> Result<String, WeftonError> {
    let batch = request.text("batch").ok_or_else(|| {
        refusal(
            "integrate_bad_request",
            "Request needs a batch id.",
            "請求需要批次編號。",
        )
    })?;
    if batch.starts_with("refs/") {
        Ok(batch.to_string())
    } else {
        Ok(format!("refs/heads/integration/{batch}"))
    }
}

pub(super) fn load_batch(
    state: &dyn StatePorts,
    project: &str,
    integration: &str,
) -> Result<StoredRecord, WeftonError> {
    wefton_review::integration_queue::load_batch(state, project, integration)?.ok_or_else(|| {
        refusal(
            "integrate_batch_unknown",
            "Batch is unknown.",
            "批次不存在。",
        )
    })
}

use wefton_state_ports::store::AuditedChange;
pub(super) fn retire(
    state: &dyn StatePorts,
    project: &str,
    batch: &StoredRecord,
) -> Result<Option<AuditedChange>, WeftonError> {
    let Some(mut task) = resolution_task(state, project, batch)? else {
        return Ok(None);
    };
    task.fields
        .insert("state".into(), JsonValue::String("CANCELLED".into()));
    Ok(Some(AuditedChange::Replace {
        collection: "tasks".into(),
        record: task,
    }))
}

pub(super) fn resolution_task(
    state: &dyn StatePorts,
    project: &str,
    batch: &StoredRecord,
) -> Result<Option<StoredRecord>, WeftonError> {
    let Some(id) = text_field(batch, "resolutionTask") else {
        return Ok(None);
    };
    let task = state
        .project_store(project)?
        .get("tasks", id)?
        .filter(|t| {
            text_field(t, "resolutionBatch") == Some(&batch.id)
                && text_field(t, "projectId") == Some(project)
        })
        .ok_or_else(super::super::repo_unavailable)?;
    Ok(Some(task))
}
pub(super) fn save_batch_fields(
    state: &dyn StatePorts,
    project: &str,
    batch: &StoredRecord,
    patch: BTreeMap<String, JsonValue>,
) -> Result<StoredRecord, WeftonError> {
    super::machine::checkpoint(state, project, batch, None, patch, vec![])
}

pub(super) fn union_changes(
    state: &dyn StatePorts,
    project: &str,
    batch: &StoredRecord,
    actor: &str,
) -> Result<Vec<AuditedChange>, WeftonError> {
    let store = state.project_store(project)?;
    let mut changes = Vec::new();
    for id in super::strings_field(batch, "members") {
        let mut record = store
            .get("tasks", &id)?
            .ok_or_else(super::super::repo_unavailable)?;
        add_resolver(&mut record, actor)?;
        changes.push(AuditedChange::Replace {
            collection: "tasks".into(),
            record,
        });
    }
    Ok(changes)
}

pub(super) fn op_resolve(
    state: &std::sync::Arc<dyn StatePorts>,
    project_row: &StoredRecord,
    repo: &Repo,
    git: &Git<'_>,
    actor: &str,
    request: &Request,
) -> Result<(ExitCode, String), WeftonError> {
    let project = project_row.id.clone();
    let integration = batch_ref(request)?;
    let batch = load_batch(state.as_ref(), &project, &integration)?;
    let batch_id = wefton_review::integration_queue::batch_id(&integration);
    let version = request.u64("version").ok_or_else(|| {
        refusal(
            "integrate_bad_request",
            "Resolve needs the batch version.",
            "解法需要批次版本。",
        )
    })?;
    if version != batch.version {
        return Err(super::hold_error(
            Some(&batch_id),
            Some(batch.version),
            text_field(&batch, "state").unwrap_or("unknown"),
            "batch_version_mismatch",
            "Batch changed since it was read; read status and retry.",
            "批次已變更；請讀取狀態後重試。",
            "status",
            true,
            BTreeMap::new(),
        ));
    }
    let conflict_id = request.text("conflict").ok_or_else(|| {
        refusal(
            "integrate_bad_request",
            "Resolve needs a conflict id.",
            "解法需要衝突編號。",
        )
    })?;
    let content = request.text("content").ok_or_else(|| {
        refusal(
            "integrate_bad_request",
            "Resolve needs merged content.",
            "解法需要合併內容。",
        )
    })?;
    if content.len() > RESOLVE_BYTES_MAX || content.contains('\0') {
        return Err(refusal(
            "integrate_resolve_invalid",
            "Resolution content is invalid.",
            "解法內容無效。",
        ));
    }
    let invalid = || {
        refusal(
            "integrate_conflict_unknown",
            "No outstanding conflict",
            "沒有待解決的衝突",
        )
    };
    let Some(JsonValue::Object(mut resolutions)) = batch.fields.get("resolutions").cloned() else {
        return Err(invalid());
    };
    let same_conflict = |value: &JsonValue| {
        matches!(value,JsonValue::Object(entry)
            if matches!(entry.get("id"),Some(JsonValue::String(id)) if id==conflict_id))
    };
    if resolutions.values().any(|value| {
        same_conflict(value)
            && matches!(value,JsonValue::Object(entry)
            if matches!(entry.get("content"),Some(JsonValue::String(c)) if c==content))
    }) {
        return Ok((
            ExitCode::Success,
            hold_body(
                &project,
                Some(&batch_id),
                Some(batch.version),
                text_field(&batch, "state").unwrap_or("unknown"),
                "resolution_stored",
                "Resolution already stored",
                "已儲存解法",
                "status",
                false,
                BTreeMap::new(),
            ),
        ));
    }
    if text_field(&batch, "state") != Some("resolving") {
        return Err(invalid());
    }
    super::plan::require(state.as_ref(), project_row, repo, git, &batch, None)?;
    let Some(JsonValue::Array(mut conflicts)) = batch.fields.get("conflicts").cloned() else {
        return Err(invalid());
    };
    let index = conflicts
        .iter()
        .position(same_conflict)
        .ok_or_else(invalid)?;
    let JsonValue::Object(mut entry) = conflicts.remove(index) else {
        return Err(invalid());
    };
    let Some(JsonValue::String(key)) = entry.get("key").cloned() else {
        return Err(invalid());
    };
    let raw = git.input(
        &repo.path,
        &["hash-object", "-w", "--stdin"],
        content.as_bytes(),
    )?;
    let oid = std::str::from_utf8(&raw).map_err(|_| invalid())?.trim_end();
    entry.insert("resolvedBlob".into(), JsonValue::String(oid.into()));
    entry.insert("content".into(), JsonValue::String(content.into()));
    entry.insert("by".into(), JsonValue::String(actor.into()));
    if resolutions.insert(key, JsonValue::Object(entry)).is_some() {
        return Err(invalid());
    }
    let next = if conflicts.is_empty() {
        "planned"
    } else {
        "resolving"
    };
    let mut saved = batch.clone();
    saved
        .fields
        .insert("requestKey".into(), JsonValue::String(request.key.clone()));
    saved
        .fields
        .insert("conflicts".into(), JsonValue::Array(conflicts));
    saved
        .fields
        .insert("resolutions".into(), JsonValue::Object(resolutions));
    saved
        .fields
        .insert("state".into(), JsonValue::String(next.into()));
    use wefton_state_ports::store::AuditedChange;
    let mut changes = vec![AuditedChange::Replace {
        collection: wefton_review::integration_queue::BATCHES.into(),
        record: saved.clone(),
    }];
    let store = state.project_store(&project)?;
    for member in super::strings_field(&batch, "members") {
        let mut task = store.get("tasks", &member)?.ok_or_else(invalid)?;
        add_resolver(&mut task, actor)?;
        changes.push(AuditedChange::Replace {
            collection: "tasks".into(),
            record: task,
        });
    }
    saved.version += 1;
    super::machine::commit_result(
        state.as_ref(),
        &project,
        request,
        changes,
        (
            ExitCode::Success,
            hold_body(
                &project,
                Some(&batch_id),
                Some(saved.version),
                next,
                "resolution_stored",
                "Resolution stored; run the batch again.",
                "已儲存解法；請再次執行批次。",
                "run",
                false,
                BTreeMap::new(),
            ),
        ),
    )
}

fn add_resolver(task: &mut StoredRecord, actor: &str) -> Result<(), WeftonError> {
    let invalid = || {
        refusal(
            "resolver_history_invalid",
            "Invalid or full resolver history.",
            "解決者記錄無效或已滿。",
        )
    };
    let JsonValue::Array(history) = task
        .fields
        .entry("integrationResolvers".into())
        .or_insert(JsonValue::Array(vec![]))
    else {
        return Err(invalid());
    };
    if history.len() > 16
        || history
            .iter()
            .any(|v| !matches!(v,JsonValue::String(a) if !a.is_empty()))
    {
        return Err(invalid());
    }
    let principal = JsonValue::String(actor.into());
    if !history.contains(&principal) {
        if history.len() == 16 {
            return Err(invalid());
        }
        history.push(principal);
    }
    Ok(())
}
