use std::collections::BTreeMap;
use wefton_execution_ports::process::ProcessPort;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_process::tree_supervision::native_tree_supervisor;

fn invalid(result: Result<bool, WeftonError>) {
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "invalid cancellation reference");
    assert_eq!(
        error.details,
        BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String("cancellation_reference_invalid".to_string()),
        )]),
    );
}

#[test]
fn scoped_signal_is_sticky() {
    let adapter = native_tree_supervisor(false);
    let (run, signal) = adapter.for_cancellation_run().unwrap();
    let (other, other_signal) = adapter.for_cancellation_run().unwrap();
    assert!(!run.cancellation_requested(signal.reference()).unwrap());
    invalid(run.cancellation_requested("unknown"));
    invalid(other.cancellation_requested(signal.reference()));
    invalid(run.cancellation_requested(other_signal.reference()));
    signal.cancel();
    assert!(run.cancellation_requested(signal.reference()).unwrap());
    assert!(run.cancellation_requested(signal.reference()).unwrap());
}

struct DefaultPort;

impl ProcessPort for DefaultPort {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<
        Option<wefton_execution_ports::process::ChildExit>,
        wefton_foundation::core_error::WeftonError,
    > {
        todo!("B2-E-ports-1a")
    }
    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    > {
        todo!("B2-E-ports-1a")
    }
    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_execution_ports::process::ChildHandle,
        wefton_foundation::core_error::WeftonError,
    > {
        todo!("S15b1:spec-platform-lifecycle.md:322")
    }
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeLivenessResult,
        wefton_foundation::core_error::WeftonError,
    > {
        todo!("S15b1:spec-platform-lifecycle.md:322")
    }
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<
        wefton_contracts::activity_event::ProcessActivitySample,
        wefton_foundation::core_error::WeftonError,
    > {
        todo!("S15b1:spec-platform-lifecycle.md:322")
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        todo!("S15b1:spec-platform-lifecycle.md:322")
    }
}

#[test]
fn launch_scope_refuses_empty_reference() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let supervisor = native_tree_supervisor(false);
    assert!(
        supervisor
            .with_launch_cancellation("", Arc::new(AtomicBool::new(false)))
            .is_none()
    );
    assert!(
        supervisor
            .with_launch_cancellation("session.run/run1", Arc::new(AtomicBool::new(false)))
            .is_some()
    );
}

#[test]
fn default_observer_refuses() {
    let error = DefaultPort.cancellation_requested("anything").unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "cancellation observation unavailable");
    assert_eq!(
        error.details,
        BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String("cancellation_observation_unavailable".to_string()),
        )]),
    );
}
