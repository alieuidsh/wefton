#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleCounts {
    pub agents_spawned: u64,
    pub messages_sent: u64,
    pub session_turns: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectStats {
    pub project_id: String,
    pub name: Option<String>,
    pub agents: u64,
    pub unresolved_messages: u64,
    pub roles: std::collections::BTreeMap<String, crate::orch_stats::RoleCounts>,
    pub totals: crate::orch_stats::RoleCounts,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatsTotals {
    pub projects: u64,
    pub agents_spawned: u64,
    pub messages_sent: u64,
    pub session_turns: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityStats {
    pub audit_records: u64,
    pub not_recorded: Vec<String>,
    pub projects: Vec<crate::orch_stats::ProjectStats>,
    pub totals: crate::orch_stats::StatsTotals,
}

fn json_string(value: &wefton_foundation::core_error::JsonValue, key: &str) -> Option<String> {
    match value {
        wefton_foundation::core_error::JsonValue::Object(fields) => match fields.get(key) {
            Some(wefton_foundation::core_error::JsonValue::String(text)) => Some(text.clone()),
            _ => None,
        },
        _ => None,
    }
}

fn role_of(agent: &crate::agent_registry::AgentRecord) -> String {
    match &agent.role {
        wefton_policy_rules::rbac::AgentRole::Leader => "leader",
        wefton_policy_rules::rbac::AgentRole::Worker => "worker",
        wefton_policy_rules::rbac::AgentRole::Reviewer => "reviewer",
        wefton_policy_rules::rbac::AgentRole::Researcher => "researcher",
        wefton_policy_rules::rbac::AgentRole::Dispatcher => "dispatcher",
        wefton_policy_rules::rbac::AgentRole::Integrator => "integrator",
    }
    .to_string()
}

pub fn compute_stats(
    projects: &[wefton_state_ports::store::StoredRecord],
    agents: &[crate::agent_registry::AgentRecord],
    events: &[wefton_state_ports::audit::AuditRecord],
    audit_records: u64,
    project_id: Option<&str>,
) -> Result<crate::orch_stats::ActivityStats, wefton_foundation::core_error::WeftonError> {
    let mut ids: Vec<String> = Vec::new();
    let mut names: std::collections::BTreeMap<String, Option<String>> =
        std::collections::BTreeMap::new();
    for record in projects {
        if names.contains_key(&record.id) {
            continue;
        }
        ids.push(record.id.clone());
        let name = match record.fields.get("name") {
            Some(wefton_foundation::core_error::JsonValue::String(text)) => Some(text.clone()),
            _ => None,
        };
        names.insert(record.id.clone(), name);
    }
    let mut events_by_project: std::collections::BTreeMap<
        String,
        Vec<wefton_state_ports::audit::AuditRecord>,
    > = std::collections::BTreeMap::new();
    for event in events {
        let event_project = json_string(&event.data, "projectId");
        if let Some(event_project) = event_project {
            if !names.contains_key(&event_project) {
                ids.push(event_project.clone());
                names.insert(event_project.clone(), None);
            }
            events_by_project
                .entry(event_project)
                .or_default()
                .push(event.clone());
        }
    }
    if let Some(wanted) = project_id {
        if !ids.iter().any(|id| id == wanted) {
            let mut details = std::collections::BTreeMap::new();
            details.insert(
                "id".to_string(),
                wefton_foundation::core_error::JsonValue::String(wanted.to_string()),
            );
            return Err(wefton_foundation::core_error::wefton_error(
                wefton_foundation::core_error::ErrorCode::NotFound,
                "project not found",
                &details,
                &wefton_foundation::redact::held_value_registry(),
            ));
        }
        ids = vec![wanted.to_string()];
    }
    let mut project_stats: Vec<crate::orch_stats::ProjectStats> = Vec::new();
    for id in &ids {
        let project_agents: Vec<&crate::agent_registry::AgentRecord> = agents
            .iter()
            .filter(|agent| &agent.project_id == id)
            .collect();
        let mut roles: std::collections::BTreeMap<String, crate::orch_stats::RoleCounts> =
            std::collections::BTreeMap::new();
        let mut unresolved_messages: u64 = 0;
        let project_events = events_by_project.get(id);
        let empty_events: Vec<wefton_state_ports::audit::AuditRecord> = Vec::new();
        let project_events = project_events.unwrap_or(&empty_events);
        let by_id: std::collections::BTreeMap<String, &crate::agent_registry::AgentRecord> =
            project_agents
                .iter()
                .map(|agent| (agent.id.clone(), *agent))
                .collect();
        let bump =
            |roles: &mut std::collections::BTreeMap<String, crate::orch_stats::RoleCounts>,
             role: String,
             field: &str| {
                let entry = roles
                    .entry(role)
                    .or_insert_with(|| crate::orch_stats::RoleCounts {
                        agents_spawned: 0,
                        messages_sent: 0,
                        session_turns: 0,
                    });
                match field {
                    "spawned" => entry.agents_spawned += 1,
                    "messagesSent" => entry.messages_sent += 1,
                    _ => entry.session_turns += 1,
                }
            };
        for event in project_events {
            match event.action.as_str() {
                "agent.spawn" => {
                    let role = match json_string(&event.data, "agentId")
                        .and_then(|agent_id| by_id.get(&agent_id))
                    {
                        Some(known) => role_of(known),
                        None => json_string(&event.data, "role")
                            .unwrap_or_else(|| "unknown".to_string()),
                    };
                    bump(&mut roles, role, "spawned");
                }
                "session.turn" => {
                    let role = match json_string(&event.data, "agentId")
                        .and_then(|agent_id| by_id.get(&agent_id))
                    {
                        Some(known) => role_of(known),
                        None => json_string(&event.data, "role")
                            .unwrap_or_else(|| "unknown".to_string()),
                    };
                    bump(&mut roles, role, "sessionTurns");
                }
                "message.send" => {
                    let sender_id = json_string(&event.data, "from");
                    let receiver_id = json_string(&event.data, "to");
                    let sender = sender_id
                        .as_deref()
                        .and_then(|sender| by_id.get(sender))
                        .copied();
                    let receiver = receiver_id
                        .as_deref()
                        .and_then(|receiver| by_id.get(receiver))
                        .copied();
                    let role = match sender {
                        Some(known) => role_of(known),
                        None => json_string(&event.data, "role")
                            .unwrap_or_else(|| "unknown".to_string()),
                    };
                    bump(&mut roles, role, "messagesSent");
                    if sender.is_none() || receiver.is_none() {
                        unresolved_messages += 1;
                    }
                }
                _ => {}
            }
        }

        let totals = crate::orch_stats::RoleCounts {
            agents_spawned: roles.values().map(|counts| counts.agents_spawned).sum(),
            messages_sent: roles.values().map(|counts| counts.messages_sent).sum(),
            session_turns: roles.values().map(|counts| counts.session_turns).sum(),
        };
        project_stats.push(crate::orch_stats::ProjectStats {
            project_id: id.clone(),
            name: names.get(id).cloned().unwrap_or(None),
            agents: project_agents.len() as u64,
            unresolved_messages,
            roles,
            totals,
        });
    }
    let totals = crate::orch_stats::StatsTotals {
        projects: project_stats.len() as u64,
        agents_spawned: project_stats
            .iter()
            .map(|project| project.totals.agents_spawned)
            .sum(),
        messages_sent: project_stats
            .iter()
            .map(|project| project.totals.messages_sent)
            .sum(),
        session_turns: project_stats
            .iter()
            .map(|project| project.totals.session_turns)
            .sum(),
    };
    Ok(crate::orch_stats::ActivityStats {
        audit_records,
        not_recorded: Vec::new(),
        projects: project_stats,
        totals,
    })
}

pub fn format_stats_text(stats: &crate::orch_stats::ActivityStats) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!("Audit records read: {}", stats.audit_records));
    if stats.projects.is_empty() {
        lines.push("No projects in the data dir.".to_string());
    }
    for project in &stats.projects {
        let name = project.name.as_deref().unwrap_or("(unnamed)");
        lines.push(format!(
            "Project {} ({}): {} agents",
            name, project.project_id, project.agents
        ));
        for (role, counts) in &project.roles {
            lines.push(format!(
                "  {}: spawned {}, messages {}, turns {}",
                role, counts.agents_spawned, counts.messages_sent, counts.session_turns
            ));
        }
    }
    let totals = &stats.totals;
    lines.push(format!(
        "Totals: projects {}, spawned {}, messages {}, turns {}",
        totals.projects, totals.agents_spawned, totals.messages_sent, totals.session_turns
    ));
    lines.push(String::new());
    lines.join("\n")
}
