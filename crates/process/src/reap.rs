//! The one way wefton waits for a child that leads its own process group.
//!
//! # Why this order is safe
//!
//! `waitid(.., WEXITED | WNOWAIT)` reports that the root has ended and
//! leaves it unreaped. While it is unreaped the kernel cannot give its
//! process id to anybody else, and so it cannot create another process
//! group with that id either. Every process found in the group while the
//! root is alive or unreaped therefore belongs to the tree the root leads.
//! That is the whole safety argument, and it ends with the reap: the group
//! is ended first, the root is reaped last, and nobody signals the group
//! after that.
//!
//! The group is ended member by member, each pinned by its start time and
//! checked again before its signal, until a scan finds none but the root.
//! It is left alone when its id is not above 1, is our own group, or is not
//! the root's own id. A process that already left the group (its own
//! session or group) is not adopted; one adopted as a member before it
//! left is still ended: adoption checks membership, the held pin proves
//! identity, and only a provable end reads as dead.

use std::process::{Child, ExitStatus};
use std::time::Duration;

/// How long the group may take to end once its root has.
pub const GROUP_END_LIMIT: Duration = Duration::from_secs(5);

/// A group member that was still there when the root was reaped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Survivor {
    pub pid: u32,
    pub name: String,
}

/// One member taken down at the reap, while the ended but unreaped root
/// still held its number: the signallable value adopted then, holding the
/// pid, the start time and the pidfd opened then. The only thing that
/// later says what was left behind: no look under the root's number may
/// happen afterwards, since the kernel may have given the number to a
/// stranger.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone)]
pub(crate) struct Leftover {
    pub(crate) member: crate::proc_ref::Signallable,
}

#[cfg(target_os = "linux")]
impl Leftover {
    pub(crate) fn pid(&self) -> u32 {
        self.member.pid()
    }
}

/// What is known about the root's group at the reap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupEnd {
    /// Seen with no member but the root.
    Empty,
    /// Nothing was signalled, for the reason given: the child leads no
    /// group of its own, or its group can no longer be told apart.
    NotSignalled(&'static str),
    /// Not proven empty: the members left, and why no view was had.
    Unproven {
        survivors: Vec<Survivor>,
        reason: Option<String>,
    },
}

impl GroupEnd {
    /// The sentence for an unproven end, `None` otherwise.
    pub fn unproven(&self) -> Option<String> {
        let Self::Unproven { survivors, reason } = self else {
            return None;
        };
        let mut left: Vec<String> = survivors
            .iter()
            .map(|one| format!("pid:{} ({})", one.pid, one.name))
            .collect();
        left.extend(reason.clone());
        Some(format!(
            "process group not proven ended: {}",
            left.join(", ")
        ))
    }
}

/// The reaped root: its exit status, unchanged, and what became of its group.
#[derive(Debug)]
pub struct Reaped {
    pub status: ExitStatus,
    pub group: GroupEnd,
}

/// Like [`Child::wait`] (standard input is closed first): wait until the
/// root has ended, end what is left of its group within `limit`, then reap.
pub fn wait_group(child: &mut Waited, limit: Duration) -> std::io::Result<Reaped> {
    drop(child.take_stdin());
    loop {
        if let Some(reaped) = platform::wait(child, true, limit)? {
            return Ok(reaped);
        }
    }
}

/// Like [`Child::try_wait`]: `None` at once while the root is alive. A root
/// that has ended has its group ended within `limit` and is then reaped.
pub fn try_wait_group(child: &mut Waited, limit: Duration) -> std::io::Result<Option<Reaped>> {
    platform::wait(child, false, limit)
}

/// For a caller that may try again later: reap only once the group is seen
/// empty, so that the members stay reachable until then. With `signal` the
/// members are ended within `limit`; without it they are only looked at.
#[cfg(target_os = "linux")]
pub(crate) fn try_reap_when_empty(
    child: &mut Waited,
    signal: bool,
    limit: Duration,
) -> std::io::Result<Option<ExitStatus>> {
    platform::reap_when_empty(child, signal, limit)
}

/// A child of ours together with the kernel's handle for exactly this child.
///
/// A number alone never names a process: once a child is reaped, the kernel
/// may give its number to the next process we or anybody else starts. So the
/// handle (a pidfd) is taken before anything can reap the child, and whether
/// the child is still ours to signal and to wait for is asked of the handle.
/// While that answer is yes, the child's number and its group's number are
/// its own; from the reap on, nobody signals them.
///
/// Dropped before its end was seen, the child goes to [`crate::left_over`],
/// which ends and reaps it.
pub struct Waited {
    /// Empty only inside the drop.
    held: Option<Held>,
}

/// Handed out by [`Waited::unreaped`] alone. The child is borrowed, so it
/// cannot be reaped while this lives, and its number is its own.
#[cfg(target_os = "linux")]
pub struct Alive<'a> {
    child: &'a Waited,
}

#[cfg(target_os = "linux")]
impl Alive<'_> {
    /// The child's own number, good for as long as this proof lives.
    pub(crate) fn pid(&self) -> u32 {
        self.child.id_for_words()
    }
}

struct Held {
    child: Child,
    /// How it ended, once it was reaped here. Every reap goes through this
    /// object, so nothing is asked of the number afterwards.
    status: Option<ExitStatus>,
    #[cfg(target_os = "linux")]
    pin: platform::Pin,
    /// What was left of the group at the reap, taken down while the ended
    /// root still held its number. `None` before the reap, and after a reap
    /// that had no look (no kernel handle, or the look failed).
    #[cfg(target_os = "linux")]
    leftovers: Option<Vec<Leftover>>,
}

impl Waited {
    /// Start a child and take its handle.
    ///
    /// A child that cannot be named (no handle and no start time, as when the
    /// file handles ran out) is ended here, while it is surely ours, and the
    /// start fails: later nobody could end it safely.
    pub fn spawn(command: &mut std::process::Command) -> std::io::Result<Self> {
        let child = Self::of_new(command.spawn()?);
        #[cfg(target_os = "linux")]
        let child = child.named_or_ended()?;
        Ok(child)
    }

    #[cfg(target_os = "linux")]
    fn named_or_ended(mut self) -> std::io::Result<Self> {
        if !matches!(self.held().pin, platform::Pin::Unknown) {
            return Ok(self);
        }
        if let Some(mut held) = self.held.take() {
            let _ = held.child.kill();
            let _ = held.child.wait();
        }
        Err(std::io::Error::other(
            "the new process could not be named, so it was ended",
        ))
    }

    /// Whether the kernel's handle was given, so that the child may be left to
    /// somebody else.
    #[cfg(target_os = "linux")]
    pub(crate) fn has_handle(&self) -> bool {
        self.held().pin.is_handle()
    }

    /// For a child started by other means: call it at the start itself,
    /// before anything has waited for the child.
    pub fn of_new(child: Child) -> Self {
        Self {
            held: Some(Held {
                #[cfg(target_os = "linux")]
                pin: platform::Pin::of_new(child.id()),
                child,
                status: None,
                #[cfg(target_os = "linux")]
                leftovers: None,
            }),
        }
    }

    fn held(&self) -> &Held {
        self.held.as_ref().expect("held until the drop")
    }

    fn held_mut(&mut self) -> &mut Held {
        self.held.as_mut().expect("held until the drop")
    }

    /// The number, for texts, records and tables. It names the child only
    /// while it is unreaped: nothing is signalled, waited for or read under
    /// it; for that ask [`Self::unreaped`].
    pub fn id_for_words(&self) -> u32 {
        self.held().child.id()
    }

    pub fn take_stdin(&mut self) -> Option<std::process::ChildStdin> {
        self.held_mut().child.stdin.take()
    }

    pub fn take_stdout(&mut self) -> Option<std::process::ChildStdout> {
        self.held_mut().child.stdout.take()
    }

    pub fn take_stderr(&mut self) -> Option<std::process::ChildStderr> {
        self.held_mut().child.stderr.take()
    }

    pub fn stdin_mut(&mut self) -> Option<&mut std::process::ChildStdin> {
        self.held_mut().child.stdin.as_mut()
    }

    pub fn stdout_mut(&mut self) -> Option<&mut std::process::ChildStdout> {
        self.held_mut().child.stdout.as_mut()
    }

    pub fn stderr_mut(&mut self) -> Option<&mut std::process::ChildStderr> {
        self.held_mut().child.stderr.as_mut()
    }

    /// Like [`Child::wait`]: close standard input, wait, reap. A child that
    /// was reaped before answers with the status kept then.
    pub fn wait(&mut self) -> std::io::Result<ExitStatus> {
        drop(self.take_stdin());
        self.reap_plain(true)?
            .ok_or_else(|| std::io::ErrorKind::WouldBlock.into())
    }

    /// Like [`Child::try_wait`]: reap when it has ended, `None` while it runs.
    pub fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        self.reap_plain(false)
    }

    /// Like [`Self::try_wait`], for a caller that already proved the group
    /// empty: the reap takes no second look (no scan under the caller's
    /// lock), it records the proven-empty list instead.
    #[cfg(target_os = "linux")]
    pub(crate) fn try_wait_proven_empty(&mut self) -> std::io::Result<Option<ExitStatus>> {
        if self.held().status.is_none() {
            let status = self.held_mut().child.try_wait()?;
            if status.is_some() {
                self.held_mut().leftovers = Some(Vec::new());
                self.held_mut().status = status;
            }
        }
        Ok(self.held().status)
    }

    fn reap_plain(&mut self, block: bool) -> std::io::Result<Option<ExitStatus>> {
        if self.held().status.is_none() {
            #[cfg(target_os = "linux")]
            if !matches!(self.held().pin, platform::Pin::Unknown) {
                match self.held().pin.look(block)? {
                    platform::Root::Running => return Ok(None),
                    platform::Root::Ended(_) => {}
                    platform::Root::Gone => {
                        return Err(std::io::Error::from_raw_os_error(libc::ECHILD));
                    }
                }
            }
            #[cfg(target_os = "linux")]
            self.snapshot_leftovers();
            let held = self.held_mut();
            held.status = if block {
                Some(held.child.wait()?)
            } else {
                held.child.try_wait()?
            };
        }
        Ok(self.held().status)
    }

    /// Take down what is left of the group while the ended root still holds
    /// its number, and close the record. Without the proof (no kernel
    /// handle) there is no look, and a failed look leaves the leftovers
    /// unknown.
    #[cfg(target_os = "linux")]
    fn snapshot_leftovers(&mut self) {
        if let Some(alive) = self.unreaped() {
            let left = crate::process_group::left_behind(&alive).ok();
            let start = crate::proc_ref::platform::stat_start_of(alive.pid());
            if let (Some(left), Some(start)) = (&left, start) {
                crate::process_group::record_reaped(&alive, start, left.is_empty());
            }
            self.held_mut().leftovers = left;
        }
    }

    /// Like [`Child::kill`]: nothing happens once it was reaped.
    pub fn kill(&mut self) -> std::io::Result<()> {
        let held = self.held_mut();
        if held.status.is_some() {
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        if !matches!(held.pin, platform::Pin::Unknown) {
            held.pin.signal(rustix::process::Signal::KILL);
            return Ok(());
        }
        held.child.kill()
    }

    /// [`Child::wait_with_output`], for a child that was not waited for yet.
    pub fn wait_with_output(mut self) -> std::io::Result<std::process::Output> {
        let held = self.held.take().expect("held until the drop");
        held.child.wait_with_output()
    }

    /// The proof that nobody has reaped this child: it runs, or its end waits
    /// to be taken. `None` once it was reaped, and also when the look fails.
    #[cfg(target_os = "linux")]
    pub fn unreaped(&self) -> Option<Alive<'_>> {
        self.standing().ok().flatten()
    }

    /// [`Self::unreaped`] for a caller that must tell "reaped" (`None`) from a
    /// look that failed.
    #[cfg(target_os = "linux")]
    pub(crate) fn standing(&self) -> std::io::Result<Option<Alive<'_>>> {
        Ok(match self.held().pin.look(false)? {
            platform::Root::Running | platform::Root::Ended(_) => Some(Alive { child: self }),
            platform::Root::Gone => None,
        })
    }

    /// How the child ended, without reaping it. `None` while it runs.
    #[cfg(target_os = "linux")]
    pub fn ended(&self) -> std::io::Result<Option<ExitStatus>> {
        match self.held().pin.look(false)? {
            platform::Root::Running => Ok(None),
            platform::Root::Ended(status) => Ok(Some(status)),
            platform::Root::Gone => Err(std::io::Error::from_raw_os_error(libc::ECHILD)),
        }
    }

    /// What was left of the group when the root was reaped, taken down while
    /// the ended root still held its number. `None` before the reap, and
    /// after a reap that had no look. The only thing that later says what
    /// was left behind.
    #[cfg(target_os = "linux")]
    pub(crate) fn leftovers_after_reap(&self) -> Option<&[Leftover]> {
        self.held().leftovers.as_deref()
    }

    /// How the child ended, kept at the reap through this handle. `None`
    /// means no reap went through here: a gone pin without a kept status
    /// never reaped here (a real handle reaps only through itself).
    #[cfg(target_os = "linux")]
    pub(crate) fn reaped_status(&self) -> Option<ExitStatus> {
        self.held().status
    }

    /// Ask this one process to end; nothing happens once it was reaped.
    #[cfg(target_os = "linux")]
    pub(crate) fn signal(&self, signal: rustix::process::Signal) {
        self.held().pin.signal(signal);
    }

    /// Kill the whole group that this child leads, itself included. `false`
    /// when it was reaped, leads no group, or the group is ours.
    #[cfg(target_os = "linux")]
    pub fn kill_group(&self) -> bool {
        self.signal_group(rustix::process::Signal::KILL)
    }

    /// The same with another signal.
    #[cfg(target_os = "linux")]
    pub(crate) fn signal_group(&self, signal: rustix::process::Signal) -> bool {
        platform::signal_group(self, signal)
    }
}

impl std::fmt::Debug for Waited {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Waited").field(&self.id_for_words()).finish()
    }
}

impl Drop for Waited {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(held) = self.held.take()
            && !matches!(held.pin.look(false), Ok(platform::Root::Gone))
        {
            if held.pin.is_handle() {
                crate::left_over::adopt(Self { held: Some(held) });
            } else {
                // Without the handle nobody may take it over by its number.
                // The kernel's list of our ended children still shows it.
                wefton_foundation::eprintln_clean!(
                    "child_not_adopted: pid {} was left without a kernel handle / 子程序 {} 沒有核心控制代碼，無法接手",
                    held.child.id(),
                    held.child.id()
                );
            }
        }
        #[cfg(not(target_os = "linux"))]
        if let Some(held) = self.held.as_mut()
            && matches!(held.child.try_wait(), Ok(None))
        {
            let _ = held.child.kill();
        }
    }
}

/// One more try to end and reap a child that was left. `true` once reaped.
#[cfg(target_os = "linux")]
pub(crate) fn finish(child: &mut Waited) -> bool {
    match child.held().pin.look(false) {
        Ok(platform::Root::Gone) => true,
        Ok(platform::Root::Running) => {
            child.signal(rustix::process::Signal::KILL);
            false
        }
        Ok(platform::Root::Ended(_)) => {
            matches!(
                platform::reap_when_empty(child, true, GROUP_END_LIMIT),
                Ok(Some(_))
            )
        }
        Err(_) => false,
    }
}

/// Whether `waitid` already holds an exit status for `pid`, without
/// waiting. S9 home for the number-taking wait: the number alone proves
/// nothing, so the caller re-checks identity around this look.
#[cfg(target_os = "linux")]
pub(crate) fn pid_has_exit_status(pid: rustix::process::Pid) -> rustix::io::Result<bool> {
    let flags = rustix::process::WaitIdOptions::EXITED
        | rustix::process::WaitIdOptions::NOHANG
        | rustix::process::WaitIdOptions::NOWAIT;
    loop {
        match rustix::process::waitid(rustix::process::WaitId::Pid(pid), flags) {
            Err(rustix::io::Errno::INTR) => continue,
            result => return result.map(|status| status.is_some()),
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::{GroupEnd, Reaped, Survivor, Waited};
    use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, waitid};
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;
    use std::time::{Duration, Instant};

    pub(super) enum Root {
        Running,
        Ended(ExitStatus),
        /// Reaped before: only the status the handle kept is left.
        Gone,
    }

    /// What names the child for as long as we hold it.
    pub(super) enum Pin {
        Handle(OwnedFd),
        /// A kernel that gives no pidfd: the number together with the start
        /// time that the child had when it was new. Good for looking, never
        /// for handing the child on.
        Recorded {
            pid: Pid,
            start: u64,
        },
        Unknown,
    }

    impl Pin {
        pub(super) fn of_new(id: u32) -> Self {
            let Some(pid) = child_pid(id) else {
                return Self::Unknown;
            };
            match rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()) {
                Ok(handle) => Self::Handle(handle),
                Err(_) => crate::proc_ref::platform::stat_start_of(id)
                    .map_or(Self::Unknown, |start| Self::Recorded { pid, start }),
            }
        }

        pub(super) fn is_handle(&self) -> bool {
            matches!(self, Self::Handle(_))
        }

        pub(super) fn look(&self, block: bool) -> std::io::Result<Root> {
            let mut flags = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
            if !block {
                flags |= WaitIdOptions::NOHANG;
            }
            loop {
                let id = match self {
                    Self::Handle(handle) => WaitId::PidFd(handle.as_fd()),
                    Self::Recorded { pid, start } => {
                        let id = pid.as_raw_nonzero().get().unsigned_abs();
                        if crate::proc_ref::platform::stat_start_of(id) != Some(*start) {
                            return Ok(Root::Gone);
                        }
                        WaitId::Pid(*pid)
                    }
                    Self::Unknown => return Err(std::io::ErrorKind::Unsupported.into()),
                };
                match waitid(id, flags) {
                    Ok(Some(status)) => {
                        let raw = status
                            .exit_status()
                            .map(|code| code << 8)
                            .or_else(|| status.terminating_signal())
                            .ok_or(std::io::ErrorKind::InvalidData)?;
                        return Ok(Root::Ended(ExitStatus::from_raw(raw)));
                    }
                    Ok(None) => return Ok(Root::Running),
                    Err(rustix::io::Errno::INTR) => {}
                    Err(rustix::io::Errno::CHILD) => return Ok(Root::Gone),
                    Err(error) => return Err(error.into()),
                }
            }
        }

        pub(super) fn signal(&self, signal: Signal) {
            match self {
                Self::Handle(handle) => {
                    let _ = rustix::process::pidfd_send_signal(handle, signal);
                }
                Self::Recorded { pid, .. } if matches!(self.look(false), Ok(Root::Running)) => {
                    let _ = rustix::process::kill_process(*pid, signal);
                }
                Self::Recorded { .. } | Self::Unknown => {}
            }
        }
    }

    fn child_pid(id: u32) -> Option<Pid> {
        i32::try_from(id)
            .ok()
            .filter(|&raw| raw > 1)
            .and_then(Pid::from_raw)
    }

    fn leads_its_group(pid: Pid) -> bool {
        let raw = pid.as_raw_nonzero().get();
        crate::group_look::group_of(raw).is_ok_and(|group| group == raw)
    }

    /// The child's number, for its group, while the child is unreaped.
    fn group_of(child: &Waited) -> Option<Pid> {
        let alive = child.unreaped()?;
        let pid = child_pid(alive.pid())?;
        (leads_its_group(pid)
            && crate::bounded::descendants::own_pgid().is_some_and(|own| own != alive.pid()))
        .then_some(pid)
    }

    pub(super) fn signal_group(child: &Waited, signal: Signal) -> bool {
        group_of(child)
            .is_some_and(|group| rustix::process::kill_process_group(group, signal).is_ok())
    }

    /// Why this root's group must not be signalled, if anything says so.
    fn refusal(child: &Waited, pid: Pid) -> Option<&'static str> {
        let id = child.id_for_words();
        if id <= 1 {
            return Some("not a group id");
        }
        if !leads_its_group(pid) {
            return Some("the child leads no group of its own");
        }
        match crate::bounded::descendants::own_pgid() {
            None => return Some("our own group is unreadable"),
            Some(own) if own == id => return Some("our own group"),
            Some(_) => {}
        }
        let Some(proof) = child.unreaped() else {
            return Some("the group was closed already");
        };
        if crate::process_group::record_rules_out_signal(&proof) {
            return Some("the group was closed already");
        }
        None
    }

    fn name_of(pid: u32) -> String {
        std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .map(|name| name.trim().to_owned())
            .unwrap_or_else(|_| "?".to_owned())
    }

    /// One scan until no member but the root is found, signalling what it
    /// finds when `signal` is set, for at most `limit`. The child is ended
    /// but unreaped throughout, so its frozen leadership proves the key
    /// once for all rounds.
    fn end_group(child: &Waited, pid: Pid, signal: bool, limit: Duration) -> GroupEnd {
        if let Some(reason) = refusal(child, pid) {
            return GroupEnd::NotSignalled(reason);
        }
        let id = child.id_for_words();
        let Some(alive) = child.unreaped() else {
            return GroupEnd::NotSignalled("reaped already");
        };
        let key = crate::group_look::GroupKey::from_alive(&alive);
        let deadline = Instant::now() + limit;
        loop {
            // The root's own row, unreaped and stable: its session and
            // start are what every member must prove.
            let scan =
                match crate::proc_ref::platform::read_stat_at(std::path::Path::new("/proc"), id) {
                    crate::proc_ref::platform::ReadOutcome::Present(root) => {
                        crate::group_look::proven_members(
                            std::path::Path::new("/proc"),
                            &key,
                            root.session,
                            root.start,
                        )
                    }
                    _ => Err("root row unreadable".to_owned()),
                };
            let expired = Instant::now() >= deadline;
            match scan {
                Ok(mut members) => {
                    members.remove(&id);
                    if members.is_empty() {
                        return GroupEnd::Empty;
                    }
                    if expired {
                        let survivors = members
                            .keys()
                            .map(|&pid| Survivor {
                                pid,
                                name: name_of(pid),
                            })
                            .collect();
                        return GroupEnd::Unproven {
                            survivors,
                            reason: None,
                        };
                    }
                    if signal {
                        for (_, target) in members {
                            target.signal(Signal::KILL);
                        }
                    }
                }
                Err(reason) if expired => {
                    return GroupEnd::Unproven {
                        survivors: Vec::new(),
                        reason: Some(reason),
                    };
                }
                Err(_) => {}
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Reap a root whose end was just seen: take down what is left of its
    /// group while the root still holds its number (no look when the group
    /// is known empty), close the record, then reap. The wait is direct:
    /// the plain reap would take the same snapshot a second time.
    fn reap(child: &mut Waited, group: GroupEnd) -> std::io::Result<Reaped> {
        match &group {
            GroupEnd::Empty => {
                if let Some(alive) = child.unreaped()
                    && let Some(start) = crate::proc_ref::platform::stat_start_of(alive.pid())
                {
                    crate::process_group::record_reaped(&alive, start, true);
                }
                child.held_mut().leftovers = Some(Vec::new());
            }
            _ => child.snapshot_leftovers(),
        }
        let status = {
            let held = child.held_mut();
            let status = held.child.wait()?;
            held.status = Some(status);
            status
        };
        Ok(Reaped { status, group })
    }

    pub(super) fn wait(
        child: &mut Waited,
        block: bool,
        limit: Duration,
    ) -> std::io::Result<Option<Reaped>> {
        let id = child.id_for_words();
        match child.held().pin.look(block)? {
            Root::Running => Ok(None),
            Root::Ended(_) => {
                let pid = child_pid(id).ok_or(std::io::ErrorKind::InvalidInput)?;
                let group = end_group(child, pid, true, limit);
                reap(child, group).map(Some)
            }
            // The number may be somebody else's, and so may the group's
            // record under it: only the status kept at the reap is given.
            Root::Gone => Ok(Some(Reaped {
                status: child.wait()?,
                group: GroupEnd::NotSignalled("reaped already"),
            })),
        }
    }

    pub(super) fn reap_when_empty(
        child: &mut Waited,
        signal: bool,
        limit: Duration,
    ) -> std::io::Result<Option<ExitStatus>> {
        let id = child.id_for_words();
        match child.held().pin.look(false)? {
            Root::Running => Ok(None),
            Root::Ended(_) => {
                let pid = child_pid(id).ok_or(std::io::ErrorKind::InvalidInput)?;
                match end_group(child, pid, signal, limit) {
                    GroupEnd::Unproven { .. } => Ok(None),
                    group => reap(child, group).map(|reaped| Some(reaped.status)),
                }
            }
            Root::Gone => child.wait().map(Some),
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use super::{GroupEnd, Reaped, Waited};
    use std::time::Duration;

    const NO_RULE: &str = "no process group rule on this system";

    pub(super) fn wait(
        child: &mut Waited,
        block: bool,
        _limit: Duration,
    ) -> std::io::Result<Option<Reaped>> {
        let status = if block {
            Some(child.wait()?)
        } else {
            child.try_wait()?
        };
        Ok(status.map(|status| Reaped {
            status,
            group: GroupEnd::NotSignalled(NO_RULE),
        }))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod name_tests {
    use super::*;

    fn unnamed(seconds: &str) -> Waited {
        let mut command = std::process::Command::new("/bin/sleep");
        std::os::unix::process::CommandExt::process_group(command.arg(seconds), 0);
        let mut child = Waited::of_new(command.spawn().unwrap());
        child.held.as_mut().unwrap().pin = platform::Pin::Unknown;
        child
    }

    #[test]
    fn a_child_without_a_name_is_never_signalled_by_its_number() {
        let mut child = unnamed("60");
        assert!(child.unreaped().is_none());
        assert!(!child.kill_group());
        assert!(matches!(child.try_wait(), Ok(None)), "it still runs");
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// The handle of a reaped child under the number of a living stranger, and
    /// the stranger's own handle.
    fn given_again() -> (Waited, platform::Pin) {
        let mut old = Waited::of_new(std::process::Command::new("/bin/true").spawn().unwrap());
        old.wait().unwrap();
        let mut command = std::process::Command::new("/bin/sleep");
        std::os::unix::process::CommandExt::process_group(command.arg("60"), 0);
        let mut seen = Waited::of_new(command.spawn().unwrap());
        // The stranger's own handle stays with the test.
        let mut pin = old.held.take().unwrap().pin;
        std::mem::swap(&mut pin, &mut seen.held.as_mut().unwrap().pin);
        (seen, pin)
    }

    /// What a number given again looks like to us: the handle names a child
    /// that was reaped, the number belongs to a living stranger.
    #[test]
    fn a_strangers_group_under_the_old_number_is_not_hit() {
        use wefton_contracts::platform_tree_records::TreeCloseMode;
        type Door = (&'static str, fn(Waited));
        let doors: [Door; 9] = [
            ("drop", drop),
            ("kill_group", |child| {
                child.kill_group();
            }),
            ("signal", |child| {
                child.signal(rustix::process::Signal::KILL);
            }),
            ("kill", |mut child| {
                let _ = child.kill();
            }),
            ("wait", |mut child| assert!(child.wait().is_err())),
            ("wait_group", |mut child| {
                assert!(wait_group(&mut child, GROUP_END_LIMIT).is_err());
            }),
            ("kill_tree", |mut child| {
                crate::kill_tree::kill_tree(Some(&mut child), true);
            }),
            ("left over", |mut child| {
                assert!(finish(&mut child));
            }),
            ("close_group", |mut child| {
                let end = std::time::Instant::now() + std::time::Duration::from_millis(300);
                let closed =
                    crate::process_group::close_group(&mut child, TreeCloseMode::Cancel, end);
                assert!(closed.is_err());
            }),
        ];
        for (name, door) in doors {
            let (seen, stranger) = given_again();
            door(seen);
            std::thread::sleep(std::time::Duration::from_millis(100));
            let lives = matches!(stranger.look(false), Ok(platform::Root::Running));
            stranger.signal(rustix::process::Signal::KILL);
            let _ = stranger.look(true);
            assert!(lives, "{name}");
        }
    }

    #[test]
    fn a_start_that_cannot_be_named_ends_its_child() {
        let child = unnamed("60");
        let id = child.id_for_words();
        assert!(child.named_or_ended().is_err());
        // Reaped, not only killed: no child of ours has the number.
        let stat = std::fs::read_to_string(format!("/proc/{id}/stat"));
        let ours = format!(" {} ", std::process::id());
        assert!(!stat.is_ok_and(|stat| stat.contains("(sleep)") && stat.contains(&ours)));
    }

    fn end_tree(
        child: &mut Waited,
        mode: crate::kill_tree::TreeEndMode,
        reap_root: bool,
    ) -> crate::kill_tree::TreeEndVerdict {
        let prior = crate::kill_tree::CompleteTreeMembers::default();
        crate::kill_tree::end_contained_tree(
            child,
            &crate::kill_tree::TreeEndOptions {
                prior: &prior,
                cgroup: None,
                mode,
                reap_root,
                deadline: std::time::Instant::now() + Duration::from_secs(2),
                proc_root: None,
            },
        )
    }

    #[test]
    fn the_end_of_a_reaped_tree_leaves_the_stranger_alone() {
        use crate::kill_tree::{TreeEndMode, TreeEndVerdict};
        for mode in [TreeEndMode::Kill, TreeEndMode::Drain] {
            for reap_root in [false, true] {
                let (mut seen, stranger) = given_again();
                let verdict = end_tree(&mut seen, mode, reap_root);
                let lives = matches!(stranger.look(false), Ok(platform::Root::Running));
                stranger.signal(rustix::process::Signal::KILL);
                let _ = stranger.look(true);
                assert!(lives, "{mode:?} reap_root={reap_root}");
                assert_eq!(verdict, TreeEndVerdict::ProvenEmpty, "{mode:?} {reap_root}");
            }
        }
    }

    #[test]
    fn nothing_is_pinned_under_the_number_of_a_reaped_child() {
        use crate::proc_ref::ProcRef;
        let (seen, stranger) = given_again();
        let end = std::time::Instant::now() + Duration::from_secs(1);
        let pinned = [
            ProcRef::from_child(&seen).is_some(),
            ProcRef::from_unreaped_child(&seen).is_some(),
            ProcRef::from_group_leader(&seen).is_some(),
            crate::process_group::register_gated_group(&seen, end).is_ok(),
            crate::process_group::can_signal(&seen),
        ];
        stranger.signal(rustix::process::Signal::KILL);
        let _ = stranger.look(true);
        assert_eq!(pinned, [false; 5]);
    }

    /// A root that leaves a sleeper in its group and has ended, unreaped.
    fn ended_with_a_member() -> (Waited, u32) {
        use std::io::BufRead as _;
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args(["-c", "sleep 60 >/dev/null 2>&1 & echo $!"])
            .stdout(std::process::Stdio::piped());
        let mut child = crate::process_group::spawn_grouped(&mut command).unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stdout_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        while child.ended().unwrap().is_none() {
            std::thread::sleep(Duration::from_millis(2));
        }
        (child, line.trim().parse().unwrap())
    }

    #[test]
    fn a_wait_for_a_reaped_child_leaves_the_strangers_record_open() {
        let mut old = Waited::of_new(std::process::Command::new("/bin/true").spawn().unwrap());
        old.wait().unwrap();
        let (mut new, _) = ended_with_a_member();
        let swap = |one: &mut Waited, other: &mut Waited| {
            std::mem::swap(
                &mut one.held.as_mut().unwrap().pin,
                &mut other.held.as_mut().unwrap().pin,
            );
        };
        assert!(crate::process_group::can_signal(&new));
        swap(&mut old, &mut new);
        let _ = wait_group(&mut new, GROUP_END_LIMIT);
        let _ = try_wait_group(&mut new, GROUP_END_LIMIT);
        swap(&mut old, &mut new);
        // The stranger is still whole: its record stayed open, and its own
        // close ends its member.
        assert!(
            crate::process_group::can_signal(&new),
            "the stranger's record was closed"
        );
        let reaped = wait_group(&mut new, GROUP_END_LIMIT);
        assert_eq!(reaped.unwrap().group, GroupEnd::Empty);
    }

    /// The root was reaped without a look at its group: what is left is named
    /// by the group's own record and never signalled.
    #[test]
    fn a_member_left_by_a_reaped_root_is_named_and_not_hit() {
        use crate::kill_tree::{TreeEndMode, TreeEndOptions, TreeEndVerdict, end_contained_tree};
        use std::time::{Duration, Instant};
        let (mut child, member) = ended_with_a_member();
        child.wait().unwrap();
        // Told from the leftover list taken at the reap, not from a look
        // under the number afterwards; naming never signals.
        let verdict = end_tree(&mut child, TreeEndMode::Kill, false);
        let TreeEndVerdict::StillAlive(prior) = verdict else {
            panic!("the leftover must be named: {verdict:?}");
        };
        let crate::proc_ref::AdoptResult::Live(target) =
            crate::proc_ref::ProcRef::adopt_current(member)
        else {
            panic!("the member was ended: {prior:?}");
        };
        let member_start = target.start();
        assert_eq!(prior.get(&member).copied(), Some(member_start));
        // The member leaves, and its number gets a new owner under the same
        // start tick. The view simulates exactly that: the holder is live
        // again with the same start. A second call with the prior must drop
        // it: the pin taken at the reap says the member is dead, and the
        // number is never trusted. A look under the number now would adopt
        // the holder instead.
        crate::proc_ref::Signallable::adopt_current_holder(member)
            .expect("the live member adopts")
            .signal(rustix::process::Signal::KILL);
        for _ in 0..200 {
            let gone = match crate::proc_ref::ProcRef::adopt_current(member) {
                crate::proc_ref::AdoptResult::Gone => true,
                crate::proc_ref::AdoptResult::Live(now) => now.start() != member_start,
                crate::proc_ref::AdoptResult::Refused => true,
            };
            if gone {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // Gone, or recycled under another start: either way the pin taken
        // at the reap says the member is dead, which is what decides.
        assert!(
            match crate::proc_ref::ProcRef::adopt_current(member) {
                crate::proc_ref::AdoptResult::Gone => true,
                crate::proc_ref::AdoptResult::Live(now) => now.start() != member_start,
                crate::proc_ref::AdoptResult::Refused => true,
            },
            "the member must be dead for the recycled-number simulation"
        );
        let view = recycled_number_view(member, member_start);
        let mut again = |proc_root: Option<&std::path::Path>| {
            end_contained_tree(
                &mut child,
                &TreeEndOptions {
                    prior: &prior,
                    cgroup: None,
                    mode: TreeEndMode::Kill,
                    reap_root: false,
                    deadline: Instant::now() + Duration::from_secs(5),
                    proc_root,
                },
            )
        };
        assert_eq!(again(Some(view.path())), TreeEndVerdict::ProvenEmpty);
        assert_eq!(again(None), TreeEndVerdict::ProvenEmpty);
    }

    #[test]
    fn a_reap_without_a_look_is_honestly_unproven() {
        use crate::kill_tree::{TreeEndMode, TreeEndVerdict};
        // No kernel handle, no group look at the reap: what was left behind
        // is unknown, and the end says so instead of proving empty.
        let mut child = unnamed("60");
        child.kill().unwrap();
        child.wait().unwrap();
        let verdict = end_tree(&mut child, TreeEndMode::Kill, false);
        assert!(
            matches!(verdict, TreeEndVerdict::NotProvable(_)),
            "{verdict:?}"
        );
    }

    /// A process table where `pid` is live again under `start`: the
    /// same-tick recycle of a dead member, for the prior of its tree.
    fn recycled_number_view(pid: u32, start: u64) -> tempfile::TempDir {
        let view = tempfile::tempdir().unwrap();
        let own = std::process::id();
        for entry in [(pid, 1, 'R'), (own, 1, 'R')] {
            for dir in [
                view.path().join(entry.0.to_string()),
                view.path().join(format!("{}/task/{}", entry.0, entry.0)),
            ] {
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(
                    dir.join("stat"),
                    format!(
                        "{} (x) {} {} 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 1 0 {} 0\n",
                        entry.0, entry.2, entry.1, start
                    ),
                )
                .unwrap();
            }
        }
        view
    }
}
