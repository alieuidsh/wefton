pub type AuthorizedLaunch = wefton_contracts::platform_policy_records::PolicyDecisionResult;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountPlan;

pub type EgressPlan = wefton_contracts::platform_policy_records::NetworkPolicy;

pub trait IsolationService: Send + Sync {
    fn authorize_launch(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> Result<crate::isolation::AuthorizedLaunch, wefton_foundation::core_error::WeftonError>;
    fn authorize_launch_retained(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
        _owner: &dyn RetainedLaunchOwner,
    ) -> Result<AuthorizedLaunch, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "retained launch authorization unavailable".into(),
            details: Default::default(),
        })
    }
    fn prepare_mount(
        &self,
        _plan: &crate::isolation::MountPlan,
    ) -> Result<crate::isolation::MountPlan, wefton_foundation::core_error::WeftonError>;
    fn credential_context(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::UsageLaunchContext,
        wefton_foundation::core_error::WeftonError,
    >;
    fn egress_plan(
        &self,
        _project_id: &str,
    ) -> Result<crate::isolation::EgressPlan, wefton_foundation::core_error::WeftonError>;
    fn launch_context(
        &self,
        _project_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::UsageLaunchContext,
        wefton_foundation::core_error::WeftonError,
    >;
}

pub trait LaunchAuthorization: Send + Sync {
    fn authorize(
        &self,
        _policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
    ) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn authorize_scoped(
        &self,
        _policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
        _scope: &wefton_contracts::launch_scope::LaunchScope,
    ) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "scoped launch authorization unavailable".into(),
            details: Default::default(),
        })
    }
    fn authorize_retained(
        &self,
        _policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
        _scope: &wefton_contracts::launch_scope::LaunchScope,
        _owner: &dyn RetainedLaunchOwner,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "retained launch authorization unavailable".into(),
            details: Default::default(),
        })
    }
    fn authorize_recovery(
        &self,
        _request: &wefton_contracts::platform_policy_records::RecoveryPolicyRequest,
    ) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        wefton_foundation::core_error::WeftonError,
    >;
}

pub use wefton_contracts::retained_launch::RetainedLaunchOwner;
