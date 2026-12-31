use crate::win_launch::{spawn_error_result, tests::spawn_request};
use wefton_contracts::platform_records::BackendLaunchResult;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

fn spawn_fault(child_terminated: Option<&str>) -> WeftonError {
    let mut details = std::collections::BTreeMap::from([(
        "reason".to_string(),
        wefton_foundation::core_error::JsonValue::String("assign_failed".into()),
    )]);
    if let Some(terminated) = child_terminated {
        details.insert(
            "child_terminated".to_string(),
            wefton_foundation::core_error::JsonValue::String(terminated.into()),
        );
    }
    WeftonError {
        code: ErrorCode::IoError,
        message: "windows child job assignment failed".into(),
        details,
    }
}

#[test]
fn spawn_error_with_unconfirmed_child_stays_pending_with_operation_identity() {
    let request = spawn_request(Vec::new());
    match spawn_error_result(
        &request,
        "wefton-mxc-op-1",
        true,
        &spawn_fault(Some("false")),
    ) {
        BackendLaunchResult::Pending(operation) => {
            assert_eq!(operation.poll_route, "retained");
            assert_eq!(operation.reconcile_route, "retained");
            assert_eq!(operation.attempt_id, "attempt-w3-1");
            assert_eq!(operation.request_id, "req-w3-1");
            assert_eq!(
                operation.last_owned_identity,
                Some(
                    wefton_contracts::platform_records::OwnedIdentity::Operation(
                        "wefton-mxc-op-1".to_string()
                    )
                )
            );
        }
        other => panic!("expected pending reconciliation, got {other:?}"),
    }
}

#[test]
fn spawn_error_with_created_child_stays_pending_with_tree_identity() {
    let request = spawn_request(Vec::new());
    let mut fault = spawn_fault(Some("false"));
    fault.details.insert(
        "child_pid".to_string(),
        wefton_foundation::core_error::JsonValue::String("4242".into()),
    );
    fault.details.insert(
        "child_creation".to_string(),
        wefton_foundation::core_error::JsonValue::String("12345".into()),
    );
    match spawn_error_result(&request, "wefton-mxc-op-1", true, &fault) {
        BackendLaunchResult::Pending(operation) => {
            assert_eq!(operation.poll_route, "retained");
            assert_eq!(operation.reconcile_route, "retained");
            match operation.last_owned_identity {
                Some(wefton_contracts::platform_records::OwnedIdentity::Tree(tree)) => {
                    assert_eq!(tree.tree_id, "wefton-mxc-op-1");
                    assert_eq!(tree.root_pid, 4242);
                    assert_eq!(tree.root_start_identity, "12345");
                    assert_eq!(
                        tree.assignment_status,
                        wefton_contracts::platform_tree_records::AssignmentStatus::Unverified
                    );
                }
                other => panic!("expected retained tree identity, got {other:?}"),
            }
        }
        other => panic!("expected pending reconciliation, got {other:?}"),
    }
}

#[test]
fn spawn_error_with_confirmed_child_is_refused() {
    let request = spawn_request(Vec::new());
    match spawn_error_result(
        &request,
        "wefton-mxc-op-1",
        true,
        &spawn_fault(Some("true")),
    ) {
        BackendLaunchResult::Refused(error) => {
            assert_eq!(
                error.message_args.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    "assign_failed".to_string()
                ))
            );
        }
        other => panic!("expected refusal, got {other:?}"),
    }
}

#[test]
fn spawn_error_without_child_signal_is_refused() {
    let request = spawn_request(Vec::new());
    match spawn_error_result(&request, "wefton-mxc-op-1", true, &spawn_fault(None)) {
        BackendLaunchResult::Refused(error) => {
            assert_eq!(
                error.message_args.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    "assign_failed".to_string()
                ))
            );
        }
        other => panic!("expected refusal, got {other:?}"),
    }
}

#[test]
fn spawn_error_without_reason_falls_back_to_spawn_failed() {
    let request = spawn_request(Vec::new());
    let mut error = spawn_fault(None);
    error.details.remove("reason");
    match spawn_error_result(&request, "wefton-mxc-op-1", true, &error) {
        BackendLaunchResult::Refused(error) => {
            assert_eq!(
                error.message_args.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    "spawn_failed".to_string()
                ))
            );
        }
        other => panic!("expected refusal, got {other:?}"),
    }
}
