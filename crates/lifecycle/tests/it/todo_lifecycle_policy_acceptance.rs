//! ACCEPTANCE:
use wefton_execution_ports::platform::ResourceWorkState;
use wefton_lifecycle::supervisor::{
    idle_exit_due, idle_quiesce_delay_ms, loser_exit_bound_ms, shutdown_ceiling_ms,
};

#[test]
fn todo_lifecycle_idle_below_delay() {
    assert!(!idle_exit_due(ResourceWorkState::NoActiveOrPendingWork, 0));
    assert!(!idle_exit_due(
        ResourceWorkState::NoActiveOrPendingWork,
        59_999
    ));
}

#[test]
fn todo_lifecycle_idle_due_at_delay() {
    assert!(idle_exit_due(
        ResourceWorkState::NoActiveOrPendingWork,
        60_000
    ));
}

#[test]
fn todo_lifecycle_idle_due_above_delay() {
    assert!(idle_exit_due(
        ResourceWorkState::NoActiveOrPendingWork,
        60_001
    ));
    assert!(idle_exit_due(
        ResourceWorkState::NoActiveOrPendingWork,
        u64::MAX
    ));
}

#[test]
fn todo_lifecycle_open_cli_below_delay() {
    assert!(!idle_exit_due(
        ResourceWorkState::QuiescentOpenCliSession,
        0
    ));
    assert!(!idle_exit_due(
        ResourceWorkState::QuiescentOpenCliSession,
        59_999
    ));
}

#[test]
fn todo_lifecycle_open_cli_after_delay() {
    assert!(!idle_exit_due(
        ResourceWorkState::QuiescentOpenCliSession,
        60_000
    ));
    assert!(!idle_exit_due(
        ResourceWorkState::QuiescentOpenCliSession,
        60_001
    ));
    assert!(!idle_exit_due(
        ResourceWorkState::QuiescentOpenCliSession,
        u64::MAX
    ));
}

#[test]
fn todo_lifecycle_active_below_delay() {
    assert!(!idle_exit_due(ResourceWorkState::ActiveAgentRun, 0));
    assert!(!idle_exit_due(ResourceWorkState::ActiveAgentRun, 59_999));
}

#[test]
fn todo_lifecycle_active_after_delay() {
    assert!(!idle_exit_due(ResourceWorkState::ActiveAgentRun, 60_000));
    assert!(!idle_exit_due(ResourceWorkState::ActiveAgentRun, 60_001));
    assert!(!idle_exit_due(ResourceWorkState::ActiveAgentRun, u64::MAX));
}

#[test]
fn todo_lifecycle_idle_delay_value() {
    assert_eq!(idle_quiesce_delay_ms(), 60_000);
}

#[test]
fn todo_lifecycle_shutdown_ceiling_value() {
    assert_eq!(shutdown_ceiling_ms(), 5_000);
}

#[test]
fn todo_lifecycle_loser_bound_value() {
    assert_eq!(loser_exit_bound_ms(), 2_000);
}
