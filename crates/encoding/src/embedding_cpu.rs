#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpuEncoder;

impl Default for CpuEncoder {
    fn default() -> Self {
        CpuEncoder
    }
}

impl wefton_feature_ports::skills::EncodingService for CpuEncoder {
    fn encode(
        &self,
        _input: &wefton_feature_ports::skills::EphemeralText,
        _recipe: &wefton_feature_ports::skills::ModelRecipe,
        _context: &wefton_feature_ports::skills::SkillCallContext,
    ) -> Result<
        wefton_feature_ports::skills::EncodedVector,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::wefton_error(
            wefton_foundation::core_error::ErrorCode::Unsupported,
            "no eligible CPU encoding backend; use lexical ranking",
            &std::collections::BTreeMap::new(),
            &wefton_foundation::redact::held_value_registry(),
        ))
    }
}

pub fn construct(
    _state: &wefton_state_ports::compose::StateInputs,
    _execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    wefton_feature_ports::compose::bind_service(
        services,
        wefton_feature_ports::compose::BoundService::Encoding(std::sync::Arc::new(
            <CpuEncoder as Default>::default(),
        )),
    )
}

pub fn release_resident_resources(_encoder: &crate::embedding_cpu::CpuEncoder) {}

pub fn resident_buffer_bytes(_encoder: &crate::embedding_cpu::CpuEncoder) -> u64 {
    0
}

pub fn idle_unload_after() -> std::time::Duration {
    std::time::Duration::from_secs(30)
}

pub fn worker_limit(available_logical_cpus: usize) -> usize {
    available_logical_cpus.min(2)
}

pub fn inference_batch_limit() -> usize {
    1
}
