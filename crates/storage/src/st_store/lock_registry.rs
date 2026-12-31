use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::thread::ThreadId;

static HELD: Mutex<Option<HashMap<PathBuf, ThreadId>>> = Mutex::new(None);

fn table() -> MutexGuard<'static, Option<HashMap<PathBuf, ThreadId>>> {
    HELD.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) fn held_by_current_thread(path: &Path) -> bool {
    table()
        .as_ref()
        .and_then(|held| held.get(path))
        .is_some_and(|owner| *owner == std::thread::current().id())
}

pub(super) fn insert(path: &Path) {
    table()
        .get_or_insert_with(HashMap::new)
        .insert(path.to_path_buf(), std::thread::current().id());
}

pub(super) fn remove(path: &Path) {
    if let Some(held) = table().as_mut() {
        held.remove(path);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{acquire_file_lock, lock_error_at};
    use std::path::Path;
    use std::time::{Duration, Instant};
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{AdvisoryLock, LockOptions};

    fn options(ms: u64) -> LockOptions {
        LockOptions {
            timeout: Duration::from_millis(ms),
            stale_after: Duration::from_secs(5),
        }
    }

    fn reason(error: &wefton_foundation::core_error::WeftonError) -> String {
        match error.details.get("reason") {
            Some(JsonValue::String(text)) => text.clone(),
            _ => String::new(),
        }
    }

    fn temp(name: &str) -> (std::path::PathBuf, tempfile::TempDir) {
        let dir = tempfile::Builder::new()
            .prefix(&format!("wefton-lock-registry-{name}-"))
            .tempdir()
            .expect("temp dir");
        (dir.path().join("a.lock"), dir)
    }

    #[test]
    fn lock_nested_same_path_is_refused_fast() {
        let (path, _dir) = temp("nested");
        let first = acquire_file_lock(&path, &options(5_000)).expect("first");
        let started = Instant::now();
        let error = acquire_file_lock(&path, &options(5_000)).expect_err("nested");
        assert!(started.elapsed() < Duration::from_secs(60));
        assert_eq!(reason(&error), "lock_reentrant");
        assert_eq!(
            error.details.get("retryable"),
            Some(&JsonValue::Bool(false))
        );
        drop(first);
    }

    #[test]
    fn lock_other_thread_waits_not_refused() {
        let (path, _dir) = temp("other");
        let first = acquire_file_lock(&path, &options(5_000)).expect("first");
        let other = path.clone();
        let outcome =
            std::thread::spawn(move || acquire_file_lock(&other, &options(300)).map(|_| ()))
                .join()
                .expect("thread");
        let error = outcome.expect_err("held elsewhere");
        assert_eq!(reason(&error), "lock_timeout");
        drop(first);
    }

    #[test]
    fn lock_registry_cleared_on_release_and_drop() {
        let (_, dir) = temp("clear");
        let path = dir.path().join("lifecycle-claim-clear.lock");
        let first = acquire_file_lock(&path, &options(1_000)).expect("first");
        Box::new(first).release().expect("release");
        let second = acquire_file_lock(&path, &options(1_000)).expect("after release");
        drop(second);
        let third = acquire_file_lock(&path, &options(1_000)).expect("after drop");
        let claim = Box::new(third).into_claim().unwrap();
        std::thread::spawn(move || claim.release().expect("release elsewhere"))
            .join()
            .expect("thread");
        acquire_file_lock(&path, &options(1_000)).expect("after remote release");
    }

    #[test]
    fn lock_error_has_relative_path() {
        let error = lock_error_at("lock_timeout", true, Path::new("locks/a.lock"));
        assert_eq!(
            error.details.get("path"),
            Some(&JsonValue::String("locks/a.lock".into()))
        );
        let absolute = lock_error_at("lock_timeout", true, &std::env::temp_dir());
        assert!(!absolute.details.contains_key("path"));
    }

    #[test]
    fn lock_whole_file_still_excludes_second_writer() {
        let (path, _dir) = temp("whole");
        let held = acquire_file_lock(&path, &options(500)).expect("held");
        let other = path.clone();
        let outcome =
            std::thread::spawn(move || acquire_file_lock(&other, &options(300)).map(|_| ()))
                .join()
                .expect("thread");
        let error = outcome.expect_err("second writer excluded");
        assert_eq!(reason(&error), "lock_timeout");
        Box::new(held).release().expect("release");
    }

    #[cfg(unix)]
    #[test]
    fn lock_outside_write_clobbers_token_on_unix() {
        let (path, _dir) = temp("clobber");
        let held = acquire_file_lock(&path, &options(500)).expect("held");
        std::fs::write(&path, b"clobbered").expect("overwrite token");
        let release_err = Box::new(held).release().expect_err("ownership lost");
        assert_eq!(reason(&release_err), "lock_ownership_lost");
    }

    #[cfg(windows)]
    #[test]
    fn lock_outside_write_is_refused_and_token_unchanged_on_windows() {
        use std::io::{Seek, SeekFrom, Write};

        let (path, _dir) = temp("outside");
        let held = acquire_file_lock(&path, &options(500)).expect("held");
        let outcome = (|| -> std::io::Result<()> {
            let mut outside = std::fs::OpenOptions::new().write(true).open(&path)?;
            outside.seek(SeekFrom::Start(0))?;
            outside.write_all(b"clobbered")
        })();
        let error = outcome.expect_err("outside write refused");
        assert_eq!(error.raw_os_error(), Some(33));
        held.touch().expect("token unchanged");
        Box::new(held).release().expect("release");
    }

    #[test]
    fn lock_open_and_release_errors_carry_relative_path() {
        use super::super::{FileStoreOptions, open_file_store};
        use wefton_state_ports::store::StorePort;

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("locks")).expect("locks dir");
        let store = open_file_store(FileStoreOptions {
            dir: dir.path().to_path_buf(),
            lock_timeout: Duration::from_millis(50),
            max_cache_bytes: 0,
        });

        let held = store
            .acquire_file_lock(Path::new("locks/a.lock"), &options(500))
            .expect("held");
        let contended_store = store.clone();
        let timeout_err = std::thread::spawn(move || {
            contended_store
                .acquire_file_lock(Path::new("locks/a.lock"), &options(50))
                .err()
                .expect("contended")
        })
        .join()
        .expect("thread");
        assert_eq!(reason(&timeout_err), "lock_timeout");
        assert_eq!(
            timeout_err.details.get("path"),
            Some(&JsonValue::String("locks/a.lock".into()))
        );
        drop(held);

        let missing_err = store
            .acquire_file_lock(&dir.path().join("missing/a.lock"), &options(50))
            .err()
            .expect("missing dir");
        assert_eq!(reason(&missing_err), "lock_open_failed");
        assert_eq!(
            missing_err.details.get("path"),
            Some(&JsonValue::String("missing/a.lock".into()))
        );

        let lock_file = dir.path().join("locks/a.lock");
        let lost = acquire_file_lock(&lock_file, &options(500)).expect("acquire");

        {
            let mut guard = lost.inner.handle.lock().expect("held handle guard");
            guard
                .as_mut()
                .expect("held handle")
                .unlock()
                .expect("unlock for staging");
        }
        std::fs::write(&lock_file, b"clobbered").expect("replace while unlocked");
        {
            let mut guard = lost.inner.handle.lock().expect("held handle guard");
            guard
                .as_mut()
                .expect("held handle")
                .try_lock()
                .expect("re-lock for release");
        }
        let release_err = Box::new(lost).release().expect_err("ownership lost");
        assert_eq!(reason(&release_err), "lock_ownership_lost");
        assert_eq!(
            release_err.details.get("path"),
            Some(&JsonValue::String("a.lock".into()))
        );
    }
}
