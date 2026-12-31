//! ACCEPTANCE:

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use wefton_state_ports::store::object_lease::{
    ObjectLeaseConfig, ObjectLeasePort, ObjectLiveness, OwnerIdentityProbe, OwnerLiveness,
    live_reason_heartbeat_unexpired, live_reason_lock_held,
};
use wefton_storage::st_store::object_lease::{
    ObjectLeaseService, StaleLeaseRetire, open_object_lease_service,
};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("wefton lease 租賃-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create scratch directory");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct ChildGuard(std::process::Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct TestProbe;

impl OwnerIdentityProbe for TestProbe {
    fn current(&self) -> (u32, Option<SystemTime>) {
        let pid = std::process::id();
        (
            pid,
            wefton_process::process_identity::query_process_start_time(pid),
        )
    }

    fn probe(&self, pid: u32, started_at: Option<SystemTime>) -> OwnerLiveness {
        match wefton_process::process_identity::process_identity_status(
            &wefton_process::process_identity::ProcessIdentityQuery {
                pid,
                process_started_at: started_at,
                fresh: false,
            },
        ) {
            wefton_process::process_identity::ProcessIdentityStatus::Match
            | wefton_process::process_identity::ProcessIdentityStatus::Possible => {
                OwnerLiveness::Alive
            }
            wefton_process::process_identity::ProcessIdentityStatus::Dead => OwnerLiveness::Dead,
            wefton_process::process_identity::ProcessIdentityStatus::Mismatch => {
                OwnerLiveness::Mismatch
            }
            wefton_process::process_identity::ProcessIdentityStatus::Unconfirmed => {
                OwnerLiveness::Unconfirmed
            }
        }
    }
}

fn service_for(dir: &Path, ttl_ms: u64) -> ObjectLeaseService {
    service_with_clock(dir, ttl_ms, Arc::new(wefton_process::clock::NativeClock))
}

fn service_with_clock(
    dir: &Path,
    ttl_ms: u64,
    clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> ObjectLeaseService {
    open_object_lease_service(
        dir.to_path_buf(),
        ObjectLeaseConfig {
            ttl: Duration::from_millis(ttl_ms),
            lock_timeout: Duration::from_secs(10),
        },
        clock,
        Arc::new(TestProbe),
    )
}

fn record_path_for(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.lease"))
}

#[cfg(unix)]
fn lock_path_for(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.lease.lock"))
}

#[cfg(unix)]
fn stage_real_token_loss(dir: &Path, id: &str) {
    std::fs::write(lock_path_for(dir, id), b"foreign-token").expect("clobber lock token");
}

fn record_json(pid: u32, started_ms: Option<u64>, heartbeat_ms: u64, ttl_ms: u64) -> Vec<u8> {
    let started = started_ms.map_or(serde_json::Value::Null, |millis| {
        serde_json::Value::Number(millis.into())
    });
    serde_json::to_vec(&serde_json::json!({
        "version": 1,
        "pid": pid,
        "process_started_at_ms": started,
        "heartbeat_ms": heartbeat_ms,
        "ttl_ms": ttl_ms,
        "nonce": "stale-staged-record",
    }))
    .expect("encode staged record")
}

fn stale_record_json(pid: u32, started_ms: Option<u64>) -> Vec<u8> {
    record_json(pid, started_ms, 1, 1_000)
}

fn released_record_json(
    pid: u32,
    started_ms: Option<u64>,
    heartbeat_ms: u64,
    ttl_ms: u64,
    released_ms: u64,
) -> Vec<u8> {
    let started = started_ms.map_or(serde_json::Value::Null, |millis| {
        serde_json::Value::Number(millis.into())
    });
    serde_json::to_vec(&serde_json::json!({
        "version": 1,
        "pid": pid,
        "process_started_at_ms": started,
        "heartbeat_ms": heartbeat_ms,
        "ttl_ms": ttl_ms,
        "nonce": "stale-staged-record",
        "released_at_ms": released_ms,
    }))
    .expect("encode released record")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("clock after epoch")
        .as_millis() as u64
}

fn record_value(record: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(record).expect("read lease record"))
        .expect("lease record parses")
}

fn millis_of(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .expect("start time after epoch")
        .as_millis() as u64
}

fn wait_for_file(path: &Path, what: &str) {
    let started = std::time::Instant::now();
    while !path.is_file() {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn child_mode() -> Option<String> {
    std::env::var("WEFTON_STORE_LEASE_CHILD").ok()
}

fn child_take_and_wait() {
    let dir = PathBuf::from(std::env::var("WEFTON_STORE_LEASE_DIR").expect("child dir"));
    let id = std::env::var("WEFTON_STORE_LEASE_ID").expect("child id");
    let ttl_ms: u64 = std::env::var("WEFTON_STORE_LEASE_TTL_MS")
        .expect("child ttl")
        .parse()
        .expect("child ttl parses");
    let service = service_for(&dir, ttl_ms);
    let _guard = service.take(&id).expect("child takes lease");
    std::fs::write(dir.join(format!("held-{id}")), b"held").expect("signal held");
    loop {
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn child_sleep() {
    loop {
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn child_hold_record_open() {
    let dir = PathBuf::from(std::env::var("WEFTON_STORE_LEASE_DIR").expect("child dir"));
    let id = std::env::var("WEFTON_STORE_LEASE_ID").expect("child id");
    let record = record_path_for(&dir, &id);
    let held = wefton_storage::st_store::object_lease::open_lease_record_reader(&record)
        .expect("child opens record through production reader");
    std::fs::write(dir.join(format!("held-{id}")), b"held").expect("signal held");
    loop {
        std::thread::sleep(Duration::from_millis(20));
        let _ = held.metadata();
    }
}

fn child_take_and_exit() {
    let dir = PathBuf::from(std::env::var("WEFTON_STORE_LEASE_DIR").expect("child dir"));
    let id = std::env::var("WEFTON_STORE_LEASE_ID").expect("child id");
    let ttl_ms: u64 = std::env::var("WEFTON_STORE_LEASE_TTL_MS")
        .expect("child ttl")
        .parse()
        .expect("child ttl parses");
    let service = service_for(&dir, ttl_ms);
    let guard = service.take(&id).expect("child takes lease");
    std::fs::write(dir.join(format!("held-{id}")), b"held").expect("signal held");
    drop(guard);
}

fn spawn_child(test_name: &str, mode: &str, dir: &Path, id: &str, ttl_ms: u64) -> ChildGuard {
    ChildGuard(
        std::process::Command::new(std::env::current_exe().expect("test executable"))
            .args(["--exact", test_name, "--nocapture"])
            .env("WEFTON_STORE_LEASE_CHILD", mode)
            .env("WEFTON_STORE_LEASE_DIR", dir)
            .env("WEFTON_STORE_LEASE_ID", id)
            .env("WEFTON_STORE_LEASE_TTL_MS", ttl_ms.to_string())
            .spawn()
            .expect("start child"),
    )
}

fn live_reason(liveness: &ObjectLiveness) -> &str {
    match liveness {
        ObjectLiveness::Live { reason } => reason,
        ObjectLiveness::Dead => panic!("expected Live, got Dead"),
        ObjectLiveness::Unknown { reason } => panic!("expected Live, got Unknown({reason})"),
    }
}

fn unknown_reason(liveness: &ObjectLiveness) -> &str {
    match liveness {
        ObjectLiveness::Live { reason } => panic!("expected Unknown, got Live({reason})"),
        ObjectLiveness::Dead => panic!("expected Unknown, got Dead"),
        ObjectLiveness::Unknown { reason } => reason,
    }
}

#[test]
fn lease_l1_other_process_lock_reports_live() {
    if child_mode().as_deref() == Some("take-and-wait") {
        child_take_and_wait();
        return;
    }
    let scratch = Scratch::new("l1");
    let service = service_for(&scratch.0, 60_000);
    let mut child = spawn_child(
        "lease_l1_other_process_lock_reports_live",
        "take-and-wait",
        &scratch.0,
        "l1-obj",
        60_000,
    );
    wait_for_file(&scratch.0.join("held-l1-obj"), "child lease hold");

    std::fs::write(
        record_path_for(&scratch.0, "l1-obj"),
        stale_record_json(4_000_000_000, None),
    )
    .expect("stage stale record");
    let liveness = service.liveness("l1-obj");
    assert_eq!(live_reason(&liveness), live_reason_lock_held());
    child.0.kill().expect("kill child");
    child.0.wait().expect("wait for child");
}

#[test]
fn lease_l2_killed_owner_live_until_ttl_then_dead() {
    if child_mode().as_deref() == Some("take-and-wait") {
        child_take_and_wait();
        return;
    }
    let scratch = Scratch::new("l2");
    let service = service_for(&scratch.0, 10_000);
    let mut child = spawn_child(
        "lease_l2_killed_owner_live_until_ttl_then_dead",
        "take-and-wait",
        &scratch.0,
        "l2-obj",
        10_000,
    );
    wait_for_file(&scratch.0.join("held-l2-obj"), "child lease hold");

    child.0.kill().expect("kill child");
    child.0.wait().expect("wait for child");
    let liveness = service.liveness("l2-obj");
    assert!(
        matches!(liveness, ObjectLiveness::Live { .. }),
        "expected Live while heartbeat < TTL, got {liveness:?}"
    );
    // The child may have renewed its lease before it died. Observe its final
    // persisted heartbeat, keeping the native process probe and lock checks.
    let record = record_value(&record_path_for(&scratch.0, "l2-obj"));
    let heartbeat = record["heartbeat_ms"].as_u64().expect("stored heartbeat");
    let ttl = record["ttl_ms"].as_u64().expect("stored TTL");
    assert_eq!(ttl, 10_000);
    let expires = heartbeat.checked_add(ttl).expect("lease deadline");
    let observe = |at_ms| {
        let at = SystemTime::UNIX_EPOCH + Duration::from_millis(at_ms);
        let clock = Arc::new(wefton_process::clock::FrozenClock::at(at));
        service_with_clock(&scratch.0, ttl, clock).liveness("l2-obj")
    };
    assert_eq!(
        live_reason(&observe(expires - 1)),
        live_reason_heartbeat_unexpired()
    );
    for at in [expires, expires + 1] {
        assert_eq!(observe(at), ObjectLiveness::Dead, "lease at {at} ms");
    }
}

#[test]
fn lease_l3_corrupt_and_unreadable_report_unknown_with_reason() {
    let scratch = Scratch::new("l3");
    let service = service_for(&scratch.0, 60_000);
    std::fs::write(record_path_for(&scratch.0, "bad"), b"{ torn json").expect("stage corrupt");
    let corrupt = service.liveness("bad");
    assert_eq!(unknown_reason(&corrupt), "lease_corrupt");
    assert!(!unknown_reason(&corrupt).is_empty());
    std::fs::create_dir(record_path_for(&scratch.0, "dir")).expect("stage directory");
    let unreadable = service.liveness("dir");
    assert_eq!(unknown_reason(&unreadable), "lease_unreadable");
    let missing = service.liveness("never-taken");
    assert_eq!(unknown_reason(&missing), "no_lease_record");
    let invalid = service.liveness("../escape");
    assert_eq!(unknown_reason(&invalid), "invalid_object_id");
}

#[test]
fn lease_l4_allocate_before_object_dir_returns_live() {
    let scratch = Scratch::new("l4");
    let service = service_for(&scratch.0, 60_000);
    let guard = service
        .take("l4-obj")
        .expect("take must succeed at allocate");
    std::fs::write(
        record_path_for(&scratch.0, "l4-obj"),
        stale_record_json(4_000_000_000, None),
    )
    .expect("stage stale record");
    let before = service.liveness("l4-obj");
    assert_eq!(live_reason(&before), live_reason_lock_held());
    let object_dir = scratch.0.join("objects").join("l4-obj");
    std::fs::create_dir_all(&object_dir).expect("create object directory");
    let after = service.liveness("l4-obj");
    assert_eq!(live_reason(&after), live_reason_lock_held());
    drop(guard);
}

#[test]
fn lease_l5_pid_reuse_start_time_mismatch_is_not_owner() {
    if child_mode().as_deref() == Some("sleep") {
        child_sleep();
        return;
    }
    let scratch = Scratch::new("l5");
    let service = service_for(&scratch.0, 60_000);
    let child = spawn_child(
        "lease_l5_pid_reuse_start_time_mismatch_is_not_owner",
        "sleep",
        &scratch.0,
        "l5-obj",
        60_000,
    );
    let pid = child.0.id();
    let actual = wefton_process::process_identity::query_process_start_time(pid)
        .expect("live child must have a readable start time");
    std::fs::write(
        record_path_for(&scratch.0, "l5-obj"),
        stale_record_json(pid, Some(millis_of(actual) + 3_600_000)),
    )
    .expect("stage reused-pid record");
    let liveness = service.liveness("l5-obj");
    assert!(
        matches!(liveness, ObjectLiveness::Dead),
        "expected Dead for a reused pid, got {liveness:?}"
    );
    std::fs::write(
        record_path_for(&scratch.0, "l5-obj"),
        stale_record_json(pid, Some(millis_of(actual))),
    )
    .expect("stage true-owner record");
    let liveness = service.liveness("l5-obj");
    assert!(
        matches!(liveness, ObjectLiveness::Live { .. }),
        "expected Live for the true owner, got {liveness:?}"
    );
}

#[test]
fn lease_release_retires_record_and_frees_retake() {
    let scratch = Scratch::new("release");
    let service = service_for(&scratch.0, 60_000);
    let guard = service.take("rel-obj").expect("take lease");
    assert!(matches!(
        service.liveness("rel-obj"),
        ObjectLiveness::Live { .. }
    ));
    let taken = record_value(&record_path_for(&scratch.0, "rel-obj"));
    guard.release().expect("release lease");

    let released = record_value(&record_path_for(&scratch.0, "rel-obj"));
    assert!(
        released
            .get("released_at_ms")
            .is_some_and(|stamp| stamp.is_number()),
        "release must write a release stamp, got {released}"
    );
    assert_eq!(
        released.get("pid"),
        taken.get("pid"),
        "marker keeps the owner pid"
    );
    assert_eq!(
        released.get("nonce"),
        taken.get("nonce"),
        "marker keeps the owner nonce"
    );
    assert!(matches!(service.liveness("rel-obj"), ObjectLiveness::Dead));
    let guard = service.take("rel-obj").expect("retake lease");
    guard.heartbeat().expect("heartbeat on retaken lease");
    drop(guard);
}

#[test]
fn lease_dropped_guard_expires_by_ttl() {
    if child_mode().as_deref() == Some("take-and-exit") {
        child_take_and_exit();
        return;
    }

    let scratch = Scratch::new("drop");
    let short = service_for(&scratch.0, 3_000);
    let mut child = spawn_child(
        "lease_dropped_guard_expires_by_ttl",
        "take-and-exit",
        &scratch.0,
        "drop-obj",
        3_000,
    );
    wait_for_file(&scratch.0.join("held-drop-obj"), "child lease hold");
    child.0.wait().expect("wait for child exit");
    assert!(matches!(
        short.liveness("drop-obj"),
        ObjectLiveness::Live { .. }
    ));
    let started = std::time::Instant::now();
    loop {
        let liveness = short.liveness("drop-obj");
        if matches!(liveness, ObjectLiveness::Dead) {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "dropped guard must expire by TTL, last: {liveness:?}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn windows_second_process_reads_held_lease_as_live() {
    if child_mode().as_deref() == Some("take-and-wait") {
        child_take_and_wait();
        return;
    }
    let scratch = Scratch::new("second-reader");
    let service = service_for(&scratch.0, 60_000);
    let mut child = spawn_child(
        "windows_second_process_reads_held_lease_as_live",
        "take-and-wait",
        &scratch.0,
        "win-obj",
        60_000,
    );
    wait_for_file(&scratch.0.join("held-win-obj"), "child lease hold");
    std::fs::write(
        record_path_for(&scratch.0, "win-obj"),
        stale_record_json(4_000_000_000, None),
    )
    .expect("stage stale record");
    let liveness = service.liveness("win-obj");
    assert_eq!(live_reason(&liveness), live_reason_lock_held());
    child.0.kill().expect("kill child");
    child.0.wait().expect("wait for child");
}

#[test]
fn lease_unknown_edges_report_precisely() {
    let scratch = Scratch::new("edges");
    let service = service_for(&scratch.0, 60_000);

    std::fs::create_dir(scratch.0.join("edge-obj.lease.lock")).expect("stage lock directory");
    std::fs::write(
        record_path_for(&scratch.0, "edge-obj"),
        stale_record_json(4_000_000_000, None),
    )
    .expect("stage stale record");
    let lock_failed = service.liveness("edge-obj");
    assert_eq!(unknown_reason(&lock_failed), "lease_lock_unreadable");
    std::fs::remove_dir(scratch.0.join("edge-obj.lease.lock")).expect("clear lock directory");

    let live_pid = std::process::id();
    assert!(wefton_process::process_identity::process_exists(live_pid));
    std::fs::write(
        record_path_for(&scratch.0, "edge-obj"),
        stale_record_json(live_pid, None),
    )
    .expect("stage unconfirmed owner record");
    let owner_unknown = service.liveness("edge-obj");
    assert_eq!(unknown_reason(&owner_unknown), "owner_unconfirmed");

    let future_ms = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .expect("clock after epoch")
        .as_millis() as u64
        + 3_600_000;
    std::fs::write(
        record_path_for(&scratch.0, "edge-obj"),
        record_json(4_000_000_000, None, future_ms, 60_000),
    )
    .expect("stage future heartbeat record");
    let skewed = service.liveness("edge-obj");
    assert!(matches!(skewed, ObjectLiveness::Live { .. }));
}

#[test]
fn lease_live_take_is_refused() {
    use wefton_foundation::core_error::JsonValue;
    let scratch = Scratch::new("live-refuse");
    let service = service_for(&scratch.0, 60_000);
    let guard = service.take("live-obj").expect("take lease");

    drop(guard);
    let staged =
        std::fs::read(record_path_for(&scratch.0, "live-obj")).expect("read staged record");
    let refused = match service.take("live-obj") {
        Err(error) => error,
        Ok(_) => panic!("take of a live lease must be refused"),
    };
    assert_eq!(
        refused.details.get("reason"),
        Some(&JsonValue::String("lease_live".to_string()))
    );
    let kept = std::fs::read(record_path_for(&scratch.0, "live-obj")).expect("live record kept");
    assert_eq!(staged, kept, "a refused take must keep the live record");
}

#[test]
fn lease_take_unknown_owner_refused_corrupt_refused_missing_succeeds() {
    use wefton_foundation::core_error::JsonValue;
    let scratch = Scratch::new("take-unknown");
    let service = service_for(&scratch.0, 60_000);
    let live_pid = std::process::id();
    assert!(wefton_process::process_identity::process_exists(live_pid));
    std::fs::write(
        record_path_for(&scratch.0, "unknown-obj"),
        stale_record_json(live_pid, None),
    )
    .expect("stage unconfirmed owner record");
    let staged =
        std::fs::read(record_path_for(&scratch.0, "unknown-obj")).expect("read staged record");
    let refused = match service.take("unknown-obj") {
        Err(error) => error,
        Ok(_) => panic!("take of a lease with an unconfirmed owner must be refused"),
    };
    assert_eq!(
        refused.details.get("reason"),
        Some(&JsonValue::String("owner_unconfirmed".to_string()))
    );
    let kept = std::fs::read(record_path_for(&scratch.0, "unknown-obj")).expect("old record kept");
    assert_eq!(staged, kept, "a refused take must keep the old record");
    std::fs::write(record_path_for(&scratch.0, "corrupt-obj"), b"{ torn json")
        .expect("stage corrupt record");
    let refused = match service.take("corrupt-obj") {
        Err(error) => error,
        Ok(_) => panic!("take of a corrupt lease must be refused"),
    };
    assert_eq!(
        refused.details.get("reason"),
        Some(&JsonValue::String("lease_corrupt".to_string()))
    );
    let kept = std::fs::read(record_path_for(&scratch.0, "corrupt-obj")).expect("corrupt kept");
    assert_eq!(
        kept, b"{ torn json",
        "a refused take must keep the corrupt record"
    );
    let guard = service
        .take("fresh-obj")
        .expect("take on a missing record must succeed");
    assert!(matches!(
        service.liveness("fresh-obj"),
        ObjectLiveness::Live { .. }
    ));
    guard.release().expect("release fresh lease");
}

#[test]
fn lease_replace_lands_while_second_process_holds_record_open() {
    if child_mode().as_deref() == Some("hold-record-open") {
        child_hold_record_open();
        return;
    }
    let scratch = Scratch::new("replace-open");
    let service = service_for(&scratch.0, 60_000);
    let guard = service.take("open-obj").expect("take lease");
    let record = record_path_for(&scratch.0, "open-obj");

    let taken: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&record).expect("read taken record"))
            .expect("taken record parses");
    let mut staged = taken.clone();
    staged["heartbeat_ms"] = serde_json::Value::Number(1.into());
    std::fs::write(
        &record,
        serde_json::to_vec(&staged).expect("encode staged record"),
    )
    .expect("stage old heartbeat");
    let staged_ms = staged
        .get("heartbeat_ms")
        .and_then(|heartbeat| heartbeat.as_u64())
        .expect("staged heartbeat parses");
    let mut child = spawn_child(
        "lease_replace_lands_while_second_process_holds_record_open",
        "hold-record-open",
        &scratch.0,
        "open-obj",
        60_000,
    );
    wait_for_file(&scratch.0.join("held-open-obj"), "child record hold");
    guard
        .heartbeat()
        .expect("heartbeat must replace the record while a reader holds it open");
    let bytes = std::fs::read(&record).expect("read replaced record");
    let value: serde_json::Value = serde_json::from_slice(&bytes).expect("replaced record parses");
    let new_ms = value
        .get("heartbeat_ms")
        .and_then(|heartbeat| heartbeat.as_u64())
        .expect("new heartbeat parses");
    assert!(
        new_ms > staged_ms,
        "heartbeat must advance past the staged value, staged {staged_ms}, got {new_ms}"
    );
    assert_eq!(
        value.get("nonce"),
        staged.get("nonce"),
        "replace keeps the guard nonce"
    );
    child.0.kill().expect("kill child");
    child.0.wait().expect("wait for child");
    drop(guard);
    assert!(
        matches!(service.liveness("open-obj"), ObjectLiveness::Live { .. }),
        "replaced lease must stay live"
    );
}

// Keep the case names at the binary root (also used by --exact child runs).
include!("u_store_lease/retirement.rs");
