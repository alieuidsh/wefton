use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundedWaitOutcome {
    Satisfied,

    TimedOut,
}

impl BoundedWaitOutcome {
    pub fn is_timed_out(&self) -> bool {
        matches!(self, BoundedWaitOutcome::TimedOut)
    }
}

static SLEEP_WAKEUPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn test_reset_sleep_wakeups() {
    SLEEP_WAKEUPS.store(0, std::sync::atomic::Ordering::Relaxed);
}

pub fn test_sleep_wakeups() -> u64 {
    SLEEP_WAKEUPS.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn bounded_wait(
    backoff: &mut BoundedBackoff,
    deadline: std::time::Instant,
    mut cancelled: impl FnMut() -> bool,
    mut now: impl FnMut() -> std::time::Instant,
    mut sleep: impl FnMut(Duration),
    mut attempt: impl FnMut() -> bool,
) -> BoundedWaitOutcome {
    loop {
        if attempt() {
            return BoundedWaitOutcome::Satisfied;
        }
        if backoff
            .sleep_once(deadline, now(), cancelled(), &mut sleep)
            .is_timed_out()
        {
            return BoundedWaitOutcome::TimedOut;
        }
    }
}

#[derive(Debug)]
pub struct BoundedBackoff {
    start_ms: u64,
    cap_ms: u64,
    next_ms: u64,
}

impl BoundedBackoff {
    pub fn new(start_ms: u64, cap_ms: u64) -> Self {
        let start = start_ms.max(1);
        Self {
            start_ms: start,
            cap_ms: cap_ms.max(1),
            next_ms: start,
        }
    }

    pub fn reset(&mut self) {
        self.next_ms = self.start_ms;
    }

    pub fn sleep_once(
        &mut self,
        deadline: std::time::Instant,
        now: std::time::Instant,
        cancelled: bool,
        sleep: impl FnOnce(Duration),
    ) -> BoundedWaitOutcome {
        if cancelled || now >= deadline {
            return BoundedWaitOutcome::TimedOut;
        }
        let remaining = deadline.duration_since(now);
        let step = self.next_ms.max(1);
        let millis = remaining.as_millis().min(u128::from(step)) as u64;
        let planned = if millis > 0 {
            Duration::from_millis(millis)
        } else {
            remaining
        };
        SLEEP_WAKEUPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        sleep(planned);
        self.next_ms = step.saturating_mul(2).min(self.cap_ms);
        BoundedWaitOutcome::Satisfied
    }
}
