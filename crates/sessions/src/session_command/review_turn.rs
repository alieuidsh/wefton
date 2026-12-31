use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::StorePort;

fn refusal(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: "review turn binding is unconfirmed".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

fn text<'a>(fields: &'a BTreeMap<String, JsonValue>, key: &str) -> Option<&'a str> {
    match fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value),
        _ => None,
    }
}

fn revision(value: Option<&JsonValue>) -> Option<u64> {
    match value {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) if *value > 0 => Some(*value),
        Some(JsonValue::Number(JsonNumber::Signed(value))) if *value > 0 => {
            u64::try_from(*value).ok()
        }
        _ => None,
    }
}

use wefton_feature_ports::{CheckError, FilingOutcome};

pub(super) fn check_assigned_request(
    store: &dyn StorePort,
    project: &str,
    reviewer: &str,
    request: &str,
) -> Result<FilingOutcome<(String, u64)>, WeftonError> {
    let request = super::verdict_intake::original_request(store, project, reviewer, request)?;
    CheckError::into_outcome(
        assigned_copy(store, project, reviewer, &request).map(|a| (a.task, a.revision)),
    )
}

pub fn assigned_request(
    store: &dyn StorePort,
    project: &str,
    reviewer: &str,
    request: &str,
) -> Result<(String, u64), WeftonError> {
    let (task, revision, _) = assigned_request_binding(store, project, reviewer, request)?;
    Ok((task, revision))
}

pub fn assigned_request_binding(
    store: &dyn StorePort,
    project: &str,
    reviewer: &str,
    request: &str,
) -> Result<(String, u64, String), WeftonError> {
    let request = super::verdict_intake::original_request(store, project, reviewer, request)?;
    let a = CheckError::into_result(assigned_copy(store, project, reviewer, &request))?;
    Ok((a.task, a.revision, request))
}

struct Assignment {
    task: String,
    revision: u64,
    copy: BTreeMap<String, JsonValue>,
}

fn missing_workspace(field: &str) -> WeftonError {
    let mut e = refusal("review_workspace_unavailable");
    e.details
        .insert("field".into(), JsonValue::String(field.into()));
    e
}

fn assigned_copy(
    store: &dyn StorePort,
    project: &str,
    reviewer: &str,
    request: &str,
) -> Result<Assignment, CheckError> {
    let invalid = |observed: &dyn wefton_feature_ports::CheckedAnswer| {
        let _ = observed;
        CheckError::refused(request, refusal("review_request_binding_unconfirmed"))
    };
    let message = store
        .get("messages", request)?
        .ok_or_else(|| invalid(&request))?;
    let fields = &message.fields;
    let task_id = text(fields, "task_id").ok_or_else(|| invalid(&message))?;
    let Some(JsonValue::Object(body)) = fields.get("body") else {
        return Err(invalid(&message));
    };
    if text(fields, "project_id") != Some(project)
        || text(fields, "message_id") != Some(request)
        || text(fields, "to") != Some(reviewer)
        || !matches!(text(fields, "type"), Some("QUESTION" | "REVIEW_REQUEST"))
        || text(body, "kind") != Some("review_request")
        || text(body, "taskId") != Some(task_id)
    {
        return Err(invalid(&message));
    }
    let report_revision = revision(body.get("reportRevision")).ok_or_else(|| invalid(body))?;
    let fields = store
        .get("tasks", task_id)?
        .ok_or_else(|| invalid(&task_id))?
        .fields;
    if text(&fields, "projectId") != Some(project)
        || revision(fields.get("reportRevision")) != Some(report_revision)
    {
        return Err(invalid(&fields));
    }
    // Parallel parts share one task but each turn binds to its
    // own manifest entry and isolated copy.
    if let Some(JsonValue::Object(parts)) = fields.get("reviewParts")
        && revision(fields.get("reviewPartsRevision")) == Some(report_revision)
        && !parts.is_empty()
    {
        for entry in parts.values() {
            let JsonValue::Object(entry) = entry else {
                continue;
            };
            if text(entry, "reviewer") != Some(reviewer) || text(entry, "request") != Some(request)
            {
                continue;
            }
            let Some(JsonValue::Object(copy)) = entry.get("copy") else {
                return Err(CheckError::refused(
                    entry,
                    missing_workspace("reviewParts.copy"),
                ));
            };
            if text(copy, "reviewerAgentId") != Some(reviewer)
                || revision(copy.get("reportRevision")) != Some(report_revision)
            {
                return Err(invalid(copy));
            }
            return Ok(Assignment {
                task: task_id.into(),
                revision: report_revision,
                copy: copy.clone(),
            });
        }
        return Err(invalid(&fields));
    }
    if text(&fields, "reviewerAgentId") != Some(reviewer)
        || text(&fields, "reviewRequestMessageId") != Some(request)
    {
        return Err(invalid(&fields));
    }
    let Some(JsonValue::Object(copy)) = fields.get("reviewCopy") else {
        return Err(CheckError::refused(
            &fields,
            missing_workspace("reviewCopy"),
        ));
    };
    if text(copy, "reviewerAgentId") != Some(reviewer)
        || revision(copy.get("reportRevision")) != Some(report_revision)
    {
        return Err(invalid(copy));
    }
    Ok(Assignment {
        task: task_id.into(),
        revision: report_revision,
        copy: copy.clone(),
    })
}

#[derive(PartialEq, Eq)]
pub(super) struct LaunchAssignment {
    pub(super) task: String,
    pub(super) revision: u64,
    pub(super) cwd: std::path::PathBuf,
    pub(super) tmp_dir: Option<std::path::PathBuf>,
}

pub(super) fn launch_assignment(
    store: &dyn StorePort,
    project: &str,
    reviewer: &str,
    request: &str,
) -> Result<LaunchAssignment, WeftonError> {
    let request = super::verdict_intake::original_request(store, project, reviewer, request)?;
    let assignment = CheckError::into_result(assigned_copy(store, project, reviewer, &request))?;
    let cwd = text(&assignment.copy, "dir")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| missing_workspace("reviewCopy.dir"))?;
    let tmp_dir = text(&assignment.copy, "tmpDir")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute());
    Ok(LaunchAssignment {
        task: assignment.task,
        revision: assignment.revision,
        cwd,
        tmp_dir,
    })
}

pub fn settled_review_reply(
    store: &dyn StorePort,
    project: &str,
    reviewer: &str,
    request: &str,
    task: &str,
    report_revision: u64,
) -> Result<String, WeftonError> {
    if assigned_request(store, project, reviewer, request)? != (task.into(), report_revision) {
        return Err(refusal("review_request_binding_unconfirmed"));
    }
    let rows = store.list("settled-replies", &|row| {
        let fields = &row.fields;
        text(fields, "project_id") == Some(project)
            && text(fields, "agent_id") == Some(reviewer)
            && text(fields, "message_id") == Some(request)
            && matches!(fields.get("addressed_message_ids"), Some(JsonValue::Array(ids))
                if ids.iter().any(|id| matches!(id, JsonValue::String(id) if id == request)))
    })?;
    let [reply] = rows.as_slice() else {
        return Err(refusal("review_reply_unconfirmed"));
    };
    text(&reply.fields, "reply")
        .map(str::to_owned)
        .ok_or_else(|| refusal("review_reply_unconfirmed"))
}
