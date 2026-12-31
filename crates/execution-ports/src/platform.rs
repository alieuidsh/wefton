#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourceWorkState {
    NoActiveOrPendingWork,
    QuiescentOpenCliSession,
    ActiveAgentRun,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourceObservationStatus {
    Recorded,
    NotMeasured,
    Pending,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceObservationRequest {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: wefton_contracts::platform_records::PlatformScope,
    pub reason_code: String,
    pub runtime_id: String,
    pub mode: String,
    pub tree_ids: Vec<String>,
    pub sample_period_ms: u64,
    pub window_ms: u64,
    pub deadline: wefton_contracts::platform_records::PlatformDeadline,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResourceObservation {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: wefton_contracts::platform_records::PlatformScope,
    pub reason_code: String,
    pub measurement_id: String,
    pub state: crate::platform::ResourceWorkState,
    pub os_version_full: String,
    pub hardware: String,
    pub runtime_id: String,
    pub mode: String,
    pub version_identity: String,
    pub tree_ids: Vec<String>,
    pub concurrency: u64,
    pub baseline_ref: String,
    pub sample_period_ms: u64,
    pub window_ms: u64,
    pub cpu_unit: String,
    pub cpu_samples: Vec<f64>,
    pub working_set_bytes: u64,
    pub private_bytes: u64,
    pub startup_peak_bytes: u64,
    pub disk_categories: std::collections::BTreeMap<String, u64>,
    pub budget_proposal_ref: Option<String>,
    pub evidence_ref: String,
    pub status: crate::platform::ResourceObservationStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationPlanRequest {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: wefton_contracts::platform_records::PlatformScope,
    pub reason_code: String,
    pub operation_id: String,
    pub requester_identity: String,
    pub deadline: wefton_contracts::platform_records::PlatformDeadline,
    pub registration_id: String,
    pub install_record_id: String,
    pub kind: wefton_contracts::platform_recovery_records::RegistrationKind,
    pub os_object_identity: String,
    pub owner_user_or_service_account: String,
    pub executable_identity: String,
    pub argv_template_ref: String,
    pub working_directory_identity: String,
    pub active_install_pointer_ref: String,
    pub restart_policy_ref: String,
    pub relaunch_attempt_ledger_ref: String,
    pub relaunch_accounting: wefton_contracts::platform_recovery_records::RelaunchAccounting,
    pub desired_enabled: bool,
    pub confirmed_choice_revision: u64,
    pub privilege_requirement: String,
    pub setup_resume: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationApplyRequest {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: wefton_contracts::platform_records::PlatformScope,
    pub reason_code: String,
    pub operation_id: String,
    pub requester_identity: String,
    pub deadline: wefton_contracts::platform_records::PlatformDeadline,
    pub registration_id: String,
    pub install_record_id: String,
    pub expected_record_revision: u64,
    pub kind: wefton_contracts::platform_recovery_records::RegistrationKind,
    pub os_object_identity: String,
    pub owner_user_or_service_account: String,
    pub created_by_wefton: bool,
    pub executable_identity: String,
    pub argv_template_ref: String,
    pub working_directory_identity: String,
    pub active_install_pointer_ref: String,
    pub restart_policy_ref: String,
    pub relaunch_attempt_ledger_ref: String,
    pub relaunch_accounting: wefton_contracts::platform_recovery_records::RelaunchAccounting,
    pub desired_enabled: bool,
    pub confirmed_choice_revision: u64,
    pub content_identity: String,
    pub setup_resume: bool,
    pub privilege_requirement: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationDisableRequest {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: wefton_contracts::platform_records::PlatformScope,
    pub reason_code: String,
    pub operation_id: String,
    pub requester_identity: String,
    pub deadline: wefton_contracts::platform_records::PlatformDeadline,
    pub registration_id: String,
    pub install_record_id: String,
    pub expected_record_revision: u64,
    pub kind: wefton_contracts::platform_recovery_records::RegistrationKind,
    pub os_object_identity: String,
    pub owner_user_or_service_account: String,
    pub executable_identity: String,
    pub active_install_pointer_ref: String,
    pub desired_enabled: bool,
    pub confirmed_choice_revision: u64,
    pub content_identity: String,
    pub setup_resume: bool,
    pub privilege_requirement: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationRemoveRequest {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: wefton_contracts::platform_records::PlatformScope,
    pub reason_code: String,
    pub operation_id: String,
    pub requester_identity: String,
    pub deadline: wefton_contracts::platform_records::PlatformDeadline,
    pub registration_id: String,
    pub install_record_id: String,
    pub expected_record_revision: u64,
    pub kind: wefton_contracts::platform_recovery_records::RegistrationKind,
    pub os_object_identity: String,
    pub owner_user_or_service_account: String,
    pub executable_identity: String,
    pub active_install_pointer_ref: String,
    pub desired_enabled: bool,
    pub confirmed_choice_revision: u64,
    pub content_identity: String,
    pub setup_resume: bool,
    pub privilege_requirement: String,
    pub relaunch_attempt_ledger_ref: String,
}

pub trait RegistrationPort: Send + Sync {
    fn plan(
        &self,
        _request: &crate::platform::RegistrationPlanRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn apply(
        &self,
        _request: &crate::platform::RegistrationApplyRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn disable(
        &self,
        _request: &crate::platform::RegistrationDisableRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn remove(
        &self,
        _request: &crate::platform::RegistrationRemoveRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    >;
}

pub struct HostFacts {
    pub platform: String,
    pub environment: wefton_contracts::child_env::ChildEnvironment,
    pub working_folder: std::path::PathBuf,
}

pub trait SetupWindowPort: Send + Sync {
    fn running_window(&self) -> Result<bool, wefton_foundation::core_error::WeftonError>;
    fn activate_window(&self) -> Result<(), wefton_foundation::core_error::WeftonError>;
}
