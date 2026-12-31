pub fn is_live_agent(agent: &crate::agent_registry::AgentRecord) -> bool {
    matches!(
        agent.status,
        crate::agent_registry::AgentStatus::Idle | crate::agent_registry::AgentStatus::Busy
    )
}

pub fn is_leader_agent_record(agent: &crate::agent_registry::AgentRecord) -> bool {
    agent.role == wefton_policy_rules::rbac::AgentRole::Leader
}
