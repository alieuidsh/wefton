//! The time gate of a request whose whole effect is one store commit.
//!
//! The serving thread asks it directly before that commit. Once the gate is
//! closed or its end has passed the answer is no, so a caller that was told
//! nothing changed stays right. Work that takes more than one commit has no
//! gate: stopping it half way is worse than letting it end. A thread without
//! a gate is never refused.

use std::cell::RefCell;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

/// Why a late write was refused.
pub const OUT_OF_TIME: &str = "the request ran out of time / 請求已超過時限";

#[derive(Debug, Default)]
struct State {
    closed: bool,
    passed: bool,
}

/// One request's gate: its end, and whether any write was let through.
#[derive(Clone, Debug)]
pub struct Gate {
    end: Instant,
    state: Arc<Mutex<State>>,
}

thread_local! {
    static CURRENT: RefCell<Option<Gate>> = const { RefCell::new(None) };
}

impl Gate {
    pub fn until(end: Instant) -> Self {
        Self {
            end,
            state: Arc::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `task` on this thread behind the gate.
    pub fn run<T>(&self, task: impl FnOnce() -> T) -> T {
        let before = CURRENT.with(|held| held.replace(Some(self.clone())));
        let value = task();
        CURRENT.with(|held| held.replace(before));
        value
    }

    /// Closes the gate. True when a write had already been let through, so
    /// the caller cannot be told that nothing changed.
    pub fn close(&self) -> bool {
        let mut state = self.state();
        state.closed = true;
        state.passed
    }

    /// Whether the gate is closed: by [`close`](Self::close) or a refusal.
    pub fn closed(&self) -> bool {
        self.state().closed
    }

    fn pass(&self) -> bool {
        let mut state = self.state();
        if state.closed || Instant::now() >= self.end {
            state.closed = true;
            return false;
        }
        state.passed = true;
        true
    }
}

/// Whether this thread may still write.
pub fn may_write() -> bool {
    CURRENT.with(|held| held.borrow().as_ref().is_none_or(Gate::pass))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_late_or_closed_gate_refuses_and_remembers_what_passed() {
        assert!(may_write(), "no gate, no refusal");
        let gate = Gate::until(Instant::now() + Duration::from_secs(60));
        assert!(gate.run(may_write));
        assert!(gate.close(), "one write had passed");
        assert!(!gate.run(may_write));
        let late = Gate::until(Instant::now());
        assert!(!late.run(may_write));
        assert!(late.closed());
        assert!(!late.close(), "nothing passed");
        assert!(may_write(), "the gate is gone after run");
    }
}
