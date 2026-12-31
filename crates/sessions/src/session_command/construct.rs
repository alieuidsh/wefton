use super::SessionCoordinator;
#[cfg(all(windows, target_arch = "x86_64"))]
use super::WeftonError;

pub fn construct(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    construct_with(
        state,
        execution,
        services,
        None,
        std::sync::Arc::new(|| "unknown".into()),
        None,
        false,
        None,
        None,
        None,
        None,
        None,
    )
}

pub fn construct_with_planner(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    planner: std::sync::Arc<dyn crate::retained_plan::RetainedLaunchPlanner>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    construct_with(
        state,
        execution,
        services,
        Some(planner),
        std::sync::Arc::new(|| "unknown".into()),
        None,
        false,
        None,
        None,
        None,
        None,
        None,
    )
}

pub fn construct_with_resources(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    planner: Option<std::sync::Arc<dyn crate::retained_plan::RetainedLaunchPlanner>>,
    resources: std::sync::Arc<dyn Fn() -> String + Send + Sync>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    construct_with(
        state, execution, services, planner, resources, None, false, None, None, None, None, None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn construct_with_l1_staging_and_mods(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    planner: Option<std::sync::Arc<dyn crate::retained_plan::RetainedLaunchPlanner>>,
    resources: std::sync::Arc<dyn Fn() -> String + Send + Sync>,
    links: Option<std::sync::Arc<dyn wefton_skills::SkillFolders>>,
    l1_staging: Option<super::l1_staging::L1StagingHook>,
    mod_store: Option<std::sync::Arc<dyn wefton_state_ports::mod_store::ModStorePort>>,
    brief_guard: Option<super::BriefGuard>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    construct_with(
        state,
        execution,
        services,
        planner,
        resources,
        links,
        false,
        None,
        l1_staging,
        None,
        mod_store,
        brief_guard,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn construct_with_l1_hooks(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    l1_staging: Option<super::l1_staging::L1StagingHook>,
    l1_prompt_override: Option<super::l1_staging::L1PromptResolver>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    construct_with(
        state,
        execution,
        services,
        None,
        std::sync::Arc::new(|| "unknown".into()),
        None,
        false,
        None,
        l1_staging,
        l1_prompt_override,
        None,
        None,
    )
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub fn construct_windows_standalone(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    planner: std::sync::Arc<dyn crate::retained_plan::RetainedLaunchPlanner>,
    resources: std::sync::Arc<dyn Fn() -> String + Send + Sync>,
    links: std::sync::Arc<dyn wefton_skills::SkillFolders>,
) -> Result<(), WeftonError> {
    construct_with(
        state,
        execution,
        services,
        Some(planner),
        resources,
        Some(links),
        true,
        None,
        None,
        None,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn construct_with(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    planner: Option<std::sync::Arc<dyn crate::retained_plan::RetainedLaunchPlanner>>,
    resources: std::sync::Arc<dyn Fn() -> String + Send + Sync>,
    links: Option<std::sync::Arc<dyn wefton_skills::SkillFolders>>,
    native_standalone: bool,
    resource_ports: Option<wefton_execution_ports::resource_grant::ResourcePorts>,
    l1_staging: Option<super::l1_staging::L1StagingHook>,
    l1_prompt_override: Option<super::l1_staging::L1PromptResolver>,
    mod_store: Option<std::sync::Arc<dyn wefton_state_ports::mod_store::ModStorePort>>,
    brief_guard: Option<super::BriefGuard>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_feature_ports::compose::{BoundService, bind_service_pair};
    let coordinator = SessionCoordinator {
        stall_zero: resource_ports.is_some(),
        resource_ports: resource_ports.unwrap_or_default(),
        _store: state.state.clone(),
        _data_dir: state.data_dir.clone(),
        _resources: resources,
        _skill_folders: links,
        _brief_guard: brief_guard,
        _l1_staging: l1_staging,
        _l1_prompt_override: l1_prompt_override,
        _mod_store: mod_store,
        _held: state.held.clone(),
        _clock: execution.clock.clone(),
        _platform_scope: execution.platform_scope.clone(),
        _running_hosts: std::sync::Arc::new(std::sync::Mutex::new(
            super::running_host::Registry::default(),
        )),
        intent_started: Default::default(),
        pending_read_notices: Default::default(),
        intent_cursor: Default::default(),
        _transports: execution.transports.clone(),
        _retained_backend: execution.retained_backend.clone(),
        _retained_planner: planner,
        _process: execution.process.clone(),
        _git_run: execution.git_run.clone(),
        _child_env: execution.child_environment.clone(),
        _runner_host: execution.runner_host.clone(),
        _lifecycle: services.clone(),
        _lifecycle_clocks: services.clone(),
        _messages: services.clone(),
        _services: services.clone(),
        native_standalone,
    };
    bind_service_pair(
        services,
        BoundService::Sessions(std::sync::Arc::new(coordinator)),
        BoundService::Recovery(std::sync::Arc::new(
            crate::sessions::recovery_provider::BoundRecoveryProvider::new(services.clone())
                .with_state(state.state.clone(), &state.data_dir)
                .with_clock(execution.clock.clone()),
        )),
    )
}
