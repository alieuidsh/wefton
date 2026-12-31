use std::sync::Arc;
use wefton_feature_ports::compose::{BoundService, ServiceHandles, bind_service_pair};
use wefton_foundation::core_error::WeftonError;

pub fn bind(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &Arc<ServiceHandles>,
    authorize: Option<Arc<crate::read_query::SourceAuthorization>>,
) -> Result<(), WeftonError> {
    let reads = Arc::new(crate::read_state::read_state(state.state.clone()));
    let report = crate::report_service::command_owner::report_receiver(
        state, execution, services, authorize,
    )?;
    let mut pacing = super::pacing_compose(
        state.state.clone(),
        services.clone(),
        services.clone(),
        services.clone(),
        reads.clone(),
        reads,
        report,
    );
    pacing.clock = Some(execution.clock.clone());
    pacing.audit_barrier = Some(state.data_dir.join("locks").join("audit-obligations.lock"));
    let pacing = Arc::new(pacing);
    bind_service_pair(
        services,
        BoundService::Usage(pacing),
        BoundService::BatchCheck(Arc::new(crate::batch_present::BatchCheckService)),
    )
}
