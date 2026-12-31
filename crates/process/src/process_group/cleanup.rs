use crate::reap::Waited;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
const CAPACITY: usize = 64;
const CLEANUP_BOUND: Duration = Duration::from_secs(1);
#[derive(Default)]
struct State {
    reserved: usize,
    retained: Vec<Retained>,
}
struct Retained {
    child: Waited,
    signal_failed: bool,
    closed: Arc<AtomicBool>,
}
fn state_mutex() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(State::default()))
}
#[cfg(test)]
fn state() -> MutexGuard<'static, State> {
    match state_mutex().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}
fn unconfirmed(id: u32) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "group identity unavailable".into(),
        details: [
            (
                "group_id".into(),
                JsonValue::Number(JsonNumber::Unsigned(u64::from(id))),
            ),
            (
                "reason".into(),
                JsonValue::String("cleanup_unconfirmed".into()),
            ),
        ]
        .into_iter()
        .collect(),
    }
}

pub(super) struct Reservation {
    state: MutexGuard<'static, State>,
    held: bool,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.held {
            self.state.reserved -= 1;
        }
    }
}

fn at_capacity(state: &State) -> bool {
    state.reserved + state.retained.len() >= CAPACITY
}

fn reserve_slot(state: &mut State) -> bool {
    if at_capacity(state) {
        return false;
    }
    state.reserved += 1;
    true
}

pub(super) fn reserve_before(deadline: Instant) -> Result<Reservation, WeftonError> {
    reserve_before_with(deadline, Instant::now)
}

fn reserve_before_with(
    deadline: Instant,
    now: impl Fn() -> Instant,
) -> Result<Reservation, WeftonError> {
    let mut state =
        super::lock_before(state_mutex(), || now() >= deadline).ok_or_else(super::spawn_timeout)?;
    reconcile_state(&mut state, deadline.min(Instant::now() + CLEANUP_BOUND));
    if now() >= deadline {
        return Err(super::spawn_timeout());
    }
    if !reserve_slot(&mut state) {
        return Err(unconfirmed(0));
    }
    Ok(Reservation { state, held: true })
}

#[cfg(test)]
fn test_deadline() -> Instant {
    let deadline = wefton_contracts::platform_records::PlatformDeadline {
        operation_id: "test".into(),
        phase: "test".into(),
        remaining_ms: 1_000,
        absolute_not_after_utc: None,
        clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
    };
    match super::spawn_deadline(&deadline) {
        Ok(value) => value,
        Err(error) => panic!("invalid test deadline: {error:?}"),
    }
}

#[cfg(test)]
fn reserve() -> Result<Reservation, WeftonError> {
    reserve_before(test_deadline())
}

type SignalGroup = fn(&Waited) -> rustix::io::Result<()>;

fn signal_group(child: &Waited) -> rustix::io::Result<()> {
    child
        .kill_group()
        .then_some(())
        .ok_or(rustix::io::Errno::SRCH)
}

fn confirm(entry: &mut Retained, deadline: Instant, signal: SignalGroup) -> bool {
    let Ok(ended) = entry.child.ended() else {
        return false;
    };
    if entry.signal_failed {
        entry.signal_failed = false;
    }
    if crate::proc_ref::ProcRef::from_group_leader(&entry.child).is_some() {
        // Authorise the group signal: the retained child is still our
        // live group leader. Without the pin the group is never
        // signalled.
        if signal(&entry.child).is_err() {
            entry.signal_failed = true;
            return false;
        }
    } else if ended.is_some() {
        // An exited leader pins nothing, but its number is still ours
        // (unreaped): sweep the verified live members directly instead
        // of signalling the group number.
        let Ok(record) = super::linux::unregistered_record(&entry.child) else {
            return false;
        };
        let Ok(live) = super::linux::live_members(&entry.child, &record) else {
            return false;
        };
        for target in &live {
            target.signal(rustix::process::Signal::KILL);
        }
    } else {
        // Live but unpinnable (an unreadable table): fail closed.
        return false;
    }
    let Ok(record) = super::linux::unregistered_record(&entry.child) else {
        return false;
    };
    loop {
        let Ok(exited) = super::linux::pinned(&entry.child, &record) else {
            return false;
        };
        let Ok(members) = super::linux::live_members(&entry.child, &record) else {
            return false;
        };
        if exited && members.is_empty() {
            return matches!(entry.child.try_wait(), Ok(Some(_)));
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::yield_now();
    }
}

pub(super) fn registration_failed_owned(
    child: Waited,
    reservation: Reservation,
    original: WeftonError,
    deadline: Instant,
) -> (WeftonError, Option<super::PendingGroup>) {
    registration_failed_typed(child, reservation, original, deadline, signal_group, |_| {})
}

#[cfg(test)]
fn registration_failed(
    child: Waited,
    reservation: Reservation,
    original: WeftonError,
) -> WeftonError {
    registration_failed_typed(
        child,
        reservation,
        original,
        test_deadline(),
        signal_group,
        |_| {},
    )
    .0
}

fn registration_failed_typed(
    child: Waited,
    mut reservation: Reservation,
    original: WeftonError,
    deadline: Instant,
    signal: SignalGroup,
    inspect: impl FnOnce(&State),
) -> (WeftonError, Option<super::PendingGroup>) {
    let id = child.id_for_words();
    let mut entry = Retained {
        child,
        signal_failed: false,
        closed: Arc::default(),
    };
    if Instant::now() < deadline
        && confirm(
            &mut entry,
            deadline.min(Instant::now() + CLEANUP_BOUND),
            signal,
        )
    {
        return (original, None);
    }
    reservation.state.reserved -= 1;
    reservation.held = false;
    let closed = entry.closed.clone();
    reservation.state.retained.push(entry);
    inspect(&reservation.state);
    crate::left_over::keep(format!("registration:{id}"), id, true, move || {
        reconcile_registration(Instant::now() + CLEANUP_BOUND);
        super::lock_before(state_mutex(), {
            let end = Instant::now() + CLEANUP_BOUND;
            move || Instant::now() >= end
        })
        .is_some_and(|state| {
            !state
                .retained
                .iter()
                .any(|entry| entry.child.id_for_words() == id)
        })
    });
    (unconfirmed(id), Some((id, closed)))
}

pub(crate) fn group_exit(id: u32, raw: i32) -> Result<super::GroupCloseReport, WeftonError> {
    use std::os::unix::process::ExitStatusExt;
    super::linux::report(id, std::process::ExitStatus::from_raw(raw), None)
}

pub(crate) fn group_identity(
    child: &Waited,
    deadline: Instant,
) -> Result<(String, u64), WeftonError> {
    let Some(alive) = child.unreaped() else {
        return Err(super::linux::reaped_before_close(child.id_for_words()));
    };
    let record = super::linux::record_before(&alive, deadline)?;
    Ok((record.boot, record.start))
}

fn reconcile_state(state: &mut State, deadline: Instant) {
    let mut index = 0;
    while index < state.retained.len() && Instant::now() < deadline {
        if confirm(&mut state.retained[index], deadline, signal_group) {
            state
                .retained
                .remove(index)
                .closed
                .store(true, Ordering::Release);
        } else {
            index += 1;
        }
    }
}

pub(crate) fn reconcile_registration(deadline: Instant) {
    if let Some(mut state) = super::lock_before(state_mutex(), || Instant::now() >= deadline) {
        reconcile_state(&mut state, deadline);
    }
}

#[cfg(test)]
fn reconcile() {
    reconcile_registration(test_deadline());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    struct Guard(Option<crate::reap::Waited>);
    impl Drop for Guard {
        fn drop(&mut self) {
            if let Some(child) = &mut self.0 {
                crate::kill_tree::kill_tree(Some(child), true);
                let _ = child.wait();
            }
            reconcile();
        }
    }

    fn child() -> Guard {
        match Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map(crate::reap::Waited::of_new)
        {
            Ok(child) => Guard(Some(child)),
            Err(error) => panic!("spawn failed: {error}"),
        }
    }

    fn take(guard: &mut Guard) -> crate::reap::Waited {
        match guard.0.take() {
            Some(child) => child,
            None => panic!("missing child"),
        }
    }

    fn reservation() -> Reservation {
        match reserve() {
            Ok(reservation) => reservation,
            Err(error) => panic!("reservation failed: {error:?}"),
        }
    }

    fn reject_signal(_: &Waited) -> rustix::io::Result<()> {
        Err(rustix::io::Errno::PERM)
    }

    #[test]
    fn failed_registration_reaps_before_returning_original_error() {
        let mut guard = child();
        let reservation = reservation();
        let child = take(&mut guard);
        let id = child.id_for_words();
        let error = unconfirmed(42);
        let result = registration_failed(child, reservation, error.clone());
        assert_eq!(result, error);
        assert!(!std::path::Path::new(&format!("/proc/{id}")).exists());
    }

    #[test]
    fn failed_signal_retains_and_reconciles_owned_child() {
        let mut guard = child();
        let reservation = reservation();
        let child = take(&mut guard);
        let id = child.id_for_words();
        let expected = WeftonError {
            code: ErrorCode::IoError,
            message: "group identity unavailable".into(),
            details: [
                (
                    "group_id".into(),
                    JsonValue::Number(JsonNumber::Unsigned(u64::from(id))),
                ),
                (
                    "reason".into(),
                    JsonValue::String("cleanup_unconfirmed".into()),
                ),
            ]
            .into_iter()
            .collect(),
        };
        let result = registration_failed_typed(
            child,
            reservation,
            unconfirmed(42),
            test_deadline(),
            reject_signal,
            |state| {
                let entry = state
                    .retained
                    .iter()
                    .find(|entry| entry.child.id_for_words() == id);
                assert!(matches!(entry, Some(entry) if entry.signal_failed));
            },
        )
        .0;
        assert_eq!(result, expected);
        reconcile();
        assert!(
            !state()
                .retained
                .iter()
                .any(|entry| entry.child.id_for_words() == id)
        );
        assert!(!std::path::Path::new(&format!("/proc/{id}")).exists());
    }

    #[test]
    fn cleanup_contention_obeys_injected_deadline() {
        use std::sync::{Arc, Barrier};
        let barrier = Arc::new(Barrier::new(2));
        let other = Arc::clone(&barrier);
        let thread = std::thread::spawn(move || {
            let _guard = state();
            other.wait();
            other.wait();
        });
        barrier.wait();
        let mut reads = 0;
        let result = super::super::lock_before(state_mutex(), || {
            reads += 1;
            reads == 2
        });
        match result {
            None => {}
            Some(_) => panic!("contended cleanup registry was acquired"),
        }
        barrier.wait();
        match thread.join() {
            Ok(()) => {}
            Err(_) => panic!("cleanup holder panicked"),
        }
        assert_eq!(reads, 2);
    }

    #[test]
    fn reservation_caller_obeys_injected_deadline() {
        use std::sync::{Arc, Barrier};
        let barrier = Arc::new(Barrier::new(2));
        let other = Arc::clone(&barrier);
        let thread = std::thread::spawn(move || {
            let _guard = state();
            other.wait();
            other.wait();
        });
        barrier.wait();
        let deadline = Instant::now() + Duration::from_secs(1);
        let reads = std::cell::Cell::new(0);
        let result = reserve_before_with(deadline, || {
            reads.set(reads.get() + 1);
            if reads.get() >= 2 {
                deadline
            } else {
                deadline - Duration::from_secs(1)
            }
        });
        assert!(matches!(result, Err(ref error) if *error == super::super::spawn_timeout()));
        barrier.wait();
        assert!(thread.join().is_ok());
        assert_eq!(reads.get(), 2);
    }
    #[test]
    fn reservations_enforce_capacity() {
        let mut isolated = State {
            reserved: CAPACITY - 1,
            ..State::default()
        };
        assert!(reserve_slot(&mut isolated));
        assert_eq!(isolated.reserved, CAPACITY);
        assert!(!reserve_slot(&mut isolated));
        assert_eq!(isolated.reserved, CAPACITY);
    }
}
