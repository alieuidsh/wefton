use super::*;

const CLAIMS: &str = "spawn-claims";

fn claim_id(project_id: &str, request_id: &str) -> String {
    format!("spawn-{}-{project_id}-{request_id}", project_id.len())
}

fn claim_error(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    coded_error(code, message.to_string(), Some(reason), &[])
}

fn row_text<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    }
}

fn check_names(project_id: &str, request_id: &str, actor: &str) -> Result<(), WeftonError> {
    if project_id.trim().is_empty() || request_id.trim().is_empty() || actor.trim().is_empty() {
        return Err(claim_error(
            ErrorCode::InvalidInput,
            "a spawn claim names a project, a request id and an actor",
            "spawn_claim_invalid",
        ));
    }
    Ok(())
}

pub(super) fn claimed_spawn(
    registry: &AgentRegistry,
    project_id: &str,
    request_id: &str,
    actor: &str,
) -> Result<Option<String>, WeftonError> {
    check_names(project_id, request_id, actor)?;
    let store = registry._state.project_store(project_id)?;
    let Some(row) = store.get(CLAIMS, &claim_id(project_id, request_id))? else {
        return Ok(None);
    };
    if row_text(&row, "actor") != Some(actor) {
        return Err(claim_error(
            ErrorCode::Conflict,
            "the request id was claimed by another actor",
            "spawn_claim_actor",
        ));
    }
    let Some(agent_id) = row_text(&row, "agentId") else {
        return Ok(None);
    };
    let live = stored_agent(registry, agent_id)?.is_some_and(|agent| {
        row_text(&agent, "projectId") == Some(project_id)
            && row_text(&agent, "status") != Some("RETIRED")
    });
    Ok(live.then(|| agent_id.to_string()))
}
