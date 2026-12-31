trait SafeValue<T> {
    fn safe(self) -> T;
}

impl<T, E> SafeValue<T> for Result<T, E> {
    fn safe(self) -> T {
        match self {
            Ok(value) => value,
            Err(_) => panic!("fixture operation failed"),
        }
    }
}

impl<T> SafeValue<T> for Option<T> {
    fn safe(self) -> T {
        match self {
            Some(value) => value,
            None => panic!("fixture value missing"),
        }
    }
}

use std::time::{Duration, SystemTime};
use wefton_process::process_identity;
use wefton_process::test_guard::ChildGuard;

fn spawn_reaped_child() -> u32 {
    #[cfg(windows)]
    let mut cmd = {
        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/C", "exit", "0"]);
        cmd
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", "exit 0"]);
        cmd
    };
    let mut child = ChildGuard::spawn(&mut cmd).safe();
    let pid = child.id();
    child.wait().safe();
    pid
}

#[test]
fn p5_start_time_tolerance_is_2000_ms() {
    assert_eq!(
        process_identity::start_time_tolerance(),
        Duration::from_millis(2000)
    );
}

#[test]
fn p5_query_timeouts_are_20s_5s_5s() {
    assert_eq!(
        process_identity::windows_identity_query_timeout(),
        Duration::from_secs(20)
    );
    assert_eq!(
        process_identity::ps_identity_query_timeout(),
        Duration::from_secs(5)
    );
    assert_eq!(
        process_identity::getconf_query_timeout(),
        Duration::from_secs(5)
    );
}

#[test]
fn p5_identity_cache_is_one_second_and_256_entries() {
    assert_eq!(
        process_identity::identity_cache_ttl(),
        Duration::from_secs(1)
    );
    assert_eq!(process_identity::identity_cache_capacity(), 256);
}

#[test]
fn p5_process_exists_true_for_a_live_pid() {
    assert!(process_identity::process_exists(std::process::id()));
}

#[test]
fn p5_process_exists_false_for_a_reaped_child() {
    let pid = spawn_reaped_child();
    assert!(!process_identity::process_exists(pid));
}

#[test]
fn p5_process_exists_true_for_a_live_pid_it_may_not_signal() {
    #[cfg(windows)]
    {
        assert!(process_identity::process_exists(4));
    }
    #[cfg(not(windows))]
    {
        assert!(process_identity::process_exists(1));
    }
}

/// On Linux the value names a process and is no time of day: it carries the
/// order the processes of this boot started in.
#[cfg(target_os = "linux")]
#[test]
fn p5_start_identities_of_this_boot_follow_the_start_order() {
    let own = process_identity::query_process_start_time(std::process::id()).safe();
    assert!(wefton_process::start_identity::is_identity(own));
    let mut command = std::process::Command::new("sh");
    command.args(["-c", "read input"]);
    command.stdin(std::process::Stdio::piped());
    let child = ChildGuard::spawn(&mut command).safe();
    let child_start = process_identity::query_process_start_time(child.id());
    drop(child);
    assert!(child_start.safe() >= own);
}

#[cfg(not(target_os = "linux"))]
#[test]
fn p5_start_time_of_the_current_process_is_plausible() {
    #[cfg(windows)]
    const START_TIME_GRANULARITY: Duration = Duration::from_millis(1);
    #[cfg(not(windows))]
    const START_TIME_GRANULARITY: Duration = Duration::from_secs(2);
    let t1 = process_identity::query_process_start_time(std::process::id()).safe();
    let root = std::env::temp_dir().join(format!("process-start-bracket-{}", std::process::id()));
    std::fs::create_dir(&root).safe();
    let parent_marker = root.join("parent-marker");
    std::fs::write(&parent_marker, b"parent").safe();
    let marker_time = std::fs::metadata(&parent_marker).safe().modified().safe();
    assert!(
        t1 <= marker_time
            .checked_add(START_TIME_GRANULARITY)
            .expect("marker time overflow")
    );
    let t2 = process_identity::query_process_start_time(std::process::id()).safe();
    assert!(process_identity::process_start_times_match(t1, t2, None));
    let before_path = root.join("before");
    let after_path = root.join("after");
    std::fs::write(&before_path, b"before").safe();
    let before = std::fs::metadata(&before_path).safe().modified().safe();
    let mut command = if cfg!(windows) {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "set /p input="]);
        command
    } else {
        let mut command = std::process::Command::new("sh");
        command.args(["-c", "read input"]);
        command
    };
    command.stdin(std::process::Stdio::piped());
    let child = ChildGuard::spawn(&mut command).safe();
    std::fs::write(&after_path, b"after").safe();
    let after = std::fs::metadata(&after_path).safe().modified().safe();
    let child_start = process_identity::query_process_start_time(child.id());
    drop(child);
    let _ = std::fs::remove_dir_all(&root);
    let child_start = child_start.safe();
    assert!(child_start.checked_add(START_TIME_GRANULARITY).safe() >= before);
    assert!(child_start <= after.checked_add(START_TIME_GRANULARITY).safe());
}

#[test]
fn p5_start_time_is_none_for_a_gone_pid() {
    let pid = spawn_reaped_child();
    assert!(process_identity::query_process_start_time(pid).is_none());
}

#[test]
fn p5_start_times_within_tolerance_match() {
    let epoch = SystemTime::UNIX_EPOCH;
    assert!(process_identity::process_start_times_match(
        epoch + Duration::from_millis(10_000),
        epoch + Duration::from_millis(11_999),
        None
    ));
    assert!(process_identity::process_start_times_match(
        epoch + Duration::from_millis(11_999),
        epoch + Duration::from_millis(10_000),
        None
    ));
}

#[test]
fn p5_start_times_beyond_tolerance_differ() {
    let epoch = SystemTime::UNIX_EPOCH;
    assert!(!process_identity::process_start_times_match(
        epoch + Duration::from_millis(10_000),
        epoch + Duration::from_millis(12_001),
        None
    ));
}

#[test]
fn p5_explicit_tolerance_overrides_the_default() {
    let epoch = SystemTime::UNIX_EPOCH;
    assert!(process_identity::process_start_times_match(
        epoch + Duration::from_millis(10_000),
        epoch + Duration::from_millis(10_004),
        Some(Duration::from_millis(5))
    ));
    assert!(!process_identity::process_start_times_match(
        epoch + Duration::from_millis(10_000),
        epoch + Duration::from_millis(10_010),
        Some(Duration::from_millis(5))
    ));
}

#[test]
fn p5_status_match_for_live_pid_with_recorded_start() {
    let pid = std::process::id();
    let q = process_identity::ProcessIdentityQuery {
        pid,
        process_started_at: process_identity::query_process_start_time(pid),
        fresh: false,
    };
    assert_eq!(
        process_identity::process_identity_status(&q),
        process_identity::ProcessIdentityStatus::Match
    );
}

#[test]
fn p5_status_fresh_query_still_matches() {
    let pid = std::process::id();
    let q = process_identity::ProcessIdentityQuery {
        pid,
        process_started_at: process_identity::query_process_start_time(pid),
        fresh: true,
    };
    assert_eq!(
        process_identity::process_identity_status(&q),
        process_identity::ProcessIdentityStatus::Match
    );
}

#[test]
fn p5_status_mismatch_when_recorded_start_differs() {
    let pid = std::process::id();
    let real = process_identity::query_process_start_time(pid).safe();
    let one_hour_before = real - Duration::from_secs(3600);
    let q = process_identity::ProcessIdentityQuery {
        pid,
        process_started_at: Some(one_hour_before),
        fresh: false,
    };
    assert_eq!(
        process_identity::process_identity_status(&q),
        process_identity::ProcessIdentityStatus::Mismatch
    );
}

#[test]
fn p5_status_dead_for_an_exited_pid() {
    let pid = spawn_reaped_child();
    let q = process_identity::ProcessIdentityQuery {
        pid,
        process_started_at: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1)),
        fresh: false,
    };
    assert_eq!(
        process_identity::process_identity_status(&q),
        process_identity::ProcessIdentityStatus::Dead
    );
}

#[test]
fn p5_status_unconfirmed_without_a_recorded_start() {
    let pid = std::process::id();
    let q = process_identity::ProcessIdentityQuery {
        pid,
        process_started_at: None,
        fresh: false,
    };
    assert_eq!(
        process_identity::process_identity_status(&q),
        process_identity::ProcessIdentityStatus::Unconfirmed
    );
}

#[test]
fn edge_process_exists_zero() {
    assert!(!process_identity::process_exists(0));
}

#[test]
fn edge_query_process_start_time_zero_is_none() {
    assert!(process_identity::query_process_start_time(0).is_none());
}

#[test]
fn edge_process_start_times_match_zero_tolerance() {
    let epoch = SystemTime::UNIX_EPOCH;
    let t = epoch + Duration::from_millis(10_000);
    assert!(process_identity::process_start_times_match(
        t,
        t,
        Some(Duration::ZERO)
    ));
    assert!(!process_identity::process_start_times_match(
        t,
        t + Duration::from_millis(1),
        Some(Duration::ZERO)
    ));
}

#[test]
fn edge_process_start_times_match_absent_tolerance() {
    let epoch = SystemTime::UNIX_EPOCH;
    assert!(process_identity::process_start_times_match(
        epoch + Duration::from_millis(10_000),
        epoch + Duration::from_millis(10_500),
        None
    ));
}

#[test]
fn edge_process_identity_status_zero_pid_is_dead() {
    let q = process_identity::ProcessIdentityQuery {
        pid: 0,
        process_started_at: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1)),
        fresh: false,
    };
    assert_eq!(
        process_identity::process_identity_status(&q),
        process_identity::ProcessIdentityStatus::Dead
    );
}

#[test]
fn edge_ps_identity_query_timeout_is_5s() {
    assert_eq!(
        process_identity::ps_identity_query_timeout(),
        Duration::from_secs(5)
    );
}

#[test]
fn edge_getconf_query_timeout_is_5s() {
    assert_eq!(
        process_identity::getconf_query_timeout(),
        Duration::from_secs(5)
    );
}

#[test]
fn edge_identity_cache_capacity_is_256() {
    assert_eq!(process_identity::identity_cache_capacity(), 256);
}

#[test]
fn zzz_p0_zero_children() {
    wefton_process::test_guard::assert_no_leftover_children();
}
