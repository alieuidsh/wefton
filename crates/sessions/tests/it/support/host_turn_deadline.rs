//! Test-only deadline helper for the host-turn heartbeat entry test.
//! Lives in `tests/` (not `src/`) so the real-clock read stays out of the
//! `check-src` S2 scope; `src/` unit tests include it via `#[path]` like the
//! other `support/` fixtures. Returns the same `now + remaining` deadline the
//! production `ClockPort` impls use.

pub fn deadline_after(remaining: std::time::Duration) -> Option<std::time::Instant> {
    std::time::Instant::now().checked_add(remaining)
}
