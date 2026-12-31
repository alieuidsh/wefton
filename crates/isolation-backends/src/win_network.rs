#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WfpPosture {
    NoRestriction,
    Deny,
    ProxyOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CidrDirection {
    Egress,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CidrProtocol {
    Tcp,
    Udp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CidrAction {
    Allow,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CidrRule {
    pub cidr: String,
    pub ports: Vec<u16>,
    pub protocols: Vec<crate::win_network::CidrProtocol>,
    pub action: crate::win_network::CidrAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeCidrPolicy {
    pub direction: crate::win_network::CidrDirection,
    pub rules: Vec<crate::win_network::CidrRule>,
}

pub fn validate_cidr_policy(
    _policy: &crate::win_network::NativeCidrPolicy,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(
                "windows_native_cidr_policy_not_in_first_release".into(),
            ),
        )]),
    })
}

pub fn map_network_policy(
    _policy: &wefton_contracts::platform_policy_records::NetworkPolicy,
    _cidr: Option<&crate::win_network::NativeCidrPolicy>,
) -> Result<
    (
        crate::win_network::WfpPosture,
        wefton_execution_ports::isolation_backend::ProxyPosture,
    ),
    wefton_foundation::core_error::WeftonError,
> {
    todo!("S15a1:spec-windows-isolation.md:337")
}

pub fn network_apply(
    _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    _policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
) -> Result<
    wefton_execution_ports::isolation_backend::NetworkApplyResult,
    wefton_foundation::core_error::WeftonError,
> {
    todo!("S15a1:spec-windows-isolation.md:337")
}

pub fn network_apply_bound_ms() -> u64 {
    10_000
}
