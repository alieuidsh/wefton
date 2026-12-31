#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskCategory {
    InstallPrerequisiteAssets,
    SharedExtraction,
    TemporaryData,
    CacheState,
    RetainedVersions,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BudgetProposal {
    pub runtime_id: String,
    pub mode: String,
    pub state: wefton_execution_ports::platform::ResourceWorkState,
    pub cpu_cores: Option<f64>,
    pub memory_bytes: Option<u64>,
    pub basis: String,
}

pub fn budget_proposals()
-> Result<Vec<crate::win_measure::BudgetProposal>, wefton_foundation::core_error::WeftonError> {
    Err(measurement_deferred())
}

pub fn observe_resources(
    _request: &wefton_execution_ports::platform::ResourceObservationRequest,
) -> Result<
    wefton_execution_ports::platform::ResourceObservation,
    wefton_foundation::core_error::WeftonError,
> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(
                "windows_resource_observation_not_in_first_release".into(),
            ),
        )]),
    })
}

pub fn measure_disk_categories(
    _request: &wefton_execution_ports::platform::ResourceObservationRequest,
) -> Result<Vec<(crate::win_measure::DiskCategory, u64)>, wefton_foundation::core_error::WeftonError>
{
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(
                "windows_disk_measurement_not_in_first_release".into(),
            ),
        )]),
    })
}

pub fn sample_period_ms() -> Result<u64, wefton_foundation::core_error::WeftonError> {
    Err(measurement_deferred())
}

pub fn steady_state_window_ms() -> Result<u64, wefton_foundation::core_error::WeftonError> {
    Err(measurement_deferred())
}

pub fn control_response_ms() -> Result<u64, wefton_foundation::core_error::WeftonError> {
    Err(measurement_deferred())
}

fn measurement_deferred() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(
                "windows_resource_observation_not_in_first_release".into(),
            ),
        )]),
    }
}
