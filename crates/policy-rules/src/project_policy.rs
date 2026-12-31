#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxFileSource {
    ExplicitFile,
    SetupRecord,
    WorkingFolder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectPolicyChange {
    pub checks_supplied: bool,
    pub sandbox_supplied: bool,
    pub actor: Option<String>,
    pub sandbox_source: Option<crate::project_policy::SandboxFileSource>,
    pub recorded_data_dir: Option<String>,
    pub effective_data_dir: String,
    /// The project's live leader agent id (live lease holder), if known.
    pub leader_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectPolicyDecision {
    Allowed,
    HumanRequired,
    Forbidden,
}

pub fn validate_project_policy_change(
    change: &crate::project_policy::ProjectPolicyChange,
) -> crate::project_policy::ProjectPolicyDecision {
    if !human_actor_required(change) {
        return ProjectPolicyDecision::Allowed;
    }
    match change.actor.as_deref() {
        Some(actor)
            if crate::lead::may_lead(&crate::lead::LeadProof {
                actor,
                leader_id: change.leader_id.as_deref(),
            }) =>
        {
            ProjectPolicyDecision::Allowed
        }
        Some(_) => ProjectPolicyDecision::Forbidden,
        None if !change.checks_supplied && sandbox_human_gate_waived(change) => {
            ProjectPolicyDecision::Allowed
        }
        None => ProjectPolicyDecision::HumanRequired,
    }
}

pub fn human_actor_required(change: &crate::project_policy::ProjectPolicyChange) -> bool {
    change.checks_supplied || change.sandbox_supplied
}

pub fn sandbox_human_gate_waived(change: &crate::project_policy::ProjectPolicyChange) -> bool {
    matches!(
        change.sandbox_source,
        Some(SandboxFileSource::SetupRecord | SandboxFileSource::WorkingFolder)
    )
}
