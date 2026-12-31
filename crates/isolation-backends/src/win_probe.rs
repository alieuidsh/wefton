#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowsCapability {
    ApprovedRootEnforcement,
    RoleReadOnlyEnforcement,
    EnvironmentSeparation,
    NetworkModes,
    WholeTreeSupervision,
    TransportIo,
    GpuJobContainer,
}

pub fn collect_capability(
    _capability: crate::win_probe::WindowsCapability,
    _deadline: &wefton_contracts::platform_records::PlatformDeadline,
) -> Result<
    wefton_contracts::platform_records::EnforcementCapabilityEvidence,
    wefton_foundation::core_error::WeftonError,
> {
    todo!("S15a1:spec-windows-isolation.md:338")
}

pub fn observe_os_version(
    _deadline: &wefton_contracts::platform_records::PlatformDeadline,
) -> Result<
    wefton_contracts::platform_records::OsVersionEvidence,
    wefton_foundation::core_error::WeftonError,
> {
    todo!("S15a1:spec-windows-isolation.md:338")
}

pub fn interactive_session(
    _deadline: &wefton_contracts::platform_records::PlatformDeadline,
) -> Result<
    wefton_contracts::platform_records::InteractiveSessionStatus,
    wefton_foundation::core_error::WeftonError,
> {
    todo!("S15a1:spec-windows-isolation.md:338")
}

pub fn packaged_integration() -> wefton_contracts::platform_records::BackendIntegrationIdentity {
    todo!("S15a1:spec-windows-isolation.md:338")
}

pub fn probe_windows(
    _request: &wefton_contracts::platform_records::BackendProbeRequest,
) -> Result<
    wefton_contracts::platform_records::BackendProbeResult,
    wefton_foundation::core_error::WeftonError,
> {
    todo!("S15a1:spec-windows-isolation.md:338")
}

pub fn launch_gate(
    _result: &wefton_contracts::platform_records::BackendProbeResult,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    todo!("S15a1:spec-windows-isolation.md:338")
}

pub fn probe_bound_ms() -> u64 {
    crate::win_probe_launch::win_launch_probe_bound_ms()
}
