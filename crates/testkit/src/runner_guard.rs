//! Drop guard that stops a test-spawned runner daemon through the
//! product's own stop path.
//!
//! Auto-start acceptance tests start real runner daemons. The daemon must be
//! stopped and reaped BEFORE the test's temp dir is removed: under load it
//! would otherwise write into the removed tree after cleanup. Hold this
//! guard next to the temp dir with the guard declared FIRST so it drops
//! first (struct fields drop in declaration order).
//!
//! On drop the guard runs `wefton runner stop` for the project and then
//! waits until the daemon's pid is gone (any recorded pid, whatever the
//! status field says: the daemon writes `stopped` before it exits and may
//! still write state after releasing the lock) and its start lock is
//! released. The wait is bounded; on timeout the guard fails the test
//! loudly (a panic, or a loud stderr line when the test is already failing
//! so the drop never aborts the test binary). A store read error is also a
//! loud test failure, never quiet.

#[cfg(target_os = "linux")]
use std::path::Path;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::StorePort;

/// The children of a program, by the kernel's list.
#[cfg(target_os = "linux")]
pub fn children(program: u32) -> Vec<u32> {
    let tasks = std::fs::read_dir(format!("/proc/{program}/task"));
    tasks
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|task| std::fs::read_to_string(task.path().join("children")).ok())
        .flat_map(|list| {
            list.split_whitespace()
                .filter_map(|child| child.parse().ok())
                .collect::<Vec<u32>>()
        })
        .collect()
}

/// Whether a process has ended and nobody has waited for it.
#[cfg(target_os = "linux")]
pub fn ended(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(')')
            .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z'))
    })
}

/// Every child of this runner that has ended by now must be reaped soon. The
/// wait covers a close that ran out of time and is tried again.
#[cfg(target_os = "linux")]
pub fn assert_children_collected(runner: u32) {
    let mut left: Vec<u32> = children(runner)
        .into_iter()
        .filter(|&child| ended(child))
        .collect();
    let limit = Instant::now() + Duration::from_secs(60);
    while !left.is_empty() {
        assert!(
            Instant::now() < limit,
            "the runner {runner} leaves its ended children: {left:?}"
        );
        std::thread::sleep(POLL);
        let now = children(runner);
        left.retain(|child| now.contains(child) && ended(*child));
    }
}

/// How long the guard waits for `runner stop` itself to return.
const STOP_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the guard waits for the pid to be gone and the lock released.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(90);
const POLL: Duration = Duration::from_millis(100);

#[cfg(not(target_os = "linux"))]
fn running_status() -> JsonValue {
    JsonValue::String("running".to_string())
}

/// Non-Linux fallback: without /proc there is no cheap liveness check, so a
/// `running` record is assumed alive (a loud timeout beats silent cleanup).
/// Runner daemons only run on Linux; this path only ever sees fixture rows.
#[cfg(not(target_os = "linux"))]
fn pid_is_alive(pid: u32) -> bool {
    let _ = pid;
    true
}

/// The daemon pid the guard first saw, with its process start time (field
/// 22 of /proc/\<pid\>/stat) and whether /proc/\<pid\> existed at all. A pid
/// whose start time differs from the recorded one is a reused pid naming an
/// unrelated process and counts as gone.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug)]
struct ObservedPid {
    pid: u32,
    start: Option<u64>,
    existed: bool,
}

/// Process start time in clock ticks since boot, from /proc/\<pid\>/stat.
/// None when the pid is gone or the stat line does not parse.
#[cfg(target_os = "linux")]
fn proc_starttime(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_comm = stat.rsplit_once(')')?.1;
    after_comm.split_whitespace().nth(19)?.parse::<u64>().ok()
}

fn recorded_pid(fields: &std::collections::BTreeMap<String, JsonValue>) -> Option<u32> {
    // The runner-control record names its holder; the older pid row (the
    // Windows lock record and seeded fixtures) names its pid.
    ["holder_pid", "retiring_pid", "pid"]
        .into_iter()
        .find_map(|key| match fields.get(key) {
            Some(JsonValue::Number(JsonNumber::Unsigned(pid))) => u32::try_from(*pid).ok(),
            _ => None,
        })
}

/// Stops the project's runner on drop through `wefton runner stop` and
/// waits until its pid is gone and its lock is released. See the module
/// docs for the drop-ordering contract.
pub struct RunnerStopGuard {
    binary: PathBuf,
    data_dir: PathBuf,
    project: String,
    actor: String,
    timeout: Duration,
    open_store: Box<dyn Fn(PathBuf) -> Box<dyn StorePort> + Send>,
    #[cfg(target_os = "linux")]
    observed: Option<ObservedPid>,
    /// This folder stays registered while the guard lives (fields drop after
    /// `Drop::drop`), so a sibling guard's scan reads it as a neighbour's.
    _guarded: super::testproc::GuardedDirNote,
}

impl RunnerStopGuard {
    /// Guard a daemon for `project` in `data_dir`, stopped via `binary`
    /// (the test crate passes its own `env!("CARGO_BIN_EXE_wefton")`).
    /// `open_store` opens the project store at the given project dir; the
    /// test crate supplies it so the guard only ever sees the port trait
    /// and this crate never depends on the concrete store implementation.
    pub fn new(
        binary: impl Into<PathBuf>,
        data_dir: impl Into<PathBuf>,
        project: impl Into<String>,
        actor: impl Into<String>,
        open_store: impl Fn(PathBuf) -> Box<dyn StorePort> + Send + 'static,
    ) -> Self {
        // Before the first start: orphans of this test come back here.
        super::testproc::become_subreaper();
        let data_dir: PathBuf = data_dir.into();
        let guarded = super::testproc::note_guarded_dir(&data_dir);
        Self {
            binary: binary.into(),
            data_dir,
            project: project.into(),
            actor: actor.into(),
            timeout: DEFAULT_TIMEOUT,
            open_store: Box::new(open_store),
            #[cfg(target_os = "linux")]
            observed: None,
            _guarded: guarded,
        }
    }

    /// Override the bounded wait (tests use a short timeout to cover the
    /// loud-timeout path without waiting out the default).
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn project_store(&self) -> Option<Box<dyn StorePort>> {
        let dir = self.data_dir.join("projects").join(&self.project);
        if !dir.is_dir() {
            return None;
        }
        Some((self.open_store)(dir))
    }

    /// One line describing the current stop state, for the loud timeout.
    /// Best effort: a read error shows as text so the diagnostics never hide
    /// the failure they describe.
    fn describe(&self) -> String {
        let Some(store) = self.project_store() else {
            return "project store missing (nothing ever started)".to_string();
        };
        let show = |collection: &str| match store.get(collection, &self.project) {
            Ok(Some(row)) => format!("{:?}", row.fields),
            Ok(None) => "absent".to_string(),
            Err(error) => format!("read error: {error:?}"),
        };
        format!(
            "runner-control={} runner-pid={} runner-start-lock={}",
            show("runner-control"),
            show("runner-pid"),
            show("runner-start-lock")
        )
    }

    /// Best-effort recorded pid for the loud timeout message. Never fails.
    fn recorded_pid_now(&self) -> Option<u32> {
        let store = self.project_store()?;
        if let Ok(Some(row)) = store.get("runner-control", &self.project)
            && let Some(pid) = recorded_pid(&row.fields)
        {
            return Some(pid);
        }
        let row = store.get("runner-pid", &self.project).ok()??;
        recorded_pid(&row.fields)
    }

    /// True when the daemon is gone: no start lock survives and the recorded
    /// pid (if any) no longer names a live process. The status field is NOT
    /// consulted on Linux: `stopped` plus no lock is not enough, because the
    /// daemon writes `stopped` before it exits and may still write state
    /// after releasing the lock. A store read error is a loud test failure
    /// (returned to the drop impl), never quiet.
    fn runner_is_quiet(&mut self) -> Result<bool, String> {
        let Some(store) = self.project_store() else {
            return Ok(true);
        };
        let control_row = store
            .get("runner-control", &self.project)
            .map_err(|error| format!("runner-control read failed: {error:?}"))?;
        #[cfg(target_os = "linux")]
        if let Some(row) = &control_row
            && let Some(pid) = recorded_pid(&row.fields)
            && self.pid_is_alive_tracked(pid)
        {
            return Ok(false);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = &control_row;
        let pid_row = store
            .get("runner-pid", &self.project)
            .map_err(|error| format!("runner-pid read failed: {error:?}"))?;
        let lock_row = store
            .get("runner-start-lock", &self.project)
            .map_err(|error| format!("runner-start-lock read failed: {error:?}"))?;
        if lock_row.is_some() {
            return Ok(false);
        }
        let Some(row) = pid_row else {
            return Ok(true);
        };
        #[cfg(target_os = "linux")]
        {
            let Some(pid) = recorded_pid(&row.fields) else {
                return Ok(true);
            };
            Ok(!self.pid_is_alive_tracked(pid))
        }
        #[cfg(not(target_os = "linux"))]
        {
            if row.fields.get("status") != Some(&running_status()) {
                return Ok(true);
            }
            // A `running` record with no lock is a handover transient (or a
            // stale record): only quiet early if its pid is already gone.
            Ok(recorded_pid(&row.fields).is_none_or(|pid| !pid_is_alive(pid)))
        }
    }

    /// True when `pid` still names the daemon process. The first sighting
    /// records the process start time; a pid that appears later with a
    /// different start time (or that was already gone at first sight) is a
    /// reused pid and counts as gone, so the guard never waits on a
    /// stranger. A zombie counts as gone: the test is the reaper of its
    /// orphans, so a dead daemon stays a zombie child of the test (nobody
    /// steals its `wait`), and it holds no file and writes nothing. An
    /// unreadable start time for a live process is treated as alive:
    /// waiting loudly beats cleaning up early.
    #[cfg(target_os = "linux")]
    fn pid_is_alive_tracked(&mut self, pid: u32) -> bool {
        let existed = Path::new(&format!("/proc/{pid}")).exists();
        let live = super::testproc::is_live_pid(pid);
        let current = proc_starttime(pid);
        let observed = match self.observed {
            Some(observed) if observed.pid == pid => observed,
            _ => {
                let observed = ObservedPid {
                    pid,
                    start: current,
                    existed,
                };
                self.observed = Some(observed);
                return live;
            }
        };
        if !live {
            return false;
        }
        if !observed.existed {
            return false;
        }
        !matches!(
            (observed.start, current),
            (Some(first), Some(now)) if first != now
        )
    }
}

/// The one place that ends and awaits what belongs to a test's data
/// folder, before the folder goes: stop every listed project through the
/// product's own `runner stop` (a failed stop fails the test loudly, never
/// thrown away), then wait (bounded, evented) until the test has no owned
/// descendants left, then until no process holds the folder any more.
/// Returns who still holds at the deadline, so the fixture fails THAT test
/// with their names.
pub fn quiesce_data_dir(
    binary: &std::path::Path,
    data_dir: &std::path::Path,
    projects: &[(String, String)],
    timeout: Duration,
) -> Vec<super::temp_dir::Holder> {
    super::testproc::become_subreaper();
    let _guarded = super::testproc::note_guarded_dir(data_dir);
    for (project, actor) in projects {
        if let Err(error) = run_stop(binary, data_dir, project, actor) {
            let message = format!(
                "TESTLEFT-STOP quiesce: `runner stop` for project {project} failed: {error}; \
                 a failed stop is a failed test, never thrown away"
            );
            if std::thread::panicking() {
                eprintln!("{message}");
            } else {
                panic!("{message}");
            }
        }
    }
    let scope = super::testproc::auto_scope();
    let owned = super::testproc::wait_for_descendants_gone(data_dir, scope, timeout);
    if !owned.is_empty() {
        let alive = super::testproc::kill_descendants(&owned, Duration::from_secs(5));
        let mut stragglers = owned;
        for survivor in &alive {
            if !stragglers.iter().any(|owned| owned.pid == survivor.pid) {
                stragglers.push(survivor.clone());
            }
        }
        let message = format!(
            "TESTLEFT-LEFTOVER quiesce: {} descendant(s) of {} survived the stop: {}",
            stragglers.len(),
            data_dir.display(),
            stragglers
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ")
        );
        if std::thread::panicking() {
            eprintln!("{message}");
        } else {
            panic!("{message}");
        }
    }
    super::temp_dir::wait_for_holders_gone(data_dir, timeout)
}

/// Run the product's own `runner stop` and look at its result: success is
/// `Ok`, anything else (spawn error, timeout, failing exit) is `Err` with
/// the stderr tail. A stop refused by the known transient-unit race ("not
/// loaded": the unit unloads between the stop's query and its signal under
/// parallel load) is retried boundedly; what still fails is returned, never
/// thrown away.
fn run_stop(
    binary: &std::path::Path,
    data_dir: &std::path::Path,
    project: &str,
    actor: &str,
) -> Result<(), String> {
    let mut last = String::new();
    for _ in 0..3 {
        match run_stop_once(binary, data_dir, project, actor) {
            Ok(()) => return Ok(()),
            Err(error) if error.contains("not loaded") => {
                last = error;
            }
            Err(error) => return Err(error),
        }
    }
    Err(last)
}

/// stderr of a `runner stop` goes to a file, not a pipe: no drain thread
/// (threads can be exhausted under parallel load) and no pipe deadlock (a
/// file never blocks the writer). Removed right after the read; a stale one
/// from a crashed run is truncated, never read.
static STOP_LOG_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn run_stop_once(
    binary: &std::path::Path,
    data_dir: &std::path::Path,
    project: &str,
    actor: &str,
) -> Result<(), String> {
    let log = std::env::temp_dir().join(format!(
        "wefton-stop-stderr-{}-{}.log",
        std::process::id(),
        STOP_LOG_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let capture = std::fs::File::create(&log).ok();
    let mut child = match Command::new(binary)
        .args(["runner", "stop", "--project", project, "--actor", actor])
        .arg("--data-dir")
        .arg(data_dir)
        .env("WEFTON_RUNNER_AUTO_START", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(
            capture
                .map(std::process::Stdio::from)
                .unwrap_or(Stdio::null()),
        )
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            let _ = std::fs::remove_file(&log);
            return Err(format!("cannot run `runner stop`: {error}"));
        }
    };
    let _noted = super::testproc::NotedSpawn::note(&child);
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stderr = read_stop_log(&log);
                let _ = std::fs::remove_file(&log);
                if status.success() {
                    return Ok(());
                }
                return Err(format!(
                    "exit {}: {}",
                    status
                        .code()
                        .map(|code| code.to_string())
                        .unwrap_or_else(|| "signal".to_string()),
                    stderr.trim()
                ));
            }
            Ok(None) if start.elapsed() < STOP_TIMEOUT => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(&log);
                return Err(format!("timed out after {STOP_TIMEOUT:?}"));
            }
        }
    }
}

fn read_stop_log(log: &std::path::Path) -> String {
    use std::io::Read;
    let mut stderr = String::new();
    if let Ok(file) = std::fs::File::open(log) {
        let _ = file.take(4096).read_to_string(&mut stderr);
    }
    stderr
}

impl Drop for RunnerStopGuard {
    fn drop(&mut self) {
        // Never panic while the test is already failing: a second panic in
        // the same thread would abort the whole test binary.
        #[cfg(target_os = "linux")]
        if !std::thread::panicking()
            && let Some(runner) = self.recorded_pid_now()
        {
            assert_children_collected(runner);
        }
        if let Err(error) = run_stop(&self.binary, &self.data_dir, &self.project, &self.actor) {
            let message = format!(
                "RunnerStopGuard: `runner stop` for project {} failed: {error}; \
                 a failed stop is a failed test, never thrown away",
                self.project
            );
            if std::thread::panicking() {
                eprintln!("{message}");
            } else {
                panic!("{message}");
            }
            return;
        }
        let start = Instant::now();
        loop {
            let quiet = match self.runner_is_quiet() {
                Ok(quiet) => quiet,
                Err(error) => {
                    let message = format!(
                        "RunnerStopGuard: store read failed for project {} (data_dir={}): {error}; \
                         failing loudly so the cleanup failure is never silent",
                        self.project,
                        self.data_dir.display(),
                    );
                    if std::thread::panicking() {
                        eprintln!("{message}");
                    } else {
                        panic!("{message}");
                    }
                    return;
                }
            };
            if quiet {
                // The record is quiet, but the record is not the kernel:
                // await every owned descendant of the test first (a writer
                // between two writes holds nothing, so open files cannot be
                // the gate), then every process that still holds the data
                // folder. What survives the stop is ended through its pidfd
                // and fails loudly.
                let scope = super::testproc::auto_scope();
                let owned = super::testproc::wait_for_descendants_gone(
                    &self.data_dir,
                    scope,
                    self.timeout.min(Duration::from_secs(60)),
                );
                if !owned.is_empty() {
                    let alive = super::testproc::kill_descendants(&owned, Duration::from_secs(5));
                    let mut stragglers = owned;
                    for survivor in &alive {
                        if !stragglers.iter().any(|owned| owned.pid == survivor.pid) {
                            stragglers.push(survivor.clone());
                        }
                    }
                    let message = format!(
                        "RunnerStopGuard: {} descendant(s) of {} survived `runner stop` for project {}; {}; \
                         failing loudly so the leaked writer is never silent",
                        stragglers.len(),
                        self.data_dir.display(),
                        self.project,
                        stragglers
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join("; ")
                    );
                    if std::thread::panicking() {
                        eprintln!("{message}");
                    } else {
                        panic!("{message}");
                    }
                    return;
                }
                let left = super::temp_dir::wait_for_holders_gone(
                    &self.data_dir,
                    self.timeout.min(Duration::from_secs(30)),
                );
                if !left.is_empty() {
                    let message = format!(
                        "RunnerStopGuard: {} holder(s) of {} survived `runner stop` for project {}; {}; \
                         failing loudly so the leaked writer is never silent",
                        left.len(),
                        self.data_dir.display(),
                        self.project,
                        left.iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join("; ")
                    );
                    if std::thread::panicking() {
                        eprintln!("{message}");
                    } else {
                        panic!("{message}");
                    }
                }
                return;
            }
            if start.elapsed() >= self.timeout {
                let pid = self
                    .recorded_pid_now()
                    .map(|pid| pid.to_string())
                    .unwrap_or_else(|| "absent".to_string());
                let message = format!(
                    "RunnerStopGuard: runner for project {} did not stop within {:?} (data_dir={}); recorded pid={pid}; {}; \
                     failing loudly so the leaked daemon is never silent",
                    self.project,
                    self.timeout,
                    self.data_dir.display(),
                    self.describe()
                );
                if std::thread::panicking() {
                    eprintln!("{message}");
                } else {
                    panic!("{message}");
                }
                return;
            }
            std::thread::sleep(POLL);
        }
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;
    use wefton_state_ports::store::InsertRecord;
    use wefton_storage::st_store::{FileStoreOptions, open_file_store};

    fn open_store(dir: PathBuf) -> Box<dyn StorePort> {
        Box::new(open_file_store(FileStoreOptions {
            dir,
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        }))
    }

    fn stopped_fields_for(pid: u64) -> std::collections::BTreeMap<String, JsonValue> {
        [
            (
                "pid".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(pid)),
            ),
            (
                "processStartedAt".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            ),
            (
                "status".to_string(),
                JsonValue::String("stopped".to_string()),
            ),
        ]
        .into()
    }

    fn running_fields(pid: u64) -> std::collections::BTreeMap<String, JsonValue> {
        [
            (
                "pid".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(pid)),
            ),
            (
                "processStartedAt".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            ),
            (
                "status".to_string(),
                JsonValue::String("running".to_string()),
            ),
        ]
        .into()
    }

    fn seed(
        data_dir: &std::path::Path,
        project: &str,
        pid_fields: std::collections::BTreeMap<String, JsonValue>,
        with_lock: bool,
    ) {
        let dir = data_dir.join("projects").join(project);
        std::fs::create_dir_all(&dir).unwrap();
        let store = open_file_store(FileStoreOptions {
            dir,
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        });
        store
            .insert(
                "runner-pid",
                &InsertRecord {
                    id: project.into(),
                    fields: pid_fields,
                },
            )
            .unwrap();
        if with_lock {
            store
                .insert(
                    "runner-start-lock",
                    &InsertRecord {
                        id: project.into(),
                        fields: [("owner".to_string(), JsonValue::String("test".into()))].into(),
                    },
                )
                .unwrap();
        }
    }

    const PROJECT: &str = "project_0000000000000000000000000000aa01";

    #[test]
    fn empty_data_dir_is_immediately_quiet() {
        let temp = tempfile::tempdir().unwrap();
        // `/bin/true` stands in for the CLI: stop "succeeds" and there is
        // no daemon to wait for, so the drop returns at once.
        let guard = RunnerStopGuard::new(
            "/bin/true",
            temp.path().to_path_buf(),
            PROJECT,
            "human:test",
            open_store,
        )
        .with_timeout(Duration::from_secs(5));
        drop(guard);
    }

    #[test]
    fn stopped_record_without_lock_is_quiet() {
        let temp = tempfile::tempdir().unwrap();
        // A pid no OS hands out, so the liveness check sees a dead pid and
        // the stopped record is quiet at once.
        seed(
            temp.path(),
            PROJECT,
            stopped_fields_for(u64::from(u32::MAX)),
            false,
        );
        let guard = RunnerStopGuard::new(
            "/bin/true",
            temp.path().to_path_buf(),
            PROJECT,
            "human:test",
            open_store,
        )
        .with_timeout(Duration::from_secs(5));
        drop(guard);
    }

    #[test]
    fn stuck_running_record_with_lock_times_out_loudly() {
        let temp = tempfile::tempdir().unwrap();
        // A pid no OS hands out, so the OS check cannot end the wait; the
        // held lock must not end it either.
        seed(
            temp.path(),
            PROJECT,
            running_fields(u64::from(u32::MAX)),
            true,
        );
        let guard = RunnerStopGuard::new(
            "/bin/true",
            temp.path().to_path_buf(),
            PROJECT,
            "human:test",
            open_store,
        )
        .with_timeout(Duration::from_secs(1));
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            drop(guard);
        }));
        let message = caught.expect_err("the stuck guard must fail loudly");
        let text = message
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| message.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_default();
        assert!(
            text.contains("did not stop within"),
            "loud timeout names the failure: {text}"
        );
        assert!(
            text.contains(PROJECT),
            "loud timeout names the project: {text}"
        );
    }

    /// A daemon that has written `stopped` and released the lock but has not
    /// exited yet (it may still write state): the guard must wait for the
    /// exit instead of returning on the record. Fails on the pre-fix logic,
    /// which treats stopped-plus-no-lock as quiet at once.
    #[cfg(target_os = "linux")]
    #[test]
    fn stopped_record_with_live_pid_waits_until_exit() {
        let temp = tempfile::tempdir().unwrap();
        // A fake daemon that pauses after the stopped record, then exits on
        // its own. A reaper thread waits for the child so its /proc entry
        // goes away on exit (an unreaped zombie would keep /proc present).
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("2")
            .spawn()
            .unwrap();
        let pid = child.id();
        let noted = crate::testproc::NotedSpawn::note(&child);
        let reaper = std::thread::spawn(move || {
            let _noted = noted;
            let _ = child.wait();
        });
        assert!(
            Path::new(&format!("/proc/{pid}")).exists(),
            "the fixture sleep must be alive before the guard drop"
        );
        seed(
            temp.path(),
            PROJECT,
            stopped_fields_for(u64::from(pid)),
            false,
        );
        let guard = RunnerStopGuard::new(
            "/bin/true",
            temp.path().to_path_buf(),
            PROJECT,
            "human:test",
            open_store,
        )
        .with_timeout(Duration::from_secs(10));
        let start = Instant::now();
        drop(guard);
        let elapsed = start.elapsed();
        reaper.join().unwrap();
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "the guard must wait until the stopped-but-live pid exits"
        );
        assert!(
            elapsed >= Duration::from_secs(1),
            "the guard must wait for the exit (returned after {elapsed:?}, sleep was 2s)"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn proc_starttime_is_stable_for_live_pid_and_absent_for_dead() {
        let live = std::process::id();
        let first = proc_starttime(live);
        assert!(first.is_some(), "a live pid must have a start time");
        assert_eq!(
            first,
            proc_starttime(live),
            "the start time must be stable across reads"
        );
        assert_eq!(
            proc_starttime(u32::MAX),
            None,
            "a pid no OS hands out has no start time"
        );
    }

    /// A stand-in `runner stop`: exits as told on stderr, so the result path
    /// is covered without building the product.
    #[cfg(target_os = "linux")]
    fn fake_stop(dir: &std::path::Path, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let binary = dir.join("wefton");
        std::fs::write(&binary, script).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        binary
    }

    /// A failing stop is returned with its stderr tail, never thrown away:
    /// plant the fault (exit 3) and the caller sees it.
    #[cfg(target_os = "linux")]
    #[test]
    fn failing_stop_is_returned_not_thrown_away() {
        let temp = tempfile::tempdir().unwrap();
        let binary = fake_stop(temp.path(), "#!/bin/sh\necho 'boom-stop' >&2\nexit 3\n");
        let error = run_stop(&binary, temp.path(), PROJECT, "human:test").unwrap_err();
        assert!(
            error.contains("boom-stop") && error.contains('3'),
            "the failure carries exit and stderr: {error}"
        );
    }

    /// A succeeding stop reads as success.
    #[cfg(target_os = "linux")]
    #[test]
    fn succeeding_stop_is_ok() {
        let temp = tempfile::tempdir().unwrap();
        let binary = fake_stop(temp.path(), "#!/bin/sh\nexit 0\n");
        run_stop(&binary, temp.path(), PROJECT, "human:test").unwrap();
    }

    /// The known transient-unit race ("not loaded") converges by retry; the
    /// attempts are bounded and the success stands.
    #[cfg(target_os = "linux")]
    #[test]
    fn not_loaded_stop_retries_boundedly_then_succeeds() {
        let temp = tempfile::tempdir().unwrap();
        let counter = temp.path().join("attempts");
        let binary = fake_stop(
            temp.path(),
            &format!(
                "#!/bin/sh\necho x >> {}\nn=$(wc -l < {} | tr -d ' ')\nif [ \"$n\" -lt 3 ]; then echo 'Unit x not loaded' >&2; exit 5; fi\nexit 0\n",
                counter.display(),
                counter.display()
            ),
        );
        run_stop(&binary, temp.path(), PROJECT, "human:test").unwrap();
        let attempts = std::fs::read_to_string(&counter).unwrap().lines().count();
        assert_eq!(attempts, 3, "two race retries, then the success");
    }

    /// A stop that keeps failing with "not loaded" is still returned after
    /// the bounded retries, never silently swallowed.
    #[cfg(target_os = "linux")]
    #[test]
    fn persistent_not_loaded_stop_is_returned() {
        let temp = tempfile::tempdir().unwrap();
        let binary = fake_stop(
            temp.path(),
            "#!/bin/sh\necho 'Unit x not loaded' >&2\nexit 5\n",
        );
        let error = run_stop(&binary, temp.path(), PROJECT, "human:test").unwrap_err();
        assert!(
            error.contains("not loaded"),
            "the persistent race is still reported: {error}"
        );
    }
}
