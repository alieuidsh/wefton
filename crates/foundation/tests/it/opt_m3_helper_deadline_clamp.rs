use std::cell::Cell;
use std::time::{Duration, Instant};
use wefton_foundation::bounded_backoff::{BoundedBackoff, BoundedWaitOutcome, bounded_wait};

struct Sim {
    backoff: BoundedBackoff,
    deadline: Instant,
    now: Cell<Instant>,
    total: Cell<Duration>,
    sleeps: Cell<u32>,
}

fn prepare(start_ms: u64, cap_ms: u64, deadline_ms: u64) -> Sim {
    let start = Instant::now();
    Sim {
        backoff: BoundedBackoff::new(start_ms, cap_ms),
        deadline: start + Duration::from_millis(deadline_ms),
        now: Cell::new(start),
        total: Cell::new(Duration::ZERO),
        sleeps: Cell::new(0),
    }
}

#[test]
fn opt_m3_helper_deadline_clamp() {
    let mut sim = prepare(10, 100, 100);
    let outcome = bounded_wait(
        &mut sim.backoff,
        sim.deadline,
        || false,
        || sim.now.get(),
        |d| {
            assert!(
                d <= sim.deadline.saturating_duration_since(sim.now.get()),
                "planned {d:?} exceeds remaining {:?}",
                sim.deadline.saturating_duration_since(sim.now.get())
            );
            assert!(!d.is_zero(), "a satisfied step must sleep, had {d:?}");
            sim.total.set(sim.total.get() + d);
            sim.now.set(sim.now.get() + d);
            sim.sleeps.set(sim.sleeps.get() + 1);
        },
        || false,
    );
    assert_eq!(outcome, BoundedWaitOutcome::TimedOut);
    assert_eq!(sim.sleeps.get(), 4, "expected the 10/20/40/30 step shape");
    assert!(
        sim.total.get() >= Duration::from_millis(99),
        "must wait out the deadline, waited {:?}",
        sim.total.get()
    );
    assert!(
        sim.total.get() < Duration::from_millis(100) + Duration::from_millis(5),
        "must never sleep past deadline + 5 ms slack, slept {:?}",
        sim.total.get()
    );

    let mut capped = prepare(10, 25, 100);
    let outcome = bounded_wait(
        &mut capped.backoff,
        capped.deadline,
        || false,
        || capped.now.get(),
        |d| {
            assert!(
                d <= capped.deadline.saturating_duration_since(capped.now.get()),
                "planned {d:?} exceeds remaining {:?}",
                capped.deadline.saturating_duration_since(capped.now.get())
            );
            capped.total.set(capped.total.get() + d);
            capped.now.set(capped.now.get() + d);
            capped.sleeps.set(capped.sleeps.get() + 1);
        },
        || false,
    );
    assert_eq!(outcome, BoundedWaitOutcome::TimedOut);
    assert_eq!(
        capped.sleeps.get(),
        5,
        "expected the 10/20/25/25/20 step shape"
    );
    assert!(
        capped.total.get() < Duration::from_millis(100) + Duration::from_millis(5),
        "capped run slept past deadline + 5 ms slack: {:?}",
        capped.total.get()
    );

    let mut expired = prepare(10, 100, 0);
    let outcome = bounded_wait(
        &mut expired.backoff,
        expired.deadline,
        || false,
        || expired.now.get(),
        |d| {
            expired.total.set(expired.total.get() + d);
            expired.sleeps.set(expired.sleeps.get() + 1);
        },
        || false,
    );
    assert_eq!(outcome, BoundedWaitOutcome::TimedOut);
    assert_eq!(
        expired.sleeps.get(),
        0,
        "must not sleep on an expired deadline"
    );

    let mut cancelled = prepare(10, 100, 100);
    let outcome = bounded_wait(
        &mut cancelled.backoff,
        cancelled.deadline,
        || true,
        || cancelled.now.get(),
        |d| {
            cancelled.total.set(cancelled.total.get() + d);
            cancelled.sleeps.set(cancelled.sleeps.get() + 1);
        },
        || false,
    );
    assert_eq!(outcome, BoundedWaitOutcome::TimedOut);
    assert_eq!(cancelled.sleeps.get(), 0, "must not sleep when cancelled");
}

#[test]
fn opt_m3_helper_submillis_boundary() {
    let start = Instant::now();
    let deadline = start + Duration::from_micros(500);
    let now = Cell::new(start);
    let total = Cell::new(Duration::ZERO);
    let sleeps = Cell::new(0_u32);
    let attempts = Cell::new(0_u32);
    let mut backoff = BoundedBackoff::new(10, 100);
    let outcome = bounded_wait(
        &mut backoff,
        deadline,
        || false,
        || now.get(),
        |d| {
            total.set(total.get() + d);
            now.set(now.get() + d);
            sleeps.set(sleeps.get() + 1);
        },
        || {
            attempts.set(attempts.get() + 1);
            attempts.get() >= 2
        },
    );
    assert_eq!(outcome, BoundedWaitOutcome::Satisfied);
    assert_eq!(sleeps.get(), 1);
    assert_eq!(total.get(), Duration::from_micros(500));
}
