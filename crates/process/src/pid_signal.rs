#[cfg(not(any(target_os = "linux", windows)))]
fn unsupported(message: &str) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: message.to_string(),
        details: Default::default(),
    }
}

#[cfg(target_os = "linux")]
fn io_error(pid: u32, errno: i32) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message: format!("process signal failed for pid {pid}"),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(format!("signal_errno_{errno}")),
        )]),
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn signal_process(
    target: &crate::proc_ref::ProcRef,
    force: bool,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    use crate::proc_ref::ProcLiveness;
    let pid = target.pid();
    match target.liveness() {
        ProcLiveness::Live => {}
        ProcLiveness::Gone => return Ok(false),
        ProcLiveness::Unknown => return Err(scan_error(pid)),
    }
    // The recorded incarnation, adopted through the one constructor: a
    // number that died or recycled since the pin is dropped, and a
    // refused one (an ancestor past the boundary) is never signalled.
    let Some(adopted) = crate::proc_ref::Signallable::adopt_recorded(pid, target.start()) else {
        return Ok(false);
    };
    #[cfg(test)]
    {
        let raw = i32::try_from(pid).map_err(|_| invalid_pid(pid))?;
        let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
        if let Some(result) = record_signal_call(raw, signal) {
            return result;
        }
    }
    let direct = if force {
        rustix::process::Signal::KILL
    } else {
        rustix::process::Signal::TERM
    };
    if adopted.signal(direct) {
        return Ok(true);
    }
    // Not sent: gone since, or the send itself refused.
    match target.liveness() {
        ProcLiveness::Live => Err(io_error(pid, libc::EPERM)),
        ProcLiveness::Gone => Ok(false),
        ProcLiveness::Unknown => Err(scan_error(pid)),
    }
}

pub(crate) fn invalid_pid(pid: u32) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::InvalidInput,
        message: format!("refusing to signal pid {pid}"),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String("pid_signal_refused".to_string()),
        )]),
    }
}

/// The one boundary check for bare numbers, the same on every
/// platform: 0, 1, numbers no signal call takes, our own number, and
/// our parents are never signalled nor listed. Parents are refused
/// where the platform exposes a parent source.
pub(crate) fn boundary_refused(pid: u32) -> bool {
    if pid <= 1 || i32::try_from(pid).is_err() || pid == std::process::id() {
        return true;
    }
    parent_at_boundary(pid)
}

#[cfg(target_os = "linux")]
fn parent_at_boundary(pid: u32) -> bool {
    crate::proc_ref::platform::is_ancestor_of_self(pid)
}

#[cfg(not(target_os = "linux"))]
fn parent_at_boundary(_pid: u32) -> bool {
    false
}

#[cfg(target_os = "linux")]
fn scan_error(pid: u32) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message: format!("process tree scan failed for pid {pid}"),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String("tree_scan_failed".to_string()),
        )]),
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn stat_ids_bytes(bytes: &[u8]) -> Option<(u32, u64)> {
    let idx = bytes.iter().rposition(|&b| b == b')')?;
    let rest = std::str::from_utf8(&bytes[idx + 1..]).ok()?;
    let mut fields = rest.split_whitespace();
    let _state = fields.next()?;
    let ppid: u32 = fields.next()?.parse().ok()?;
    // Fields from pgrp to starttime: session tty tpgid flags minflt
    // cminflt majflt cmajflt utime stime cutime cstime priority nice
    // num_threads itrealvalue starttime.
    let start: u64 = fields.nth(17)?.parse().ok()?;
    Some((ppid, start))
}

#[cfg(target_os = "linux")]
pub(crate) fn tree_members(
    root: &crate::proc_ref::ProcRef,
) -> Result<Vec<crate::proc_ref::ProcRef>, wefton_foundation::core_error::WeftonError> {
    use crate::proc_ref::ProcLiveness;
    match root.liveness() {
        ProcLiveness::Live => {}
        ProcLiveness::Gone => return Ok(Vec::new()),
        ProcLiveness::Unknown => return Err(scan_error(root.pid())),
    }
    crate::kill_tree::full_tree_targets(root).map_err(|_| scan_error(root.pid()))
}

/// User and system ticks of one `stat` line, those of waited-for children
/// included.
#[cfg(target_os = "linux")]
fn stat_cpu_ticks(bytes: &[u8]) -> Option<u64> {
    let idx = bytes.iter().rposition(|&b| b == b')')?;
    let rest = std::str::from_utf8(&bytes[idx + 1..]).ok()?;
    // Fields 14 to 17 of the line; the first one after the name is field 3.
    let mut ticks = rest.split_whitespace().skip(11).take(4);
    let mut total = 0u64;
    for _ in 0..4 {
        total = total.saturating_add(ticks.next()?.parse().ok()?);
    }
    Some(total)
}

/// A program that starts this long after the turn's root is a command a tool
/// ran, not part of the runtime or the helpers it starts with.
#[cfg(target_os = "linux")]
const TOOL_AFTER_SECS: u64 = 10;

/// When the process of one `stat` line started, in ticks since boot.
#[cfg(target_os = "linux")]
fn stat_start_ticks(bytes: &[u8]) -> Option<u64> {
    let idx = bytes.iter().rposition(|&b| b == b')')?;
    let rest = std::str::from_utf8(&bytes[idx + 1..]).ok()?;
    rest.split_whitespace().nth(19)?.parse().ok()
}

/// Read total and tool CPU from the same observation, including when it
/// uses the rate-limited full fallback. Ended children contribute through
/// their parent's counters.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub(crate) fn tree_and_tool_cpu_ms(
    pid: u32,
) -> Result<(Option<u64>, Option<u64>), wefton_foundation::core_error::WeftonError> {
    if pid < 2 {
        return Ok((None, None));
    }
    // SAFETY: `sysconf` reads a system constant and has no preconditions.
    let per_second = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let Ok(per_second) = u64::try_from(per_second) else {
        return Ok((None, None));
    };
    if per_second == 0 {
        return Ok((None, None));
    }
    let Some(root_start) = crate::kill_tree::activity_stat(pid)
        .ok()
        .and_then(|bytes| stat_start_ticks(&bytes))
    else {
        return Ok((None, None));
    };
    let tool_start = root_start.saturating_add(TOOL_AFTER_SECS.saturating_mul(per_second));
    let (mut total, mut tools) = (None, None);
    let activity =
        crate::kill_tree::observe_descendants(pid, root_start).map_err(|_| scan_error(pid))?;
    if activity.needs_full_look() {
        return Err(scan_error(pid));
    }
    let ticks = |bytes: &[u8]| Some((stat_start_ticks(bytes)?, stat_cpu_ticks(bytes)?));
    for (start, used) in activity.cpu_ticks(ticks) {
        total = Some(total.unwrap_or(0u64).saturating_add(used));
        let tool_ticks = if start >= tool_start { used } else { 0 };
        tools = Some(tools.unwrap_or(0u64).saturating_add(tool_ticks));
    }
    let ms = |ticks: u64| ticks.saturating_mul(1_000) / per_second;
    Ok((total.map(ms), tools.map(ms)))
}

/// CPU time of the tree under `pid`.
#[cfg(target_os = "linux")]
pub(crate) fn tree_cpu_ms(
    pid: u32,
) -> Result<Option<u64>, wefton_foundation::core_error::WeftonError> {
    tree_and_tool_cpu_ms(pid).map(|(total, _)| total)
}

#[cfg(target_os = "linux")]
pub(crate) fn tool_cpu_ms(
    pid: u32,
) -> Result<Option<u64>, wefton_foundation::core_error::WeftonError> {
    tree_and_tool_cpu_ms(pid).map(|(_, tools)| tools)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn tool_cpu_ms(
    _pid: u32,
) -> Result<Option<u64>, wefton_foundation::core_error::WeftonError> {
    Ok(None)
}

#[cfg(windows)]
pub(crate) fn tree_cpu_ms(
    pid: u32,
) -> Result<Option<u64>, wefton_foundation::core_error::WeftonError> {
    crate::tree_supervision::windows::tree_cpu_ms(pid)
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn tree_cpu_ms(
    _pid: u32,
) -> Result<Option<u64>, wefton_foundation::core_error::WeftonError> {
    Ok(None)
}

#[cfg(target_os = "linux")]
pub(crate) struct TurnMembers {
    held: Vec<crate::proc_ref::Signallable>,
    asked: usize,
    // Recorded for tests and debugging: production roads proceed to the
    // force stage regardless, so only `asked_any` is read in production.
    #[allow(dead_code)]
    unasked: Vec<u32>,
}

#[cfg(target_os = "linux")]
impl wefton_execution_ports::process::TurnRemainder for TurnMembers {
    fn gone(&self) -> bool {
        self.held
            .iter()
            .all(|member| matches!(member.verify(), crate::proc_ref::Proven::Dead))
    }

    fn force(&self) {
        for member in self.held.iter().rev() {
            member.signal(rustix::process::Signal::KILL);
        }
    }

    fn asked_any(&self) -> bool {
        self.asked > 0
    }
}

#[cfg(target_os = "linux")]
impl TurnMembers {
    /// Members that refused the ask, recorded per member: an ask-stage
    /// refusal never fails the stop, and the force stage always runs.
    #[cfg(test)]
    pub(crate) fn unasked_pids(&self) -> &[u32] {
        &self.unasked
    }
}

/// What one polite ask did: best effort per member, recorded here. The
/// result stays a `Result` for the roads' shared `?` shape; an ask-stage
/// refusal is recorded in the outcome, never returned as an error.
#[cfg(target_os = "linux")]
pub(crate) struct AskOutcome {
    asked: usize,
    unasked: Vec<u32>,
}

/// PID-namespace roles among already proven tree members: the namespace
/// inits stay up with their monitors until the program exits (every
/// sandbox launch passes `--die-with-parent`, so ending the monitor
/// would kill the guest before it flushes), and the direct children of
/// an init are asked first (a forwarding supervisor reaches its tree
/// sooner). Namespace numbers only select among already proven members.
#[cfg(target_os = "linux")]
struct NamespaceSets {
    protected: std::collections::BTreeSet<u32>,
    entry: std::collections::BTreeSet<u32>,
}

/// PID-namespace roles against an injectable process view: a test
/// seam, production passes `/proc`.
#[cfg(target_os = "linux")]
fn namespace_sets_at(
    members: &[crate::proc_ref::Signallable],
    proc: &std::path::Path,
) -> Option<NamespaceSets> {
    use std::io::Read;
    let mut inits = std::collections::BTreeSet::new();
    let mut parents = std::collections::BTreeMap::new();
    let mut guests = Vec::new();
    for member in members {
        let pid = member.pid();
        let mut status = String::new();
        if std::fs::File::open(proc.join(pid.to_string()).join("status"))
            .and_then(|file| file.take(64 * 1024).read_to_string(&mut status))
            .is_err()
        {
            continue;
        }
        let field = |name| status.lines().find_map(|line| line.strip_prefix(name));
        let Some(ids) = field("NSpid:") else { continue };
        let mut ids = ids.split_ascii_whitespace();
        if ids.next().and_then(|id| id.parse().ok()) != Some(pid) {
            continue;
        }
        if let Some(parent) = field("PPid:").and_then(|id| id.trim().parse::<u32>().ok()) {
            parents.insert(pid, parent);
        }
        match ids.next() {
            Some("1") if ids.next().is_none() => {
                inits.insert(pid);
            }
            Some(_) => {
                if let Some(parent) = parents.get(&pid) {
                    guests.push((pid, *parent));
                }
            }
            None => {}
        }
    }
    if inits.is_empty() {
        return None;
    }
    let mut protected = inits.clone();
    protected.extend(
        parents
            .iter()
            .filter_map(|(pid, parent)| inits.contains(pid).then_some(*parent)),
    );
    Some(NamespaceSets {
        protected,
        entry: guests
            .into_iter()
            .filter_map(|(pid, parent)| inits.contains(&parent).then_some(pid))
            .collect(),
    })
}

#[cfg(target_os = "linux")]
pub(crate) fn ask_turn_stop(
    members: &[crate::proc_ref::ProcRef],
) -> Result<Option<TurnMembers>, wefton_foundation::core_error::WeftonError> {
    ask_turn_stop_at(members, std::path::Path::new("/proc"))
}

/// [`ask_turn_stop`] against an injectable process view: a test seam,
/// production passes `/proc`.
#[cfg(target_os = "linux")]
pub(crate) fn ask_turn_stop_at(
    members: &[crate::proc_ref::ProcRef],
    proc: &std::path::Path,
) -> Result<Option<TurnMembers>, wefton_foundation::core_error::WeftonError> {
    use crate::proc_ref::{PinTaker, ProcLiveness, Signallable};
    let mut taker = PinTaker::new();
    let mut held = Vec::new();
    let mut unasked = Vec::new();
    for target in members {
        if let Some(mut member) = Signallable::adopt_recorded(target.pid(), target.start()) {
            taker.take(&mut member);
            held.push(member);
        } else if target.liveness() != ProcLiveness::Gone {
            // Best effort: a member that cannot be adopted (a number
            // given again between snapshot and ask, an unreadable row)
            // is recorded, never fatal. Only adopted members can be
            // signalled at all, so nothing that could be asked is lost.
            unasked.push(target.pid());
        }
    }
    if held.is_empty() {
        // Nothing held means nothing to wait for and nothing the force
        // stage could reach through this remainder; the roads re-scan
        // at force time.
        return Ok(None);
    }
    let outcome = ask_held_turn_stop_at(&held, proc)?;
    unasked.extend(outcome.unasked);
    Ok(Some(TurnMembers {
        held,
        asked: outcome.asked,
        unasked,
    }))
}

#[cfg(target_os = "linux")]
pub(crate) fn ask_held_turn_stop(
    held: &[crate::proc_ref::Signallable],
) -> Result<AskOutcome, wefton_foundation::core_error::WeftonError> {
    ask_held_turn_stop_at(held, std::path::Path::new("/proc"))
}

/// [`ask_held_turn_stop`] against an injectable process view: a test
/// seam, production passes `/proc`.
#[cfg(target_os = "linux")]
pub(crate) fn ask_held_turn_stop_at(
    held: &[crate::proc_ref::Signallable],
    proc: &std::path::Path,
) -> Result<AskOutcome, wefton_foundation::core_error::WeftonError> {
    use crate::proc_ref::Proven;
    use std::collections::BTreeSet;
    let mut outcome = AskOutcome {
        asked: 0,
        unasked: Vec::new(),
    };
    let sets = namespace_sets_at(held, proc);
    // Entry children first (a forwarding supervisor reaches its tree
    // sooner), then every other member: an empty entry set still asks
    // all that are left, and grandchildren below a supervisor that
    // never forwards are asked directly. Each member is asked once;
    // only inits and their monitors stay unasked.
    let mut ordered = Vec::with_capacity(held.len());
    if let Some(sets) = &sets {
        ordered.extend(
            held.iter()
                .rev()
                .filter(|member| sets.entry.contains(&member.pid())),
        );
        ordered.extend(
            held.iter()
                .rev()
                .filter(|member| !sets.entry.contains(&member.pid())),
        );
    } else {
        ordered.extend(held.iter().rev());
    }
    let mut seen = BTreeSet::new();
    for member in ordered {
        if !seen.insert(member.pid()) {
            continue;
        }
        if sets
            .as_ref()
            .is_some_and(|sets| sets.protected.contains(&member.pid()))
        {
            continue;
        }
        // Best effort per member, recorded: a refusal (another owner,
        // an unprovable value) never stops the ask of the rest, and
        // the force stage below always runs.
        if member.signal(rustix::process::Signal::TERM) {
            outcome.asked += 1;
        } else if !matches!(member.verify(), Proven::Dead) {
            outcome.unasked.push(member.pid());
        }
    }
    Ok(outcome)
}

/// Internal stops share their bounded deadline between grace and proof of exit.
#[cfg(target_os = "linux")]
pub(crate) fn wait_turn_stop(
    members: &[crate::proc_ref::ProcRef],
    end: std::time::Instant,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    wait_turn_stop_at(members, end, std::path::Path::new("/proc"))
}

/// [`wait_turn_stop`] against an injectable process view: a test seam,
/// production passes `/proc`.
#[cfg(target_os = "linux")]
pub(crate) fn wait_turn_stop_at(
    members: &[crate::proc_ref::ProcRef],
    end: std::time::Instant,
    proc: &std::path::Path,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use std::time::{Duration, Instant};
    use wefton_execution_ports::process::TurnRemainder;
    let Some(held) = ask_turn_stop_at(members, proc)? else {
        return Ok(());
    };
    if !held.asked_any() {
        // Nobody left to answer (only monitors and inits linger, or
        // every ask was refused): no grace wait, the caller forces.
        return Ok(());
    }
    let now = Instant::now();
    let budget = end.saturating_duration_since(now);
    let grace = (budget - budget / 4).min(crate::process_group::drain_grace());
    let until = now + grace;
    while !held.gone() && Instant::now() < until {
        std::thread::sleep(
            until
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(20)),
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn signal_tree(
    root: &crate::proc_ref::ProcRef,
    force: bool,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    let members = tree_members(root)?;
    if !force {
        return Ok(ask_turn_stop(&members)?.is_some());
    }
    if members.is_empty() {
        return Ok(false);
    }
    let mut delivered = false;
    let mut failure = None;
    for member in members.iter().rev() {
        match signal_process(member, force) {
            Ok(true) => delivered = true,
            Ok(false) => {}
            Err(error) => {
                if failure.is_none() {
                    failure = Some(error);
                }
            }
        }
    }
    if let Some(error) = failure {
        return Err(error);
    }
    Ok(delivered)
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn signal_process(
    _pid: u32,
    _force: bool,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    Err(unsupported(
        "process signaling is unsupported on this platform",
    ))
}

#[cfg(target_os = "linux")]
pub(crate) fn process_zombie(pid: u32) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    let bytes = match std::fs::read(format!("/proc/{pid}/stat")) {
        Ok(bytes) => bytes,
        Err(_) => return Ok(false),
    };
    let Some(idx) = bytes.iter().rposition(|&b| b == b')') else {
        return Ok(false);
    };
    let Ok(rest) = std::str::from_utf8(&bytes[idx + 1..]) else {
        return Ok(false);
    };
    Ok(matches!(
        rest.split_whitespace().next(),
        Some("Z" | "X" | "x")
    ))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn process_zombie(
    _pid: u32,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    Ok(false)
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn signal_tree(
    _pid: u32,
    _force: bool,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    Err(unsupported(
        "process tree signaling is unsupported on this platform",
    ))
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(crate) fn tree_members(
    _pid: u32,
) -> Result<Vec<u32>, wefton_foundation::core_error::WeftonError> {
    Err(unsupported(
        "process tree scan is unsupported on this platform",
    ))
}

#[cfg(windows)]
pub(crate) fn signal_process(
    pid: u32,
    force: bool,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    if !force {
        // An owned job has no TERM equivalent. Leave it intact during grace.
        return Ok(!crate::tree_supervision::windows::tree_members(pid)?.is_empty());
    }
    crate::tree_supervision::windows::signal(pid)
}
#[cfg(windows)]
pub(crate) fn signal_tree(
    pid: u32,
    force: bool,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    signal_process(pid, force)
}
#[cfg(windows)]
pub(crate) fn tree_members(
    pid: u32,
) -> Result<Vec<u32>, wefton_foundation::core_error::WeftonError> {
    crate::tree_supervision::windows::tree_members(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zombie_never_flags_the_current_process() {
        assert_eq!(
            process_zombie(std::process::id()),
            Ok(false),
            "a running process is not a zombie"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn tree_stop_kills_parent_and_sleeping_child() {
        use std::time::{Duration, Instant};
        let mut cmd = std::process::Command::new("sh");
        cmd.arg("-c").arg("sleep 300 & wait");
        let mut child = crate::test_guard::ChildGuard::spawn(&mut cmd).expect("spawn tree parent");
        let root = child.id();
        let pinned = crate::proc_ref::ProcRef::from_child(&child).expect("pin the live root");
        let deadline = Instant::now() + Duration::from_secs(10);
        let descendant = loop {
            let members = tree_members(&pinned).expect("tree scan runs");
            if let Some(descendant) = members.iter().find(|member| member.pid() != root) {
                break descendant.pid();
            }
            assert!(
                Instant::now() < deadline,
                "tree descendant never appeared for pid {root}"
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        assert!(
            signal_tree(&pinned, false).expect("tree signal runs"),
            "tree signal delivered to the parent and child"
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        let descendant_path = std::path::PathBuf::from(format!("/proc/{descendant}"));
        loop {
            let descendant_dead = process_zombie(descendant).expect("zombie check runs")
                || !descendant_path.try_exists().expect("descendant probe runs");
            if descendant_dead && child.try_wait().expect("parent wait runs").is_some() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "tree survived SIGTERM for pid {root} (descendant {descendant})"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn zombie_flags_an_unwaited_child() {
        use std::time::{Duration, Instant};
        let mut cmd = std::process::Command::new("true");
        let child = crate::test_guard::ChildGuard::spawn(&mut cmd).expect("spawn test child");
        let pid = child.id();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if process_zombie(pid).expect("zombie check runs") {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "exited child never showed as zombie"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut child = child;
        let _ = child.wait();
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn signal_is_unavailable_off_linux() {
        use wefton_execution_ports::process::ProcessPort;
        let port = crate::tree_supervision::native_tree_supervisor(false);
        assert!(
            port.signal_process(
                &wefton_execution_ports::process::SignalTarget::UnrecordedByForce { pid: 1 },
                false
            )
            .is_err()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn tree_stop_refuses_reserved_pids() {
        // The core takes ProcRef, which cannot be built for these numbers
        // at all; the port boundary that still speaks numbers fails
        // closed with InvalidInput, the same for all three methods.
        use wefton_execution_ports::process::ProcessPort;
        use wefton_foundation::core_error::ErrorCode;
        let port = crate::tree_supervision::native_tree_supervisor(false);
        for pid in [0, 1, std::process::id(), (i32::MAX as u32) + 1, u32::MAX] {
            assert_eq!(
                port.signal_tree(
                    &wefton_execution_ports::process::SignalTarget::UnrecordedByForce { pid },
                    false
                )
                .unwrap_err()
                .code,
                ErrorCode::InvalidInput,
                "signal_tree({pid})"
            );
            assert_eq!(
                port.signal_process(
                    &wefton_execution_ports::process::SignalTarget::UnrecordedByForce { pid },
                    false
                )
                .unwrap_err()
                .code,
                ErrorCode::InvalidInput,
                "signal_process({pid})"
            );
            assert_eq!(
                port.tree_members(pid).unwrap_err().code,
                ErrorCode::InvalidInput,
                "tree_members({pid})"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn boundary_refuses_our_parent() {
        use wefton_execution_ports::process::ProcessPort;
        use wefton_foundation::core_error::ErrorCode;
        let ppid: Option<u32> = std::fs::read_to_string("/proc/self/stat")
            .ok()
            .and_then(|stat| stat.rsplit_once(") ").map(|(_, rest)| rest.to_owned()))
            .and_then(|rest| rest.split_whitespace().nth(1)?.parse().ok());
        let Some(ppid) = ppid.filter(|ppid| *ppid > 1) else {
            eprintln!("SKIP parent boundary: cannot read our own ppid");
            return;
        };
        let port = crate::tree_supervision::native_tree_supervisor(false);
        assert_eq!(
            port.signal_tree(
                &wefton_execution_ports::process::SignalTarget::UnrecordedByForce { pid: ppid },
                false
            )
            .unwrap_err()
            .code,
            ErrorCode::InvalidInput
        );
        assert_eq!(
            port.signal_process(
                &wefton_execution_ports::process::SignalTarget::UnrecordedByForce { pid: ppid },
                false
            )
            .unwrap_err()
            .code,
            ErrorCode::InvalidInput
        );
        assert_eq!(
            port.tree_members(ppid).unwrap_err().code,
            ErrorCode::InvalidInput
        );
    }

    #[cfg(target_os = "linux")]
    struct SignalRecorderGuard;

    #[cfg(target_os = "linux")]
    impl SignalRecorderGuard {
        fn start() -> Self {
            RECORDED_SIGNALS.with(|slot| *slot.borrow_mut() = Some(Vec::new()));
            Self
        }
        fn take(&self) -> Vec<(i32, i32)> {
            RECORDED_SIGNALS.with(|slot| slot.borrow_mut().take().unwrap_or_default())
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for SignalRecorderGuard {
        fn drop(&mut self) {
            RECORDED_SIGNALS.with(|slot| {
                let _ = slot.borrow_mut().take();
            });
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn crprocess_03_reserved_pid() {
        use wefton_execution_ports::process::ProcessPort;
        use wefton_foundation::core_error::ErrorCode;
        let port = crate::tree_supervision::native_tree_supervisor(false);
        // A live target for the recorded mapping check: nothing is really
        // signalled while the recorder runs; the guard reaps afterwards.
        let mut cmd = std::process::Command::new("sleep");
        cmd.arg("30");
        let child = crate::test_guard::ChildGuard::spawn(&mut cmd).expect("spawn live target");
        let live = child.id();
        let raw_live = i32::try_from(live).expect("live test pid fits");
        let guard = SignalRecorderGuard::start();
        for force in [false, true] {
            for pid in [0, 1, std::process::id(), (i32::MAX as u32) + 1, u32::MAX] {
                let err = port
                    .signal_process(
                        &wefton_execution_ports::process::SignalTarget::UnrecordedByForce { pid },
                        force,
                    )
                    .expect_err(&format!("reserved pid {pid} (force={force}) must fail"));
                assert_eq!(err.code, ErrorCode::InvalidInput, "pid={pid}");
            }
            // A well-formed but absent number reports not-delivered and
            // records nothing; a live one records the mapped signal.
            assert_eq!(
                port.signal_process(
                    &wefton_execution_ports::process::SignalTarget::UnrecordedByForce {
                        pid: i32::MAX as u32
                    },
                    force
                ),
                Ok(false)
            );
            assert_eq!(
                port.signal_process(
                    &wefton_execution_ports::process::SignalTarget::UnrecordedByForce { pid: live },
                    force
                ),
                Ok(true)
            );
        }
        assert_eq!(
            guard.take(),
            vec![(raw_live, libc::SIGTERM), (raw_live, libc::SIGKILL)]
        );
    }

    #[cfg(target_os = "linux")]
    struct KillOnDrop(Vec<u32>);

    #[cfg(target_os = "linux")]
    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            for &pid in &self.0 {
                if pid > 1
                    && pid != std::process::id()
                    && let Ok(raw) = i32::try_from(pid)
                    && raw > 1
                {
                    #[allow(unsafe_code)]
                    unsafe {
                        let _ = libc::kill(raw, libc::SIGKILL);
                    }
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn proc_row(proc: &std::path::Path, pid: u32, ppid: u32, start: u64, children: &str) {
        let path = proc.join(pid.to_string());
        let task = path.join(format!("task/{pid}"));
        std::fs::create_dir_all(&task).unwrap();
        std::fs::write(task.join("children"), children).unwrap();
        std::fs::write(
            path.join("stat"),
            format!(
                "{pid} (fixture) S {ppid} {pid} {}1 0 {start}\n",
                "0 ".repeat(14)
            ),
        )
        .unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn recycled_root_children_are_not_members() {
        let proc = tempfile::tempdir().unwrap();
        proc_row(proc.path(), 100, 1, 999, "101");
        proc_row(proc.path(), 101, 100, 1000, "");
        let out = crate::kill_tree::watch_descendants_at(proc.path(), 100, 50).expect("walk runs");
        assert_eq!(out.members().count(), 0);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unreadable_member_fails_the_tree_walk() {
        let proc = tempfile::tempdir().unwrap();
        proc_row(proc.path(), 100, 1, 50, "101");
        std::fs::create_dir(proc.path().join("101")).unwrap();
        std::fs::write(proc.path().join("101/stat"), "malformed").unwrap();
        let result = crate::kill_tree::watch_descendants_at(proc.path(), 100, 50);
        assert!(
            result.is_err(),
            "a failed read must surface as an error: {result:?}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn crprocess_03_hidden_branch() {
        use std::io::{BufRead, Write};
        use std::time::{Duration, Instant};
        use wefton_execution_ports::process::ProcessPort;

        let port = crate::tree_supervision::native_tree_supervisor(false);
        let mut cmd = std::process::Command::new("sh");
        // A background job reads /dev/null unless its input is named: without
        // fd 3 the inner shell does not wait and may print its pid first.
        cmd.args([
            "-c",
            r"exec 3<&0; sh -c 'read ready; printf '\''x)\377'\'' > /proc/self/comm; sleep 30 & echo $!; wait' <&3 & echo $!; wait",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped());
        let mut child = crate::test_guard::ChildGuard::spawn(&mut cmd).expect("spawn root");
        let root = child.id();
        let mut lines = std::io::BufReader::new(child.take_stdout().expect("stdout")).lines();
        let mid: u32 = lines.next().unwrap().unwrap().trim().parse().unwrap();
        child
            .take_stdin()
            .expect("stdin")
            .write_all(b"go\n")
            .unwrap();
        let grandchild: u32 = lines.next().unwrap().unwrap().trim().parse().unwrap();
        let _rescue = KillOnDrop(vec![grandchild, mid]);

        let raw_stat = std::fs::read(format!("/proc/{mid}/stat")).expect("read mid stat");
        assert!(
            raw_stat.contains(&0xff),
            "expected raw 0xff byte in /proc/{mid}/stat"
        );

        let members = port.tree_members(root).expect("tree_members runs");
        assert!(
            members.contains(&root) && members.contains(&mid) && members.contains(&grandchild),
            "snapshot {members:?} missing root={root}, mid={mid}, or grandchild={grandchild}"
        );
        assert!(
            crate::process_identity::query_process_start_time(mid).is_some(),
            "query_process_start_time must handle non-UTF-8 comm"
        );
        assert!(
            crate::owner_process::start_identity(mid).is_some(),
            "owner_process::start_identity must handle non-UTF-8 comm"
        );
        assert_eq!(
            port.signal_tree(
                &wefton_execution_ports::process::SignalTarget::UnrecordedByForce { pid: root },
                true
            ),
            Ok(true)
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        for pid in [mid, grandchild] {
            while crate::process_identity::process_exists(pid)
                && !process_zombie(pid).unwrap_or(false)
            {
                assert!(
                    Instant::now() < deadline,
                    "descendant {pid} survived signal_tree"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    /// One member that refuses the ask (here pid 2,
    /// owned by root, so our TERM fails EPERM) must not veto the ask of
    /// the rest nor the force stage. Red before: `ask_turn_stop` returns
    /// Err with nothing asked, and the runner road (`wait_turn_stop`)
    /// fails without killing.
    #[cfg(target_os = "linux")]
    #[test]
    fn other_owned_member_never_vetoes_the_runner_road() {
        use crate::proc_ref::{AdoptResult, ProcRef};
        use std::time::{Duration, Instant};
        use wefton_execution_ports::process::TurnRemainder;
        // SAFETY: `getuid` reads our own credential and has no preconditions.
        #[allow(unsafe_code)]
        let me = unsafe { libc::getuid() };
        if me == 0 {
            eprintln!("SKIP ask-error test: root gets no EPERM from pid 2");
            return;
        }
        let status = std::fs::read_to_string("/proc/2/status").unwrap_or_default();
        let owner = status
            .lines()
            .find_map(|line| line.strip_prefix("Uid:"))
            .and_then(|ids| ids.split_ascii_whitespace().next())
            .and_then(|id| id.parse::<u32>().ok());
        if owner.is_none_or(|owner| owner == me) {
            eprintln!("SKIP ask-error test: pid 2 is not a live other-owned process here");
            return;
        }
        let AdoptResult::Live(refused) = ProcRef::adopt_current(2) else {
            eprintln!("SKIP ask-error test: pid 2 cannot be adopted here");
            return;
        };
        let dir = tempfile::tempdir().expect("flag dir");
        let flag = dir.path().join("asked");
        let ready = dir.path().join("ready");
        let mut cmd = std::process::Command::new("sh");
        cmd.arg("-c").arg(format!(
            "trap 'echo asked >> {}' TERM; echo ready >> {}; while true; do sleep 1; done",
            flag.display(),
            ready.display()
        ));
        let mut child = crate::test_guard::ChildGuard::spawn(&mut cmd).expect("spawn agent");
        // The ask must land after the trap is installed: an earlier
        // TERM would end the agent instead of being counted.
        let armed = Instant::now() + Duration::from_secs(5);
        while !ready.exists() {
            assert!(Instant::now() < armed, "agent never armed its trap");
            std::thread::sleep(Duration::from_millis(20));
        }
        let agent = ProcRef::from_child(&child).expect("pin the live agent");
        // Adoption order: the refusing member is asked first (the ask runs
        // in reverse), so the old code aborts before reaching the agent.
        let members = vec![agent, refused];
        let held = ask_turn_stop(&members)
            .expect("ask records the refusal and asks the rest")
            .expect("live members are held");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !flag.exists() {
            assert!(
                Instant::now() < deadline,
                "agent was never asked although only pid 2 refused"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            child.try_wait().expect("agent wait runs").is_none(),
            "asking never kills the agent"
        );
        wait_turn_stop(&members, Instant::now() + Duration::from_secs(1))
            .expect("the runner road waits without failing on an ask error");
        held.force();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if child.try_wait().expect("agent wait runs").is_some() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the force stage did not end the agent"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Whether `unshare` can start the test's own PID namespace here.
    #[cfg(target_os = "linux")]
    fn pidns_available() -> bool {
        std::process::Command::new("unshare")
            .arg("--help")
            .output()
            .is_ok()
    }

    /// The held member that is init of its own PID namespace (`NSpid` ends
    /// in 1), if the tree really runs namespaced.
    #[cfg(target_os = "linux")]
    fn namespace_init_of(members: &[crate::proc_ref::ProcRef]) -> Option<u32> {
        for member in members {
            let status = std::fs::read_to_string(format!("/proc/{}/status", member.pid())).ok()?;
            let ids = status
                .lines()
                .find_map(|line| line.strip_prefix("NSpid:"))?;
            let mut ids = ids.split_ascii_whitespace();
            let outer: u32 = ids.next()?.parse().ok()?;
            if outer == member.pid() && ids.next() == Some("1") && ids.next().is_none() {
                return Some(member.pid());
            }
        }
        None
    }

    /// Every member of a namespaced tree is asked once, including a
    /// grandchild below a supervisor that never forwards TERM. The monitor
    /// (parent of init) and init stay unasked: every sandbox launch passes
    /// `--die-with-parent`, so ending the monitor would kill the guest
    /// before it flushes. Red before: only the supervisor gets TERM, the
    /// agent's flag never appears.
    #[cfg(target_os = "linux")]
    #[test]
    fn namespace_tree_asks_every_member_once() {
        use crate::proc_ref::ProcRef;
        use std::time::{Duration, Instant};
        use wefton_execution_ports::process::TurnRemainder;
        if !pidns_available() {
            eprintln!("SKIP namespace ask test: no unshare on PATH");
            return;
        }
        let dir = tempfile::tempdir().expect("flag dir");
        let supflag = dir.path().join("sup");
        let aflag = dir.path().join("agent");
        let agent_sh = dir.path().join("agent.sh");
        let sup_sh = dir.path().join("sup.sh");
        std::fs::write(
            &agent_sh,
            format!(
                "#!/bin/sh\ntrap 'echo asked >> {}; exit 0' TERM\nsleep 30\n",
                aflag.display()
            ),
        )
        .expect("write agent");
        // The supervisor counts the ask but stays up and never
        // forwards; the slow trap keeps a second TERM pending instead
        // of coalesced, so a double ask would be observed too.
        std::fs::write(
            &sup_sh,
            format!(
                "#!/bin/sh\ntrap 'echo asked >> {}; sleep 0.3' TERM\nsh {} & while true; do wait $! 2>/dev/null || sleep 0.05; done\n",
                supflag.display(),
                agent_sh.display()
            ),
        )
        .expect("write supervisor");
        let mut cmd = std::process::Command::new("unshare");
        cmd.args([
            "-U",
            "-p",
            "-f",
            "sh",
            "-c",
            &format!("sh {} & wait; exec sleep 30", sup_sh.display()),
        ]);
        let mut child = crate::test_guard::ChildGuard::spawn(&mut cmd).expect("spawn namespace");
        let root = child.id();
        let pinned = ProcRef::from_child(&child).expect("pin the live root");
        let deadline = Instant::now() + Duration::from_secs(10);
        let members = loop {
            if child.try_wait().expect("root wait runs").is_some() {
                eprintln!("SKIP namespace ask test: unshare cannot make a namespace here");
                return;
            }
            let members = tree_members(&pinned).expect("tree scan runs");
            // Monitor, init, supervisor, agent, agent's sleep.
            if members.len() >= 5 {
                break members;
            }
            assert!(
                Instant::now() < deadline,
                "namespace tree never completed for pid {root}"
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        let init = namespace_init_of(&members).expect("the tree really runs namespaced");
        let _rescue = KillOnDrop(members.iter().map(|member| member.pid()).collect());
        let held = ask_turn_stop(&members)
            .expect("ask runs")
            .expect("live members are held");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !aflag.exists() {
            assert!(
                Instant::now() < deadline,
                "grandchild below the non-forwarding supervisor was never asked"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        // Let a second pending trap land before counting: the slow
        // trap above keeps it from coalescing away.
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(
            std::fs::read_to_string(&supflag)
                .expect("supervisor flag reads")
                .lines()
                .count(),
            1,
            "the supervisor is asked exactly once"
        );
        assert!(
            child.try_wait().expect("root wait runs").is_none(),
            "the monitor stays up: it is never asked"
        );
        assert!(
            std::path::Path::new(&format!("/proc/{init}")).exists(),
            "the namespace init stays up: it is never asked"
        );
        held.force();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if child.try_wait().expect("root wait runs").is_some() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the force stage did not end the namespace tree"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// When the namespace holds no entry child (only monitor and init
    /// linger), nobody is left to answer, so the wait ends at once instead
    /// of burning the full grace before the force. Red before: `wait_turn_stop`
    /// sleeps the whole grace although it asked nobody.
    #[cfg(target_os = "linux")]
    #[test]
    fn empty_entry_set_skips_the_grace_wait() {
        use crate::proc_ref::ProcRef;
        use std::time::{Duration, Instant};
        use wefton_execution_ports::process::TurnRemainder;
        if !pidns_available() {
            eprintln!("SKIP empty-entry test: no unshare on PATH");
            return;
        }
        let mut cmd = std::process::Command::new("unshare");
        cmd.args(["-U", "-p", "-f", "sh", "-c", "exec sleep 30"]);
        let mut child = crate::test_guard::ChildGuard::spawn(&mut cmd).expect("spawn namespace");
        let root = child.id();
        let pinned = ProcRef::from_child(&child).expect("pin the live root");
        let deadline = Instant::now() + Duration::from_secs(10);
        let members = loop {
            if child.try_wait().expect("root wait runs").is_some() {
                eprintln!("SKIP empty-entry test: unshare cannot make a namespace here");
                return;
            }
            let members = tree_members(&pinned).expect("tree scan runs");
            if members.len() >= 2 {
                break members;
            }
            assert!(
                Instant::now() < deadline,
                "namespace remnant never appeared for pid {root}"
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        assert_eq!(members.len(), 2, "only monitor and init linger");
        assert!(
            namespace_init_of(&members).is_some(),
            "the tree really runs namespaced"
        );
        let _rescue = KillOnDrop(members.iter().map(|member| member.pid()).collect());
        let start = Instant::now();
        wait_turn_stop(&members, start + Duration::from_secs(10)).expect("wait runs");
        assert!(
            start.elapsed() < Duration::from_millis(2500),
            "nobody left to answer: no grace wait (took {:?})",
            start.elapsed()
        );
        assert!(
            child.try_wait().expect("root wait runs").is_none(),
            "asking nobody kills nobody"
        );
        let held = ask_turn_stop(&members)
            .expect("ask runs")
            .expect("live members are held");
        held.force();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if child.try_wait().expect("root wait runs").is_some() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the force stage did not end the remnant"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A held member that can no longer be proven
    /// (it moved to a new session after a bare adoption, so `verify` says
    /// Unknown) is recorded, and the rest is still asked; the force stage
    /// ends what is proven and never touches what is not. Red before: the
    /// ask returns Err with the agent never asked.
    #[cfg(target_os = "linux")]
    #[test]
    fn ask_refusal_is_recorded_and_force_still_runs() {
        use crate::proc_ref::{ProcRef, Proven, Signallable};
        use std::time::{Duration, Instant};
        use wefton_execution_ports::process::TurnRemainder;
        if std::process::Command::new("setsid")
            .arg("--help")
            .output()
            .is_err()
        {
            eprintln!("SKIP stale-held test: no setsid here");
            return;
        }
        let dir = tempfile::tempdir().expect("flag dir");
        let aflag = dir.path().join("agent");
        let aready = dir.path().join("aready");
        let inner_pid = dir.path().join("innerpid");
        let go = dir.path().join("go");
        let mid_sh = dir.path().join("mid.sh");
        let worker_sh = dir.path().join("worker.sh");
        let agent_sh = dir.path().join("agent.sh");
        // The middle process prints its number, waits for the release,
        // then moves itself to a new session under the same number and
        // start time. It is no group leader (its group is the worker's),
        // so `setsid` does not fork: the adopted number itself moves and
        // becomes a lone sleep with no children to strand.
        std::fs::write(
            &mid_sh,
            format!(
                "echo $$ >> {}\nwhile [ ! -f {} ]; do sleep 0.05; done\nexec setsid sleep 30\n",
                inner_pid.display(),
                go.display()
            ),
        )
        .expect("write middle");
        std::fs::write(&worker_sh, format!("sh {} & wait\n", mid_sh.display()))
            .expect("write worker");
        std::fs::write(
            &agent_sh,
            format!(
                "#!/bin/sh\ntrap 'echo asked >> {}' TERM\necho ready >> {}\nwhile true; do sleep 1; done\n",
                aflag.display(),
                aready.display()
            ),
        )
        .expect("write agent");
        let mut worker_cmd = std::process::Command::new("sh");
        worker_cmd.arg(&worker_sh);
        let mut worker =
            crate::test_guard::ChildGuard::spawn(&mut worker_cmd).expect("spawn worker");
        let mut agent_cmd = std::process::Command::new("sh");
        agent_cmd.arg(&agent_sh);
        let mut agent = crate::test_guard::ChildGuard::spawn(&mut agent_cmd).expect("spawn agent");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !inner_pid.exists() {
            assert!(Instant::now() < deadline, "middle process never started");
            std::thread::sleep(Duration::from_millis(20));
        }
        // The ask must land after the agent armed its trap: an
        // earlier TERM would end it instead of being counted.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !aready.exists() {
            assert!(Instant::now() < deadline, "agent never armed its trap");
            std::thread::sleep(Duration::from_millis(20));
        }
        let mid: u32 = std::fs::read_to_string(&inner_pid)
            .expect("middle pid reads")
            .trim()
            .parse()
            .expect("middle pid parses");
        // The moved middle process leaves the worker's group, so the
        // worker guard cannot reach it: ended here at the latest, test
        // processes only, ids checked by the guard.
        let _rescue = KillOnDrop(vec![mid]);
        let crate::proc_ref::AdoptResult::Live(pinned) = ProcRef::adopt_current(mid) else {
            panic!("middle process {mid} is not adoptable");
        };
        let mut stale =
            Signallable::adopt_recorded(mid, pinned.start()).expect("adopt before the move");
        // Bare from here: without a pidfd the session is re-checked at
        // signal time, so the move below turns the proof Unknown.
        stale.release_pin();
        let agent_start = ProcRef::from_child(&agent).expect("pin agent").start();
        let agent_live = Signallable::adopt_recorded(agent.id(), agent_start).expect("adopt agent");
        std::fs::write(&go, "go").expect("release the middle process");
        let deadline = Instant::now() + Duration::from_secs(5);
        while matches!(stale.verify(), Proven::Alive) {
            assert!(
                Instant::now() < deadline,
                "middle process never moved session"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !matches!(stale.verify(), Proven::Dead),
            "the moved member is unproven, not dead"
        );
        // Reverse ask order: the stale member refuses first, so the old
        // code aborts before reaching the agent.
        let held = vec![agent_live, stale];
        let outcome = ask_held_turn_stop(&held).expect("ask records the refusal and asks the rest");
        assert_eq!(outcome.unasked, vec![mid]);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !aflag.exists() {
            assert!(
                Instant::now() < deadline,
                "agent was never asked although only the stale member refused"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            agent.try_wait().expect("agent wait runs").is_none(),
            "asking never kills the agent"
        );
        let remaining = TurnMembers {
            held,
            asked: outcome.asked,
            unasked: outcome.unasked,
        };
        assert!(remaining.asked_any());
        remaining.force();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if agent.try_wait().expect("agent wait runs").is_some() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the force stage did not end the agent"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            worker.try_wait().expect("worker wait runs").is_none(),
            "the force stage never touches an unproven member"
        );
    }

    /// The parent number of a live process, read from its stat row.
    #[cfg(target_os = "linux")]
    fn parent_of(pid: u32) -> u32 {
        let bytes = std::fs::read(format!("/proc/{pid}/stat")).expect("stat reads");
        stat_ids_bytes(&bytes).expect("stat parses").0
    }

    /// One fake `status` row in an injected process view.
    #[cfg(target_os = "linux")]
    fn fake_status(view: &std::path::Path, pid: u32, ids: &str, ppid: u32) {
        let entry = view.join(pid.to_string());
        std::fs::create_dir_all(&entry).expect("fake proc entry");
        std::fs::write(
            entry.join("status"),
            format!("Name:\tfake\nPPid:\t{ppid}\nNSpid:\t{ids}\n"),
        )
        .expect("fake status writes");
    }

    /// Every member is
    /// asked once, the entry child first and then grandchildren below a
    /// supervisor that never forwards; init and monitor stay unasked.
    /// Red before: only the entry child gets TERM, the agent flag never
    /// appears.
    #[cfg(target_os = "linux")]
    #[test]
    fn simulated_namespace_asks_every_member_once() {
        use crate::proc_ref::ProcRef;
        use std::time::{Duration, Instant};
        use wefton_execution_ports::process::TurnRemainder;
        let dir = tempfile::tempdir().expect("flag dir");
        let rootflag = dir.path().join("root");
        let midflag = dir.path().join("mid");
        let supflag = dir.path().join("sup");
        let aflag = dir.path().join("agent");
        let root_sh = dir.path().join("root.sh");
        let mid_sh = dir.path().join("mid.sh");
        let sup_sh = dir.path().join("sup.sh");
        let agent_sh = dir.path().join("agent.sh");
        std::fs::write(
            &agent_sh,
            format!(
                "#!/bin/sh\ntrap 'echo asked >> {}; exit 0' TERM\nsleep 30\n",
                aflag.display()
            ),
        )
        .expect("write agent");
        // The supervisor counts the ask but stays up and never
        // forwards; the slow trap keeps a second TERM pending instead
        // of coalesced, so a double ask would be observed too.
        std::fs::write(
            &sup_sh,
            format!(
                "#!/bin/sh\ntrap 'echo asked >> {}; sleep 0.3' TERM\nsh {} & while true; do wait $! 2>/dev/null || sleep 0.05; done\n",
                supflag.display(),
                agent_sh.display()
            ),
        )
        .expect("write supervisor");
        std::fs::write(
            &mid_sh,
            format!(
                "#!/bin/sh\ntrap 'echo asked >> {}' TERM\nsh {} & wait; exec sleep 30\n",
                midflag.display(),
                sup_sh.display()
            ),
        )
        .expect("write middle");
        std::fs::write(
            &root_sh,
            format!(
                "#!/bin/sh\ntrap 'echo asked >> {}' TERM\nsh {} & wait\n",
                rootflag.display(),
                mid_sh.display()
            ),
        )
        .expect("write root");
        let mut cmd = std::process::Command::new("sh");
        cmd.arg(&root_sh);
        let mut child = crate::test_guard::ChildGuard::spawn(&mut cmd).expect("spawn tree");
        let root = child.id();
        let pinned = ProcRef::from_child(&child).expect("pin the live root");
        let deadline = Instant::now() + Duration::from_secs(10);
        let members = loop {
            let members = tree_members(&pinned).expect("tree scan runs");
            // Root, middle, supervisor, agent, agent's sleep.
            if members.len() >= 5 {
                break members;
            }
            assert!(
                Instant::now() < deadline,
                "tree never completed for pid {root}"
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        // Name the single chain by parentage.
        let find_child = |parent: u32| {
            members
                .iter()
                .find(|member| member.pid() != parent && parent_of(member.pid()) == parent)
                .expect("chain child")
                .pid()
        };
        let mid = find_child(root);
        let sup = find_child(mid);
        let agent = find_child(sup);
        let sleep = find_child(agent);
        let view = dir.path().join("proc");
        fake_status(&view, root, &root.to_string(), std::process::id());
        fake_status(&view, mid, &format!("{mid}\t1"), root);
        fake_status(&view, sup, &format!("{sup}\t5"), mid);
        fake_status(&view, agent, &format!("{agent}\t6"), sup);
        fake_status(&view, sleep, &format!("{sleep}\t7"), agent);
        let _rescue = KillOnDrop(members.iter().map(|member| member.pid()).collect());
        let held = ask_turn_stop_at(&members, &view)
            .expect("ask runs")
            .expect("live members are held");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !aflag.exists() {
            assert!(
                Instant::now() < deadline,
                "grandchild below the non-forwarding supervisor was never asked"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        // Let a second pending trap land before counting: the slow
        // trap above keeps it from coalescing away.
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(
            std::fs::read_to_string(&supflag)
                .expect("supervisor flag reads")
                .lines()
                .count(),
            1,
            "the supervisor is asked exactly once"
        );
        assert!(
            !rootflag.exists() && !midflag.exists(),
            "init and monitor stay unasked"
        );
        assert!(
            child.try_wait().expect("root wait runs").is_none(),
            "the unasked root stays up"
        );
        assert!(
            held.unasked_pids().is_empty(),
            "nothing refused: {:?}",
            held.unasked_pids()
        );
        held.force();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if child.try_wait().expect("root wait runs").is_some() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the force stage did not end the tree"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Only
    /// monitor and init linger, so nobody is left to answer and the wait
    /// ends at once. Red before: the wait burns the full grace although
    /// it asked nobody.
    #[cfg(target_os = "linux")]
    #[test]
    fn simulated_empty_entry_skips_the_grace_wait() {
        use crate::proc_ref::ProcRef;
        use std::time::{Duration, Instant};
        use wefton_execution_ports::process::TurnRemainder;
        let dir = tempfile::tempdir().expect("flag dir");
        let mut cmd = std::process::Command::new("sh");
        cmd.arg("-c").arg("sleep 30");
        let mut child = crate::test_guard::ChildGuard::spawn(&mut cmd).expect("spawn tree");
        let root = child.id();
        let pinned = ProcRef::from_child(&child).expect("pin the live root");
        let deadline = Instant::now() + Duration::from_secs(10);
        let members = loop {
            let members = tree_members(&pinned).expect("tree scan runs");
            if members.len() >= 2 {
                break members;
            }
            assert!(
                Instant::now() < deadline,
                "remnant never appeared for pid {root}"
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        assert_eq!(members.len(), 2, "only monitor and init linger");
        let guest = members
            .iter()
            .find(|member| member.pid() != root)
            .expect("guest")
            .pid();
        let view = dir.path().join("proc");
        fake_status(&view, root, &root.to_string(), std::process::id());
        fake_status(&view, guest, &format!("{guest}\t1"), root);
        let _rescue = KillOnDrop(members.iter().map(|member| member.pid()).collect());
        let start = Instant::now();
        wait_turn_stop_at(&members, start + Duration::from_secs(10), &view).expect("wait runs");
        assert!(
            start.elapsed() < Duration::from_millis(2500),
            "nobody left to answer: no grace wait (took {:?})",
            start.elapsed()
        );
        assert!(
            child.try_wait().expect("root wait runs").is_none(),
            "asking nobody kills nobody"
        );
        let held = ask_turn_stop_at(&members, &view)
            .expect("ask runs")
            .expect("live members are held");
        assert!(
            held.unasked_pids().is_empty(),
            "nothing refused: {:?}",
            held.unasked_pids()
        );
        held.force();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if child.try_wait().expect("root wait runs").is_some() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the force stage did not end the remnant"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
thread_local! {
    static RECORDED_SIGNALS: std::cell::RefCell<Option<Vec<(i32, i32)>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, target_os = "linux"))]
fn record_signal_call(
    raw: i32,
    signal: i32,
) -> Option<Result<bool, wefton_foundation::core_error::WeftonError>> {
    RECORDED_SIGNALS.with(|slot| {
        slot.borrow_mut().as_mut().map(|log| {
            log.push((raw, signal));
            Ok(true)
        })
    })
}
