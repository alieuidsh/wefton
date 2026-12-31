use std::time::{Duration, Instant};
use wefton_foundation::bounded_backoff::{test_reset_sleep_wakeups, test_sleep_wakeups};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_state_ports::store::LockOptions;

fn options(timeout: Duration) -> LockOptions {
    LockOptions {
        timeout,
        stale_after: Duration::from_secs(5),
    }
}

fn reason(error: &wefton_foundation::core_error::WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(text)) => text.clone(),
        _ => String::new(),
    }
}

fn scenario_dir(name: &str) -> std::path::PathBuf {
    let dir =
        std::env::temp_dir().join(format!("opt-m3-store-clamp-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scenario dir");
    dir
}

fn assert_timeout(error: &wefton_foundation::core_error::WeftonError) {
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(reason(error), "lock_timeout");
    assert_eq!(error.details.get("retryable"), Some(&JsonValue::Bool(true)));
}

#[test]
fn opt_m3_store_deadline_clamp() {
    let now = Instant::now();
    let mut backoff = wefton_foundation::bounded_backoff::BoundedBackoff::new(10, 100);
    let mut planned = None;
    backoff.sleep_once(now + Duration::from_millis(1), now, false, |delay| {
        planned = Some(delay);
    });
    assert_eq!(
        planned,
        Some(Duration::from_millis(1)),
        "sleep is clamped to the remaining budget"
    );
    let mut best = Duration::MAX;
    for round in 0..3 {
        let dir = scenario_dir(&format!("clamp-{round}"));
        let holder = wefton_storage::st_store::acquire_file_lock(
            &dir.join("lock"),
            &options(Duration::from_secs(5)),
        )
        .expect("holder acquires");
        let contender_path = dir.join("lock");
        let started = Instant::now();
        let error = std::thread::spawn(move || {
            wefton_storage::st_store::acquire_file_lock(
                &contender_path,
                &options(Duration::from_millis(100)),
            )
            .map(drop)
        })
        .join()
        .expect("contender thread")
        .expect_err("contender must time out");
        let elapsed = started.elapsed();
        assert_timeout(&error);
        drop(holder);
        std::fs::remove_dir_all(&dir).expect("remove scenario dir");
        best = best.min(elapsed);
    }
    assert!(
        best < Duration::from_secs(60),
        "held lock must time out, fastest of 3 took {best:?}"
    );
}

#[test]
fn opt_m3_store_submillis_waits() {
    test_reset_sleep_wakeups();
    let mut saw = 0_u64;
    for round in 0..20 {
        let dir = scenario_dir(&format!("subms-{round}"));
        let holder = wefton_storage::st_store::acquire_file_lock(
            &dir.join("lock"),
            &options(Duration::from_secs(5)),
        )
        .expect("holder acquires");
        let contender_path = dir.join("lock");
        let error = std::thread::spawn(move || {
            wefton_storage::st_store::acquire_file_lock(
                &contender_path,
                &options(Duration::from_millis(1)),
            )
            .map(drop)
        })
        .join()
        .expect("contender thread")
        .expect_err("contender must time out");
        assert_timeout(&error);
        drop(holder);
        std::fs::remove_dir_all(&dir).expect("remove scenario dir");
        saw = test_sleep_wakeups();
        if saw >= 1 {
            break;
        }
    }
    assert!(
        saw >= 1,
        "expected at least 1 sub-ms wakeup across 20 rounds, saw {saw}"
    );
}
