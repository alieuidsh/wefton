#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateChannelPolicy {
    Auto,
    Notify,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavedPolicySource {
    ExplicitChannel,
    ProjectLimit,
    BillingDefault,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativePolicyOperation {
    Check,
    Update,
    Verify,
    Switch,
    PolicySet,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativePolicyActor {
    Human,
    CurrentLeader,
    OtherAgent,
    InternalAuto,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedPolicyInput {
    pub explicit_choice: Option<crate::native_policy::UpdateChannelPolicy>,
    pub project_choice: Option<crate::native_policy::UpdateChannelPolicy>,
    pub subscription_billed: bool,
    pub actor: String,
    pub actor_bound_to_session: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSavedPolicy {
    pub choice: crate::native_policy::UpdateChannelPolicy,
    pub source: crate::native_policy::SavedPolicySource,
}

pub fn resolve_saved_policy(
    input: &crate::native_policy::SavedPolicyInput,
) -> crate::native_policy::ResolvedSavedPolicy {
    let (choice, source) = match (&input.explicit_choice, &input.project_choice) {
        (Some(explicit), _) => (copy(explicit), SavedPolicySource::ExplicitChannel),
        (None, Some(project)) => (copy(project), SavedPolicySource::ProjectLimit),
        (None, None) => (
            billing_default(input.subscription_billed),
            SavedPolicySource::BillingDefault,
        ),
    };
    ResolvedSavedPolicy { choice, source }
}

pub fn billing_default_only_unset(
    explicit_choice: Option<crate::native_policy::UpdateChannelPolicy>,
    project_choice: Option<crate::native_policy::UpdateChannelPolicy>,
    subscription_billed: bool,
) -> Option<crate::native_policy::UpdateChannelPolicy> {
    match (explicit_choice, project_choice) {
        (None, None) => Some(billing_default(subscription_billed)),
        _ => None,
    }
}

pub fn actor_eligible(
    operation: crate::native_policy::NativePolicyOperation,
    actor: crate::native_policy::NativePolicyActor,
    effective: crate::native_policy::UpdateChannelPolicy,
    actor_bound_to_session: bool,
    sessions_running: bool,
) -> bool {
    use NativePolicyActor as A;
    use NativePolicyOperation as Op;
    let auto = matches!(effective, UpdateChannelPolicy::Auto);
    match (operation, actor) {
        (_, A::Human) => actor_bound_to_session,
        (Op::Check, _) => true,
        (Op::Update | Op::Verify, A::CurrentLeader) => true,
        (Op::Update | Op::Verify, A::InternalAuto) => auto,

        (Op::Switch, A::CurrentLeader) => !matches!(effective, UpdateChannelPolicy::Notify),
        (Op::Switch, A::InternalAuto) => auto && !sessions_running,
        (Op::PolicySet, _) | (_, A::OtherAgent) => false,
    }
}

pub fn human_actor_eligible(actor: &str, actor_bound_to_session: bool) -> bool {
    // The person arm of native policy; agent eligibility is decided by the
    // caller through may_lead with the live holder. No holder is known here,
    // so this answers exactly the person question through may_lead.
    crate::lead::may_lead(&crate::lead::LeadProof {
        actor,
        leader_id: None,
    }) && actor_bound_to_session
}

fn billing_default(subscription_billed: bool) -> UpdateChannelPolicy {
    if subscription_billed {
        UpdateChannelPolicy::Auto
    } else {
        UpdateChannelPolicy::Notify
    }
}

fn copy(policy: &UpdateChannelPolicy) -> UpdateChannelPolicy {
    match policy {
        UpdateChannelPolicy::Auto => UpdateChannelPolicy::Auto,
        UpdateChannelPolicy::Notify => UpdateChannelPolicy::Notify,
        UpdateChannelPolicy::Manual => UpdateChannelPolicy::Manual,
    }
}
