mod session_run;

const HUMAN_PREFIX: &str = "human:";
const AGENT_PREFIX: &str = "agent:";

pub const SESSION_RUN_ACTION: &str = "session.run";

const LEADER_GRANTS: [&str; 18] = [
    "task.create",
    "task.delegate",
    "task.assign",
    "task.verify",
    "agent.spawn",
    "agent.retire",
    "agent.refs.set",
    "leadership.transfer",
    "approval.request",
    "message.send",
    "message.withdraw",
    "runner.run",
    "runner.read",
    "budget.read",
    "session.stop",
    "policy.limits.set",
    "task.close",
    SESSION_RUN_ACTION,
];
const WORKER_GRANTS: [&str; 6] = [
    "task.report",
    "message.send",
    "message.withdraw",
    "approval.request",
    "budget.read",
    "session.stop",
];
const REVIEWER_GRANTS: [&str; 6] = [
    "task.verify",
    "message.send",
    "message.withdraw",
    "approval.request",
    "budget.read",
    "session.stop",
];

const DISPATCHER_GRANTS: [&str; 6] = [
    "task.assign",
    "message.send",
    "message.withdraw",
    "approval.request",
    "budget.read",
    "session.stop",
];

const INTEGRATOR_GRANTS: [&str; 5] = [
    "message.send",
    "message.withdraw",
    "approval.request",
    "budget.read",
    "session.stop",
];

fn role_grants(role: &AgentRole) -> &'static [&'static str] {
    match role {
        AgentRole::Leader => &LEADER_GRANTS,
        AgentRole::Worker | AgentRole::Researcher => &WORKER_GRANTS,
        AgentRole::Dispatcher => &DISPATCHER_GRANTS,
        AgentRole::Integrator => &INTEGRATOR_GRANTS,
        AgentRole::Reviewer => &REVIEWER_GRANTS,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentRole {
    Leader,
    Worker,
    Reviewer,
    Researcher,
    Dispatcher,
    Integrator,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    Human(String),
    Agent(String),
    Invalid,
}

pub fn parse_principal(principal: &str) -> crate::rbac::Principal {
    let named = |rest: &str| (!rest.trim().is_empty()).then(|| rest.to_string());
    if let Some(name) = principal.strip_prefix(HUMAN_PREFIX).and_then(named) {
        Principal::Human(name)
    } else if let Some(id) = principal.strip_prefix(AGENT_PREFIX).and_then(named) {
        Principal::Agent(id)
    } else {
        Principal::Invalid
    }
}

pub fn is_human_principal(principal: &str) -> bool {
    matches!(parse_principal(principal), Principal::Human(_))
}

pub fn agent_id_of(principal: &str) -> Option<String> {
    match parse_principal(principal) {
        Principal::Agent(id) => Some(id),
        _ => None,
    }
}

pub fn roles() -> Vec<crate::rbac::AgentRole> {
    vec![
        AgentRole::Leader,
        AgentRole::Worker,
        AgentRole::Reviewer,
        AgentRole::Researcher,
        AgentRole::Dispatcher,
        AgentRole::Integrator,
    ]
}

pub fn permissions(role: crate::rbac::AgentRole) -> Vec<String> {
    role_grants(&role)
        .iter()
        .filter(|a| **a != SESSION_RUN_ACTION)
        .map(|a| (*a).to_string())
        .collect()
}

pub fn can(principal: &str, action: &str, role: Option<crate::rbac::AgentRole>) -> bool {
    match parse_principal(principal) {
        Principal::Human(_) => true,
        Principal::Agent(_) => {
            role.is_some_and(|r| action != SESSION_RUN_ACTION && role_grants(&r).contains(&action))
        }
        Principal::Invalid => false,
    }
}

// AUTH-01: the caller's process binding. `bound_agent_id` is the agent id the
// trusted construction site resolved for this calling process (never the
// caller-typed actor string); `role` is that agent's registered live role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorityContext {
    pub bound_agent_id: String,
    pub role: Option<AgentRole>,
}

// AUTH-01: top-authority check for the five leader-gated actions. Passes only
// when the claimed actor names the bound agent id and the bound role is
// leader. Human principals never pass here; the legacy human path stays in
// the approval-store gate until AUTH-07.
pub fn is_top_authority(ctx: &crate::rbac::AuthorityContext, actor: &str) -> bool {
    match parse_principal(actor) {
        Principal::Agent(id) => {
            id == ctx.bound_agent_id && matches!(ctx.role, Some(AgentRole::Leader))
        }
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectRuleInput {
    pub principal: crate::rbac::Principal,
    pub operation: String,
    pub role: Option<crate::rbac::AgentRole>,
    pub grants: Vec<String>,
    pub project_matches: bool,
    pub object_matches: bool,
    pub agent_live: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectRuleResult {
    Grant,
    Refuse(String),
}

pub fn evaluate_effect(_input: &crate::rbac::EffectRuleInput) -> crate::rbac::EffectRuleResult {
    session_run::evaluate(_input)
}

pub fn session_run_role_granted(role: &AgentRole, override_actions: Option<&[String]>) -> bool {
    session_run::role_granted(role, override_actions)
}
