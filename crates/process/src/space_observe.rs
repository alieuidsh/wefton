//! Live per-space observation of a scope cgroup.
//!
//! The scope watch thread samples the cgroup of every watched tree about once
//! a second and writes `<data-dir>/usage/spaces/<spaceId>.json` with a temp
//! file plus rename, so readers always see one whole sample. The inventory
//! command reads these files; anything older than three sample periods reads
//! as `stale` and its values are withheld, never shown as live.
//!
//! The JSON schema is flat on purpose (this crate has no JSON writer):
//! ```json
//! {"schema":1,"spaceId":"agent_..","treeId":"tree_..","sampledAtMs":1,
//!  "memoryCurrent":2,"memoryPeak":3,"memoryMax":31,"cpuUsedUsec":4,"cpuThrottledUsec":5,
//!  "cpuQuota":20000,"cpuPeriod":100000,"cpuSlowed":false,"cpuSlowedPool":false,
//!  "pidsCurrent":6,"pidsPeak":7,"pidsMax":8,"oomKill":9,"pidsMaxEvents":10,
//!  "pidsAtCapSamples":0,"killedFor":null,"cgroup":"/sys/fs/cgroup/..."}"
//! ```
//! Unknown counters are `null`. `killedFor` names the resource whose breach
//! action killed this tree (`processes`), or is `null`. `cpuSlowed` is true
//! when more than half of the CPU periods in the last minute throttled.

use std::io::Read;
use std::path::{Path, PathBuf};

/// How often the tree owner samples memory, CPU and processes.
pub const SAMPLE_PERIOD_MS: u64 = 1000;
/// A sample older than this many periods reads as stale.
pub const STALE_PERIODS: u64 = 3;
/// Prefix of the scope unit names our launcher creates. Only cgroups with
/// this prefix may ever be killed; it must match the launcher's own prefix
/// (checked by a cross-crate test on the launcher side).
pub const SCOPE_UNIT_PREFIX: &str = "wefton-bwrap-";
/// Consecutive 1 s samples at the process cap before the tree is stopped.
pub const PIDS_AT_CAP_SAMPLES_TO_STOP: u32 = 5;
/// How often the supervisor walks disk roots for one watched tree. A walk
/// is heavy next to a cgroup read, and disks fill slowly.
pub const DISK_CHECK_PERIOD: std::time::Duration = std::time::Duration::from_secs(60);
/// The window over which CPU throttling is judged: more than half of the
/// periods throttled in the last minute reads as slowed by the CPU limit.
pub const THROTTLE_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);
/// The first disk check lands this soon after the watch attaches, so a
/// turn that starts over budget ends promptly.
pub const DISK_FIRST_CHECK: std::time::Duration = std::time::Duration::from_secs(5);
/// One disk check never walks longer than this.
pub const DISK_WALK_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);

/// One sample of a scope cgroup. Every counter is optional: a missing file or
/// an unparsable value yields `None`, never a zero that would read as measured.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CgroupSample {
    pub memory_current: Option<u64>,
    pub memory_peak: Option<u64>,
    /// Numeric `memory.max` read back from the scope. `None` when the file is
    /// missing, unparsable, or `max`: only this proves whether memory is
    /// capped, since usage counters exist with or without the controller.
    pub memory_max: Option<u64>,
    pub cpu_used_usec: Option<u64>,
    pub cpu_throttled_usec: Option<u64>,
    /// `cpu.stat` period counters for the slowed judgment. `None` when the
    /// file is missing or unparsable.
    pub cpu_periods: Option<u64>,
    pub cpu_throttled_periods: Option<u64>,
    /// Numeric `cpu.max` quota and period. `None` when the file is missing,
    /// unparsable, or `max`: only this proves whether CPU is capped, since
    /// `cpu.stat` exists in every cgroup with or without the CPU controller.
    pub cpu_quota: Option<u64>,
    pub cpu_period: Option<u64>,
    pub cpu_weight: Option<u64>,
    pub pids_current: Option<u64>,
    pub pids_peak: Option<u64>,
    pub pids_max: Option<u64>,
    pub oom_kill: Option<u64>,
    pub pids_max_events: Option<u64>,
}

fn read_capped(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut text = String::new();
    file.take(64 * 1024).read_to_string(&mut text).ok()?;
    if text.len() >= 64 * 1024 {
        return None;
    }
    Some(text)
}

fn read_number(path: &Path) -> Option<u64> {
    read_capped(path)?.trim().parse::<u64>().ok()
}

fn stat_field(text: &str, field: &str) -> Option<u64> {
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() == Some(field)
            && let Some(value) = parts.next().and_then(|word| word.parse::<u64>().ok())
        {
            return Some(value);
        }
    }
    None
}

/// Parse `cpu.max` (`$QUOTA $PERIOD` or `max $PERIOD`) into its numeric
/// quota and period. `max`, a missing file, or garbage yields `None`.
fn cpu_max_parts(text: Option<&str>) -> (Option<u64>, Option<u64>) {
    let mut words = text.unwrap_or_default().split_whitespace();
    let quota = match words.next() {
        Some("max") | None => None,
        Some(word) => word.parse::<u64>().ok().filter(|quota| *quota > 0),
    };
    let period = words
        .next()
        .and_then(|word| word.parse::<u64>().ok())
        .filter(|period| *period > 0);
    (quota, period)
}

/// Sample a cgroup v2 directory. Pure reads, no writes, no followers.
pub fn sample_cgroup(cgroup: &Path) -> CgroupSample {
    let memory_events = read_capped(&cgroup.join("memory.events"));
    let pids_events = read_capped(&cgroup.join("pids.events"));
    let cpu_stat = read_capped(&cgroup.join("cpu.stat"));
    let (cpu_quota, cpu_period) = cpu_max_parts(read_capped(&cgroup.join("cpu.max")).as_deref());
    CgroupSample {
        memory_current: read_number(&cgroup.join("memory.current")),
        memory_peak: read_number(&cgroup.join("memory.peak")),
        memory_max: read_number(&cgroup.join("memory.max")),
        cpu_used_usec: cpu_stat
            .as_deref()
            .and_then(|s| stat_field(s, "usage_usec")),
        cpu_throttled_usec: cpu_stat
            .as_deref()
            .and_then(|s| stat_field(s, "throttled_usec")),
        cpu_periods: cpu_stat
            .as_deref()
            .and_then(|s| stat_field(s, "nr_periods")),
        cpu_throttled_periods: cpu_stat
            .as_deref()
            .and_then(|s| stat_field(s, "nr_throttled")),
        cpu_quota,
        cpu_period,
        cpu_weight: read_number(&cgroup.join("cpu.weight")),
        pids_current: read_number(&cgroup.join("pids.current")),
        pids_peak: read_number(&cgroup.join("pids.peak")),
        pids_max: read_number(&cgroup.join("pids.max")),
        oom_kill: memory_events
            .as_deref()
            .and_then(crate::cgroup_oom::memory_events_oom_kill_count),
        pids_max_events: pids_events.as_deref().and_then(|s| stat_field(s, "max")),
    }
}

/// The scope cgroup holding `pid`, if the kernel still tracks one. Reads
/// `/proc/<pid>/cgroup` (first line, cgroup v2 `0::` form) and joins it under
/// `/sys/fs/cgroup`. Returns `None` when the pid is gone, sits in our own
/// cgroup (not yet moved into its scope), or is outside any `.scope`.
pub fn scope_cgroup_for_pid(pid: u32) -> Option<PathBuf> {
    use std::path::Component;
    let text = read_capped(Path::new(&format!("/proc/{pid}/cgroup")))?;
    let line = text.lines().next()?;
    let own = read_capped(Path::new("/proc/self/cgroup"));
    if own.as_deref().and_then(|text| text.lines().next()) == Some(line) {
        return None;
    }
    let relative = line.strip_prefix("0::")?.trim_start_matches('/');
    if !relative.ends_with(".scope") {
        return None;
    }
    let path = Path::new("/sys/fs/cgroup").join(relative);
    if path.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    Some(path)
}

/// One throttling mark: when it was taken and the two period counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThrottleMark {
    pub at: std::time::Instant,
    pub periods: u64,
    pub throttled: u64,
}

/// Judge one sample against the window: record its mark, drop marks older
/// than [`THROTTLE_WINDOW`], and answer whether more than half of the
/// periods in the window were throttled. A counter reset clears the window
/// (unknown, never slowed); a sample without counters leaves it alone.
pub fn judge_throttled(
    window: &mut std::collections::VecDeque<ThrottleMark>,
    sample: &CgroupSample,
) -> bool {
    let now = std::time::Instant::now();
    while window
        .front()
        .is_some_and(|mark| now.duration_since(mark.at) > THROTTLE_WINDOW)
    {
        window.pop_front();
    }
    let (Some(periods), Some(throttled)) = (sample.cpu_periods, sample.cpu_throttled_periods)
    else {
        return judged(window);
    };
    if window
        .back()
        .is_some_and(|mark| periods < mark.periods || throttled < mark.throttled)
    {
        window.clear();
    }
    window.push_back(ThrottleMark {
        at: now,
        periods,
        throttled,
    });
    judged(window)
}

fn judged(window: &std::collections::VecDeque<ThrottleMark>) -> bool {
    let (Some(first), Some(last)) = (window.front(), window.back()) else {
        return false;
    };
    let periods = last.periods.saturating_sub(first.periods);
    let throttled = last.throttled.saturating_sub(first.throttled);
    periods > 0 && throttled.saturating_mul(2) > periods
}

/// True when the tree sits exactly at its process cap.
pub fn pids_at_cap(sample: &CgroupSample) -> bool {
    matches!(
        (sample.pids_current, sample.pids_max),
        (Some(current), Some(max)) if max > 0 && current >= max
    )
}

/// A memory breach is an `oom_kill` increase only. Reaching the cap
/// (`memory.current` near `memory.max`) without an OOM kill is `atCap`,
/// never a breach.
pub fn memory_breached(baseline_oom_kill: u64, sample: &CgroupSample) -> bool {
    sample
        .oom_kill
        .is_some_and(|count| count > baseline_oom_kill)
}

/// A process breach is a `pids.events max` increase only: the kernel refused
/// a fork. Sitting at the cap without a refusal is `atCap`, never a breach.
pub fn pids_breached(baseline_pids_max_events: u64, sample: &CgroupSample) -> bool {
    sample
        .pids_max_events
        .is_some_and(|count| count > baseline_pids_max_events)
}

/// Space ids that may name a usage file: agent and project ids only, so the
/// path can never escape the usage directory.
pub fn valid_space_id(space_id: &str) -> bool {
    const MAX: usize = 128;
    (1..=MAX).contains(&space_id.len())
        && space_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// `<data-dir>/usage/spaces/<spaceId>.json`, outside every space mount.
pub fn usage_path(data_dir: &Path, space_id: &str) -> Option<PathBuf> {
    if !valid_space_id(space_id) {
        return None;
    }
    Some(
        data_dir
            .join("usage")
            .join("spaces")
            .join(format!("{space_id}.json")),
    )
}

// Reconcile can stop a scope owned by a different runner process. Its
// decision must survive there until that process has read the child exit.
#[cfg(target_os = "linux")]
fn external_stop_path(data_dir: &Path, space_id: &str) -> Option<PathBuf> {
    Some(usage_path(data_dir, space_id)?.with_extension("stop"))
}

/// Stops a reconcile pass in this process carried out, by (space, tree).
/// When the usage disk cannot take the stop file, the turn's failure
/// still names the limit from here. Bounded; the oldest goes first.
#[cfg(target_os = "linux")]
struct ReconcileStops {
    stops: std::collections::HashMap<(String, String), wefton_execution_ports::process::LimitStop>,
    order: std::collections::VecDeque<(String, String)>,
}

#[cfg(target_os = "linux")]
static RECONCILE_STOPS: std::sync::OnceLock<std::sync::Mutex<ReconcileStops>> =
    std::sync::OnceLock::new();

#[cfg(target_os = "linux")]
fn reconcile_stops() -> &'static std::sync::Mutex<ReconcileStops> {
    RECONCILE_STOPS.get_or_init(|| {
        std::sync::Mutex::new(ReconcileStops {
            stops: std::collections::HashMap::new(),
            order: std::collections::VecDeque::new(),
        })
    })
}

/// Hold one carried-out stop in this process's memory. At most 1024
/// entries; beyond that the oldest goes.
#[cfg(target_os = "linux")]
fn note_reconcile_stop(
    space_id: &str,
    tree_id: &str,
    stop: &wefton_execution_ports::process::LimitStop,
) {
    if space_id.len() > 128 || tree_id.is_empty() || tree_id.len() > 256 {
        return;
    }
    if let Ok(mut held) = reconcile_stops().lock() {
        let key = (space_id.to_string(), tree_id.to_string());
        let mut stop = stop.clone();
        stop.space_id = space_id.to_string();
        if held.stops.insert(key.clone(), stop).is_none() {
            held.order.push_back(key);
        }
        while held.stops.len() > 1024 {
            if let Some(oldest) = held.order.pop_front() {
                held.stops.remove(&oldest);
            } else {
                break;
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn reconcile_stop_for(
    space_id: &str,
    tree_id: &str,
) -> Option<wefton_execution_ports::process::LimitStop> {
    reconcile_stops()
        .lock()
        .ok()?
        .stops
        .get(&(space_id.to_string(), tree_id.to_string()))
        .cloned()
}

#[cfg(all(test, target_os = "linux"))]
pub fn reset_reconcile_stops_for_test() {
    if let Ok(mut held) = reconcile_stops().lock() {
        held.stops.clear();
        held.order.clear();
    }
}

#[cfg(target_os = "linux")]
pub fn read_external_limit_stop(
    data_dir: &Path,
    space_id: &str,
    tree_id: &str,
) -> Option<wefton_execution_ports::process::LimitStop> {
    read_external_stop_file(data_dir, space_id, tree_id)
        .or_else(|| reconcile_stop_for(space_id, tree_id))
}

#[cfg(target_os = "linux")]
fn read_stop_text(data_dir: &Path, space_id: &str) -> Option<String> {
    use rustix::fs::{Mode, OFlags, open};
    let path = external_stop_path(data_dir, space_id)?;
    let file = std::fs::File::from(
        open(
            path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?,
    );
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    file.take(512).read_to_string(&mut text).ok()?;
    if text.len() == 512 {
        return None;
    }
    Some(text)
}

#[cfg(target_os = "linux")]
fn parse_stop_text(
    text: &str,
) -> Option<(
    String,
    wefton_execution_ports::process::LimitResource,
    u64,
    u64,
)> {
    use wefton_execution_ports::process::LimitResource as R;
    let mut fields = text.lines();
    let tree = fields.next()?.to_string();
    let resource = match fields.next()? {
        "disk" => R::Disk,
        "disk_entries" => R::Entries,
        "disk_floor" => R::DiskFloor,
        "disk_floor_unseen" => R::DiskFloorUnseen,
        _ => return None,
    };
    let observed = fields.next()?.parse().ok()?;
    let budget = fields.next()?.parse().ok()?;
    Some((tree, resource, observed, budget))
}

#[cfg(target_os = "linux")]
fn read_external_stop_file(
    data_dir: &Path,
    space_id: &str,
    tree_id: &str,
) -> Option<wefton_execution_ports::process::LimitStop> {
    use wefton_execution_ports::process::LimitStop;
    let text = read_stop_text(data_dir, space_id)?;
    let (tree, resource, observed, budget) = parse_stop_text(&text)?;
    if tree != tree_id {
        return None;
    }
    Some(LimitStop {
        space_id: space_id.to_owned(),
        ..LimitStop::new(resource, Some(observed), Some(budget))
    })
}

/// The tree and resource a space's reconcile stop file claims, when the
/// file holds a well-formed claim. Unlike [`read_external_limit_stop`],
/// no tree filter: the cleanup uses it to remove the file only once the
/// victim's end is recorded with its reason.
#[cfg(target_os = "linux")]
pub fn external_stop_claim(data_dir: &Path, space_id: &str) -> Option<(String, String)> {
    let text = read_stop_text(data_dir, space_id)?;
    let (tree, resource, _, _) = parse_stop_text(&text)?;
    Some((tree, resource.name().to_string()))
}

/// Publish one reconcile stop to the usage dir: temp file plus rename,
/// so readers always see one whole decision. Best-effort: false when any
/// write fails, after removing the temp file.
#[cfg(target_os = "linux")]
fn publish_external_stop(
    path: &Path,
    tree_id: &str,
    stop: &wefton_execution_ports::process::LimitStop,
    observed: u64,
    budget: u64,
) -> bool {
    use rustix::fs::{CWD, Mode, OFlags, openat};
    use std::io::Write as _;
    let temp = path.with_extension("stop.pending");
    let _ = std::fs::remove_file(&temp);
    let published = (|| -> std::io::Result<()> {
        let file = openat(
            CWD,
            &temp,
            OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?;
        let mut file = std::fs::File::from(file);
        writeln!(
            file,
            "{tree_id}\n{}\n{observed}\n{budget}",
            stop.resource.name()
        )?;
        file.sync_all()?;
        std::fs::rename(&temp, path)
    })();
    if published.is_err() {
        let _ = std::fs::remove_file(&temp);
        return false;
    }
    true
}

/// Stop a scope from a reconcile pass. The kill never waits for, or
/// depends on, a write: the reason is published before the kill as far as
/// the disk allows, held in this process's memory in every case, and
/// told (on the log) even when no file could be written. True only when
/// zero processes remain.
#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
pub fn stop_from_reconcile(
    data_dir: &Path,
    space_id: &str,
    tree_id: &str,
    cgroup: &Path,
    stop: &wefton_execution_ports::process::LimitStop,
    deadline: std::time::Instant,
) -> bool {
    use rustix::fs::{CWD, FlockOperation, Mode, OFlags, flock, openat};
    let Some(path) = external_stop_path(data_dir, space_id) else {
        return false;
    };
    let (Some(observed), Some(budget)) = (stop.observed, stop.budget) else {
        return false;
    };
    if tree_id.is_empty()
        || tree_id.len() > 256
        || !tree_id.bytes().all(|byte| byte.is_ascii_graphic())
        || !cgroup_belongs_to_scope(cgroup, SCOPE_UNIT_PREFIX)
    {
        return false;
    }
    if cgroup_procs_empty(cgroup) {
        return false;
    }
    // Reconcilers serialize publishers through this bounded kernel lock
    // when the disk takes it; a refused lock never refuses the kill.
    let _lock = openat(
        CWD,
        path.with_extension("stop.lock"),
        OFlags::CREATE | OFlags::WRONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )
    .ok()
    .filter(|lock| flock(lock, FlockOperation::NonBlockingLockExclusive).is_ok());
    let mut published = publish_external_stop(&path, tree_id, stop, observed, budget);
    #[cfg(target_os = "linux")]
    ask_scope_to_stop(cgroup, SCOPE_UNIT_PREFIX, deadline);
    if cgroup_kill(cgroup, SCOPE_UNIT_PREFIX).is_err() {
        if published {
            let _ = std::fs::remove_file(&path);
        }
        return false;
    }
    note_reconcile_stop(space_id, tree_id, stop);
    if !published {
        published = publish_external_stop(&path, tree_id, stop, observed, budget);
    }
    if !published {
        wefton_foundation::eprintln_clean!(
            "{}: stopped {} for {}; the reason could not be written to the usage dir.",
            space_id,
            tree_id,
            stop.resource.name(),
        );
    }
    wait_for_zero(cgroup, deadline)
}

/// Remove a space's reconcile stop files (`<id>.stop`, its lock and
/// its pending file) with the space's launches: once no launch row is
/// open, no reader can still need them. Best-effort; missing files are
/// fine, and anything else is left for the next pass.
#[cfg(target_os = "linux")]
pub fn remove_space_stop_files(data_dir: &Path, space_id: &str) {
    remove_space_stop_side_files(data_dir, space_id);
    if let Some(path) = external_stop_path(data_dir, space_id) {
        let _ = std::fs::remove_file(&path);
    }
}

/// Remove a space's reconcile stop lock and pending files, keeping the
/// stop file itself: it goes only once the victim's end is recorded with
/// its reason (see the inventory cleanup).
#[cfg(target_os = "linux")]
pub fn remove_space_stop_side_files(data_dir: &Path, space_id: &str) {
    let Some(path) = external_stop_path(data_dir, space_id) else {
        return;
    };
    for extra in ["stop.lock", "stop.pending"] {
        let _ = std::fs::remove_file(path.with_extension(extra));
    }
}

#[cfg(not(target_os = "linux"))]
pub fn external_stop_claim(_data_dir: &Path, _space_id: &str) -> Option<(String, String)> {
    None
}

#[cfg(not(target_os = "linux"))]
pub fn remove_space_stop_side_files(_data_dir: &Path, _space_id: &str) {}

#[cfg(not(target_os = "linux"))]
pub fn remove_space_stop_files(_data_dir: &Path, _space_id: &str) {}

#[cfg(not(target_os = "linux"))]
pub fn read_external_limit_stop(
    _data_dir: &Path,
    _space_id: &str,
    _tree_id: &str,
) -> Option<wefton_execution_ports::process::LimitStop> {
    None
}

#[cfg(not(target_os = "linux"))]
#[allow(clippy::too_many_arguments)]
pub fn stop_from_reconcile(
    _data_dir: &Path,
    _space_id: &str,
    _tree_id: &str,
    _cgroup: &Path,
    _stop: &wefton_execution_ports::process::LimitStop,
    _deadline: std::time::Instant,
) -> bool {
    false
}

fn json_string(into: &mut String, value: &str) {
    into.push('"');
    for c in value.chars() {
        match c {
            '"' => into.push_str("\\\""),
            '\\' => into.push_str("\\\\"),
            '\n' => into.push_str("\\n"),
            '\r' => into.push_str("\\r"),
            '\t' => into.push_str("\\t"),
            c if (c as u32) < 0x20 => into.push_str(&format!("\\u{:04x}", c as u32)),
            c => into.push(c),
        }
    }
    into.push('"');
}

fn num(into: &mut String, value: Option<u64>) {
    match value {
        Some(n) => into.push_str(&n.to_string()),
        None => into.push_str("null"),
    }
}

/// Render one observation. `killed_for` is `Some("processes")` after the
/// breach action stopped this tree, else `None`. `cpu_slowed` is the
/// throttling judgment for the last minute.
#[allow(clippy::too_many_arguments)]
pub fn render_observation(
    space_id: &str,
    tree_id: &str,
    sampled_at_ms: u64,
    sample: &CgroupSample,
    pids_at_cap_samples: u32,
    killed_for: Option<&str>,
    cpu_slowed: bool,
    cgroup: &Path,
) -> String {
    render_observation_with_pool(
        space_id,
        tree_id,
        sampled_at_ms,
        sample,
        pids_at_cap_samples,
        killed_for,
        cpu_slowed,
        false,
        cgroup,
    )
}

/// Render one observation with the slice-pool judgment beside the scope's:
/// `cpu_slowed_pool` is true when the run slice (all agents together), not
/// this scope's own cap, throttled most periods in the last minute.
#[allow(clippy::too_many_arguments)]
pub fn render_observation_with_pool(
    space_id: &str,
    tree_id: &str,
    sampled_at_ms: u64,
    sample: &CgroupSample,
    pids_at_cap_samples: u32,
    killed_for: Option<&str>,
    cpu_slowed: bool,
    cpu_slowed_pool: bool,
    cgroup: &Path,
) -> String {
    let mut out = String::from("{\"schema\":1,\"spaceId\":");
    json_string(&mut out, space_id);
    out.push_str(",\"treeId\":");
    json_string(&mut out, tree_id);
    out.push_str(",\"sampledAtMs\":");
    out.push_str(&sampled_at_ms.to_string());
    out.push_str(",\"memoryCurrent\":");
    num(&mut out, sample.memory_current);
    out.push_str(",\"memoryPeak\":");
    num(&mut out, sample.memory_peak);
    out.push_str(",\"memoryMax\":");
    num(&mut out, sample.memory_max);
    out.push_str(",\"cpuUsedUsec\":");
    num(&mut out, sample.cpu_used_usec);
    out.push_str(",\"cpuThrottledUsec\":");
    num(&mut out, sample.cpu_throttled_usec);
    out.push_str(",\"cpuQuota\":");
    num(&mut out, sample.cpu_quota);
    out.push_str(",\"cpuPeriod\":");
    num(&mut out, sample.cpu_period);
    out.push_str(",\"cpuWeight\":");
    num(&mut out, sample.cpu_weight);
    out.push_str(",\"cpuSlowed\":");
    out.push_str(if cpu_slowed { "true" } else { "false" });
    out.push_str(",\"cpuSlowedPool\":");
    out.push_str(if cpu_slowed_pool { "true" } else { "false" });
    out.push_str(",\"pidsCurrent\":");
    num(&mut out, sample.pids_current);
    out.push_str(",\"pidsPeak\":");
    num(&mut out, sample.pids_peak);
    out.push_str(",\"pidsMax\":");
    num(&mut out, sample.pids_max);
    out.push_str(",\"oomKill\":");
    num(&mut out, sample.oom_kill);
    out.push_str(",\"pidsMaxEvents\":");
    num(&mut out, sample.pids_max_events);
    out.push_str(",\"pidsAtCapSamples\":");
    out.push_str(&pids_at_cap_samples.to_string());
    out.push_str(",\"killedFor\":");
    match killed_for {
        Some(resource) => json_string(&mut out, resource),
        None => out.push_str("null"),
    }
    out.push_str(",\"cgroup\":");
    json_string(&mut out, &cgroup.to_string_lossy());
    out.push('}');
    out
}

/// A usage folder only its owner enters: `0o700` on creation, whatever the
/// umask. Already-existing folders keep their modes.
fn create_owner_only_dir_all(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// Write one observation: temp file plus fsync plus rename, so a crash
/// mid-write leaves the old file or nothing, never a partial file.
#[allow(clippy::too_many_arguments)]
pub fn write_observation(
    data_dir: &Path,
    space_id: &str,
    tree_id: &str,
    sampled_at_ms: u64,
    sample: &CgroupSample,
    pids_at_cap_samples: u32,
    killed_for: Option<&str>,
    cpu_slowed: bool,
    cgroup: &Path,
) -> std::io::Result<()> {
    write_observation_with_pool(
        data_dir,
        space_id,
        tree_id,
        sampled_at_ms,
        sample,
        pids_at_cap_samples,
        killed_for,
        cpu_slowed,
        false,
        cgroup,
        None,
    )
}

/// Write one observation with the slice-pool judgment beside the scope's.
/// Keeps [`write_observation`]'s shape for existing writers; the sampler
/// passes both judgments.
#[allow(clippy::too_many_arguments)]
pub fn write_observation_with_pool(
    data_dir: &Path,
    space_id: &str,
    tree_id: &str,
    sampled_at_ms: u64,
    sample: &CgroupSample,
    pids_at_cap_samples: u32,
    killed_for: Option<&str>,
    cpu_slowed: bool,
    cpu_slowed_pool: bool,
    cgroup: &Path,
    stop: Option<&wefton_execution_ports::process::LimitStop>,
) -> std::io::Result<()> {
    use std::io::Write;
    let Some(path) = usage_path(data_dir, space_id) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid space id",
        ));
    };
    let dir = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "usage path has no parent")
    })?;
    // Never resurrect a deleted data dir: the sampler ticks after test
    // cleanups and after tree ends, and recreating the whole chain would
    // defeat temp hygiene. The live data dir always exists in production.
    if !data_dir.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "data dir is gone; not recreating it",
        ));
    }
    create_owner_only_dir_all(dir)?;
    let tmp = dir.join(format!("{space_id}.json.tmp.{}", std::process::id()));
    let mut body = render_observation_with_pool(
        space_id,
        tree_id,
        sampled_at_ms,
        sample,
        pids_at_cap_samples,
        killed_for,
        cpu_slowed,
        cpu_slowed_pool,
        cgroup,
    );
    if let Some(stop) = stop {
        body.pop();
        body.push_str(",\"limitObserved\":");
        num(&mut body, stop.observed);
        body.push_str(",\"limitBudget\":");
        num(&mut body, stop.budget);
        body.push('}');
    }
    {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        // A leftover of a crashed sampler keeps its old modes: the handle
        // just opened sets them right before any byte lands.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(body.as_bytes())?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, &path)?;
    if let Ok(dir_file) = std::fs::File::open(dir) {
        let _ = dir_file.sync_all();
    }
    Ok(())
}

/// Ask the kernel to kill every process in a cgroup (the processes-cap and
/// disk-budget breach action). Only our own scope cgroups may be killed.
pub fn cgroup_belongs_to_scope(cgroup: &Path, unit_prefix: &str) -> bool {
    cgroup
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.len() <= 128
                && name.ends_with(".scope")
                && name.starts_with(unit_prefix)
                && name[unit_prefix.len()..]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        })
}

/// Write `1` to `cgroup.kill` of a scope cgroup we own.
pub fn cgroup_kill(cgroup: &Path, unit_prefix: &str) -> std::io::Result<()> {
    if !cgroup_belongs_to_scope(cgroup, unit_prefix) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "refusing to kill a cgroup outside our scopes",
        ));
    }
    std::fs::write(cgroup.join("cgroup.kill"), "1")
}

/// True when `cgroup.procs` is empty (or unreadable and gone).
pub fn cgroup_procs_empty(cgroup: &Path) -> bool {
    match read_capped(&cgroup.join("cgroup.procs")) {
        None => !cgroup.join("cgroup.procs").exists(),
        Some(text) => text.split_whitespace().next().is_none(),
    }
}

/// Only processes the kernel still lists in this specific scope qualify.
/// Exhausted budgets and lack of a readable list cannot disable a hard limit.
#[cfg(target_os = "linux")]
fn ask_scope_to_stop(cgroup: &Path, prefix: &str, end: std::time::Instant) {
    use crate::proc_ref::{AdoptResult, ProcRef};
    if !cgroup.starts_with("/sys/fs/cgroup") || !cgroup_belongs_to_scope(cgroup, prefix) {
        return;
    }
    let Ok(pids) = crate::kill_tree::cgroup_process_ids(cgroup) else {
        return;
    };
    let mut members = Vec::new();
    for pid in pids {
        if std::time::Instant::now() >= end {
            return;
        }
        if pid > 1
            && let AdoptResult::Live(member) = ProcRef::adopt_current(pid)
            && scope_cgroup_for_pid(pid).as_deref() == Some(cgroup)
        {
            members.push(member);
        }
    }
    let _ = crate::pid_signal::wait_turn_stop(&members, end);
}

/// Kill a scope cgroup and wait until no process is left, up to `deadline`.
/// Returns true only when zero processes remain.
pub fn kill_and_verify_zero(
    cgroup: &Path,
    unit_prefix: &str,
    deadline: std::time::Instant,
) -> bool {
    #[cfg(target_os = "linux")]
    ask_scope_to_stop(cgroup, unit_prefix, deadline);
    if cgroup_kill(cgroup, unit_prefix).is_err() {
        return cgroup_procs_empty(cgroup);
    }
    wait_for_zero(cgroup, deadline)
}

pub(crate) fn wait_for_zero(cgroup: &Path, deadline: std::time::Instant) -> bool {
    while std::time::Instant::now() < deadline {
        if cgroup_procs_empty(cgroup) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    cgroup_procs_empty(cgroup)
}

#[cfg(test)]
mod tests {
    use super::*;

    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

    fn fake_cgroup(files: &[(&str, &str)]) -> PathBuf {
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("wefton-observe-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, body) in files {
            std::fs::write(dir.join(name), body).unwrap();
        }
        dir
    }

    #[test]
    fn sample_reads_counters_and_never_zeros_gaps() {
        let dir = fake_cgroup(&[
            ("memory.current", "120\n"),
            ("memory.peak", "340\n"),
            ("memory.max", "6442450944\n"),
            ("memory.events", "low 1\noom_kill 2\n"),
            ("pids.current", "7\n"),
            ("pids.peak", "9\n"),
            ("pids.max", "128\n"),
            ("pids.events", "max 3\n"),
            (
                "cpu.stat",
                "usage_usec 11\nthrottled_usec 5\nnr_periods 100\nnr_throttled 60\n",
            ),
            ("cpu.max", "20000 100000\n"),
        ]);
        let sample = sample_cgroup(&dir);
        assert_eq!(
            sample,
            CgroupSample {
                memory_current: Some(120),
                memory_peak: Some(340),
                memory_max: Some(6442450944),
                cpu_used_usec: Some(11),
                cpu_throttled_usec: Some(5),
                cpu_periods: Some(100),
                cpu_throttled_periods: Some(60),
                cpu_quota: Some(20000),
                cpu_period: Some(100000),
                cpu_weight: None,
                pids_current: Some(7),
                pids_peak: Some(9),
                pids_max: Some(128),
                oom_kill: Some(2),
                pids_max_events: Some(3),
            }
        );
        assert!(memory_breached(1, &sample));
        assert!(!memory_breached(2, &sample));
        assert!(pids_breached(0, &sample));
        assert!(!pids_at_cap(&sample));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cpu_max_missing_or_max_reads_uncapped() {
        // `cpu.stat` exists in every cgroup, with or without the CPU
        // controller: only `cpu.max` proves a cap.
        let dir = fake_cgroup(&[("cpu.stat", "usage_usec 11\n")]);
        let sample = sample_cgroup(&dir);
        assert_eq!(sample.cpu_used_usec, Some(11));
        assert_eq!(sample.cpu_quota, None);
        let _ = std::fs::remove_dir_all(&dir);
        let dir = fake_cgroup(&[("cpu.max", "max 100000\n")]);
        let sample = sample_cgroup(&dir);
        assert_eq!(sample.cpu_quota, None);
        assert_eq!(sample.cpu_period, Some(100000));
        let _ = std::fs::remove_dir_all(&dir);
        let dir = fake_cgroup(&[("cpu.max", "garbage\n")]);
        assert_eq!(sample_cgroup(&dir).cpu_quota, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn memory_max_missing_or_max_reads_uncapped() {
        let dir = fake_cgroup(&[("memory.current", "120\n")]);
        let sample = sample_cgroup(&dir);
        assert_eq!(sample.memory_current, Some(120));
        assert_eq!(sample.memory_max, None);
        let _ = std::fs::remove_dir_all(&dir);
        let dir = fake_cgroup(&[("memory.max", "max\n")]);
        assert_eq!(sample_cgroup(&dir).memory_max, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scope_lookup_rejects_own_cgroup_and_gone_pids() {
        // Our own pid is never a scope answer: it sits in our own cgroup.
        assert_eq!(scope_cgroup_for_pid(std::process::id()), None);
        // A pid that cannot exist has no cgroup file at all.
        assert_eq!(scope_cgroup_for_pid(u32::MAX), None);
    }

    #[test]
    fn missing_files_read_as_unknown_not_zero() {
        let dir = fake_cgroup(&[("memory.current", "nope\n")]);
        let sample = sample_cgroup(&dir);
        assert_eq!(sample.memory_current, None);
        assert_eq!(sample.oom_kill, None);
        assert!(!memory_breached(0, &sample));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reconcile_disk_stop_evidence_is_bound_to_its_tree() {
        let data = tempfile::tempdir().unwrap();
        let path = external_stop_path(data.path(), "seat").unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            path,
            "process-group:boot:39:123\ndisk_entries\n1050\n1000\n",
        )
        .unwrap();
        let stop =
            read_external_limit_stop(data.path(), "seat", "process-group:boot:39:123").unwrap();
        assert_eq!(stop.resource.name(), "disk_entries");
        assert_eq!(stop.observed, Some(1050));
        assert!(read_external_limit_stop(data.path(), "seat", "tree-2").is_none());
    }

    /// The reviewer's reproduction (rvq_floor_stop_needs_no_write): a
    /// fake scope with one process, stopped while the usage folder is
    /// writable or read-only. The kill must land in both cases, and the
    /// reason must stay readable even when no file could be written.
    #[cfg(target_os = "linux")]
    #[test]
    fn floor_stop_kills_when_the_usage_dir_cannot_be_written() {
        use std::os::unix::fs::PermissionsExt;
        use wefton_execution_ports::process::{LimitResource, LimitStop};
        reset_reconcile_stops_for_test();
        for writable in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let cgroup = tmp.path().join("wefton-bwrap-9-9-00000000000000ff.scope");
            std::fs::create_dir(&cgroup).unwrap();
            std::fs::write(cgroup.join("cgroup.procs"), "999999\n").unwrap();
            std::fs::write(cgroup.join("cgroup.kill"), "").unwrap();
            let usage = usage_path(tmp.path(), "seat").unwrap();
            let dir = usage.parent().unwrap().to_path_buf();
            std::fs::create_dir_all(&dir).unwrap();
            let mode = if writable { 0o700 } else { 0o500 };
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
            stop_from_reconcile(
                tmp.path(),
                "seat",
                "tree-1",
                &cgroup,
                &LimitStop::new(LimitResource::DiskFloor, Some(0), Some(1)),
                std::time::Instant::now() + std::time::Duration::from_millis(100),
            );
            eprintln!(
                "RVQ usage dir writable={writable} cgroup.kill={:?}",
                std::fs::read_to_string(cgroup.join("cgroup.kill")).unwrap()
            );
            assert_eq!(
                std::fs::read_to_string(cgroup.join("cgroup.kill")).unwrap(),
                "1",
                "writable={writable}",
            );
            let stop = read_external_limit_stop(tmp.path(), "seat", "tree-1");
            assert!(
                stop.is_some_and(|stop| stop.resource == LimitResource::DiskFloor),
                "writable={writable}",
            );
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stop_files_go_with_the_space_only() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("usage").join("spaces");
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "seat.stop",
            "seat.stop.lock",
            "seat.stop.pending",
            "other.stop",
        ] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        remove_space_stop_files(tmp.path(), "seat");
        assert!(!dir.join("seat.stop").exists());
        assert!(!dir.join("seat.stop.lock").exists());
        assert!(!dir.join("seat.stop.pending").exists());
        assert!(dir.join("other.stop").exists());
        // Missing files and bad ids are fine.
        remove_space_stop_files(tmp.path(), "seat");
        remove_space_stop_files(tmp.path(), "../seat");
    }

    #[test]
    fn space_id_cannot_escape_the_usage_dir() {
        let data = Path::new("/data");
        assert!(usage_path(data, "agent_0123abcXYZ-._").is_some());
        for bad in ["", "../x", "a/b", "a\\b", "a b"] {
            assert_eq!(usage_path(data, bad), None, "{bad:?}");
        }
        assert_eq!(usage_path(data, &"x".repeat(129)), None);
        assert_eq!(
            usage_path(data, "agent_1").unwrap(),
            Path::new("/data/usage/spaces/agent_1.json")
        );
    }

    #[test]
    fn observation_round_trips_through_json() {
        let dir = fake_cgroup(&[]);
        let sample = CgroupSample {
            memory_current: Some(1),
            pids_max: Some(128),
            ..CgroupSample::default()
        };
        write_observation(
            &dir,
            "agent_1",
            "tree_1",
            99,
            &sample,
            2,
            None,
            true,
            Path::new("/sys/x"),
        )
        .unwrap();
        let body = std::fs::read_to_string(dir.join("usage/spaces/agent_1.json")).unwrap();
        assert!(body.contains("\"spaceId\":\"agent_1\""), "{body}");
        assert!(body.contains("\"treeId\":\"tree_1\""), "{body}");
        assert!(body.contains("\"sampledAtMs\":99"), "{body}");
        assert!(body.contains("\"memoryCurrent\":1"), "{body}");
        assert!(body.contains("\"memoryMax\":null"), "{body}");
        assert!(body.contains("\"cpuQuota\":null"), "{body}");
        assert!(body.contains("\"cpuPeriod\":null"), "{body}");
        assert!(body.contains("\"oomKill\":null"), "{body}");
        assert!(body.contains("\"pidsAtCapSamples\":2"), "{body}");
        assert!(body.contains("\"killedFor\":null"), "{body}");
        assert!(body.contains("\"cpuSlowed\":true"), "{body}");
        assert!(!dir.join("usage/spaces").join("agent_1.json.tmp.1").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn observation_dirs_and_files_are_owner_only() {
        let dir = fake_cgroup(&[]);
        let sample = CgroupSample::default();
        write_observation(
            &dir,
            "agent_1",
            "tree_1",
            99,
            &sample,
            0,
            None,
            false,
            Path::new("/sys/x"),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: std::path::PathBuf| {
                std::fs::symlink_metadata(&path)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777
            };
            assert_eq!(mode(dir.join("usage")), 0o700);
            assert_eq!(mode(dir.join("usage/spaces")), 0o700);
            assert_eq!(mode(dir.join("usage/spaces/agent_1.json")), 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_data_dir_is_never_recreated() {
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("wefton-observe-gone-{id}"));
        let _ = std::fs::remove_dir_all(&dir);
        let sample = CgroupSample::default();
        let error = write_observation(
            &dir,
            "agent_1",
            "tree_1",
            99,
            &sample,
            0,
            None,
            false,
            Path::new("/sys/x"),
        )
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert!(!dir.exists(), "a deleted data dir must stay deleted");
    }

    #[test]
    fn throttling_judges_half_the_periods_in_the_last_minute() {
        use std::collections::VecDeque;
        let mut window = VecDeque::new();
        let sample = |periods: u64, throttled: u64| CgroupSample {
            cpu_periods: Some(periods),
            cpu_throttled_periods: Some(throttled),
            ..CgroupSample::default()
        };
        // One mark is no window: unknown, never slowed.
        assert!(!judge_throttled(&mut window, &sample(100, 0)));
        // 60 of the next 100 periods throttled: slowed.
        assert!(judge_throttled(&mut window, &sample(200, 60)));
        // Exactly half throttled: not slowed.
        let mut even = VecDeque::new();
        assert!(!judge_throttled(&mut even, &sample(0, 0)));
        assert!(!judge_throttled(&mut even, &sample(100, 50)));
        // A counter reset clears the window: unknown, never slowed.
        assert!(!judge_throttled(&mut window, &sample(10, 1)));
        assert!(!judge_throttled(&mut window, &sample(20, 2)));
        // Marks older than the window fall out: only the fresh mark is
        // left, which is no window.
        let mut old = VecDeque::from([ThrottleMark {
            at: std::time::Instant::now() - THROTTLE_WINDOW - std::time::Duration::from_secs(1),
            periods: 0,
            throttled: 0,
        }]);
        assert!(!judge_throttled(&mut old, &sample(100, 100)));
        // Samples without counters neither judge nor poison.
        let mut gaps = VecDeque::new();
        assert!(!judge_throttled(&mut gaps, &CgroupSample::default()));
        assert!(gaps.is_empty());
    }

    #[test]
    fn kill_refuses_foreign_cgroups() {
        assert!(cgroup_kill(Path::new("/sys/fs/cgroup/user.slice"), "wefton-bwrap-").is_err());
        assert!(cgroup_kill(Path::new("/sys/fs/cgroup/run-42.scope"), "wefton-bwrap-").is_err());
        assert!(cgroup_belongs_to_scope(
            Path::new("/sys/fs/cgroup/wefton-bwrap-1-2-003.scope"),
            "wefton-bwrap-"
        ));
    }
}
