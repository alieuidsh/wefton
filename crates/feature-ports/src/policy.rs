#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalDecision {
    pub decision: wefton_contracts::proto_vocab::ApprovalDecision,
    pub approval_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardDecision;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyPreset;

pub trait PolicyService: Send + Sync {
    fn approval(
        &self,
        _action: &str,
    ) -> Result<crate::policy::ApprovalDecision, wefton_foundation::core_error::WeftonError>;
    fn guard(
        &self,
        _action: &str,
    ) -> Result<crate::policy::GuardDecision, wefton_foundation::core_error::WeftonError>;
    fn presets(
        &self,
    ) -> Result<Vec<crate::policy::PolicyPreset>, wefton_foundation::core_error::WeftonError>;
    fn call_policy(
        &self,
        _preset_id: &str,
    ) -> Result<crate::policy::PolicyPreset, wefton_foundation::core_error::WeftonError>;
    fn request_approval(
        &self,
        _project_id: &str,
        _actor: &str,
        _action: &str,
        _scope: Option<&str>,
        _rationale: &str,
        _expires_in_ms: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn list_approvals(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn decide_approval(
        &self,
        _approval_id: &str,
        _principal: &str,
        _decision: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn effective_project_limits(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
}
