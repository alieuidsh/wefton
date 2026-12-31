use std::time::Duration;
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
    let dir = std::env::temp_dir().join(format!(
        "opt-m3-store-backoff-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scenario dir");
    dir
}

#[test]
fn opt_m3_store_lock_backoff() {
    let dir = scenario_dir("contended");
    let path = dir.join("lock");
    let holder =
        wefton_storage::st_store::acquire_file_lock(&path, &options(Duration::from_secs(5)))
            .expect("holder acquires");
    test_reset_sleep_wakeups();
    let start = std::time::Instant::now();
    let contender_path = path.clone();
    let contender = std::thread::spawn(move || {
        wefton_storage::st_store::acquire_file_lock(
            &contender_path,
            &options(Duration::from_secs(120)),
        )
        .map(drop)
    });

    while test_sleep_wakeups() == 0 {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "contender did not enter backoff"
        );
        std::thread::sleep(Duration::from_millis(1));
    }

    std::thread::sleep(Duration::from_secs(1));
    drop(holder);
    contender
        .join()
        .expect("contender thread")
        .expect("contender acquires");
    let wakeups = test_sleep_wakeups();
    assert!(
        (1..=15).contains(&wakeups),
        "expected 1..=15 wakeups during 1 s contention, saw {wakeups}"
    );
    std::fs::remove_dir_all(&dir).expect("remove scenario dir");

    let dir = scenario_dir("timeout");
    let path = dir.join("lock");
    let holder =
        wefton_storage::st_store::acquire_file_lock(&path, &options(Duration::from_secs(5)))
            .expect("holder acquires");
    let contender_path = path.clone();
    let error = std::thread::spawn(move || {
        wefton_storage::st_store::acquire_file_lock(
            &contender_path,
            &options(Duration::from_millis(200)),
        )
        .map(drop)
    })
    .join()
    .expect("contender thread")
    .expect_err("contender must time out");
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(reason(&error), "lock_timeout");
    assert_eq!(error.details.get("retryable"), Some(&JsonValue::Bool(true)));
    drop(holder);
    std::fs::remove_dir_all(&dir).expect("remove scenario dir");
}
