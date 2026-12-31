//! Process identity for signalling: (pid, start time), never a bare pid.
//!
//! A [`ProcRef`] names one process incarnation: its number plus the start
//! time the kernel assigned it. It cannot be built from a bare number:
//! every constructor re-reads the process table and pins the start time it
//! sees, and every constructor refuses pid 0 and 1, our own pid, and any
//! pid that is a parent (direct or distant) of this process. A stale or
//! recycled number therefore cannot become a signal target: the pin either
//! matches the live holder or construction fails.
//!
//! A [`ProcRef`] is an identity, never a permission: nothing is signalled
//! through it. The only type a signal can be sent to is [`Signallable`],
//! made by the one constructor [`Signallable::adopt`]. It opens the pidfd
//! FIRST, then reads through that same process its start time, its group
//! and session (and, where wefton owns one, its cgroup), and proves with
//! the pidfd that it is still the same process after the reading. All of
//! them must be the expected ones; anything else (another group, a start
//! older than the root, an unreadable entry) is no member: not adopted,
//! not signalled, not an error of the whole look.
//!
//! After adoption the value is proven again before every signal, and
//! before every verdict that names it. Group, session and cgroup are
//! conditions of ADOPTION only: what proves a held value depends on its
//! pin. A value that holds a pidfd IS that process until the pidfd says
//! it has exited: the proof asks the pidfd (and the start time where the
//! pidfd cannot answer), never the group, so a member that calls setsid
//! or setpgid after it was adopted is still ours — signalled, counted as
//! alive, and the tree is not empty while it runs. A value without a
//! pidfd (old kernels, exhausted file descriptors) keeps the group and
//! session check, and a mismatch answers "cannot prove": the value is
//! kept and reported, never dead and never dropped. "Dead" is said only
//! when the process has provably ended.
//!
//! Without pidfd the adoption and the signal fall back to re-checked reads
//! by number, leaving the classic microsecond race, plus one residual of
//! the pidfd path itself: a victim adopted from a scan's exact row that
//! dies and is recycled under the same tick, group and session between the
//! scan and the adoption cannot be told apart. Adopting by membership
//! (group, session, born no earlier than the root) has no such residual: a
//! number recycled into the same group while the root holds it is
//! necessarily a member, and anything else fails the group check.
//!
//! Linux only: the start time is the starttime tick. Termination on
//! other systems stays with their own machinery; here every
//! constructor fails closed.

#[cfg(target_os = "linux")]
use std::collections::HashSet;

/// One process incarnation: its number plus its kernel start time.
///
/// The fields are private: the only way to obtain a value is through a
/// constructor that re-reads the process table ([`ProcRef::from_child`],
/// [`ProcRef::from_live_entry`], [`ProcRef::adopt_current`], or the
/// crate-internal scan adoption), and every constructor refuses pid 0 and
/// 1, our own pid, and our parents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProcRef {
    pid: u32,
    start: u64,
}

/// What adopting the current holder of a number found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdoptResult {
    /// The number currently names a live, adoptable process; pinned.
    Live(ProcRef),
    /// The number names nothing, or a dead (single-threaded zombie) holder.
    Gone,
    /// The number must never be signalled (0, 1, us, a parent of ours), the
    /// holder's identity differs from what was asked, or the process table
    /// could not be read: fail closed.
    Refused,
}

/// Liveness of a pinned incarnation, re-read from the process table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcLiveness {
    /// Live under the pinned start time.
    Live,
    /// Gone, dead, or recycled under a new start time.
    Gone,
    /// Could not be inspected; never treated as either.
    Unknown,
}

impl ProcRef {
    /// The process number. Never 0, 1, ours, or a parent of ours.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// The pinned start time: Linux starttime ticks.
    pub fn start(&self) -> u64 {
        self.start
    }

    /// Pin our live child. `None` when the child is already gone (a zombie
    /// or reaped number pins nothing) or the table is unreadable. Our own
    /// unreaped child cannot be recycled, so the pin is exact.
    pub fn from_child(child: &crate::reap::Waited) -> Option<ProcRef> {
        #[cfg(target_os = "linux")]
        let pid = child.unreaped()?.pid();
        #[cfg(not(target_os = "linux"))]
        let pid = child.id_for_words();
        match Self::adopt_current(pid) {
            AdoptResult::Live(target) => Some(target),
            AdoptResult::Gone | AdoptResult::Refused => None,
        }
    }

    /// Pin our own unreaped child from its stat row, however it died:
    /// the number cannot be recycled while we hold it, so the row's
    /// start is authoritative even for a zombie. `None` only when the
    /// row itself cannot be read. Only for children we have not waited
    /// on; recorded numbers must go through [`ProcRef::from_live_entry`].
    #[cfg(target_os = "linux")]
    pub(crate) fn from_unreaped_child(child: &crate::reap::Waited) -> Option<ProcRef> {
        let pid = child.unreaped()?.pid();
        if pid <= 1 || pid == std::process::id() {
            return None;
        }
        let start = platform::stat_start_of(pid)?;
        Some(ProcRef { pid, start })
    }

    #[cfg(all(unix, not(target_os = "linux")))]
    pub(crate) fn from_unreaped_child(_child: &crate::reap::Waited) -> Option<ProcRef> {
        None
    }

    /// Pin the number only while its live holder matches `start`, the start
    /// time read from an earlier entry. `None` when the holder is gone,
    /// dead, recycled (a different start), refused, or unreadable.
    pub fn from_live_entry(pid: u32, start: u64) -> Option<ProcRef> {
        match Self::adopt_current(pid) {
            AdoptResult::Live(target) if target.start == start => Some(target),
            _ => None,
        }
    }

    /// Pin the live holder of `pid` only where `recorded` proves it is the
    /// recorded process: the exact comparison of start identities. A record
    /// that only might name it, or names another, pins nothing.
    #[cfg(target_os = "linux")]
    pub fn from_record(pid: u32, recorded: std::time::SystemTime) -> AdoptResult {
        // The first look decides: looking again could pin a number recycled
        // since, without ever checking the record.
        let first = Self::adopt_current(pid);
        let AdoptResult::Live(target) = first else {
            return first;
        };
        let identity = crate::start_identity::boot_id().and_then(|boot| {
            crate::start_identity::from_ticks(
                boot,
                target.start,
                crate::process_identity::clk_tck(),
            )
        });
        match identity {
            Some(now)
                if crate::process_identity::process_start_times_match(recorded, now, None) =>
            {
                AdoptResult::Live(target)
            }
            _ => AdoptResult::Refused,
        }
    }

    /// Adopt whatever live process holds `pid` right now, pinning its
    /// current start time. Callers that mean a *recorded* incarnation must
    /// compare [`ProcRef::start`] against their record (or use
    /// [`ProcRef::from_live_entry`): a number recycled before this call pins
    /// the new holder.
    pub fn adopt_current(pid: u32) -> AdoptResult {
        platform::adopt_current(pid)
    }

    /// Re-read the holder: live under the pinned start, gone/recycled, or
    /// unreadable. An identity check only: signalling goes through
    /// [`Signallable`], never through this type.
    pub fn liveness(&self) -> ProcLiveness {
        platform::liveness(self)
    }

    /// Pin our live child for a process-group signal: like
    /// [`ProcRef::from_child`], and additionally the child must still lead
    /// its own group, so the group number is ours to signal.
    #[cfg(target_os = "linux")]
    pub fn from_group_leader(child: &crate::reap::Waited) -> Option<ProcRef> {
        let pid = child.unreaped()?.pid();
        if platform::refused(pid) {
            return None;
        }
        match platform::read_stat_at(std::path::Path::new("/proc"), pid) {
            platform::ReadOutcome::Present(entry)
                if entry.live && entry.pgid == pid && !platform::is_ancestor_of_self(pid) =>
            {
                Some(ProcRef {
                    pid,
                    start: entry.start,
                })
            }
            _ => None,
        }
    }

    /// Re-verify a recorded (pid, start) pair against an injectable process
    /// view: the [`ProcRef::from_live_entry`] check with `proc` instead of
    /// `/proc`. Ancestry is always walked on the real table: it is about
    /// this process, not the view. A test seam; production passes `/proc`.
    #[cfg(target_os = "linux")]
    pub(crate) fn from_live_entry_at(
        proc: &std::path::Path,
        pid: u32,
        start: u64,
    ) -> Option<ProcRef> {
        if platform::refused(pid) {
            return None;
        }
        match platform::read_stat_at(proc, pid) {
            platform::ReadOutcome::Present(entry)
                if entry.live && entry.start == start && !platform::is_ancestor_of_self(pid) =>
            {
                Some(ProcRef {
                    pid,
                    start: entry.start,
                })
            }
            _ => None,
        }
    }
}

/// What start time a signallable process must prove.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartProof {
    /// The scan just saw this exact start for the number.
    Seen(u64),
    /// A member born no earlier than the root: anything older never
    /// belonged to this tree.
    SinceRoot(u64),
}

/// What a process must prove to become signallable: its group, its
/// session, and its start time. All of them must be the expected ones.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Membership {
    pub(crate) pgid: u32,
    pub(crate) session: u32,
    pub(crate) start: StartProof,
}

/// What re-proving a held value found.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Proven {
    /// Still the same live process. A value that holds a pidfd is proven
    /// by the pidfd (and the start time where the pidfd cannot answer),
    /// never by its group; a bare value additionally proves the group and
    /// session it was adopted under.
    Alive,
    /// The process has provably ended: the pidfd says it exited, or its
    /// number provably names nothing (or no longer this incarnation).
    Dead,
    /// Could not be proven: unreadable, or a bare value whose group or
    /// session changed. Kept and reported by every consumer, never
    /// dropped and never treated as empty.
    Unknown,
}

/// One process that may be signalled: its number plus the start time,
/// group and session proven at adoption, plus the pidfd that pins the
/// process itself where the kernel gave one.
///
/// Made ONLY by [`Signallable::adopt`]: the fields are private and the
/// census test fails any other construction site. Every signal goes
/// through [`Signallable::signal`], which proves the held value again
/// right before sending: by the pidfd where one is held (never the
/// group), else by the re-read row (start, group and session).
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub(crate) struct Signallable {
    pid: u32,
    start: u64,
    pgid: u32,
    session: u32,
    fd: Option<std::os::fd::OwnedFd>,
}

#[cfg(target_os = "linux")]
impl Clone for Signallable {
    fn clone(&self) -> Self {
        Self {
            pid: self.pid,
            start: self.start,
            pgid: self.pgid,
            session: self.session,
            // A pin that cannot be duplicated degrades to a bare value:
            // re-proven before use like any other.
            fd: self.fd.as_ref().and_then(|fd| fd.try_clone().ok()),
        }
    }
}

/// Identity only: two values for the same (pid, start time) pair are
/// equal, however they are pinned.
#[cfg(target_os = "linux")]
impl PartialEq for Signallable {
    fn eq(&self, other: &Self) -> bool {
        self.pid == other.pid && self.start == other.start
    }
}

#[cfg(target_os = "linux")]
impl Eq for Signallable {}

#[cfg(target_os = "linux")]
impl PartialOrd for Signallable {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(target_os = "linux")]
impl Ord for Signallable {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.pid, self.start).cmp(&(other.pid, other.start))
    }
}

/// Open a pidfd for exit polling only, without proving identity. S9 home
/// for the number-taking open: the caller already holds the child
/// unreaped (so the number cannot have been recycled) and only waits on
/// the fd, never signals through it.
#[cfg(target_os = "linux")]
pub fn open_poll_pidfd(pid: rustix::process::Pid) -> Option<std::os::fd::OwnedFd> {
    rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()).ok()
}

#[cfg(target_os = "linux")]
impl Signallable {
    /// The process number. Never 0, 1, ours, or a parent of ours.
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    /// The proven start time.
    pub(crate) fn start(&self) -> u64 {
        self.start
    }

    /// The ONE constructor: adopt `pid` as a signallable member. It opens
    /// the pidfd FIRST, then reads through that same process its start
    /// time, its group and session (and, where wefton owns one for the
    /// tree, its cgroup must be listed in `cgroup`), and proves with the
    /// pidfd that it is still the same process after the reading. All of
    /// them must be the expected ones; anything else (another group, a
    /// start older than the root, an unreadable entry) is no member:
    /// `None`, silently, never an error of the whole look.
    ///
    /// Refused outright: 0, 1, numbers no signal call takes, our own
    /// number, and our parents (against one chain walked now; an
    /// unreadable chain fails the adoption). Our own group is refused as
    /// a membership claim ([`StartProof::SinceRoot`]): a member of it is
    /// by definition not a member of the tree's group. Exact
    /// re-adoptions of one recorded process are unaffected, so our own
    /// children that share our group stay signallable by identity.
    pub(crate) fn adopt(
        pid: u32,
        expect: &Membership,
        cgroup: Option<&std::path::Path>,
    ) -> Option<Self> {
        if pid <= 1 || pid == std::process::id() {
            return None;
        }
        let raw = i32::try_from(pid).ok().filter(|raw| *raw > 1)?;
        let target = rustix::process::Pid::from_raw(raw)?;
        let ancestors = platform::self_ancestor_set()?;
        if ancestors.contains(&pid) {
            return None;
        }
        if matches!(expect.start, StartProof::SinceRoot(_)) {
            let own =
                match platform::read_stat_at(std::path::Path::new("/proc"), std::process::id()) {
                    platform::ReadOutcome::Present(entry) => entry.pgid,
                    _ => return None,
                };
            if expect.pgid == own {
                return None;
            }
        }
        // The pidfd first: from here a live holder cannot lose its number
        // without the fd telling. Where the kernel gives none the value
        // stays bare and every use re-checks by number instead.
        let fd = rustix::process::pidfd_open(target, rustix::process::PidfdFlags::empty()).ok();
        let proc = std::path::Path::new("/proc");
        let entry = match platform::read_stat_at(proc, pid) {
            platform::ReadOutcome::Present(entry) => entry,
            platform::ReadOutcome::Gone | platform::ReadOutcome::Unreadable => return None,
        };
        if !entry.live {
            return None;
        }
        // Prove it is still the same process after the reading: a holder
        // that died and whose number was recycled under the same tick is
        // told by the fd, not by the number.
        if let Some(fd) = &fd
            && platform::pidfd_exited(fd) != Some(false)
        {
            return None;
        }
        if entry.pgid != expect.pgid || entry.session != expect.session {
            return None;
        }
        match expect.start {
            StartProof::Seen(start) if entry.start != start => return None,
            StartProof::SinceRoot(first) if entry.start < first => return None,
            StartProof::Seen(_) | StartProof::SinceRoot(_) => {}
        }
        // Where wefton owns a cgroup for the tree, the process must be
        // listed in it: the fd holds the process, the listing binds it.
        if let Some(owned) = cgroup
            && !cgroup_lists(owned, pid).unwrap_or(false)
        {
            return None;
        }
        // Named in full so the census finds the one construction site.
        Some(Signallable {
            pid,
            start: entry.start,
            pgid: entry.pgid,
            session: entry.session,
            fd,
        })
    }

    /// Adopt the recorded incarnation `(pid, start)`: the re-read must
    /// still show it under its recorded start. A convenience over
    /// [`Signallable::adopt`], not a second constructor: same-tick
    /// recycling between the row read and the adoption is its residual.
    pub(crate) fn adopt_recorded(pid: u32, start: u64) -> Option<Self> {
        let row = match platform::read_stat_at(std::path::Path::new("/proc"), pid) {
            platform::ReadOutcome::Present(entry) if entry.live && entry.start == start => entry,
            _ => return None,
        };
        Self::adopt(
            pid,
            &Membership {
                pgid: row.pgid,
                session: row.session,
                start: StartProof::Seen(start),
            },
            None,
        )
    }

    /// Adopt whatever live process holds `pid` now, pinning its current
    /// row. For handle-owned roots (whose number cannot be recycled) and
    /// tests; recorded incarnations go through
    /// [`Signallable::adopt_recorded`].
    pub(crate) fn adopt_current_holder(pid: u32) -> Option<Self> {
        let row = match platform::read_stat_at(std::path::Path::new("/proc"), pid) {
            platform::ReadOutcome::Present(entry) if entry.live => entry,
            _ => return None,
        };
        Self::adopt(
            pid,
            &Membership {
                pgid: row.pgid,
                session: row.session,
                start: StartProof::Seen(row.start),
            },
            None,
        )
    }

    /// Prove the held value again. A value that holds a pidfd IS that
    /// process until the pidfd says it has exited: the pidfd is asked
    /// (and the start time where the pidfd cannot answer), never the
    /// group — a member that called setsid or setpgid after adoption is
    /// still ours. A bare value keeps the group and session check, and a
    /// mismatch answers "cannot prove". "Dead" is said only when the
    /// process has provably ended. Ancestry is not re-checked: a member
    /// can never enter our ancestry (orphans are reparented up to
    /// ancestors, never down), so the adoption-time check stands.
    pub(crate) fn verify(&self) -> Proven {
        if self.pid <= 1 || self.pid == std::process::id() {
            // Unreachable for adopted values (adoption refuses these);
            // "cannot prove", never "dead": nothing here proves an end.
            return Proven::Unknown;
        }
        if let Some(fd) = &self.fd {
            match platform::pidfd_exited(fd) {
                Some(true) => return Proven::Dead,
                Some(false) => return Proven::Alive,
                // The poll itself failed: fall through to the start-time
                // check below, still without asking the group.
                None => {}
            }
        }
        // No pidfd to ask (old kernel, exhausted table, broken poll): the
        // number's current row decides. A row under another start is a
        // recycled number (reuse needs our holder dead and reaped), and a
        // missing row or a dead holder of our own start is our end: all
        // provably ended. A bare live row under our start but another
        // group or session cannot be told from a same-tick stranger, so
        // it is "cannot prove": kept and reported, never dead.
        match platform::read_stat_at(std::path::Path::new("/proc"), self.pid) {
            platform::ReadOutcome::Present(entry) if entry.start != self.start => Proven::Dead,
            platform::ReadOutcome::Present(entry) if !entry.live => Proven::Dead,
            platform::ReadOutcome::Present(entry)
                if self.fd.is_some()
                    || (entry.pgid == self.pgid && entry.session == self.session) =>
            {
                Proven::Alive
            }
            platform::ReadOutcome::Present(_) => Proven::Unknown,
            platform::ReadOutcome::Gone => Proven::Dead,
            platform::ReadOutcome::Unreadable => Proven::Unknown,
        }
    }

    /// Whether the value holds a pidfd pin (counted by the portion bound).
    pub(crate) fn has_pin(&self) -> bool {
        self.fd.is_some()
    }

    /// Drop the held pidfd, keeping the proven identity: the value then
    /// verifies by number like one adopted without a pidfd. Used to bound
    /// the pins one end call holds (more members than descriptors), never
    /// to widen what may be signalled.
    pub(crate) fn release_pin(&mut self) {
        self.fd = None;
    }

    /// Signal the proven process, proven again right before: through the
    /// held pidfd where one was adopted, otherwise by number directly
    /// after the check. Returns whether a signal was issued. Only a value
    /// proven [`Proven::Alive`] is signalled: a dead, recycled, or
    /// unreadable holder, and a bare value whose group or session
    /// changed, gets no signal.
    pub(crate) fn signal(&self, signal: rustix::process::Signal) -> bool {
        if !matches!(self.verify(), Proven::Alive) {
            return false;
        }
        if let Some(fd) = &self.fd {
            return rustix::process::pidfd_send_signal(fd, signal).is_ok();
        }
        i32::try_from(self.pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
            .is_some_and(|raw| rustix::process::kill_process(raw, signal).is_ok())
    }
}

/// How many pidfds one held set keeps at once: an eighth of the
/// descriptor table. Three sets can be held at once (the handle's
/// leftovers, the caller's prior, the tracked set), and scans, re-proofs
/// and transient opens need room beside them, however many members the
/// tree has. Members past the bound verify by number (start, group,
/// session) like the old-kernel path; whatever cannot be proven is kept
/// and reported, never dropped.
#[cfg(target_os = "linux")]
pub(crate) fn pin_bound() -> usize {
    let eighth = rustix::process::getrlimit(rustix::process::Resource::Nofile)
        .current
        .and_then(|soft| usize::try_from(soft).ok())
        .map(|soft| soft / 8)
        .unwrap_or(32);
    eighth.clamp(4, 128)
}

/// Counts the pins taken during one accumulation loop, releasing each pin
/// past [`pin_bound`] at once: the loop never holds more than the bound,
/// however many members it adopts (trimming only afterwards would fill
/// the table mid-loop and leave later members unadopted for lack of a
/// descriptor to read them with).
#[cfg(target_os = "linux")]
pub(crate) struct PinTaker {
    bound: usize,
    taken: usize,
}

#[cfg(target_os = "linux")]
impl PinTaker {
    pub(crate) fn new() -> Self {
        Self {
            bound: pin_bound(),
            taken: 0,
        }
    }

    /// Count an already-held pin (a retained member): later takes in this
    /// loop see it as taken.
    pub(crate) fn observe(&mut self, member: &Signallable) {
        if member.has_pin() {
            self.taken += 1;
        }
    }

    /// Keep the pin while the bound allows it, else release it at once.
    pub(crate) fn take(&mut self, member: &mut Signallable) {
        if member.has_pin() {
            if self.taken >= self.bound {
                member.release_pin();
            } else {
                self.taken += 1;
            }
        }
    }
}

/// Release the pins past [`pin_bound`]: the end works through more
/// members than descriptors in portions instead of holding a pidfd for
/// every member at once (which would leave no descriptor for the scans
/// and re-proofs). The caller passes pid order, so the kept pins are
/// deterministic and retries keep the same ones.
#[cfg(target_os = "linux")]
pub(crate) fn trim_pins_to_bound<'m>(members: impl Iterator<Item = &'m mut Signallable>) {
    let bound = pin_bound();
    let mut kept = 0;
    for member in members {
        if member.has_pin() {
            if kept >= bound {
                member.release_pin();
            } else {
                kept += 1;
            }
        }
    }
}

/// Whether `pid` is listed in the `cgroup.threads` files of `cgroup` or
/// below it. `None` when the listing cannot be read: fail closed.
#[cfg(target_os = "linux")]
fn cgroup_lists(cgroup: &std::path::Path, pid: u32) -> Option<bool> {
    fn walk(dir: &std::path::Path, top: &std::path::Path, pid: u32) -> Option<bool> {
        let threads = dir.join("cgroup.threads");
        match std::fs::read_to_string(&threads) {
            Ok(text) => {
                if text
                    .split_whitespace()
                    .any(|word| word.parse::<u32>() == Ok(pid))
                {
                    return Some(true);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && dir != top => {}
            Err(_) => return None,
        }
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && dir != top => {
                return Some(false);
            }
            Err(_) => return None,
        };
        for entry in entries {
            let entry = entry.ok()?;
            if entry.file_type().ok()?.is_dir() && walk(&entry.path(), top, pid)? {
                return Some(true);
            }
        }
        Some(false)
    }
    walk(cgroup, cgroup, pid)
}

#[cfg(target_os = "linux")]
pub(crate) mod platform {
    use super::{AdoptResult, HashSet, ProcLiveness, ProcRef};

    pub(crate) struct ProcStat {
        pub(crate) ppid: u32,
        pub(crate) pgid: u32,
        pub(crate) session: u32,
        pub(crate) start: u64,
        pub(crate) live: bool,
    }

    pub(crate) enum ReadOutcome {
        Present(ProcStat),
        Gone,
        Unreadable,
    }

    /// Read one `<proc>/<pid>/stat`. Only NotFound/ESRCH is gone; anything
    /// else unreadable is [`ReadOutcome::Unreadable`], never gone.
    pub(crate) fn read_stat_at(proc: &std::path::Path, pid: u32) -> ReadOutcome {
        let raw = match std::fs::read(proc.join(format!("{pid}/stat"))) {
            Ok(raw) => raw,
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    || error.raw_os_error() == Some(libc::ESRCH) =>
            {
                return ReadOutcome::Gone;
            }
            Err(_) => return ReadOutcome::Unreadable,
        };
        let Some(end) = raw.iter().rposition(|&byte| byte == b')') else {
            return ReadOutcome::Unreadable;
        };
        let Ok(rest) = std::str::from_utf8(&raw[end + 1..]) else {
            return ReadOutcome::Unreadable;
        };
        let mut fields = rest.split_whitespace();
        let (Some(state), Some(ppid), Some(pgid), Some(session)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return ReadOutcome::Unreadable;
        };
        // Fields after session: tty tpgid flags minflt cminflt
        // majflt cmajflt utime stime cutime cstime priority nice
        // num_threads itrealvalue starttime.
        let (Ok(ppid), Ok(pgid), Ok(session), Some(threads), Some(start)) = (
            ppid.parse::<u32>(),
            pgid.parse::<u32>(),
            session.parse::<u32>(),
            fields.nth(13),
            fields.nth(1),
        ) else {
            return ReadOutcome::Unreadable;
        };
        let (Ok(threads), Ok(start)) = (threads.parse::<u32>(), start.parse::<u64>()) else {
            return ReadOutcome::Unreadable;
        };
        let state = state.as_bytes().first().copied().unwrap_or(b'?');
        ReadOutcome::Present(ProcStat {
            ppid,
            pgid,
            session,
            start,
            // A leader that left via pthread_exit shows Z or X while its
            // worker threads still run: the process is alive.
            live: (state != b'Z' && state != b'X') || threads > 1,
        })
    }

    /// Whether `pid` can never be adopted, without reading its entry.
    pub(crate) fn refused(pid: u32) -> bool {
        pid <= 1 || pid == std::process::id()
    }

    /// Walk our parent chain on the real table. `None` means uncertain
    /// (unreadable mid-walk, or absurdly deep): the caller fails closed.
    pub(crate) fn self_ancestor_set() -> Option<HashSet<u32>> {
        let proc = std::path::Path::new("/proc");
        let mut chain = HashSet::new();
        let mut cursor = std::process::id();
        for _ in 0..1024 {
            let parent = match read_stat_at(proc, cursor) {
                ReadOutcome::Present(entry) => entry.ppid,
                ReadOutcome::Gone | ReadOutcome::Unreadable => return None,
            };
            if parent <= 1 {
                return Some(chain);
            }
            if !chain.insert(parent) {
                return Some(chain);
            }
            cursor = parent;
        }
        None
    }

    /// Whether `pid` is a parent of this process. Uncertain reads fail
    /// closed (counted as a parent).
    pub(crate) fn is_ancestor_of_self(pid: u32) -> bool {
        match self_ancestor_set() {
            Some(chain) => chain.contains(&pid),
            None => true,
        }
    }

    /// The stat start time of any present row, zombies included. No
    /// liveness check: only our own unreaped children qualify, and
    /// their numbers cannot be recycled.
    pub(crate) fn stat_start_of(pid: u32) -> Option<u64> {
        let raw = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
        let (_, start) = crate::pid_signal::stat_ids_bytes(&raw)?;
        Some(start)
    }

    pub(crate) fn adopt_current(pid: u32) -> AdoptResult {
        if refused(pid) {
            return AdoptResult::Refused;
        }
        match read_stat_at(std::path::Path::new("/proc"), pid) {
            ReadOutcome::Gone => AdoptResult::Gone,
            ReadOutcome::Unreadable => AdoptResult::Refused,
            ReadOutcome::Present(entry) if !entry.live => AdoptResult::Gone,
            ReadOutcome::Present(_) if is_ancestor_of_self(pid) => AdoptResult::Refused,
            ReadOutcome::Present(entry) => AdoptResult::Live(ProcRef {
                pid,
                start: entry.start,
            }),
        }
    }

    pub(crate) fn liveness(target: &ProcRef) -> ProcLiveness {
        if refused(target.pid) {
            return ProcLiveness::Gone;
        }
        match read_stat_at(std::path::Path::new("/proc"), target.pid) {
            ReadOutcome::Present(entry) if entry.live && entry.start == target.start => {
                ProcLiveness::Live
            }
            ReadOutcome::Present(_) => ProcLiveness::Gone,
            ReadOutcome::Gone => ProcLiveness::Gone,
            ReadOutcome::Unreadable => ProcLiveness::Unknown,
        }
    }

    /// Whether the process a pidfd pins has exited, asked of the fd alone
    /// (a pidfd is pollable: readable means exited). `None` when the poll
    /// itself fails: the caller falls back to a start-time check instead of
    /// trusting either answer. Unlike a start-time re-read this tells a dead
    /// process from a number recycled under the same start tick.
    #[allow(unsafe_code)]
    pub(crate) fn pidfd_exited(fd: &std::os::fd::OwnedFd) -> Option<bool> {
        use std::os::fd::AsRawFd;
        loop {
            let mut queried = libc::pollfd {
                fd: fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid pollfd, no data written anywhere else.
            let ready = unsafe { libc::poll(&mut queried, 1, 0) };
            if ready < 0 {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return None;
            }
            return Some(ready > 0);
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) mod platform {
    use super::{AdoptResult, ProcLiveness, ProcRef};

    /// Whether `pid` can never be adopted, without reading its entry.
    #[allow(dead_code)]
    pub(crate) fn refused(pid: u32) -> bool {
        pid <= 1 || pid == std::process::id()
    }

    /// No start-time source on this platform: fail closed, always.
    pub(crate) fn adopt_current(_pid: u32) -> AdoptResult {
        AdoptResult::Refused
    }

    pub(crate) fn liveness(_target: &ProcRef) -> ProcLiveness {
        ProcLiveness::Unknown
    }

    /// Unreachable: adoption always fails closed above.
    #[allow(dead_code)]
    pub(crate) fn is_ancestor_of_self(_pid: u32) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    use super::ProcLiveness;
    use super::{AdoptResult, ProcRef};

    #[test]
    fn reserved_numbers_are_never_adopted() {
        for pid in [0, 1, std::process::id()] {
            assert_eq!(
                ProcRef::adopt_current(pid),
                AdoptResult::Refused,
                "pid {pid} must be refused"
            );
            assert_eq!(ProcRef::from_live_entry(pid, 0), None);
            assert_eq!(ProcRef::from_live_entry(pid, 1), None);
            #[cfg(target_os = "linux")]
            {
                let expect = super::Membership {
                    pgid: u32::MAX,
                    session: u32::MAX,
                    start: super::StartProof::SinceRoot(1),
                };
                assert_eq!(super::Signallable::adopt(pid, &expect, None), None);
                assert_eq!(super::Signallable::adopt_recorded(pid, 42), None);
                assert_eq!(super::Signallable::adopt_current_holder(pid), None);
            }
        }
    }

    #[test]
    fn absent_numbers_are_gone_or_refused_never_live() {
        // u32::MAX is no live process on any host; other platforms fail
        // closed (Refused), Linux reports Gone.
        match ProcRef::adopt_current(u32::MAX) {
            AdoptResult::Live(target) => {
                panic!("absent pid adopted: {target:?}")
            }
            AdoptResult::Gone | AdoptResult::Refused => {}
        }
        assert_eq!(ProcRef::from_live_entry(u32::MAX, 0), None);
    }

    /// Our parent's number, read without signalling anything.
    #[cfg(target_os = "linux")]
    fn parent_pid() -> Option<u32> {
        let raw = std::fs::read("/proc/self/stat").ok()?;
        let end = raw.iter().rposition(|&byte| byte == b')')?;
        let rest = std::str::from_utf8(&raw[end + 1..]).ok()?;
        rest.split_whitespace().nth(1)?.parse().ok()
    }

    #[cfg(target_os = "linux")]
    /// Adoption proves group, session and start: a foreign group, a
    /// foreign session, or a start older than demanded is no member,
    /// whatever the listing said. This is the fix point of a listing
    /// that kept a number on a transient getpgid error (the stat row it
    /// adopts from is re-read and must prove membership): signals
    /// nothing, adopts only the test's own child.
    #[cfg(target_os = "linux")]
    #[test]
    fn adopt_proves_group_session_and_start() {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new("/bin/sleep");
        child.arg("30").process_group(0);
        child
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let mut child = child.spawn().expect("spawn a grouped child");
        let pid = child.id();
        let row = match super::platform::read_stat_at(std::path::Path::new("/proc"), pid) {
            super::platform::ReadOutcome::Present(entry) => entry,
            _ => panic!("the own child must be readable"),
        };
        assert!(row.live);
        let own = match super::platform::read_stat_at(
            std::path::Path::new("/proc"),
            std::process::id(),
        ) {
            super::platform::ReadOutcome::Present(entry) => entry,
            _ => panic!("our own row must be readable"),
        };
        assert_ne!(row.pgid, own.pgid, "the child leads its own group");
        let member = || super::Membership {
            pgid: row.pgid,
            session: row.session,
            start: super::StartProof::SinceRoot(1),
        };
        // The true membership adopts.
        assert!(super::Signallable::adopt(pid, &member(), None).is_some());
        // A foreign group is no member.
        let mut foreign = member();
        foreign.pgid = u32::MAX;
        assert_eq!(super::Signallable::adopt(pid, &foreign, None), None);
        // Our own group is refused as a membership claim.
        let mut ours = member();
        ours.pgid = own.pgid;
        assert_eq!(super::Signallable::adopt(pid, &ours, None), None);
        // A foreign session is no member.
        let mut session = member();
        session.session ^= 1;
        assert_eq!(super::Signallable::adopt(pid, &session, None), None);
        // A start older than demanded is no member; the boundary adopts.
        let mut old = member();
        old.start = super::StartProof::SinceRoot(row.start.saturating_add(1));
        assert_eq!(super::Signallable::adopt(pid, &old, None), None);
        let mut edge = member();
        edge.start = super::StartProof::SinceRoot(row.start);
        assert!(super::Signallable::adopt(pid, &edge, None).is_some());
        // The recorded incarnation adopts exactly.
        assert!(super::Signallable::adopt_recorded(pid, row.start).is_some());
        assert_eq!(
            super::Signallable::adopt_recorded(pid, row.start.saturating_add(1)),
            None
        );
        let _ = child.kill();
        let _ = child.wait();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn parent_is_never_adopted() {
        let Some(parent) = parent_pid() else {
            eprintln!("SKIP parent refusal: cannot read our own ppid");
            return;
        };
        if parent <= 1 {
            eprintln!("SKIP parent refusal: our parent is {parent}");
            return;
        }
        assert_eq!(
            ProcRef::adopt_current(parent),
            AdoptResult::Refused,
            "our parent {parent} must be refused"
        );
        assert_eq!(ProcRef::from_live_entry(parent, 0), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unreaped_zombie_child_still_pins() {
        // Our own exited-but-unreaped child pins from its row: the
        // number cannot be recycled while we hold it.
        let mut child = std::process::Command::new("/bin/true")
            .spawn()
            .map(crate::reap::Waited::of_new)
            .expect("spawn a child that exits at once");
        let pid = child.id_for_words();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            if ProcRef::from_child(&child).is_none() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the child never exited"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let pin = ProcRef::from_unreaped_child(&child).expect("the zombie row pins the child");
        assert_eq!(pin.pid(), pid);
        let _ = child.wait();
    }

    /// A live pid that is neither us nor our parent, found by reading only.
    /// Never signals: adoption pins without touching the holder.
    #[cfg(target_os = "linux")]
    fn live_stranger() -> Option<ProcRef> {
        let parent = parent_pid().unwrap_or(0);
        let own = std::process::id();
        let mut candidates: Vec<u32> = std::fs::read_dir("/proc")
            .ok()?
            .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok())
            .filter(|pid| *pid > 1 && *pid != own && *pid != parent)
            .collect();
        candidates.sort_unstable();
        candidates
            .into_iter()
            .find_map(|pid| match ProcRef::adopt_current(pid) {
                AdoptResult::Live(target) => Some(target),
                AdoptResult::Gone | AdoptResult::Refused => None,
            })
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stranger_pin_matches_only_its_start() {
        let Some(pinned) = live_stranger() else {
            eprintln!("SKIP stranger pin: no adoptable process on this host");
            return;
        };
        assert_eq!(pinned.liveness(), ProcLiveness::Live);
        assert_eq!(
            ProcRef::from_live_entry(pinned.pid(), pinned.start()),
            Some(pinned)
        );
        // A recycled number under a new start is not the pinned process.
        assert_eq!(
            ProcRef::from_live_entry(pinned.pid(), pinned.start().wrapping_add(1)),
            None
        );
    }

    /// A naturally dead child pins nothing afterwards: no signal is sent by
    /// this test (the child exits by itself; the wait only reaps).
    // Process identity pins are implemented only on Linux.
    #[cfg(target_os = "linux")]
    #[test]
    fn dead_child_pins_nothing() {
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", "sleep 0.2"]);
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let mut pinned = None;
        let mut child = None;
        for _ in 0..10 {
            let mut spawned =
                crate::reap::Waited::spawn(&mut command).expect("spawn a short child");
            if let Some(target) = ProcRef::from_child(&spawned) {
                pinned = Some(target);
                child = Some(spawned);
                break;
            }
            let _ = spawned.wait();
        }
        let (Some(pinned), Some(mut child)) = (pinned, child) else {
            eprintln!("SKIP dead-child pin: no constructor pins here");
            return;
        };
        let _ = child.wait();
        assert_eq!(
            ProcRef::from_live_entry(pinned.pid(), pinned.start()),
            None,
            "a dead number pins nothing, recycled or not"
        );
    }

    /// The census: exactly one place builds a `Signallable` (the one
    /// constructor), and only the pinned send sites call the kernel's
    /// signal functions. A new construction or send site fails here with
    /// its file and function. Reads only; signals nothing.
    #[test]
    fn only_one_place_builds_or_sends_signals() {
        // Built from parts so this test itself never matches the census.
        let built_mark = ["Signallable", " {"].concat();
        let impl_mark = ["for ", "Signallable"].concat();
        let send_marks = [
            ["pidfd_send", "_signal("].concat(),
            ["kill", "_process("].concat(),
            ["kill", "_process_group("].concat(),
            ["libc", "::kill("].concat(),
            ["libc", "::killpg("].concat(),
        ];
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        collect_sources(&root, &mut files);
        files.sort();
        // (file, fn) pairs allowed to send: our own child's handle, our
        // own child's group, and the one proven send, plus test-only
        // cleanups of their own children (each checks the id first).
        let allowed: std::collections::BTreeSet<(&str, &str)> = [
            ("proc_ref.rs", "signal"),
            ("reap.rs", "signal"),
            ("reap.rs", "signal_group"),
            ("kill_tree.rs", "kill_pinned"),
            ("kill_tree.rs", "fd_exhaustion_is_not_proven_empty"),
            ("pid_signal.rs", "drop"),
            ("process_group.rs", "drop"),
        ]
        .into_iter()
        .collect();
        let mut built = Vec::new();
        let mut sends = Vec::new();
        for file in &files {
            let text = std::fs::read_to_string(file)
                .unwrap_or_else(|_| panic!("census cannot read {}", file.display()));
            let mut function = "top".to_owned();
            for (number, line) in text.lines().enumerate() {
                let code = line.split("//").next().unwrap_or("");
                if let Some(name) = current_fn(code) {
                    function = name.to_owned();
                }
                // The definition and the impl headers name the type
                // without building it.
                if calls(code, &built_mark)
                    && !calls(code, &impl_mark)
                    && !code.trim_start().starts_with("impl ")
                    && !code.contains("struct ")
                {
                    built.push(format!(
                        "{}:{} in {function}",
                        file.file_name().unwrap().to_string_lossy(),
                        number + 1
                    ));
                }
                if send_marks.iter().any(|mark| calls(code, mark)) {
                    let name = file.file_name().unwrap().to_string_lossy().into_owned();
                    sends.push((name, function.clone(), number + 1));
                }
            }
        }
        assert!(
            built.len() == 1
                && built[0].starts_with("proc_ref.rs:")
                && built[0].ends_with(" in adopt"),
            "exactly the one constructor builds a Signallable: {built:?}"
        );
        let mut foreign = Vec::new();
        for (name, function, number) in &sends {
            if !allowed.contains(&(name.as_str(), function.as_str())) {
                foreign.push(format!("{name}:{number} in {function}"));
            }
        }
        assert!(
            foreign.is_empty(),
            "signals sent outside the pinned sites: {foreign:?} (all: {sends:?})"
        );
        // Every allowed site still sends: a renamed function must not
        // silently leave the census.
        for (name, function) in &allowed {
            assert!(
                sends
                    .iter()
                    .any(|(file, seen, _)| file == name && seen == function),
                "allowed site {name}::{function} sends nothing anymore"
            );
        }
    }

    /// Whether the line calls `mark` (not merely names it inside a
    /// longer identifier, as `test_kill_process` would match `kill_process`).
    fn calls(code: &str, mark: &str) -> bool {
        code.match_indices(mark).any(|(at, _)| {
            !code[..at]
                .chars()
                .next_back()
                .is_some_and(|before| before.is_alphanumeric() || before == '_')
        })
    }

    /// The function a line opens, if any: `fn name(` at any indent.
    fn current_fn(code: &str) -> Option<&str> {
        let code = code.trim_start();
        let code = code
            .strip_prefix("fn ")
            .or_else(|| code.strip_prefix("pub fn "))
            .or_else(|| code.strip_prefix("pub(crate) fn "))
            .or_else(|| code.strip_prefix("pub(super) fn "))?;
        code.split(['(', '<', ' ']).next()
    }

    /// Every Rust source under `dir`, tests included.
    fn collect_sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_sources(&path, out);
            } else if path.extension().is_some_and(|name| name == "rs") {
                out.push(path);
            }
        }
    }
}
