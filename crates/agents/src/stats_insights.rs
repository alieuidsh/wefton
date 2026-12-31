mod insights;

#[derive(Clone)]
pub struct StatsInsights {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
}

pub fn stats_insights(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
) -> crate::stats_insights::StatsInsights {
    crate::stats_insights::StatsInsights { _state: state }
}

pub fn stats_for(
    service: &crate::stats_insights::StatsInsights,
    project_id: Option<&str>,
) -> Result<crate::orch_stats::ActivityStats, wefton_foundation::core_error::WeftonError> {
    stats_for_impl(service, project_id)
}

pub fn stats_json(
    stats: &crate::orch_stats::ActivityStats,
) -> wefton_foundation::core_error::JsonValue {
    stats_json_impl(stats)
}

pub fn assert_insights_actor(
    service: &crate::stats_insights::StatsInsights,
    actor: &str,
    project_id: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    insights::assert_insights_actor(service, actor, project_id)
}

pub fn parse_group_by(
    value: &str,
) -> Result<Vec<crate::orch_insights::InsightsGroupBy>, wefton_foundation::core_error::WeftonError>
{
    insights::parse_group_by(value)
}

pub fn parse_min_sample(value: &str) -> Result<u64, wefton_foundation::core_error::WeftonError> {
    insights::parse_min_sample(value)
}

pub fn insights_for(
    service: &crate::stats_insights::StatsInsights,
    request: &crate::orch_insights::InsightsRequest,
) -> Result<crate::orch_insights::InsightsReport, wefton_foundation::core_error::WeftonError> {
    insights::insights_for(service, request)
}

use std::collections::BTreeMap;

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{StatePorts, StoredRecord};

const PROJECTS: &str = "projects";
const AGENTS: &str = "agents";
const TASKS: &str = "tasks";

fn error(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

fn error_reason(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    WeftonError {
        code,
        message: message.to_string(),
        details,
    }
}

fn usage_error(message: &str, reason: &str) -> WeftonError {
    error_reason(ErrorCode::InvalidInput, message, reason)
}

fn stored_field<'a>(record: &'a StoredRecord, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(JsonValue::String(text)) = record.fields.get(*key) {
            return Some(text);
        }
    }
    for nested in ["data", "envelope"] {
        if let Some(JsonValue::Object(data)) = record.fields.get(nested) {
            for key in keys {
                if let Some(JsonValue::String(text)) = data.get(*key) {
                    return Some(text);
                }
            }
        }
    }
    None
}

fn stored_number(record: &StoredRecord, keys: &[&str]) -> Option<f64> {
    for key in keys {
        match record.fields.get(*key) {
            Some(JsonValue::Number(JsonNumber::Signed(n))) => return Some(*n as f64),
            Some(JsonValue::Number(JsonNumber::Unsigned(n))) => return Some(*n as f64),
            Some(JsonValue::Number(JsonNumber::Float(n))) => return Some(*n),
            _ => {}
        }
    }
    None
}

fn project_of(record: &StoredRecord) -> &str {
    stored_field(record, &["project_id", "projectId"]).unwrap_or("")
}

fn event_project_id(event: &StoredRecord) -> Option<&str> {
    stored_field(event, &["projectId", "project_id"])
}

fn belongs_to(record: &StoredRecord, project_id: &str) -> bool {
    project_of(record) == project_id
}

fn read_audit(state: &dyn StatePorts) -> Result<Vec<StoredRecord>, WeftonError> {
    let records = state.audit().read_since(0, &mut |_| {})?;
    Ok(records
        .iter()
        .map(|record| {
            let seconds = record
                .ts
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs())
                .unwrap_or(0);
            let mut fields = BTreeMap::new();
            fields.insert("action".to_string(), text(&record.action));
            fields.insert("actor".to_string(), text(&record.actor));
            fields.insert("scope".to_string(), record.scope.clone());
            fields.insert("data".to_string(), record.data.clone());
            fields.insert("ts".to_string(), num(seconds));
            StoredRecord {
                id: format!("audit_{}", record.seq),
                version: 1,
                fields,
            }
        })
        .collect())
}

fn num(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn object(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn bump(roles: &mut BTreeMap<String, crate::orch_stats::RoleCounts>, role: &str, field: u8) {
    let entry = roles
        .entry(role.to_string())
        .or_insert(crate::orch_stats::RoleCounts {
            agents_spawned: 0,
            messages_sent: 0,
            session_turns: 0,
        });
    match field {
        0 => entry.agents_spawned += 1,
        1 => entry.messages_sent += 1,
        _ => entry.session_turns += 1,
    }
}

struct ProjectAcc {
    name: Option<String>,
    agents: u64,
    unresolved: u64,
    roles: BTreeMap<String, crate::orch_stats::RoleCounts>,
}

fn stats_for_impl(
    service: &crate::stats_insights::StatsInsights,
    project_id: Option<&str>,
) -> Result<crate::orch_stats::ActivityStats, wefton_foundation::core_error::WeftonError> {
    let state: &dyn StatePorts = &*service._state;
    let events = read_audit(state)?;
    let audit_records = events.len() as u64;

    let store = state.store();
    let projects = store.list(PROJECTS, &|_| true)?;
    let mut ids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    match project_id {
        Some(wanted) => {
            ids.insert(wanted.to_string());
        }
        None => {
            ids.extend(projects.iter().map(|project| project.id.clone()));
            ids.extend(
                events
                    .iter()
                    .filter_map(event_project_id)
                    .map(str::to_string),
            );
        }
    }

    let mut accs: BTreeMap<String, ProjectAcc> = BTreeMap::new();
    let mut rosters: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for pid in &ids {
        let mut name = None;
        let mut found = false;
        let mut roster = BTreeMap::new();
        if let Some(record) = projects.iter().find(|record| record.id == *pid) {
            found = true;
            name = stored_field(record, &["name"]).map(str::to_string);
        }
        for agent in store.list(AGENTS, &|agent| belongs_to(agent, pid))? {
            let role = stored_field(&agent, &["role"]).unwrap_or("unknown");
            roster.insert(agent.id.clone(), role.to_string());
        }
        let mentioned = events
            .iter()
            .any(|event| event_project_id(event) == Some(pid.as_str()));
        if !found && !mentioned {
            return Err(error(ErrorCode::NotFound, "project not found"));
        }
        accs.insert(
            pid.clone(),
            ProjectAcc {
                name,
                agents: roster.len() as u64,
                unresolved: 0,
                roles: BTreeMap::new(),
            },
        );
        rosters.insert(pid.clone(), roster);
    }
    let no_roster = BTreeMap::new();
    for event in &events {
        let action = stored_field(event, &["action"]).unwrap_or("");
        let pid = event_project_id(event).unwrap_or("");
        let Some(acc) = accs.get_mut(pid) else {
            continue;
        };
        let roster = rosters.get(pid).unwrap_or(&no_roster);
        match action {
            "agent.spawn" => {
                let agent_id = stored_field(event, &["agentId", "agent_id"]).unwrap_or("");
                let role = roster
                    .get(agent_id)
                    .cloned()
                    .or_else(|| stored_field(event, &["role"]).map(str::to_string))
                    .unwrap_or_else(|| "unknown".to_string());
                bump(&mut acc.roles, &role, 0);
            }
            "message.send" => {
                let from = stored_field(event, &["from"]).unwrap_or("");
                let to = stored_field(event, &["to"]).unwrap_or("");
                let role = roster
                    .get(from)
                    .cloned()
                    .unwrap_or_else(|| "unknown".to_string());
                bump(&mut acc.roles, &role, 1);
                if !roster.contains_key(from) || !roster.contains_key(to) {
                    acc.unresolved += 1;
                }
            }
            "session.turn" => {
                let agent_id = stored_field(event, &["agentId", "agent_id"]).unwrap_or("");
                let role = roster
                    .get(agent_id)
                    .cloned()
                    .or_else(|| stored_field(event, &["role"]).map(str::to_string))
                    .unwrap_or_else(|| "unknown".to_string());
                bump(&mut acc.roles, &role, 2);
            }
            _ => {}
        }
    }

    let mut project_stats = Vec::new();
    let (mut total_spawned, mut total_messages, mut total_turns) = (0u64, 0u64, 0u64);
    for (pid, acc) in accs {
        let (mut spawned, mut messages, mut turns) = (0u64, 0u64, 0u64);
        for counts in acc.roles.values() {
            spawned += counts.agents_spawned;
            messages += counts.messages_sent;
            turns += counts.session_turns;
        }
        total_spawned += spawned;
        total_messages += messages;
        total_turns += turns;
        project_stats.push(crate::orch_stats::ProjectStats {
            project_id: pid,
            name: acc.name,
            agents: acc.agents,
            unresolved_messages: acc.unresolved,
            roles: acc.roles,
            totals: crate::orch_stats::RoleCounts {
                agents_spawned: spawned,
                messages_sent: messages,
                session_turns: turns,
            },
        });
    }
    Ok(crate::orch_stats::ActivityStats {
        audit_records,
        not_recorded: Vec::new(),
        projects: project_stats.clone(),
        totals: crate::orch_stats::StatsTotals {
            projects: project_stats.len() as u64,
            agents_spawned: total_spawned,
            messages_sent: total_messages,
            session_turns: total_turns,
        },
    })
}

fn stats_json_impl(
    stats: &crate::orch_stats::ActivityStats,
) -> wefton_foundation::core_error::JsonValue {
    let mut projects = Vec::new();
    for project in &stats.projects {
        let mut roles = BTreeMap::new();
        for (role, counts) in &project.roles {
            roles.insert(
                role.clone(),
                object(vec![
                    ("agents_spawned", num(counts.agents_spawned)),
                    ("messages_sent", num(counts.messages_sent)),
                    ("session_turns", num(counts.session_turns)),
                ]),
            );
        }
        projects.push(object(vec![
            ("project_id", text(&project.project_id)),
            (
                "name",
                project
                    .name
                    .as_ref()
                    .map(|name| text(name))
                    .unwrap_or(JsonValue::Null),
            ),
            ("agents", num(project.agents)),
            ("unresolved_messages", num(project.unresolved_messages)),
            ("roles", JsonValue::Object(roles)),
            (
                "totals",
                object(vec![
                    ("agents_spawned", num(project.totals.agents_spawned)),
                    ("messages_sent", num(project.totals.messages_sent)),
                    ("session_turns", num(project.totals.session_turns)),
                ]),
            ),
        ]));
    }
    object(vec![
        ("audit_records", num(stats.audit_records)),
        (
            "not_recorded",
            JsonValue::Array(stats.not_recorded.iter().map(|item| text(item)).collect()),
        ),
        ("projects", JsonValue::Array(projects)),
        (
            "totals",
            object(vec![
                ("projects", num(stats.totals.projects)),
                ("agents_spawned", num(stats.totals.agents_spawned)),
                ("messages_sent", num(stats.totals.messages_sent)),
                ("session_turns", num(stats.totals.session_turns)),
            ]),
        ),
    ])
}
