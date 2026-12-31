#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskAction {
    Create,
    Delegate,
    Report,
    Cancel,
    Close,
    SetBlocked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskCreateInput {
    pub description: String,
    pub acceptance_criteria: Vec<String>,
    pub assignee: Option<String>,
}

pub fn is_human_actor(actor: &str) -> bool {
    actor
        .strip_prefix("human:")
        .is_some_and(|name| !name.trim().is_empty())
}

pub fn validate_task_create_input(
    input: &TaskCreateInput,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if input.description.trim().is_empty()
        || input.description.encode_utf16().count() > 10_000
        || input.acceptance_criteria.is_empty()
        || input.acceptance_criteria.len() > 50
        || input.acceptance_criteria.iter().any(|criterion| {
            criterion.trim().is_empty() || criterion.encode_utf16().count() > 2_000
        })
    {
        return Err(task_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "description and acceptance criteria are required",
            None,
        ));
    }
    validate_task_assignee(input.assignee.as_deref())
}

pub fn validate_task_assignee(
    assignee: Option<&str>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if assignee.is_some_and(|value| value.trim().is_empty()) {
        return Err(task_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "assignee must not be blank",
            None,
        ));
    }
    Ok(())
}

pub fn validate_task_action_authority(
    action: TaskAction,
    actor: &str,
    is_current_leader: bool,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::ErrorCode;
    if actor.trim().is_empty() {
        return Err(task_error(
            ErrorCode::InvalidInput,
            "actor is required",
            None,
        ));
    }
    match action {
        TaskAction::Report | TaskAction::Close | TaskAction::SetBlocked => Err(task_error(
            ErrorCode::Unsupported,
            "not supported in this release",
            Some("task_action_requires_specific_authority"),
        )),
        TaskAction::Create | TaskAction::Delegate | TaskAction::Cancel
            if is_current_leader || is_human_actor(actor) =>
        {
            Ok(())
        }
        action => {
            let mut error = task_error(
                ErrorCode::Forbidden,
                "only a human or current leader may perform this action",
                None,
            );
            error.details.insert(
                "action".into(),
                wefton_foundation::core_error::JsonValue::String(
                    format!("task.{action:?}").to_ascii_lowercase(),
                ),
            );
            Err(error)
        }
    }
}

pub fn validate_report_authority(
    actor: &str,
    assignee: Option<&str>,
    state: wefton_contracts::proto_vocab::TaskState,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_contracts::proto_vocab::TaskState;
    use wefton_foundation::core_error::ErrorCode;
    if actor.trim().is_empty() {
        return Err(task_error(
            ErrorCode::InvalidInput,
            "actor is required",
            None,
        ));
    }
    if !assignee.is_some_and(|name| !name.trim().is_empty() && actor == format!("agent:{name}")) {
        return Err(task_error(
            ErrorCode::Forbidden,
            "only the assignee may report this task",
            None,
        ));
    }
    if !matches!(state, TaskState::Assigned | TaskState::InProgress) {
        return Err(task_error(
            ErrorCode::InvalidTransition,
            "a report requires an open assignment",
            Some("task_report_task_closed"),
        ));
    }
    Ok(())
}

pub fn validate_close_authority(
    actor: &str,
    state: wefton_contracts::proto_vocab::TaskState,
    force: bool,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_contracts::proto_vocab::TaskState;
    use wefton_foundation::core_error::ErrorCode;
    if actor.trim().is_empty() {
        return Err(task_error(
            ErrorCode::InvalidInput,
            "actor is required",
            None,
        ));
    }
    if !is_human_actor(actor) {
        return Err(task_error(
            ErrorCode::Forbidden,
            "only a human may close a task",
            None,
        ));
    }
    if state != TaskState::Reported
        && !(force && matches!(state, TaskState::Assigned | TaskState::InProgress))
    {
        return Err(task_error(
            ErrorCode::Conflict,
            "close requires a reported task or a forced open assignment",
            None,
        ));
    }
    Ok(())
}

pub fn validate_blocked_authority(
    _actor: &str,
    _assignee: Option<&str>,
    _creator: Option<&str>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::ErrorCode;
    if _actor.trim().is_empty() {
        return Err(task_error(
            ErrorCode::InvalidInput,
            "actor is required",
            None,
        ));
    }
    if is_human_actor(_actor)
        || _assignee
            .is_some_and(|name| !name.trim().is_empty() && _actor == format!("agent:{name}"))
        || _creator.is_some_and(|creator| !creator.trim().is_empty() && _actor == creator)
    {
        return Ok(());
    }
    Err(task_error(
        ErrorCode::Forbidden,
        "only the assignee, the creator or a human may flag a task as blocked",
        None,
    ))
}

pub fn delegate_resets_rework(
    _previous_assignee: Option<&str>,
    _new_assignee: &str,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    validate_task_assignee(Some(_new_assignee))?;
    Ok(_previous_assignee != Some(_new_assignee))
}

fn task_error(
    code: wefton_foundation::core_error::ErrorCode,
    message: &str,
    reason: Option<&str>,
) -> wefton_foundation::core_error::WeftonError {
    let mut details = std::collections::BTreeMap::new();
    if let Some(reason) = reason {
        details.insert(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(reason.into()),
        );
    }
    wefton_foundation::core_error::WeftonError {
        code,
        message: message.into(),
        details,
    }
}

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

/// Task assignment generation. Legacy records predate the first transfer.
pub fn owner_epoch(value: Option<&JsonValue>) -> Result<u64, WeftonError> {
    match value {
        None => Ok(0),
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Ok(*n),
        Some(JsonValue::Number(JsonNumber::Signed(n))) if *n >= 0 => Ok(*n as u64),
        _ => Err(owner_fenced()),
    }
}

pub fn next_owner_epoch(value: Option<&JsonValue>) -> Result<JsonValue, WeftonError> {
    let next = owner_epoch(value)?
        .checked_add(1)
        .ok_or_else(owner_fenced)?;
    Ok(JsonValue::Number(JsonNumber::Unsigned(next)))
}

pub fn owner_fenced() -> WeftonError {
    task_error(
        ErrorCode::Forbidden,
        "The task assignee or assignment epoch does not match. This result was not recorded. / 任務負責席位或指派版本不符。此結果未被記錄。",
        Some("task_owner_fenced"),
    )
}

pub fn check_task_owner(
    assignee: Option<&str>,
    agent: &str,
    epoch: Option<&JsonValue>,
    carried: u64,
) -> Result<(), WeftonError> {
    if assignee != Some(agent) || owner_epoch(epoch)? != carried {
        return Err(owner_fenced());
    }
    Ok(())
}
