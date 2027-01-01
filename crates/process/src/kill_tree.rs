#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KillScope {
    Group,
    Tree,
    Child,
}

pub fn kill_tree(
    _child: Option<&mut crate::reap::Waited>,
    _group: bool,
) -> Option<crate::kill_tree::KillScope> {
    #[cfg(target_os = "linux")]
    {
        let child = _child?;
        if _group && crate::process_group::can_signal(child) && child.kill_group() {
            return Some(KillScope::Group);
        }
        let _ = child.kill();
        Some(KillScope::Child)
    }
    #[cfg(windows)]
    {
        let child = _child?;
        if crate::tree_supervision::windows::signal(child.id_for_words()).is_ok_and(|sent| sent) {
            return Some(KillScope::Tree);
        }
        let _ = child.kill();
        Some(KillScope::Child)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (_child, _group);
        None
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn unregistered_group_is_not_signaled() {
    use std::os::unix::process::CommandExt;
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("30")
        .process_group(0)
        .spawn()
        .map(crate::reap::Waited::of_new)
        .unwrap();
    let scope = kill_tree(Some(&mut child), true);
    child.wait().unwrap();
    assert_eq!(scope, Some(KillScope::Child));
}

pub fn taskkill_timeout() -> std::time::Duration {
    std::time::Duration::from_secs(30)
}

/// How [`end_contained_tree`] stops a tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeEndMode {
    /// Stop the tree first (SIGSTOP from the root down, repeated until
    /// the tree is verified stopped both before and after a scan that
    /// finds nothing new), then SIGKILL it (dropping back to stopping
    /// whenever a scan sights something new), then prove it empty. A
    /// stopped tree cannot fork, so nothing can be born unobserved
    /// between the last scans.
    Kill,
    /// Never signal; only wait for the natural exit and prove the tree
    /// empty. The caller escalates to [`TreeEndMode::Kill`] when the wait
    /// does not prove empty in time.
    Drain,
}

/// Process identities carried between teardown attempts. Only a complete
/// process-table scan or an owned cgroup can supply descendant identities.
///
/// Sightings stay bare (pid to start time): every use adopts them through
/// the one constructor ([`Signallable`](crate::proc_ref::Signallable)), the
/// only type a signal can be sent to, which re-proves each entry before
/// any signal. Pins are held within one attempt, never across attempts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompleteTreeMembers(std::collections::BTreeMap<u32, u64>);

impl CompleteTreeMembers {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn get(&self, pid: &u32) -> Option<&u64> {
        self.0.get(pid)
    }

    pub fn contains_key(&self, pid: &u32) -> bool {
        self.0.contains_key(pid)
    }

    pub fn keys(&self) -> impl Iterator<Item = &u32> {
        self.0.keys()
    }

    pub fn extend(&mut self, other: Self) {
        self.0.extend(other.0);
    }

    /// For tests that need a non-empty prior without running a tree: the
    /// entries are adopted at use, and whatever proves nothing (gone,
    /// recycled, refused) is dropped then. Only in test code: the source
    /// rule S9 refuses this constructor anywhere a release build sees it.
    #[cfg(test)]
    pub fn from_test_entries(members: std::collections::BTreeMap<u32, u64>) -> Self {
        Self(members)
    }
}

/// The answer of [`end_contained_tree`]. There is no bare boolean: every
/// caller must handle all four outcomes, and only [`TreeEndVerdict::ProvenEmpty`]
/// means the tree is gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeEndVerdict {
    /// The root is gone (reaped when the caller asked for it) and two
    /// consecutive scans found no live descendant of the tree. Without a
    /// cgroup this is proven over every process ever sighted in the tree
    /// plus the live parent-link forest; a descendant orphaned by a
    /// natural death before any sighting is invisible to parent links and
    /// is not covered (watching from spawn with [`TreeRegistry`] narrows
    /// that window to births fully inside one scan gap). With a cgroup,
    /// `populated 0` covers the whole member set.
    ProvenEmpty,
    /// The deadline passed with these processes (pid to start time) still
    /// possibly live. Feed the set back as [`TreeEndOptions::prior`] on
    /// the next attempt: it keeps orphans reparented between the attempts
    /// visible. Never success.
    StillAlive(CompleteTreeMembers),
    /// Names told to a person only: processes found under a group number
    /// whose root is already gone, so the number may belong to somebody
    /// else. It does not fit [`TreeEndOptions::prior`] and can never be
    /// fed back. Only the recorded-tree path returns this; the owned path
    /// proves or says [`TreeEndVerdict::NotProvable`]. Never success.
    Unconfirmed(CompleteTreeMembers),
    /// The tree could not be proven anything about (unreadable or
    /// incomplete process view, unwritable cgroup control, ...), with the
    /// reason. Callers treat this like [`TreeEndVerdict::StillAlive`]:
    /// never success.
    NotProvable(String),
}

/// What [`end_contained_tree`] ends and how.
#[derive(Debug, Clone)]
pub struct TreeEndOptions<'a> {
    /// Processes sighted in this tree before (for example a
    /// [`TreeRegistry`] snapshot, plus the [`TreeEndVerdict::StillAlive`]
    /// set of the previous attempt), as pid to start time. Every entry is
    /// re-validated before use: gone or recycled numbers are dropped and
    /// never seed the walk, so a stale entry can neither kill nor hide a
    /// stranger. Entries are adopted at use, through the one constructor.
    pub prior: &'a CompleteTreeMembers,
    /// A cgroup that contains exactly this tree (the root included). With
    /// it, the tree stops through the cgroup and proves through
    /// `cgroup.events`; no process scan is used. Without it, the tree is
    /// found by parent links from the root plus [`TreeEndOptions::prior`].
    pub cgroup: Option<&'a std::path::Path>,
    /// Whether to stop and kill the tree or only wait for its natural exit.
    pub mode: TreeEndMode,
    /// Whether the root must be reaped (only for a caller that owns the
    /// wait: after reaping, the root's number is latched gone and never
    /// touched again). Otherwise a zombie root counts as gone for a caller
    /// that reaps afterwards, and the handle is never waited on.
    pub reap_root: bool,
    /// The call never signals past this instant and never waits past it;
    /// whatever is still unverified by then comes back as
    /// [`TreeEndVerdict::StillAlive`].
    pub deadline: std::time::Instant,
    /// Process view to scan; `None` means `/proc`. A test seam for an
    /// unreadable or incomplete view: production always passes `None`.
    pub proc_root: Option<&'a std::path::Path>,
}

/// The leftover list taken at the reap as bare sightings: the held value
/// decides, not the number — a dead process is dropped even where its
/// number was recycled under the same start tick, and whatever cannot be
/// proven is kept for the retry, which adopts it again and names it.
#[cfg(target_os = "linux")]
fn leftovers_to_members(left: &[crate::reap::Leftover]) -> CompleteTreeMembers {
    CompleteTreeMembers(
        left.iter()
            .filter(|one| !matches!(one.member.verify(), crate::proc_ref::Proven::Dead))
            .map(|one| (one.pid(), one.member.start()))
            .collect(),
    )
}

/// End one contained tree and prove it empty: the single function every
/// path that ends a tree (timeout, cancel, drop, close, error paths)
/// calls. The verdict is [`TreeEndVerdict::ProvenEmpty`] only when the
/// tree is proven empty as documented there; anything else is not success.
///
/// Identity is (pid, start time) for every process including the root: no
/// signal is ever sent to a number whose holder changed, and a recorded
/// process that is gone is dropped instead of seeding anything. Where the
/// kernel has pidfd, adopted processes are additionally held by one, so
/// signals cannot race a recycle. Every scan runs before the signals of
/// its round, and the tracked set is kept over all rounds until the end.
pub fn end_contained_tree(
    child: &mut crate::reap::Waited,
    options: &TreeEndOptions,
) -> TreeEndVerdict {
    #[cfg(target_os = "linux")]
    {
        let proc = options.proc_root.unwrap_or(std::path::Path::new("/proc"));
        if let Some(cgroup) = options.cgroup {
            let root = child.id_for_words();
            return end_via_cgroup(Some(child), root, None, proc, cgroup, options);
        }
        let root = child.id_for_words();
        // Only a reap through this handle took a leftover list; a gone pin
        // without a kept status never reaped here, so the scan verdict
        // stands alone for it.
        let reaped_before = matches!(child.standing(), Ok(None)) && child.reaped_status().is_some();
        let pin = crate::proc_ref::ProcRef::from_child(child);
        let verdict = end_via_scan(Some(child), root, pin, proc, options, None);
        // A root reaped before this call: its group had no look here, and no
        // look by its number may happen now (the number may be a stranger's).
        // Only the leftover list taken at the reap says what was left behind.
        if reaped_before && verdict == TreeEndVerdict::ProvenEmpty {
            return match child.leftovers_after_reap() {
                Some(left) => {
                    // The held value decides, not the number: a dead
                    // process is dropped even where its number was
                    // recycled under the same start tick, and whatever
                    // cannot be proven is kept: the retry signals what
                    // it can prove and names the rest.
                    let live = leftovers_to_members(left);
                    if live.is_empty() {
                        verdict
                    } else {
                        TreeEndVerdict::StillAlive(live)
                    }
                }
                None => TreeEndVerdict::NotProvable(
                    "the root was reaped without a look at its group; leftovers unconfirmed"
                        .to_owned(),
                ),
            };
        }
        verdict
    }
    #[cfg(not(target_os = "linux"))]
    {
        // Root-only fallback: no descendant tracking off Linux.
        if options.mode == TreeEndMode::Kill {
            let _ = child.kill();
        }
        // `try_wait` keeps the exit status in the handle, so a caller that
        // reaps afterwards (`reap_root: false`) still gets it.
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return TreeEndVerdict::ProvenEmpty,
                Ok(None) => {}
                Err(error) => {
                    return TreeEndVerdict::NotProvable(format!(
                        "cannot tell whether the process has exited: {error} / 無法確認程序是否已結束"
                    ));
                }
            }
            if std::time::Instant::now() >= options.deadline {
                // Start time unknown off Linux; the single entry only names
                // the survivor for the caller.
                let mut alive = std::collections::BTreeMap::new();
                alive.insert(child.id_for_words(), 0);
                return TreeEndVerdict::StillAlive(CompleteTreeMembers(alive));
            }
            std::thread::sleep(
                options
                    .deadline
                    .saturating_duration_since(std::time::Instant::now())
                    .min(std::time::Duration::from_millis(5)),
            );
        }
    }
}

/// End a tree that another process started, known by its recorded root:
/// a [`ProcRef`](crate::proc_ref::ProcRef) pinning the (pid, start time)
/// pair, never a name or a command line, and never a bare number (0, 1,
/// us, and our parents cannot be pinned at all). The same stop, kill and
/// prove rounds as [`end_contained_tree`], without a wait handle: a root
/// zombie counts as gone, its parent reaps it. A root that is already
/// gone, or whose number has a new holder, is never signalled. Never by
/// group: one process at a time, each re-verified before its signal.
///
/// A recorded tree has no scope of its own, so parent links alone cannot
/// prove it empty: a member whose middle parent exited is reparented away
/// (to init or a subreaper) while staying in the root's group. While the
/// root still leads its own group, every live member of that group becomes
/// a pinned seed of the walk, whatever its present parent. Before any
/// [`TreeEndVerdict::ProvenEmpty`] leaves this function the group is
/// scanned once more: whatever is left there and is not a zombie is
/// named, never declared dead.
pub fn end_recorded_tree(
    root: &crate::proc_ref::ProcRef,
    mode: TreeEndMode,
    deadline: std::time::Instant,
) -> TreeEndVerdict {
    end_recorded_tree_from(root, mode, deadline, &CompleteTreeMembers::default())
}

/// Ask a recorded tree to end: SIGTERM, one process at a time and never by
/// group, to what hangs on the root and to the members of the group it
/// leads, while the root is still the recorded one. Returns what was asked,
/// proven by the live scan, so that a later round reaches it even after the
/// root is gone.
#[cfg(target_os = "linux")]
pub(crate) fn ask_recorded_tree(root: &crate::proc_ref::ProcRef) -> CompleteTreeMembers {
    let proc = std::path::Path::new("/proc");
    let self_pid = std::process::id();
    let mut asked = CompleteTreeMembers::default();
    let same_root = || match read_tree_entry(proc, root.pid()) {
        Ok(Some(entry)) if entry.starttime == root.start() => Some(entry.pgid),
        _ => None,
    };
    let (Ok(ancestors), Some(group)) = (walk_ancestors(), same_root()) else {
        return asked;
    };
    let mut seeds = std::collections::BTreeMap::new();
    if group == root.pid()
        && crate::bounded::descendants::own_pgid().is_some_and(|own| own != group)
        && let Ok(members) = recorded_group_members(proc, self_pid, &ancestors, group)
    {
        for (pid, start) in members {
            seeds.insert(pid, SeedInfo { start, depth: 1 });
        }
    }
    let Ok(outcome) = scan_tree(proc, self_pid, root.pid(), Some(root.start()), &seeds) else {
        return asked;
    };
    if same_root().is_none() {
        return asked;
    }
    let mut members = vec![*root];
    for (pid, seed) in outcome.live {
        if pid != root.pid()
            && let Some(member) = crate::proc_ref::ProcRef::from_live_entry(pid, seed.start)
        {
            asked.0.insert(pid, seed.start);
            members.push(member);
        }
    }
    let _ = crate::pid_signal::ask_turn_stop(&members);
    asked
}

/// [`end_recorded_tree`] with processes already pinned as this tree's.
pub(crate) fn end_recorded_tree_from(
    root: &crate::proc_ref::ProcRef,
    mode: TreeEndMode,
    deadline: std::time::Instant,
    carried: &CompleteTreeMembers,
) -> TreeEndVerdict {
    #[cfg(target_os = "linux")]
    {
        let proc = std::path::Path::new("/proc");
        let self_pid = std::process::id();
        let ancestors = match walk_ancestors() {
            Ok(set) => set,
            Err(reason) => return TreeEndVerdict::NotProvable(reason),
        };
        let Some(own_pgid) = crate::bounded::descendants::own_pgid() else {
            return TreeEndVerdict::NotProvable("own process group is unreadable".to_owned());
        };
        // Whether the walk may anchor on the root's group. A zombie with
        // the recorded start still anchors: it holds its number, so the
        // group id cannot have been recycled since.
        enum Anchor {
            Anchored,
            Ungrouped,
            Gone,
        }
        let anchor = match read_tree_entry(proc, root.pid()) {
            Err(reason) => return TreeEndVerdict::NotProvable(reason),
            Ok(None) => Anchor::Gone,
            Ok(Some(entry)) if entry.starttime != root.start() => Anchor::Gone,
            Ok(Some(entry)) if entry.pgid == root.pid() && entry.pgid != own_pgid => {
                Anchor::Anchored
            }
            Ok(Some(_)) => Anchor::Ungrouped,
        };
        // A root that is already gone ends nothing: its group number may
        // already belong to somebody else. Whatever is left there is only
        // named for a person, never signalled and never fed back: members
        // born no earlier than the recorded root count as strays, older
        // holders are strangers from a recycled number. Carried sightings
        // from when the root was alive still run the walk below.
        if matches!(anchor, Anchor::Gone) && carried.is_empty() {
            let members = match unproven_group_names(proc, self_pid, &ancestors, root) {
                Err(reason) => return TreeEndVerdict::NotProvable(reason),
                Ok(members) => members,
            };
            if !members.is_empty() {
                return TreeEndVerdict::Unconfirmed(members);
            }
        }
        // While the root is pinned and alive, every live member of its
        // group becomes a pinned seed of the walk, whatever its present
        // parent. The root is checked once more after the snapshot: if it
        // changed meanwhile, the list may describe a recycled group and is
        // thrown away instead of trusted.
        let mut prior = carried.clone();
        if matches!(anchor, Anchor::Anchored) {
            match recorded_group_members(proc, self_pid, &ancestors, root.pid()) {
                Err(reason) => return TreeEndVerdict::NotProvable(reason),
                Ok(members) => prior.0.extend(members),
            }
            match read_tree_entry(proc, root.pid()) {
                Ok(Some(entry)) if entry.starttime == root.start() => {}
                Ok(_) => {
                    return TreeEndVerdict::NotProvable(format!(
                        "recorded root {} changed during the group snapshot: seeds discarded",
                        root.pid()
                    ));
                }
                Err(reason) => return TreeEndVerdict::NotProvable(reason),
            }
        }
        #[cfg(test)]
        if let Some(hook) = AFTER_GROUP_SEEDS.with(std::cell::Cell::take) {
            hook();
        }
        let options = TreeEndOptions {
            prior: &prior,
            cgroup: None,
            mode,
            reap_root: false,
            deadline,
            proc_root: None,
        };
        let verdict = end_via_scan(None, root.pid(), Some(*root), proc, &options, None);
        // Without an anchor there is no group to re-check; with one, the
        // group is scanned once more: a member that joined during the scan
        // (or was missed) is named. A root that still holds its number
        // proves its members; a root that died meanwhile only names them
        // for a person, since the number may be recycled already. A root
        // that was gone at entry never upgrades to proven.
        if !matches!(anchor, Anchor::Anchored | Anchor::Gone) {
            return verdict;
        }
        let anchored = matches!(anchor, Anchor::Anchored)
            && crate::group_look::GroupKey::from_pinned(root.pid(), root.start()).is_some();
        match verdict {
            TreeEndVerdict::ProvenEmpty => {
                if anchored {
                    match recorded_group_members(proc, self_pid, &ancestors, root.pid()) {
                        Err(reason) => TreeEndVerdict::NotProvable(reason),
                        Ok(members) if members.is_empty() => TreeEndVerdict::ProvenEmpty,
                        Ok(members) => TreeEndVerdict::StillAlive(CompleteTreeMembers(members)),
                    }
                } else {
                    match unproven_group_names(proc, self_pid, &ancestors, root) {
                        Err(reason) => TreeEndVerdict::NotProvable(reason),
                        Ok(members) if members.is_empty() => TreeEndVerdict::ProvenEmpty,
                        Ok(members) => TreeEndVerdict::Unconfirmed(members),
                    }
                }
            }
            TreeEndVerdict::StillAlive(mut alive) => {
                if !anchored {
                    // The proven set already names what is unconfirmed; a
                    // group scan under an unverified number could only add
                    // stranger names.
                    return TreeEndVerdict::StillAlive(alive);
                }
                match recorded_group_members(proc, self_pid, &ancestors, root.pid()) {
                    Err(_) => TreeEndVerdict::StillAlive(alive),
                    Ok(members) => {
                        alive.0.extend(members);
                        TreeEndVerdict::StillAlive(alive)
                    }
                }
            }
            TreeEndVerdict::Unconfirmed(_) | TreeEndVerdict::NotProvable(_) => verdict,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (root, mode, deadline, carried);
        TreeEndVerdict::NotProvable("no process tree view on this system".to_owned())
    }
}

#[cfg(all(test, target_os = "linux"))]
thread_local! {
    /// Runs once between the first look at the group and the walk.
    static AFTER_GROUP_SEEDS: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
}

/// Live members of the group a recorded root leads. Identity only: each
/// is adopted through the one constructor at use. The caller re-verifies
/// the root after the snapshot: if the root changed meanwhile, the list
/// may describe a recycled group and is thrown away instead of trusted.
#[cfg(target_os = "linux")]
pub(crate) fn recorded_group_members(
    proc: &std::path::Path,
    self_pid: u32,
    ancestors: &std::collections::HashSet<u32>,
    pgid: u32,
) -> Result<std::collections::BTreeMap<u32, u64>, String> {
    Ok(
        crate::group_look::unproven_members(proc, self_pid, ancestors, pgid)
            .map_err(|error| format!("cannot list {}: {error}", proc.display()))?
            .into_iter()
            .collect(),
    )
}

/// Live members under a dead recorded root's number that started no earlier
/// than the root did (older holders are strangers from a recycled number).
/// Told to a person only: never signalled, never fed back.
#[cfg(target_os = "linux")]
fn unproven_group_names(
    proc: &std::path::Path,
    self_pid: u32,
    ancestors: &std::collections::HashSet<u32>,
    root: &crate::proc_ref::ProcRef,
) -> Result<CompleteTreeMembers, String> {
    let members = crate::group_look::unproven_members(proc, self_pid, ancestors, root.pid())
        .map_err(|error| format!("cannot list {}: {error}", proc.display()))?;
    Ok(CompleteTreeMembers(
        members
            .into_iter()
            .filter(|&(_, start)| start >= root.start())
            .collect(),
    ))
}

/// The strays of a recorded root that is gone: the live members of the group
/// it led that started no earlier than it did (older holders belong to a
/// recycled number). They are only named, never signalled.
#[cfg(target_os = "linux")]
pub fn recorded_strays(root: u32, root_start: u64) -> Result<Vec<u32>, String> {
    Ok(recorded_stray_members(root, root_start)?
        .keys()
        .copied()
        .collect())
}

#[cfg(target_os = "linux")]
pub(crate) fn recorded_stray_members(
    root: u32,
    root_start: u64,
) -> Result<CompleteTreeMembers, String> {
    let proc = std::path::Path::new("/proc");
    let self_pid = std::process::id();
    let ancestors = walk_ancestors()?;
    let mut members = recorded_group_members(proc, self_pid, &ancestors, root)?;
    members.retain(|_, start| *start >= root_start);
    Ok(CompleteTreeMembers(members))
}

/// End a recorded tree through the cgroup scope it runs in: the whole
/// scope stops at once and proves empty through the cgroup counters.
/// The caller binds the scope to the recorded root first; this only
/// ends exactly the cgroup it is given.
#[cfg(target_os = "linux")]
pub(crate) fn end_recorded_cgroup(
    root: &crate::proc_ref::ProcRef,
    cgroup: &std::path::Path,
    mode: TreeEndMode,
    deadline: std::time::Instant,
) -> TreeEndVerdict {
    let prior = CompleteTreeMembers::default();
    let options = TreeEndOptions {
        prior: &prior,
        cgroup: Some(cgroup),
        mode,
        reap_root: false,
        deadline,
        proc_root: None,
    };
    end_via_cgroup(
        None,
        root.pid(),
        Some(root.start()),
        std::path::Path::new("/proc"),
        cgroup,
        &options,
    )
}

/// Parent-link snapshot of one process, read from `<proc>/<pid>/stat`.
#[cfg(target_os = "linux")]
struct TreeEntry {
    ppid: u32,
    pgid: u32,
    session: u32,
    starttime: u64,
    state: u8,
    live: bool,
    threads: u32,
}

#[cfg(target_os = "linux")]
const STAT_BYTES: u64 = 4096;
#[cfg(target_os = "linux")]
const PROC_ROWS: usize = 4_194_304;

#[cfg(target_os = "linux")]
fn read_bounded(file: std::fs::File, max: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(std::io::Error::other("proc file exceeds read limit"));
    }
    Ok(bytes)
}

#[cfg(target_os = "linux")]
fn read_proc_at(dir: impl std::os::fd::AsFd, path: &str, max: u64) -> std::io::Result<Vec<u8>> {
    use rustix::fs::{Mode, OFlags, openat};
    let fd = openat(dir, path, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty())?;
    read_bounded(std::fs::File::from(fd), max)
}

/// Whether a process-table entry is alive: the single liveness decision
/// every site in this file uses. A process is over only when the kernel
/// says so for ALL its threads: state `Z` (or `X`) with more than one
/// thread means the main thread left while workers still run, so the
/// process is alive, followed, stopped and killed like any other.
#[cfg(target_os = "linux")]
fn tree_entry_live(state: u8, num_threads: u32) -> bool {
    (state != b'Z' && state != b'X') || num_threads > 1
}

/// Read the parent link of `pid` under `proc` (`/proc` in production).
/// `Ok(None)` means the process is gone; `Err` carries why it could not
/// be inspected (never treated as gone).
#[cfg(target_os = "linux")]
fn read_tree_entry(proc: &std::path::Path, pid: u32) -> Result<Option<TreeEntry>, String> {
    use std::io::ErrorKind;
    let raw = match std::fs::File::open(proc.join(format!("{pid}/stat")))
        .and_then(|file| read_bounded(file, STAT_BYTES))
    {
        Ok(raw) => raw,
        Err(error)
            if error.kind() == ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH) =>
        {
            return Ok(None);
        }
        Err(error) => {
            return Err(format!(
                "cannot read stat of {pid} under {}: {error}",
                proc.display()
            ));
        }
    };
    parse_tree_entry(&raw, proc, pid).map(Some)
}

#[cfg(target_os = "linux")]
fn parse_tree_entry(raw: &[u8], proc: &std::path::Path, pid: u32) -> Result<TreeEntry, String> {
    let end = raw.iter().rposition(|&byte| byte == b')').ok_or_else(|| {
        format!(
            "cannot parse stat of {pid} under {}: no comm terminator",
            proc.display()
        )
    })?;
    let rest = std::str::from_utf8(&raw[end + 1..]).map_err(|_| {
        format!(
            "cannot parse stat of {pid} under {}: not UTF-8",
            proc.display()
        )
    })?;
    let mut fields = rest.split_whitespace();
    let invalid = || {
        format!(
            "cannot parse stat of {pid} under {}: short stat line",
            proc.display()
        )
    };
    let state = fields.next().ok_or_else(invalid)?;
    let state_byte = state.as_bytes().first().copied().unwrap_or(b'?');
    let ppid: u32 = fields
        .next()
        .ok_or_else(invalid)?
        .parse()
        .map_err(|_| invalid())?;
    // Fields after ppid: pgrp session tty tpgid flags minflt cminflt
    // majflt cmajflt utime stime cutime cstime priority nice num_threads
    // itrealvalue starttime.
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
    Ok(TreeEntry {
        ppid,
        pgid,
        session,
        starttime,
        state: state_byte,
        live: tree_entry_live(state_byte, num_threads),
        threads: num_threads,
    })
}

/// One raw view of the process table: parent pid to child pids, plus the
/// per-pid entries.
#[cfg(target_os = "linux")]
type ProcSnapshot = (
    std::collections::HashMap<u32, Vec<u32>>,
    std::collections::HashMap<u32, TreeEntry>,
);

/// Read every process under `proc` once: the parent-link forest plus the
/// entries. Any failure (unreadable directory or entry, an unreadable
/// per-pid file, a listing without our own pid) is an error: the view is
/// incomplete and nothing may be proven from it.
#[cfg(target_os = "linux")]
fn snapshot_proc(proc: &std::path::Path, self_pid: u32) -> Result<ProcSnapshot, String> {
    let mut children: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    let mut entries: std::collections::HashMap<u32, TreeEntry> = std::collections::HashMap::new();
    let dir = std::fs::read_dir(proc)
        .map_err(|error| format!("cannot list {}: {error}", proc.display()))?;
    for (index, entry) in dir.enumerate() {
        if index == PROC_ROWS {
            return Err(format!(
                "{} exceeds the process-table limit",
                proc.display()
            ));
        }
        let entry = entry.map_err(|error| format!("cannot list {}: {error}", proc.display()))?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if let Some(found) = read_tree_entry(proc, pid)? {
            children.entry(found.ppid).or_default().push(pid);
            entries.insert(pid, found);
        }
    }
    if !entries.contains_key(&self_pid) {
        return Err(format!(
            "{} lists no entry for this process ({self_pid}): incomplete view",
            proc.display()
        ));
    }
    Ok((children, entries))
}

/// A validated seed for [`scan_tree`]: pinned identity plus the depth it
/// was last seen at (for root-down signal order). Seeds validate by
/// start time alone; adoption at use reads the current row.
#[cfg(target_os = "linux")]
struct SeedInfo {
    start: u64,
    depth: u32,
}

/// The outcome of one validated scan: every seed that is still the same
/// live process, plus every live descendant adopted while walking from
/// them. `found_new` is true when the walk adopted a pid that was not a
/// seed (or re-adopted a recycled number under its new identity).
#[cfg(target_os = "linux")]
struct CompleteTreeScan {
    root_live: bool,
    live: std::collections::BTreeMap<u32, SeedInfo>,
    found_new: bool,
}

#[cfg(target_os = "linux")]
impl CompleteTreeScan {
    fn members(&self) -> CompleteTreeMembers {
        CompleteTreeMembers(
            self.live
                .iter()
                .map(|(&pid, seed)| (pid, seed.start))
                .collect(),
        )
    }
}

/// One validated view of the tree, from a single snapshot. Seeds are
/// honored only while the snapshot shows them live under their recorded
/// start time; anything else is dropped (gone: never signaled, never
/// walked from), and the walk adopts the current holder of every number
/// it reaches. The root itself is walked from but never adopted: the
/// caller owns it through its handle.
#[cfg(target_os = "linux")]
fn scan_tree(
    proc: &std::path::Path,
    self_pid: u32,
    root_pid: u32,
    root_start: Option<u64>,
    seeds: &std::collections::BTreeMap<u32, SeedInfo>,
) -> Result<CompleteTreeScan, String> {
    let (children, entries) = snapshot_proc(proc, self_pid)?;
    let live = |pid: u32, start: u64| {
        entries
            .get(&pid)
            .is_some_and(|entry| entry.live && entry.starttime == start)
    };
    let mut out = std::collections::BTreeMap::new();
    let mut stack: Vec<(u32, u32)> = Vec::new();
    let root_live = root_start.is_some_and(|start| live(root_pid, start));
    if root_live {
        stack.push((root_pid, 0));
    }
    for (&pid, seed) in seeds.iter() {
        if pid <= 1 || pid == self_pid || pid == root_pid {
            continue;
        }
        if live(pid, seed.start) {
            out.insert(
                pid,
                SeedInfo {
                    start: seed.start,
                    depth: seed.depth,
                },
            );
            stack.push((pid, seed.depth));
        }
    }
    let mut seen = std::collections::HashSet::from([self_pid]);
    let mut found_new = false;
    while let Some((pid, depth)) = stack.pop() {
        if !seen.insert(pid) {
            continue;
        }
        let Some(members) = children.get(&pid) else {
            continue;
        };
        for &member in members {
            if member <= 1 || member == self_pid {
                continue;
            }
            let child_depth = depth.saturating_add(1);
            if member == root_pid {
                stack.push((member, child_depth));
                continue;
            }
            let Some(entry) = entries.get(&member) else {
                continue;
            };
            if !entry.live {
                continue;
            }
            match out.get(&member) {
                Some(known) if known.start == entry.starttime => {
                    if child_depth < known.depth {
                        out.insert(
                            member,
                            SeedInfo {
                                start: entry.starttime,
                                depth: child_depth,
                            },
                        );
                    }
                }
                _ => {
                    out.insert(
                        member,
                        SeedInfo {
                            start: entry.starttime,
                            depth: child_depth,
                        },
                    );
                    found_new = true;
                }
            }
            stack.push((member, child_depth));
        }
    }
    Ok(CompleteTreeScan {
        root_live,
        live: out,
        found_new,
    })
}

/// Signal candidates come from the full process table and carry an identity
/// that the signal path rechecks. Return parents before descendants.
/// Identity carriers only: the signal path adopts each through the one
/// constructor before any signal.
#[cfg(target_os = "linux")]
pub(crate) fn full_tree_targets(
    root: &crate::proc_ref::ProcRef,
) -> Result<Vec<crate::proc_ref::ProcRef>, String> {
    let self_pid = std::process::id();
    let scan = scan_tree(
        std::path::Path::new("/proc"),
        self_pid,
        root.pid(),
        Some(root.start()),
        &Default::default(),
    )?;
    if !scan.root_live {
        return Ok(Vec::new());
    }
    // An unreadable parent chain fails the call: adoption without it
    // cannot be proven safe.
    walk_ancestors()?;
    let mut descendants: Vec<_> = scan.live.into_iter().collect();
    descendants.sort_unstable_by_key(|(pid, seed)| (seed.depth, *pid));
    let mut targets = vec![*root];
    targets.extend(
        descendants
            .into_iter()
            .filter_map(|(pid, seed)| crate::proc_ref::ProcRef::from_live_entry(pid, seed.start)),
    );
    targets.retain(|target| target.liveness() == crate::proc_ref::ProcLiveness::Live);
    Ok(targets)
}

/// A process adopted into the tracked set: the signallable value (never
/// a bare number), and the last-seen depth.
#[cfg(target_os = "linux")]
struct Known {
    target: crate::proc_ref::Signallable,
    depth: u32,
}

/// Whether a tracked entry survives a scan: the scan must still show the
/// same number under the same start time. A recycled number (same pid, a
/// new start) drops the old pin (and its dead pidfd) so the new holder is
/// re-adopted with a fresh pin instead of inheriting the old one.
#[cfg(target_os = "linux")]
fn known_retained(known_start: u64, live: Option<&SeedInfo>) -> bool {
    live.is_some_and(|seed| seed.start == known_start)
}

/// Signal one tracked process through its held value, proven again
/// right before. Only a value proven alive is signalled: a gone,
/// recycled, or unreadable holder, and a bare value whose group or
/// session changed, gets no signal.
#[cfg(target_os = "linux")]
fn signal_known(known: &Known, signal: rustix::process::Signal) {
    known.target.signal(signal);
}

/// Whether the root is gone. With `reap`, only the wait decides:
/// gone means the wait returned an exit (or the root was already reaped
/// elsewhere, in which case its number latches gone and is never used).
/// While the wait says "still running" the root is not gone: a missing
/// `/proc` entry proves nothing (an empty or unreadable view must never
/// latch a live root gone), though the identity is still pinned from the
/// view when visible. Without `reap` a zombie counts as gone for a caller
/// that reaps afterwards, and the handle is never waited on; a start-time
/// mismatch means the original root is gone (its number recycled: never
/// touched). A root of another process is looked up in the view the same
/// way. The pin comes from the first live sighting. `Err` means the root
/// could not be inspected at all.
#[cfg(target_os = "linux")]
fn poll_root_gone(
    child: Option<&mut crate::reap::Waited>,
    proc: &std::path::Path,
    root: u32,
    root_start: &mut Option<u64>,
    reap: bool,
    mode: TreeEndMode,
    deadline: std::time::Instant,
) -> Result<bool, String> {
    if let Some(child) = child {
        // Our own child: its handle is the whole answer. Reaped, here or
        // before, means gone, and nothing is read under the number then.
        let failed = |error: std::io::Error| {
            format!("cannot tell whether the root has ended: {error} / 無法確認根程序是否已結束")
        };
        if child.standing().map_err(failed)?.is_none() {
            return Ok(true);
        }
        if reap {
            // The group ends (Kill) or is seen empty (Drain) before the root is
            // reaped; until then the root counts as not gone.
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            match crate::reap::try_reap_when_empty(
                child,
                mode == TreeEndMode::Kill && !remaining.is_zero(),
                remaining.min(std::time::Duration::from_millis(200)),
            ) {
                Ok(Some(_)) => return Ok(true),
                Ok(None) => {
                    // Our own child is still running, so the wait is the whole
                    // answer: gone latches only on a reaped exit, never from
                    // the process view. Pin the identity when visible (for the
                    // StillAlive set); a missing entry proves nothing either
                    // way. The number cannot recycle while our unreaped child
                    // holds it, so the pin needs no mismatch check.
                    if root_start.is_none()
                        && let Some(alive) = child.unreaped()
                        && let Ok(Some(entry)) = read_tree_entry(proc, alive.pid())
                    {
                        *root_start = Some(entry.starttime);
                    }
                    return Ok(false);
                }
                Err(error) if error.raw_os_error() == Some(libc::ECHILD) => return Ok(true),
                Err(error) => return Err(failed(error)),
            }
        }
        // Reaped between the check above and now (by another holder of a
        // duplicate handle): gone, provably ended.
        let gone = match child.ended() {
            Ok(ended) => ended.is_some(),
            Err(error) if error.raw_os_error() == Some(libc::ECHILD) => true,
            Err(error) => return Err(failed(error)),
        };
        // Pin the identity when visible (for the StillAlive set); a missing
        // entry proves nothing either way. The number is the child's while
        // it is unreaped, so the pin needs no mismatch check.
        if !gone
            && root_start.is_none()
            && let Some(alive) = child.unreaped()
            && let Ok(Some(entry)) = read_tree_entry(proc, alive.pid())
        {
            *root_start = Some(entry.starttime);
        }
        return Ok(gone);
    }
    let gone = match read_tree_entry(proc, root) {
        // A missing entry counts only in a view that shows at least this
        // process: an empty or wrong view must not make a live root gone.
        Ok(None) => {
            if read_tree_entry(proc, std::process::id())?.is_none() {
                return Err(format!(
                    "{} lists no entry for this process: incomplete view / 程序清單不完整",
                    proc.display()
                ));
            }
            true
        }
        Ok(Some(entry)) if !entry.live => true,
        Ok(Some(entry)) => match *root_start {
            None => {
                *root_start = Some(entry.starttime);
                false
            }
            Some(pinned) => pinned != entry.starttime,
        },
        Err(reason) => return Err(reason),
    };
    Ok(gone)
}

/// The process state byte (the field after the comm terminator) of raw
/// `stat` contents, for one thread's `<proc>/<pid>/task/<tid>/stat`.
#[cfg(target_os = "linux")]
fn task_state_byte(raw: &[u8]) -> Option<u8> {
    let end = raw.iter().rposition(|&byte| byte == b')')?;
    let rest = std::str::from_utf8(&raw[end + 1..]).ok()?;
    rest.split_whitespace().next()?.as_bytes().first().copied()
}

/// Whether every surviving thread of `pid` is stopped, from
/// `<proc>/<pid>/task`. The leader's own state never answers for the
/// other threads: it may have left (`Z`/`X`), or be stopped (`T`/`t`)
/// while others still run. A `Z`/`X` thread is gone and cannot fork, so it
/// counts as stopped; a vanished thread or task dir means the process is
/// going or gone, which also counts as stopped.
#[cfg(target_os = "linux")]
fn all_threads_stopped(proc: &std::path::Path, pid: u32) -> Result<bool, String> {
    use std::io::ErrorKind;
    let task_dir = proc.join(format!("{pid}/task"));
    let dir = match std::fs::read_dir(&task_dir) {
        Ok(dir) => dir,
        Err(error)
            if error.kind() == ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH) =>
        {
            return Ok(true);
        }
        Err(error) => {
            return Err(format!("cannot list {}: {error}", task_dir.display()));
        }
    };
    for (index, entry) in dir.enumerate() {
        if index == PROC_ROWS {
            return Err(format!("{} exceeds the thread limit", task_dir.display()));
        }
        let entry =
            entry.map_err(|error| format!("cannot list {}: {error}", task_dir.display()))?;
        let Some(tid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let raw = match std::fs::File::open(task_dir.join(format!("{tid}/stat")))
            .and_then(|file| read_bounded(file, STAT_BYTES))
        {
            Ok(raw) => raw,
            Err(error)
                if error.kind() == ErrorKind::NotFound
                    || error.raw_os_error() == Some(libc::ESRCH) =>
            {
                continue;
            }
            Err(error) => {
                return Err(format!("cannot read task stat of {pid}/{tid}: {error}"));
            }
        };
        match task_state_byte(&raw) {
            Some(b'T') | Some(b't') | Some(b'Z') | Some(b'X') => {}
            Some(_) => return Ok(false),
            None => return Err(format!("cannot parse task stat of {pid}/{tid}")),
        }
    }
    Ok(true)
}

/// Whether a live, identity-pinned entry is stopped: its leader is
/// stopped (`T`/`t`) or has left (`Z`/`X`), and every surviving thread is
/// stopped or gone. Anything else is still running.
#[cfg(target_os = "linux")]
fn entry_stopped(proc: &std::path::Path, pid: u32, entry: &TreeEntry) -> Result<bool, String> {
    match entry.state {
        b'T' | b't' | b'Z' | b'X' => all_threads_stopped(proc, pid),
        _ => Ok(false),
    }
}

/// Whether the root is stopped (or already gone). A live unstopped root
/// returns false; an unreadable one is an error.
#[cfg(target_os = "linux")]
fn root_stopped(
    proc: &std::path::Path,
    root: u32,
    root_start: Option<u64>,
) -> Result<bool, String> {
    match read_tree_entry(proc, root) {
        Ok(None) => Ok(true),
        Ok(Some(entry)) if !entry.live => Ok(true),
        Ok(Some(entry)) => match root_start {
            Some(pinned) if pinned == entry.starttime => entry_stopped(proc, root, &entry),
            Some(_) => Ok(true),
            // Unpinned live root: impossible (the caller pins first);
            // treat it as running, the safe direction.
            None => Ok(false),
        },
        Err(reason) => Err(reason),
    }
}

/// Whether every tracked process is stopped (or already gone). A live
/// unstopped process returns false; an unreadable one is an error.
#[cfg(target_os = "linux")]
fn all_tracked_stopped(
    proc: &std::path::Path,
    known: &std::collections::BTreeMap<u32, Known>,
) -> Result<bool, String> {
    for (&pid, pinned) in known.iter() {
        match read_tree_entry(proc, pid) {
            Ok(None) => {}
            Ok(Some(entry)) if !entry.live || entry.starttime != pinned.target.start() => {}
            Ok(Some(entry)) => {
                if !entry_stopped(proc, pid, &entry)? {
                    return Ok(false);
                }
            }
            Err(reason) => return Err(reason),
        }
    }
    Ok(true)
}

/// The tracked set of one [`end_via_scan`] call, kept over all its rounds
/// until the end: entries leave only by verified death, never because a
/// scan stopped re-finding them.
/// Our parent chain for adoption filtering. Unreadable means the
/// adoption cannot be proven safe.
#[cfg(target_os = "linux")]
fn walk_ancestors() -> Result<std::collections::HashSet<u32>, String> {
    crate::proc_ref::platform::self_ancestor_set()
        .ok_or_else(|| "cannot read the parent chain: incomplete view".to_owned())
}

#[cfg(target_os = "linux")]
struct ScanState<'a> {
    child: Option<&'a mut crate::reap::Waited>,
    proc: &'a std::path::Path,
    self_pid: u32,
    root: u32,
    root_start: Option<u64>,
    root_pin: Option<crate::proc_ref::ProcRef>,
    root_gone: bool,
    known: std::collections::BTreeMap<u32, Known>,
    empty_streak: u32,
    reap: bool,
}

/// What one scan-first round decided.
#[cfg(target_os = "linux")]
enum RoundOutcome {
    ProvenEmpty,
    Continue { found_new: bool },
}

#[cfg(target_os = "linux")]
impl<'a> ScanState<'a> {
    fn new(
        mut child: Option<&'a mut crate::reap::Waited>,
        root: u32,
        mut root_start: Option<u64>,
        root_pin: Option<crate::proc_ref::ProcRef>,
        proc: &'a std::path::Path,
        prior: &CompleteTreeMembers,
        reap: bool,
    ) -> Result<Self, String> {
        let self_pid = std::process::id();
        let mut known = std::collections::BTreeMap::new();
        // Adopt previously sighted processes before any signal, through
        // the one constructor: a dead one is dropped (never signaled,
        // never walked from), even where its number was recycled under
        // the same start tick. Portions: the prior arrives in pid order,
        // and each take releases past the bound at once, so the loop
        // never fills the table the adoptions still read from.
        let mut taker = crate::proc_ref::PinTaker::new();
        for (&pid, &start) in &prior.0 {
            if pid <= 1 || pid == self_pid || pid == root {
                continue;
            }
            // A member mid-change (setsid between the adoption's two
            // reads) refuses once and adopts on the retry with its new
            // row: bounded retries absorb the race, and only a member
            // that stays unprovable fails the look below.
            let mut target = None;
            for _ in 0..32 {
                target = crate::proc_ref::Signallable::adopt_recorded(pid, start);
                if target.is_some()
                    || !matches!(
                        crate::proc_ref::platform::read_stat_at(
                            std::path::Path::new("/proc"),
                            pid
                        ),
                        crate::proc_ref::platform::ReadOutcome::Present(row)
                            if row.live && row.start == start
                    )
                {
                    break;
                }
                std::thread::yield_now();
            }
            match target {
                Some(mut target) => {
                    taker.take(&mut target);
                    known.insert(
                        pid,
                        Known {
                            target,
                            depth: u32::MAX,
                        },
                    );
                }
                None => {
                    // Gone or recycled numbers are dropped. But an
                    // unreadable row is "cannot prove", not "gone":
                    // fail the look rather than treat it as empty.
                    if matches!(
                        crate::proc_ref::platform::read_stat_at(proc, pid),
                        crate::proc_ref::platform::ReadOutcome::Unreadable
                    ) {
                        return Err(format!(
                            "cannot adopt sighted process {pid}: stat unreadable"
                        ));
                    }
                    // So is a member that is still live under its
                    // recorded start on the real table after its
                    // retries: dropping it would hide a life. The
                    // adoption above runs on the real table too; the
                    // scanned view may simulate a recycled number.
                    if matches!(
                        crate::proc_ref::platform::read_stat_at(
                            std::path::Path::new("/proc"),
                            pid
                        ),
                        crate::proc_ref::platform::ReadOutcome::Present(row)
                            if row.live && row.start == start
                    ) {
                        return Err(format!(
                            "cannot adopt sighted process {pid}: still live, identity unproven"
                        ));
                    }
                }
            }
        }
        let root_gone = poll_root_gone(
            child.as_deref_mut(),
            proc,
            root,
            &mut root_start,
            reap,
            TreeEndMode::Drain,
            std::time::Instant::now(),
        )?;
        let mut root_pin = root_pin;
        if root_pin.is_none()
            && !root_gone
            && let Some(start) = root_start
        {
            root_pin = crate::proc_ref::ProcRef::from_live_entry_at(proc, root, start);
        }
        Ok(Self {
            child,
            proc,
            self_pid,
            root,
            root_start,
            root_pin,
            root_gone,
            known,
            empty_streak: 0,
            reap,
        })
    }

    /// One scan-first round: re-poll the root, re-validate the tracked set
    /// and adopt what the walk reaches. Only verified death shrinks the
    /// set; two consecutive scans with the root gone and nothing tracked
    /// prove the tree empty.
    fn scan_round(
        &mut self,
        registry: Option<&TreeRegistryShared>,
        mode: TreeEndMode,
        deadline: std::time::Instant,
    ) -> Result<RoundOutcome, String> {
        if !self.root_gone {
            self.root_gone = poll_root_gone(
                self.child.as_deref_mut(),
                self.proc,
                self.root,
                &mut self.root_start,
                self.reap,
                mode,
                deadline,
            )?;
        }
        if self.root_pin.is_none()
            && !self.root_gone
            && let Some(start) = self.root_start
        {
            self.root_pin =
                crate::proc_ref::ProcRef::from_live_entry_at(self.proc, self.root, start);
        }
        let mut seeds = std::collections::BTreeMap::new();
        for (&pid, known) in self.known.iter() {
            seeds.insert(
                pid,
                SeedInfo {
                    start: known.target.start(),
                    depth: known.depth,
                },
            );
        }
        // Serialize with the watcher's complete scans. A failed round
        // leaves the prior sightings available to the next close attempt.
        let mut registered = registry
            .map(|registry| registry.pids.lock().map_err(|err| err.to_string()))
            .transpose()?;
        if let Some(prior) = &registered {
            seeds.extend(prior.0.iter().map(|(&pid, &start)| {
                (
                    pid,
                    SeedInfo {
                        start,
                        depth: self.known.get(&pid).map_or(1, |known| known.depth),
                    },
                )
            }));
        }
        // Once the root is gone its number may belong to anyone: it is no
        // longer treated as the root (0 is never a member).
        let root = if self.root_gone { 0 } else { self.root };
        let outcome = scan_tree(self.proc, self.self_pid, root, self.root_start, &seeds)?;
        if let Some(prior) = &mut registered {
            **prior = outcome.members();
        }
        drop(registered);
        self.known
            .retain(|pid, known| known_retained(known.target.start(), outcome.live.get(pid)));
        // Portions: retained pins count as taken, so the adoptions below
        // never fill the table the adoption reads still need.
        let mut taker = crate::proc_ref::PinTaker::new();
        for known in self.known.values() {
            taker.observe(&known.target);
        }
        // The streak counts from the live set of this scan: a live member
        // whose adoption is refused still counts, even though it never
        // lands in the tracked set.
        let scanned_empty = outcome.live.is_empty();
        for (pid, seed) in outcome.live {
            match self.known.get_mut(&pid) {
                Some(known) => {
                    known.depth = known.depth.min(seed.depth);
                }
                None => {
                    // Adopted by identity: the walk validated (pid, start)
                    // against one snapshot, and the adoption re-proves the
                    // current holder before any signal.
                    if let Some(mut target) =
                        crate::proc_ref::Signallable::adopt_recorded(pid, seed.start)
                    {
                        taker.take(&mut target);
                        self.known.insert(
                            pid,
                            Known {
                                target,
                                depth: seed.depth,
                            },
                        );
                    }
                }
            }
        }
        // Members past the bound verify by number from here on.
        crate::proc_ref::trim_pins_to_bound(self.known.values_mut().map(|known| &mut known.target));
        if self.root_gone && self.known.is_empty() && scanned_empty {
            self.empty_streak += 1;
            if self.empty_streak >= 2 {
                return Ok(RoundOutcome::ProvenEmpty);
            }
        } else {
            self.empty_streak = 0;
        }
        Ok(RoundOutcome::Continue {
            found_new: outcome.found_new,
        })
    }

    /// The deadline never falls between the two empty scans that prove the end:
    /// callers poll in short slices, and on a host with thousands of processes
    /// one scan takes longer than a slice, so the proof would never come.
    fn out_of_time(&self, deadline: std::time::Instant) -> bool {
        self.empty_streak == 0 && std::time::Instant::now() >= deadline
    }

    /// Signal the root (only while it is still ours: unreaped with a
    /// live pin, re-verified immediately before through the pin) and
    /// every tracked process, root-down.
    fn signal_all(&self, signal: rustix::process::Signal) {
        if !self.root_gone
            && let Some(pinned) = &self.root_pin
            && let Some(root) =
                crate::proc_ref::Signallable::adopt_recorded(pinned.pid(), pinned.start())
        {
            root.signal(signal);
        }
        let mut ordered: Vec<(u32, u32)> = self
            .known
            .iter()
            .map(|(&pid, known)| (known.depth, pid))
            .collect();
        ordered.sort_unstable();
        for (_, pid) in ordered {
            if let Some(known) = self.known.get(&pid) {
                signal_known(known, signal);
            }
        }
    }

    /// The still (possibly) live set for the caller to carry into its next
    /// attempt: the root while unreaped plus every tracked process.
    /// Proven by this call's own scans: the root under its pinned start,
    /// every tracked process under its held identity.
    fn still_alive(&self) -> CompleteTreeMembers {
        let mut alive = std::collections::BTreeMap::new();
        if !self.root_gone
            && let Some(start) = self.root_start
            && let Some(root) = crate::proc_ref::Signallable::adopt_recorded(self.root, start)
        {
            alive.insert(root.pid(), root.start());
        }
        for known in self.known.values() {
            alive.insert(known.target.pid(), known.target.start());
        }
        CompleteTreeMembers(alive)
    }

    fn all_stopped(&self) -> Result<bool, String> {
        let root = self.root_gone || root_stopped(self.proc, self.root, self.root_start)?;
        Ok(root && all_tracked_stopped(self.proc, &self.known)?)
    }
}

/// End the tree without a cgroup: stop it first (SIGSTOP from the root
/// down, repeated until the tree is verified stopped both before and
/// after a scan that finds nothing new), then kill (re-entering the stop
/// phase whenever a scan sights something new), then scan until two
/// scans in a row find nothing. Every round scans before signaling, so
/// children are collected before a signal can orphan them.
#[cfg(target_os = "linux")]
fn end_via_scan(
    child: Option<&mut crate::reap::Waited>,
    root: u32,
    root_pin: Option<crate::proc_ref::ProcRef>,
    proc: &std::path::Path,
    options: &TreeEndOptions,
    registry: Option<&TreeRegistryShared>,
) -> TreeEndVerdict {
    use rustix::process::Signal;
    let root_start = registry
        .and_then(|registry| registry.root_start)
        .or_else(|| root_pin.map(|pinned| pinned.start()));
    let mut state = match ScanState::new(
        child,
        root,
        root_start,
        root_pin,
        proc,
        options.prior,
        options.reap_root,
    ) {
        Ok(state) => state,
        Err(reason) => return TreeEndVerdict::NotProvable(reason),
    };
    let deadline = options.deadline;
    let pause = |deadline: std::time::Instant| {
        std::thread::sleep(
            deadline
                .saturating_duration_since(std::time::Instant::now())
                .min(std::time::Duration::from_millis(5)),
        );
    };
    // Take a complete scan before permitting the reap path to end group
    // members. Every round, including the verdict round, scans after any
    // such signal.
    let mut group_mode = TreeEndMode::Drain;
    if options.mode == TreeEndMode::Kill {
        // The stop phase runs until the tree is verified stopped both
        // before and after a scan that finds nothing new (a child born
        // between the scan and a single stopped check must not slip into
        // the kill phase unstopped). The kill phase drops back to the
        // stop phase whenever it sights something new, so newborns are
        // frozen before they are killed.
        'stop: loop {
            loop {
                let stopped_before = match state.all_stopped() {
                    Ok(stopped) => stopped,
                    Err(reason) => return TreeEndVerdict::NotProvable(reason),
                };
                let found_new = match state.scan_round(registry, group_mode, deadline) {
                    Ok(RoundOutcome::ProvenEmpty) => return TreeEndVerdict::ProvenEmpty,
                    Ok(RoundOutcome::Continue { found_new }) => found_new,
                    Err(reason) => return TreeEndVerdict::NotProvable(reason),
                };
                if state.out_of_time(deadline) {
                    return TreeEndVerdict::StillAlive(state.still_alive());
                }
                group_mode = TreeEndMode::Kill;
                let stopped_after = match state.all_stopped() {
                    Ok(stopped) => stopped,
                    Err(reason) => return TreeEndVerdict::NotProvable(reason),
                };
                if !found_new && stopped_before && stopped_after {
                    break;
                }
                state.signal_all(Signal::STOP);
                pause(deadline);
            }
            loop {
                let found_new = match state.scan_round(registry, group_mode, deadline) {
                    Ok(RoundOutcome::ProvenEmpty) => return TreeEndVerdict::ProvenEmpty,
                    Ok(RoundOutcome::Continue { found_new }) => found_new,
                    Err(reason) => return TreeEndVerdict::NotProvable(reason),
                };
                if state.out_of_time(deadline) {
                    return TreeEndVerdict::StillAlive(state.still_alive());
                }
                if found_new {
                    continue 'stop;
                }
                state.signal_all(Signal::KILL);
                pause(deadline);
            }
        }
    } else {
        loop {
            match state.scan_round(registry, TreeEndMode::Drain, deadline) {
                Ok(RoundOutcome::ProvenEmpty) => return TreeEndVerdict::ProvenEmpty,
                Ok(RoundOutcome::Continue { .. }) => {}
                Err(reason) => return TreeEndVerdict::NotProvable(reason),
            }
            if state.out_of_time(deadline) {
                return TreeEndVerdict::StillAlive(state.still_alive());
            }
            pause(deadline);
        }
    }
}

/// Whether the cgroup subtree holds any live process, from its
/// `cgroup.events` (`populated` counts the cgroup and its descendants). A
/// missing or unparsable file is an error, never "empty".
#[cfg(target_os = "linux")]
pub(crate) fn cgroup_populated(cgroup: &std::path::Path) -> Result<bool, String> {
    use std::io::Read as _;
    let events = cgroup.join("cgroup.events");
    let mut text = String::new();
    let bytes = std::fs::File::open(&events)
        .and_then(|file| file.take(257).read_to_string(&mut text))
        .map_err(|error| format!("cannot read {}: {error}", events.display()))?;
    if bytes > 256 {
        return Err(format!(
            "{} exceeds the population record limit",
            events.display()
        ));
    }
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("populated") {
            return match value.trim() {
                "0" => Ok(false),
                "1" => Ok(true),
                other => Err(format!(
                    "{} has unparsable populated entry: {other}",
                    events.display()
                )),
            };
        }
    }
    Err(format!("{} has no populated entry", events.display()))
}

/// Every thread id listed in the cgroup subtree's `cgroup.threads` files:
/// the members to kill where `cgroup.kill` is missing. Vanished subdirs
/// are skipped (removed empty); anything else unreadable is an error.
#[cfg(target_os = "linux")]
fn cgroup_thread_ids(cgroup: &std::path::Path) -> Result<Vec<u32>, String> {
    cgroup_ids(cgroup, "cgroup.threads")
}

#[cfg(target_os = "linux")]
pub(crate) fn cgroup_process_ids(cgroup: &std::path::Path) -> Result<Vec<u32>, String> {
    cgroup_ids(cgroup, "cgroup.procs")
}

#[cfg(target_os = "linux")]
fn cgroup_ids(cgroup: &std::path::Path, file: &str) -> Result<Vec<u32>, String> {
    use std::io::{ErrorKind, Read as _};
    const MAX_ROWS: usize = 65_536;
    const MAX_BYTES: u64 = (MAX_ROWS * 11) as u64;
    let mut dirs = vec![cgroup.to_path_buf()];
    let mut seen = 0;
    let mut members = Vec::new();
    while let Some(dir) = dirs.pop() {
        let listing = dir.join(file);
        let mut text = String::new();
        match std::fs::File::open(&listing)
            .and_then(|f| f.take(MAX_BYTES + 1).read_to_string(&mut text))
        {
            Ok(n) if n as u64 <= MAX_BYTES => {
                for word in text.split_ascii_whitespace() {
                    if members.len() == MAX_ROWS {
                        return Err("cgroup member list exceeds limit".into());
                    }
                    members.push(
                        word.parse()
                            .map_err(|_| format!("malformed {}", listing.display()))?,
                    );
                }
            }
            Ok(_) => return Err("cgroup member list exceeds limit".into()),
            Err(error) if error.kind() == ErrorKind::NotFound && dir != cgroup => continue,
            // In a threaded subtree the domain's cgroup.procs lists its
            // processes. Reading the same file in its threaded children
            // is unsupported by the kernel.
            Err(error)
                if file == "cgroup.procs"
                    && error.kind() == ErrorKind::Unsupported
                    && dir != cgroup => {}
            Err(error) => return Err(format!("cannot read {}: {error}", listing.display())),
        }
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound && dir != cgroup => continue,
            Err(error) => return Err(format!("cannot list {}: {error}", dir.display())),
        };
        for entry in entries {
            if seen == MAX_ROWS {
                return Err("cgroup directory walk exceeds limit".into());
            }
            seen += 1;
            let entry = entry.map_err(|error| format!("cannot list {}: {error}", dir.display()))?;
            if entry
                .file_type()
                .map_err(|error| error.to_string())?
                .is_dir()
            {
                dirs.push(entry.path());
            }
        }
    }
    members.sort_unstable();
    members.dedup();
    Ok(members)
}

/// The live members of a cgroup subtree, each adopted signallable bound
/// to the cgroup, to name the survivors of a tree that was not proven
/// empty.
#[cfg(target_os = "linux")]
fn cgroup_members(
    cgroup: &std::path::Path,
    proc: &std::path::Path,
    self_pid: u32,
) -> Result<Vec<crate::proc_ref::Signallable>, String> {
    let mut members = Vec::new();
    // Portions: each take releases past the bound at once, so the loop
    // never fills the table the adoption reads still need.
    let mut taker = crate::proc_ref::PinTaker::new();
    for tid in cgroup_thread_ids(cgroup)? {
        if tid <= 1 || tid == self_pid {
            continue;
        }
        if let Some(entry) = read_tree_entry(proc, tid)?
            && entry.live
        {
            let expect = crate::proc_ref::Membership {
                pgid: entry.pgid,
                session: entry.session,
                start: crate::proc_ref::StartProof::Seen(entry.starttime),
            };
            if let Some(mut adopted) =
                crate::proc_ref::Signallable::adopt(tid, &expect, Some(cgroup))
            {
                taker.take(&mut adopted);
                members.push(adopted);
            }
        }
    }
    Ok(members)
}

/// Stop a cgroup without `cgroup.kill`: freeze it, then SIGKILL the frozen
/// members found through the cgroup itself (never through a process
/// scan). Survivors stay frozen: contained, and honestly reported.
#[cfg(target_os = "linux")]
fn cgroup_freeze_kill(
    cgroup: &std::path::Path,
    proc: &std::path::Path,
    self_pid: u32,
) -> Result<(), String> {
    let freeze = cgroup.join("cgroup.freeze");
    std::fs::write(&freeze, "1")
        .map_err(|error| format!("cannot write {}: {error}", freeze.display()))?;
    for tid in cgroup_thread_ids(cgroup)? {
        if tid <= 1 || tid == self_pid {
            continue;
        }
        // Adopt by cgroup membership, proven like any scan hit: a number
        // that changed holder since the listing is never signaled.
        let row = match read_tree_entry(proc, tid) {
            Ok(Some(entry)) if entry.live => entry,
            Ok(_) => continue,
            Err(reason) => return Err(reason),
        };
        let expect = crate::proc_ref::Membership {
            pgid: row.pgid,
            session: row.session,
            start: crate::proc_ref::StartProof::Seen(row.starttime),
        };
        if let Some(target) = crate::proc_ref::Signallable::adopt(tid, &expect, Some(cgroup)) {
            target.signal(rustix::process::Signal::KILL);
        }
    }
    Ok(())
}

/// End the tree through its dedicated cgroup: stop the whole cgroup at
/// once (`cgroup.kill`, freezing first where kill is missing), then prove
/// it empty. Proof needs two consecutive `populated 0` reads AND the
/// root reaped: a live unreaped root is honestly reported, never
/// "empty", however the counters read. No process scan is used:
/// membership is by cgroup construction, so orphans cannot escape
/// observation. The cgroup must contain exactly this tree, root
/// included; any unreadable control file is honestly reported, never
/// "empty".
#[cfg(target_os = "linux")]
fn end_via_cgroup(
    mut child: Option<&mut crate::reap::Waited>,
    root: u32,
    root_start: Option<u64>,
    proc: &std::path::Path,
    cgroup: &std::path::Path,
    options: &TreeEndOptions,
) -> TreeEndVerdict {
    let self_pid = std::process::id();
    let has_kill = cgroup.join("cgroup.kill").is_file();
    let has_freeze = cgroup.join("cgroup.freeze").is_file();
    if options.mode == TreeEndMode::Kill && !has_kill && !has_freeze {
        return TreeEndVerdict::NotProvable(format!(
            "{} has neither cgroup.kill nor cgroup.freeze",
            cgroup.display()
        ));
    }
    let stop = || -> Result<(), String> {
        if has_kill {
            let kill = cgroup.join("cgroup.kill");
            std::fs::write(&kill, "1")
                .map_err(|error| format!("cannot write {}: {error}", kill.display()))?;
        } else {
            cgroup_freeze_kill(cgroup, proc, self_pid)?;
        }
        Ok(())
    };
    // Nothing is signaled past the deadline, the first stop included.
    if options.mode == TreeEndMode::Kill
        && std::time::Instant::now() < options.deadline
        && let Err(reason) = stop()
    {
        return TreeEndVerdict::NotProvable(reason);
    }
    let mut root_start = root_start;
    let mut root_gone = match poll_root_gone(
        child.as_deref_mut(),
        proc,
        root,
        &mut root_start,
        options.reap_root,
        options.mode,
        options.deadline,
    ) {
        Ok(gone) => gone,
        Err(reason) => return TreeEndVerdict::NotProvable(reason),
    };
    let deadline = options.deadline;
    let mut empty_streak = 0u32;
    loop {
        if !root_gone {
            match poll_root_gone(
                child.as_deref_mut(),
                proc,
                root,
                &mut root_start,
                options.reap_root,
                options.mode,
                deadline,
            ) {
                Ok(gone) => root_gone = gone,
                Err(reason) => return TreeEndVerdict::NotProvable(reason),
            }
        }
        match cgroup_populated(cgroup) {
            Ok(false) if root_gone => {
                empty_streak += 1;
                if empty_streak >= 2 {
                    return TreeEndVerdict::ProvenEmpty;
                }
            }
            Ok(_) => empty_streak = 0,
            Err(reason) => return TreeEndVerdict::NotProvable(reason),
        }
        if empty_streak == 0 && std::time::Instant::now() >= deadline {
            // Name the survivors; an empty set would read as nothing left.
            let (mut alive, unlisted) = match cgroup_members(cgroup, proc, self_pid) {
                Ok(members) => (members, None),
                Err(reason) => (Vec::new(), Some(reason)),
            };
            // The wait says it still runs even where no view shows it:
            // adopt it under its pinned start where known, else as the
            // current holder where a handle owns it.
            if !root_gone {
                let adopted = match root_start {
                    Some(start) => crate::proc_ref::Signallable::adopt_recorded(root, start),
                    None if child.is_some() => {
                        crate::proc_ref::Signallable::adopt_current_holder(root)
                    }
                    None => None,
                };
                if let Some(adopted) = adopted {
                    alive.push(adopted);
                }
            }
            if alive.is_empty() {
                return TreeEndVerdict::NotProvable(unlisted.unwrap_or_else(|| {
                    format!(
                        "{} was not proven empty in time / 未能在期限內證明 cgroup 已清空",
                        cgroup.display()
                    )
                }));
            }
            return TreeEndVerdict::StillAlive(CompleteTreeMembers(
                alive
                    .iter()
                    .map(|adopted| (adopted.pid(), adopted.start()))
                    .collect(),
            ));
        }
        // Re-assert the stop every round: a member could have forked after
        // the kill. Past the deadline nothing more is written to an
        // already-empty cgroup: the proof scans below only look.
        if options.mode == TreeEndMode::Kill
            && (empty_streak == 0 || std::time::Instant::now() < deadline)
            && let Err(reason) = stop()
        {
            return TreeEndVerdict::NotProvable(reason);
        }
        std::thread::sleep(
            deadline
                .saturating_duration_since(std::time::Instant::now())
                .min(std::time::Duration::from_millis(5)),
        );
    }
}

/// How often a [`TreeRegistry`] re-scans the tree. A descendant born and
/// reparented away within one gap is never recorded; 25 ms keeps that
/// window small without loading the host.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const REGISTRY_SCAN_MS: u64 = 25;

#[cfg(target_os = "linux")]
pub(crate) struct OwnedCgroup {
    root: u32,
    start: u64,
    events: std::fs::File,
    kill: std::fs::File,
}

#[cfg(target_os = "linux")]
impl OwnedCgroup {
    pub(crate) fn open(root: u32, start: u64, unit: &str) -> Option<Self> {
        use rustix::fs::{Mode, OFlags, open, openat};
        use std::io::Read as _;
        if root <= 1 || root == std::process::id() || !crate::scope_unit::is_own_unit(unit) {
            return None;
        }
        let read = OFlags::RDONLY | OFlags::CLOEXEC;
        let directory = read | OFlags::DIRECTORY;
        let proc = std::path::Path::new("/proc");
        let process = open(proc.join(root.to_string()), directory, Mode::empty()).ok()?;
        let mut stat = Vec::new();
        std::fs::File::from(openat(&process, "stat", read, Mode::empty()).ok()?)
            .take(4096)
            .read_to_end(&mut stat)
            .ok()?;
        if parse_tree_entry(&stat, proc, root).ok()?.starttime != start {
            return None;
        }
        let mut membership = String::new();
        std::fs::File::from(openat(&process, "cgroup", read, Mode::empty()).ok()?)
            .take(4096)
            .read_to_string(&mut membership)
            .ok()?;
        let relative = std::path::Path::new(membership.strip_prefix("0::/")?.strip_suffix('\n')?);
        if !relative
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
            || relative.file_name()?.to_str()?.strip_suffix(".scope")? != unit
        {
            return None;
        }
        let dir = open(
            std::path::Path::new("/sys/fs/cgroup").join(relative),
            directory,
            Mode::empty(),
        )
        .ok()?;
        let events = openat(&dir, "cgroup.events", read, Mode::empty())
            .ok()?
            .into();
        let kill = openat(
            &dir,
            "cgroup.kill",
            OFlags::WRONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?
        .into();
        Some(Self {
            root,
            start,
            events,
            kill,
        })
    }

    pub(crate) fn populated(&self) -> std::io::Result<bool> {
        use std::os::unix::fs::FileExt as _;
        let mut bytes = [0; 256];
        let count = match self.events.read_at(&mut bytes, 0) {
            Ok(count) => count,
            // The kernel only removes a cgroup after its subtree empties.
            // This descriptor still names the original cgroup.
            Err(error) if error.raw_os_error() == Some(libc::ENODEV) => return Ok(false),
            Err(error) => return Err(error),
        };
        match bytes[..count].split(|byte| *byte == b'\n').next() {
            Some(b"populated 0") => Ok(false),
            Some(b"populated 1") => Ok(true),
            _ => Err(std::io::Error::other("cgroup population is unreadable")),
        }
    }

    pub(crate) fn end(
        &self,
        child: &mut crate::reap::Waited,
        options: &TreeEndOptions,
    ) -> TreeEndVerdict {
        use std::os::unix::fs::FileExt as _;
        self.end_with_stop(child, options, || self.kill.write_at(b"1", 0))
    }

    fn end_with_stop(
        &self,
        child: &mut crate::reap::Waited,
        options: &TreeEndOptions,
        mut stop: impl FnMut() -> std::io::Result<usize>,
    ) -> TreeEndVerdict {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        use std::time::{Duration, Instant};
        if child.id_for_words() != self.root {
            return TreeEndVerdict::NotProvable("cgroup root identity mismatch".into());
        }
        let mut signalled = false;
        let mut start = Some(self.start);
        loop {
            let populated = match self.populated() {
                Ok(populated) => populated,
                Err(error) => return TreeEndVerdict::NotProvable(error.to_string()),
            };
            if !populated {
                match poll_root_gone(
                    None,
                    std::path::Path::new("/proc"),
                    child.id_for_words(),
                    &mut start,
                    false,
                    TreeEndMode::Drain,
                    options.deadline,
                ) {
                    Ok(true) if !options.reap_root => return TreeEndVerdict::ProvenEmpty,
                    Ok(true) => match child.try_wait() {
                        Ok(Some(_)) => return TreeEndVerdict::ProvenEmpty,
                        Ok(None) => {}
                        Err(error) => return TreeEndVerdict::NotProvable(error.to_string()),
                    },
                    Ok(false) => {}
                    Err(reason) => return TreeEndVerdict::NotProvable(reason),
                }
            } else if options.mode == TreeEndMode::Kill
                && !signalled
                && Instant::now() < options.deadline
            {
                match stop() {
                    Ok(1) => signalled = true,
                    Err(error)
                        if matches!(error.raw_os_error(), Some(libc::ENODEV | libc::ENOENT)) =>
                    {
                        // The scope can be removed after the populated read and
                        // before this write. Recheck the original events handle;
                        // the failed write alone is not proof of an empty tree.
                        let remaining = options.deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            return TreeEndVerdict::NotProvable(
                                "cgroup or its root was still live at the deadline".into(),
                            );
                        }
                        std::thread::sleep(remaining.min(Duration::from_millis(5)));
                        continue;
                    }
                    _ => {
                        return TreeEndVerdict::NotProvable(
                            "could not stop the owned cgroup".into(),
                        );
                    }
                }
            }
            let remaining = options.deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return TreeEndVerdict::NotProvable(
                    "cgroup or its root was still live at the deadline".into(),
                );
            }
            if !populated {
                // The cgroup drained before its direct child became waitable.
                std::thread::sleep(remaining.min(Duration::from_millis(5)));
                continue;
            }
            let timeout = Timespec {
                tv_sec: remaining.as_secs() as i64,
                tv_nsec: remaining.subsec_nanos().into(),
            };
            if let Err(error) = poll(
                &mut [PollFd::new(&self.events, PollFlags::PRI)],
                Some(&timeout),
            ) && error != rustix::io::Errno::INTR
            {
                return TreeEndVerdict::NotProvable(error.to_string());
            }
        }
    }

    pub(crate) fn reap(
        &self,
        child: &mut crate::reap::Waited,
        deadline: std::time::Instant,
    ) -> Result<crate::process_group::GroupCloseReport, wefton_foundation::core_error::WeftonError>
    {
        use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
        if child.id_for_words() != self.root || !matches!(self.populated(), Ok(false)) {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "cgroup cleanup unconfirmed".into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("cleanup_unconfirmed".into()),
                )]
                .into(),
            });
        }
        crate::process_group::finish_empty_scope(child, self.start, deadline)
    }
}

#[cfg(target_os = "linux")]
#[derive(Debug, Default)]
pub(crate) struct ActivityTree {
    members: std::collections::BTreeMap<u32, u64>,
    needs_full_look: bool,
}

#[cfg(target_os = "linux")]
impl ActivityTree {
    pub(crate) fn child_names(&self, root: u32) -> Result<Vec<String>, String> {
        self.members
            .iter()
            .filter(|&(&pid, _)| pid != root)
            .map(|(&pid, &start)| activity_name(pid, Some(start)))
            .collect()
    }

    pub(crate) fn cpu_ticks(
        &self,
        parse: impl Fn(&[u8]) -> Option<(u64, u64)>,
    ) -> impl Iterator<Item = (u64, u64)> {
        self.members.iter().filter_map(move |(&pid, &start)| {
            let stat = activity_stat(pid).ok()?;
            let (now, ticks) = parse(&stat)?;
            (start == now).then_some((start, ticks))
        })
    }

    #[cfg(test)]
    pub(crate) fn members(&self) -> impl Iterator<Item = (u32, u64)> + '_ {
        self.members.iter().map(|(&pid, &start)| (pid, start))
    }

    pub(crate) fn needs_full_look(&self) -> bool {
        self.needs_full_look
    }
}

#[cfg(target_os = "linux")]
const FULL_ACTIVITY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

#[cfg(target_os = "linux")]
fn activity_fallback_due(root: u32, start: u64, now: std::time::Instant) -> bool {
    use std::collections::BTreeMap;
    use std::sync::{LazyLock, Mutex};
    use std::time::Instant;
    type ScanTimes = BTreeMap<(u32, u64), Instant>;
    static LAST: LazyLock<Mutex<ScanTimes>> = LazyLock::new(|| Mutex::new(BTreeMap::new()));
    const MAX_TRACKED: usize = 4096;

    let Ok(mut last) = LAST.lock() else {
        return false;
    };
    if last.len() >= MAX_TRACKED {
        last.retain(|_, at| now.saturating_duration_since(*at) < FULL_ACTIVITY_INTERVAL);
    }
    if last.len() >= MAX_TRACKED
        || last
            .get(&(root, start))
            .is_some_and(|at| now.saturating_duration_since(*at) < FULL_ACTIVITY_INTERVAL)
    {
        return false;
    }
    last.insert((root, start), now);
    true
}

#[cfg(target_os = "linux")]
fn resolve_activity(
    walk: std::io::Result<ActivityTree>,
    due: impl FnOnce() -> bool,
    full: impl FnOnce() -> Result<ActivityTree, String>,
) -> Result<ActivityTree, String> {
    if walk.as_ref().map_or(true, |read| read.needs_full_look) && due() {
        return full();
    }
    walk.map_err(|error| error.to_string())
}

/// Read activity evidence. Full activity scans are rate-limited per root
/// incarnation. Teardown and limits take their own complete scans.
#[cfg(target_os = "linux")]
pub(crate) fn observe_descendants(root: u32, start: u64) -> Result<ActivityTree, String> {
    if root <= 1 || root == std::process::id() {
        return Ok(ActivityTree::default());
    }
    let proc = std::path::Path::new("/proc");
    static HAS_CHILDREN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let enabled = *HAS_CHILDREN.get_or_init(|| {
        !matches!(
            std::fs::File::open("/proc/thread-self/children"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound
        )
    });
    let watch = if enabled {
        watch_descendants_at(proc, root, start)
    } else {
        Err(std::io::Error::other(
            "proc task children files unavailable",
        ))
    };
    resolve_activity(
        watch,
        || activity_fallback_due(root, start, std::time::Instant::now()),
        || full_activity_at(proc, std::process::id(), root, start),
    )
}

#[cfg(target_os = "linux")]
fn full_activity_at(
    proc: &std::path::Path,
    self_pid: u32,
    root: u32,
    start: u64,
) -> Result<ActivityTree, String> {
    let scan = scan_tree(proc, self_pid, root, Some(start), &Default::default())?;
    let mut members = scan
        .live
        .into_iter()
        .map(|(pid, seed)| (pid, seed.start))
        .collect::<std::collections::BTreeMap<_, _>>();
    if scan.root_live {
        members.insert(root, start);
    }
    Ok(ActivityTree {
        members,
        needs_full_look: false,
    })
}

/// Walk only the descendants of the still-valid root. A proc directory
/// descriptor ties each process's reads to the same incarnation.
#[cfg(target_os = "linux")]
pub(crate) fn watch_descendants_at(
    proc: &std::path::Path,
    root: u32,
    start: u64,
) -> std::io::Result<ActivityTree> {
    use rustix::fs::{Dir, Mode, OFlags, open, openat};
    use std::collections::HashSet;
    use std::io::{Error, ErrorKind};
    use std::os::fd::OwnedFd;

    const MAX_PROCESSES: usize = 65_536;
    fn children(
        dir: &OwnedFd,
        path: &str,
        parent: u32,
        queue: &mut Vec<(u32, Option<u64>, u32)>,
    ) -> std::io::Result<bool> {
        let bytes = match read_proc_at(dir, path, (MAX_PROCESSES * 11) as u64) {
            Ok(bytes) => bytes,
            Err(error) if vanished(&error) => return Ok(true),
            Err(error) => return Err(error),
        };
        let text = std::str::from_utf8(&bytes).map_err(Error::other)?;
        for word in text.split_ascii_whitespace() {
            if queue.len() == MAX_PROCESSES {
                return Err(Error::other("tree exceeds watch limit"));
            }
            queue.push((word.parse().map_err(Error::other)?, None, parent));
        }
        // Kernel children iteration can skip a live sibling if a previous
        // one exits, even if every PID the listing returned still exists.
        Ok(!bytes.is_empty())
    }
    fn vanished(error: &Error) -> bool {
        error.kind() == ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
    }

    let self_pid = std::process::id();
    let mut seen = HashSet::new();
    let mut found = ActivityTree::default();
    let mut queue = vec![(root, Some(start), 0)];
    let mut examined = 0;
    while let Some((pid, start, parent)) = queue.pop() {
        examined += 1;
        if examined > MAX_PROCESSES {
            return Err(Error::other("tree exceeds watch limit"));
        }
        if pid <= 1 || pid == self_pid || seen.contains(&pid) {
            continue;
        }
        let mode = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY;
        let dir = match open(proc.join(pid.to_string()), mode, Mode::empty()) {
            Ok(dir) => dir,
            Err(rustix::io::Errno::NOENT | rustix::io::Errno::SRCH) => {
                found.needs_full_look = true;
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let raw = match read_proc_at(&dir, "stat", STAT_BYTES) {
            Ok(raw) => raw,
            Err(error) if vanished(&error) => {
                found.needs_full_look = true;
                continue;
            }
            Err(error) => return Err(error),
        };
        let entry = parse_tree_entry(&raw, proc, pid).map_err(Error::other)?;
        if !entry.live
            || !start.map_or_else(|| entry.ppid == parent, |start| entry.starttime == start)
        {
            found.needs_full_look = true;
            continue;
        }
        seen.insert(pid);
        found.members.insert(pid, entry.starttime);
        if entry.threads == 1 {
            found.needs_full_look |=
                children(&dir, &format!("task/{pid}/children"), pid, &mut queue)?;
        } else {
            // A thread can exit and hand its children to a sibling whose
            // listing has already been read.
            found.needs_full_look = true;
            let task = match openat(&dir, "task", mode, Mode::empty()) {
                Ok(task) => task,
                Err(rustix::io::Errno::NOENT | rustix::io::Errno::SRCH) => continue,
                Err(error) => return Err(error.into()),
            };
            let threads = match Dir::read_from(&task) {
                Ok(threads) => threads,
                Err(rustix::io::Errno::NOENT | rustix::io::Errno::SRCH) => continue,
                Err(error) => return Err(error.into()),
            };
            for (count, thread) in threads.enumerate() {
                if count == MAX_PROCESSES {
                    return Err(Error::other("thread list exceeds watch limit"));
                }
                let thread = match thread {
                    Ok(thread) => thread,
                    Err(rustix::io::Errno::NOENT | rustix::io::Errno::SRCH) => continue,
                    Err(error) => return Err(error.into()),
                };
                let Ok(tid) = thread
                    .file_name()
                    .to_str()
                    .unwrap_or_default()
                    .parse::<u32>()
                else {
                    continue;
                };
                found.needs_full_look |=
                    children(&task, &format!("{tid}/children"), pid, &mut queue)?;
            }
        }
    }
    Ok(found)
}

#[cfg(target_os = "linux")]
pub(crate) fn activity_stat(pid: u32) -> std::io::Result<Vec<u8>> {
    read_bounded(
        std::fs::File::open(format!("/proc/{pid}/stat"))?,
        STAT_BYTES,
    )
}

#[cfg(target_os = "linux")]
pub(crate) fn activity_name(pid: u32, start: Option<u64>) -> Result<String, String> {
    use rustix::fs::{Mode, OFlags, open};
    let proc = std::path::Path::new("/proc");
    let dir = open(
        proc.join(pid.to_string()),
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY,
        Mode::empty(),
    )
    .map_err(|error| error.to_string())?;
    if let Some(start) = start {
        let stat = read_proc_at(&dir, "stat", STAT_BYTES).map_err(|error| error.to_string())?;
        let entry = parse_tree_entry(&stat, proc, pid)?;
        if !entry.live || entry.starttime != start {
            return Err("activity member identity changed".into());
        }
    }
    let name = read_proc_at(&dir, "comm", 4096).map_err(|error| error.to_string())?;
    Ok(String::from_utf8_lossy(&name).trim_end().to_string())
}

/// Descendants sighted while the tree runs, pinned by start time. Parent
/// links break when a process is reparented (its parent died), so a kill
/// that only walks the live tree cannot see processes orphaned before it
/// starts. Watching from spawn keeps the membership that outlives the
/// links: at kill time [`end_contained_tree`] takes the snapshot as
/// [`TreeEndOptions::prior`]. Every scan validates its seeds, so a
/// recycled number is dropped instead of seeding strangers, and dead
/// entries are pruned rather than kept.
pub struct TreeRegistry {
    shared: std::sync::Arc<TreeRegistryShared>,
    worker: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
}

struct TreeRegistryShared {
    root: u32,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    root_start: Option<u64>,
    stop: std::sync::atomic::AtomicBool,
    pids: std::sync::Mutex<CompleteTreeMembers>,
    #[cfg(target_os = "linux")]
    unit: Option<String>,
    #[cfg(target_os = "linux")]
    scope: std::sync::OnceLock<OwnedCgroup>,
}

#[cfg(target_os = "linux")]
impl TreeRegistryShared {
    fn scope(&self) -> Option<&OwnedCgroup> {
        if let Some(scope) = self.scope.get() {
            return Some(scope);
        }
        let scope = OwnedCgroup::open(self.root, self.root_start?, self.unit.as_deref()?)?;
        let _ = self.scope.set(scope);
        self.scope.get()
    }
}

impl TreeRegistry {
    /// Start watching the descendants of `root`. The first scan runs at
    /// once (on the worker thread), then at most [`REGISTRY_SCAN_MS`]
    /// milliseconds apart while the tree is live. Dropping the registry
    /// wakes the worker and joins it.
    pub fn watch(root: u32) -> Self {
        Self::watch_scoped(root, None)
    }

    /// A check launched into its own expected systemd scope. After the
    /// kernel confirms placement there is no need to sample a PID tree.
    pub fn watch_scoped(root: u32, _unit: Option<&str>) -> Self {
        #[cfg(target_os = "linux")]
        let root_start = match read_tree_entry(std::path::Path::new("/proc"), root) {
            Ok(Some(entry)) if entry.live => Some(entry.starttime),
            _ => None,
        };
        #[cfg(not(target_os = "linux"))]
        let root_start = None;
        let shared = std::sync::Arc::new(TreeRegistryShared {
            root,
            root_start,
            stop: std::sync::atomic::AtomicBool::new(false),
            pids: std::sync::Mutex::new(CompleteTreeMembers::default()),
            #[cfg(target_os = "linux")]
            unit: _unit
                .filter(|unit| crate::scope_unit::is_own_unit(unit))
                .map(str::to_owned),
            #[cfg(target_os = "linux")]
            scope: std::sync::OnceLock::new(),
        });
        #[cfg(target_os = "linux")]
        let worker = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("wefton-tree-watch".into())
                .spawn(move || {
                    use std::sync::atomic::Ordering;
                    let mut delay = 5;
                    while !shared.stop.load(Ordering::Acquire) && shared.scope().is_none() {
                        let Ok(mut prior) = shared.pids.lock() else {
                            break;
                        };
                        let seeds = prior
                            .0
                            .iter()
                            .map(|(&pid, &start)| (pid, SeedInfo { start, depth: 1 }))
                            .collect();
                        // An unreadable scan leaves the last complete
                        // sightings in place for the next scan or close.
                        if let Some(start) = shared.root_start
                            && let Ok(complete) = scan_tree(
                                std::path::Path::new("/proc"),
                                std::process::id(),
                                shared.root,
                                Some(start),
                                &seeds,
                            )
                        {
                            delay = if complete.found_new {
                                5
                            } else {
                                (delay * 2).min(REGISTRY_SCAN_MS)
                            };
                            *prior = complete.members();
                        }
                        drop(prior);
                        std::thread::park_timeout(std::time::Duration::from_millis(delay));
                    }
                })
                .ok()
        };
        #[cfg(not(target_os = "linux"))]
        let worker = None;
        Self {
            shared,
            worker: std::sync::Mutex::new(worker),
        }
    }

    /// End the tree through its owned scope or the complete sightings and
    /// fresh scans of the process table.
    pub fn end(&self, child: &mut crate::reap::Waited, options: &TreeEndOptions) -> TreeEndVerdict {
        if child.id_for_words() != self.shared.root {
            return TreeEndVerdict::NotProvable("tree registry root mismatch".into());
        }
        #[cfg(target_os = "linux")]
        if let Some(scope) = self.shared.scope() {
            return scope.end(child, options);
        }
        #[cfg(target_os = "linux")]
        if options.cgroup.is_none() {
            let proc = options.proc_root.unwrap_or(std::path::Path::new("/proc"));
            return end_via_scan(
                Some(child),
                self.shared.root,
                None,
                proc,
                options,
                Some(&self.shared),
            );
        }
        end_contained_tree(child, options)
    }

    /// Reap the registered root after the scope has drained. Leave the
    /// registration intact if the scope or root cannot be proven ended.
    #[cfg(target_os = "linux")]
    pub fn close_group(
        &self,
        child: &mut crate::reap::Waited,
        mode: wefton_contracts::platform_tree_records::TreeCloseMode,
        deadline: std::time::Instant,
    ) -> Result<crate::process_group::GroupCloseReport, wefton_foundation::core_error::WeftonError>
    {
        if child.id_for_words() == self.shared.root
            && let Some(scope) = self.shared.scope.get()
        {
            return scope.reap(child, deadline);
        }
        crate::process_group::close_group(child, mode, deadline)
    }

    /// Live identities from the latest successful complete scan, including
    /// previously sighted descendants that have since been reparented.
    pub fn snapshot(&self) -> CompleteTreeMembers {
        self.shared
            .pids
            .lock()
            .map(|pids| pids.clone())
            .unwrap_or_default()
    }

    /// Ask the worker to stop after its current scan. Returns at once; the
    /// join happens in [`drop`](Self::drop).
    pub fn stop(&self) {
        self.shared
            .stop
            .store(true, std::sync::atomic::Ordering::Release);
        if let Ok(worker) = self.worker.lock()
            && let Some(handle) = worker.as_ref()
        {
            handle.thread().unpark();
        }
    }
}

impl Drop for TreeRegistry {
    fn drop(&mut self) {
        self.stop();
        if let Ok(mut worker) = self.worker.try_lock()
            && let Some(handle) = worker.take()
        {
            let _ = handle.join();
        }
    }
}

#[cfg(target_os = "linux")]
#[cfg(test)]
mod end_tests {
    use super::{
        CompleteTreeMembers, TreeEndMode, TreeEndOptions, TreeEndVerdict, TreeRegistry,
        end_contained_tree,
    };

    #[test]
    fn real_iso_tree_supervision_scope_closes_a_double_fork_in_a_subgroup() {
        let runtime = format!("/run/user/{}", rustix::process::geteuid().as_raw());
        if !Path::new(&runtime).join("systemd/private").exists() {
            eprintln!("SKIP scope close: no systemd user manager");
            return;
        }
        let scratch = tempfile::tempdir().unwrap();
        let name = scratch.path().file_name().unwrap().to_str().unwrap();
        let unit = format!("wefton-bwrap-{}-{name}", std::process::id());
        let ready = scratch.path().join("ready");
        let failure = scratch.path().join("stderr");
        let mut command = Command::new("/usr/bin/systemd-run");
        command.env("XDG_RUNTIME_DIR", runtime)
            .args(["--user", "--scope", "--quiet", "--collect", "--expand-environment=no", "-p", "Delegate=yes"])
            .arg(format!("--unit={unit}"))
            .args(["--", "/usr/bin/python3", "-c", r#"
import os, pathlib, sys, time
if os.fork() == 0:
    os.setsid()
    if os.fork() != 0:
        os._exit(0)
    group = pathlib.Path("/sys/fs/cgroup" + pathlib.Path("/proc/self/cgroup").read_text().strip()[3:])
    nested = group / "nested"
    nested.mkdir()
    (nested / "cgroup.procs").write_text(str(os.getpid()))
    pathlib.Path(sys.argv[1]).write_text(str(os.getpid()))
    time.sleep(15)
    os._exit(0)
time.sleep(15)
"#])
            .arg(&ready)
            .stderr(std::fs::File::create(&failure).unwrap());
        let mut child = crate::test_guard::ChildGuard::spawn(&mut command).unwrap();
        assert!(child.id() > 1);
        let registry = TreeRegistry::watch_scoped(child.id(), Some(&unit));
        let until = Instant::now() + Duration::from_secs(5);
        let member = loop {
            if let Some(pid) = std::fs::read_to_string(&ready)
                .ok()
                .and_then(|text| text.parse::<u32>().ok())
            {
                break pid;
            }
            assert!(
                Instant::now() < until,
                "no nested member: {}",
                std::fs::read_to_string(&failure).unwrap()
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(member > 1 && member != child.id());
        let scope = registry.shared.scope().unwrap();
        assert!(scope.populated().unwrap());
        let until = Instant::now() + Duration::from_secs(3);
        assert_eq!(
            registry.end(
                &mut child,
                &TreeEndOptions {
                    prior: &Default::default(),
                    cgroup: None,
                    mode: TreeEndMode::Kill,
                    reap_root: false,
                    deadline: until,
                    proc_root: None,
                }
            ),
            TreeEndVerdict::ProvenEmpty,
        );
        assert!(!scope.populated().unwrap());
        registry
            .close_group(
                &mut child,
                wefton_contracts::platform_tree_records::TreeCloseMode::Cancel,
                until,
            )
            .unwrap();
        assert!(
            std::fs::read_to_string(format!("/proc/{member}/stat"))
                .map_or(true, |row| row.contains(") Z "))
        );
    }

    #[test]
    fn a_member_joining_after_the_first_look_is_named() {
        use std::io::{BufRead as _, Write as _};
        use std::os::unix::process::CommandExt as _;
        let mut root = Command::new("/bin/sh")
            .args([
                "-c",
                "read go; ( sleep 20 >/dev/null 2>&1 & echo $!; sleep 0.1 ); exec sleep 20",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .map(crate::reap::Waited::of_new)
            .unwrap();
        let mut input = root.take_stdin().unwrap();
        let mut output = std::io::BufReader::new(root.take_stdout().unwrap());
        let pin = crate::proc_ref::ProcRef::from_child(&root).unwrap();
        let (sender, joined) = std::sync::mpsc::channel();
        let group = root.id_for_words().to_string();
        // After the first look at the group: the root starts a member whose
        // parent then exits, so no parent link leads to it.
        super::AFTER_GROUP_SEEDS.with(|hook| {
            hook.set(Some(Box::new(move || {
                input.write_all(b"go\n").unwrap();
                let mut line = String::new();
                output.read_line(&mut line).unwrap();
                let joiner = line.trim().parse::<u32>().unwrap();
                // Until its parent is gone the walk finds it as a descendant.
                let parent_is_member = || {
                    let stat = |pid: &str| std::fs::read_to_string(format!("/proc/{pid}/stat"));
                    let field = |text: String, n: usize| {
                        let rest = text.rsplit_once(')').unwrap().1.to_owned();
                        rest.split_whitespace().nth(n).unwrap().to_owned()
                    };
                    let parent = field(stat(&joiner.to_string()).unwrap(), 1);
                    stat(&parent).is_ok_and(|text| field(text, 2) == group)
                };
                let limit = Instant::now() + Duration::from_secs(5);
                while parent_is_member() && Instant::now() < limit {
                    std::thread::sleep(Duration::from_millis(2));
                }
                sender.send(joiner).unwrap();
            })));
        });
        let verdict = super::end_recorded_tree(
            &pin,
            TreeEndMode::Kill,
            Instant::now() + Duration::from_secs(5),
        );
        let joiner = joined.recv_timeout(Duration::from_secs(1)).unwrap();
        let _ = root.wait();
        assert!(
            matches!(&verdict, TreeEndVerdict::StillAlive(alive) if alive.contains_key(&joiner)),
            "joiner {joiner} must be named: {verdict:?}"
        );
    }

    #[test]
    fn drain_keeps_the_root_unreaped_while_its_group_lives() {
        use std::io::BufRead as _;
        use std::os::unix::process::CommandExt as _;
        let mut root = Command::new("/bin/sh")
            .args(["-c", "sleep 20 >/dev/null 2>&1 & echo $!"])
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .map(crate::reap::Waited::of_new)
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(root.take_stdout().unwrap())
            .read_line(&mut line)
            .unwrap();
        let member: u32 = line.trim().parse().unwrap();
        let prior = CompleteTreeMembers::default();
        let end = |root: &mut crate::reap::Waited, mode, budget| {
            end_contained_tree(
                root,
                &TreeEndOptions {
                    prior: &prior,
                    cgroup: None,
                    mode,
                    reap_root: true,
                    deadline: Instant::now() + budget,
                    proc_root: None,
                },
            )
        };
        let late = end(&mut root, TreeEndMode::Kill, Duration::ZERO);
        assert!(matches!(late, TreeEndVerdict::StillAlive(_)), "{late:?}");
        let drained = end(&mut root, TreeEndMode::Drain, Duration::from_millis(300));
        assert!(
            matches!(drained, TreeEndVerdict::StillAlive(_)),
            "{drained:?}"
        );
        assert!(
            Path::new(&format!("/proc/{}", root.id_for_words())).exists(),
            "the root must stay unreaped while {member} is in its group"
        );
        let killed = end(&mut root, TreeEndMode::Kill, Duration::from_secs(5));
        assert_eq!(killed, TreeEndVerdict::ProvenEmpty);
        let text = std::fs::read_to_string(format!("/proc/{member}/stat"));
        assert!(
            text.map_or(true, |stat| stat.contains(") Z ") || stat.contains(") X ")),
            "member {member} survived"
        );
    }

    #[test]
    fn a_task_being_released_does_not_blind_the_scan() {
        let proc = tempfile::tempdir().unwrap();
        std::fs::create_dir(proc.path().join("7")).unwrap();
        std::fs::write(
            proc.path().join("7/stat"),
            "7 (gone) X 0 -1 -1 0 -1 4 0 0 0 0 0 0 0 0 20 0 0 0 55\n",
        )
        .unwrap();
        let entry = super::read_tree_entry(proc.path(), 7)
            .expect("a released task is readable")
            .expect("its row is present");
        assert!(!entry.live);
        assert_eq!(entry.pgid, 0);
    }
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant, SystemTime};

    /// Scratch dir under the system temp dir, removed on drop.
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|held| held.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir()
                .join(format!("wefton-end-{tag}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn join(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn spawn_sh(script: &str) -> crate::reap::Waited {
        Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(crate::reap::Waited::of_new)
            .unwrap()
    }

    fn spawn_sleep(secs: &str) -> crate::reap::Waited {
        Command::new("/bin/sleep")
            .arg(secs)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(crate::reap::Waited::of_new)
            .unwrap()
    }

    /// (starttime, ppid, state, thread count) of a pid, or None when
    /// gone or unparsable.
    fn stat_of(pid: u32) -> Option<(u64, u32, u8, u32)> {
        let raw = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
        let end = raw.iter().rposition(|&byte| byte == b')')?;
        let rest = std::str::from_utf8(&raw[end + 1..]).ok()?;
        let mut fields = rest.split_whitespace();
        let state = fields.next()?;
        let ppid: u32 = fields.next()?.parse().ok()?;
        let threads: u32 = fields.nth(15)?.parse().ok()?;
        let start: u64 = fields.nth(1)?.parse().ok()?;
        Some((
            start,
            ppid,
            state.as_bytes().first().copied().unwrap_or(b'?'),
            threads,
        ))
    }

    fn process_dead(pid: u32, start: u64) -> bool {
        match stat_of(pid) {
            None => true,
            Some((now, _, state, threads)) => {
                now != start || !super::tree_entry_live(state, threads)
            }
        }
    }

    fn process_alive(pid: u32, start: u64) -> bool {
        match stat_of(pid) {
            Some((now, _, state, threads)) => {
                now == start && super::tree_entry_live(state, threads)
            }
            None => false,
        }
    }

    /// Wait (bounded) for a pidfile to name a pid.
    fn wait_pid_file(path: &Path) -> Option<u32> {
        for _ in 0..200 {
            if let Ok(text) = std::fs::read_to_string(path)
                && let Ok(pid) = text.trim().parse::<u32>()
            {
                return Some(pid);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }

    /// SIGKILL one pinned process and wait (bounded) until it is gone.
    /// Never touches a recycled number. Returns whether it is gone now.
    fn kill_pinned(pid: u32, start: u64) -> bool {
        if stat_of(pid).is_some_and(|(now, _, _, _)| now == start)
            && let Some(raw) = i32::try_from(pid)
                .ok()
                .and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process(raw, rustix::process::Signal::KILL);
        }
        for _ in 0..200 {
            if process_dead(pid, start) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        process_dead(pid, start)
    }

    fn opts(prior: &CompleteTreeMembers, mode: TreeEndMode, secs: u64) -> TreeEndOptions<'_> {
        TreeEndOptions {
            prior,
            cgroup: None,
            mode,
            reap_root: true,
            deadline: Instant::now() + Duration::from_secs(secs),
            proc_root: None,
        }
    }

    #[test]
    fn dying_root_does_not_hide_live_grandchild() {
        // The root dies from the first signals while a grandchild
        // that ignores them is still attached. The first scan runs before
        // any signal, so the grandchild is sighted and the verdict proves
        // empty only with it dead. (Fails on the old signal-first order:
        // the root dies of SIGTERM, orphans the sleeper, and the call
        // reports empty with it alive.)
        let tmp = TempDir::new("a-root-dies-first");
        let pidfile = tmp.join("gc.pid");
        let mut root = spawn_sh(&format!(
            "(trap '' TERM; exec sleep 30) & echo $! > {}; wait",
            pidfile.display()
        ));
        let gc = wait_pid_file(&pidfile).expect("grandchild pid");
        let (gc_start, gc_ppid, _, _) = stat_of(gc).expect("grandchild alive");
        assert_eq!(
            gc_ppid,
            root.id_for_words(),
            "grandchild must start attached"
        );
        let (root_start, _, _, _) = stat_of(root.id_for_words()).expect("root alive");
        let root_pid = root.id_for_words();
        let empty = CompleteTreeMembers::default();
        let verdict = end_contained_tree(&mut root, &opts(&empty, TreeEndMode::Kill, 10));
        assert_eq!(verdict, TreeEndVerdict::ProvenEmpty);
        assert!(
            process_dead(gc, gc_start),
            "grandchild must be dead when empty is proven"
        );
        // Reaped (gone, or the number already recycled: a zombie holds its
        // number, so either proves the wait happened).
        match stat_of(root_pid) {
            None => {}
            Some((start, _, _, _)) if start != root_start => {}
            Some(_) => panic!("root must be reaped, not left a zombie"),
        }
    }

    #[test]
    fn stale_prior_seed_never_touches_strangers() {
        // A prior entry with a stale start time is dropped before it
        // can seed the walk, so the stranger's children are never adopted
        // or signaled. (Fails on the old seed-before-validate order: the
        // stranger's sleeper is adopted with its current start and killed.)
        let tmp = TempDir::new("b-stale-seed");
        let pidfile = tmp.join("stranger-child.pid");
        let mut stranger = spawn_sh(&format!("sleep 30 & echo $! > {}; wait", pidfile.display()));
        let stranger_child = wait_pid_file(&pidfile).expect("stranger child pid");
        let (child_start, _, _, _) = stat_of(stranger_child).expect("stranger child alive");
        let (stranger_start, _, _, _) = stat_of(stranger.id_for_words()).expect("stranger alive");
        let mut root = spawn_sleep("30");
        let (root_start, _, _, _) = stat_of(root.id_for_words()).expect("root alive");
        let prior = CompleteTreeMembers::from_test_entries(BTreeMap::from([(
            stranger.id_for_words(),
            stranger_start.wrapping_add(1),
        )]));
        let verdict = end_contained_tree(&mut root, &opts(&prior, TreeEndMode::Kill, 10));
        assert_eq!(verdict, TreeEndVerdict::ProvenEmpty);
        assert!(
            process_dead(root.id_for_words(), root_start),
            "our root must die"
        );
        assert!(
            process_alive(stranger_child, child_start),
            "stranger child must survive a stale seed"
        );
        assert!(
            process_alive(stranger.id_for_words(), stranger_start),
            "stranger must survive a stale seed"
        );
        stranger.kill().unwrap();
        let _ = stranger.wait();
        assert!(kill_pinned(stranger_child, child_start));
    }

    #[test]
    fn unreadable_proc_is_never_proven_empty() {
        // An unreadable or incomplete process view is
        // NotProvable, never ProvenEmpty, and nothing is signaled from a
        // blind view.
        let tmp = TempDir::new("c-blind-proc");
        let pidfile = tmp.join("child.pid");
        let mut root = spawn_sh(&format!("sleep 30 & echo $! > {}; wait", pidfile.display()));
        let child = wait_pid_file(&pidfile).expect("child pid");
        let (child_start, _, _, _) = stat_of(child).expect("child alive");
        let (root_start, _, _, _) = stat_of(root.id_for_words()).expect("root alive");
        let bogus = Path::new("/nonexistent-wefton-proc-view");
        let empty_dir = tmp.join("empty-proc");
        std::fs::create_dir(&empty_dir).unwrap();
        let empty = CompleteTreeMembers::default();
        for mode in [TreeEndMode::Kill, TreeEndMode::Drain] {
            for view in [bogus, empty_dir.as_path()] {
                let verdict = end_contained_tree(
                    &mut root,
                    &TreeEndOptions {
                        prior: &empty,
                        cgroup: None,
                        mode,
                        reap_root: false,
                        deadline: Instant::now() + Duration::from_secs(5),
                        proc_root: Some(view),
                    },
                );
                assert!(
                    matches!(verdict, TreeEndVerdict::NotProvable(_)),
                    "{mode:?} over {} must not prove: {verdict:?}",
                    view.display()
                );
            }
        }
        assert!(process_alive(root.id_for_words(), root_start));
        assert!(process_alive(child, child_start));
        let verdict = end_contained_tree(&mut root, &opts(&empty, TreeEndMode::Kill, 10));
        assert_eq!(verdict, TreeEndVerdict::ProvenEmpty);
        assert!(process_dead(child, child_start));
    }

    const FD_CHILD_OK: i32 = 42;

    /// The reviewer's literal no-descriptor repro: with no free file
    /// descriptor the tree cannot be inspected, so the verdict is
    /// NotProvable (never ProvenEmpty, never a crash). Runs in a forked
    /// child: descriptor exhaustion is process-wide and must not touch
    /// the test runner.
    #[allow(unsafe_code)]
    #[test]
    fn fd_exhaustion_is_not_proven_empty() {
        let tmp = TempDir::new("c-no-fd");
        let pidfile = tmp.join("sleeper.pid");
        // SAFETY: fork with nothing relied upon afterwards except the
        // child's bounded main below, which only spawns one helper,
        // exhausts its own descriptors, runs two bounded end calls, and
        // _exits with a code. See the flake note on fd_child_main.
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0, "fork failed");
        if pid == 0 {
            let code = fd_child_main(&pidfile);
            unsafe {
                libc::_exit(code);
            }
        }
        // Parent: bounded wait; a hung child fails instead of hanging the
        // suite.
        let mut status = 0;
        let mut waited = false;
        for _ in 0..300 {
            // SAFETY: waitpid on our own fork child only.
            if unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) } == pid {
                waited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if !waited {
            // SAFETY: the child is ours; SIGKILL it and collect it.
            unsafe {
                libc::kill(pid, libc::SIGKILL);
                libc::waitpid(pid, &mut status, 0);
            }
            panic!("fd-exhaustion child hung");
        }
        assert!(
            libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == FD_CHILD_OK,
            "child status: {status}"
        );
        // Cleanup the sleeper the child spawned (it exits by itself in
        // 30 s if the child died before recording it, so a failure cannot
        // leak forever).
        if let Some(sleeper) = std::fs::read_to_string(&pidfile)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
            && let Some((start, _, _, _)) = stat_of(sleeper)
        {
            assert!(kill_pinned(sleeper, start));
        }
    }

    /// crate::reap::Waited side of [`fd_exhaustion_is_not_proven_empty`]: single-threaded
    /// from here (only the forking thread survives). Returns [`FD_CHILD_OK`]
    /// when descriptor exhaustion yields NotProvable from both a prior hit
    /// and a blind scan, another code naming the failed step otherwise.
    ///
    /// Flake note: if another test thread held the allocator lock at the
    /// fork instant, the child's first allocation deadlocks; the parent's
    /// bounded wait then fails this test (only this test) instead of
    /// hanging. The window is microseconds per run.
    #[allow(unsafe_code)]
    fn fd_child_main(pidfile: &Path) -> i32 {
        const SETUP_FAILED: i32 = 11;
        const NOT_EXHAUSTED: i32 = 12;
        const PRIOR_HIT_PROVED: i32 = 13;
        const BLIND_SCAN_PROVED: i32 = 14;
        const OTHER_SIGNALED: i32 = 15;
        // Own root with a real handle (the child cannot borrow the parent's).
        let mut root = match Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(crate::reap::Waited::of_new)
        {
            Ok(child) => child,
            Err(_) => return SETUP_FAILED,
        };
        if std::fs::write(pidfile, root.id_for_words().to_string()).is_err() {
            return SETUP_FAILED;
        }
        // A second live process: the prior set skips the root itself.
        let mut other = match Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(crate::reap::Waited::of_new)
        {
            Ok(child) => child,
            Err(_) => return SETUP_FAILED,
        };
        let other_start = match stat_of(other.id_for_words()) {
            Some((start, _, _, _)) => start,
            None => return SETUP_FAILED,
        };
        // The prior is a bare sighting; below, its re-adoption fails on
        // the unreadable table (refused, never dropped), while every scan
        // of the table fails too.
        let prior = CompleteTreeMembers::from_test_entries(BTreeMap::from([(
            other.id_for_words(),
            other_start,
        )]));
        // Tighten our own descriptor ceiling to just above current use,
        // then fill it. Only the soft limit moves, so this always succeeds.
        let used = std::fs::read_dir("/proc/self/fd")
            .map(|entries| entries.count())
            .unwrap_or(64);
        let mut limits = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: plain rlimit syscalls on our own process.
        unsafe {
            if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limits) != 0 {
                return SETUP_FAILED;
            }
            let narrowed = libc::rlimit {
                rlim_cur: (used as u64).saturating_add(8).min(limits.rlim_cur),
                rlim_max: limits.rlim_max,
            };
            if libc::setrlimit(libc::RLIMIT_NOFILE, &narrowed) != 0 {
                return SETUP_FAILED;
            }
        }
        let null = std::ffi::CString::new("/dev/null").unwrap();
        loop {
            // SAFETY: open with a valid path, no mode needed for O_RDONLY.
            if unsafe { libc::open(null.as_ptr(), libc::O_RDONLY) } < 0 {
                break;
            }
        }
        // SAFETY: same.
        if unsafe { libc::open(null.as_ptr(), libc::O_RDONLY) } >= 0 {
            return NOT_EXHAUSTED;
        }
        // The sighting cannot be re-adopted from the blind table: the
        // refusal fails the look before any signal (Kill mode: the error
        // comes before any signal ever could).
        let verdict = end_contained_tree(
            &mut root,
            &TreeEndOptions {
                prior: &prior,
                cgroup: None,
                mode: TreeEndMode::Kill,
                reap_root: false,
                deadline: Instant::now() + Duration::from_secs(5),
                proc_root: None,
            },
        );
        if !matches!(verdict, TreeEndVerdict::NotProvable(_)) {
            return PRIOR_HIT_PROVED;
        }
        // waitid on the pidfd needs no new descriptor: the other process
        // runs on, unsignalled.
        if !matches!(other.try_wait(), Ok(None)) {
            return OTHER_SIGNALED;
        }
        let _ = other.kill();
        let _ = other.wait();
        // And a blind scan proves nothing either.
        let empty = CompleteTreeMembers::default();
        let verdict = end_contained_tree(
            &mut root,
            &TreeEndOptions {
                prior: &empty,
                cgroup: None,
                mode: TreeEndMode::Kill,
                reap_root: false,
                deadline: Instant::now() + Duration::from_secs(5),
                proc_root: None,
            },
        );
        if !matches!(verdict, TreeEndVerdict::NotProvable(_)) {
            return BLIND_SCAN_PROVED;
        }
        FD_CHILD_OK
    }

    #[test]
    fn drain_proves_natural_exit() {
        let mut root = spawn_sh("sleep 0.2");
        let root_pid = root.id_for_words();
        let (root_start, _, _, _) = stat_of(root_pid).expect("root alive");
        let empty = CompleteTreeMembers::default();
        let verdict = end_contained_tree(
            &mut root,
            &TreeEndOptions {
                prior: &empty,
                cgroup: None,
                mode: TreeEndMode::Drain,
                reap_root: true,
                deadline: Instant::now() + Duration::from_secs(10),
                proc_root: None,
            },
        );
        assert_eq!(verdict, TreeEndVerdict::ProvenEmpty);
        // Reaped (gone, or the number already recycled: a zombie holds its
        // number, so either proves the wait happened).
        match stat_of(root_pid) {
            None => {}
            Some((start, _, _, _)) if start != root_start => {}
            Some(_) => panic!("root must be reaped, not left a zombie"),
        }
    }

    #[test]
    fn a_slice_shorter_than_one_scan_still_proves_the_end() {
        // Callers poll in 50 ms slices. With thousands of processes on the
        // host one scan alone takes longer, so each call starts behind its
        // deadline: an ended tree is proven all the same, a live one is not.
        let empty = CompleteTreeMembers::default();
        for mode in [TreeEndMode::Drain, TreeEndMode::Kill] {
            let mut root = spawn_sh("exit 0");
            let (start, _, _, _) = stat_of(root.id_for_words()).expect("root pid");
            let limit = Instant::now() + Duration::from_secs(10);
            while !process_dead(root.id_for_words(), start) {
                assert!(Instant::now() < limit, "the root did not end");
                std::thread::sleep(Duration::from_millis(5));
            }
            let late = || TreeEndOptions {
                prior: &empty,
                cgroup: None,
                mode,
                reap_root: false,
                deadline: Instant::now(),
                proc_root: None,
            };
            let verdict = end_contained_tree(&mut root, &late());
            assert_eq!(verdict, TreeEndVerdict::ProvenEmpty, "{mode:?}");
            let _ = root.wait();
        }
        let mut live = spawn_sleep("30");
        let verdict = end_contained_tree(
            &mut live,
            &TreeEndOptions {
                prior: &empty,
                cgroup: None,
                mode: TreeEndMode::Drain,
                reap_root: false,
                deadline: Instant::now(),
                proc_root: None,
            },
        );
        assert!(
            matches!(verdict, TreeEndVerdict::StillAlive(_)),
            "{verdict:?}"
        );
        live.kill().unwrap();
        let _ = live.wait();
    }

    #[test]
    fn drain_reports_live_tree_without_signaling() {
        // Drain waits without signaling: a live tree comes back StillAlive
        // with its members named, all still running (never stopped).
        let tmp = TempDir::new("d-drain-live");
        let pidfile = tmp.join("child.pid");
        let mut root = spawn_sh(&format!("sleep 30 & echo $! > {}; wait", pidfile.display()));
        let child = wait_pid_file(&pidfile).expect("child pid");
        let (child_start, _, _, _) = stat_of(child).expect("child alive");
        let (root_start, _, _, _) = stat_of(root.id_for_words()).expect("root alive");
        let empty = CompleteTreeMembers::default();
        let verdict = end_contained_tree(
            &mut root,
            &TreeEndOptions {
                prior: &empty,
                cgroup: None,
                mode: TreeEndMode::Drain,
                reap_root: false,
                deadline: Instant::now() + Duration::from_millis(150),
                proc_root: None,
            },
        );
        let TreeEndVerdict::StillAlive(alive) = verdict else {
            panic!("live tree must drain as StillAlive, got {verdict:?}");
        };
        assert_eq!(alive.get(&root.id_for_words()).copied(), Some(root_start));
        assert_eq!(alive.get(&child).copied(), Some(child_start));
        // Still running means never stopped: STOP would leave T behind,
        // and Drain never sends CONT.
        for (pid, start) in [(root.id_for_words(), root_start), (child, child_start)] {
            let (_, _, state, _) = stat_of(pid).expect("drained process present");
            assert!(process_alive(pid, start));
            assert!(state != b'T' && state != b't', "drain must not stop {pid}");
        }
        let verdict = end_contained_tree(&mut root, &opts(&empty, TreeEndMode::Kill, 10));
        assert_eq!(verdict, TreeEndVerdict::ProvenEmpty);
    }

    fn carry_phase(tag: &str, carry: bool) {
        let tmp = TempDir::new(tag);
        let pidfile = tmp.join("gc.pid");
        let mut root = spawn_sh(&format!(
            "(trap '' TERM; exec sleep 30) & echo $! > {}; wait",
            pidfile.display()
        ));
        let gc = wait_pid_file(&pidfile).expect("grandchild pid");
        let (gc_start, _, _, _) = stat_of(gc).expect("grandchild alive");
        // First attempt with no time left: scans (sighting the attached
        // grandchild) but sends nothing and reports StillAlive.
        let empty = CompleteTreeMembers::default();
        let first = end_contained_tree(
            &mut root,
            &TreeEndOptions {
                prior: &empty,
                cgroup: None,
                mode: TreeEndMode::Kill,
                reap_root: true,
                deadline: Instant::now(),
                proc_root: None,
            },
        );
        let TreeEndVerdict::StillAlive(sighted) = first else {
            panic!("immediate deadline must report StillAlive, got {first:?}");
        };
        assert!(
            sighted.contains_key(&gc),
            "first scan must sight the grandchild"
        );
        // The root dies between the attempts; the grandchild reparents away.
        root.kill().unwrap();
        root.wait().unwrap();
        assert!(
            process_alive(gc, gc_start),
            "orphan must outlive the root for the test"
        );
        let prior = if carry {
            sighted
        } else {
            CompleteTreeMembers::default()
        };
        let verdict = end_contained_tree(
            &mut root,
            &TreeEndOptions {
                prior: &prior,
                cgroup: None,
                mode: TreeEndMode::Kill,
                reap_root: true,
                deadline: Instant::now() + Duration::from_secs(10),
                proc_root: None,
            },
        );
        assert_eq!(verdict, TreeEndVerdict::ProvenEmpty);
        if carry {
            assert!(
                process_dead(gc, gc_start),
                "carried retry must kill the orphan"
            );
        } else {
            // Unsighted residual: an orphan never sighted is invisible to
            // parent links, so the retry proves empty with it alive.
            // Production retries always carry the set (and the registry
            // sights from spawn), which is what makes them sound.
            assert!(
                process_alive(gc, gc_start),
                "uncarried retry cannot see the orphan"
            );
            assert!(kill_pinned(gc, gc_start));
        }
    }

    #[test]
    fn still_alive_set_carried_into_retry_kills_reparented_orphan() {
        // Cross-attempt orphan: sighted by the first attempt, reparented
        // before the retry. The retry runs on an already-reaped handle,
        // which must latch gone and never touch the recycled number.
        carry_phase("e-carry-uncarried", false);
        carry_phase("e-carry-carried", true);
    }

    /// This process's cgroup v2 directory, when the layout is readable.
    fn own_cgroup_dir() -> Option<PathBuf> {
        let text = std::fs::read_to_string("/proc/self/cgroup").ok()?;
        for line in text.lines() {
            if let Some(rel) = line.strip_prefix("0::") {
                let rel = rel.trim().trim_start_matches('/');
                return Some(Path::new("/sys/fs/cgroup").join(rel));
            }
        }
        None
    }

    /// A real child cgroup of our own scope, or None when the host does
    /// not allow it (then the caller skips). Removed on drop.
    struct RealCgroup(PathBuf);
    impl RealCgroup {
        fn create(tag: &str) -> Option<Self> {
            let own = own_cgroup_dir()?;
            let nanos = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|held| held.as_nanos())
                .unwrap_or(0);
            let group = own.join(format!(
                "wefton-end-test-{}-{nanos}-{tag}",
                std::process::id()
            ));
            std::fs::create_dir(&group).ok()?;
            Some(Self(group))
        }
        fn place(&self, pid: u32) -> bool {
            std::fs::write(self.0.join("cgroup.procs"), pid.to_string()).is_ok()
        }
    }
    impl Drop for RealCgroup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir(&self.0);
        }
    }

    #[test]
    fn scope_removed_during_stop_waits_for_empty_and_root_exit() {
        use std::os::unix::fs::FileExt as _;
        let dir = tempfile::tempdir().unwrap();
        let events_path = dir.path().join("events");
        std::fs::write(&events_path, b"populated 1\n").unwrap();
        let events = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&events_path)
            .unwrap();
        let updater = events.try_clone().unwrap();
        struct WaitChild(crate::reap::Waited);
        impl Drop for WaitChild {
            fn drop(&mut self) {
                let _ = self.0.wait();
            }
        }
        let mut child = WaitChild(spawn_sleep("0.3"));
        let root = child.0.id_for_words();
        assert!(root > 1);
        let start = stat_of(root).unwrap().0;
        let scope = super::OwnedCgroup {
            root,
            start,
            events,
            kill: std::fs::File::create(dir.path().join("kill")).unwrap(),
        };
        let prior = CompleteTreeMembers::default();
        let mut options = opts(&prior, TreeEndMode::Kill, 3);
        options.reap_root = false;
        let mut short = opts(&prior, TreeEndMode::Kill, 3);
        short.deadline = Instant::now() + Duration::from_millis(30);
        assert!(matches!(
            scope.end_with_stop(&mut child.0, &short, || Err(
                std::io::Error::from_raw_os_error(libc::ENOENT)
            )),
            TreeEndVerdict::NotProvable(_)
        ));
        let update = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            updater.write_at(b"populated 0\n", 0).unwrap();
        });
        let verdict = scope.end_with_stop(&mut child.0, &options, || {
            Err(std::io::Error::from_raw_os_error(libc::ENOENT))
        });
        update.join().unwrap();
        assert_eq!(verdict, TreeEndVerdict::ProvenEmpty);
        assert!(child.0.wait().unwrap().success());
    }

    #[test]
    fn cgroup_kill_proves_empty_via_populated() {
        // With a cgroup the tree stops through the cgroup and
        // proves through `populated 0`, with no process scan.
        let Some(group) = RealCgroup::create("kill") else {
            eprintln!("SKIP cgroup kill: cannot create a child cgroup here");
            return;
        };
        let mut root = spawn_sleep("30");
        let root_pid = root.id_for_words();
        let (root_start, _, _, _) = stat_of(root_pid).expect("root alive");
        if !group.place(root_pid) {
            eprintln!("SKIP cgroup kill: cannot place into {}", group.0.display());
            let _ = root.kill();
            let _ = root.wait();
            return;
        }
        let empty = CompleteTreeMembers::default();
        let verdict = end_contained_tree(
            &mut root,
            &TreeEndOptions {
                prior: &empty,
                cgroup: Some(&group.0),
                mode: TreeEndMode::Kill,
                reap_root: true,
                deadline: Instant::now() + Duration::from_secs(10),
                proc_root: None,
            },
        );
        assert_eq!(verdict, TreeEndVerdict::ProvenEmpty);
        assert!(process_dead(root_pid, root_start));
    }

    #[test]
    fn cgroup_drain_proves_natural_exit() {
        let Some(group) = RealCgroup::create("drain") else {
            eprintln!("SKIP cgroup drain: cannot create a child cgroup here");
            return;
        };
        let mut root = spawn_sleep("1");
        let root_pid = root.id_for_words();
        if !group.place(root_pid) {
            eprintln!("SKIP cgroup drain: cannot place into {}", group.0.display());
            let _ = root.kill();
            let _ = root.wait();
            return;
        }
        let empty = CompleteTreeMembers::default();
        let verdict = end_contained_tree(
            &mut root,
            &TreeEndOptions {
                prior: &empty,
                cgroup: Some(&group.0),
                mode: TreeEndMode::Drain,
                reap_root: true,
                deadline: Instant::now() + Duration::from_secs(10),
                proc_root: None,
            },
        );
        assert_eq!(verdict, TreeEndVerdict::ProvenEmpty);
        assert!(stat_of(root_pid).is_none());
    }

    #[test]
    fn cgroup_freeze_fallback_kills_listed_members() {
        // Kernels without cgroup.kill: freeze, then kill the frozen members
        // found through the cgroup itself. A fake cgroup dir (no cgroup.kill
        // file) pins the branch: the freeze file must flip and both members
        // must die.
        let tmp = TempDir::new("g-fake-freeze");
        let group = tmp.join("cg");
        std::fs::create_dir(&group).unwrap();
        std::fs::write(group.join("cgroup.freeze"), "0").unwrap();
        std::fs::write(group.join("cgroup.events"), "populated 1\n").unwrap();
        let mut root = spawn_sleep("30");
        let mut other = spawn_sleep("30");
        let (root_start, _, _, _) = stat_of(root.id_for_words()).expect("root alive");
        let (other_start, _, _, _) = stat_of(other.id_for_words()).expect("other alive");
        std::fs::write(
            group.join("cgroup.threads"),
            format!("{}\n{}\n", root.id_for_words(), other.id_for_words()),
        )
        .unwrap();
        // As a real cgroup: populated until the last member is dead. The
        // new text is renamed into place, so no reader sees half of it.
        let members = [
            (root.id_for_words(), root_start),
            (other.id_for_words(), other_start),
        ];
        let events = group.clone();
        let kernel = std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(20);
            while Instant::now() < until {
                if members.iter().all(|&(pid, start)| process_dead(pid, start)) {
                    let next = events.join("cgroup.events.next");
                    std::fs::write(&next, "populated 0\n").unwrap();
                    std::fs::rename(next, events.join("cgroup.events")).unwrap();
                    return;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        let empty = CompleteTreeMembers::default();
        let verdict = end_contained_tree(
            &mut root,
            &TreeEndOptions {
                prior: &empty,
                cgroup: Some(&group),
                mode: TreeEndMode::Kill,
                reap_root: true,
                deadline: Instant::now() + Duration::from_secs(10),
                proc_root: None,
            },
        );
        assert_eq!(verdict, TreeEndVerdict::ProvenEmpty);
        assert_eq!(
            std::fs::read_to_string(group.join("cgroup.freeze")).unwrap(),
            "1"
        );
        assert!(process_dead(root.id_for_words(), root_start));
        assert!(process_dead(other.id_for_words(), other_start));
        let _ = other.wait();
        kernel.join().unwrap();
    }

    #[test]
    fn liveness_needs_every_thread_gone() {
        use super::tree_entry_live;
        assert!(tree_entry_live(b'S', 1));
        assert!(tree_entry_live(b'R', 4));
        assert!(tree_entry_live(b'T', 1));
        // A zombie leader with surviving workers is alive ...
        assert!(tree_entry_live(b'Z', 2));
        assert!(tree_entry_live(b'X', 3));
        // ... and over only with its last thread.
        assert!(!tree_entry_live(b'Z', 1));
        assert!(!tree_entry_live(b'X', 1));
        assert!(!tree_entry_live(b'Z', 0));
    }

    #[test]
    fn known_retention_keys_on_pid_and_start() {
        use super::{SeedInfo, known_retained};
        let seed = |start| SeedInfo { start, depth: 1 };
        assert!(known_retained(100, Some(&seed(100))));
        // A recycled number drops the old pin so the new holder is
        // re-adopted with a fresh pin (a pid-only retain would keep the
        // dead start and pidfd here).
        assert!(!known_retained(100, Some(&seed(101))));
        assert!(!known_retained(100, None));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn scan_state_new_fails_loud_on_a_live_member_it_cannot_adopt() {
        use super::ScanState;
        // The test's own parent is alive but can never be adopted (one's
        // parents are refused): it must fail the look, never drop silent.
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
        let rest = stat.rsplit_once(')').unwrap().1;
        let mut fields = rest.split_whitespace();
        let _state = fields.next().unwrap();
        let parent: u32 = fields.next().unwrap().parse().unwrap();
        if parent <= 1 {
            eprintln!("SKIP live-member adoption: no parent to refuse");
            return;
        }
        let (start, _, _, _) = stat_of(parent).expect("parent alive");
        let prior = CompleteTreeMembers::from_test_entries(BTreeMap::from([(parent, start)]));
        let error = match ScanState::new(
            None,
            std::process::id(),
            None,
            None,
            Path::new("/proc"),
            &prior,
            false,
        ) {
            Ok(_) => panic!("a live member that refuses adoption must fail the look"),
            Err(error) => error,
        };
        assert!(
            error.contains(&parent.to_string()),
            "the live member must be named: {error}"
        );
        // A number that never lived is gone: dropped, and the look goes on.
        let prior = CompleteTreeMembers::from_test_entries(BTreeMap::from([(1 << 30, 0)]));
        assert!(
            ScanState::new(
                None,
                std::process::id(),
                None,
                None,
                Path::new("/proc"),
                &prior,
                false
            )
            .is_ok()
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_empty_streak_counts_a_live_member_whose_adoption_is_refused() {
        use super::{RoundOutcome, ScanState, TreeRegistryShared};
        // Fake view: ourselves (so the view counts as complete), one live
        // member under a number that never lived (so no adoption can
        // prove it), and no root.
        let proc = tempfile::tempdir().unwrap();
        let me = std::process::id();
        std::fs::create_dir(proc.path().join(me.to_string())).unwrap();
        std::fs::copy(
            format!("/proc/{me}/stat"),
            proc.path().join(me.to_string()).join("stat"),
        )
        .unwrap();
        let member = 4_000_000u32;
        std::fs::create_dir(proc.path().join(member.to_string())).unwrap();
        std::fs::write(
            proc.path().join(member.to_string()).join("stat"),
            format!(
                "{member} (refused) S 1 {member} {member} 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 55\n"
            ),
        )
        .unwrap();
        let root = 4_000_001u32;
        let registry = TreeRegistryShared {
            root,
            root_start: None,
            stop: std::sync::atomic::AtomicBool::new(false),
            pids: std::sync::Mutex::new(CompleteTreeMembers::from_test_entries(BTreeMap::from([
                (member, 55),
            ]))),
            unit: None,
            scope: std::sync::OnceLock::new(),
        };
        let empty = CompleteTreeMembers::default();
        let mut state = ScanState::new(None, root, None, None, proc.path(), &empty, false)
            .expect("gone root, empty prior");
        let end = Instant::now() + Duration::from_secs(10);
        for round in 1..=3 {
            match state
                .scan_round(Some(&registry), TreeEndMode::Drain, end)
                .expect("the scan reads")
            {
                RoundOutcome::Continue { .. } => {}
                RoundOutcome::ProvenEmpty => {
                    panic!("round {round}: a refused live member must still count")
                }
            }
        }
        assert_eq!(state.empty_streak, 0);
    }

    /// Compile the leader-gone helper: it spawns one worker thread that
    /// sleeps two seconds and then writes one byte to the late path,
    /// while the main thread leaves at once via `pthread_exit`. After
    /// that the process shows state `Z` with live worker threads, and
    /// the wait still reports it running.
    fn compile_pthread_exit_helper(dir: &Path) -> PathBuf {
        let source = r#"
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <unistd.h>
static const char *late_path;
static void *worker(void *arg) {
    (void)arg;
    usleep(2000000);
    int fd = open(late_path, O_WRONLY | O_CREAT | O_TRUNC, 0600);
    if (fd >= 0) {
        const char b = '1';
        (void)!write(fd, &b, 1);
        close(fd);
    }
    for (;;) pause();
    return NULL;
}
int main(int argc, char **argv) {
    if (argc < 4) return 2;
    late_path = argv[3];
    FILE *pidfile = fopen(argv[2], "w");
    if (!pidfile) return 2;
    fprintf(pidfile, "%d\n", (int)getpid());
    fclose(pidfile);
    pthread_t thread;
    if (pthread_create(&thread, NULL, worker, NULL) != 0) return 2;
    int fd = open(argv[1], O_WRONLY | O_CREAT | O_TRUNC, 0600);
    if (fd >= 0) close(fd);
    pthread_exit(NULL);
    return 0;
}
"#;
        std::fs::write(dir.join("pthread_exit.c"), source).unwrap();
        let helper = dir.join("pthread_exit");
        assert!(
            Command::new("cc")
                .arg("-o")
                .arg(&helper)
                .arg(dir.join("pthread_exit.c"))
                .arg("-pthread")
                .status()
                .unwrap()
                .success()
        );
        helper
    }

    /// Wait (bounded) until `pid` shows the leader-gone shape: state `Z`
    /// with more than one thread. Returns the start time. Fails when the
    /// shape never appears, so the caller never tests an ordinary exit.
    fn wait_leader_gone_shape(pid: u32) -> u64 {
        for _ in 0..500 {
            if let Some((start, _, state, threads)) = stat_of(pid)
                && state == b'Z'
                && threads > 1
            {
                return start;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("{pid} never showed the leader-gone shape (Z with live threads)");
    }

    /// The late path must hold no content: absence and empty both mean
    /// the worker never wrote.
    fn assert_no_late_write(late: &Path) {
        let content = std::fs::read(late).unwrap_or_default();
        assert!(content.is_empty(), "worker wrote late: {}", late.display());
    }

    /// Assert a pid is gone (or its number recycled): a zombie holds its
    /// number, so either proves reaping.
    fn assert_reaped(pid: u32, start: u64) {
        for _ in 0..200 {
            match stat_of(pid) {
                None => return,
                Some((now, _, _, _)) if now != start => return,
                Some(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        panic!("{pid} was never reaped");
    }

    fn wait_file(path: &Path, what: &str) {
        for _ in 0..500 {
            if path.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("{what} never appeared: {}", path.display());
    }

    #[test]
    fn pthread_exit_root_is_followed_until_its_threads_die() {
        // A root whose main thread left via pthread_exit shows state Z
        // while its workers still run, and the wait still reports it
        // running. The tree is proven empty only with the workers dead
        // (no late write) and the root reaped. (Fails when Z counts as
        // dead: ProvenEmpty returns at once, the worker writes late, and
        // the root is left unreaped.)
        let tmp = TempDir::new("i-pthread-root");
        let helper = compile_pthread_exit_helper(&tmp.0);
        let ready = tmp.join("ready");
        let pidfile = tmp.join("helper.pid");
        let late = tmp.join("late");
        let mut root = Command::new(&helper)
            .arg(&ready)
            .arg(&pidfile)
            .arg(&late)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(crate::reap::Waited::of_new)
            .unwrap();
        let root_pid = root.id_for_words();
        assert_eq!(wait_pid_file(&pidfile), Some(root_pid));
        wait_file(&ready, "ready");
        let root_start = wait_leader_gone_shape(root_pid);
        let shape_at = Instant::now();
        let empty = CompleteTreeMembers::default();
        let verdict = end_contained_tree(&mut root, &opts(&empty, TreeEndMode::Kill, 10));
        assert_eq!(verdict, TreeEndVerdict::ProvenEmpty);
        // The worker writes two seconds after its spawn, just before the
        // shape appears; waiting three seconds past the shape means a
        // live worker would have written. Then check content (not mere
        // existence), and that the root is reaped either way.
        let until = shape_at + Duration::from_millis(3000);
        std::thread::sleep(until.saturating_duration_since(Instant::now()));
        assert_no_late_write(&late);
        assert_reaped(root_pid, root_start);
    }

    #[test]
    fn pthread_exit_descendant_is_killed_with_the_tree() {
        // The same leader-gone shape one level down: the descendant is
        // adopted, stopped and killed with the tree, and the tree is
        // proven empty only with its workers dead. (Fails when Z
        // descendants are skipped: ProvenEmpty returns while the worker
        // runs and writes late.)
        let tmp = TempDir::new("j-pthread-descendant");
        let helper = compile_pthread_exit_helper(&tmp.0);
        let ready = tmp.join("ready");
        let pidfile = tmp.join("helper.pid");
        let late = tmp.join("late");
        let mut root = spawn_sh(&format!(
            "{} {} {} {} & exec sleep 30",
            helper.display(),
            ready.display(),
            pidfile.display(),
            late.display()
        ));
        let root_pid = root.id_for_words();
        let helper_pid = wait_pid_file(&pidfile).expect("helper pid");
        assert_ne!(helper_pid, root_pid);
        wait_file(&ready, "ready");
        let helper_start = wait_leader_gone_shape(helper_pid);
        let (root_start, _, _, _) = stat_of(root_pid).expect("root alive");
        let (_, helper_ppid, _, _) = stat_of(helper_pid).expect("helper present");
        assert_eq!(helper_ppid, root_pid, "helper must start attached");
        let shape_at = Instant::now();
        let empty = CompleteTreeMembers::default();
        let verdict = end_contained_tree(&mut root, &opts(&empty, TreeEndMode::Kill, 10));
        assert_eq!(verdict, TreeEndVerdict::ProvenEmpty);
        // Three seconds past the shape: a live worker (writing two
        // seconds after its spawn) would have written by now.
        let until = shape_at + Duration::from_millis(3000);
        std::thread::sleep(until.saturating_duration_since(Instant::now()));
        assert_no_late_write(&late);
        assert_reaped(helper_pid, helper_start);
        assert_reaped(root_pid, root_start);
    }

    #[test]
    fn cgroup_populated_zero_with_live_root_is_not_proven_empty() {
        // Proof from a cgroup needs `populated 0` AND the root reaped:
        // with a live unreaped root the counters prove nothing, however
        // empty the process view looks. (Fails when a missing /proc entry
        // latches the root gone: populated 0 plus an empty view returns
        // ProvenEmpty while the root still runs.)
        let tmp = TempDir::new("k-cgroup-live-root");
        let group = tmp.join("cg");
        std::fs::create_dir(&group).unwrap();
        std::fs::write(group.join("cgroup.kill"), "").unwrap();
        std::fs::write(group.join("cgroup.events"), "populated 0\n").unwrap();
        let empty_view = tmp.join("empty-proc");
        std::fs::create_dir(&empty_view).unwrap();
        let mut root = spawn_sleep("30");
        let root_pid = root.id_for_words();
        let (root_start, _, _, _) = stat_of(root_pid).expect("root alive");
        let empty = CompleteTreeMembers::default();
        let verdict = end_contained_tree(
            &mut root,
            &TreeEndOptions {
                prior: &empty,
                cgroup: Some(&group),
                mode: TreeEndMode::Kill,
                reap_root: true,
                deadline: Instant::now() + Duration::from_millis(500),
                proc_root: Some(&empty_view),
            },
        );
        assert!(
            matches!(verdict, TreeEndVerdict::StillAlive(_)),
            "live unreaped root must not prove empty: {verdict:?}"
        );
        assert!(process_alive(root_pid, root_start));
        assert!(root.try_wait().unwrap().is_none());
        let verdict = end_contained_tree(&mut root, &opts(&empty, TreeEndMode::Kill, 10));
        assert_eq!(verdict, TreeEndVerdict::ProvenEmpty);
    }

    /// A process view with this process and the given `(pid, ppid, state)`
    /// entries, each with one thread.
    fn fake_view(tmp: &TempDir, entries: &[(u32, u32, char)]) -> PathBuf {
        let view = tmp.join("proc");
        let own = (std::process::id(), 1, 'R');
        for &(pid, ppid, state) in entries.iter().chain([&own]) {
            write_task(&view.join(pid.to_string()), pid, ppid, state);
            write_task(&view.join(format!("{pid}/task/{pid}")), pid, ppid, state);
        }
        view
    }

    fn write_task(dir: &Path, pid: u32, ppid: u32, state: char) {
        std::fs::create_dir_all(dir).unwrap();
        let line = format!("{pid} (x) {state} {ppid} 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 1 0 77 0\n");
        std::fs::write(dir.join("stat"), line).unwrap();
    }

    #[test]
    fn cpu_read_drops_a_member_replaced_since_the_scan() {
        // Use our own stable stat row as the new holder. Supply the two
        // possible scan identities without racing actual PID reuse.
        let pid = std::process::id();
        let proc = Path::new("/proc");
        let start = super::read_tree_entry(proc, pid)
            .unwrap()
            .unwrap()
            .starttime;
        let mut scan = super::ActivityTree::default();
        let parse = |raw: &[u8]| {
            let row = super::parse_tree_entry(raw, proc, pid).unwrap();
            Some((row.starttime, 42))
        };
        scan.members.insert(pid, start);
        assert_eq!(scan.cpu_ticks(parse).next(), Some((start, 42)));
        scan.members.insert(pid, start.wrapping_sub(1));
        assert_eq!(scan.cpu_ticks(parse).next(), None);
    }

    #[test]
    fn activity_cpu_ignores_a_member_replaced_after_the_scan() {
        let pid = std::process::id();
        let sample =
            |row: &[u8]| crate::pid_signal::stat_ids_bytes(row).map(|(_, start)| (start, 7));
        let (start, _) = sample(&super::activity_stat(pid).unwrap()).unwrap();
        let mut tree = super::ActivityTree::default();
        tree.members.insert(pid, start);
        assert_eq!(tree.cpu_ticks(sample).next(), Some((start, 7)));
        // The same live row, but the scan had seen an earlier incarnation.
        tree.members.insert(pid, start.wrapping_sub(1));
        assert_eq!(tree.cpu_ticks(sample).next(), None);
    }

    #[test]
    fn spinhost_activity_cannot_construct_complete_members() {
        // Inference becomes ambiguous if either conversion is introduced.
        trait ActivityConversion<Marker> {
            fn check() {}
        }
        impl<T> ActivityConversion<()> for T {}
        impl<T: Into<CompleteTreeMembers>> ActivityConversion<u8> for T {}
        let _ = <super::ActivityTree as ActivityConversion<_>>::check;

        trait CollectsPids<Marker> {
            fn check() {}
        }
        impl<T> CollectsPids<()> for T {}
        impl<T: FromIterator<(u32, u64)>> CollectsPids<u8> for T {}
        let _ = <CompleteTreeMembers as CollectsPids<_>>::check;
    }

    #[test]
    fn spinhost_exited_thread_does_not_hide_live_siblings() {
        let tmp = TempDir::new("spinhost-exited-thread");
        let (root, child) = (4000, 4001);
        let view = fake_view(&tmp, &[(root, 1, 'S'), (child, root, 'S')]);
        let stat = view.join("4000/stat");
        let row = std::fs::read_to_string(&stat).unwrap();
        std::fs::write(&stat, row.replace(" 1 0 77 0", " 2 0 77 0")).unwrap();
        // Thread 4000's directory appears in the listing, but its children
        // file has vanished. Thread 4002 still has a child.
        write_task(&view.join("4000/task/4002"), 4002, 1, 'S');
        std::fs::write(view.join("4000/task/4002/children"), "4001 ").unwrap();
        std::fs::write(view.join("4001/task/4001/children"), "").unwrap();
        let read = super::watch_descendants_at(&view, root, 77).unwrap();
        assert!(read.needs_full_look());
        assert!(read.members().any(|(pid, _)| pid == child));
    }

    #[test]
    fn spinhost_watch_falls_back_when_children_file_is_missing() {
        use std::cell::Cell;

        let tmp = TempDir::new("spinhost-no-children");
        let (root, child) = (4000, 4001);
        let view = fake_view(&tmp, &[(root, 1, 'S'), (child, root, 'S')]);
        let now = Instant::now();
        let scans = Cell::new(0);
        let observe = |at| {
            super::resolve_activity(
                super::watch_descendants_at(&view, root, 77),
                || super::activity_fallback_due(root, 77, at),
                || {
                    scans.set(scans.get() + 1);
                    super::full_activity_at(&view, std::process::id(), root, 77)
                },
            )
        };
        assert!(
            observe(now).unwrap().members().any(|(pid, _)| pid == child),
            "a missing children file hid the child"
        );
        let partial = observe(now + Duration::from_millis(4999)).unwrap();
        assert!(partial.needs_full_look());
        assert_eq!(partial.members().count(), 1);
        assert!(observe(now + Duration::from_secs(5)).is_ok());
        assert_eq!(scans.get(), 2);
    }

    #[test]
    fn spinhost_watch_falls_back_when_churn_hides_a_live_sibling() {
        let tmp = TempDir::new("spinhost-lost-sibling");
        let (root, listed, omitted) = (4010, 4011, 4012);
        let view = fake_view(
            &tmp,
            &[(root, 1, 'S'), (listed, root, 'S'), (omitted, root, 'S')],
        );
        // Reproduce a seq_file offset that skipped a live sibling after
        // an earlier one exited. Even the listed child still exists.
        std::fs::write(view.join("4010/task/4010/children"), "4011 ").unwrap();
        std::fs::write(view.join("4011/task/4011/children"), "").unwrap();
        let walk = super::watch_descendants_at(&view, root, 77).unwrap();
        assert!(!walk.members().any(|(pid, _)| pid == omitted));
        let sample = super::resolve_activity(
            Ok(walk),
            || true,
            || super::full_activity_at(&view, std::process::id(), root, 77),
        )
        .unwrap();
        assert!(sample.members().any(|(pid, _)| pid == omitted));
    }

    #[test]
    fn spinhost_full_tree_members_see_300_children_through_churn() {
        use std::io::Write as _;
        use wefton_execution_ports::process::ProcessPort;

        let tmp = TempDir::new("spinhost-live-siblings");
        let ready = tmp.join("ready");
        let script = r#"
import os, pathlib, select, signal, sys, time

churn, release_churn = os.pipe()
stable, release_stable = os.pipe()
children = []
for index in range(300):
    pid = os.fork()
    if pid == 0:
        os.close(release_churn)
        os.close(release_stable)
        os.read(churn if index % 2 else stable, 1)
        os._exit(0)
    children.append(pid)
os.close(churn)
os.close(stable)
signal.signal(signal.SIGCHLD, signal.SIG_IGN)
ready = pathlib.Path(sys.argv[1])
ready.with_suffix('.new').write_text(' '.join(map(str, children)))
ready.with_suffix('.new').rename(ready)
deadline = time.monotonic() + 3600
while select.select([0], [], [], max(0, deadline - time.monotonic()))[0]:
    data = os.read(0, 150)
    if not data:
        break
    os.write(release_churn, data)
os.close(release_churn)
os.close(release_stable)
"#;
        let mut child = Command::new("/usr/bin/python3")
            .args(["-c", script])
            .arg(&ready)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut release = child.stdin.take().unwrap();
        let root = child.id();
        assert!(root > 1);
        let start_deadline = Instant::now() + Duration::from_secs(60);
        let ids: Vec<u32> = loop {
            if let Ok(file) = std::fs::File::open(&ready) {
                let text = super::read_bounded(file, 3300).unwrap();
                break std::str::from_utf8(&text)
                    .unwrap()
                    .split_ascii_whitespace()
                    .map(|pid| pid.parse().unwrap())
                    .collect();
            }
            assert!(Instant::now() < start_deadline, "fixture did not start");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(ids.len(), 300);
        let proc = Path::new("/proc");
        let identities: Vec<_> = ids
            .into_iter()
            .map(|pid| {
                (
                    pid,
                    super::read_tree_entry(proc, pid)
                        .unwrap()
                        .unwrap()
                        .starttime,
                )
            })
            .collect();
        let port = crate::tree_supervision::native_tree_supervisor(false);
        assert_eq!(port.tree_members(root).unwrap().len(), 301);
        let started = Instant::now();
        for look in 0..500 {
            if look < 450 && look % 3 == 0 {
                release.write_all(b"x").unwrap();
            }
            let members: std::collections::HashSet<_> =
                port.tree_members(root).unwrap().into_iter().collect();
            assert!(members.contains(&root), "look {look} missed the root");
            for (index, &(pid, start)) in identities.iter().enumerate() {
                if members.contains(&pid) {
                    continue;
                }
                let gone = super::read_tree_entry(proc, pid)
                    .unwrap()
                    .is_none_or(|entry| !entry.live || entry.starttime != start);
                assert!(
                    index % 2 == 1 && gone,
                    "look {look} missed a child that should still be present: {pid}"
                );
            }
            if look == 499 {
                assert_eq!(members.len(), 151, "all 150 released siblings must exit");
            }
        }
        eprintln!("500 full looks took {:?}", started.elapsed());
        drop(release);
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            assert!(Instant::now() < deadline, "fixture did not finish");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn stopped_leader_with_a_running_thread_is_not_stopped() {
        let tmp = TempDir::new("l-leader-stopped");
        let view = fake_view(&tmp, &[(4000, 1, 'T')]);
        let entry = super::read_tree_entry(&view, 4000).unwrap().unwrap();
        assert_eq!(super::entry_stopped(&view, 4000, &entry), Ok(true));
        write_task(&view.join("4000/task/4001"), 4001, 1, 'R');
        assert_eq!(super::entry_stopped(&view, 4000, &entry), Ok(false));
    }

    #[test]
    fn reaped_root_number_taken_by_a_stranger_is_not_the_root() {
        let tmp = TempDir::new("m-recycled-root");
        let mut root = spawn_sh("exit 0");
        root.wait().unwrap();
        // The number now shows a running stranger.
        let view = fake_view(&tmp, &[(root.id_for_words(), 1, 'R')]);
        let prior = CompleteTreeMembers::default();
        let id = root.id_for_words();
        let state =
            super::ScanState::new(Some(&mut root), id, None, None, &view, &prior, true).unwrap();
        assert_eq!(state.all_stopped(), Ok(true));
    }

    #[test]
    fn unproven_names_never_enter_a_proven_set() {
        // A prior entry that proves nothing (no such process, or a start
        // that is not its holder's) is dropped at use: unproven names can
        // never seed a walk. A live entry under its sighted start is
        // adopted and tracked. The live behaviour (a recycled number
        // below a tracked process is adopted with its new identity) is
        // proven with real processes in
        // `reap_reuse_tests::real_iso_a_recycled_number_below_tracked_is_adopted_new`.
        let view = std::path::Path::new("/proc");
        let mut root = spawn_sleep("30");
        let id = root.id_for_words();
        let (start, _, _, _) = stat_of(id).expect("root alive");
        for (name, entries, tracked) in [
            ("missing", BTreeMap::from([(4_100_000, 77)]), false),
            (
                "stale",
                BTreeMap::from([(id, start.wrapping_add(1))]),
                false,
            ),
            ("fresh", BTreeMap::from([(id, start)]), true),
        ] {
            let prior = CompleteTreeMembers(entries);
            let key = *prior.0.keys().next().unwrap();
            let state =
                super::ScanState::new(None, u32::MAX, None, None, view, &prior, false).unwrap();
            assert_eq!(state.known.contains_key(&key), tracked, "{name}");
        }
        root.kill().unwrap();
        root.wait().unwrap();
    }

    #[test]
    fn missing_root_in_an_empty_view_proves_nothing() {
        // The handle says that the root runs, whatever the view shows. Its
        // start time is not visible, so it is 0, unknown.
        let tmp = TempDir::new("n-cgroup-empty-view");
        let group = tmp.join("cg");
        std::fs::create_dir(&group).unwrap();
        std::fs::write(group.join("cgroup.kill"), "").unwrap();
        std::fs::write(group.join("cgroup.events"), "populated 0\n").unwrap();
        let empty_view = tmp.join("empty-proc");
        std::fs::create_dir(&empty_view).unwrap();
        let mut root = spawn_sleep("30");
        // The handle says that the root runs: it is named with its true
        // start, adopted while unreaped, never with an unknown 0.
        let (root_start, _, _, _) = stat_of(root.id_for_words()).expect("root alive");
        let empty = CompleteTreeMembers::default();
        let verdict = end_contained_tree(
            &mut root,
            &TreeEndOptions {
                prior: &empty,
                cgroup: Some(&group),
                mode: TreeEndMode::Drain,
                reap_root: false,
                deadline: Instant::now() + Duration::from_millis(100),
                proc_root: Some(&empty_view),
            },
        );
        let named = CompleteTreeMembers::from_test_entries(BTreeMap::from([(
            root.id_for_words(),
            root_start,
        )]));
        root.kill().unwrap();
        root.wait().unwrap();
        assert_eq!(verdict, TreeEndVerdict::StillAlive(named));
    }

    #[test]
    fn cgroup_past_its_deadline_signals_nothing_and_names_survivors() {
        let tmp = TempDir::new("o-cgroup-deadline");
        let group = tmp.join("cg");
        std::fs::create_dir(&group).unwrap();
        std::fs::write(group.join("cgroup.kill"), "").unwrap();
        std::fs::write(group.join("cgroup.events"), "populated 1\n").unwrap();
        let mut member = spawn_sleep("30");
        std::fs::write(
            group.join("cgroup.threads"),
            format!("{}\n", member.id_for_words()),
        )
        .unwrap();
        let (member_start, _, _, _) = stat_of(member.id_for_words()).expect("member alive");
        let mut root = spawn_sh("exit 0");
        root.wait().unwrap();
        let empty = CompleteTreeMembers::default();
        let verdict = end_contained_tree(
            &mut root,
            &TreeEndOptions {
                prior: &empty,
                cgroup: Some(&group),
                mode: TreeEndMode::Kill,
                reap_root: true,
                deadline: Instant::now(),
                proc_root: None,
            },
        );
        let signaled = std::fs::read_to_string(group.join("cgroup.kill")).unwrap();
        let expected = CompleteTreeMembers::from_test_entries(BTreeMap::from([(
            member.id_for_words(),
            member_start,
        )]));
        member.kill().unwrap();
        member.wait().unwrap();
        assert_eq!(signaled, "", "no signal past the deadline");
        assert_eq!(verdict, TreeEndVerdict::StillAlive(expected));
    }

    #[test]
    fn cgroup_road_with_an_expired_deadline_proves_only_emptiness() {
        // With a deadline already past, the cgroup road still proves an
        // empty cgroup (looking only), and writes nothing to cgroup.kill
        // for it: the kill file below is read-only, so any write would
        // fail the call, and ProvenEmpty proves no write happened.
        let tmp = TempDir::new("o-cgroup-expired-empty");
        let group = tmp.join("cg");
        std::fs::create_dir(&group).unwrap();
        std::fs::write(group.join("cgroup.kill"), "").unwrap();
        std::fs::write(group.join("cgroup.events"), "populated 0\n").unwrap();
        std::fs::write(group.join("cgroup.procs"), "").unwrap();
        std::fs::write(group.join("cgroup.threads"), "").unwrap();
        let mut perms = std::fs::metadata(group.join("cgroup.kill"))
            .unwrap()
            .permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(group.join("cgroup.kill"), perms).unwrap();
        let mut root = spawn_sh("exit 0");
        root.wait().unwrap();
        let empty = CompleteTreeMembers::default();
        let verdict = end_contained_tree(
            &mut root,
            &TreeEndOptions {
                prior: &empty,
                cgroup: Some(&group),
                mode: TreeEndMode::Kill,
                reap_root: true,
                deadline: Instant::now(),
                proc_root: None,
            },
        );
        assert_eq!(verdict, TreeEndVerdict::ProvenEmpty);
    }

    #[test]
    fn registry_validates_seeds_and_prunes_dead() {
        // The watcher adopts attached descendants, keeps them across
        // reparenting while live, and prunes verified death (never keeping
        // a stale pin that could seed strangers).
        let tmp = TempDir::new("h-registry");
        let pidfile = tmp.join("child.pid");
        let mut root = spawn_sh(&format!("sleep 30 & echo $! > {}; wait", pidfile.display()));
        let child = wait_pid_file(&pidfile).expect("child pid");
        let (child_start, _, _, _) = stat_of(child).expect("child alive");
        let registry = TreeRegistry::watch(root.id_for_words());
        let mut adopted = false;
        for _ in 0..200 {
            if registry.snapshot().get(&child).copied() == Some(child_start) {
                adopted = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(adopted, "registry must sight the attached child");
        root.kill().unwrap();
        root.wait().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            registry.snapshot().get(&child).copied(),
            Some(child_start),
            "live orphan stays tracked"
        );
        assert!(kill_pinned(child, child_start));
        let mut pruned = false;
        for _ in 0..200 {
            if !registry.snapshot().contains_key(&child) {
                pruned = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(pruned, "dead child must be pruned, not kept stale");
    }

    #[test]
    fn a_recorded_root_gone_names_its_strays_without_ending_them() {
        // A recorded root is reaped elsewhere; its stray outlives it. The
        // end names the stray for a person only: never signalled, and never
        // in a set that could be fed back as a prior.
        let tmp = TempDir::new("n-recorded-gone");
        let pidfile = tmp.join("stray.pid");
        let mut command = Command::new("/bin/sh");
        command
            .args([
                "-c",
                &format!(
                    "sleep 30 >/dev/null 2>&1 & echo $! > {}; sleep 2",
                    pidfile.display()
                ),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut root =
            crate::process_group::spawn_grouped(&mut command).expect("grouped root spawns");
        let id = root.id_for_words();
        let stray = wait_pid_file(&pidfile).expect("stray pid");
        let (stray_start, _, _, _) = stat_of(stray).expect("stray alive");
        let (root_start, _, _, _) = stat_of(id).expect("root alive");
        let pinned =
            crate::proc_ref::ProcRef::from_live_entry(id, root_start).expect("root pinned alive");
        root.wait().unwrap();
        assert!(process_alive(stray, stray_start), "stray must outlive");
        let empty = CompleteTreeMembers::default();
        let verdict = super::end_recorded_tree_from(
            &pinned,
            TreeEndMode::Kill,
            Instant::now() + Duration::from_secs(10),
            &empty,
        );
        let TreeEndVerdict::Unconfirmed(names) = verdict else {
            panic!("strays must be named without proof, got {verdict:?}");
        };
        assert_eq!(names.get(&stray), Some(&stray_start));
        assert!(
            process_alive(stray, stray_start),
            "naming must never signal the stray"
        );
        assert!(kill_pinned(stray, stray_start));
    }
}
