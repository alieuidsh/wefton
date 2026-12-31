#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NestedSandboxPosture {
    DisabledForRun,
    RelyOnMxcUnverified,
    Conflict,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSandboxPosture {
    pub runtime_id: String,
    pub posture: crate::win_sandbox_posture::NestedSandboxPosture,
    pub evidence_ref: String,
    pub deciding_test: String,
}

pub fn load_postures() -> Result<
    Vec<crate::win_sandbox_posture::RuntimeSandboxPosture>,
    wefton_foundation::core_error::WeftonError,
> {
    todo!("S15a1:spec-windows-isolation.md:335")
}

pub fn posture_for(
    _runtime_id: &str,
) -> Result<
    crate::win_sandbox_posture::RuntimeSandboxPosture,
    wefton_foundation::core_error::WeftonError,
> {
    todo!("S15a1:spec-windows-isolation.md:335")
}

pub fn posture_projection(
    _runtime_ids: &[String],
) -> Result<
    Vec<crate::win_sandbox_posture::RuntimeSandboxPosture>,
    wefton_foundation::core_error::WeftonError,
> {
    todo!("S15a1:spec-windows-isolation.md:335")
}
