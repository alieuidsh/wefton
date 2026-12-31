use super::{TEST_STEP_SECS, from_ticks, is_identity};
use crate::process_identity::{
    ProcessIdentityQuery, ProcessIdentityStatus, compare_start_times, process_identity_status,
    process_start_times_match, query_process_start_time,
};
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_execution_ports::runner_host::StartComparison;

const STEPS: [i64; 4] = [3, -3, 8 * 3600, -8 * 3600];
static CLOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Runs `look` with the clock moved; the step is taken back even on a panic.
fn stepped<T>(seconds: i64, look: impl FnOnce() -> T) -> T {
    struct Back;
    impl Drop for Back {
        fn drop(&mut self) {
            TEST_STEP_SECS.store(0, Ordering::SeqCst);
        }
    }
    let _back = Back;
    TEST_STEP_SECS.store(seconds, Ordering::SeqCst);
    look()
}

fn status(pid: u32, started: SystemTime) -> ProcessIdentityStatus {
    process_identity_status(&ProcessIdentityQuery {
        pid,
        process_started_at: Some(started),
        fresh: true,
    })
}

/// What an earlier program wrote for this process: `btime` plus the ticks.
fn old_record_of(pid: u32) -> SystemTime {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let ticks: u64 = stat
        .rsplit(')')
        .next()
        .unwrap()
        .split_whitespace()
        .nth(19)
        .unwrap()
        .parse()
        .unwrap();
    let btime: u64 = std::fs::read_to_string("/proc/stat")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("btime "))
        .unwrap()
        .parse()
        .unwrap();
    UNIX_EPOCH + Duration::from_millis(btime * 1000 + ticks * 10)
}

#[test]
fn a_clock_step_leaves_the_identity_as_it_was() {
    let _clock = CLOCK.lock().unwrap_or_else(|held| held.into_inner());
    let pid = std::process::id();
    let started = query_process_start_time(pid).unwrap();
    for step in STEPS {
        stepped(step, || {
            assert_eq!(query_process_start_time(pid), Some(started), "step {step}");
            assert_eq!(status(pid, started), ProcessIdentityStatus::Match);
        });
    }
}

#[test]
fn a_reused_pid_with_other_ticks_is_never_the_same_process() {
    let pid = std::process::id();
    let started = query_process_start_time(pid).unwrap();
    for apart in [Duration::from_millis(10), Duration::from_secs(1)] {
        for other in [started + apart, started - apart] {
            assert!(!process_start_times_match(other, started, None));
            assert_eq!(status(pid, other), ProcessIdentityStatus::Mismatch);
        }
    }
}

#[test]
fn another_boot_with_the_same_ticks_is_another_process() {
    let here = from_ticks("9d1c0a52-0000-4000-8000-000000000001", 4_200, 100).unwrap();
    let there = from_ticks("9d1c0a52-0000-4000-8000-000000000002", 4_200, 100).unwrap();
    assert!(is_identity(here) && is_identity(there));
    assert!(!process_start_times_match(here, there, None));
    let pid = std::process::id();
    let now = query_process_start_time(pid).unwrap();
    assert!(is_identity(now));
    assert!(!is_identity(SystemTime::now()));
}

#[test]
fn an_old_record_stays_living_through_a_clock_step_but_proves_nothing_then() {
    let _clock = CLOCK.lock().unwrap_or_else(|held| held.into_inner());
    let pid = std::process::id();
    let old = old_record_of(pid);
    let now = query_process_start_time(pid).unwrap();
    assert!(
        process_start_times_match(old, now, None),
        "an unmoved clock is proof"
    );
    assert_eq!(status(pid, old), ProcessIdentityStatus::Match);
    for step in STEPS {
        stepped(step, || {
            assert_eq!(
                status(pid, old),
                ProcessIdentityStatus::Possible,
                "step {step}"
            );
            assert!(!process_start_times_match(old, now, None), "step {step}");
            assert_ne!(compare_start_times(old, now, None), StartComparison::Other);
            // Other ticks: not a whole number of seconds away.
            let other = old + Duration::from_millis(10);
            assert_eq!(status(pid, other), ProcessIdentityStatus::Mismatch);
        });
    }
}

/// Signals only the child this test started itself, through its own handle's
/// number; an unproven record must leave it running.
#[test]
fn a_signal_needs_a_record_that_proves_the_process() {
    use wefton_execution_ports::process::{ProcessPort, SignalTarget};
    let port = crate::tree_supervision::native_tree_supervisor(false);
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let pid = child.id();
    assert!(pid > 1);
    let started = query_process_start_time(pid).unwrap();
    let might = old_record_of(pid) + Duration::from_secs(5);
    let other = started + Duration::from_millis(10);
    for wrong in [might, other] {
        let target = SignalTarget::Recorded {
            pid,
            started: wrong,
        };
        assert!(port.signal_process(&target, true).is_err());
        assert!(port.signal_tree(&target, true).is_err());
        assert!(child.try_wait().unwrap().is_none());
    }
    let proven = SignalTarget::Recorded { pid, started };
    assert_eq!(port.signal_process(&proven, true), Ok(true));
    assert!(!child.wait().unwrap().success());
}
