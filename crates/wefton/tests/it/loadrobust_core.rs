//! ACCEPTANCE:

use crate::harness;

use harness::lock_loss::{assert_lock_lost, rig, step_request};
use std::sync::atomic::Ordering;

#[test]
fn r8_run_host_lock_lost_cancel_retries_stop_when_turn_is_over() {
    let rig = rig();
    rig.transport
        .lose_lock_before_registration
        .store(true, Ordering::SeqCst);
    rig.transport
        .interrupt_not_found
        .store(usize::MAX, Ordering::SeqCst);
    rig.transport
        .end_after_interrupt_attempts
        .store(3, Ordering::SeqCst);

    let error = rig
        .session
        .run_host(&step_request("human:test"))
        .expect_err("the unregistered turn must still observe the lock loss");
    assert_lock_lost(&error);
    assert!(
        rig.transport.interrupt_attempts.load(Ordering::SeqCst) >= 3,
        "the cancel must retry before the turn ends"
    );

    rig.transport.retry_sync.wait_for(1, "turn_over observed");
    rig.transport.retry_sync.wait_for(2, "retry thread exit");

    let stopped_at = rig.transport.interrupt_attempts.load(Ordering::SeqCst);
    assert_eq!(
        rig.transport.interrupt_attempts.load(Ordering::SeqCst),
        stopped_at,
        "the retry thread must stop after turn_over()"
    );
}
