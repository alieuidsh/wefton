//! Which processes are in a process group now, asked of the kernel.
//!
//! This is the one module that looks up processes by a group number; the
//! source rule S9 refuses such a look anywhere else. A look at one small
//! group must not read a file of every process on the host: on a busy host
//! that takes longer than the group takes to end. The numbers come from the
//! process table, and `getpgid` (one call, no file) says which of them
//! belong to the group. Only those are read further by the callers. A
//! process that left its parent is found all the same, which the kernel's
//! lists of children would not give.
//!
//! A group number alone proves nothing: after the root was reaped the kernel
//! gives it to a stranger. Every proven look therefore takes a [`GroupKey`],
//! which exists only while the root still holds its number: our own unreaped
//! child ([`GroupKey::from_alive`]), or a recorded root re-verified live
//! under its pinned identity ([`GroupKey::from_pinned`], a zombie counts,
//! it holds its number too). Without the key the call does not compile.
//! Telling names to a person is the only other use, through
//! [`unproven_members`], whose answer can never become a prior.

use std::path::Path;

/// Proof that a root still holds its group number: the only key to a proven
/// group look. Made from our own unreaped child, or from a recorded root
/// re-verified under its pinned identity right now. A key is a moment, not
/// a lease: a caller that signals what the look found re-verifies first.
/// Bound to its owner: a key from [`GroupKey::from_alive`] cannot outlive
/// the unreaped proof it was made from, so holding it past a reap does not
/// compile; a key from [`GroupKey::from_pinned`] is re-verified around
/// every use by its callers.
#[derive(Debug, Clone, Copy)]
pub(crate) struct GroupKey<'a> {
    pgid: u32,
    held: std::marker::PhantomData<&'a ()>,
}

impl GroupKey<'_> {
    /// Our own unreaped child holds its number, so its group is its own.
    pub(crate) fn from_alive<'a>(alive: &'a crate::reap::Alive<'_>) -> GroupKey<'a> {
        GroupKey {
            pgid: alive.pid(),
            held: std::marker::PhantomData,
        }
    }

    /// A recorded root re-verified right now: present under its pinned start
    /// time and still leading its own group. A zombie counts: it holds its
    /// number until its parent reaps it. `None` when the root is gone,
    /// recycled, no leader, or unreadable: nothing may be proven then.
    pub(crate) fn from_pinned(pid: u32, start: u64) -> Option<GroupKey<'static>> {
        match crate::proc_ref::platform::read_stat_at(Path::new("/proc"), pid) {
            crate::proc_ref::platform::ReadOutcome::Present(entry)
                if entry.start == start && entry.pgid == pid =>
            {
                Some(GroupKey {
                    pgid: pid,
                    held: std::marker::PhantomData,
                })
            }
            _ => None,
        }
    }

    /// The held group number.
    pub(crate) fn pgid(&self) -> u32 {
        self.pgid
    }
}

/// The numbers under `proc` that may be in the group the key holds, dead
/// ones that nobody waited for included. In the real process table these are
/// exactly the group's; a number the kernel will not answer for is kept, so
/// the caller's own read of it decides. A table that does not show this
/// process is an error: nothing may be proven from it.
pub(crate) fn candidates(proc: &Path, key: &GroupKey) -> std::io::Result<Vec<u32>> {
    candidates_inner(proc, key.pgid(), None)
}

/// Live members of the held group, each adopted signallable by
/// membership (the group's number, the root's `session`, born no earlier
/// than `min_start`), whatever their present parent. Only for a root that
/// holds its number (the key proves it); the answer may seed a walk and
/// be signalled, each re-verified before its signal. A candidate that is
/// not a member (another group, an older start, unreadable) is skipped,
/// never an error.
pub(crate) fn proven_members(
    proc: &Path,
    key: &GroupKey,
    session: u32,
    min_start: u64,
) -> Result<std::collections::BTreeMap<u32, crate::proc_ref::Signallable>, String> {
    let listed = candidates(proc, key)
        .map_err(|error| format!("cannot list {}: {error}", proc.display()))?;
    let expect = crate::proc_ref::Membership {
        pgid: key.pgid(),
        session,
        start: crate::proc_ref::StartProof::SinceRoot(min_start),
    };
    let mut members = std::collections::BTreeMap::new();
    // Portions: each take releases past the bound at once, so the loop
    // never fills the table the adoption reads still need.
    let mut taker = crate::proc_ref::PinTaker::new();
    for pid in listed {
        if let Some(mut member) = crate::proc_ref::Signallable::adopt(pid, &expect, None) {
            taker.take(&mut member);
            members.insert(pid, member);
        }
    }
    Ok(members)
}

/// The same enumeration by a bare group number, for telling names to a
/// person only. The group may already belong to somebody else; the answer
/// must never seed a walk, never be signalled, and never become a prior.
pub(crate) fn candidates_unproven(proc: &Path, pgid: u32) -> std::io::Result<Vec<u32>> {
    candidates_inner(proc, pgid, None)
}

/// Live members under a bare group number, for telling names to a person
/// only (see [`candidates_unproven`]). Skips ourselves, our parents and
/// numbers below 2 the same way [`proven_members`] does.
pub(crate) fn unproven_members(
    proc: &Path,
    self_pid: u32,
    ancestors: &std::collections::HashSet<u32>,
    pgid: u32,
) -> std::io::Result<std::collections::BTreeMap<u32, u64>> {
    let listed = candidates_unproven(proc, pgid)?;
    let mut members = std::collections::BTreeMap::new();
    for pid in listed {
        if pid <= 1 || pid == self_pid || ancestors.contains(&pid) {
            continue;
        }
        match crate::proc_ref::platform::read_stat_at(proc, pid) {
            crate::proc_ref::platform::ReadOutcome::Present(entry) => {
                if !entry.live || entry.pgid != pgid {
                    continue;
                }
                members.insert(pid, entry.start);
            }
            crate::proc_ref::platform::ReadOutcome::Gone => {}
            crate::proc_ref::platform::ReadOutcome::Unreadable => {
                return Err(std::io::Error::other(format!(
                    "cannot read stat of {pid} under {}",
                    proc.display()
                )));
            }
        }
    }
    Ok(members)
}

/// Prove a dedicated group has stopped after its recorded leader has
/// exited. A zombie can still anchor a look. With no anchor, only the
/// kernel's "no such group" answer establishes absence; no names are used.
pub(crate) fn recorded_group_drained(pgid: u32, start: u64, end: std::time::Instant) -> bool {
    use crate::proc_ref::platform::{ReadOutcome, read_stat_at};
    if pgid <= 1 || std::time::Instant::now() >= end {
        return false;
    }
    let proc = Path::new("/proc");
    if let Some(key) = GroupKey::from_pinned(pgid, start)
        && let Ok(members) = candidates_inner(proc, key.pgid(), Some(end))
    {
        return members.into_iter().all(|pid| {
            std::time::Instant::now() < end
                && match read_stat_at(proc, pid) {
                    ReadOutcome::Present(entry) => !entry.live || entry.pgid != pgid,
                    ReadOutcome::Gone => true,
                    ReadOutcome::Unreadable => false,
                }
        }) && GroupKey::from_pinned(pgid, start).is_some();
    }
    let Some(group) = i32::try_from(pgid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return false;
    };
    // Signal zero is an existence query. It cannot stop or otherwise
    // affect a process, including any new holder of a recycled number.
    matches!(
        rustix::process::test_kill_process_group(group),
        Err(rustix::io::Errno::SRCH)
    )
}

/// Whether no process at all answers for the group number: no member, no
/// zombie, not even a stranger. Ownership-blind on purpose: pruning an empty
/// group entry cannot confuse ours with a stranger's, because there is
/// nothing of either. An unreadable table is an error, never empty.
pub(crate) fn group_empty(pgid: u32) -> std::io::Result<bool> {
    Ok(candidates_unproven(Path::new("/proc"), pgid)?.is_empty())
}

/// Whether no *live* process that could belong to the tree answers for
/// the group number. Gone rows, dead rows (zombies their reaper has not
/// collected yet), members that left between the listing and the read, a
/// number holder recycled under another start time, and processes born
/// before the root are all skipped: gone is not alive. Anything live
/// that could still be a member keeps the answer `false`; an unreadable
/// row or table is an error, never empty. For the membership read after
/// the record is gone (see `process_group::scan`); pruning keeps
/// [`group_empty`], which deliberately also counts zombies.
pub(crate) fn group_live_empty(pgid: u32, root_start: u64) -> std::io::Result<bool> {
    group_live_empty_at(Path::new("/proc"), pgid, root_start)
}

pub(crate) fn group_live_empty_at(
    proc: &Path,
    pgid: u32,
    root_start: u64,
) -> std::io::Result<bool> {
    use crate::proc_ref::platform::{ReadOutcome, read_stat_at};
    for pid in candidates_unproven(proc, pgid)? {
        let entry = match read_stat_at(proc, pid) {
            ReadOutcome::Present(entry) => entry,
            ReadOutcome::Gone => continue,
            ReadOutcome::Unreadable => {
                // A row read while its process dies looks unreadable:
                // only a row whose process is really gone is skipped
                // (like `stat_if_present` does for EIO); anything else
                // stays an error, never empty.
                match std::fs::metadata(proc.join(pid.to_string())) {
                    Err(error)
                        if error.kind() == std::io::ErrorKind::NotFound
                            || error.raw_os_error() == Some(libc::ESRCH) =>
                    {
                        continue;
                    }
                    _ => {
                        return Err(std::io::Error::other(format!(
                            "cannot read stat of {pid} under {}",
                            proc.display()
                        )));
                    }
                }
            }
        };
        // Left the group between the listing and the read: not a member.
        if entry.pgid != pgid {
            continue;
        }
        // Dead (a zombie its reaper has not collected yet): not alive.
        if !entry.live {
            continue;
        }
        // The number itself recycled to another process: the start time
        // decides, anything else under the number is not ours.
        if pid == pgid && entry.start != root_start {
            continue;
        }
        // Born before the root: never belonged to this tree.
        if entry.start < root_start {
            continue;
        }
        return Ok(false);
    }
    Ok(true)
}

fn candidates_inner(
    proc: &Path,
    pgid: u32,
    deadline: Option<std::time::Instant>,
) -> std::io::Result<Vec<u32>> {
    if pgid <= 1 {
        // Kernel threads have the group 0: no child of ours leads such a one.
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let real = proc == Path::new("/proc");
    let me = std::process::id();
    let mut seen_me = false;
    let mut found = Vec::new();
    for entry in std::fs::read_dir(proc)? {
        if deadline.is_some_and(|end| std::time::Instant::now() >= end) {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        seen_me |= pid == me;
        if !real || in_group(pid, pgid) {
            found.push(pid);
        }
    }
    if !seen_me {
        return Err(std::io::Error::other(format!(
            "{} lists no entry for this process ({me}): incomplete view",
            proc.display()
        )));
    }
    Ok(found)
}

/// The group of a process, 0 for ourselves. Asked through libc: a kernel
/// thread, and a process whose group lies outside our process namespace, have
/// the group 0, which rustix's typed answer cannot hold.
#[allow(unsafe_code)]
pub(crate) fn group_of(number: libc::pid_t) -> std::io::Result<libc::pid_t> {
    // SAFETY: getpgid takes a number, touches no memory of ours and only reads.
    let group = unsafe { libc::getpgid(number) };
    if group < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(group)
}

fn in_group(pid: u32, pgid: u32) -> bool {
    let Ok(number) = libc::pid_t::try_from(pid) else {
        return false;
    };
    match group_of(number) {
        Ok(group) => u32::try_from(group) == Ok(pgid),
        Err(error) => error.raw_os_error() != Some(libc::ESRCH),
    }
}

/// Whether the recorded tree's member names can be read right now. Only
/// the readability is told, never the names: a caller that must act on
/// the failure alone uses this, so no unproven number leaves this home.
pub(crate) fn recorded_tree_readable(
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
) -> bool {
    crate::process_group::live_descendants(tree).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;

    /// Members are found when their parent is gone and when they are dead
    /// and not waited for; strangers are not.
    #[test]
    fn finds_the_whole_group_and_nobody_else() {
        let mut root = std::process::Command::new("/bin/sh")
            .args(["-c", "(sleep 30 & echo $!) ; exit 0"])
            .process_group(0)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .map(crate::reap::Waited::of_new)
            .unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(root.take_stdout().unwrap()),
            &mut line,
        )
        .unwrap();
        let stray: u32 = line.trim().parse().unwrap();
        let id = root.id_for_words();
        while !crate::process_group::grouped_root_exited(&mut root).unwrap() {
            std::thread::yield_now();
        }
        let alive = root
            .unreaped()
            .expect("root unreaped while its group is looked at");
        let key = GroupKey::from_alive(&alive);
        let mut found = candidates(Path::new("/proc"), &key).unwrap();
        found.sort_unstable();
        let mut want = vec![id, stray];
        want.sort_unstable();
        let reaped = crate::reap::wait_group(&mut root, crate::reap::GROUP_END_LIMIT).unwrap();
        assert_eq!(found, want);
        assert_eq!(reaped.group, crate::reap::GroupEnd::Empty);
        assert!(
            candidates_unproven(Path::new("/proc"), id)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_table_without_us_proves_nothing() {
        let empty = tempfile::tempdir().unwrap();
        assert!(candidates_unproven(empty.path(), 7).is_err());
    }

    const GROUP: u32 = 4_200_007;
    const ROOT_START: u64 = 100;

    fn stat_row(
        state: &str,
        ppid: u32,
        pgid: u32,
        session: u32,
        threads: u32,
        start: u64,
    ) -> String {
        format!(
            "9 (t) {state} {ppid} {pgid} {session} 0 0 0 0 0 0 0 0 0 0 0 0 0 {threads} 0 {start}"
        )
    }

    /// A made-up process table: `(pid, row)` pairs, `None` for a number
    /// whose row vanishes between the listing and the read. The table
    /// always lists this process too, or it proves nothing.
    fn fake_proc(rows: &[(u32, Option<String>)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (pid, row) in rows {
            let entry = dir.path().join(pid.to_string());
            std::fs::create_dir(&entry).unwrap();
            if let Some(row) = row {
                std::fs::write(entry.join("stat"), row).unwrap();
            }
        }
        let me = std::process::id();
        let entry = dir.path().join(me.to_string());
        std::fs::create_dir_all(&entry).unwrap();
        std::fs::write(entry.join("stat"), stat_row("S", 1, me, me, 1, 1)).unwrap();
        dir
    }

    #[test]
    fn live_empty_skips_zombies_and_gone_rows() {
        let dir = fake_proc(&[
            (GROUP, Some(stat_row("Z", 1, GROUP, 9, 1, ROOT_START))),
            (500_001, Some(stat_row("Z", 1, GROUP, 9, 1, 200))),
            (500_002, None),
        ]);
        // The listing still sees the zombie: only liveness skips it.
        assert!(
            candidates_unproven(dir.path(), GROUP)
                .unwrap()
                .contains(&500_001)
        );
        assert!(group_live_empty_at(dir.path(), GROUP, ROOT_START).unwrap());
    }

    #[test]
    fn live_empty_skips_recycled_number_holder() {
        // The number itself given to another process: another start time.
        let dir = fake_proc(&[(GROUP, Some(stat_row("S", 1, GROUP, 9, 1, 999)))]);
        assert!(group_live_empty_at(dir.path(), GROUP, ROOT_START).unwrap());
    }

    #[test]
    fn live_empty_skips_processes_born_before_the_root() {
        let dir = fake_proc(&[(500_003, Some(stat_row("S", 1, GROUP, 9, 1, 50)))]);
        assert!(group_live_empty_at(dir.path(), GROUP, ROOT_START).unwrap());
    }

    #[test]
    fn live_empty_skips_members_that_left() {
        // Listed under the group, but another group by the read.
        let dir = fake_proc(&[(500_004, Some(stat_row("S", 1, 777, 9, 1, 150)))]);
        assert!(group_live_empty_at(dir.path(), GROUP, ROOT_START).unwrap());
    }

    #[test]
    fn live_empty_keeps_live_members() {
        let dir = fake_proc(&[(500_005, Some(stat_row("S", 1, GROUP, 9, 1, 150)))]);
        assert!(!group_live_empty_at(dir.path(), GROUP, ROOT_START).unwrap());
    }

    #[test]
    fn live_empty_same_tick_holder_fails_closed() {
        // Same start under the number: indistinguishable from our root.
        let dir = fake_proc(&[(GROUP, Some(stat_row("S", 1, GROUP, 9, 1, ROOT_START)))]);
        assert!(!group_live_empty_at(dir.path(), GROUP, ROOT_START).unwrap());
    }

    #[test]
    fn live_empty_zombie_with_live_threads_counts() {
        // A leader that left via pthread_exit shows Z while workers run.
        let dir = fake_proc(&[(500_006, Some(stat_row("Z", 1, GROUP, 9, 2, 150)))]);
        assert!(!group_live_empty_at(dir.path(), GROUP, ROOT_START).unwrap());
    }

    #[test]
    fn live_empty_unreadable_row_is_an_error() {
        let dir = fake_proc(&[(500_007, Some("bogus".to_string()))]);
        assert!(group_live_empty_at(dir.path(), GROUP, ROOT_START).is_err());
    }
}
