use super::ServiceHandles;

impl crate::batch_check::BatchCheckSource for ServiceHandles {
    fn evaluate(
        &self,
        _plan: &crate::model_choice::BatchPlan,
        _frozen_inputs: &crate::batch_check::FrozenBatchInputs,
    ) -> Result<crate::batch_check::BatchCheck, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, BatchCheck)?.evaluate(_plan, _frozen_inputs)
    }
}
