//! One line per minute: the soak sampler (SOAK).
//!
//! Every sample records, as one JSON object per line: each live wefton
//! process (rss, open files, threads, cpu), process and thread counts,
//! database sizes and row counts, the size of every folder in the data
//! directory, and the time and exit status of `status` and of
//! `task create` (a failing command is recorded as a failure, never as a
//! mere latency). The caller keeps sampling while the load runs and through
//! the idle phase; wake-ups per hour come from the cpu and context-switch
//! deltas between lines. Process membership comes from the run's dedicated
//! cgroup when supplied, or the inherited environment marker and ancestry.

use super::soak_common::daemon_alive;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How often the sampler writes a line.
pub const SAMPLE_EVERY: Duration = Duration::from_secs(30);

/// Keep idle probes equally sparse in smoke and full rehearsals. A probe
/// never makes a sample non-idle: `idle` names the phase, not the probe.
pub const IDLE_PROBE_INTERVAL: Duration = Duration::from_secs(150);

pub struct Sampler {
    stop: Arc<AtomicBool>,
    idle: Arc<AtomicBool>,
    turns: Arc<AtomicU64>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Sampler {
    /// Sample `data_dir` into `out_file` until [`Sampler::finish`] runs.
    /// Probe tasks are filed under `probe_project`. Probes run against the
    /// same data dir and home as the rehearsal, never the real ones.
    /// `projects` are the runner projects watched for liveness: a sample
    /// taken while none of their runners lives is marked `gone`.
    pub fn start(
        data_dir: &Path,
        home: &Path,
        out_file: &Path,
        probe_project: &str,
        projects: &[&str],
    ) -> Self {
        Self::start_every(
            data_dir,
            home,
            out_file,
            probe_project,
            projects,
            if super::soak_common::full() {
                SAMPLE_EVERY
            } else {
                // Keep the smoke test responsive while avoiding constant
                // runner-state reads during its idle CPU measurement.
                Duration::from_secs(5)
            },
        )
    }

    /// Same, sampling every `every`: the leak test samples every few
    /// seconds so a short run still yields a judged series.
    pub fn start_every(
        data_dir: &Path,
        home: &Path,
        out_file: &Path,
        probe_project: &str,
        projects: &[&str],
        every: Duration,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let idle = Arc::new(AtomicBool::new(false));
        let turns = Arc::new(AtomicU64::new(0));
        let thread = std::thread::spawn({
            let stop = stop.clone();
            let idle = idle.clone();
            let source = SampleSource {
                data_dir: data_dir.to_path_buf(),
                home: home.to_path_buf(),
                out_file: out_file.to_path_buf(),
                probe_project: probe_project.to_string(),
                projects: projects.iter().map(|project| project.to_string()).collect(),
                every,
                turns: turns.clone(),
            };
            move || run(&stop, &idle, &source)
        });
        Self {
            stop,
            idle,
            turns,
            thread: Some(thread),
        }
    }

    pub fn set_idle(&self, idle: bool) {
        self.idle.store(idle, Ordering::SeqCst);
    }

    pub fn record_turn(&self) {
        self.turns.fetch_add(1, Ordering::Relaxed);
    }

    /// Stop sampling and wait for the sampler thread.
    pub fn finish(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Sampler {
    /// A killed test stops sampling on the way out: the thread may still
    /// finish one in-flight probe, then sees the flag and exits.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Where the samples come from and where they go.
struct SampleSource {
    data_dir: PathBuf,
    home: PathBuf,
    out_file: PathBuf,
    probe_project: String,
    projects: Vec<String>,
    every: Duration,
    turns: Arc<AtomicU64>,
}

fn run(stop: &AtomicBool, idle: &AtomicBool, source: &SampleSource) {
    let SampleSource {
        data_dir,
        home,
        out_file,
        probe_project,
        projects,
        every,
        turns,
    } = source;
    let mut nth = 0_u64;
    let mut last_idle_probe = None;
    while !stop.load(Ordering::SeqCst) {
        let started = Instant::now();
        // Samples come from the LIVING runner only: the rehearsal stops the
        // sampler before stopping the runners, and any sample taken while no
        // watched runner lives is marked `gone` and never used.
        let alive = projects
            .iter()
            .any(|project| daemon_alive(data_dir, project));
        let idle_now = idle.load(Ordering::SeqCst);
        let probe = if idle_now {
            if idle_probe_due(last_idle_probe, started) {
                last_idle_probe = Some(started);
                true
            } else {
                false
            }
        } else {
            last_idle_probe = None;
            true
        };
        let mark = SampleMark {
            idle: idle_now,
            gone: !alive,
            turns: turns.load(Ordering::Relaxed),
        };
        let line = sample(data_dir, home, probe_project, projects, probe, nth, mark);
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(out_file)
        {
            use std::io::Write;
            let _ = writeln!(file, "{line}");
        }
        nth += 1;
        while started.elapsed() < *every && !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

fn idle_probe_due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|last| now.saturating_duration_since(last) >= IDLE_PROBE_INTERVAL)
}

#[test]
fn idle_probe_cadence_is_independent_of_sample_rate() {
    let start = Instant::now();
    assert!(idle_probe_due(None, start));
    assert!(!idle_probe_due(
        Some(start),
        start + Duration::from_secs(149)
    ));
    assert!(idle_probe_due(
        Some(start),
        start + Duration::from_secs(150)
    ));
}

/// What the line says about the run: `idle` names the phase (a probe never
/// makes a sample non-idle), `gone` marks a sample taken while no watched
/// runner lived (never used in a comparison).
struct SampleMark {
    idle: bool,
    gone: bool,
    turns: u64,
}

fn sample(
    data_dir: &Path,
    home: &Path,
    probe_project: &str,
    projects: &[String],
    probe: bool,
    nth: u64,
    mark: SampleMark,
) -> serde_json::Value {
    let idle = mark.idle;
    let gone = mark.gone;
    let procs = processes(data_dir);
    let runners: Option<Vec<u32>> = projects
        .iter()
        .map(|project| super::soak_common::holder_pid(data_dir, project))
        .collect();
    let cpu_work_ns = cpu_work_ns();
    let measured_at = unix_ms();
    let count = procs.as_ref().map(Vec::len);
    let db = database_sizes(data_dir);
    let (status_ms, status_ok, status_err, task_create_ms, task_create_ok, task_create_err) =
        if probe {
            let (status_ms, status_ok, status_err) = time_status(data_dir, home);
            let (task_create_ms, task_create_ok, task_create_err) =
                time_task_create(data_dir, home, probe_project, nth);
            (
                Some(status_ms),
                Some(status_ok),
                Some(status_err),
                Some(task_create_ms),
                Some(task_create_ok),
                Some(task_create_err),
            )
        } else {
            (None, None, None, None, None, None)
        };
    serde_json::json!({
        "nth": nth,
        "unix_ms": measured_at,
        "cpu_work_ns": cpu_work_ns,
        "idle": idle,
        "gone": gone,
        "processes": procs,
        "runner_pids": runners,
        "proc_count": count,
        "turns": mark.turns,
        "db": db,
        "dirs": dir_sizes(data_dir),
        "status_ms": status_ms,
        "status_ok": status_ok,
        "status_err": status_err,
        "task_create_ms": task_create_ms,
        "task_create_ok": task_create_ok,
        "task_create_err": task_create_err,
    })
}

/// Measure the same fixed computation on the sampling thread, excluding time
/// when it is descheduled. A missing clock reading makes the judge fail closed.
pub(super) fn cpu_work_ns() -> Option<u64> {
    fn thread_cpu_ns() -> Option<u64> {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `time` is a valid writable timespec and the clock is local.
        #[allow(unsafe_code, reason = "read the sampling thread's CPU clock")]
        let result = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
        if result != 0 {
            return None;
        }
        u64::try_from(time.tv_sec)
            .ok()?
            .checked_mul(1_000_000_000)?
            .checked_add(u64::try_from(time.tv_nsec).ok()?)
    }
    let before = thread_cpu_ns()?;
    let mut value = 1_u64;
    for _ in 0..8_000_000 {
        value = std::hint::black_box(value)
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
    }
    std::hint::black_box(value);
    thread_cpu_ns()?
        .checked_sub(before)
        .filter(|elapsed| *elapsed > 0)
}

fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|span| span.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

/// A probe's latency with its exit status: a failing command must never be
/// recorded as a mere latency. The third value is the first line of stderr
/// when the probe fails, so a red bound names its cause.
fn time_status(data_dir: &Path, home: &Path) -> (u64, bool, Option<String>) {
    let started = Instant::now();
    let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["status", "--data-dir"])
        .arg(data_dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("WEFTON_RUNNER_AUTO_START", "0")
        .env("WEFTON_LANG", "en")
        .current_dir(data_dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .output();
    let (ok, err) = match output {
        Ok(output) if output.status.success() => (true, None),
        Ok(output) => (false, first_err_line(&output.stderr)),
        Err(error) => (false, Some(format!("spawn failed: {error}"))),
    };
    (
        started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
        ok,
        err,
    )
}

fn time_task_create(
    data_dir: &Path,
    home: &Path,
    probe_project: &str,
    nth: u64,
) -> (u64, bool, Option<String>) {
    let brief = std::env::temp_dir().join(format!("soak-probe-{}-{nth}.md", std::process::id()));
    let _ = std::fs::write(
        &brief,
        "TIER: T1\nGOAL: SOAK-PROBE latency probe, not a rehearsal task.\nCHECKS: none.\nLIMITS: none.\nREPORT: none.\n",
    );
    let started = Instant::now();
    let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "task",
            "create",
            "--project",
            probe_project,
            "--actor",
            "human:test",
            "--brief-file",
        ])
        .arg(&brief)
        .arg("--request-id")
        .arg(format!("soak-probe-{nth}"))
        .arg("--data-dir")
        .arg(data_dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("WEFTON_RUNNER_AUTO_START", "0")
        .env("WEFTON_LANG", "en")
        .current_dir(data_dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .output();
    let (ok, err) = match output {
        Ok(output) if output.status.success() => (true, None),
        Ok(output) => (false, first_err_line(&output.stderr)),
        Err(error) => (false, Some(format!("spawn failed: {error}"))),
    };
    let _ = std::fs::remove_file(&brief);
    (
        started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
        ok,
        err,
    )
}

fn first_err_line(stderr: &[u8]) -> Option<String> {
    String::from_utf8_lossy(stderr)
        .lines()
        .next()
        .map(|line| line.chars().take(300).collect())
}

/// The run's marker identifies its roots. Descendants still count if they
/// cleared their environment. Include every member of each dedicated
/// sandbox cgroup those processes own, even after reparenting.
fn processes(data_dir: &Path) -> Option<Vec<serde_json::Value>> {
    use std::collections::BTreeSet;
    use std::os::unix::ffi::OsStrExt;
    let mut marker = b"LC_WEFTON_SOAK_RUN=".to_vec();
    marker.extend_from_slice(data_dir.as_os_str().as_bytes());
    let mut owned = BTreeSet::new();
    let mut stats = BTreeMap::new();
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let (prefix, fields) = stat.rsplit_once(')')?;
        let parent = fields.split_whitespace().nth(1)?.parse::<u32>().ok()?;
        let name = prefix.split_once('(')?.1;
        let marked = std::fs::read(entry.path().join("environ"))
            .is_ok_and(|env| env.split(|byte| *byte == 0).any(|pair| pair == marker));
        if marked {
            owned.insert(pid);
        }
        stats.insert(pid, (parent, name.to_owned(), fields.to_owned()));
    }
    loop {
        let descended: Vec<_> = stats
            .iter()
            .filter_map(|(&pid, (parent, _, _))| {
                (owned.contains(parent) && !owned.contains(&pid)).then_some(pid)
            })
            .collect();
        if descended.is_empty() {
            break;
        }
        owned.extend(descended);
    }
    let groups: BTreeSet<_> = owned
        .iter()
        .filter_map(|pid| unified_cgroup(*pid))
        .filter(|group| {
            group
                .file_name()
                .and_then(|name| name.to_str()?.strip_suffix(".scope"))
                .is_some_and(wefton_process::scope_unit::is_own_unit)
        })
        .collect();
    if !groups.is_empty() {
        owned.extend(stats.keys().copied().filter(|pid| {
            unified_cgroup(*pid)
                .is_some_and(|group| groups.iter().any(|owned| group.starts_with(owned)))
        }));
    }
    let hz = rustix::param::clock_ticks_per_second();
    let page_kb = rustix::param::page_size() as u64 / 1024;
    Some(owned.into_iter().filter_map(|pid| {
        let (_, name, stat) = &stats[&pid];
        let fields: Vec<&str> = stat.split_whitespace().collect();
        let uint = |field: usize| fields.get(field)?.parse::<u64>().ok();
        let start = uint(19);
        let proc = PathBuf::from(format!("/proc/{pid}"));
        let fds = std::fs::read_dir(proc.join("fd")).ok().and_then(|mut entries| {
            entries.try_fold(0_u64, |count, entry| entry.ok().map(|_| count + 1))
        });
        // A task can exit between enumeration and fd collection. Omit an
        // identity proven gone, but retain a null measurement on a live
        // process so the judge rejects it.
        let zombie = match std::fs::read_to_string(proc.join("stat")) {
            Ok(current) => {
                let fields = current.rsplit_once(')')?.1;
                let current_start = fields.split_whitespace().nth(19)?.parse::<u64>().ok();
                if current_start.is_some() && start.is_some() && current_start != start {
                    return None;
                }
                fields.split_whitespace().next() == Some("Z")
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
            Err(_) => fields.first() == Some(&"Z"),
        };
        let cpu_ms = uint(11).zip(uint(12)).map(|(user, system)| (user + system) * 1000 / hz);
        Some(serde_json::json!({
            "pid": pid, "name": name, "start": start, "rss_kb": uint(21).map(|pages| pages * page_kb),
            "fds": if zombie { Some(0) } else { fds },
            "zombie": zombie,
            "threads": uint(17), "cpu_ms": cpu_ms,
        }))
    }).collect())
}

fn unified_cgroup(pid: u32) -> Option<PathBuf> {
    let groups = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    groups
        .lines()
        .find_map(|line| line.strip_prefix("0::").map(PathBuf::from))
}

#[cfg(feature = "test-runtime")]
pub fn measure(data_dir: &Path, turns: usize) -> serde_json::Value {
    let processes = processes(data_dir);
    serde_json::json!({
        "processes": processes,
        "proc_count": processes.as_ref().map(Vec::len),
        "dirs": dir_sizes(data_dir),
        "turns": turns,
        "unix_ms": unix_ms(),
    })
}

/// Every database: bytes on disk plus row counts of the soak collections.
fn database_sizes(data_dir: &Path) -> serde_json::Value {
    let mut dbs = Vec::new();
    let mut paths = vec![data_dir.join("wefton.db")];
    if let Ok(entries) = std::fs::read_dir(data_dir.join("projects")) {
        for entry in entries.flatten() {
            let db = entry.path().join("wefton.db");
            if db.is_file() {
                paths.push(db);
            }
        }
    }
    for path in paths {
        let bytes = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
        let rows = count_rows(&path);
        dbs.push(serde_json::json!({
            "path": path.strip_prefix(data_dir).unwrap_or(&path).to_string_lossy(),
            "bytes": bytes,
            "rows": rows,
        }));
    }
    serde_json::Value::Array(dbs)
}

fn count_rows(db: &Path) -> serde_json::Value {
    let Some(dir) = db.parent() else {
        return serde_json::Value::Null;
    };
    if !db.exists() {
        return serde_json::json!({"host-run-records": 0});
    }
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: dir.to_path_buf(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
    let mut rows = BTreeMap::new();
    for collection in [
        "tasks",
        "messages",
        "messages-archive",
        "runs",
        "host-run-records",
        "turn-contexts",
        "review-records",
        "agents",
        "runtime-sessions",
        "verification-check-launches",
        "accounting-receipts",
        "runner-running",
    ] {
        use wefton_state_ports::store::StorePort;
        if let Ok(listed) = store.list(collection, &|_| true) {
            rows.insert(collection.to_string(), serde_json::json!(listed.len()));
        }
    }
    serde_json::Value::Object(rows.into_iter().collect())
}

/// Bytes of every top-level entry in the data directory (bounded walk).
fn dir_sizes(data_dir: &Path) -> serde_json::Value {
    let mut sizes = serde_json::Map::new();
    let Ok(entries) = std::fs::read_dir(data_dir) else {
        return serde_json::Value::Null;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return serde_json::Value::Null;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        sizes.insert(
            name,
            serde_json::json!(tree_bytes(&entry.path(), &mut 50_000)),
        );
    }
    serde_json::Value::Object(sizes)
}

fn tree_bytes(path: &Path, budget: &mut usize) -> Option<u64> {
    *budget = budget.checked_sub(1)?;
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(0),
        Err(_) => return None,
    };
    if !meta.is_dir() {
        return Some(meta.len());
    }
    let mut entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(0),
        Err(_) => return None,
    };
    entries.try_fold(0_u64, |size, entry| {
        size.checked_add(tree_bytes(&entry.ok()?.path(), budget)?)
    })
}

/// Read back sampler lines for the end-of-run summary.
pub fn read_lines(path: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or(serde_json::Value::Null))
        .collect()
}

/// (status p50, status max, create p50, create max) in milliseconds.
pub fn latency_summary(lines: &[serde_json::Value]) -> (u64, u64, u64, u64) {
    fn quantiles(key: &str, lines: &[serde_json::Value]) -> (u64, u64) {
        let mut values: Vec<u64> = lines
            .iter()
            .filter_map(|line| line.get(key)?.as_u64())
            .collect();
        values.sort_unstable();
        if values.is_empty() {
            return (0, 0);
        }
        (values[values.len() / 2], values[values.len() - 1])
    }
    let (status_p50, status_max) = quantiles("status_ms", lines);
    let (create_p50, create_max) = quantiles("task_create_ms", lines);
    (status_p50, status_max, create_p50, create_max)
}
