#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInAccess {
    None,
    DesignatedStore,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WrapperChoice {
    Direct,
    Wrapper,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptInputRoute {
    Stdin,
    RpcTurnParameter,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchProfile {
    pub runtime_id: String,
    pub mode: String,
    pub executable_template: String,
    pub argv_template: Vec<String>,
    pub cwd_alias: crate::win_paths::LogicalAlias,
    pub state_dir_ref: String,
    pub sign_in_access: crate::win_profile::SignInAccess,
    pub extra_read_roots: Vec<String>,
    pub extra_write_roots: Vec<String>,
    pub enumerate_paths: Vec<String>,
    pub env_fixes: std::collections::BTreeMap<String, String>,
    pub wrapper_choice: crate::win_profile::WrapperChoice,
    pub nested_sandbox: crate::win_sandbox_posture::NestedSandboxPosture,
    pub prompt_input_route: crate::win_profile::PromptInputRoute,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParameterizedLaunch;

pub fn load_launch_profiles()
-> Result<Vec<crate::win_profile::LaunchProfile>, wefton_foundation::core_error::WeftonError> {
    todo!("S15a1:spec-windows-isolation.md:332")
}

pub fn launch_profile(
    _runtime_id: &str,
    _mode: &str,
) -> Result<crate::win_profile::LaunchProfile, wefton_foundation::core_error::WeftonError> {
    todo!("S15a1:spec-windows-isolation.md:332")
}

pub fn parameterize(
    _profile: &crate::win_profile::LaunchProfile,
    _policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
    _version: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
) -> Result<crate::win_profile::ParameterizedLaunch, wefton_foundation::core_error::WeftonError> {
    todo!("S15a1:spec-windows-isolation.md:332")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsLaunchAuthorization;

impl wefton_feature_ports::isolation::LaunchAuthorization for WindowsLaunchAuthorization {
    fn authorize(
        &self,
        _policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
    ) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        todo!("S15a1:spec-windows-isolation.md:332")
    }
    fn authorize_recovery(
        &self,
        _request: &wefton_contracts::platform_policy_records::RecoveryPolicyRequest,
    ) -> Result<
        wefton_contracts::platform_policy_records::PolicyDecisionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        todo!("S15a1:spec-windows-isolation.md:332")
    }
}
