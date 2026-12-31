use super::support::{dispatch_error, non_empty_text, validate_dispatch_actor};
use wefton_feature_ports::agents::AgentService;

pub(super) fn finalize_run(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    run_id: &str,
    actor: &str,
    force: bool,
    reason: Option<&str>,
) -> Result<crate::agent_dispatch::RunRow, wefton_foundation::core_error::WeftonError> {
    let _ = (&dispatch._state, &dispatch._messages, &dispatch._sessions);
    if !non_empty_text(run_id) {
        return Err(dispatch_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "finalize needs a run id",
            Some("missing_run_id"),
        ));
    }
    validate_dispatch_actor(actor)?;

    let status = dispatch._sessions.run_status(run_id)?;
    let leader = status
        .project_id
        .as_deref()
        .and_then(|project| dispatch._registry.current_leader(project).ok().flatten());
    // A forced finalize lands at once for the top authority and is queued
    // for anybody else; an unverifiable holder fails closed to queued.
    let force_queued = force
        && !wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
            actor,
            leader_id: leader.as_deref(),
        });
    let force = force && !force_queued;
    if force {
        let Some(text) = reason else {
            return Err(dispatch_error(
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                "force finalize requires --reason between 8 and 300 characters",
                Some("force_reason_invalid"),
            ));
        };
        let len = text.chars().count();
        if !(8..=300).contains(&len) {
            return Err(dispatch_error(
                wefton_foundation::core_error::ErrorCode::InvalidInput,
                "force finalize requires --reason between 8 and 300 characters",
                Some("force_reason_invalid"),
            ));
        }
    }
    let mut error = dispatch_error(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "run finalization response is not wired in this build",
        Some("dispatch_not_wired"),
    );
    if force_queued {
        mark_force_queued(&mut error.details);
    }
    Err(error)
}

fn mark_force_queued(
    details: &mut std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
) {
    use wefton_foundation::core_error::JsonValue;
    details.insert("forced".into(), JsonValue::Bool(false));
    details.insert(
        "forceReason".into(),
        JsonValue::String("force_queued".into()),
    );
}

pub(super) fn dispatch_exit(
    outcome: &Result<crate::agent_dispatch::AskResult, wefton_foundation::core_error::WeftonError>,
) -> crate::agent_dispatch::DispatchExit {
    match outcome {
        Ok(result) => match result.state {
            crate::agent_dispatch::AskState::Running => {
                crate::agent_dispatch::DispatchExit::WaitTimeout
            }
            crate::agent_dispatch::AskState::Skipped
            | crate::agent_dispatch::AskState::Done
            | crate::agent_dispatch::AskState::OlderReply => {
                if let Some(reply) = &result.reply
                    && reply.reply_type == wefton_contracts::proto_vocab::MessageType::Blocker
                {
                    return crate::agent_dispatch::DispatchExit::RuntimeFailure;
                }
                crate::agent_dispatch::DispatchExit::Success
            }
        },
        Err(error) => exit_class_for_error(error),
    }
}

fn detail_flag(error: &wefton_foundation::core_error::WeftonError, key: &str) -> bool {
    matches!(
        error.details.get(key),
        Some(wefton_foundation::core_error::JsonValue::Bool(true))
    )
}

fn exit_class_for_error(
    error: &wefton_foundation::core_error::WeftonError,
) -> crate::agent_dispatch::DispatchExit {
    if detail_flag(error, "held")
        || matches!(
            error.details.get("exitCode"),
            Some(wefton_foundation::core_error::JsonValue::Number(
                wefton_foundation::core_error::JsonNumber::Signed(4)
                    | wefton_foundation::core_error::JsonNumber::Unsigned(4)
                    | wefton_foundation::core_error::JsonNumber::Float(4.0)
            ))
        )
    {
        return crate::agent_dispatch::DispatchExit::Held;
    }
    if let Some(wefton_foundation::core_error::JsonValue::String(reason)) =
        error.details.get("reason")
        && reason == "wait_timeout"
    {
        return crate::agent_dispatch::DispatchExit::WaitTimeout;
    }
    match error.code {
        wefton_foundation::core_error::ErrorCode::InvalidInput => {
            crate::agent_dispatch::DispatchExit::UsageError
        }
        _ => crate::agent_dispatch::DispatchExit::RuntimeFailure,
    }
}
