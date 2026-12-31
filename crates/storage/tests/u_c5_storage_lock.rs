use std::path::{Path, PathBuf};
use std::time::Duration;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{AdvisoryLock, LockOptions};
use wefton_storage::st_store::acquire_file_lock;

struct Scratch(PathBuf);
impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("wefton-lock-{}-{name}", std::process::id()));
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
fn options() -> LockOptions {
    LockOptions {
        timeout: Duration::from_millis(200),
        stale_after: Duration::from_millis(50),
    }
}
fn contended(path: &Path, options: &LockOptions) -> Result<(), WeftonError> {
    let path = path.to_path_buf();
    let options = options.clone();
    std::thread::spawn(move || acquire_file_lock(&path, &options).map(drop))
        .join()
        .expect("contender thread")
}
fn acquired(path: &Path) -> wefton_storage::st_store::FileLock {
    acquire_file_lock(path, &options()).unwrap_or_else(|_| panic!("expected lock"))
}
fn assert_timeout(error: &WeftonError) {
    assert_eq!(error.code, ErrorCode::IoError);
    assert!(error.details.get("reason") == Some(&JsonValue::String("lock_timeout".to_string())));
    assert!(error.details.get("retryable") == Some(&JsonValue::Bool(true)));
}

#[test]
fn lock_contention_times_out() {
    let scratch = Scratch::new("contend");
    let path = scratch.0.join("lock");
    let held = acquired(&path);
    assert!(path.is_file(), "file exists after first acquire");
    let error = match contended(&path, &options()) {
        Err(error) => error,
        Ok(_) => panic!("expected timeout"),
    };
    assert_eq!(error.code, ErrorCode::IoError);
    assert_timeout(&error);
    assert!(path.is_file(), "file exists after failed acquire");
    drop(held);
    assert!(path.is_file(), "file exists after drop");
}

#[test]
fn lock_release_allows_reacquire() {
    let scratch = Scratch::new("release");
    let path = scratch.0.join("lock");
    let held = acquired(&path);
    assert!(path.is_file(), "file exists after first acquire");
    let first_token = if cfg!(windows) {
        None
    } else {
        Some(std::fs::read(&path).expect("read first token"))
    };
    Box::new(held)
        .release()
        .unwrap_or_else(|_| panic!("release failed"));
    assert!(path.is_file(), "released lock file must persist");
    assert!(std::fs::read(&path).expect("read released lock").is_empty());
    let held = acquired(&path);
    assert!(path.is_file(), "file exists after second acquire");
    if let Some(first_token) = first_token {
        let second_token = std::fs::read(&path).expect("read second token");
        assert!(
            !first_token.is_empty() && !second_token.is_empty() && first_token != second_token,
            "reacquisition must use a new token"
        );
    } else {
        assert!(
            std::fs::metadata(&path).expect("stat second token").len() > 0,
            "second token must be nonempty"
        );
        held.touch()
            .unwrap_or_else(|_| panic!("second token must belong to holder"));
    }
    drop(held);
    assert!(path.is_file(), "file exists after second drop");
}

#[test]
fn lock_drop_allows_reacquire() {
    let scratch = Scratch::new("drop");
    let path = scratch.0.join("lock");
    let held = acquired(&path);
    assert!(path.is_file(), "file exists after first acquire");
    drop(held);
    assert!(path.is_file(), "file exists after first drop");
    let held = acquired(&path);
    assert!(path.is_file(), "file exists after second acquire");
    drop(held);
    assert!(path.is_file(), "file exists after second drop");
}

#[test]
fn lock_touch_preserves_token() {
    let scratch = Scratch::new("touch");
    let path = scratch.0.join("lock");
    let held = acquired(&path);
    assert!(path.is_file(), "file exists after acquire");
    assert!(std::fs::metadata(&path).expect("stat lock").len() > 0);
    let old_time = std::time::UNIX_EPOCH + Duration::from_secs(1);
    let metadata_handle = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap_or_else(|error| panic!("metadata handle open failed: {:?}", error.kind()));
    metadata_handle
        .set_modified(old_time)
        .unwrap_or_else(|error| panic!("set_modified failed: {:?}", error.kind()));
    drop(metadata_handle);
    let before = std::fs::metadata(&path)
        .and_then(|metadata| metadata.modified())
        .unwrap_or_else(|error| panic!("read old modification time failed: {:?}", error.kind()));
    assert!(
        before == old_time,
        "modification time must match the old instant"
    );
    held.touch().unwrap_or_else(|_| panic!("touch failed"));
    let after = std::fs::metadata(&path)
        .and_then(|metadata| metadata.modified())
        .unwrap_or_else(|error| {
            panic!(
                "read refreshed modification time failed: {:?}",
                error.kind()
            )
        });
    assert!(after > old_time, "touch must refresh the modification time");
    held.touch()
        .unwrap_or_else(|_| panic!("second touch failed"));
    drop(held);
    assert!(path.is_file(), "file exists after drop");
    assert!(std::fs::read(&path).expect("read released lock").is_empty());
}

#[test]
fn lock_lost_handle_preserves_successor() {
    let scratch = Scratch::new("successor");
    let path = scratch.0.join("lock");
    let former = acquired(&path);
    assert!(path.is_file(), "file exists after first acquire");
    Box::new(former)
        .release()
        .unwrap_or_else(|_| panic!("release former lock"));
    assert!(path.is_file(), "file exists after first release");
    let successor = acquired(&path);
    assert!(path.is_file(), "file exists after successor acquire");
    successor
        .touch()
        .unwrap_or_else(|_| panic!("successor touch failed"));
    let error = match contended(&path, &options()) {
        Err(error) => error,
        Ok(_) => panic!("successor lost lock"),
    };
    assert_timeout(&error);
    assert!(path.is_file(), "file exists after failed acquire");
    successor
        .touch()
        .unwrap_or_else(|_| panic!("successor token was cleared"));
    drop(successor);
    assert!(path.is_file(), "file exists after successor drop");
    assert!(std::fs::read(&path).expect("read released lock").is_empty());
}

#[test]
fn lock_cross_process_crash_recovery() {
    if let Some(dir) = std::env::var_os("WEFTON_LOCK_CHILD_DIR") {
        let path = PathBuf::from(dir);
        let _held = acquired(&path.join("lock"));
        std::fs::write(path.join("held"), b"held").expect("signal held");
        assert!(
            path.join("lock").is_file(),
            "file exists after child acquire"
        );
        loop {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let scratch = Scratch::new("cross-process");
    let path = scratch.0.join("lock");
    let mut child = ChildGuard(
        std::process::Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "lock_cross_process_crash_recovery",
                "--nocapture",
            ])
            .env("WEFTON_LOCK_CHILD_DIR", &scratch.0)
            .spawn()
            .expect("start child"),
    );
    let started = std::time::Instant::now();
    while !scratch.0.join("held").is_file() {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "timed out waiting for child lock"
        );
        assert!(
            child.0.try_wait().expect("check child").is_none(),
            "child exited before acquiring lock"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(path.is_file(), "file exists after child acquire");
    let error = match acquire_file_lock(&path, &options()) {
        Err(error) => error,
        Ok(_) => panic!("expected timeout"),
    };
    assert_timeout(&error);
    assert!(path.is_file(), "file exists after failed acquire");
    child.0.kill().expect("kill child");
    assert!(path.is_file(), "file exists after kill");
    child.0.wait().expect("wait for child");
    let stale = std::fs::read(&path).expect("read stale token");
    assert!(!stale.is_empty(), "crashed holder must leave a token");
    let held = acquired(&path);
    assert!(path.is_file(), "file exists after recovery acquire");
    held.touch()
        .unwrap_or_else(|_| panic!("new owner token invalid"));
    assert!(path.is_file(), "crashed holder must be recoverable");
    drop(held);
    assert!(path.is_file(), "file exists after recovery drop");
    assert!(std::fs::read(&path).expect("read released lock").is_empty());
}

#[test]
fn lock_empty_path_fails() {
    let error = match acquire_file_lock(Path::new(""), &options()) {
        Err(error) => error,
        Ok(_) => panic!("expected path refusal"),
    };
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details,
        std::collections::BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String("lock_path_not_absolute".to_string()),
        )])
    );
}

#[test]
fn lock_whitespace_name_works() {
    let scratch = Scratch::new("whitespace");
    let path = scratch.0.join("   ");
    if cfg!(windows) {
        let error = match acquire_file_lock(&path, &options()) {
            Err(error) => error,
            Ok(_) => panic!("directory must not be a lock file"),
        };
        assert_eq!(error.code, ErrorCode::IoError);
    } else {
        let held = acquired(&path);
        assert!(path.is_file());
        drop(held);
        assert!(std::fs::read(&path).expect("read released lock").is_empty());
    }
}

#[test]
fn lock_unicode_name_works() {
    let scratch = Scratch::new("unicode");
    let path = scratch.0.join("鎖.lock");
    let held = acquired(&path);
    assert!(path.is_file());
    drop(held);
    assert!(std::fs::read(&path).expect("read released lock").is_empty());
}

#[test]
fn lock_missing_parent_fails() {
    let scratch = Scratch::new("missing");
    let path = scratch.0.join("missing").join("lock");
    let error = match acquire_file_lock(&path, &options()) {
        Err(error) => error,
        Ok(_) => panic!("expected open failure"),
    };
    assert_eq!(error.code, ErrorCode::IoError);
    assert!(
        error.details.get("reason") == Some(&JsonValue::String("lock_open_failed".to_string()))
    );
    assert_eq!(
        error.details.get("path"),
        Some(&JsonValue::String("lock".to_string()))
    );
    assert!(!path.exists());
}

#[test]
fn lock_zero_timeout_on_contended_lock() {
    let scratch = Scratch::new("zero-timeout");
    let path = scratch.0.join("lock");
    let held = acquired(&path);
    assert!(path.is_file(), "file exists after acquire");
    let zero = LockOptions {
        timeout: Duration::ZERO,
        stale_after: Duration::from_millis(50),
    };
    let error = match contended(&path, &zero) {
        Err(error) => error,
        Ok(_) => panic!("expected timeout"),
    };
    assert_eq!(error.code, ErrorCode::IoError);
    assert_timeout(&error);
    assert!(path.is_file(), "file exists after failed acquire");
    drop(held);
    assert!(path.is_file(), "file exists after drop");
}

#[test]
fn lock_zero_stale_after_keeps_live_owner() {
    let scratch = Scratch::new("zero-stale");
    let path = scratch.0.join("lock");
    let zero = LockOptions {
        timeout: Duration::from_millis(200),
        stale_after: Duration::ZERO,
    };
    let held = acquire_file_lock(&path, &zero).unwrap_or_else(|_| panic!("expected lock"));
    held.touch().unwrap_or_else(|_| panic!("touch failed"));
    let error = match contended(&path, &zero) {
        Err(error) => error,
        Ok(_) => panic!("expected timeout"),
    };
    assert_eq!(error.code, ErrorCode::IoError);
    assert_timeout(&error);
}

#[test]
fn lock_contention_control_zero_timeout() {
    let scratch = Scratch::new("zero-control");
    let path = scratch.0.join("lock");
    let zero = LockOptions {
        timeout: Duration::ZERO,
        stale_after: Duration::from_millis(50),
    };
    let lock = acquire_file_lock(&path, &zero).unwrap_or_else(|_| panic!("expected lock"));
    assert!(path.is_file());
    drop(lock);
}

#[test]
fn lock_timeout_positive_control() {
    let scratch = Scratch::new("positive-timeout");
    let path = scratch.0.join("lock");
    let held = acquired(&path);
    assert!(path.is_file());
    drop(held);
}

#[test]
fn lock_stale_positive_control() {
    let scratch = Scratch::new("positive-stale");
    let path = scratch.0.join("lock");
    let held = acquired(&path);
    held.touch().unwrap_or_else(|_| panic!("touch failed"));
    assert!(path.is_file());
}

#[test]
fn lock_release_persistent_control() {
    let scratch = Scratch::new("release-control");
    let path = scratch.0.join("lock");
    let held = acquired(&path);
    assert!(path.is_file(), "file exists after acquire");
    Box::new(held)
        .release()
        .unwrap_or_else(|_| panic!("release failed"));
    assert!(path.is_file(), "file exists after release");
    assert!(std::fs::read(&path).expect("read released lock").is_empty());
}

#[test]
fn lock_path_control() {
    let scratch = Scratch::new("path-control");
    let path = scratch.0.join("lock");
    let held = acquired(&path);
    assert!(path.is_file());
    drop(held);
}

#[test]
fn lock_contention_control() {
    let scratch = Scratch::new("contend-control");
    let path = scratch.0.join("lock");
    let held = match acquire_file_lock(&path, &options()) {
        Ok(held) => held,
        Err(_) => panic!("expected lock"),
    };
    assert!(path.is_file());
    drop(held);
}
