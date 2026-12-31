#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArtifactKind {
    Image,
    Native,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchRequest {
    pub project_id: String,
    pub actor: String,
    pub cli: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchIntent {
    Image(Box<crate::switch_coordinator::SwitchRequest>),
    Native(Box<crate::native_switch::NativeSwitchIntent>),
}

pub trait SwitchActuator: Send + Sync {
    fn kind(&self) -> crate::switch_coordinator::ArtifactKind;
    fn mark_in_flight(
        &self,
        _intent: &crate::switch_coordinator::SwitchIntent,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn reverify_identity(
        &self,
        _intent: &crate::switch_coordinator::SwitchIntent,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn apply_pointer(
        &self,
        _intent: &crate::switch_coordinator::SwitchIntent,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn clear_in_flight(
        &self,
        _intent: &crate::switch_coordinator::SwitchIntent,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
}
