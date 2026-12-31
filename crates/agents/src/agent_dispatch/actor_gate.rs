use wefton_foundation::core_error::JsonValue;
use wefton_policy_rules::rbac::{self, AgentRole};

pub(crate) fn granted_agent(
    registry: &crate::agent_registry::AgentRegistry,
    actor: &str,
    action: &str,
) -> Option<crate::agent_registry::AgentRecord> {
    let id = rbac::agent_id_of(actor)?;
    let agent = crate::agent_registry::get_agent(registry, &id).ok()?;
    (agent.id == id
        && agent.status != crate::agent_registry::AgentStatus::Retired
        && rbac::can(actor, action, Some(agent.role.clone())))
    .then_some(agent)
}

pub(super) fn record_admits(
    record: Option<&JsonValue>,
    actor: &str,
    action: &str,
    project_id: &str,
) -> bool {
    // The person arm; agents are admitted by the role arms below, which
    // already grant the leader. No live holder is known here, so this
    // answers exactly the person question through may_lead.
    if wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
        actor,
        leader_id: None,
    }) {
        return true;
    }
    if rbac::agent_id_of(actor).is_none() {
        return false;
    }
    let Some(JsonValue::Object(fields)) = record else {
        return false;
    };
    let text = |key: &str| match fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    let role = match text("role") {
        Some("leader") => AgentRole::Leader,
        Some("worker") => AgentRole::Worker,
        Some("reviewer") => AgentRole::Reviewer,
        _ => return false,
    };
    text("projectId") == Some(project_id)
        && text("status") != Some("RETIRED")
        && rbac::can(actor, action, Some(role))
}
