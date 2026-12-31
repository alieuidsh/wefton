use super::*;

pub(super) fn close_actor(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
) -> Result<Option<String>, WeftonError> {
    if is_human(actor) {
        return Ok(None);
    }
    agent_closer_project(tasks, actor)
        .map(Some)
        .ok_or_else(|| refused(task_id))
}

pub(super) fn require_same_project(
    task_id: &str,
    closer_project: Option<&str>,
    task_project: &str,
) -> Result<(), WeftonError> {
    match closer_project {
        Some(project) if project != task_project => Err(refused(task_id)),
        _ => Ok(()),
    }
}

pub(super) fn authorize_close(
    tasks: &TaskLifecycle,
    task_id: &str,
    actor: &str,
) -> Result<(), WeftonError> {
    let closer = close_actor(tasks, task_id, actor)?;
    let task = decode_record(&load_stored(tasks, task_id)?)?;
    require_same_project(task_id, closer.as_deref(), &task.project_id)
}

fn refused(task_id: &str) -> WeftonError {
    refuse_detail(
        ErrorCode::Forbidden,
        "Only a human or authorized leader in the task’s project may close it / 只有人類或任務所屬專案的授權領導者可關閉任務".to_string(),
        "taskId",
        JsonValue::String(task_id.to_string()),
    )
}

fn agent_closer_project(tasks: &TaskLifecycle, actor: &str) -> Option<String> {
    let id = wefton_policy_rules::rbac::agent_id_of(actor)?;
    let JsonValue::Object(fields) = tasks._agents.get_agent(&id).ok()? else {
        return None;
    };
    let text = |key: &str| match fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    let role = match text("role")? {
        "leader" => wefton_policy_rules::rbac::AgentRole::Leader,
        "worker" => wefton_policy_rules::rbac::AgentRole::Worker,
        "reviewer" => wefton_policy_rules::rbac::AgentRole::Reviewer,
        _ => return None,
    };
    if text("status") == Some("RETIRED")
        || !wefton_policy_rules::rbac::can(actor, "task.close", Some(role))
    {
        return None;
    }
    text("projectId")
        .filter(|project| !project.is_empty())
        .map(str::to_string)
}
