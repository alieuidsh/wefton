use wefton_cli::compose::ServiceConstructor;

pub(crate) fn dispatch_work_enabled() -> bool {
    cfg!(feature = "stall-zero-a")
}

pub(crate) fn registered_constructors() -> [(&'static str, ServiceConstructor); 15] {
    let messages: ServiceConstructor = |state, execution, services| {
        #[cfg(target_os = "linux")]
        let checks: Option<wefton_messages::message_service::ReportChecks> = {
            let root = state.data_dir.clone();
            let base = state.state.clone();
            Some(std::sync::Arc::new(move |project, task, revision| {
                super::n01_check_return::process(
                    &root,
                    base.clone(),
                    project,
                    task,
                    Some(revision),
                    false,
                )?;
                Ok(())
            }))
        };
        #[cfg(not(target_os = "linux"))]
        let checks = None;
        wefton_messages::msg_send::construct_with_report_checks(
            state,
            execution,
            services,
            dispatch_work_enabled(),
            cfg!(feature = "stall-zero-c"),
            checks,
            Some(std::sync::Arc::new(
                wefton_usage::accounting::receipt_store(state.state.clone()),
            )),
        )
    };
    [
        ("Encoding", wefton_encoding::embedding_cpu::construct),
        ("Agents", wefton_agents::agent_registry::construct),
        ("Plugins", wefton_plugins::registry::construct),
        ("Messages", messages),
        ("Projects", wefton_projects::project_store::construct),
        ("Service", construct_service),
        ("Models", wefton_models::models_catalog::construct),
        ("Usage", super::n01_compose::usage),
        ("Setup", wefton_setup::startup_choice::construct),
        ("Signin", wefton_sign_in::signin_login::construct),
        ("Sessions", wefton_sessions::session_command::construct),
        ("Lifecycle", wefton_lifecycle::supervisor::construct),
        ("Isolation", wefton_isolation::launch::construct),
        (
            "Maintenance",
            wefton_maintenance::ops_maintenance::construct,
        ),
        ("Review", construct_review),
    ]
}

pub(super) fn repair_checks(
    state: &wefton_state_ports::compose::StateInputs,
) -> Option<wefton_review::review_assign::RepairChecks> {
    #[cfg(target_os = "linux")]
    {
        let root = state.data_dir.clone();
        let base = state.state.clone();
        Some(wefton_review::review_assign::RepairChecks {
            host_pid: std::process::id(),
            run: std::sync::Arc::new(move |project, task| {
                super::n01_check_return::recheck_repair(&root, base.clone(), project, task)?;
                Ok(())
            }),
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = state;
        None
    }
}

fn construct_review(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let check_env = super::n01_check_profile::host_check_environment(state, execution);
    #[cfg(feature = "test-runtime")]
    {
        wefton_review::review_assign::construct_router_with_checks_and_fault(
            state,
            execution,
            services,
            check_env,
            super::n01_login::SignInState::of(state, execution),
            super::constructors::repair_checks(state),
            crate::test_seams::auto_part_fault_point(),
        )
    }
    #[cfg(not(feature = "test-runtime"))]
    {
        wefton_review::review_assign::construct_router_with_checks(
            state,
            execution,
            services,
            check_env,
            super::n01_login::SignInState::of(state, execution),
            super::constructors::repair_checks(state),
        )
    }
}

fn construct_service(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_feature_ports::compose::{BoundService, bind_service};
    use wefton_service::orch_service::{
        ServiceOptions, default_lock_heartbeat_ms, default_lock_stale_ms, default_lock_timeout_ms,
        new_service,
    };
    let service = new_service(
        state.state.clone(),
        state.folder_guard.clone(),
        ServiceOptions {
            data_dir: state.data_dir.clone(),
            verify_root: None,
            verify_sandbox: None,
            lock_stale_ms: default_lock_stale_ms(),
            lock_timeout_ms: default_lock_timeout_ms(),
            lock_heartbeat_ms: default_lock_heartbeat_ms(),
        },
        execution.process.clone(),
        execution.clock.clone(),
    )?
    .with_session_run_verifier(wefton_sessions::session_command::session_run_verifier(
        state.state.clone(),
        execution.clock.clone(),
    ));
    wefton_service::call_policy::construct(state, execution, services)?;
    bind_service(
        services,
        BoundService::Effects(std::sync::Arc::new(service)),
    )
}
