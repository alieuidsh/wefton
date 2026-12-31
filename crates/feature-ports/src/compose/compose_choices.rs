use super::ServiceHandles;

impl crate::model_choice::ChoiceSource for ServiceHandles {
    fn select(
        &self,
        _request: &crate::model_choice::ChoiceRequest,
        _tiers: &crate::model_choice::TierProjection,
        _capability: &[wefton_contracts::usage_records::RuntimeCapabilityRecord],
        _gates: &[crate::model_choice::Gate],
        _override: Option<&crate::model_choice::TaskModelOverride>,
    ) -> Result<crate::model_choice::ChoiceSelection, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Choices)?.select(_request, _tiers, _capability, _gates, _override)
    }
    fn admitted_choices(
        &self,
        _project_id: &str,
        _selector: &crate::model_choice::ChoiceSelector,
        _actor: &str,
    ) -> Result<Vec<crate::model_choice::AdmittedChoice>, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Choices)?.admitted_choices(_project_id, _selector, _actor)
    }
}
