use super::ServiceHandles;

impl crate::intake::EffectAuthorization for ServiceHandles {
    fn authorize_effect(
        &self,
        principal: &str,
        operation: &str,
        scope: &crate::intake::EffectScope,
    ) -> Result<crate::intake::EffectEvidence, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Effects)?.authorize_effect(principal, operation, scope)
    }

    fn with_effect(
        &self,
        evidence: &crate::intake::EffectEvidence,
        principal: &str,
        operation: &str,
        scope: &crate::intake::EffectScope,
        effect: &mut dyn FnMut() -> Result<(), wefton_foundation::core_error::WeftonError>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Effects)?.with_effect(evidence, principal, operation, scope, effect)
    }

    fn with_native_writer(
        &self,
        evidence: &crate::intake::EffectEvidence,
        principal: &str,
        scope: &crate::intake::EffectScope,
        read_scopes: &[crate::intake::EffectScope],
        spawn: &mut dyn FnMut() -> Result<
            wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            wefton_foundation::core_error::WeftonError,
        >,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Effects)?.with_native_writer(evidence, principal, scope, read_scopes, spawn)
    }
}
