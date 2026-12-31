use super::*;

#[allow(clippy::too_many_arguments)]
fn bind_review(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    project_id: &str,
    route_tasks: bool,
    check_env: Option<std::sync::Arc<dyn crate::check_plan::CheckEnvironmentPort>>,
    sign_in: std::sync::Arc<dyn wefton_execution_ports::runtime_sign_in::RuntimeSignInPort>,
    repair_checks: Option<RepairChecks>,
    auto_part_fault: Option<String>,
) -> Result<(), WeftonError> {
    let agents = match wefton_feature_ports::compose::bound_service(
        services,
        wefton_feature_ports::compose::ServiceSlot::Agents,
    )? {
        wefton_feature_ports::compose::BoundService::Agents(service) => service,
        _ => {
            return Err(err_with_reason(
                ErrorCode::InvalidInput,
                "expected Agents service handle",
                "invalid_service_slot",
            ));
        }
    };
    let messages = match wefton_feature_ports::compose::bound_service(
        services,
        wefton_feature_ports::compose::ServiceSlot::Messages,
    )? {
        wefton_feature_ports::compose::BoundService::Messages(service) => service,
        _ => {
            return Err(err_with_reason(
                ErrorCode::InvalidInput,
                "expected Messages service handle",
                "invalid_service_slot",
            ));
        }
    };
    let models = match wefton_feature_ports::compose::bound_service(
        services,
        wefton_feature_ports::compose::ServiceSlot::Models,
    )? {
        wefton_feature_ports::compose::BoundService::Models(service) => service,
        _ => {
            return Err(err_with_reason(
                ErrorCode::InvalidInput,
                "expected Models service handle",
                "invalid_service_slot",
            ));
        }
    };
    let plugins = match wefton_feature_ports::compose::bound_service(
        services,
        wefton_feature_ports::compose::ServiceSlot::Plugins,
    )? {
        wefton_feature_ports::compose::BoundService::Plugins(service) => service,
        _ => {
            return Err(err_with_reason(
                ErrorCode::InvalidInput,
                "expected Plugins service handle",
                "invalid_service_slot",
            ));
        }
    };
    let mut copies = crate::review_copy::review_copies(
        state.state.clone(),
        project_id.to_owned(),
        execution.clock.clone(),
    );
    copies._git = Some(execution.git_run.clone());
    let copies = std::sync::Arc::new(copies);
    let mut coordinator = review_coordinator(
        state.state.clone(),
        agents,
        messages,
        copies,
        models,
        plugins,
        execution.clock.clone(),
        execution.git_run.clone(),
        sign_in,
    );
    coordinator.route_tasks = route_tasks;
    coordinator.host_env = execution.child_environment.clone();
    coordinator.check_env = check_env;
    coordinator.repair_checks = repair_checks;
    coordinator.auto_part_fault = auto_part_fault;
    wefton_feature_ports::compose::bind_service(
        services,
        wefton_feature_ports::compose::BoundService::Review(std::sync::Arc::new(coordinator)),
    )
}

pub fn construct_router_with_checks(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    check_env: std::sync::Arc<dyn crate::check_plan::CheckEnvironmentPort>,
    sign_in: std::sync::Arc<dyn wefton_execution_ports::runtime_sign_in::RuntimeSignInPort>,
    repair_checks: Option<RepairChecks>,
) -> Result<(), WeftonError> {
    bind_review(
        state,
        execution,
        services,
        "",
        true,
        Some(check_env),
        sign_in,
        repair_checks,
        None,
    )
}

#[cfg(feature = "test-runtime")]
pub fn construct_router_with_checks_and_fault(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    check_env: std::sync::Arc<dyn crate::check_plan::CheckEnvironmentPort>,
    sign_in: std::sync::Arc<dyn wefton_execution_ports::runtime_sign_in::RuntimeSignInPort>,
    repair_checks: Option<RepairChecks>,
    point: Option<String>,
) -> Result<(), WeftonError> {
    bind_review(
        state,
        execution,
        services,
        "",
        true,
        Some(check_env),
        sign_in,
        repair_checks,
        point,
    )
}
