use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;
use wefton_state_ports::store::StoredRecord;

const REF_LIMIT: usize = 8;
const REF_ALIAS_MAX: usize = 32;

pub fn ref_limit() -> usize {
    REF_LIMIT
}

pub fn ref_alias_max() -> usize {
    REF_ALIAS_MAX
}

fn invalid(message: &str, reason: &str) -> WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_error(
        ErrorCode::InvalidInput,
        message,
        &details,
        &held_value_registry(),
    )
}

pub fn check_ref_alias(alias: &str) -> Result<String, wefton_foundation::core_error::WeftonError> {
    let charset_ok = alias
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    let valid = charset_ok
        && !alias.is_empty()
        && alias.len() <= REF_ALIAS_MAX
        && alias != "."
        && alias != "..";
    if valid {
        return Ok(alias.to_string());
    }
    Err(invalid(
        &format!(
            "a reference alias must be 1 to {REF_ALIAS_MAX} characters of letters, digits, . _ - (reason: ref_alias_invalid)"
        ),
        "ref_alias_invalid",
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefSpec {
    pub agent: String,
    pub alias: Option<String>,
}

pub fn parse_ref_spec(
    spec: &str,
) -> Result<crate::orch_refs::RefSpec, wefton_foundation::core_error::WeftonError> {
    let refused = || {
        invalid(
            "a --ref needs <agent>[:<alias>] (reason: ref_spec_invalid)",
            "ref_spec_invalid",
        )
    };
    if spec.is_empty() {
        return Err(refused());
    }
    match spec.rfind(':') {
        None => Ok(RefSpec {
            agent: spec.to_string(),
            alias: None,
        }),
        Some(at) => {
            let agent = &spec[..at];
            let alias = &spec[at + 1..];
            if agent.is_empty() || alias.is_empty() {
                return Err(refused());
            }
            Ok(RefSpec {
                agent: agent.to_string(),
                alias: Some(alias.to_string()),
            })
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRef {
    pub agent_id: String,
    pub alias: String,
}

fn stored_ref(item: &JsonValue) -> Option<StoredRef> {
    let JsonValue::Object(map) = item else {
        return None;
    };
    match (map.get("agentId"), map.get("alias")) {
        (Some(JsonValue::String(agent_id)), Some(JsonValue::String(alias))) => Some(StoredRef {
            agent_id: agent_id.clone(),
            alias: alias.clone(),
        }),
        _ => None,
    }
}

pub fn refs_of(
    record: &wefton_state_ports::store::StoredRecord,
) -> Vec<crate::orch_refs::StoredRef> {
    match record.fields.get("refs") {
        Some(JsonValue::Array(items)) => items.iter().filter_map(stored_ref).collect(),
        _ => Vec::new(),
    }
}

pub fn refs_fix_command(
    agent_id: &str,
    project_id: &str,
    refs: &[crate::orch_refs::StoredRef],
    aliases: &[String],
) -> String {
    let mut command =
        wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "refs", "set"])
            .arg(agent_id)
            .flag("project", project_id);
    let mut cleared = true;
    for r in refs.iter().filter(|r| !aliases.contains(&r.alias)) {
        cleared = false;
        command = command.flag("ref", format!("{}:{}", r.agent_id, r.alias));
    }
    if cleared {
        command = command.arg("--clear");
    }
    command.flag_raw("actor", "human:<name>").to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetiredRefs {
    pub agent_id: String,
    pub aliases: Vec<String>,
}

fn text_field<'a>(record: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match record.fields.get(key) {
        Some(JsonValue::String(text)) => Some(text.as_str()),
        _ => None,
    }
}

fn is_ref_to(item: &JsonValue, agent_id: &str) -> bool {
    match item {
        JsonValue::Object(map) => {
            matches!(map.get("agentId"), Some(JsonValue::String(id)) if id == agent_id)
        }
        _ => false,
    }
}

fn drop_refs_to(record: &mut StoredRecord, agent_id: &str) {
    if let Some(JsonValue::Array(items)) = record.fields.get_mut("refs") {
        items.retain(|item| !is_ref_to(item, agent_id));
    }
}

pub fn handle_retired_refs(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
    agent_id: &str,
    _actor: &str,
    keep_refs: bool,
) -> Result<Vec<crate::orch_refs::RetiredRefs>, wefton_foundation::core_error::WeftonError> {
    let agents = state.store().list("agents", &|record: &StoredRecord| {
        text_field(record, "projectId") == Some(project_id)
    })?;
    let affected: Vec<RetiredRefs> = agents
        .iter()
        .filter(|a| a.id != agent_id && text_field(a, "status") != Some("RETIRED"))
        .filter_map(|a| {
            let aliases: Vec<String> = refs_of(a)
                .into_iter()
                .filter(|r| r.agent_id == agent_id)
                .map(|r| r.alias)
                .collect();
            if aliases.is_empty() {
                None
            } else {
                Some(RetiredRefs {
                    agent_id: a.id.clone(),
                    aliases,
                })
            }
        })
        .collect();
    if !keep_refs {
        for holder in &affected {
            state
                .store()
                .update("agents", &holder.agent_id, None, &mut |record| {
                    drop_refs_to(record, agent_id);
                    Ok(None)
                })?;
        }
    }

    Ok(affected)
}
