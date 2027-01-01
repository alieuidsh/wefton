use super::*;

pub(super) fn coded_error(
    code: ErrorCode,
    message: String,
    reason: Option<&str>,
    extra: &[(&str, JsonValue)],
) -> WeftonError {
    let mut details = BTreeMap::new();
    if let Some(reason) = reason {
        details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    }
    for (key, value) in extra {
        details.insert((*key).to_string(), value.clone());
    }
    WeftonError {
        code,
        message,
        details,
    }
}

pub(super) fn not_found_id(agent_id: &str) -> WeftonError {
    coded_error(
        ErrorCode::NotFound,
        "agent not found".to_string(),
        None,
        &[("id", JsonValue::String(agent_id.to_string()))],
    )
}

pub(super) fn not_in_project(agent_id: &str, project_id: &str) -> WeftonError {
    coded_error(
        ErrorCode::NotFound,
        "agent not found in project".to_string(),
        None,
        &[
            ("agentId", JsonValue::String(agent_id.to_string())),
            ("projectId", JsonValue::String(project_id.to_string())),
        ],
    )
}

pub(super) fn req_string(fields: &Fields, key: &str) -> Option<String> {
    match fields.get(key) {
        Some(JsonValue::String(text)) => Some(text.clone()),
        _ => None,
    }
}

pub(super) fn opt_string(fields: &Fields, key: &str) -> Result<Option<String>, ()> {
    match fields.get(key) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(()),
    }
}

pub(super) fn opt_time(fields: &Fields, key: &str) -> Result<Option<std::time::SystemTime>, ()> {
    match opt_string(fields, key)? {
        None => Ok(None),
        Some(text) => parse_iso_time(&text).map(Some).ok_or(()),
    }
}

pub(super) fn decode_string_list(fields: &Fields, key: &str) -> Result<Vec<String>, ()> {
    match fields.get(key) {
        None | Some(JsonValue::Null) => Ok(Vec::new()),
        Some(JsonValue::Array(items)) => items
            .iter()
            .map(|item| match item {
                JsonValue::String(text) => Ok(text.clone()),
                _ => Err(()),
            })
            .collect(),
        Some(_) => Err(()),
    }
}

pub(super) fn decode_refs(fields: &Fields) -> Result<Vec<AgentRef>, ()> {
    match fields.get("refs") {
        None | Some(JsonValue::Null) => Ok(Vec::new()),
        Some(JsonValue::Array(items)) => items
            .iter()
            .map(|item| {
                let JsonValue::Object(map) = item else {
                    return Err(());
                };
                Ok(AgentRef {
                    agent_id: req_string(map, "agentId").ok_or(())?,
                    alias: req_string(map, "alias").ok_or(())?,
                })
            })
            .collect(),
        Some(_) => Err(()),
    }
}

fn owner_epoch(value: Option<&JsonValue>) -> Option<String> {
    let Some(JsonValue::String(text)) = value else {
        return None;
    };
    let mut parts = text.split(':');
    let (Some("runner"), Some(pid), Some(start), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    fn canonical(s: &str) -> bool {
        !s.is_empty()
            && (s.len() == 1 || !s.starts_with('0'))
            && s.bytes().all(|b| b.is_ascii_digit())
    }
    if !canonical(pid)
        || !canonical(start)
        || pid.parse::<u32>().ok().filter(|p| *p != 0).is_none()
        || start.parse::<u64>().is_err()
    {
        return None;
    }
    Some(text.clone())
}

pub(super) fn decode_turn(value: &JsonValue) -> Option<CurrentTurn> {
    let JsonValue::Object(map) = value else {
        return None;
    };
    let JsonValue::Bool(write) = map.get("write")? else {
        return None;
    };
    Some(CurrentTurn {
        turn_id: req_string(map, "turnId")?,
        session_id: req_string(map, "sessionId")?,
        message_id: req_string(map, "messageId")?,
        started_at: parse_iso_time(&req_string(map, "startedAt")?)?,
        last_event_at: match map.get("lastEventAt") {
            None | Some(JsonValue::Null) => None,
            Some(JsonValue::String(text)) => Some(parse_iso_time(text)?),
            Some(_) => return None,
        },
        write: *write,
        run_id: opt_string(map, "runId").ok()?,
        owner_epoch: owner_epoch(map.get("ownerEpoch")),
    })
}

pub(crate) fn decode_agent(record: &StoredRecord) -> Option<AgentRecord> {
    let fields = &record.fields;
    let JsonValue::Object(selection) = fields.get("modelSelection")? else {
        return None;
    };
    let options = match fields.get("options") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::Object(map)) => {
            let mut out = BTreeMap::new();
            for (key, value) in map {
                let JsonValue::String(text) = value else {
                    return None;
                };
                out.insert(key.clone(), text.clone());
            }
            Some(out)
        }
        Some(_) => return None,
    };
    Some(AgentRecord {
        id: record.id.clone(),
        project_id: req_string(fields, "projectId")?,
        name: opt_string(fields, "name").ok()?,
        role: decode_role(fields.get("role")?)?,
        runtime_plugin_id: req_string(fields, "runtimePluginId")?,
        model_id: opt_string(fields, "modelId").ok()?,
        model_selection: ModelSelection {
            model: decode_model_source(selection.get("model")?)?,
            effort: decode_model_source(selection.get("effort")?)?,
        },
        effort: opt_string(fields, "effort").ok()?,
        parent_agent_id: opt_string(fields, "parentAgentId").ok()?,
        spawned_by_agent_id: opt_string(fields, "spawnedByAgentId").ok()?,
        permissions: decode_string_list(fields, "permissions").ok()?,
        worktree: opt_string(fields, "worktree").ok()?,
        worktree_of: opt_string(fields, "worktreeOf").ok()?,
        purpose: opt_string(fields, "purpose").ok()?,
        options,
        refs: decode_refs(fields).ok()?,
        status: decode_status(fields.get("status")?)?,
        created_at: parse_iso_time(&req_string(fields, "createdAt")?)?,
        current_turn: match fields.get("currentTurn") {
            None | Some(JsonValue::Null) => None,
            Some(value) => Some(decode_turn(value)?),
        },
        retired_at: opt_time(fields, "retiredAt").ok()?,
        retired_by: opt_string(fields, "retiredBy").ok()?,
    })
}

pub(super) fn turn_view(turn: &CurrentTurn) -> CurrentTurn {
    let mut viewed = turn.clone();
    if viewed.last_event_at.is_none() {
        viewed.last_event_at = Some(viewed.started_at);
    }
    viewed
}

pub(super) fn visible_turn(agent: &AgentRecord) -> Option<CurrentTurn> {
    match agent.status {
        AgentStatus::Busy => agent.current_turn.as_ref().map(turn_view),
        _ => None,
    }
}

/// A reviewer borrows a seat by id. Resolve the path in the same project
/// snapshot for launch, lists, references, and spawn retries. Cycles and
/// absent sources lend nothing.
pub(super) fn resolve_worktrees(rows: &mut [StoredRecord]) {
    if !rows
        .iter()
        .any(|r| matches!(r.fields.get("worktreeOf"), Some(JsonValue::String(_))))
    {
        return;
    }
    let sources: BTreeMap<_, _> = rows
        .iter()
        .map(|r| {
            (
                r.id.clone(),
                (
                    req_string(&r.fields, "worktreeOf"),
                    req_string(&r.fields, "worktree")
                        .or_else(|| req_string(&r.fields, "worktreePath")),
                ),
            )
        })
        .collect();
    for row in rows {
        let Some(mut id) = req_string(&row.fields, "worktreeOf") else {
            continue;
        };
        let mut path = None;
        for _ in 0..sources.len().min(64) {
            match sources.get(&id) {
                Some((Some(next), _)) => id.clone_from(next),
                Some((None, worktree)) => {
                    path.clone_from(worktree);
                    break;
                }
                None => break,
            }
        }
        row.fields.remove("worktreePath");
        row.fields.insert(
            "worktree".into(),
            path.map_or(JsonValue::Null, JsonValue::String),
        );
    }
}

pub(super) fn stored_agent(
    registry: &crate::agent_registry::AgentRegistry,
    agent_id: &str,
) -> Result<Option<StoredRecord>, WeftonError> {
    let found = match registry._state.store().get(AGENTS_COLLECTION, agent_id) {
        Ok(row) => Ok(row),
        Err(error) if error.message == "collection requires a different store scope" => {
            let rows = project_agent_rows(registry)?;
            let mut matches = rows.into_iter().filter(|row| row.id == agent_id);
            let first = matches.next();
            if matches.next().is_some() {
                return Err(coded_error(
                    ErrorCode::IntegrityFailure,
                    "duplicate agent identity".into(),
                    None,
                    &[],
                ));
            }
            Ok(first)
        }
        Err(error) => Err(error),
    }?;
    if let Some(row) = &found
        && req_string(&row.fields, "worktreeOf").is_some()
        && let Some(project) = req_string(&row.fields, "projectId")
    {
        let rows = projections::project_rows(registry, &project)?;
        return Ok(rows.into_iter().find(|r| r.id == agent_id));
    }
    Ok(found)
}

pub(super) fn project_agent_rows(
    registry: &crate::agent_registry::AgentRegistry,
) -> Result<Vec<StoredRecord>, WeftonError> {
    let projects = registry
        ._state
        .store()
        .list(PROJECTS_COLLECTION, &|_| true)?;
    let mut rows = Vec::new();
    for project in projects {
        let store = registry._state.project_store(&project.id)?;
        for row in store.list(AGENTS_COLLECTION, &|_| true)? {
            if req_string(&row.fields, "projectId").as_deref() != Some(project.id.as_str()) {
                return Err(coded_error(
                    ErrorCode::IntegrityFailure,
                    "agent project scope mismatch".into(),
                    None,
                    &[],
                ));
            }
            rows.push(row);
        }
    }
    Ok(rows)
}

pub(super) fn share<T>(value: T) -> Arc<T> {
    Arc::new(value)
}

pub(super) fn required_agent(
    registry: &crate::agent_registry::AgentRegistry,
    agent_id: &str,
) -> Result<AgentRecord, WeftonError> {
    let record = stored_agent(registry, agent_id)?.ok_or_else(|| not_found_id(agent_id))?;
    decode_agent(&record).ok_or_else(|| not_found_id(agent_id))
}

pub(super) fn require_project(
    registry: &crate::agent_registry::AgentRegistry,
    project_id: &str,
) -> Result<(), WeftonError> {
    match registry
        ._state
        .store()
        .get(PROJECTS_COLLECTION, project_id)?
    {
        Some(_) => Ok(()),
        None => Err(coded_error(
            ErrorCode::NotFound,
            "project not found".to_string(),
            None,
            &[("id", JsonValue::String(project_id.to_string()))],
        )),
    }
}

pub(super) fn project_name(
    registry: &crate::agent_registry::AgentRegistry,
    project_id: &str,
) -> String {
    match registry._state.store().get(PROJECTS_COLLECTION, project_id) {
        Ok(Some(record)) => {
            req_string(&record.fields, "name").unwrap_or_else(|| project_id.to_string())
        }
        _ => project_id.to_string(),
    }
}

pub(super) fn project_agents(
    registry: &crate::agent_registry::AgentRegistry,
    project_id: &str,
) -> Result<Vec<AgentRecord>, WeftonError> {
    let rows = projections::project_rows(registry, project_id)?;
    Ok(rows.iter().filter_map(decode_agent).collect())
}

pub(super) fn worktree_key(worktree: &str) -> String {
    if cfg!(target_os = "windows") {
        worktree
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_lowercase()
    } else {
        worktree.trim_end_matches('/').to_string()
    }
}

pub(super) fn is_hidden_auto_review(agent: &AgentRecord) -> bool {
    if agent.role != AgentRole::Reviewer
        || agent.status != AgentStatus::Idle
        || agent.purpose.as_deref() != Some("one-shot review")
    {
        return false;
    }
    match agent.name.as_deref() {
        Some(name) => match name.strip_prefix("auto-review-") {
            Some(rest) => !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()),
            None => false,
        },
        None => false,
    }
}

pub(super) fn check_ref_alias(alias: &str) -> Result<String, WeftonError> {
    let valid = !alias.is_empty()
        && alias.len() <= 32
        && alias
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
        && alias != "."
        && alias != "..";
    if valid {
        Ok(alias.to_string())
    } else {
        Err(coded_error(
            ErrorCode::InvalidInput,
            "a reference alias must be 1 to 32 characters of letters, digits, . _ - (reason: ref_alias_invalid)".to_string(),
            Some("ref_alias_invalid"),
            &[],
        ))
    }
}

pub(super) fn binding_of(agent: &AgentRecord) -> UsageBinding {
    let mut statuses = BTreeMap::new();
    statuses.insert("status".to_string(), status_text(&agent.status));
    let live_turn = match agent.status {
        AgentStatus::Busy => agent.current_turn.as_ref(),
        _ => None,
    };
    UsageBinding {
        project_id: agent.project_id.clone(),
        runtime_or_route_id: agent.runtime_plugin_id.clone(),
        opaque_source_binding: String::new(),
        pool_model_associations: Vec::new(),
        selected_at: agent.created_at,
        assigned_at: None,
        statuses,
        agent_id: Some(agent.id.clone()),
        current_turn: live_turn.map(|turn| turn.turn_id.clone()),
        latest_admitted_turn_start: live_turn.map(|turn| turn.started_at),
        configured: false,
    }
}

pub(super) fn decode_message_type(value: &JsonValue) -> Option<MessageType> {
    let text = match value {
        JsonValue::String(text) => text.as_str(),
        _ => return None,
    };
    match text {
        "INFO" => Some(MessageType::Info),
        "QUESTION" => Some(MessageType::Question),
        "ANSWER" => Some(MessageType::Answer),
        "TASK_ASSIGN" => Some(MessageType::TaskAssign),
        "TASK_RESULT" => Some(MessageType::TaskResult),
        "REVIEW_REQUEST" => Some(MessageType::ReviewRequest),
        "REVIEW_RESULT" => Some(MessageType::ReviewResult),
        "BLOCKER" => Some(MessageType::Blocker),
        "APPROVAL_REQUEST" => Some(MessageType::ApprovalRequest),
        "CANCEL" => Some(MessageType::Cancel),
        "HEARTBEAT" => Some(MessageType::Heartbeat),
        "HANDOFF" => Some(MessageType::Handoff),
        _ => None,
    }
}

pub(super) fn decode_delivery_state(value: &JsonValue) -> Option<DeliveryState> {
    let text = match value {
        JsonValue::String(text) => text.as_str(),
        _ => return None,
    };
    match text {
        "QUEUED" => Some(DeliveryState::Queued),
        "ROUTED" => Some(DeliveryState::Routed),
        "INJECTED" => Some(DeliveryState::Injected),
        "ACKNOWLEDGED" => Some(DeliveryState::Acknowledged),
        "FAILED" => Some(DeliveryState::Failed),
        "EXPIRED" => Some(DeliveryState::Expired),
        "WITHDRAWN" => Some(DeliveryState::Withdrawn),
        _ => None,
    }
}

pub(super) fn decode_seq(fields: &Fields) -> Option<i128> {
    match fields.get("seq") {
        Some(JsonValue::Number(JsonNumber::Signed(number))) => Some(i128::from(*number)),
        Some(JsonValue::Number(JsonNumber::Unsigned(number))) => Some(i128::from(*number)),
        _ => None,
    }
}

pub(super) fn decode_session(record: &StoredRecord) -> Option<RuntimeSessionView> {
    let fields = &record.fields;
    let write_access = match fields.get("writeAccess") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(text)) if text == "read" => Some(RuntimeWriteAccess::Read),
        Some(JsonValue::String(text)) if text == "write" => Some(RuntimeWriteAccess::Write),
        Some(_) => return None,
    };
    Some(RuntimeSessionView {
        transport: opt_string(fields, "transport").ok()?,
        plugin_version: opt_string(fields, "pluginVersion").ok()?,
        model: opt_string(fields, "model").ok()?,
        effort: opt_string(fields, "effort").ok()?,
        write_access,
        cwd: opt_string(fields, "cwd").ok()?,
        created_at: opt_time(fields, "createdAt").ok()?,
        updated_at: opt_time(fields, "updatedAt").ok()?,
    })
}

pub(super) fn authorize_refs(
    registry: &AgentRegistry,
    project_id: &str,
    actor: &str,
) -> Result<(), WeftonError> {
    use wefton_policy_rules::rbac::{Principal, can, parse_principal};
    let role = match parse_principal(actor) {
        Principal::Human(_) => None,
        Principal::Agent(id) => {
            let agent = stored_agent(registry, &id)?.and_then(|record| decode_agent(&record));
            let Some(agent) = agent.filter(|agent| agent.project_id == project_id) else {
                return Err(coded_error(
                    ErrorCode::Forbidden,
                    "actor is not authorized".to_string(),
                    None,
                    &[],
                ));
            };
            if agent.status == AgentStatus::Retired {
                return Err(coded_error(
                    ErrorCode::Forbidden,
                    "retired actor is not authorized".to_string(),
                    Some("agent_retired"),
                    &[],
                ));
            }
            Some(agent.role)
        }
        Principal::Invalid => {
            return Err(coded_error(
                ErrorCode::Forbidden,
                "actor is not authorized".to_string(),
                None,
                &[],
            ));
        }
    };
    if !can(actor, "agent.refs.set", role) {
        return Err(coded_error(
            ErrorCode::Forbidden,
            "actor is not authorized".to_string(),
            None,
            &[],
        ));
    }
    Ok(())
}

pub(super) fn agent_audit<'a>(
    entries: &'a [wefton_state_ports::audit::AuditRecord],
    project_id: &str,
    agent_id: &str,
) -> Vec<&'a wefton_state_ports::audit::AuditRecord> {
    let project_scope = format!("project:{project_id}");
    let agent_actor = format!("agent:{agent_id}");
    entries
        .iter()
        .filter(|event| {
            let agent_scope = matches!(&event.scope, JsonValue::String(scope) if scope == &agent_actor);
            let project_match = matches!(&event.scope, JsonValue::String(scope) if scope == &project_scope)
                && matches!(&event.data, JsonValue::Object(data) if matches!(data.get("agentId"), Some(JsonValue::String(id)) if id == agent_id));
            event.actor == agent_actor || agent_scope || project_match
        })
        .collect()
}
