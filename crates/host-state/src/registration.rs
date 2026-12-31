#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostRegistrationWriter;

impl wefton_execution_ports::platform::RegistrationPort for HostRegistrationWriter {
    fn plan(
        &self,
        request: &wefton_execution_ports::platform::RegistrationPlanRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        plan_registration(request)
    }
    fn apply(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationApplyRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(registration_unavailable())
    }
    fn disable(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationDisableRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(registration_unavailable())
    }
    fn remove(
        &self,
        _request: &wefton_execution_ports::platform::RegistrationRemoveRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(registration_unavailable())
    }
}

pub fn plan_registration(
    _request: &wefton_execution_ports::platform::RegistrationPlanRequest,
) -> Result<
    wefton_contracts::platform_recovery_records::RegistrationResult,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: [(
            "reason".into(),
            JsonValue::String("registration_plan_not_in_first_release".into()),
        )]
        .into_iter()
        .collect(),
    })
}

fn registration_unavailable() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "startup registration is unavailable".to_string(),
        details: Default::default(),
    }
}
