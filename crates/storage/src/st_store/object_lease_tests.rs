use super::*;
use wefton_state_ports::store::object_lease::{ObjectLeaseConfig, ObjectLiveness};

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

fn service_for(dir: &Path) -> ObjectLeaseService {
    open_object_lease_service(
        dir.to_path_buf(),
        ObjectLeaseConfig {
            ttl: Duration::from_millis(60_000),
            lock_timeout: Duration::from_secs(10),
        },
        Arc::new(wefton_process::clock::NativeClock),
        Arc::new(TestProbe),
    )
}

fn scratch(name: &str) -> PathBuf {
    let path =
        std::env::temp_dir().join(format!("wefton-lease-unit-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("create scratch directory");
    path
}

#[test]
fn lease_release_unlock_failure_leaves_released_marker() {
    use wefton_foundation::core_error::JsonValue;
    let dir = scratch("unlock-fail");
    let service = service_for(&dir);
    let guard = service.take("unlock-obj").expect("take lease");
    let record = record_path(&dir, "unlock-obj");
    crate::st_store::set_unlock_failure_for_test(true);
    let failed = match guard.release() {
        Err(error) => error,
        Ok(()) => panic!("release with a failing unlock must fail"),
    };
    crate::st_store::set_unlock_failure_for_test(false);
    assert_eq!(
        failed.details.get("reason"),
        Some(&JsonValue::String("lock_unlock_failed".to_string()))
    );
    let released: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&record).expect("read released record"))
            .expect("released record parses");
    assert!(
        released
            .get("released_at_ms")
            .is_some_and(serde_json::Value::is_number),
        "unlock failure must leave the released marker, got {released}"
    );
    assert!(matches!(
        service.liveness("unlock-obj"),
        ObjectLiveness::Dead
    ));
    let guard = service
        .take("unlock-obj")
        .expect("take after failed-unlock release");
    guard.release().expect("release retaken lease");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn lease_heartbeat_fails_when_the_parent_directory_sync_fails() {
    use wefton_foundation::core_error::JsonValue;
    let dir = scratch("sync-dir-fail");
    let service = service_for(&dir);
    let guard = service.take("sync-dir-obj").expect("take lease");
    SYNC_DIR_FAILURE_FOR_TEST.with(|flag| flag.set(true));
    let failed = guard.heartbeat();
    SYNC_DIR_FAILURE_FOR_TEST.with(|flag| flag.set(false));
    let failed = failed.expect_err("heartbeat must fail while the parent sync fails");
    assert_eq!(
        failed.details.get("reason"),
        Some(&JsonValue::String("lease_unreadable".to_string()))
    );
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn crmaint02_release_marker() {
    let dir = scratch("transient-release");
    let service = service_for(&dir);
    let guard = service.take("release-obj").unwrap();
    FAIL_ONCE.with(|flag| flag.set(true));
    let _ = guard.release();
    service
        .take("release-obj")
        .expect("a single failed marker write must not strand the owner")
        .release()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn lease_release_marker_write_failure_keeps_old_record() {
    let dir = scratch("release-write-fail");
    let service = service_for(&dir);
    let guard = service.take("write-fail-obj").expect("take lease");
    let record = record_path(&dir, "write-fail-obj");
    let before = std::fs::read(&record).expect("read old record");
    REPLACE_FAILURE_FOR_TEST.with(|flag| flag.set(true));
    let failed = guard.release();
    REPLACE_FAILURE_FOR_TEST.with(|flag| flag.set(false));
    assert!(
        failed.is_err(),
        "release must fail while the marker write fails"
    );
    assert_eq!(
        std::fs::read(&record).expect("old record must stay"),
        before,
        "a failed marker write must keep the old record"
    );
    assert!(matches!(
        service.liveness("write-fail-obj"),
        ObjectLiveness::Live { .. }
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn lease_replace_failure_keeps_old_record_and_removes_only_own_temp() {
    let dir = scratch("replace-fail");
    let service = service_for(&dir);
    let guard = service.take("replace-obj").expect("take lease");
    let record = record_path(&dir, "replace-obj");
    let before = std::fs::read(&record).expect("read old record");
    REPLACE_FAILURE_FOR_TEST.with(|flag| flag.set(true));
    let failed = guard.heartbeat();
    REPLACE_FAILURE_FOR_TEST.with(|flag| flag.set(false));
    assert!(
        failed.is_err(),
        "heartbeat must fail while the replace step fails"
    );
    assert_eq!(
        std::fs::read(&record).expect("old record must stay"),
        before,
        "a failed replace must keep the old record"
    );
    let litter: Vec<String> = std::fs::read_dir(&dir)
        .expect("read lease directory")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tmp."))
        .collect();
    assert!(
        litter.is_empty(),
        "own temp must be removed, left: {litter:?}"
    );
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

fn stage_real_token_loss(guard: &ObjectLeaseGuard, lock_file: &Path) {
    {
        let mut held = guard.lock.handle.lock().expect("held handle guard");
        held.as_mut()
            .expect("held handle")
            .unlock()
            .expect("unlock for staging");
    }
    std::fs::write(lock_file, b"foreign-token").expect("replace lock token while unlocked");
    {
        let mut held = guard.lock.handle.lock().expect("held handle guard");
        held.as_mut()
            .expect("held handle")
            .try_lock()
            .expect("re-lock for staging");
    }
}

#[test]
fn lease_release_with_real_token_loss_keeps_record() {
    use wefton_foundation::core_error::JsonValue;
    let dir = scratch("release-token-loss");
    let service = service_for(&dir);
    let guard = service
        .take_locked("lost-obj", SystemTime::now())
        .expect("take lease");
    let record = record_path(&dir, "lost-obj");
    let staged = std::fs::read(&record).expect("read taken record");
    stage_real_token_loss(&guard, &lock_path(&dir, "lost-obj"));
    let failed = match guard.release() {
        Err(error) => error,
        Ok(()) => panic!("release with a lost lock must fail"),
    };
    assert_eq!(
        failed.details.get("reason"),
        Some(&JsonValue::String("lock_ownership_lost".to_string()))
    );
    assert_eq!(
        std::fs::read(&record).expect("record kept on failed release"),
        staged,
        "a failed release must keep the record"
    );
    assert!(matches!(
        service.liveness("lost-obj"),
        ObjectLiveness::Live { .. }
    ));
    let refused = match service.take("lost-obj") {
        Err(error) => error,
        Ok(_) => panic!("take after a failed release must be refused"),
    };
    assert_eq!(
        refused.details.get("reason"),
        Some(&JsonValue::String("lease_live".to_string()))
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn lease_heartbeat_with_real_token_loss_keeps_record() {
    use wefton_foundation::core_error::JsonValue;
    let dir = scratch("heartbeat-token-loss");
    let service = service_for(&dir);
    let guard = service
        .take_locked("hb-lost-obj", SystemTime::now())
        .expect("take lease");
    let record = record_path(&dir, "hb-lost-obj");
    let staged = std::fs::read(&record).expect("read taken record");
    stage_real_token_loss(&guard, &lock_path(&dir, "hb-lost-obj"));
    let failed = match guard.heartbeat() {
        Err(error) => error,
        Ok(()) => panic!("heartbeat with a lost lock must fail"),
    };
    assert_eq!(
        failed.details.get("reason"),
        Some(&JsonValue::String("lease_lock_lost".to_string()))
    );
    assert_eq!(
        std::fs::read(&record).expect("record kept on failed heartbeat"),
        staged,
        "a failed heartbeat must keep the record"
    );
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn lease_directory_is_created_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let mode_of = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    let dir = scratch("owner-only-take");
    std::fs::remove_dir_all(&dir).unwrap();
    let service = service_for(&dir);
    let guard = service.take("owned-obj").expect("take lease");
    assert_eq!(mode_of(&dir), 0o700);
    guard.release().expect("release lease");
    let retired = scratch("owner-only-retire");
    std::fs::remove_dir_all(&retired).unwrap();
    let service = service_for(&retired);
    let _ = service.retire_stale_lease_record("stale-obj");
    assert_eq!(mode_of(&retired), 0o700);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&retired);
}
