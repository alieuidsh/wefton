use std::sync::Arc;
use wefton_cli::compose::{ExecutionFactoryOutput, StateFactoryOutput, compose, service_factories};
use wefton_feature_ports::{commands::GlobalContext, compose::ServiceHandles};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn state(_: &GlobalContext, _: &Arc<ServiceHandles>) -> Result<StateFactoryOutput, WeftonError> {
    panic!("state factory must not run with zero capacity")
}

fn execution(
    _: &Arc<ServiceHandles>,
    _: &GlobalContext,
    _: &wefton_state_ports::compose::StateInputs,
    _: Option<&wefton_execution_ports::runner_host::RunnerLaunchSnapshot>,
) -> Result<ExecutionFactoryOutput, WeftonError> {
    panic!("execution factory must not run with zero capacity")
}

#[test]
fn zero_capacity_refuses_before_factories() {
    let factories = service_factories(state, std::sync::Arc::new(execution), vec![], 0);
    let context = GlobalContext {
        data_dir: Default::default(),
        data_source: String::new(),
        actor: None,
        project: None,
        json_output: false,
        platform: String::new(),
    };
    let failure = match compose(&factories, &context, None) {
        Err(failure) => failure,
        Ok(_) => panic!("zero capacity must fail"),
    };
    assert_eq!(failure.cause.code, ErrorCode::InvalidInput);
    assert_eq!(
        failure.cause.message,
        "service graph cleanup budget is invalid"
    );
    assert_eq!(failure.cause.details.len(), 1);
    assert_eq!(
        failure.cause.details.get("reason"),
        Some(&JsonValue::String(
            "service_graph_cleanup_budget_invalid".into()
        ))
    );
    assert!(failure.cleanup_error.is_none());
    assert!(failure.pending.is_none());
}

fn state_fails_after_registration(
    _: &GlobalContext,
    handles: &Arc<ServiceHandles>,
) -> Result<StateFactoryOutput, WeftonError> {
    use wefton_feature_ports::compose::{
        ServiceCleanup, ServiceCleanupPhase, register_service_cleanup,
    };
    register_service_cleanup(
        handles,
        &ServiceCleanup {
            phase: ServiceCleanupPhase::Stores,
            close: Arc::new(|_| Err(error("cleanup"))),
        },
    )?;
    Err(error("state"))
}

fn error(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: message.into(),
        details: Default::default(),
    }
}

#[test]
fn failed_factory_retains_root_if_cleanup_fails() {
    let factories = service_factories(
        state_fails_after_registration,
        std::sync::Arc::new(execution),
        vec![],
        1,
    );
    let context = GlobalContext {
        data_dir: Default::default(),
        data_source: String::new(),
        actor: None,
        project: None,
        json_output: false,
        platform: String::new(),
    };
    let failure = match compose(&factories, &context, None) {
        Err(failure) => failure,
        Ok(_) => panic!("state factory must fail"),
    };
    assert_eq!(failure.cause, error("state"));
    assert_eq!(failure.cleanup_error, Some(error("cleanup")));
    assert!(failure.pending.is_some());
}
