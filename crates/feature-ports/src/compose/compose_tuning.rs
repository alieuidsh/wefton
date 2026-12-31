use super::ServiceHandles;

impl crate::model_tuning::TuningSource for ServiceHandles {
    fn view(
        &self,
        _project_id: &str,
        _role: Option<crate::model_tuning::TuningRole>,
        _tier: Option<crate::model_choice::Tier>,
        _actor: &str,
    ) -> Result<crate::model_tuning::TuningView, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Tuning)?.view(_project_id, _role, _tier, _actor)
    }
    fn pick(
        &self,
        _request: &crate::model_tuning::PickRequest,
    ) -> Result<crate::model_tuning::TuningDecision, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Tuning)?.pick(_request)
    }
    fn pin(
        &self,
        _request: &crate::model_tuning::PinRequest,
    ) -> Result<crate::model_tuning::TuningMutationResult, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Tuning)?.pin(_request)
    }
    fn cap(
        &self,
        _request: &crate::model_tuning::CapRequest,
    ) -> Result<crate::model_tuning::TuningMutationResult, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Tuning)?.cap(_request)
    }
}
