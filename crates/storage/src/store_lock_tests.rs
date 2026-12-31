use super::acquire_file_lock;
use std::io::{Read, Seek, SeekFrom};
use std::time::Duration;
use wefton_state_ports::store::{AdvisoryLock, LockOptions};

#[test]
fn checkpoint_boundary_refuses_a_nested_project_command() {
    use wefton_state_ports::store::{StorePort, project_command};

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("project");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let store = super::open_file_store(super::FileStoreOptions {
        dir,
        lock_timeout: Duration::from_secs(1),
        max_cache_bytes: 0,
    });
    store.require_checkpoint_boundary().unwrap();
    project_command(&store, "project", true, || {
        let error = store.require_checkpoint_boundary().unwrap_err();
        assert_eq!(
            error.code,
            wefton_foundation::core_error::ErrorCode::Conflict
        );
        Ok(())
    })
    .unwrap();
    store.require_checkpoint_boundary().unwrap();
}

// P2#5 class test: every production `after_commit` caller goes through
// `project_command`, and the runner hook must survive a command (or replay)
// that stages nothing:
// - `crates/wefton/src/runner_ensure.rs` (queued-work hook defers the runner
//   start past the commit): a zero-write command must still start it.
// - `crates/review/src/review_copy/archive_copy.rs` (disarm the abort
//   cleanup): scheduled only after `commit_binding` stages its update, so a
//   pending disarm always has staged writes behind it.
// - `crates/review/src/review_record/evidence.rs` (remove the consumed review
//   copy): scheduled only after the verdict CAS is staged, except a replay
//   retrying a failed removal, which must run.
#[test]
fn project_command_runs_after_commit_hooks_with_nothing_to_write() {
    use std::sync::{Arc, Mutex};
    use wefton_state_ports::store::{InsertRecord, StorePort, project_command};

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("projects").join("project");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let store = super::open_file_store(super::FileStoreOptions {
        dir,
        lock_timeout: Duration::from_secs(1),
        max_cache_bytes: 0,
    });

    // Zero writes: the hook still runs.
    let ran = Arc::new(Mutex::new(false));
    let probe = ran.clone();
    project_command(&store, "project", false, || {
        let probe = probe.clone();
        store.after_commit(Box::new(move || *probe.lock().unwrap() = true));
        Ok(())
    })
    .unwrap();
    assert!(
        *ran.lock().unwrap(),
        "after_commit hook must run with nothing to write"
    );

    // With writes: unchanged behavior, the hook runs after the commit lands.
    let ran = Arc::new(Mutex::new(false));
    let probe = ran.clone();
    project_command(&store, "project", false, || {
        store.insert(
            "tasks",
            &InsertRecord {
                id: "task_probe".into(),
                fields: Default::default(),
            },
        )?;
        let probe = probe.clone();
        store.after_commit(Box::new(move || *probe.lock().unwrap() = true));
        Ok(())
    })
    .unwrap();
    assert!(
        *ran.lock().unwrap(),
        "after_commit hook must run after a committing command"
    );
    assert!(
        store.get("tasks", "task_probe").unwrap().is_some(),
        "the staged write must land"
    );
}

#[test]
fn lock_owned_handle_keeps_token_and_rejects_old_owner() {
    let dir = std::env::temp_dir().join(format!("wefton-private-lock-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create lock test directory");
    let path = dir.join("lock");
    let options = LockOptions {
        timeout: Duration::from_millis(200),
        stale_after: Duration::ZERO,
    };
    std::fs::write(&path, b"stale").expect("seed stale token");
    let first = acquire_file_lock(&path, &options).unwrap_or_else(|_| panic!("first lock"));
    let mut before = Vec::new();
    {
        let mut guard = first.inner.handle.lock().expect("lock test guard");
        let file = guard.as_mut().expect("held handle");
        file.seek(SeekFrom::Start(0)).expect("seek token");
        file.read_to_end(&mut before).expect("read token");
    }
    assert!(before != b"stale", "stale token must be replaced");
    first.touch().unwrap_or_else(|_| panic!("touch first lock"));
    {
        let mut guard = first.inner.handle.lock().expect("lock test guard");
        let file = guard.as_mut().expect("held handle");
        let mut after = Vec::new();
        file.seek(SeekFrom::Start(0)).expect("seek token");
        file.read_to_end(&mut after).expect("read token");
        assert!(!before.is_empty() && before == after, "touch changed token");
    }
    first
        .inner
        .release_owned()
        .unwrap_or_else(|_| panic!("release first lock"));
    let second = acquire_file_lock(&path, &options).unwrap_or_else(|_| panic!("second lock"));
    let mut next = Vec::new();
    {
        let mut guard = second.inner.handle.lock().expect("lock test guard");
        let file = guard.as_mut().expect("held handle");
        file.seek(SeekFrom::Start(0)).expect("seek token");
        file.read_to_end(&mut next).expect("read token");
    }
    assert!(
        !next.is_empty() && before != next,
        "successor token must be fresh"
    );
    let error = match first.touch() {
        Err(error) => error,
        Ok(()) => panic!("expected lost ownership"),
    };
    assert!(
        error.details.get("reason")
            == Some(&wefton_foundation::core_error::JsonValue::String(
                "lock_ownership_lost".to_string()
            ))
    );
    first
        .inner
        .release_owned()
        .unwrap_or_else(|_| panic!("old release"));
    second
        .touch()
        .unwrap_or_else(|_| panic!("successor token changed"));
    drop(first);
    second
        .touch()
        .unwrap_or_else(|_| panic!("old drop changed successor"));
    drop(second);
    std::fs::remove_dir_all(dir).expect("remove test directory");
}
#[cfg(windows)]
#[test]
fn lock_release_reports_real_unlock_failure_on_windows() {
    let dir = std::env::temp_dir().join(format!("wefton-unlock-fail-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create lock test directory");
    let path = dir.join("lock");
    let options = LockOptions {
        timeout: Duration::from_millis(200),
        stale_after: Duration::ZERO,
    };
    let held = acquire_file_lock(&path, &options).unwrap_or_else(|_| panic!("lock"));
    {
        let mut guard = held.inner.handle.lock().expect("lock test guard");
        guard
            .as_mut()
            .expect("held handle")
            .unlock()
            .expect("unlock for staging");
    }
    let error = match held.inner.release_owned() {
        Err(error) => error,
        Ok(()) => panic!("expected unlock failure"),
    };
    assert!(
        error.details.get("reason")
            == Some(&wefton_foundation::core_error::JsonValue::String(
                "lock_unlock_failed".to_string()
            ))
    );
    std::fs::remove_dir_all(dir).expect("remove test directory");
}
#[test]
fn lock_crash_replaces_stale_token() {
    if let Some(dir) = std::env::var_os("WEFTON_PRIVATE_LOCK_CHILD") {
        let dir = std::path::PathBuf::from(dir);
        let options = LockOptions {
            timeout: Duration::from_millis(200),
            stale_after: Duration::ZERO,
        };
        let _held =
            acquire_file_lock(&dir.join("lock"), &options).unwrap_or_else(|_| panic!("child lock"));
        std::fs::write(dir.join("held"), b"held").expect("signal lock");
        loop {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    struct Child(std::process::Child);
    impl Drop for Child {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let dir = std::env::temp_dir().join(format!("wefton-private-crash-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create directory");
    let path = dir.join("lock");
    let mut child = Child(
        std::process::Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "st_store::lock_tests::lock_crash_replaces_stale_token",
            ])
            .env("WEFTON_PRIVATE_LOCK_CHILD", &dir)
            .spawn()
            .expect("spawn child"),
    );
    let start = std::time::Instant::now();
    while !dir.join("held").is_file() {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "timed out waiting for child lock"
        );
        assert!(
            child.0.try_wait().expect("check child").is_none(),
            "child exited early"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let options = LockOptions {
        timeout: Duration::from_millis(200),
        stale_after: Duration::ZERO,
    };
    let error = match acquire_file_lock(&path, &options) {
        Err(error) => error,
        Ok(_) => panic!("expected timeout"),
    };
    assert!(
        error.details.get("reason")
            == Some(&wefton_foundation::core_error::JsonValue::String(
                "lock_timeout".to_string()
            ))
    );
    child.0.kill().expect("kill child");
    child.0.wait().expect("reap child");
    let stale = std::fs::read(&path).expect("read stale token");
    let held = acquire_file_lock(&path, &options).unwrap_or_else(|_| panic!("recover lock"));
    let mut fresh = Vec::new();
    {
        let mut guard = held.inner.handle.lock().expect("lock guard");
        let file = guard.as_mut().expect("held handle");
        file.seek(SeekFrom::Start(0)).expect("seek token");
        file.read_to_end(&mut fresh).expect("read token");
    }
    assert!(
        !stale.is_empty() && !fresh.is_empty() && stale != fresh,
        "stale token must be replaced"
    );
    drop(held);
    std::fs::remove_dir_all(dir).expect("remove test directory");
}

fn command_store(dir: &std::path::Path) -> super::FileStore {
    super::open_file_store(super::FileStoreOptions {
        dir: dir.to_owned(),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 0,
    })
}

fn row(id: &str) -> wefton_state_ports::store::InsertRecord {
    wefton_state_ports::store::InsertRecord {
        id: id.into(),
        fields: Default::default(),
    }
}

/// What another process does beside a command: its own connection, no project
/// lock.
fn outside(dir: &std::path::Path, act: impl FnOnce(&super::FileStore) + Send) {
    std::thread::scope(|scope| {
        scope.spawn(|| act(&command_store(dir))).join().unwrap();
    });
}

#[test]
fn project_command_publishes_after_an_unrelated_commit_of_another_connection() {
    use wefton_state_ports::store::{StorePort, project_command};

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("projects").join("project");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let store = command_store(&dir);
    store.insert("tasks", &row("seed")).unwrap();
    project_command(&store, "project", false, || {
        store.get("tasks", "seed")?;
        outside(&dir, |other| {
            other.insert("runs", &row("unrelated")).unwrap();
        });
        store.insert("tasks", &row("made"))?;
        Ok(())
    })
    .unwrap();
    assert!(store.get("tasks", "made").unwrap().is_some());
}

fn status(other: &super::FileStore, collection: &str, value: &str) {
    use wefton_state_ports::store::StorePort;
    other
        .update(collection, "seat", None, &mut |seat| {
            seat.fields.insert(
                "status".into(),
                wefton_foundation::core_error::JsonValue::String(value.into()),
            );
            Ok(None)
        })
        .unwrap();
}

/// A row the command only read, changed by somebody else before the publish:
/// the command is run again and decides on what is true now.
#[test]
fn project_command_runs_again_when_a_row_it_read_changed() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    use wefton_state_ports::store::{StorePort, project_command, project_command_once_no_retry};

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("projects").join("project");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let store = command_store(&dir);
    store.insert("agents", &row("seat")).unwrap();
    store.insert("tasks", &row("seat")).unwrap();
    // Changed once: the second run sees the change.
    let mut runs = 0;
    let decided = project_command(&store, "project", false, || {
        runs += 1;
        let listed = store.list("agents", &|_| true)?;
        assert!(store.get("runs", "late")?.is_none() || runs > 1);
        if runs == 1 {
            outside(&dir, |other| {
                status(other, "agents", "busy");
                other.insert("runs", &row("late")).unwrap();
            });
        }
        store.insert("tasks", &row("made"))?;
        Ok(listed[0].fields.get("status").cloned())
    })
    .unwrap();
    assert_eq!((runs, decided), (2, Some(JsonValue::String("busy".into()))));
    // Changed at both optimistic runs: the third holds the write lock, so
    // nobody else gets in, and it succeeds.
    let mut runs = 0;
    let mut shut_out = false;
    project_command(&store, "project", false, || {
        runs += 1;
        store.get("agents", "seat")?;
        if runs < 3 {
            outside(&dir, |other| status(other, "agents", &runs.to_string()));
        } else {
            outside(&dir, |_| {
                let other = super::open_file_store(super::FileStoreOptions {
                    dir: dir.clone(),
                    lock_timeout: Duration::from_millis(50),
                    max_cache_bytes: 0,
                });
                shut_out = other.insert("runs", &row("shut_out")).is_err();
            });
        }
        store.insert("tasks", &row("third"))?;
        Ok(())
    })
    .unwrap();
    assert_eq!((runs, shut_out), (3, true));
    assert!(store.get("tasks", "third").unwrap().is_some());
    // A command that acts outside the store runs once. A row it decides on
    // refuses it; a scan and a row of the runner's do not.
    let error = project_command_once_no_retry(&store, "project", false, &["tasks"], || {
        store.get("tasks", "seat")?;
        outside(&dir, |other| status(other, "tasks", "moved"));
        store.insert("tasks", &row("refused"))?;
        Ok(())
    })
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict, "{error:?}");
    project_command_once_no_retry(&store, "project", false, &["tasks"], || {
        store.get("agents", "seat")?;
        store.list("agents", &|_| true)?;
        outside(&dir, |other| status(other, "agents", "idle"));
        store.insert("tasks", &row("kept"))?;
        Ok(())
    })
    .unwrap();
    assert!(store.get("tasks", "kept").unwrap().is_some());
}

#[test]
fn record_retries_apply_current_state_and_stop_within_eight_attempts() {
    use wefton_foundation::core_error::{JsonValue, WeftonError};
    use wefton_state_ports::store::{StorePort, again_on_conflict};

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("projects").join("project");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let store = command_store(&dir);
    store.insert("tasks", &row("seat")).unwrap();

    for forced_conflicts in [1, 8] {
        let mut attempts = 0;
        let result = again_on_conflict(&store, |attempt| -> Result<_, WeftonError> {
            attempts += 1;
            let mut current = store.get("tasks", "seat")?.unwrap();
            if attempts <= forced_conflicts {
                outside(&dir, |other| status(other, "tasks", "advanced"));
            }
            let observed = current
                .fields
                .get("status")
                .cloned()
                .unwrap_or(JsonValue::Null);
            current.fields.insert("observed".into(), observed);
            attempt.write(
                store.update("tasks", "seat", Some(current.version), &mut |_| {
                    Ok(Some(current.clone()))
                }),
            )
        });
        if forced_conflicts == 1 {
            assert_eq!(attempts, 2);
            assert_eq!(
                result.unwrap().value.fields["observed"],
                JsonValue::String("advanced".into())
            );
        } else {
            assert!((2..=8).contains(&attempts));
            let error = result.unwrap_err();
            assert!(error.message.contains("currently advanced"), "{error:?}");
            assert!(error.message.contains("nothing was written"), "{error:?}");
            assert_eq!(
                store.get("tasks", "seat").unwrap().unwrap().version,
                3 + attempts
            );
        }
    }
}

/// A second process moves an agent, a run and a lease as a runner does, 50
/// times a second, while 300 commands that read them run: none fails and none
/// does its work twice.
#[test]
fn project_commands_succeed_beside_a_runner_moving_the_rows_they_read() {
    use wefton_state_ports::store::{StorePort, project_command};
    const MOVED: [&str; 3] = ["agents", "runs", "leases"];

    if let Some(dir) = std::env::var_os("WEFTON_COMMAND_RUNNER") {
        let dir = std::path::PathBuf::from(dir);
        let store = command_store(&dir);
        let start = std::time::Instant::now();
        let mut n = 0u32;
        while start.elapsed() < Duration::from_secs(90) {
            for collection in MOVED {
                status(&store, collection, &n.to_string());
            }
            n += 1;
            if n == 1 {
                std::fs::write(dir.join("writing"), b"").unwrap();
            }
            std::thread::sleep((Duration::from_millis(20) * n).saturating_sub(start.elapsed()));
        }
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("projects").join("project");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let store = command_store(&dir);
    for collection in MOVED {
        store.insert(collection, &row("seat")).unwrap();
    }
    let _child = Beside::start(
        &dir,
        "project_commands_succeed_beside_a_runner_moving_the_rows_they_read",
        "WEFTON_COMMAND_RUNNER",
    );
    let mut times = Vec::new();
    let mut runs = 0;
    for n in 0..300 {
        let one = std::time::Instant::now();
        project_command(&store, "project", false, || {
            runs += 1;
            store.list("agents", &|_| true)?;
            store.list("runs", &|_| true)?;
            store.get("leases", "seat")?;
            std::thread::sleep(Duration::from_millis(3));
            store.insert("tasks", &row(&format!("command_{n}")))?;
            Ok(())
        })
        .unwrap_or_else(|error| panic!("command {n}: {}", error.message));
        times.push(one.elapsed());
    }
    assert_eq!(store.list("tasks", &|_| true).unwrap().len(), 300);
    times.sort();
    eprintln!(
        "300 commands, {runs} runs: median {:?}, longest {:?}",
        times[150], times[299]
    );
    assert!(runs > 300, "no command met a moved row");
}

/// Two processes move the row the commands read with no pause at all.
#[test]
fn project_commands_all_succeed_beside_two_writers_without_pause() {
    use wefton_state_ports::store::{StorePort, project_command};

    if let Some(dir) = std::env::var_os("WEFTON_COMMAND_TIGHT") {
        let dir = std::path::PathBuf::from(dir);
        let store = command_store(&dir);
        let start = std::time::Instant::now();
        let mut n = 0u32;
        while start.elapsed() < Duration::from_secs(90) {
            let moved = store.update("agents", "seat", None, &mut |seat| {
                seat.fields.insert(
                    "status".into(),
                    wefton_foundation::core_error::JsonValue::String(n.to_string()),
                );
                Ok(None)
            });
            if moved.is_ok() {
                n += 1;
                if n == 1 {
                    std::fs::write(dir.join("writing"), b"").unwrap();
                }
            }
        }
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("projects").join("project");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let store = command_store(&dir);
    store.insert("agents", &row("seat")).unwrap();
    let test = "project_commands_all_succeed_beside_two_writers_without_pause";
    let mut writers = [
        Beside::start(&dir, test, "WEFTON_COMMAND_TIGHT"),
        Beside::start(&dir, test, "WEFTON_COMMAND_TIGHT"),
    ];
    let version = || store.get("agents", "seat").unwrap().unwrap().version;
    let before = version();
    let mut times = Vec::new();
    let mut runs = 0;
    for n in 0..300 {
        let one = std::time::Instant::now();
        project_command(&store, "project", false, || {
            runs += 1;
            store.get("agents", "seat")?;
            std::thread::sleep(Duration::from_millis(3));
            store.insert("tasks", &row(&format!("command_{n}")))?;
            Ok(())
        })
        .unwrap_or_else(|error| panic!("command {n}: {}", error.message));
        times.push(one.elapsed());
    }
    let moved = version() - before;
    for writer in &mut writers {
        assert!(writer.0.try_wait().unwrap().is_none(), "a writer ended");
    }
    assert_eq!(store.list("tasks", &|_| true).unwrap().len(), 300);
    times.sort();
    eprintln!(
        "300 commands beside two tight writers, {runs} runs, {moved} moves: median {:?}, longest {:?}",
        times[150], times[299]
    );
    assert!(runs > 300 && moved > 100, "the writers did not contend");
}

/// The other process of a test, ended with it.
struct Beside(std::process::Child);
impl Beside {
    fn start(dir: &std::path::Path, test: &str, variable: &str) -> Self {
        let child = Self(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &format!("st_store::lock_tests::{test}")])
                .env(variable, dir)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        let start = std::time::Instant::now();
        while !dir.join("writing").is_file() {
            assert!(start.elapsed() < Duration::from_secs(60), "no writer");
            std::thread::sleep(Duration::from_millis(5));
        }
        child
    }
}
impl Drop for Beside {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A second process writes unrelated rows about 200 times a second while 300
/// commands run: none fails.
#[test]
fn project_commands_all_succeed_beside_a_writing_process() {
    use wefton_state_ports::store::{StorePort, project_command};

    if let Some(dir) = std::env::var_os("WEFTON_COMMAND_WRITER") {
        let dir = std::path::PathBuf::from(dir);
        let store = command_store(&dir);
        let start = std::time::Instant::now();
        let mut n = 0u32;
        while start.elapsed() < Duration::from_secs(90) {
            store.insert("runs", &row(&format!("beside_{n}"))).unwrap();
            n += 1;
            if n == 1 {
                std::fs::write(dir.join("writing"), b"").unwrap();
            }
            let due = Duration::from_millis(5) * n;
            std::thread::sleep(due.saturating_sub(start.elapsed()));
        }
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("projects").join("project");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let store = command_store(&dir);
    store.insert("tasks", &row("seed")).unwrap();
    let mut child = Beside::start(
        &dir,
        "project_commands_all_succeed_beside_a_writing_process",
        "WEFTON_COMMAND_WRITER",
    );
    let before = store.list("runs", &|_| true).unwrap().len();
    let began = std::time::Instant::now();
    let mut times = Vec::new();
    let mut failures = Vec::new();
    for n in 0..300 {
        let one = std::time::Instant::now();
        let result = project_command(&store, "project", false, || {
            store.get("tasks", "seed")?;
            std::thread::sleep(Duration::from_millis(3));
            store.insert("tasks", &row(&format!("command_{n}")))?;
            Ok(())
        });
        times.push(one.elapsed());
        if let Err(error) = result {
            failures.push(error.message);
        }
    }
    let took = began.elapsed();
    let written = store.list("runs", &|_| true).unwrap().len() - before;
    assert!(child.0.try_wait().unwrap().is_none(), "the writer ended");
    times.sort();
    let figures = format!(
        "300 commands in {took:?}: median {:?}, 95th {:?}, longest {:?}; {written} rows beside them",
        times[150], times[285], times[299]
    );
    assert!(
        failures.is_empty(),
        "{} failed, first: {}; {figures}",
        failures.len(),
        failures[0]
    );
    assert!(written as u128 > took.as_millis() / 20, "{figures}");
    eprintln!("{figures}");
}

/// A store with a caller-chosen command budget for the busy tests below.
fn busy_store(dir: &std::path::Path, timeout: Duration) -> super::FileStore {
    super::open_file_store(super::FileStoreOptions {
        dir: dir.to_owned(),
        lock_timeout: timeout,
        max_cache_bytes: 0,
    })
}

/// Holds the SQLite write lock (`BEGIN IMMEDIATE` plus an uncommitted row,
/// the way a writing command leaves it) for `hold`, then rolls back. The
/// ready signal arrives only after the lock is really taken.
fn hold_write_lock(
    dir: std::path::PathBuf,
    begin: &'static str,
    hold: Duration,
) -> (std::thread::JoinHandle<()>, std::sync::mpsc::Receiver<()>) {
    let begin = begin.to_string();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
        db.busy_timeout(Duration::ZERO).unwrap();
        db.execute_batch(&begin).unwrap();
        db.execute(
            "INSERT INTO records(collection,id,version,body) VALUES('tasks','holder',1,'{}')",
            [],
        )
        .unwrap();
        ready_tx.send(()).unwrap();
        std::thread::sleep(hold);
        let _ = db.execute_batch("ROLLBACK");
    });
    (handle, ready_rx)
}

/// Holds the write lock until the test releases it or `cap` elapses,
/// whichever comes first.
fn hold_write_lock_until(
    dir: std::path::PathBuf,
    begin: &'static str,
    cap: Duration,
) -> (
    std::thread::JoinHandle<()>,
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::Sender<()>,
) {
    let begin = begin.to_string();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
        db.busy_timeout(Duration::ZERO).unwrap();
        db.execute_batch(&begin).unwrap();
        db.execute(
            "INSERT INTO records(collection,id,version,body) VALUES('tasks','holder',1,'{}')",
            [],
        )
        .unwrap();
        ready_tx.send(()).unwrap();
        let _ = done_rx.recv_timeout(cap);
        let _ = db.execute_batch("ROLLBACK");
    });
    (handle, ready_rx, done_tx)
}

fn assert_busy_report(
    error: &wefton_foundation::core_error::WeftonError,
    waited_at_least_secs: u64,
) {
    use wefton_foundation::core_error::JsonValue;
    assert!(
        error.message.contains("database is busy"),
        "busy report must say so: {}",
        error.message
    );
    assert!(
        error.message.contains("資料庫忙碌中"),
        "busy report must say so in Traditional Chinese: {}",
        error.message
    );
    assert!(
        !error.message.contains("storage I/O failed"),
        "a busy database never reports an I/O failure: {}",
        error.message
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("lock_timeout".into())),
        "busy keeps the lock_timeout reason: {error:?}"
    );
    assert_eq!(
        error.details.get("sqlite_primary_code"),
        Some(&JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Signed(5)
        )),
        "busy names the SQLite code: {error:?}"
    );
    match error.details.get("waited_secs") {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(secs))) => {
            assert!(
                *secs >= waited_at_least_secs,
                "busy names the seconds waited: {error:?}"
            );
        }
        other => panic!("busy names the seconds waited: {other:?} in {error:?}"),
    }
}

/// A second connection holds the write lock for a moment: the command waits
/// it out and succeeds.
#[test]
fn busy_write_lock_held_briefly_command_succeeds() {
    use wefton_state_ports::store::{StorePort, project_command};

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("projects").join("project");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let store = busy_store(&dir, Duration::from_secs(5));
    store.insert("agents", &row("seat")).unwrap();
    let (holder, ready) =
        hold_write_lock(dir.clone(), "BEGIN IMMEDIATE", Duration::from_millis(500));
    ready
        .recv_timeout(Duration::from_secs(60))
        .expect("write lock was never taken");
    let start = std::time::Instant::now();
    project_command(&store, "project", false, || {
        store.get("agents", "seat")?;
        store.insert("tasks", &row("made"))?;
        Ok(())
    })
    .expect("command beside a brief write lock must succeed");
    let waited = start.elapsed();
    assert!(
        waited >= Duration::from_millis(250),
        "the command must have waited out the lock, not slipped through: {waited:?}"
    );
    holder.join().expect("holder thread");
    assert!(store.get("tasks", "made").unwrap().is_some());
}

/// A second connection holds the write lock past the command's time: the
/// command reports a busy database, never an I/O failure.
#[test]
fn busy_write_lock_held_too_long_command_reports_busy() {
    use wefton_state_ports::store::{StorePort, project_command};

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("projects").join("project");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let store = busy_store(&dir, Duration::from_millis(1200));
    store.insert("agents", &row("seat")).unwrap();
    let (holder, ready, done) =
        hold_write_lock_until(dir.clone(), "BEGIN IMMEDIATE", Duration::from_secs(120));
    ready
        .recv_timeout(Duration::from_secs(60))
        .expect("write lock was never taken");
    let start = std::time::Instant::now();
    let error = project_command(&store, "project", false, || {
        store.get("agents", "seat")?;
        store.insert("tasks", &row("made"))?;
        Ok(())
    })
    .expect_err("command past its time must fail");
    let waited = start.elapsed();
    assert_busy_report(&error, 1);
    assert!(
        waited >= Duration::from_millis(1000) && waited < Duration::from_secs(60),
        "the command waits out its budget, then stops: {waited:?}"
    );
    done.send(()).expect("release the holder");
    holder.join().expect("holder thread");
}

/// A raw first setup with uncommitted schema work, as a crashed or slow
/// creator leaves it. The ready signal arrives after the DDL is staged.
fn hold_unfinished_setup(
    root: std::path::PathBuf,
    hold: Duration,
) -> (std::thread::JoinHandle<()>, std::sync::mpsc::Receiver<()>) {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let db = rusqlite::Connection::open(root.join("wefton.db")).unwrap();
        db.busy_timeout(Duration::ZERO).unwrap();
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        db.execute_batch("CREATE TABLE records(collection TEXT, id TEXT, version INTEGER, body TEXT, PRIMARY KEY(collection, id)); PRAGMA user_version = 1;").unwrap();
        ready_tx.send(()).unwrap();
        std::thread::sleep(hold);
        let _ = db.execute_batch("ROLLBACK");
    });
    (handle, ready_rx)
}

fn hold_unfinished_setup_until(
    root: std::path::PathBuf,
    cap: Duration,
) -> (
    std::thread::JoinHandle<()>,
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::Sender<()>,
) {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let db = rusqlite::Connection::open(root.join("wefton.db")).unwrap();
        db.busy_timeout(Duration::ZERO).unwrap();
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        db.execute_batch("CREATE TABLE records(collection TEXT, id TEXT, version INTEGER, body TEXT, PRIMARY KEY(collection, id)); PRAGMA user_version = 1;").unwrap();
        ready_tx.send(()).unwrap();
        let _ = done_rx.recv_timeout(cap);
        let _ = db.execute_batch("ROLLBACK");
    });
    (handle, ready_rx, done_tx)
}

/// Opening the database meets the same held lock (an unfinished first
/// setup): it waits a moment, then succeeds.
#[test]
fn busy_open_held_briefly_succeeds() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("fresh");
    std::fs::create_dir_all(&root).unwrap();
    let (holder, ready) = hold_unfinished_setup(root.clone(), Duration::from_millis(500));
    ready
        .recv_timeout(Duration::from_secs(60))
        .expect("setup lock was never taken");
    let start = std::time::Instant::now();
    let opened = super::sqlite_engine::open(&root, Duration::from_secs(5), true)
        .expect("open beside a brief setup lock must succeed")
        .expect("open must find the database");
    assert!(
        start.elapsed() >= Duration::from_millis(250),
        "the open must have waited out the lock: {:?}",
        start.elapsed()
    );
    holder.join().expect("holder thread");
    let count: i64 = opened
        .query_row("SELECT COUNT(*) FROM records", [], |row| row.get(0))
        .expect("freshly opened database reads");
    assert_eq!(count, 0);
}

/// Opening the database past its time reports a busy database, never an
/// I/O failure.
#[test]
fn busy_open_held_too_long_reports_busy() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("fresh");
    std::fs::create_dir_all(&root).unwrap();
    let (holder, ready, done) = hold_unfinished_setup_until(root.clone(), Duration::from_secs(120));
    ready
        .recv_timeout(Duration::from_secs(60))
        .expect("setup lock was never taken");
    let start = std::time::Instant::now();
    let error = super::sqlite_engine::open(&root, Duration::from_millis(1200), true)
        .expect_err("open past its time must fail");
    let waited = start.elapsed();
    assert_busy_report(&error, 1);
    assert!(
        waited >= Duration::from_millis(1000) && waited < Duration::from_secs(60),
        "the open waits out its budget, then stops: {waited:?}"
    );
    done.send(()).expect("release the holder");
    holder.join().expect("holder thread");
}

/// Puts a readable row in `dir`, then leaves the database in rollback-journal
/// mode, where a held write lock also blocks readers.
fn delete_mode_db(dir: &std::path::Path) {
    use wefton_state_ports::store::StorePort;
    let store = busy_store(dir, Duration::from_secs(5));
    store.insert("agents", &row("seat")).unwrap();
    let db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
    let mode: String = db
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    db.pragma_update(None, "journal_mode", "DELETE").unwrap();
}

/// A read that meets a held lock waits it out and succeeds.
#[test]
fn busy_read_held_briefly_succeeds() {
    use wefton_state_ports::store::StorePort;

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("projects").join("project");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    delete_mode_db(&dir);
    let store = busy_store(&dir, Duration::from_secs(5));
    let (holder, ready) =
        hold_write_lock(dir.clone(), "BEGIN EXCLUSIVE", Duration::from_millis(500));
    ready
        .recv_timeout(Duration::from_secs(60))
        .expect("write lock was never taken");
    let start = std::time::Instant::now();
    let found = store
        .get("agents", "seat")
        .expect("read beside a brief write lock must succeed");
    assert!(
        start.elapsed() >= Duration::from_millis(250),
        "the read must have waited out the lock: {:?}",
        start.elapsed()
    );
    holder.join().expect("holder thread");
    assert!(found.is_some());
}

/// A read past its time reports a busy database, never an I/O failure.
#[test]
fn busy_read_held_too_long_reports_busy() {
    use wefton_state_ports::store::StorePort;

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("projects").join("project");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    delete_mode_db(&dir);
    let store = busy_store(&dir, Duration::from_millis(1200));
    let (holder, ready, done) =
        hold_write_lock_until(dir.clone(), "BEGIN EXCLUSIVE", Duration::from_secs(120));
    ready
        .recv_timeout(Duration::from_secs(60))
        .expect("write lock was never taken");
    let start = std::time::Instant::now();
    let error = store
        .get("agents", "seat")
        .expect_err("read past its time must fail");
    let waited = start.elapsed();
    assert_busy_report(&error, 1);
    assert!(
        waited >= Duration::from_millis(1000) && waited < Duration::from_secs(60),
        "the read waits out its budget, then stops: {waited:?}"
    );
    done.send(()).expect("release the holder");
    holder.join().expect("holder thread");
}

/// A file that is no database is a real disk error: it is not tried again
/// and it names its SQLite code.
#[test]
fn corrupt_database_is_not_retried_and_names_codes() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::StorePort;

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("projects").join("project");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    std::fs::write(dir.join("wefton.db"), b"not a database at all").unwrap();
    let start = std::time::Instant::now();
    let error = super::sqlite_engine::open(&dir, Duration::from_secs(5), false)
        .expect_err("a corrupt database must fail");
    assert!(
        start.elapsed() < Duration::from_secs(60),
        "a broken disk is not tried again: {:?}",
        start.elapsed()
    );
    assert!(
        error.message.contains("storage I/O failed"),
        "a real disk error keeps its text: {}",
        error.message
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("sqlite_error".into())),
        "a real disk error keeps its reason: {error:?}"
    );
    assert_eq!(
        error.details.get("sqlite_primary_code"),
        Some(&JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Signed(26)
        )),
        "a real disk error names its SQLite code: {error:?}"
    );
    assert_eq!(
        error.details.get("sqlite_extended_code"),
        Some(&JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Signed(26)
        )),
        "a real disk error names its extended code: {error:?}"
    );
    let store = busy_store(&dir, Duration::from_secs(5));
    let read = store.get("agents", "seat");
    assert!(
        read.is_err(),
        "reads of a corrupt database fail too: {read:?}"
    );
}

/// A commit whose outcome is unknown is never tried again: the operation
/// runs exactly once, and the busy answer is reported, not an I/O failure.
#[test]
fn busy_commit_outcome_is_not_repeated() {
    use std::cell::Cell;

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("projects").join("project");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    delete_mode_db(&dir);
    // A second connection keeps a read transaction open, so the commit
    // below cannot take its exclusive lock: the outcome stays unknown.
    let keeper = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
    keeper.execute_batch("BEGIN").unwrap();
    let kept: i64 = keeper
        .query_row("SELECT COUNT(*) FROM records", [], |row| row.get(0))
        .unwrap();
    assert!(kept >= 1);
    let mut db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
    db.busy_timeout(Duration::ZERO).unwrap();
    let runs = Cell::new(0u32);
    let error = super::sqlite_engine::commit_in_transaction(
        &mut db,
        super::sqlite_engine::Budget::new(Duration::from_secs(2)),
        |tx| {
            runs.set(runs.get() + 1);
            tx.execute(
                "INSERT INTO records(collection,id,version,body) VALUES('tasks','once',1,'{}')",
                [],
            )
            .map_err(super::sqlite_engine::sqlite_error)?;
            Ok(())
        },
    )
    .expect_err("a commit that cannot lock must fail");
    assert_eq!(
        runs.get(),
        1,
        "the operation before an unknown commit runs exactly once"
    );
    assert_busy_report(&error, 0);
    keeper.execute_batch("ROLLBACK").unwrap();
}
