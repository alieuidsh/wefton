//! Linux process-tree verification for bounded execution.
//!
//! The process-group kill covers only the original PGID: a descendant that
//! calls `setpgid` (or `setsid`) leaves the group while staying a descendant
//! of the launched root. A bare group check would then report verified death
//! with a live helper. This module enumerates the live process tree and
//! cleans up stragglers so `VerifiedDead` covers every launched descendant.
//!
//! The walk is anchored by process-group membership, not by parent links
//! alone: when the root exits, its living children are reparented at once,
//! so a pure parent walk from a dead root misses them. Group membership
//! survives reparenting, and only an explicit `setpgid`/`setsid` changes it,
//! which is exactly the escape the walk then follows. Descendants whose
//! whole anchor chain died (and were reparented away) before the snapshot,
//! and descendants born after it, are not covered.
//!
//! Identity is a snapshot row: (pid, start time, group, session),
//! never a bare number. The root arrives pinned at spawn; every stray is
//! sighted at scan time and adopted signallable at each signal, which
//! re-verifies right before sending. Rows are held instead of pins so a
//! large tree never fills the descriptor table. A missing or recycled
//! root yields an empty list, never a walk from the bare number; a
//! zombie root (same start, number held) still anchors the walk through
//! its true group. An unreadable table is an error, never empty.
//! The pure [`plan_tree`] core lists what would be adopted from one
//! snapshot without signalling anything; it is what the refusal tests
//! exercise.

use crate::proc_ref::{Membership, ProcRef, Signallable, StartProof};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

/// A process and its relationships, read from `/proc`.
struct ProcEntry {
    ppid: u32,
    pgid: u32,
    session: u32,
    starttime: u64,
    live: bool,
}

fn read_entry(pid: u32) -> std::io::Result<Option<ProcEntry>> {
    use std::io::{Error, ErrorKind};
    let raw = match std::fs::read(format!("/proc/{pid}/stat")) {
        Ok(raw) => raw,
        Err(error)
            if error.kind() == ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let end = raw
        .iter()
        .rposition(|&b| b == b')')
        .ok_or_else(|| Error::new(ErrorKind::InvalidData, "stat"))?;
    let rest = std::str::from_utf8(&raw[end + 1..])
        .map_err(|_| Error::new(ErrorKind::InvalidData, "stat"))?;
    let mut fields = rest.split_whitespace();
    let invalid = || Error::new(ErrorKind::InvalidData, "stat");
    let state = fields.next().ok_or_else(invalid)?;
    let ppid: u32 = fields
        .next()
        .ok_or_else(invalid)?
        .parse()
        .map_err(|_| invalid())?;
    // A task being released shows -1 here: it belongs to no group.
    let pgid = fields
        .next()
        .ok_or_else(invalid)?
        .parse::<i64>()
        .map(|raw| u32::try_from(raw).unwrap_or(0))
        .map_err(|_| invalid())?;
    // A task being released shows -1 here too: it belongs to no session.
    let session: u32 = fields
        .next()
        .ok_or_else(invalid)?
        .parse::<i64>()
        .map(|raw| u32::try_from(raw).unwrap_or(0))
        .map_err(|_| invalid())?;
    // Fields after session: tty tpgid flags minflt cminflt majflt
    // cmajflt utime stime cutime cstime priority nice num_threads
    // itrealvalue starttime.
    let num_threads: u32 = fields
        .nth(13)
        .ok_or_else(invalid)?
        .parse()
        .map_err(|_| invalid())?;
    let starttime: u64 = fields
        .nth(1)
        .ok_or_else(invalid)?
        .parse()
        .map_err(|_| invalid())?;
    Ok(Some(ProcEntry {
        ppid,
        pgid,
        session,
        starttime,
        // A leader that left via pthread_exit shows Z or X while its
        // worker threads still run: the process is alive, as the tree-end
        // scan already rules. Counting it dead would drop the stray.
        live: (state != "Z" && state != "X") || num_threads > 1,
    }))
}

/// One row of a process-table snapshot for [`plan_tree`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PlanEntry {
    pub(crate) ppid: u32,
    pub(crate) pgid: u32,
    pub(crate) session: u32,
    pub(crate) start: u64,
    pub(crate) live: bool,
}

/// The pure core of [`live_tree`]: which (pid, start) pairs would be adopted
/// as strays from one snapshot, without signalling anything.
///
/// Empty when the root is missing from the table (unreadable or gone),
/// recycled under a new start, or refused (0, 1, us, our parent chain).
/// A dead-but-matching root (a zombie whose number is still held) still
/// anchors the walk through its true group: its row is trustworthy while
/// unreaped, and only live members are ever adopted from it. The group
/// anchors only when the root still leads it and it is not our own;
/// members of that group are adopted whatever their current parent is,
/// since the reparenting that follows the root's death lands them on
/// init or on a supervising ancestor. Outside the group, ourselves, our
/// parents and their other children are never expanded nor listed,
/// filtered before the push, not after. Every listed pair pins the
/// holder the snapshot shows, never a stale start.
pub(crate) fn plan_tree(
    root_pid: u32,
    root_start: u64,
    self_pid: u32,
    own_pgid: u32,
    ancestors: &HashSet<u32>,
    table: &BTreeMap<u32, PlanEntry>,
) -> Vec<(u32, u64)> {
    if root_pid <= 1 || root_pid == self_pid || ancestors.contains(&root_pid) {
        return Vec::new();
    }
    let Some(root_entry) = table.get(&root_pid) else {
        return Vec::new();
    };
    if root_entry.start != root_start {
        return Vec::new();
    }
    let root_pgid = root_entry.pgid;
    // A root that left its group (ours included) lends no anchor: the
    // walk then follows parent links from the root alone.
    let anchor_group = root_pgid == root_pid && root_pgid != own_pgid;
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut group: Vec<u32> = Vec::new();
    for (&pid, entry) in table.iter() {
        children.entry(entry.ppid).or_default().push(pid);
        if anchor_group && entry.pgid == root_pgid {
            group.push(pid);
        }
    }
    let refused = |pid: u32| pid <= 1 || pid == self_pid || ancestors.contains(&pid);
    let sheltered = |pid: u32| {
        table
            .get(&pid)
            .is_some_and(|entry| ancestors.contains(&entry.ppid))
    };
    let blocked = |pid: u32| pid == root_pid || refused(pid) || sheltered(pid);
    let mut strays = Vec::new();
    let mut stack = vec![root_pid];
    // Group seeds pass the group gate plus `refused`, never `sheltered`:
    // when the root dies its living children are reparented at once to
    // init or to a supervising ancestor's subreaper, so a current parent
    // among our ancestors is the expected shape of our own strays, not
    // proof of a sibling. The group itself (fresh from our spawn, never
    // our own) is their proof of ownership, and the group signal covers
    // every member anyway: dropping one here spares nothing and only
    // blinds the walk to its setsid children (a false VerifiedDead).
    // Live seeds are adopted outright, not just expanded: the cleanup
    // freezes the known tree before it kills, and a member it never
    // lists could still fork between the snapshot and the group signal.
    // The root itself stays out: the group machinery owns it.
    for seed in group {
        if seed == root_pid || refused(seed) {
            continue;
        }
        if let Some(entry) = table.get(&seed)
            && entry.live
        {
            stack.push(seed);
            strays.push((seed, entry.start));
        }
    }
    while let Some(pid) = stack.pop() {
        if let Some(members) = children.remove(&pid) {
            for member in members {
                if blocked(member) {
                    continue;
                }
                if let Some(entry) = table.get(&member)
                    && entry.live
                {
                    strays.push((member, entry.start));
                }
                stack.push(member);
            }
        }
    }
    strays.sort_unstable();
    strays.dedup();
    strays
}

/// Read one row, telling gone from unreadable: a row that errors but
/// whose directory already vanished raced an exit, not a blind view.
fn read_entry_present(pid: u32) -> std::io::Result<Option<ProcEntry>> {
    match read_entry(pid) {
        Ok(entry) => Ok(entry),
        Err(error) => match std::fs::metadata(format!("/proc/{pid}")) {
            Err(gone)
                if gone.kind() == std::io::ErrorKind::NotFound
                    || gone.raw_os_error() == Some(libc::ESRCH) =>
            {
                Ok(None)
            }
            _ => Err(error),
        },
    }
}

/// Our own process group, from our own stat row. `None` when it
/// cannot be read: the view is blind even to ourselves.
pub(crate) fn own_pgid() -> Option<u32> {
    let raw = std::fs::read("/proc/self/stat").ok()?;
    let end = raw.iter().rposition(|&byte| byte == b')')?;
    let rest = std::str::from_utf8(&raw[end + 1..]).ok()?;
    rest.split_whitespace().nth(2)?.parse().ok()
}

/// One full process-table snapshot. Any unreadable row is an error
/// naming it: nothing may be proven from a blind view.
fn scan_table() -> Result<BTreeMap<u32, PlanEntry>, String> {
    let mut table: BTreeMap<u32, PlanEntry> = BTreeMap::new();
    let mut unreadable = Vec::new();
    let entries = match std::fs::read_dir("/proc") {
        Ok(entries) => entries,
        Err(error) => return Err(format!("cannot list /proc: {error}")),
    };
    for pid in entries.filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok()) {
        match read_entry_present(pid) {
            Ok(Some(entry)) => {
                table.insert(
                    pid,
                    PlanEntry {
                        ppid: entry.ppid,
                        pgid: entry.pgid,
                        session: entry.session,
                        start: entry.starttime,
                        live: entry.live,
                    },
                );
            }
            Ok(None) => {}
            Err(_) => unreadable.push(pid),
        }
    }
    if !unreadable.is_empty() {
        unreadable.sort_unstable();
        let names: Vec<String> = unreadable.iter().map(|pid| format!("pid:{pid}")).collect();
        return Err(format!("unreadable: {}", names.join(" ")));
    }
    Ok(table)
}

/// The process group of `pid`; 0 for a kernel thread. `None` leaves the
/// reason in `errno`. rustix refuses the 0, so the call is made directly.
#[allow(unsafe_code)]
fn group_of(pid: u32) -> Option<libc::pid_t> {
    let pid = libc::pid_t::try_from(pid).ok()?;
    // SAFETY: getpgid takes a number and returns one; it touches no memory.
    let group = unsafe { libc::getpgid(pid) };
    (group >= 0).then_some(group)
}

/// Whether the full table could only give an empty answer for `root`: its
/// number is free or someone else's, or it is a zombie that is alone in its
/// group. The children of a zombie were reparented when it exited, so only
/// its group leads anywhere. This runs after every bounded command, and
/// asking the kernel for the group of each process costs a small part of
/// opening its row. Whatever cannot be asked is left to the full table.
fn nothing_to_follow(root: &ProcRef) -> bool {
    match read_entry(root.pid()) {
        Ok(None) => return true,
        Ok(Some(entry)) if entry.starttime != root.start() => return true,
        Ok(Some(entry)) if !entry.live => {}
        _ => return false,
    }
    let Some(own) = group_of(root.pid()).filter(|group| *group > 0) else {
        return false;
    };
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries {
        let Ok(entry) = entry else { return false };
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == root.pid() {
            continue;
        }
        match group_of(pid) {
            Some(other) if other != own => {}
            None if std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) => {}
            _ => return false,
        }
    }
    true
}

/// One stray to end: the snapshot row it was sighted under. Adopted
/// signallable at each signal instead of held pinned, so ending a large
/// tree never fills the descriptor table with pins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Stray {
    pid: u32,
    start: u64,
    pgid: u32,
    session: u32,
}

impl Stray {
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    fn start(&self) -> u64 {
        self.start
    }

    /// Adopt the row through the one constructor: whatever proves
    /// nothing anymore (died, recycled, refused) is dropped.
    fn adopt(&self) -> Option<Signallable> {
        Signallable::adopt(
            self.pid,
            &Membership {
                pgid: self.pgid,
                session: self.session,
                start: StartProof::Seen(self.start),
            },
            None,
        )
    }
}

/// Every live process in the root's process group plus every live descendant
/// reachable from one of them, excluding `root` itself, as the snapshot
/// rows to adopt at each signal. The root is owned by the group
/// machinery; this reports the stragglers that machinery cannot see:
/// group members the kill is already handling, and escapees reachable
/// through them.
///
/// The root must match its pinned start: a missing or recycled root
/// yields an empty list, never a walk from the bare number. A zombie
/// root (same start, number still held) still anchors the walk through
/// its true group. An unreadable table is an error naming it.
pub(crate) fn live_tree(root: &ProcRef) -> Result<Vec<Stray>, String> {
    let self_pid = std::process::id();
    let Some(own_pgid) = own_pgid() else {
        return Err("own group unreadable".to_owned());
    };
    let Some(ancestors) = crate::proc_ref::platform::self_ancestor_set() else {
        return Err("parent chain unreadable".to_owned());
    };
    if nothing_to_follow(root) {
        return Ok(Vec::new());
    }
    let table = scan_table()?;
    let planned = plan_tree(
        root.pid(),
        root.start(),
        self_pid,
        own_pgid,
        &ancestors,
        &table,
    );
    let mut out = Vec::new();
    for (pid, start) in planned {
        let Some(row) = table.get(&pid) else {
            continue;
        };
        out.push(Stray {
            pid,
            start,
            pgid: row.pgid,
            session: row.session,
        });
    }
    Ok(out)
}

/// Whether the sighted target is gone from the table entirely (reaped):
/// a zombie still shows, and a recycled number is someone else's. The
/// confirmation waits for this, not just for death, so a proven-empty
/// tree shows nothing to whoever looks next. Transient reads keep
/// waiting instead of failing.
fn vanished(target: &Stray) -> bool {
    match std::fs::read(format!("/proc/{}/stat", target.pid())) {
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                || error.raw_os_error() == Some(libc::ESRCH) =>
        {
            true
        }
        Ok(bytes) => match crate::pid_signal::stat_ids_bytes(&bytes) {
            Some((_, start)) => start != target.start(),
            None => false,
        },
        Err(_) => false,
    }
}

fn reap_tree(strays: &[Stray]) {
    for stray in strays {
        if let Some(target) = stray.adopt() {
            target.signal(rustix::process::Signal::KILL);
        }
    }
}

fn stop_tree(strays: &[Stray]) {
    for stray in strays {
        if let Some(target) = stray.adopt() {
            target.signal(rustix::process::Signal::STOP);
        }
    }
}

/// Every live child of a known stray, as the snapshot rows to adopt at
/// each signal. Only parents that still show under their sighted start
/// seed the match: a recycled number must not adopt its new holder's
/// children. A stopped parent stays in place, so its children keep
/// pointing at it while the scan runs. An unreadable table is an error
/// naming it.
fn children_of(parents: &[Stray]) -> Result<Vec<Stray>, String> {
    if parents.is_empty() {
        return Ok(Vec::new());
    }
    let table = scan_table()?;
    let live: HashSet<u32> = parents
        .iter()
        .filter(|parent| {
            table
                .get(&parent.pid)
                .is_some_and(|row| row.live && row.start == parent.start)
        })
        .map(Stray::pid)
        .collect();
    if live.is_empty() {
        return Ok(Vec::new());
    }
    let mut found = Vec::new();
    for (&pid, entry) in table.iter() {
        if entry.live && live.contains(&entry.ppid) {
            found.push(Stray {
                pid,
                start: entry.start,
                pgid: entry.pgid,
                session: entry.session,
            });
        }
    }
    found.sort_by_key(|stray| (stray.pid, stray.start));
    found.dedup();
    Ok(found)
}

/// Name the survivors for the caller: what cannot be proved stays alive
/// and is named to the person.
fn still_present(known: &[Stray]) -> String {
    let mut pids: Vec<u32> = known.iter().map(Stray::pid).collect();
    pids.sort_unstable();
    pids.dedup();
    let names: Vec<String> = pids.iter().map(|pid| format!("pid:{pid}")).collect();
    format!("still present: {}", names.join(" "))
}

/// Stop the known strays, adopt any child born under them since the
/// snapshot, and only then kill: a stopped tree cannot fork, so the
/// round that finds nothing new can kill everything it knows. Repeats
/// until a confirmation scan finds nothing left. `Ok` only when every
/// known target vanished from the table before `end` and the last scan
/// finds nothing; otherwise the error names what is still present or
/// what could not be read.
pub(crate) fn cleanup_tree(root: &ProcRef, strays: &[Stray], end: Instant) -> Result<(), String> {
    let mut known: Vec<Stray> = strays.to_vec();
    loop {
        if known.is_empty() {
            known = live_tree(root)?;
            if known.is_empty() {
                return Ok(());
            }
        }
        if Instant::now() >= end {
            reap_tree(&known);
            return Err(still_present(&known));
        }
        stop_tree(&known);
        let mut fresh = live_tree(root)?;
        fresh.extend(children_of(&known)?);
        fresh.sort_unstable();
        fresh.dedup();
        let new: Vec<Stray> = fresh
            .into_iter()
            .filter(|entry| !known.contains(entry))
            .collect();
        if !new.is_empty() {
            known.extend(new);
            continue;
        }
        reap_tree(&known);
        loop {
            if known.iter().all(vanished) {
                break;
            }
            if Instant::now() >= end {
                return Err(still_present(&known));
            }
            std::thread::sleep(
                end.saturating_duration_since(Instant::now())
                    .min(std::time::Duration::from_millis(10)),
            );
        }
        let mut again = live_tree(root)?;
        again.extend(children_of(&known)?);
        again.sort_unstable();
        again.dedup();
        if again.is_empty() {
            return Ok(());
        }
        known = again;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    fn entry(ppid: u32, pgid: u32, start: u64, live: bool) -> PlanEntry {
        PlanEntry {
            ppid,
            pgid,
            session: 0,
            start,
            live,
        }
    }

    #[test]
    fn plan_root_zero_or_one_is_empty() {
        // A walk from 0 must adopt nothing, however the table looks
        // (kernel threads carry pgid 0).
        let mut table = BTreeMap::new();
        table.insert(0, entry(0, 0, 7, true));
        table.insert(1, entry(0, 0, 3, true));
        table.insert(2, entry(0, 0, 5, true));
        table.insert(120, entry(2, 0, 9, true));
        let ancestors = HashSet::from([11]);
        assert_eq!(plan_tree(0, 7, 4000, 4000, &ancestors, &table), Vec::new());
        assert_eq!(plan_tree(1, 3, 4000, 4000, &ancestors, &table), Vec::new());
    }

    #[test]
    fn plan_missing_or_recycled_root_is_empty() {
        let mut table = BTreeMap::new();
        table.insert(100, entry(11, 100, 50, true));
        table.insert(101, entry(100, 100, 51, true));
        let ancestors = HashSet::from([11]);
        // Missing from the table (unreadable or gone).
        assert_eq!(
            plan_tree(999, 50, 4000, 4000, &ancestors, &table),
            Vec::new()
        );
        // Recycled under a new start, live row or dead row alike.
        assert_eq!(
            plan_tree(100, 49, 4000, 4000, &ancestors, &table),
            Vec::new()
        );
        table.insert(100, entry(11, 100, 49, false));
        assert_eq!(
            plan_tree(100, 50, 4000, 4000, &ancestors, &table),
            Vec::new()
        );
    }

    #[test]
    fn plan_dead_matching_root_still_anchors_its_group() {
        // A zombie root (same start, number held) anchors the walk
        // through its true group: the middle is adopted, and through it
        // the escapee.
        let mut table = BTreeMap::new();
        table.insert(100, entry(11, 100, 50, false));
        table.insert(101, entry(100, 100, 51, true));
        table.insert(102, entry(101, 102, 52, true));
        let ancestors = HashSet::new();
        assert_eq!(
            plan_tree(100, 50, 4000, 4000, &ancestors, &table),
            vec![(101, 51), (102, 52)]
        );
    }

    #[test]
    fn plan_adopts_group_and_escapees_but_never_the_refused() {
        // Root 100 (pgid 100): group child 101, setsid escapee 102 with a
        // grandchild 103, a dead branch 104, a stranger 200, and rows for
        // us (4000) and our parent (11) grafted as children: they must
        // never be listed even when reachable.
        let mut table = BTreeMap::new();
        table.insert(100, entry(11, 100, 50, true));
        table.insert(101, entry(100, 100, 51, true));
        table.insert(102, entry(100, 102, 52, true));
        table.insert(103, entry(102, 102, 53, true));
        table.insert(104, entry(100, 100, 54, false));
        table.insert(200, entry(1, 200, 60, true));
        table.insert(11, entry(1, 11, 40, true));
        table.insert(4000, entry(100, 100, 70, true));
        let ancestors = HashSet::from([11]);
        let planned = plan_tree(100, 50, 4000, 4000, &ancestors, &table);
        assert_eq!(planned, vec![(101, 51), (102, 52), (103, 53)]);
    }

    #[test]
    fn plan_root_outside_own_group_lists_nothing() {
        // The root joined our group (pgid 4000, not its own 100):
        // neither our group nor our unrelated child may be adopted
        // through it.
        let mut table = BTreeMap::new();
        table.insert(4000, entry(11, 4000, 10, true));
        table.insert(4001, entry(4000, 4001, 11, true));
        table.insert(100, entry(4000, 4000, 50, true));
        table.insert(11, entry(1, 11, 5, true));
        let ancestors = HashSet::from([11]);
        assert_eq!(
            plan_tree(100, 50, 4000, 4000, &ancestors, &table),
            Vec::new()
        );
    }

    #[test]
    fn plan_root_in_sibling_group_lists_only_parent_linked_children() {
        // The root joined a sibling's group (pgid 500: neither its own
        // 100 nor ours 4000), so the group lends no anchor: a fellow
        // member of that group is never adopted, and only the root's own
        // parent-linked child is listed. Without the
        // `root_pgid == root_pid` guard the sibling's group would be
        // adopted through the root.
        let mut table = BTreeMap::new();
        table.insert(4000, entry(11, 4000, 10, true));
        table.insert(11, entry(1, 11, 5, true));
        table.insert(500, entry(11, 500, 60, true));
        table.insert(100, entry(11, 500, 50, true));
        table.insert(101, entry(100, 500, 51, true));
        table.insert(102, entry(500, 500, 52, true));
        let ancestors = HashSet::from([11]);
        assert_eq!(
            plan_tree(100, 50, 4000, 4000, &ancestors, &table),
            vec![(101, 51)]
        );
    }

    #[test]
    fn plan_lists_group_members_reparented_to_an_ancestor() {
        // The supervised-host shape: the root died, its middle child was
        // reparented to our ancestor's subreaper (ppid 11), and the
        // setsid helper sits under the middle. Group membership is the
        // proof of ownership here, not the current parent: dropping the
        // middle would blind the walk to the helper (a false
        // VerifiedDead), while the group signal covers the middle
        // anyway.
        let mut table = BTreeMap::new();
        table.insert(100, entry(11, 100, 50, false));
        table.insert(101, entry(11, 100, 51, true));
        table.insert(102, entry(101, 102, 52, true));
        table.insert(11, entry(1, 11, 5, true));
        let ancestors = HashSet::from([11]);
        assert_eq!(
            plan_tree(100, 50, 4000, 4000, &ancestors, &table),
            vec![(101, 51), (102, 52)]
        );
    }

    #[test]
    fn plan_never_lists_siblings_outside_the_root_group() {
        // A sibling (our parent's other child) in our own group is
        // neither expanded nor listed, nor is its child: the walk only
        // ever adopts members of the root's group and their descendants.
        let mut table = BTreeMap::new();
        table.insert(100, entry(11, 100, 50, true));
        table.insert(101, entry(100, 100, 51, true));
        table.insert(4001, entry(11, 4000, 52, true));
        table.insert(4002, entry(4001, 4002, 53, true));
        table.insert(11, entry(1, 11, 5, true));
        let ancestors = HashSet::from([11]);
        assert_eq!(
            plan_tree(100, 50, 4000, 4000, &ancestors, &table),
            vec![(101, 51)]
        );
    }

    #[test]
    fn plan_pins_the_shown_holder_never_a_stale_start() {
        // The number was recycled: the table shows the new holder's start,
        // and that pin is what would be signalled (and re-verified).
        let mut table = BTreeMap::new();
        table.insert(100, entry(11, 100, 50, true));
        table.insert(101, entry(100, 100, 77, true));
        let ancestors = HashSet::new();
        assert_eq!(
            plan_tree(100, 50, 4000, 4000, &ancestors, &table),
            vec![(101, 77)]
        );
    }

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(tag: &str) -> Self {
            // Inside the pid namespace the host TMPDIR is a read-only
            // bind: scratch there lives on the namespace's own /tmp.
            let base = if std::env::var_os(PIDNS_ENV).is_some() {
                PathBuf::from("/tmp")
            } else {
                std::env::temp_dir()
            };
            let dir = base.join(format!(
                "wefton-desc-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn wait_for(mut check: impl FnMut() -> bool, what: &str) {
        for _ in 0..500 {
            if check() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("never happened: {what}");
    }

    /// Compile the leader-gone helper: the main thread leaves via
    /// `pthread_exit` while one worker thread keeps sleeping, so the
    /// process shows state `Z` with live threads.
    fn compile_pthread_exit_helper(dir: &std::path::Path) -> Option<PathBuf> {
        let source = r#"
#include <pthread.h>
#include <unistd.h>
static void *worker(void *arg) {
    (void)arg;
    for (;;) pause();
    return NULL;
}
int main(void) {
    pthread_t thread;
    if (pthread_create(&thread, NULL, worker, NULL) != 0) return 2;
    pthread_exit(NULL);
    return 0;
}
"#;
        let src = dir.join("pthread_exit.c");
        let helper = dir.join("pthread_exit");
        std::fs::write(&src, source).unwrap();
        for compiler in ["cc", "gcc", "clang"] {
            if Command::new(compiler)
                .arg("-o")
                .arg(&helper)
                .arg(&src)
                .arg("-pthread")
                .status()
                .map(|status| status.success())
                .unwrap_or(false)
            {
                return Some(helper);
            }
        }
        None
    }

    fn spawn_root(script: &str) -> crate::reap::Waited {
        use std::os::unix::process::CommandExt;
        // The root leads its own group, as every bounded child does, so
        // the group anchor cannot pull in this test process's own group.
        Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(crate::reap::Waited::of_new)
            .unwrap()
    }

    fn alive(pid: u32) -> bool {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }

    /// Adopt whatever holds `pid` now and stop it waiting: the confined
    /// fallback for a process that should already be dead. Inside the pid
    /// namespace only our own processes exist.
    fn ensure_dead(pid: u32, what: &str) {
        for _ in 0..500 {
            if !alive(pid) {
                return;
            }
            if let Some(target) = Signallable::adopt_current_holder(pid) {
                target.signal(rustix::process::Signal::KILL);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("confined {what} {pid} survived");
    }

    /// Parent pid-namespace id, set by the outer test on the bwrap child.
    /// The inner test runs only when it is present.
    const PIDNS_ENV: &str = "WEFTON_PIDNS_TEST_PARENT";

    fn pidns_of_self() -> Option<String> {
        std::fs::read_link("/proc/self/ns/pid")
            .ok()
            .map(|link| link.to_string_lossy().into_owned())
    }

    /// A setsid middle forks a sleeper after the snapshot; the cleanup must
    /// adopt and end it. Runs only inside the pid namespace.
    fn scenario_late_fork_adoption() {
        let scratch = Scratch::new("late-fork");
        let marker = scratch.0.join("child.pid");
        // A setsid middle forks a sleeper, records it, then waits. The
        // snapshot holds only the middle; the sleeper is born after it.
        let mut root = spawn_root(&format!(
            "setsid sh -c 'sleep 60 & echo $! > {}; wait' & sleep 60",
            marker.display()
        ));
        let root_ref = ProcRef::from_child(&root).expect("pin the live root");
        let mut strays = Vec::new();
        wait_for(
            || {
                strays = live_tree(&root_ref).expect("readable table in the namespace");
                !strays.is_empty()
            },
            "snapshot holds the middle",
        );
        let mut child_pid = 0u32;
        let mut child_ref = None;
        wait_for(
            || {
                child_pid = std::fs::read_to_string(&marker)
                    .ok()
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(0);
                child_ref = (child_pid != 0 && alive(child_pid))
                    .then(|| Signallable::adopt_current_holder(child_pid))
                    .flatten();
                child_ref.is_some()
            },
            "sleeper is born",
        );
        let done = cleanup_tree(&root_ref, &strays, Instant::now() + Duration::from_secs(10));
        let _ = root.kill();
        let _ = root.wait();
        if alive(child_pid) {
            if let Some(target) = child_ref {
                target.signal(rustix::process::Signal::KILL);
            }
            ensure_dead(child_pid, "sleeper");
        }
        assert!(done.is_ok(), "cleanup did not confirm the tree empty");
        assert!(!alive(child_pid), "sleeper {child_pid} survived cleanup");
    }

    /// A setsid escapee whose leader thread has left still counts as a
    /// live stray. Runs only inside the pid namespace.
    fn scenario_leader_gone_stray() {
        let scratch = Scratch::new("leader-gone");
        let Some(helper) = compile_pthread_exit_helper(&scratch.0) else {
            eprintln!("SKIP leader-gone stray: no C compiler in the namespace");
            return;
        };
        let pid_file = scratch.0.join("escapee.pid");
        // The root holds a setsid escapee whose leader thread has left;
        // its worker thread still runs, so it must count as a live stray.
        let mut root = spawn_root(&format!(
            "setsid {} & echo $! > {}; sleep 60",
            helper.display(),
            pid_file.display()
        ));
        let root_ref = ProcRef::from_child(&root).expect("pin the live root");
        let mut escapee = 0u32;
        wait_for(
            || {
                escapee = std::fs::read_to_string(&pid_file)
                    .ok()
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(0);
                escapee != 0
                    && std::fs::read_to_string(format!("/proc/{escapee}/stat"))
                        .map(|s| {
                            s.rsplit_once(')')
                                .map(|(_, tail)| tail.trim_start().starts_with('Z'))
                                .unwrap_or(false)
                        })
                        .unwrap_or(false)
            },
            "escapee reaches the leader-gone shape",
        );
        let strays = live_tree(&root_ref).expect("readable table in the namespace");
        assert!(
            strays.iter().any(|target| target.pid() == escapee),
            "leader-gone escapee {escapee} missing from strays {strays:?}"
        );
        let done = cleanup_tree(&root_ref, &strays, Instant::now() + Duration::from_secs(10));
        let _ = root.kill();
        let _ = root.wait();
        if alive(escapee) {
            ensure_dead(escapee, "escapee");
        }
        assert!(done.is_ok(), "cleanup did not confirm the tree empty");
        assert!(!alive(escapee), "escapee {escapee} survived cleanup");
    }

    /// One stat parent link, for assertions only.
    fn ppid_of(pid: u32) -> Option<u32> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        stat.rsplit(')')
            .next()?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()
    }

    /// 200 short children that each fork a setsid sleeper and exit at
    /// once, mid-cleanup: nothing left, nobody else hit. Runs only
    /// inside the pid namespace. Plain children, no guards: our group
    /// has no in-namespace number here, so anything reading it faults.
    fn scenario_two_hundred_short_children() {
        use std::os::unix::process::CommandExt as _;
        const MIDDLES: u32 = 200;
        let scratch = Scratch::new("mass-short");
        let dir = scratch.0.clone();
        let go = dir.join("go");
        // A canary outside the tree: our own direct child in its own
        // group. It must survive the cleanup untouched.
        let mut canary_cmd = Command::new("/bin/sleep");
        canary_cmd.arg("300");
        canary_cmd.process_group(0);
        let mut canary = canary_cmd.spawn().expect("spawn canary");
        let canary_pid = canary.id();
        // The root holds 200 middles; each forks a setsid sleeper,
        // records it, then waits for the flag and exits. The root
        // reaps them and exits by itself.
        let mut root = spawn_root(&format!(
            "i=1; while [ $i -le {MIDDLES} ]; do (setsid sleep 60 & echo $! > {}/marker-$i; while [ ! -f {} ]; do sleep 0.5; done) & i=$((i+1)); done; wait",
            dir.display(),
            go.display()
        ));
        let root_pid = root.id_for_words();
        let root_ref = ProcRef::from_child(&root).expect("pin the live root");
        // Wait until every sleeper is born.
        let born_by = Instant::now() + Duration::from_secs(60);
        loop {
            let mut born = 0u32;
            for i in 1..=MIDDLES {
                if let Ok(text) = std::fs::read_to_string(dir.join(format!("marker-{i}")))
                    && text.trim().parse::<u32>().is_ok()
                {
                    born += 1;
                }
            }
            if born == MIDDLES {
                break;
            }
            assert!(
                Instant::now() < born_by,
                "only {born} of {MIDDLES} sleepers born"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        // Snapshot while every middle still lives: every marked
        // sleeper and its middle, plus the middles' transient poll
        // sleeps; neither the root nor the canary among them.
        let strays = live_tree(&root_ref).expect("readable table in the namespace");
        assert!(
            strays.len() >= 400,
            "snapshot holds every middle and sleeper, got {}",
            strays.len()
        );
        let present: HashSet<u32> = strays.iter().map(|target| target.pid()).collect();
        for i in 1..=MIDDLES {
            let text =
                std::fs::read_to_string(dir.join(format!("marker-{i}"))).expect("marker written");
            let sleeper: u32 = text.trim().parse().expect("marker holds a pid");
            assert!(
                present.contains(&sleeper),
                "sleeper {sleeper} missing from the snapshot"
            );
            let middle = ppid_of(sleeper).expect("sleeper row readable");
            assert!(
                present.contains(&middle),
                "middle {middle} missing from the snapshot"
            );
            assert_eq!(ppid_of(middle), Some(root_pid), "middle {middle} parentage");
        }
        assert!(
            !present.contains(&canary_pid),
            "the canary must never be listed as a stray"
        );
        assert!(
            !present.contains(&root_pid),
            "the root must never be listed as a stray"
        );
        // All middles exit at once, mid-cleanup.
        std::fs::write(&go, "go").unwrap();
        let done = cleanup_tree(&root_ref, &strays, Instant::now() + Duration::from_secs(30));
        assert!(
            done.is_ok(),
            "cleanup did not confirm the tree empty: {done:?}"
        );
        // Nothing left: every stray gone from the table, and a fresh
        // scan finds nothing either.
        let gone_by = Instant::now() + Duration::from_secs(10);
        for target in &strays {
            let pid = target.pid();
            while alive(pid) && Instant::now() < gone_by {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(!alive(pid), "stray {pid} survived cleanup");
        }
        let left = live_tree(&root_ref).expect("readable table in the namespace");
        assert!(left.is_empty(), "strays left after cleanup: {left:?}");
        // Nobody else hit: the root reaped its middles and exited by
        // itself, and the canary still runs.
        let status = root.wait().expect("reap the root");
        assert!(
            status.success(),
            "the root must exit by itself, not by signal"
        );
        assert!(
            canary.try_wait().expect("probe the canary").is_none(),
            "the canary must survive the cleanup"
        );
        let _ = canary.kill();
        let _ = canary.wait();
    }

    /// The cheap look says "nothing" exactly where the full table does: for a
    /// root that is gone, recycled or a zombie alone in its group, and never
    /// for a live root or a zombie that left something in its group.
    #[test]
    fn nothing_to_follow_agrees_with_the_full_table() {
        let table = |root: &ProcRef| {
            plan_tree(
                root.pid(),
                root.start(),
                std::process::id(),
                own_pgid().unwrap(),
                &crate::proc_ref::platform::self_ancestor_set().unwrap(),
                &scan_table().unwrap(),
            )
        };
        let exited = |root: &ProcRef| {
            wait_for(
                || read_entry(root.pid()).unwrap().is_some_and(|row| !row.live),
                "the root exits",
            );
        };
        // Each root lives long enough to be pinned, then exits by itself.
        let mut alone = spawn_root("sleep 0.5");
        let pinned = ProcRef::from_child(&alone).expect("pin the root");
        exited(&pinned);
        assert!(nothing_to_follow(&pinned) && table(&pinned).is_empty());
        alone.wait().unwrap();
        assert!(nothing_to_follow(&pinned) && table(&pinned).is_empty());

        let mut left = spawn_root("sleep 3 & sleep 0.5");
        let pinned = ProcRef::from_child(&left).expect("pin the root");
        exited(&pinned);
        assert!(!nothing_to_follow(&pinned), "a stray keeps the full look");
        assert_eq!(table(&pinned).len(), 1);
        assert_eq!(live_tree(&pinned).unwrap().len(), 1);
        wait_for(|| nothing_to_follow(&pinned), "the stray ends by itself");
        assert!(table(&pinned).is_empty());
        left.wait().unwrap();

        let mut living = spawn_root("sleep 2");
        let pinned = ProcRef::from_child(&living).expect("pin the root");
        if read_entry(pinned.pid())
            .unwrap()
            .is_some_and(|row| row.live)
        {
            assert!(
                !nothing_to_follow(&pinned),
                "a live root keeps the full look"
            );
        }
        living.kill().unwrap();
        living.wait().unwrap();
    }

    /// A dead root lists nothing, and the refused numbers pin nothing.
    /// Runs only inside the pid namespace.
    fn scenario_dead_root_and_refusals() {
        use crate::proc_ref::AdoptResult;
        let mut root = spawn_root("sleep 60");
        let pinned = ProcRef::from_child(&root).expect("pin the live root");
        let (pid, start) = (pinned.pid(), pinned.start());
        let _ = root.kill();
        let _ = root.wait();
        assert!(
            live_tree(&pinned)
                .expect("readable table in the namespace")
                .is_empty(),
            "a dead root must list nothing"
        );
        assert_eq!(ProcRef::from_live_entry(pid, start), None);
        for refused in [0, 1, std::process::id()] {
            assert_eq!(
                ProcRef::adopt_current(refused),
                AdoptResult::Refused,
                "pid {refused} must be refused"
            );
        }
    }

    /// The confined half: runs the signalling scenarios. It does nothing
    /// unless the outer test started it inside bwrap (the marker carries
    /// the parent namespace), and it first proves it is in its own pid
    /// namespace. It ends only processes it started.
    #[test]
    fn pidns_cleanup_inner() {
        let Ok(parent_ns) = std::env::var(PIDNS_ENV) else {
            eprintln!(
                "SKIP pidns inner: runs only inside bwrap, via real_iso_cleanup_tree_confined"
            );
            return;
        };
        let own_ns = pidns_of_self().expect("readable pid namespace");
        assert_ne!(
            own_ns, parent_ns,
            "the signalling test must run in its own pid namespace"
        );
        scenario_late_fork_adoption();
        scenario_leader_gone_stray();
        scenario_dead_root_and_refusals();
        scenario_two_hundred_short_children();
    }

    /// The signalling test for the tree cleanup, confined: it re-runs the
    /// inner test inside `bwrap --unshare-pid`, which first proves the
    /// confinement and then ends only what it started.
    #[test]
    fn real_iso_cleanup_tree_confined() {
        if std::env::var_os(PIDNS_ENV).is_some() {
            return;
        }
        let Some(parent_ns) = pidns_of_self() else {
            eprintln!("SKIP confined cleanup: no readable pid namespace");
            return;
        };
        let test_bin = std::env::current_exe().expect("own test binary");
        let mut probe = Command::new("bwrap");
        probe.args([
            "--die-with-parent",
            "--unshare-pid",
            "--ro-bind",
            "/",
            "/",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--tmpfs",
            "/tmp",
            "--",
            "/bin/true",
        ]);
        match probe.output() {
            Ok(output) if output.status.success() => {}
            _ => {
                eprintln!("SKIP confined cleanup: bwrap --unshare-pid is unavailable");
                if std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_some_and(|v| v == "1") {
                    panic!(
                        "FAIL confined cleanup: WEFTON_REQUIRE_REAL_BWRAP=1 but bwrap --unshare-pid is unavailable"
                    );
                }
                panic!("SKIPPED confined cleanup: bwrap --unshare-pid is unavailable (not run)");
            }
        }
        let mut child = Command::new("bwrap")
            .args([
                "--die-with-parent",
                "--unshare-pid",
                "--ro-bind",
                "/",
                "/",
                "--proc",
                "/proc",
                "--dev",
                "/dev",
                "--tmpfs",
                "/tmp",
                "--",
            ])
            .arg(&test_bin)
            .args([
                "--exact",
                "bounded::descendants::tests::pidns_cleanup_inner",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(PIDNS_ENV, &parent_ns)
            .stdin(Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn the confined test");
        let end = Instant::now() + Duration::from_secs(180);
        loop {
            match child.try_wait().expect("wait on the confined test") {
                Some(status) => {
                    let output = child.wait_with_output().expect("read confined output");
                    assert!(
                        status.success(),
                        "confined cleanup failed: {}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                    return;
                }
                None => {
                    if Instant::now() >= end {
                        let _ = child.kill();
                        let _ = child.wait();
                        panic!("the confined test never finished");
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }
}
