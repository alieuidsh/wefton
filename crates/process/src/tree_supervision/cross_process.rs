use rustix::process::{Pid, test_kill_process_group};
use std::io::{Error, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::time::{Instant, SystemTime};
use wefton_contracts::platform_tree_records::{
    OwnedScopeEvidence, ProcessTreeIdentity, SupervisionMechanism, TreeCloseMode, TreeCloseRequest,
    TreeCloseResult, TreeCloseStatus, TreeLivenessRequest, TreeLivenessStatus,
};

struct VerifiedGroup {
    boot: String,
    root_pid: u32,
    start_ticks: u64,
}

struct ProcStat {
    state: String,
    pgid: u32,
    start: u64,
}

struct GroupScan {
    live_matching: Vec<(u32, u64)>,
    live_foreign: Vec<(u32, u64)>,
}

fn is_valid_boot_uuid(value: &str) -> bool {
    // Kernel boot IDs are hex with hyphens at 8/13/18/23. Any other 36-byte
    // shape (all hyphens, shifted separators, non-hex) is malformed
    // persisted identity and must never authorize the previous-boot shortcut.
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

fn parse_verified_group(tree: &ProcessTreeIdentity) -> Option<VerifiedGroup> {
    if tree.scope.os != "linux"
        || tree.supervision_mechanism != SupervisionMechanism::ProcessGroup
        || tree.root_pid < 2
        || tree.root_pid == std::process::id()
        || tree.boot_identity.is_empty()
    {
        return None;
    }
    let start_ticks = tree.root_start_identity.parse::<u64>().ok().or_else(|| {
        tree.root_start_identity
            .strip_prefix(&format!("linux:{}:", tree.boot_identity))
            .and_then(|ticks| ticks.parse::<u64>().ok())
    })?;
    let expected_ref = format!(
        "process-group:{}:{}:{}",
        tree.boot_identity, tree.root_pid, start_ticks
    );
    if tree.supervision_ref != expected_ref {
        return None;
    }
    Some(VerifiedGroup {
        boot: tree.boot_identity.clone(),
        root_pid: tree.root_pid,
        start_ticks,
    })
}

fn current_boot_id() -> std::io::Result<String> {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id").map(|s| s.trim().to_owned())
}

fn gone(err: &Error) -> bool {
    err.kind() == ErrorKind::NotFound || err.raw_os_error() == Some(libc::ESRCH)
}

fn parse_stat_bytes(raw: &[u8]) -> std::io::Result<ProcStat> {
    // The task name may hold non-UTF-8 bytes (including ')'); only the ASCII
    // fields after the final delimiter are parsed.
    let end = raw
        .iter()
        .rposition(|&b| b == b')')
        .ok_or_else(|| Error::new(ErrorKind::InvalidData, "stat"))?;
    let rest = std::str::from_utf8(&raw[end + 1..])
        .map_err(|_| Error::new(ErrorKind::InvalidData, "stat"))?;
    let fields: Vec<_> = rest.split_whitespace().collect();
    let invalid = || Error::new(ErrorKind::InvalidData, "stat");
    Ok(ProcStat {
        state: fields.first().ok_or_else(invalid)?.to_string(),
        pgid: fields
            .get(2)
            .ok_or_else(invalid)?
            .parse()
            .map_err(|_| invalid())?,
        start: fields
            .get(19)
            .ok_or_else(invalid)?
            .parse()
            .map_err(|_| invalid())?,
    })
}

fn read_stat(pid: u32) -> std::io::Result<Option<ProcStat>> {
    match std::fs::read(format!("/proc/{pid}/stat")).and_then(|raw| parse_stat_bytes(&raw)) {
        Ok(stat) => Ok(Some(stat)),
        Err(e) if gone(&e) => Ok(None),
        Err(e) if e.raw_os_error() == Some(libc::EIO) || e.kind() == ErrorKind::InvalidData => {
            match std::fs::metadata(format!("/proc/{pid}")) {
                Err(missing) if gone(&missing) => Ok(None),
                _ => Err(e),
            }
        }
        Err(e) => Err(e),
    }
}

fn has_live_threads(pid: u32, end: Instant) -> std::io::Result<bool> {
    let entries = match std::fs::read_dir(format!("/proc/{pid}/task")) {
        Ok(entries) => entries,
        Err(e) if gone(&e) => return Ok(false),
        Err(e) => return Err(e),
    };
    for entry in entries {
        if Instant::now() >= end {
            return Err(ErrorKind::TimedOut.into());
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) if gone(&e) => continue,
            Err(e) => return Err(e),
        };
        let Some(tid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        if tid == pid {
            continue;
        }
        let path = format!("/proc/{pid}/task/{tid}/stat");
        match std::fs::read(&path).and_then(|raw| parse_stat_bytes(&raw)) {
            Ok(st) if st.state != "Z" && st.state != "X" => return Ok(true),
            Ok(_) => {}
            Err(e) if gone(&e) => {}
            Err(e) if e.raw_os_error() == Some(libc::EIO) || e.kind() == ErrorKind::InvalidData => {
                match std::fs::metadata(&path) {
                    Err(missing) if gone(&missing) => {}
                    _ => return Err(e),
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

fn scan_pgid(pgid: u32, root_start: u64, end: Instant) -> std::io::Result<GroupScan> {
    let listed = crate::group_look::candidates_unproven(std::path::Path::new("/proc"), pgid)?;
    let mut live_matching = Vec::new();
    let mut live_foreign = Vec::new();
    for pid in listed {
        let Some(stat) = read_stat(pid)? else {
            continue;
        };
        if stat.pgid != pgid {
            continue;
        }
        let is_live = (stat.state != "Z" && stat.state != "X") || has_live_threads(pid, end)?;
        if !is_live {
            continue;
        }
        if stat.start >= root_start {
            live_matching.push((pid, stat.start));
        } else {
            live_foreign.push((pid, stat.start));
        }
    }
    live_matching.sort_unstable();
    live_foreign.sort_unstable();
    Ok(GroupScan {
        live_matching,
        live_foreign,
    })
}

fn pgid_handle(pgid: u32) -> Option<Pid> {
    let raw = i32::try_from(pgid).ok()?;
    if raw <= 1 {
        return None;
    }
    Pid::from_raw(raw)
}

fn pgid_exists(pgid: u32) -> Result<bool, ()> {
    let pid = pgid_handle(pgid).ok_or(())?;
    match test_kill_process_group(pid) {
        Ok(()) => Ok(true),
        Err(rustix::io::Errno::SRCH) => Ok(false),
        Err(_) => Err(()),
    }
}

fn proc_owned_by_current_user(pid: u32) -> bool {
    let my_uid = rustix::process::geteuid().as_raw();
    std::fs::metadata(format!("/proc/{pid}"))
        .map(|meta| meta.uid() == my_uid)
        .unwrap_or(false)
}

fn scope_evidence(tree: &ProcessTreeIdentity) -> Vec<OwnedScopeEvidence> {
    vec![OwnedScopeEvidence {
        owned_scope: tree.supervision_ref.clone(),
        evidence_ref: tree.mechanism_evidence_ref.clone(),
        observed_at: SystemTime::now(),
    }]
}

pub(super) fn liveness(
    request: &TreeLivenessRequest,
    end: Instant,
) -> (TreeLivenessStatus, Vec<OwnedScopeEvidence>) {
    if Instant::now() >= end || request.scope != request.tree.scope {
        return (TreeLivenessStatus::Unconfirmed, Vec::new());
    }
    let Some(group) = parse_verified_group(&request.tree) else {
        return (TreeLivenessStatus::Unconfirmed, Vec::new());
    };
    let Ok(boot) = current_boot_id() else {
        return (TreeLivenessStatus::Unconfirmed, Vec::new());
    };
    if !boot.eq_ignore_ascii_case(&group.boot) {
        if is_valid_boot_uuid(&boot) && is_valid_boot_uuid(&group.boot) {
            return (TreeLivenessStatus::Dead, scope_evidence(&request.tree));
        }
        return (TreeLivenessStatus::Unconfirmed, Vec::new());
    }
    let root = match read_stat(group.root_pid) {
        Ok(stat) => stat,
        Err(_) => return (TreeLivenessStatus::Unconfirmed, Vec::new()),
    };
    match root {
        None => {
            if matches!(pgid_exists(group.root_pid), Ok(false)) {
                (TreeLivenessStatus::Dead, scope_evidence(&request.tree))
            } else {
                (TreeLivenessStatus::Unconfirmed, Vec::new())
            }
        }
        Some(stat) if stat.start != group.start_ticks => {
            (TreeLivenessStatus::IdentityMismatch, Vec::new())
        }
        Some(stat) if stat.pgid != group.root_pid => (TreeLivenessStatus::Unconfirmed, Vec::new()),
        Some(_)
            if let Some(scope) = verified_scope(&group)
                && let Ok(populated) = crate::kill_tree::cgroup_populated(&scope) =>
        {
            let status = if populated {
                TreeLivenessStatus::AliveMatch
            } else {
                TreeLivenessStatus::Dead
            };
            (status, scope_evidence(&request.tree))
        }
        Some(_) => {
            let Ok(scan) = scan_pgid(group.root_pid, group.start_ticks, end) else {
                return (TreeLivenessStatus::Unconfirmed, Vec::new());
            };
            if !scan.live_foreign.is_empty() {
                return (TreeLivenessStatus::Unconfirmed, Vec::new());
            }
            let status = if scan.live_matching.is_empty() {
                TreeLivenessStatus::Dead
            } else {
                TreeLivenessStatus::AliveMatch
            };
            (status, scope_evidence(&request.tree))
        }
    }
}

/// The scope cgroup the verified root runs in, when it is one of
/// ours: the path comes from the root's own cgroup file, its name is
/// one this product makes, and the root still lives in it under its
/// recorded start. That binds the scope's name to the recorded start.
fn verified_scope(group: &VerifiedGroup) -> Option<std::path::PathBuf> {
    let mine = super::native::self_cgroup_line();
    let scope = super::native::scope_cgroup_for_pid(group.root_pid, &mine)?;
    let unit = scope.file_name()?.to_str()?.strip_suffix(".scope")?;
    if !crate::scope_unit::is_own_unit(unit) {
        return None;
    }
    match read_stat(group.root_pid) {
        Ok(Some(stat)) if stat.start == group.start_ticks => {}
        _ => return None,
    }
    match super::native::scope_cgroup_for_pid(group.root_pid, &mine) {
        Some(now) if now == scope => Some(scope),
        _ => None,
    }
}

/// A proof from the scope's counter still looks at the group: a member
/// outside the scope is named for a person, never fed back.
fn see_group_empty(
    root: u32,
    root_start: u64,
    verdict: crate::kill_tree::TreeEndVerdict,
) -> crate::kill_tree::TreeEndVerdict {
    use crate::kill_tree::TreeEndVerdict;
    if verdict != TreeEndVerdict::ProvenEmpty {
        return verdict;
    }
    match crate::kill_tree::recorded_stray_members(root, root_start) {
        Ok(left) if left.is_empty() => verdict,
        Ok(left) => TreeEndVerdict::Unconfirmed(left),
        Err(reason) => TreeEndVerdict::NotProvable(reason),
    }
}

/// Map the tree end onto the close result. Survivors are named by
/// number; nothing unproven is ever reported dead.
fn apply_verdict(
    result: &mut TreeCloseResult,
    scope_ref: &str,
    mode: crate::kill_tree::TreeEndMode,
    verdict: crate::kill_tree::TreeEndVerdict,
) {
    use crate::kill_tree::{TreeEndMode, TreeEndVerdict};
    match verdict {
        TreeEndVerdict::ProvenEmpty => {
            result.status = TreeCloseStatus::VerifiedDead;
            result.verified_scopes = vec![scope_ref.to_owned()];
            result.unconfirmed_scopes.clear();
            result.signal = match mode {
                TreeEndMode::Kill => Some("SIGKILL".into()),
                TreeEndMode::Drain => Some("SIGTERM".into()),
            };
        }
        TreeEndVerdict::StillAlive(alive) => {
            result.status = TreeCloseStatus::CleanupUnconfirmed;
            result.unconfirmed_scopes = vec![scope_ref.to_owned()];
            result
                .unconfirmed_scopes
                .extend(alive.keys().map(|pid| format!("pid:{pid}")));
        }
        TreeEndVerdict::Unconfirmed(names) => {
            result.status = TreeCloseStatus::CleanupUnconfirmed;
            result.unconfirmed_scopes = vec![scope_ref.to_owned()];
            result
                .unconfirmed_scopes
                .extend(names.keys().map(|pid| format!("pid:{pid}")));
        }
        TreeEndVerdict::NotProvable(_) => {
            result.status = TreeCloseStatus::CleanupUnconfirmed;
            result.unconfirmed_scopes = vec![scope_ref.to_owned()];
        }
    }
}

pub(super) fn close_tree(request: &TreeCloseRequest, end: Instant) -> TreeCloseResult {
    let mut result = TreeCloseResult {
        interface_revision: request.interface_revision.clone(),
        schema_version: request.schema_version,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: request.reason_code.clone(),
        status: TreeCloseStatus::CleanupUnconfirmed,
        tree_id: request.tree.tree_id.clone(),
        verified_scopes: vec![],
        unconfirmed_scopes: vec![request.tree.supervision_ref.clone()],
        exit_code: None,
        signal: None,
        pending_operation_id: None,
    };
    if request.scope != request.tree.scope {
        result.status = TreeCloseStatus::Refused;
        return result;
    }
    if Instant::now() >= end {
        return result;
    }
    let Some(group) = parse_verified_group(&request.tree) else {
        return result;
    };
    let Ok(boot) = current_boot_id() else {
        return result;
    };
    if !boot.eq_ignore_ascii_case(&group.boot) {
        if is_valid_boot_uuid(&boot) && is_valid_boot_uuid(&group.boot) {
            result.status = TreeCloseStatus::AlreadyGone;
            result.verified_scopes = vec![request.tree.supervision_ref.clone()];
            result.unconfirmed_scopes.clear();
        }
        return result;
    }
    let root = match read_stat(group.root_pid) {
        Ok(stat) => stat,
        Err(_) => return result,
    };
    match root {
        None => {
            let Ok(scan) = scan_pgid(group.root_pid, group.start_ticks, end) else {
                return result;
            };
            let Ok(exists) = pgid_exists(group.root_pid) else {
                return result;
            };
            if scan.live_matching.is_empty() && scan.live_foreign.is_empty() && !exists {
                result.status = TreeCloseStatus::AlreadyGone;
                result.verified_scopes = vec![request.tree.supervision_ref.clone()];
                result.unconfirmed_scopes.clear();
            }
            // The root is already gone: its group number may belong to
            // somebody else, so what is left there is listed and NAMED
            // (`pid:N`), never ended. Only members born no earlier than
            // the recorded root count as strays; older holders are
            // strangers from a recycled number and stay unnamed.
            for (pid, _) in &scan.live_matching {
                result.unconfirmed_scopes.push(format!("pid:{pid}"));
            }
            return result;
        }
        Some(stat) if stat.start != group.start_ticks => {
            result.status = TreeCloseStatus::Refused;
            return result;
        }
        Some(stat) if stat.pgid != group.root_pid => return result,
        Some(_) => {}
    }

    if !proc_owned_by_current_user(group.root_pid) {
        return result;
    }
    let Some(pgid) = pgid_handle(group.root_pid) else {
        return result;
    };
    if crate::group_look::group_of(0).is_ok_and(|own| own == pgid.as_raw_nonzero().get()) {
        return result;
    }
    // Recorded trees are never ended by group: the number may already
    // belong to someone else, and no wait handle pins it. A root that
    // left since the check above ends nothing: signalling the bare
    // group after the leader left could hit a recycled group.
    let Some(pinned) = crate::proc_ref::ProcRef::from_live_entry(group.root_pid, group.start_ticks)
    else {
        return result;
    };
    if Instant::now() >= end {
        return result;
    }
    // With a scope of its own the tree ends through cgroup.kill of
    // exactly that scope; without one, one process at a time, each
    // re-verified before its signal. Drain asks first (SIGTERM, one
    // process at a time), waits, and then ends what is left.
    let scope = verified_scope(&group);
    let end_in = |mode, until, asked: &crate::kill_tree::CompleteTreeMembers| match &scope {
        Some(scope) => see_group_empty(
            group.root_pid,
            group.start_ticks,
            crate::kill_tree::end_recorded_cgroup(&pinned, scope, mode, until),
        ),
        None => crate::kill_tree::end_recorded_tree_from(&pinned, mode, until, asked),
    };
    use crate::kill_tree::{TreeEndMode, TreeEndVerdict};
    let (mode, verdict) = if matches!(request.mode, TreeCloseMode::Drain) {
        let asked = crate::kill_tree::ask_recorded_tree(&pinned);
        // At most half of what is left, so that the end has its time too.
        let now = Instant::now();
        let grace = crate::process_group::drain_grace().min(end.saturating_duration_since(now) / 2);
        match end_in(TreeEndMode::Drain, now + grace, &asked) {
            TreeEndVerdict::StillAlive(_) => {
                (TreeEndMode::Kill, end_in(TreeEndMode::Kill, end, &asked))
            }
            verdict => (TreeEndMode::Drain, verdict),
        }
    } else {
        let none = crate::kill_tree::CompleteTreeMembers::default();
        (TreeEndMode::Kill, end_in(TreeEndMode::Kill, end, &none))
    };
    apply_verdict(&mut result, &request.tree.supervision_ref, mode, verdict);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::time::Duration;
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    use wefton_execution_ports::process::ProcessPort;

    fn sleeper_group() -> (crate::reap::Waited, ProcessTreeIdentity) {
        let child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .map(crate::reap::Waited::of_new)
            .unwrap();
        let pid = child.id_for_words();
        let tree = crate::tree_supervision::identity::identity(
            &current_boot_id().unwrap(),
            pid,
            &read_stat(pid).unwrap().unwrap().start.to_string(),
            0,
            1,
            SystemTime::now(),
        );
        (child, tree)
    }

    #[test]
    fn a_scope_proof_still_looks_at_the_group() {
        use std::io::BufRead as _;
        let mut root = std::process::Command::new("/bin/sh")
            .args(["-c", "sleep 5 >/dev/null 2>&1 & echo $!; read go"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .process_group(0)
            .spawn()
            .map(crate::reap::Waited::of_new)
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(root.take_stdout().unwrap())
            .read_line(&mut line)
            .unwrap();
        let member: u32 = line.trim().parse().unwrap();
        let start = read_stat(root.id_for_words()).unwrap().unwrap().start;
        let verdict = see_group_empty(
            root.id_for_words(),
            start,
            crate::kill_tree::TreeEndVerdict::ProvenEmpty,
        );
        drop(root.take_stdin());
        let _ = root.wait();
        assert!(
            matches!(&verdict, crate::kill_tree::TreeEndVerdict::Unconfirmed(left) if left.contains_key(&member)),
            "{verdict:?}"
        );
    }

    #[test]
    fn a_busy_unrelated_tree_does_not_block_an_external_one() {
        let (held_child, held) = sleeper_group();
        let held_pid = held_child.id_for_words();
        let end = Instant::now() + Duration::from_secs(5);
        super::super::retain_tree(held.clone(), held_child, None, end, Instant::now)
            .expect("retain");
        let slot = super::super::lookup(&held).expect("retained");
        let busy = slot.lock().unwrap();
        let (mut child, tree) = sleeper_group();
        let supervisor = crate::tree_supervision::native_tree_supervisor(false);
        let deadline = PlatformDeadline {
            operation_id: "close".into(),
            phase: "close".into(),
            remaining_ms: 3_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Verified,
        };
        let live = supervisor.check_fresh_identity(&TreeLivenessRequest {
            interface_revision: tree.interface_revision.clone(),
            schema_version: tree.schema_version,
            request_id: "live".into(),
            scope: tree.scope.clone(),
            reason_code: "stop".into(),
            tree: tree.clone(),
            fresh: true,
            deadline: deadline.clone(),
        });
        let closed = supervisor.close_tree(&TreeCloseRequest {
            interface_revision: tree.interface_revision.clone(),
            schema_version: tree.schema_version,
            request_id: "close".into(),
            scope: tree.scope.clone(),
            reason_code: "stop".into(),
            tree: tree.clone(),
            mode: TreeCloseMode::Cancel,
            reason: "stop".into(),
            deadline,
            cancel_ref: String::new(),
        });
        child.kill().ok();
        child.wait().unwrap();
        drop(busy);
        super::super::owned().lock().unwrap().remove(&held.tree_id);
        let mut held_child = slot.lock().unwrap();
        held_child.1.kill().unwrap();
        held_child.1.wait().unwrap();
        assert_ne!(held_pid, tree.root_pid);
        assert_eq!(live.unwrap().status, TreeLivenessStatus::AliveMatch);
        assert_eq!(closed.unwrap().status, TreeCloseStatus::VerifiedDead);
    }
}
