use super::*;

pub(crate) fn encode_agent(agent: &AgentRecord) -> StoredRecord {
    let mut fields = BTreeMap::new();
    string_field(&mut fields, "projectId", &agent.project_id);
    match &agent.name {
        Some(name) => string_field(&mut fields, "name", name),
        None => {
            fields.insert("name".to_string(), JsonValue::Null);
        }
    }
    string_field(
        &mut fields,
        "role",
        match agent.role {
            AgentRole::Leader => "leader",
            AgentRole::Worker => "worker",
            AgentRole::Reviewer => "reviewer",
            AgentRole::Researcher => "researcher",
            AgentRole::Dispatcher => "dispatcher",
            AgentRole::Integrator => "integrator",
        },
    );
    string_field(&mut fields, "runtimePluginId", &agent.runtime_plugin_id);
    match &agent.model_id {
        Some(model) => string_field(&mut fields, "modelId", model),
        None => {
            fields.insert("modelId".to_string(), JsonValue::Null);
        }
    }
    let source_text = |source: &ModelSelectionSource| match source {
        ModelSelectionSource::Route => "route",
        ModelSelectionSource::Cell => "cell",
        ModelSelectionSource::Explicit => "explicit",
    };
    let mut selection = BTreeMap::new();
    string_field(
        &mut selection,
        "model",
        source_text(&agent.model_selection.model),
    );
    string_field(
        &mut selection,
        "effort",
        source_text(&agent.model_selection.effort),
    );
    fields.insert("modelSelection".to_string(), JsonValue::Object(selection));
    match &agent.effort {
        Some(effort) => string_field(&mut fields, "effort", effort),
        None => {
            fields.insert("effort".to_string(), JsonValue::Null);
        }
    }
    match &agent.parent_agent_id {
        Some(parent) => string_field(&mut fields, "parentAgentId", parent),
        None => {
            fields.insert("parentAgentId".to_string(), JsonValue::Null);
        }
    }
    match &agent.spawned_by_agent_id {
        Some(parent) => string_field(&mut fields, "spawnedByAgentId", parent),
        None => {
            fields.insert("spawnedByAgentId".to_string(), JsonValue::Null);
        }
    }
    fields.insert(
        "permissions".to_string(),
        JsonValue::Array(
            agent
                .permissions
                .iter()
                .map(|item| JsonValue::String(item.clone()))
                .collect(),
        ),
    );
    match &agent.worktree {
        Some(worktree) => string_field(&mut fields, "worktree", worktree),
        None => {
            fields.insert("worktree".to_string(), JsonValue::Null);
        }
    }
    match &agent.worktree_of {
        Some(worktree) => string_field(&mut fields, "worktreeOf", worktree),
        None => {
            fields.insert("worktreeOf".to_string(), JsonValue::Null);
        }
    }
    match &agent.purpose {
        Some(purpose) => string_field(&mut fields, "purpose", purpose),
        None => {
            fields.insert("purpose".to_string(), JsonValue::Null);
        }
    }
    match &agent.options {
        Some(options) => {
            let mut map = BTreeMap::new();
            for (key, value) in options {
                map.insert(key.clone(), JsonValue::String(value.clone()));
            }
            fields.insert("options".to_string(), JsonValue::Object(map));
        }
        None => {
            fields.insert("options".to_string(), JsonValue::Null);
        }
    }
    fields.insert(
        "refs".to_string(),
        JsonValue::Array(
            agent
                .refs
                .iter()
                .map(|reference| {
                    let mut map = BTreeMap::new();
                    string_field(&mut map, "agentId", &reference.agent_id);
                    string_field(&mut map, "alias", &reference.alias);
                    JsonValue::Object(map)
                })
                .collect(),
        ),
    );
    string_field(
        &mut fields,
        "status",
        match agent.status {
            AgentStatus::Idle => "IDLE",
            AgentStatus::Busy => "BUSY",
            AgentStatus::Retired => "RETIRED",
        },
    );
    string_field(&mut fields, "createdAt", &fmt_iso(agent.created_at));
    match &agent.current_turn {
        Some(turn) => {
            fields.insert("currentTurn".to_string(), encode_turn(turn));
        }
        None => {
            fields.insert("currentTurn".to_string(), JsonValue::Null);
        }
    }
    match agent.retired_at {
        Some(moment) => string_field(&mut fields, "retiredAt", &fmt_iso(moment)),
        None => {
            fields.insert("retiredAt".to_string(), JsonValue::Null);
        }
    }
    match &agent.retired_by {
        Some(actor) => string_field(&mut fields, "retiredBy", actor),
        None => {
            fields.insert("retiredBy".to_string(), JsonValue::Null);
        }
    }
    StoredRecord {
        id: agent.id.clone(),
        version: 1,
        fields,
    }
}
