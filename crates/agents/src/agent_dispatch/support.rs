pub(super) fn non_empty_text(text: &str) -> bool {
    !text.chars().all(char::is_whitespace)
}

pub(super) fn dispatch_error(
    code: wefton_foundation::core_error::ErrorCode,
    message: impl Into<String>,
    reason: Option<&str>,
) -> wefton_foundation::core_error::WeftonError {
    let mut details = std::collections::BTreeMap::new();
    if let Some(value) = reason {
        details.insert(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(value.to_string()),
        );
    }
    wefton_foundation::core_error::WeftonError {
        code,
        message: message.into(),
        details,
    }
}

pub(super) fn validate_dispatch_actor(
    actor: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if !non_empty_text(actor) {
        return Err(dispatch_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "dispatch needs --actor agent:<id> or human:<name>",
            Some("missing_actor"),
        ));
    }
    if matches!(
        wefton_policy_rules::rbac::parse_principal(actor),
        wefton_policy_rules::rbac::Principal::Invalid
    ) {
        return Err(dispatch_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "dispatch needs --actor agent:<id> or human:<name>",
            Some("actor_invalid"),
        ));
    }
    Ok(())
}

pub(super) fn validate_ask_request(
    request: &crate::agent_dispatch::AskRequest,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if request
        .task_tier
        .as_deref()
        .is_some_and(|tier| wefton_contracts::dispatch_directives::tier_level(tier).is_none())
    {
        return Err(dispatch_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "tier must be T0, T1, T2 or T3 / 等級須為 T0、T1、T2 或 T3",
            Some("task_tier_invalid"),
        ));
    }
    if !(non_empty_text(&request.text)
        || (request.kind.as_deref() == Some("task_brief") && request.task.is_some()))
    {
        return Err(dispatch_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "ask needs non-empty text",
            Some("missing_text"),
        ));
    }
    validate_dispatch_actor(&request.actor)?;
    if !non_empty_text(&request.agent) {
        return Err(dispatch_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "ask needs a non-empty agent",
            Some("missing_agent"),
        ));
    }
    // One type for the choice: a blank half is refused, never stored.
    if let Err(choice) =
        wefton_contracts::choice::Choice::parse(request.model.as_deref(), request.effort.as_deref())
    {
        return Err(dispatch_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            &choice.message,
            Some(choice.reason),
        ));
    }
    Ok(())
}

pub(super) fn validate_run_request(
    request: &crate::agent_dispatch::RunRequest,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if !non_empty_text(&request.text) {
        return Err(dispatch_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "run needs non-empty text",
            Some("missing_text"),
        ));
    }
    validate_dispatch_actor(&request.actor)?;
    if !non_empty_text(&request.agent) {
        return Err(dispatch_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "run needs a non-empty agent",
            Some("missing_agent"),
        ));
    }
    Ok(())
}

pub(super) fn validate_say_request(
    request: &crate::agent_dispatch::SayRequest,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if !non_empty_text(&request.text) {
        return Err(dispatch_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "say needs non-empty text",
            Some("missing_text"),
        ));
    }
    validate_dispatch_actor(&request.actor)?;
    if !non_empty_text(&request.agent) {
        return Err(dispatch_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "say needs a non-empty agent",
            Some("missing_agent"),
        ));
    }
    Ok(())
}

pub(super) fn validate_read_request(
    request: &crate::agent_dispatch::ReadRequest,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    validate_dispatch_actor(&request.actor)?;
    if request.actor.starts_with("human:") && request.agent.is_none() {
        return Err(dispatch_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "agent read as a human needs --agent <agentId>",
            None,
        ));
    }
    let agent_ref = request.agent.as_deref();
    if let (Some(target), Some(actor_id)) = (agent_ref, actor_agent_id(&request.actor))
        && target != actor_id
    {
        return Err(dispatch_error(
            wefton_foundation::core_error::ErrorCode::Forbidden,
            "an agent may not read another agent's inbox",
            Some("inbox_not_own"),
        ));
    }
    Ok(())
}

fn actor_agent_id(actor: &str) -> Option<&str> {
    actor.strip_prefix("agent:").filter(|id| non_empty_text(id))
}
