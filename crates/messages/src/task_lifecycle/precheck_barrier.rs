use super::report_guard;
use super::{TaskLifecycle, TaskRecord};
use std::path::PathBuf;
use wefton_contracts::proto_vocab::TaskState;
use wefton_feature_ports::review::{PrecheckVerifyInput, PrecheckVerifyOutput};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::StoredRecord;

fn as_str(value: &JsonValue) -> Option<&str> {
    match value {
        JsonValue::String(s) => Some(s.as_str()),
        _ => None,
    }
}

fn json_u64(value: &JsonValue) -> Option<u64> {
    match value {
        JsonValue::Number(JsonNumber::Unsigned(n)) => Some(*n),
        JsonValue::Number(JsonNumber::Signed(n)) if *n >= 0 => Some(*n as u64),
        _ => None,
    }
}

fn worker_generation_of(stored: &StoredRecord, writer: &StoredRecord) -> String {
    let assignee = stored
        .fields
        .get("assignee")
        .and_then(as_str)
        .unwrap_or_default();
    let assign_gen = stored
        .fields
        .get("assignmentGeneration")
        .and_then(json_u64)
        .unwrap_or(1);
    let attempt = stored.fields.get("attempt").and_then(json_u64).unwrap_or(1);
    let agent_gen = writer
        .fields
        .get("generation")
        .and_then(json_u64)
        .unwrap_or(1);
    format!("{assignee}:g{assign_gen}:a{attempt}:ag{agent_gen}")
}

pub(super) fn current_policy_digest(
    tasks: &TaskLifecycle,
    project_id: &str,
) -> Result<String, WeftonError> {
    let project = tasks.report_root.store().get("projects", project_id)?;
    let policy = project
        .as_ref()
        .and_then(|row| row.fields.get("policy"))
        .unwrap_or(&JsonValue::Null);
    Ok(wefton_feature_ports::review::precheck_policy_digest(policy))
}

fn resolved_task_base(stored: &StoredRecord, project: Option<&StoredRecord>) -> String {
    stored
        .fields
        .get("assignedBase")
        .and_then(as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            stored
                .fields
                .get("base")
                .and_then(as_str)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            project
                .and_then(|p| {
                    wefton_feature_ports::main_ref::stored_main_ref(&p.fields)
                        .ok()
                        .flatten()
                        .map(wefton_feature_ports::main_ref::short_branch_name)
                        .or_else(|| p.fields.get("baseBranch").and_then(as_str))
                })
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("")
        .to_owned()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_verify_input(
    tasks: &TaskLifecycle,
    stored: &StoredRecord,
    task: &TaskRecord,
    writer: &StoredRecord,
    actor: &str,
    next_revision: u64,
    tip: &str,
    candidate_digest: Option<String>,
) -> Result<PrecheckVerifyInput, WeftonError> {
    let worktree = writer
        .fields
        .get("worktree")
        .or_else(|| writer.fields.get("worktreePath"))
        .and_then(as_str)
        .filter(|path| !path.is_empty())
        .ok_or_else(|| {
            report_guard::refuse(
                ErrorCode::InvalidInput,
                "precheck_worktree_missing",
                "Worker worktree is missing for precheck verification / 工人工作區遺失，無法進行前置檢查驗證",
            )
        })?;
    let project = tasks
        .report_root
        .store()
        .get("projects", &task.project_id)?;
    let base = resolved_task_base(stored, project.as_ref());
    Ok(PrecheckVerifyInput {
        project_id: task.project_id.clone(),
        task_id: task.id.clone(),
        actor: actor.to_owned(),
        expected_task_version: stored.version,
        intended_report_revision: next_revision,
        worker_generation: worker_generation_of(stored, writer),
        base,
        tip: tip.to_owned(),
        worktree_path: PathBuf::from(worktree),
        candidate_digest,
    })
}

pub(super) fn input_still_matches(
    tasks: &TaskLifecycle,
    stored: &StoredRecord,
    task: &TaskRecord,
    writer: Option<&StoredRecord>,
    expected_input: &PrecheckVerifyInput,
    decision: &PrecheckVerifyOutput,
    observed_tip: Option<&str>,
) -> Result<bool, WeftonError> {
    if !matches!(task.state, TaskState::Assigned | TaskState::InProgress) {
        return Ok(false);
    }
    if task.report_revision.checked_add(1) != Some(expected_input.intended_report_revision) {
        return Ok(false);
    }
    let Some(writer) = writer else {
        return Ok(false);
    };
    if worker_generation_of(stored, writer) != expected_input.worker_generation
        || writer
            .fields
            .get("worktree")
            .or_else(|| writer.fields.get("worktreePath"))
            .and_then(as_str)
            .map(PathBuf::from)
            .as_ref()
            != Some(&expected_input.worktree_path)
    {
        return Ok(false);
    }
    if observed_tip != Some(expected_input.tip.as_str()) {
        return Ok(false);
    }
    let project = tasks
        .report_root
        .store()
        .get("projects", &task.project_id)?;
    if resolved_task_base(stored, project.as_ref()) != expected_input.base {
        return Ok(false);
    }
    if decision.checked || !decision.policy_digest.is_empty() {
        let policy_now = current_policy_digest(tasks, &task.project_id)?;
        if policy_now != decision.policy_digest {
            return Ok(false);
        }
    }
    Ok(true)
}
