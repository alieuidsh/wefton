use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
struct State {
    beats: AtomicUsize,
    released: AtomicUsize,
    fail_from: AtomicUsize,
    lost: AtomicBool,
}
struct Fake(Arc<State>);
impl AgentLockHandle for Fake {
    fn path(&self) -> std::path::PathBuf {
        "/fixture/lock".into()
    }
    fn token(&self) -> String {
        "t".into()
    }
    fn lost(&self) -> bool {
        self.0.lost.load(Ordering::SeqCst)
    }
    fn is_held(&self) -> bool {
        self.0.released.load(Ordering::SeqCst) == 0
    }
    fn heartbeat(&self) -> Result<(), WeftonError> {
        let count = self.0.beats.fetch_add(1, Ordering::SeqCst) + 1;
        let from = self.0.fail_from.load(Ordering::SeqCst);
        if from != 0 && count >= from {
            return Err(agent_busy());
        }
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        self.0.released.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

const TICK: Duration = Duration::from_millis(5);
fn wait_until(condition: impl Fn() -> bool) {
    // The orchestration layer cannot read a system clock. Each sleep is at
    // least two milliseconds, giving a minimum 60-second polling budget.
    for _ in 0..30_000 {
        if condition() {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(condition(), "condition not reached in time");
}
fn reason_of(error: &WeftonError) -> Option<&str> {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => Some(reason),
        _ => None,
    }
}

#[test]
fn heartbeats_while_the_body_runs_then_releases_once() {
    let state = Arc::new(State::default());
    let value = run_held(Box::new(Fake(state.clone())), TICK, |fence| {
        wait_until(|| state.beats.load(Ordering::SeqCst) >= 2);
        fence.check()?;
        Ok(7)
    });
    assert_eq!(value.unwrap(), 7);
    assert_eq!(state.released.load(Ordering::SeqCst), 1);
    let beats = state.beats.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(
        state.beats.load(Ordering::SeqCst),
        beats,
        "the heartbeat stopped with the release"
    );
}

#[test]
fn heartbeat_failure_cancels_the_turn_and_fences_later_effects() {
    let state = Arc::new(State::default());
    state.fail_from.store(2, Ordering::SeqCst);
    let cancels = Arc::new(AtomicUsize::new(0));
    let effects = AtomicUsize::new(0);
    let outcome = run_held(Box::new(Fake(state.clone())), TICK, |fence| {
        let seen = cancels.clone();
        fence.on_lost(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        });
        wait_until(|| cancels.load(Ordering::SeqCst) == 1);
        fence.check()?;
        effects.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    let error = outcome.expect_err("a lost lock must fail the run");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(reason_of(&error), Some("agent_lock_lost"));
    assert_eq!(cancels.load(Ordering::SeqCst), 1, "cancelled exactly once");
    assert_eq!(
        effects.load(Ordering::SeqCst),
        0,
        "no effect after the loss"
    );
    assert_eq!(state.released.load(Ordering::SeqCst), 1);
}

#[test]
fn a_handle_that_reports_lost_is_a_loss_even_when_the_body_ends_ok() {
    let state = Arc::new(State::default());
    let outcome = run_held(
        Box::new(Fake(state.clone())),
        Duration::from_secs(60),
        |_| {
            state.lost.store(true, Ordering::SeqCst);
            Ok(())
        },
    );
    let error = outcome.expect_err("an ok body does not hide a lost lock");
    assert_eq!(reason_of(&error), Some("agent_lock_lost"));
    assert_eq!(state.released.load(Ordering::SeqCst), 1);
}

#[test]
fn a_hook_registered_after_the_loss_runs_at_once() {
    let state = Arc::new(State::default());
    state.lost.store(true, Ordering::SeqCst);
    let ran = Arc::new(AtomicUsize::new(0));
    let _ = run_held(Box::new(Fake(state)), Duration::from_secs(60), |fence| {
        assert!(fence.is_lost());
        let seen = ran.clone();
        fence.on_lost(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        });
        Ok(())
    });
    assert_eq!(ran.load(Ordering::SeqCst), 1);
}

#[test]
fn a_panic_in_the_body_still_releases_the_lock_and_stops_the_heartbeat() {
    let state = Arc::new(State::default());
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = run_held::<()>(Box::new(Fake(state.clone())), TICK, |_| {
            wait_until(|| state.beats.load(Ordering::SeqCst) >= 1);
            panic!("fixture panic in the turn");
        });
    }));
    assert!(caught.is_err(), "the panic propagates");
    assert_eq!(
        state.released.load(Ordering::SeqCst),
        1,
        "released on unwind"
    );
    let beats = state.beats.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(state.beats.load(Ordering::SeqCst), beats);
}

#[test]
fn a_send_claim_is_refused_once_the_lock_is_lost_and_remembered_before() {
    let state = Arc::new(State::default());
    let outcome = run_held(
        Box::new(Fake(state.clone())),
        Duration::from_secs(60),
        |fence| {
            assert!(!fence.send_claimed());
            let ran = AtomicUsize::new(0);
            let claimed = fence.claim_send(|| {
                ran.fetch_add(1, Ordering::SeqCst);
                Ok(true)
            })?;
            assert!(claimed && fence.send_claimed());
            state.lost.store(true, Ordering::SeqCst);
            let refused = fence.claim_send(|| {
                ran.fetch_add(1, Ordering::SeqCst);
                Ok(true)
            });
            let error = refused.expect_err("a lost lock must refuse the claim");
            assert_eq!(reason_of(&error), Some("agent_lock_lost"));
            assert_eq!(ran.load(Ordering::SeqCst), 1);
            Ok(())
        },
    );
    assert!(outcome.is_err());
}

#[test]
fn a_declined_claim_is_not_remembered_as_a_send() {
    let state = Arc::new(State::default());
    let _ = run_held(Box::new(Fake(state)), Duration::from_secs(60), |fence| {
        assert!(!fence.claim_send(|| Ok(false))?);
        assert!(!fence.send_claimed());
        Ok(())
    });
}

#[test]
fn a_renewal_that_failed_before_the_join_cannot_return_success() {
    let state = Arc::new(State::default());
    state.fail_from.store(1, Ordering::SeqCst);
    let outcome = run_held(Box::new(Fake(state.clone())), TICK, |_| {
        wait_until(|| state.beats.load(Ordering::SeqCst) >= 1);
        Ok(())
    });
    let error = outcome.expect_err("a failed renewal must not end in success");
    assert_eq!(reason_of(&error), Some("agent_lock_lost"));
    assert_eq!(state.released.load(Ordering::SeqCst), 1);
}

#[test]
fn turn_over_is_set_when_the_hook_is_cleared() {
    let state = Arc::new(State::default());
    let _ = run_held(Box::new(Fake(state)), Duration::from_secs(60), |fence| {
        assert!(!fence.turn_over());
        fence.clear_on_lost();
        assert!(fence.turn_over());
        Ok(())
    });
}

#[test]
fn retained_cancellation_rejects_unscoped_and_fence_loss_cancels_launch() {
    let state = Arc::new(State::default());
    let outcome = run_held(Box::new(Fake(state.clone())), TICK, |fence| {
        let error =
            super::super::host_retained::scoped_cancellation::<()>(fence, |_| None).unwrap_err();
        assert_eq!(reason_of(&error), Some("retained_cancellation_unavailable"));
        let signal = super::super::host_retained::scoped_cancellation(fence, Some)?;
        assert!(!signal.load(Ordering::Acquire));
        state.lost.store(true, Ordering::SeqCst);
        assert!(fence.is_lost());
        assert!(signal.load(Ordering::Acquire));
        Ok(())
    });
    assert_eq!(reason_of(&outcome.unwrap_err()), Some("agent_lock_lost"));
}

#[test]
fn multiple_on_lost_hooks_all_fire() {
    let state = Arc::new(State::default());
    let first = Arc::new(AtomicUsize::new(0));
    let second = Arc::new(AtomicUsize::new(0));
    let outcome = run_held(Box::new(Fake(state.clone())), TICK, |fence| {
        let seen = first.clone();
        fence.on_lost(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        });
        let seen = second.clone();
        fence.on_lost(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        });
        state.lost.store(true, Ordering::SeqCst);
        fence.check()
    });
    assert!(outcome.is_err());
    assert_eq!(first.load(Ordering::SeqCst), 1);
    assert_eq!(second.load(Ordering::SeqCst), 1);
}
