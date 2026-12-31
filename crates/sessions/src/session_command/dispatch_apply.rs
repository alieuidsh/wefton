use super::*;
use wefton_contracts::turn_contract::{TurnRequest, TurnResult};

fn audit(coordinator: &SessionCoordinator, turn: &TurnRequest, action: &str, reason: &str) {
    let scope = JsonValue::String(turn.project_id.clone());
    let data = JsonValue::Object([("reason".into(), JsonValue::String(reason.into()))].into());
    let event = wefton_state_ports::audit::sanitize_audit_event(
        &format!("agent:{}", turn.agent_id),
        action,
        &scope,
        &JsonValue::String(turn.turn_id.clone()),
        &data,
        &wefton_foundation::redact::held_value_registry(),
    );
    if let Ok(event) = event {
        let _ = coordinator._store.audit().append(&event, &mut |_| {});
    }
}

fn text<'a>(
    fields: &'a std::collections::BTreeMap<String, JsonValue>,
    key: &str,
) -> Option<&'a str> {
    match fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value),
        _ => None,
    }
}

pub(super) fn after_settlement(
    coordinator: &SessionCoordinator,
    agent: &JsonValue,
    turn: &TurnRequest,
    result: &TurnResult,
) {
    if !matches!(agent, JsonValue::Object(fields) if text(fields, "role") == Some("dispatcher")) {
        return;
    }
    let apply = || -> Result<(), WeftonError> {
        let store = coordinator._store.project_store(&turn.project_id)?;
        let message = store.get("messages", &turn.message_id)?;
        let Some(task_id) = message.as_ref().and_then(|m| text(&m.fields, "task_id")) else {
            audit(
                coordinator,
                turn,
                "dispatch.apply_skipped",
                "task_id_missing",
            );
            return Ok(());
        };
        let task = store.get("tasks", task_id)?;
        // The host carries out the dispatcher's DISPATCH line for tickets it
        // holds, for work with no holder yet (given out straight to its
        // seat), and for its already-dispatched follow-ups; anything else is
        // not this dispatcher's to decide.
        if !task.as_ref().is_some_and(|t| {
            text(&t.fields, "assignee") == Some(turn.agent_id.as_str())
                || text(&t.fields, "assignee").is_none()
                || (text(&t.fields, "dispatchedBy") == Some(turn.agent_id.as_str())
                    && text(&t.fields, "state") == Some("ASSIGNED"))
        }) {
            audit(
                coordinator,
                turn,
                "dispatch.apply_skipped",
                "assignee_mismatch",
            );
            return Ok(());
        }
        let reply_id = format!(
            "reply:{}:{}{}",
            turn.runtime_session_id.len(),
            turn.runtime_session_id,
            turn.turn_id
        );
        // Only a final answer is read for a dispatch; an unfinished turn's
        // draft dispatches nothing.
        let said = wefton_contracts::turn_text::TurnText::from_turn(result)
            .and_then(wefton_contracts::turn_text::TurnText::final_answer);
        wefton_feature_ports::compose::compose_dispatch::apply_dispatch_reply_with_binding(
            coordinator._services.as_ref(),
            &turn.project_id,
            &turn.agent_id,
            task_id,
            &reply_id,
            said.as_ref(),
            coordinator.stall_zero,
        )?;
        Ok(())
    };
    if let Err(error) = apply() {
        audit(
            coordinator,
            turn,
            "dispatch.apply_failed",
            &format!("{:?}: {}", error.code, error.message),
        );
    }
}
