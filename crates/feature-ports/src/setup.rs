#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupScreen {
    Welcome,
    Agents,
    Environment,
    Skills,
    Login,
    Defaults,
    Setting,
    Review,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupChoice;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallationRecord {
    pub install_root: std::path::PathBuf,
    pub data_dir: std::path::PathBuf,
    pub launch_helper_dir: Option<std::path::PathBuf>,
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
    pub setup_resume: bool,
    pub privilege_requirement: String,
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
    pub executable_identity: String,
    pub created_by_wefton: bool,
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

pub trait SetupService: Send + Sync {
    fn confirmed_setup(
        &self,
    ) -> Result<crate::setup::SetupChoice, wefton_foundation::core_error::WeftonError>;
    fn startup_choices(
        &self,
    ) -> Result<Vec<crate::setup::SetupChoice>, wefton_foundation::core_error::WeftonError>;
    fn installation_records(
        &self,
    ) -> Result<Vec<crate::setup::InstallationRecord>, wefton_foundation::core_error::WeftonError>;
    fn registration_inventory(
        &self,
    ) -> Result<
        Vec<wefton_contracts::platform_recovery_records::RegistrationInventoryRecord>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn plan(
        &self,
        _request: &crate::setup::RegistrationPlanRequest,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn apply(
        &self,
        _request: &crate::setup::RegistrationApplyRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn disable(
        &self,
        _request: &crate::setup::RegistrationDisableRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn remove(
        &self,
        _request: &crate::setup::RegistrationRemoveRequest,
        _claim: &wefton_contracts::platform_tree_records::LifecycleClaim,
    ) -> Result<
        wefton_contracts::platform_recovery_records::RegistrationResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn read_setup_sandbox(
        &self,
        _data_dir: Option<&std::path::Path>,
        _cwd: &std::path::Path,
        _explicit: Option<&str>,
    ) -> Result<
        Option<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    >;
}
