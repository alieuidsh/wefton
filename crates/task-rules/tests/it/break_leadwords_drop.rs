//! `task close --drop` refuses a diverging task and says how to keep it
//! reaches every state but DONE. DONE is refused with its reason;
//! FAILED, CANCELLED and a second drop answer "already closed" and
//! succeed without changing anything (answered before the transition
//! table: terminal states keep no exits). The drop side is covered at
//! the command (`gag_task_close_cli`) and the table side here.

use wefton_contracts::proto_vocab::TaskState;
use wefton_task_rules::task_dag::can_transition_task;

#[test]
fn break_leadwords_drop_reaches_done_failed_and_redrop() {
    // Terminal states keep no exits, so a drop from DONE can never
    // slip through the table; the service refuses it with its reason,
    // and answers "already closed" for FAILED and CANCELLED.
    for from in [TaskState::Done, TaskState::Failed, TaskState::Cancelled] {
        assert!(
            !can_transition_task(from.clone(), TaskState::Cancelled),
            "terminal {from:?} must keep no exit to Cancelled"
        );
    }
    // Every other state drops through the table.
    for from in [
        TaskState::Pending,
        TaskState::Ready,
        TaskState::Assigned,
        TaskState::InProgress,
        TaskState::Reported,
        TaskState::Verified,
    ] {
        assert!(
            can_transition_task(from.clone(), TaskState::Cancelled),
            "drop from {from:?} to Cancelled is refused"
        );
    }
}
