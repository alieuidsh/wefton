use super::ServiceHandles;

impl crate::model_choice::TierSource for ServiceHandles {
    fn tiers(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<crate::model_choice::TierProjection, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Tiers)?.tiers(_project_id, _actor)
    }
}
