#[cfg(not(windows))]
use std::process::Command;
use std::time::{Duration, SystemTime};
use wefton_execution_ports::runner_host::StartComparison;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessIdentityStatus {
    Dead,
    Unconfirmed,
    /// The recorded process, proven.
    Match,
    Mismatch,
    /// A record of an earlier form after a corrected clock: living, but no
    /// signal may rest on it.
    Possible,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessIdentityQuery {
    pub pid: u32,
    pub process_started_at: Option<std::time::SystemTime>,
    pub fresh: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CacheKey {
    pid: u32,
    start_ms: i64,
}

struct CacheEntry {
    key: CacheKey,
    status: ProcessIdentityStatus,
    inserted: std::time::Instant,
}

static IDENTITY_CACHE: std::sync::Mutex<Vec<CacheEntry>> = std::sync::Mutex::new(Vec::new());

fn cache_key(pid: u32, start: Option<SystemTime>) -> CacheKey {
    let ms = start
        .and_then(|s| s.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(i64::MIN);
    CacheKey { pid, start_ms: ms }
}

#[cfg(not(windows))]
fn run_with_timeout(cmd: Command, timeout: Duration) -> Option<std::process::Output> {
    let outcome = crate::bounded::run_bounded(crate::bounded::BoundedSpec {
        program: cmd.get_program().to_string_lossy().into_owned(),
        args: crate::bounded::command_args(&cmd),
        env: std::env::var("PATH")
            .map(|path| [("PATH".to_string(), path)].into_iter().collect())
            .unwrap_or_default(),
        cwd: std::path::PathBuf::new(),
        stdin: crate::bounded::BoundedStdin::Null,
        timeout,
        cleanup: Duration::from_millis(500),
        appcontainer_sid: None,
        max_output: 1 << 20,
        stdout_cap: 1 << 20,
        stderr_cap: 1 << 20,
    });
    if outcome.cleanup != crate::bounded::BoundedCleanup::VerifiedDead {
        wefton_foundation::eprintln_clean!("process identity command cleanup unconfirmed");
        return None;
    }
    if outcome.timed_out || outcome.spawn_error.is_some() {
        return None;
    }
    Some(std::process::Output {
        status: outcome.exit?,
        stdout: outcome.stdout,
        stderr: outcome.stderr,
    })
}

#[cfg(target_os = "linux")]
pub(crate) fn clk_tck() -> u64 {
    static CLK_TCK: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    let v = CLK_TCK.get_or_init(|| {
        let mut cmd = Command::new("getconf");
        cmd.arg("CLK_TCK");
        #[cfg(target_os = "windows")]
        {
            crate::core_no_console::apply_no_console(&mut cmd, None);
        }
        match run_with_timeout(cmd, getconf_query_timeout()) {
            Some(out) if out.status.success() => String::from_utf8_lossy(&out.stdout)
                .trim()
                .parse::<u64>()
                .ok(),
            _ => None,
        }
    });
    v.unwrap_or(100)
}

pub fn process_exists(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        std::path::Path::new(&format!("/proc/{}", pid)).is_dir()
    }
    #[cfg(target_os = "windows")]
    {
        !matches!(crate::win_process::identity::live_creation(pid), Ok(None))
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let mut cmd = Command::new("ps");
        cmd.args(["-p", &pid.to_string()]);
        match run_with_timeout(cmd, Duration::from_secs(5)) {
            Some(out) => out.status.success(),
            None => false,
        }
    }
}

#[cfg(target_os = "linux")]
fn proc_stat_fields(stat: &[u8]) -> Option<std::str::SplitWhitespace<'_>> {
    let idx = stat.iter().rposition(|&b| b == b')')?;
    let rest = std::str::from_utf8(&stat[idx + 1..]).ok()?;
    Some(rest.split_whitespace())
}

#[cfg(target_os = "linux")]
fn start_from_stat(mut fields: std::str::SplitWhitespace<'_>) -> Option<SystemTime> {
    let ticks: u64 = fields.nth(19)?.parse().ok()?;
    crate::start_identity::from_ticks(crate::start_identity::boot_id()?, ticks, clk_tck())
}

#[cfg(target_os = "linux")]
fn query_start_time_platform(pid: u32) -> Option<SystemTime> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    start_from_stat(proc_stat_fields(&stat)?)
}

/// Read the state and start ticks from a single kernel process observation.
#[cfg(target_os = "linux")]
pub(crate) fn route_process_start(pid: u32) -> std::io::Result<Option<SystemTime>> {
    use std::io::{ErrorKind, Read};
    const STAT_LIMIT: u64 = 4096;
    let mut stat = Vec::new();
    match std::fs::File::open(format!("/proc/{pid}/stat"))
        .and_then(|file| file.take(STAT_LIMIT + 1).read_to_end(&mut stat))
    {
        Ok(size) if size as u64 <= STAT_LIMIT => {}
        Ok(_) => return Err(ErrorKind::InvalidData.into()),
        Err(error)
            if error.kind() == ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    }
    let fields = proc_stat_fields(&stat).ok_or(ErrorKind::InvalidData)?;
    match fields.clone().next() {
        Some("X" | "x" | "Z") => Ok(None),
        Some(_) => start_from_stat(fields)
            .map(Some)
            .ok_or_else(|| ErrorKind::InvalidData.into()),
        None => Err(ErrorKind::InvalidData.into()),
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn windows_ticks_to_system_time(ticks: u64) -> Option<SystemTime> {
    let unix_ticks = ticks.checked_sub(116_444_736_000_000_000)?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_nanos(unix_ticks.checked_mul(100)?))
}

#[cfg(target_os = "windows")]
fn query_start_time_platform(pid: u32) -> Option<SystemTime> {
    let ticks = crate::win_process::identity::live_creation(pid).ok()??;
    windows_ticks_to_system_time(ticks)
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn query_start_time_platform(pid: u32) -> Option<SystemTime> {
    let mut cmd = Command::new("ps");
    cmd.args(["-p", &pid.to_string(), "-o", "etimes="]);
    let out = run_with_timeout(cmd, ps_identity_query_timeout())?;
    if !out.status.success() {
        return None;
    }
    let secs: u64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
    let now = crate::wall_now();
    now.checked_sub(Duration::from_secs(secs))
}

pub fn query_process_start_time(pid: u32) -> Option<std::time::SystemTime> {
    if !process_exists(pid) {
        return None;
    }
    for _ in 0..2 {
        if let Some(t) = query_start_time_platform(pid) {
            return Some(t);
        }
        if !process_exists(pid) {
            return None;
        }
    }
    None
}

/// How a recorded start compares with the living process's `actual` one.
/// Between two Linux identities only equality counts, whatever the tolerance.
/// A record written by an earlier program is `Same` while the clock has not
/// moved since, and only `Possible` after a correction.
pub fn compare_start_times(
    expected: std::time::SystemTime,
    actual: std::time::SystemTime,
    tolerance: Option<std::time::Duration>,
) -> StartComparison {
    use crate::start_identity::{OldRecord, is_identity, old_record};
    let exact = |same| {
        if same {
            StartComparison::Same
        } else {
            StartComparison::Other
        }
    };
    if is_identity(actual) {
        if is_identity(expected) {
            return exact(expected == actual);
        }
        return match old_record(expected, actual) {
            Some(OldRecord::Proven) => StartComparison::Same,
            // Where the present boot time cannot be read, nothing is called
            // dead and nothing is proven.
            Some(OldRecord::Possible) | None => StartComparison::Possible,
            Some(OldRecord::Other) => StartComparison::Other,
        };
    }
    let tol = tolerance.unwrap_or_else(start_time_tolerance);
    let diff = if expected >= actual {
        expected.duration_since(actual).unwrap_or(Duration::ZERO)
    } else {
        actual.duration_since(expected).unwrap_or(Duration::ZERO)
    };
    exact(diff <= tol)
}

/// Whether the record proves the living process is the recorded one. A record
/// that only might name it answers no: ask [`compare_start_times`] for "is it
/// alive".
pub fn process_start_times_match(
    expected: std::time::SystemTime,
    actual: std::time::SystemTime,
    tolerance: Option<std::time::Duration>,
) -> bool {
    compare_start_times(expected, actual, tolerance) == StartComparison::Same
}

pub fn start_time_tolerance() -> std::time::Duration {
    Duration::from_millis(2000)
}

pub fn process_identity_status(
    query: &crate::process_identity::ProcessIdentityQuery,
) -> crate::process_identity::ProcessIdentityStatus {
    let key = cache_key(query.pid, query.process_started_at);
    let use_cache = cfg!(target_os = "windows");
    if query.fresh && use_cache {
        cache_remove(key);
    } else if use_cache && let Some(cached) = cache_get(key) {
        return cached;
    }
    if !process_exists(query.pid) {
        return crate::process_identity::ProcessIdentityStatus::Dead;
    }
    let status = match query.process_started_at {
        None => crate::process_identity::ProcessIdentityStatus::Unconfirmed,
        Some(recorded) => match query_process_start_time(query.pid) {
            None => {
                if !process_exists(query.pid) {
                    crate::process_identity::ProcessIdentityStatus::Dead
                } else {
                    crate::process_identity::ProcessIdentityStatus::Unconfirmed
                }
            }
            Some(actual) => {
                if !process_exists(query.pid) {
                    crate::process_identity::ProcessIdentityStatus::Dead
                } else {
                    match compare_start_times(recorded, actual, None) {
                        StartComparison::Same => ProcessIdentityStatus::Match,
                        StartComparison::Possible => ProcessIdentityStatus::Possible,
                        StartComparison::Other => ProcessIdentityStatus::Mismatch,
                    }
                }
            }
        },
    };
    if use_cache
        && matches!(
            status,
            crate::process_identity::ProcessIdentityStatus::Match
                | crate::process_identity::ProcessIdentityStatus::Mismatch
        )
    {
        cache_insert(key, status);
    }
    status
}

fn cache_get(key: CacheKey) -> Option<ProcessIdentityStatus> {
    let mut g = IDENTITY_CACHE.lock().ok()?;
    let now = std::time::Instant::now();
    let ttl = identity_cache_ttl();
    g.retain(|e| now.duration_since(e.inserted) <= ttl);
    g.iter().find(|e| e.key == key).map(|e| e.status)
}

fn cache_insert(key: CacheKey, status: ProcessIdentityStatus) {
    if !matches!(
        status,
        ProcessIdentityStatus::Match | ProcessIdentityStatus::Mismatch
    ) {
        return;
    }
    if let Ok(mut g) = IDENTITY_CACHE.lock() {
        let now = std::time::Instant::now();
        let ttl = identity_cache_ttl();
        g.retain(|e| e.key != key && now.duration_since(e.inserted) <= ttl);
        let cap = identity_cache_capacity();
        while g.len() >= cap {
            g.remove(0);
        }
        g.push(CacheEntry {
            key,
            status,
            inserted: now,
        });
    }
}

fn cache_remove(key: CacheKey) {
    if let Ok(mut g) = IDENTITY_CACHE.lock() {
        g.retain(|e| e.key != key);
    }
}

pub fn windows_identity_query_timeout() -> std::time::Duration {
    Duration::from_secs(20)
}

pub fn ps_identity_query_timeout() -> std::time::Duration {
    Duration::from_secs(5)
}

pub fn getconf_query_timeout() -> std::time::Duration {
    Duration::from_secs(5)
}

pub fn identity_cache_ttl() -> std::time::Duration {
    Duration::from_secs(1)
}

pub fn identity_cache_capacity() -> usize {
    256
}

#[cfg(test)]
mod cache_tests {
    use super::{ProcessIdentityStatus, cache_get, cache_insert, cache_key, cache_remove};

    #[test]
    fn cache_reuses_identical_match_within_ttl() {
        let key = cache_key(u32::MAX, Some(std::time::SystemTime::UNIX_EPOCH));
        cache_remove(key);
        cache_insert(key, ProcessIdentityStatus::Match);
        let result = cache_get(key);
        cache_remove(key);
        assert_eq!(result, Some(ProcessIdentityStatus::Match));
    }

    #[test]
    fn cache_unknown_key_is_absent() {
        let key = cache_key(u32::MAX - 1, Some(std::time::SystemTime::UNIX_EPOCH));
        cache_remove(key);
        assert!(cache_get(key).is_none());
    }

    #[test]
    fn cache_zero_key_can_be_retrieved() {
        let key = cache_key(0, Some(std::time::SystemTime::UNIX_EPOCH));
        cache_remove(key);
        cache_insert(key, ProcessIdentityStatus::Match);
        let result = cache_get(key);
        cache_remove(key);
        assert_eq!(result, Some(ProcessIdentityStatus::Match));
    }

    #[test]
    fn cache_negative_start_key_can_be_retrieved() {
        let key = cache_key(u32::MAX - 2, None);
        cache_remove(key);
        cache_insert(key, ProcessIdentityStatus::Mismatch);
        let result = cache_get(key);
        cache_remove(key);
        assert_eq!(result, Some(ProcessIdentityStatus::Mismatch));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod timeout_tests {
    use super::run_with_timeout;
    use std::time::{Duration, Instant};

    #[test]
    fn current_process_has_the_same_start_identity_across_samples() {
        let pid = std::process::id();
        let start = super::query_process_start_time(pid).unwrap();
        for _ in 0..8 {
            std::thread::sleep(Duration::from_millis(3));
            assert_eq!(super::query_process_start_time(pid), Some(start));
        }
    }

    #[test]
    fn timeout_kills_grandchild() {
        let dir = std::env::temp_dir().join(format!("wefton-identity-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("grandchild");
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args([
            "-c",
            &format!("sleep 3600 & echo $! > '{}'; wait", file.display()),
        ]);
        assert!(run_with_timeout(cmd, Duration::from_millis(200)).is_none());
        let pid: u32 = std::fs::read_to_string(&file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while std::path::Path::new(&format!("/proc/{pid}")).exists() {
            assert!(Instant::now() < deadline, "grandchild {pid} survived");
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pipe_held_by_grandchild_is_none_and_kills_it() {
        let dir = std::env::temp_dir().join(format!("wefton-identity-pipe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("grandchild");
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args([
            "-c",
            &format!("sleep 3600 & echo $! > '{}'; exit 0", file.display()),
        ]);
        assert!(run_with_timeout(cmd, Duration::from_millis(300)).is_none());
        let pid: u32 = std::fs::read_to_string(&file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while std::path::Path::new(&format!("/proc/{pid}")).exists() {
            assert!(Instant::now() < deadline, "grandchild {pid} survived");
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
