use std::time::UNIX_EPOCH;

use wefton_agents::agent_predicates::{is_leader_agent_record, is_live_agent};
use wefton_agents::agent_registry::{
    AgentRecord, AgentStatus, ModelSelection, ModelSelectionSource,
};
use wefton_policy_rules::rbac::AgentRole;

fn fixture_agent(role: AgentRole, status: AgentStatus, id: &str) -> AgentRecord {
    AgentRecord {
        id: id.to_string(),
        project_id: "proj_a".to_string(),
        name: None,
        role,
        runtime_plugin_id: "cursor.cursor".to_string(),
        model_id: None,
        model_selection: ModelSelection {
            model: ModelSelectionSource::Route,
            effort: ModelSelectionSource::Route,
        },
        effort: None,
        parent_agent_id: None,
        spawned_by_agent_id: None,
        permissions: Vec::new(),
        worktree: None,
        worktree_of: None,
        purpose: None,
        options: None,
        refs: Vec::new(),
        status,
        created_at: UNIX_EPOCH,
        current_turn: None,
        retired_at: None,
        retired_by: None,
    }
}

#[test]
fn edge_live_idle() {
    let agent = fixture_agent(AgentRole::Worker, AgentStatus::Idle, "agent_w");
    assert!(is_live_agent(&agent));
}

#[test]
fn edge_live_busy() {
    let agent = fixture_agent(AgentRole::Worker, AgentStatus::Busy, "agent_w");
    assert!(is_live_agent(&agent));
}

#[test]
fn edge_live_retired() {
    let agent = fixture_agent(AgentRole::Worker, AgentStatus::Retired, "agent_w");
    assert!(!is_live_agent(&agent));
}

#[test]
fn edge_leader_role() {
    let agent = fixture_agent(AgentRole::Leader, AgentStatus::Idle, "agent_w");
    assert!(is_leader_agent_record(&agent));
}

#[test]
fn edge_leader_worker() {
    let agent = fixture_agent(AgentRole::Worker, AgentStatus::Idle, "agent_w");
    assert!(!is_leader_agent_record(&agent));
}

#[test]
fn edge_leader_reviewer() {
    let agent = fixture_agent(AgentRole::Reviewer, AgentStatus::Idle, "agent_w");
    assert!(!is_leader_agent_record(&agent));
}
