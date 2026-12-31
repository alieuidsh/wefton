use super::support::{
    dispatch_error, non_empty_text, validate_ask_request, validate_dispatch_actor,
    validate_read_request, validate_run_request, validate_say_request,
};

pub(super) fn held_fix_command(
    reason: crate::agent_dispatch::HeldReason,
    project_id: &str,
) -> String {
    match reason {
        crate::agent_dispatch::HeldReason::Budget => {
            wefton_foundation::next_command::PrintedCommand::wefton(&["budget", "reset"])
                .flag("project", project_id)
                .flag_raw("runtime", "<runtime>")
                .flag_raw("actor", "human:<name>")
                .to_string()
        }
        crate::agent_dispatch::HeldReason::ProjectEnvStale => {
            wefton_foundation::next_command::PrintedCommand::wefton(&["project", "env", "build"])
                .flag("project", project_id)
                .flag_raw("runtime", "<runtime>")
                .flag_raw("actor", "human:<name>")
                .to_string()
        }
        crate::agent_dispatch::HeldReason::LockBusy | crate::agent_dispatch::HeldReason::Quota => {
            wefton_foundation::next_command::PrintedCommand::wefton(&["session", "run"])
                .flag_raw("agent", "<agent>")
                .flag("project", project_id)
                .to_string()
        }
    }
}

pub(super) fn ask_agent(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    request: &crate::agent_dispatch::AskRequest,
) -> Result<crate::agent_dispatch::AskResult, wefton_foundation::core_error::WeftonError> {
    validate_ask_request(request)?;
    let _ = (&dispatch._state, &dispatch._messages, &dispatch._sessions);
    Err(dispatch_error(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "agent ask dispatch is not wired in this build",
        Some("dispatch_not_wired"),
    ))
}

pub(super) fn begin_ask(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    request: &crate::agent_dispatch::AskRequest,
) -> Result<crate::agent_dispatch::RunStart, wefton_foundation::core_error::WeftonError> {
    super::begin::begin_ask(dispatch, request)
}

pub(super) fn run_agent(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    request: &crate::agent_dispatch::RunRequest,
) -> Result<crate::agent_dispatch::RunResult, wefton_foundation::core_error::WeftonError> {
    validate_run_request(request)?;
    let _ = (&dispatch._state, &dispatch._messages, &dispatch._sessions);
    Err(dispatch_error(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "agent run dispatch is not wired in this build",
        Some("dispatch_not_wired"),
    ))
}

pub(super) fn say_agent(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    request: &crate::agent_dispatch::SayRequest,
) -> Result<crate::agent_dispatch::SayResult, wefton_foundation::core_error::WeftonError> {
    validate_say_request(request)?;
    let _ = (&dispatch._state, &dispatch._messages, &dispatch._sessions);
    Err(dispatch_error(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "agent say is not wired in this build",
        Some("dispatch_not_wired"),
    ))
}

pub(super) fn read_inbox(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    request: &crate::agent_dispatch::ReadRequest,
) -> Result<crate::agent_dispatch::InboxPage, wefton_foundation::core_error::WeftonError> {
    validate_read_request(request)?;
    let _ = (&dispatch._state, &dispatch._messages, &dispatch._sessions);
    Err(dispatch_error(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "agent inbox response is not wired in this build",
        Some("dispatch_not_wired"),
    ))
}

pub(super) fn agent_queue(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    request: &crate::agent_dispatch::QueueRequest,
) -> Result<crate::agent_dispatch::QueuePage, wefton_foundation::core_error::WeftonError> {
    if !non_empty_text(&request.agent) {
        return Err(dispatch_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "agent queue needs a non-empty agent",
            Some("missing_agent"),
        ));
    }
    validate_dispatch_actor(&request.actor)?;
    let _ = (&dispatch._state, &dispatch._messages, &dispatch._sessions);
    Err(dispatch_error(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "agent queue response is not wired in this build",
        Some("dispatch_not_wired"),
    ))
}

pub(super) fn agent_runs(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    request: &crate::agent_dispatch::RunsRequest,
) -> Result<Vec<crate::agent_dispatch::RunRow>, wefton_foundation::core_error::WeftonError> {
    if let Some(run_id) = &request.finalize {
        let actor = request.actor.as_deref().unwrap_or("");
        let row = crate::agent_dispatch::finalize_run(
            dispatch,
            run_id,
            actor,
            request.force,
            request.reason.as_deref(),
        )?;
        return Ok(vec![row]);
    }
    if request.force || request.reason.is_some() {
        return Err(dispatch_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "--force and --reason require --finalize",
            Some("finalize_required"),
        ));
    }
    let _ = (&dispatch._state, &dispatch._messages, &dispatch._sessions);
    Err(dispatch_error(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "agent runs response is not wired in this build",
        Some("dispatch_not_wired"),
    ))
}

pub(super) fn wait_run(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    run_id: &str,
    _timeout: std::time::Duration,
) -> Result<crate::agent_dispatch::RunWaitResult, wefton_foundation::core_error::WeftonError> {
    let _ = (&dispatch._state, &dispatch._messages, &dispatch._sessions);
    if !non_empty_text(run_id) {
        return Err(dispatch_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "wait needs a run id",
            Some("missing_run_id"),
        ));
    }
    dispatch._sessions.run_status(run_id)?;
    Err(dispatch_error(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "run status response is not wired in this build",
        Some("dispatch_not_wired"),
    ))
}

pub(super) fn request_status(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    project_id: &str,
    request_message_id: &str,
    reply: Option<&crate::agent_dispatch::RunReply>,
    older_reply: bool,
) -> Result<crate::agent_dispatch::RequestStatus, wefton_foundation::core_error::WeftonError> {
    let _ = (
        &dispatch._state,
        &dispatch._messages,
        &dispatch._sessions,
        project_id,
    );
    Ok(crate::agent_dispatch::RequestStatus {
        request_message_id: Some(request_message_id.to_string()),
        reply_message_id: if older_reply {
            None
        } else {
            reply.map(|item| item.id.clone())
        },
        task_status: None,
        older_reply,
    })
}
