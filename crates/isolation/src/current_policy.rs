use wefton_contracts::platform_policy_records::EffectivePolicy;
use wefton_contracts::platform_records::PlatformScope;
use wefton_foundation::core_error::WeftonError;

pub trait CurrentPolicy: Send + Sync {
    fn current(
        &self,
        scope: &PlatformScope,
        launch: &wefton_execution_ports::transport::LaunchScope,
    ) -> Result<EffectivePolicy, WeftonError>;
    fn current_retained(
        &self,
        _scope: &PlatformScope,
        _launch: &wefton_execution_ports::transport::LaunchScope,
        _owner: &dyn wefton_feature_ports::isolation::RetainedLaunchOwner,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<EffectivePolicy, WeftonError> {
        Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "retained policy unavailable".into(),
            details: Default::default(),
        })
    }
    fn verify_retained_version(
        &self,
        _scope: &PlatformScope,
        _launch: &wefton_execution_ports::transport::LaunchScope,
        _owner: &dyn wefton_feature_ports::isolation::RetainedLaunchOwner,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
        _version: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
        _lease: &wefton_contracts::platform_policy_records::InstallationLease,
    ) -> Result<(), WeftonError> {
        Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "retained version unavailable".into(),
            details: Default::default(),
        })
    }
}
