//! The test process's own children: who they are, and how the harness ends them.
//!
//! Every runner-test process becomes the reaper of its orphans before the
//! first start, so a daemon, host, turn, wake or maintenance child that loses
//! its parent comes back to the test instead of init and cannot get lost.
//! Before a folder goes the harness waits for the test's descendants — never
//! for open files (a writer between two writes holds nothing) — and ends
//! stragglers through their pidfds, children of this test only, and fails
//! loudly with their names.
//!
//! Signals to a bare number go through [`signal_pinned`]: the pidfd is opened
//! FIRST, the identity is checked, and the signal and the wait both travel
//! through the pidfd, so a reused number can never steer a signal to a
//! stranger. One helper for every numeric kill in the tests.
//!
//! A subreaper that never reaps breaks the product it tests: an orphaned
//! daemon comes back to the test, dies there, and stays a zombie — and the
//! product's liveness check reads a zombie as alive (`runner stop` then
//! spins its grace). So the test also runs an orphan reaper thread: it
//! collects zombies that this process did not start itself (never a noted
//! spawn) and only after they have been zombies for a full second, so no
//! owner's `Child::wait` is ever stolen. This whole mechanism is for
//! nextest, where each test is a process of its own; under plain `cargo
//! test` the process stays as main left it (no subreaper, no reaper).
//! Non-Linux builds get stubs: no descendants are tracked there.

use std::path::Path;

/// Which descendants of this test belong to `dir` when it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Every descendant except a neighbour's: one that names another guarded
    /// folder of this test is that guard's business. Correct when each test
    /// runs in a process of its own (for example nextest).
    /// Never in a shared `cargo test` process, where other tests' children
    /// are descendants too.
    All,
    /// Only descendants that name the folder (command line or environment, of
    /// themselves or of the chain above them) or hold it (cwd, root, exe, an
    /// open file). Safe in a shared process: folders are unique per test.
    Folder,
}

/// Make this process the reaper of its orphans (once): every descendant that
/// loses its parent below this test comes back here instead of init, so no
/// runner, host, turn, wake or maintenance child can get lost. Call before
/// the first start. Silent on success; loud once when the kernel refuses.
/// On success it also starts the orphan reaper thread (see the module docs):
/// without it a reparented daemon would stay a zombie here and the product's
/// liveness check would read it as alive. When the kernel refuses, no thread
/// starts and the process keeps main's behavior exactly.
#[cfg(target_os = "linux")]
pub fn become_subreaper() {
    // Under plain `cargo test` the old way stays: the process is shared with
    // other tests, so no subreaper and no orphan reaper are armed here.
    if !under_nextest() {
        return;
    }
    static ARMED: std::sync::Once = std::sync::Once::new();
    ARMED.call_once(|| {
        // SAFETY: prctl with PR_SET_CHILD_SUBREAPER only flips one flag of
        // this process; it touches no memory and signals nothing.
        #[allow(unsafe_code)]
        let rc = unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) };
        if rc != 0 {
            eprintln!(
                "TESTLEFT-SUBREAPER: prctl PR_SET_CHILD_SUBREAPER failed (rc={rc}); \
                 orphaned test children go to init and the descendant wait cannot see them"
            );
            return;
        }
        if std::thread::Builder::new()
            .name("testleft-reaper".into())
            .spawn(|| {
                let mut seen: std::collections::HashMap<u32, (u64, std::time::Instant)> =
                    std::collections::HashMap::new();
                loop {
                    reap_orphans_pass(&mut seen);
                    std::thread::sleep(REAPER_PERIOD);
                }
            })
            .is_err()
        {
            eprintln!(
                "TESTLEFT-SUBREAPER: the orphan reaper thread did not start; \
                 reparented daemons stay zombies and product stops may report them alive"
            );
        }
    });
}

#[cfg(not(target_os = "linux"))]
pub fn become_subreaper() {}

/// How often the orphan reaper looks at this process's children.
#[cfg(target_os = "linux")]
const REAPER_PERIOD: std::time::Duration = std::time::Duration::from_millis(50);

/// How long a zombie must have been dead before the orphan reaper takes it:
/// a full second, so an owner that is still draining a pipe or waking up
/// keeps its `Child::wait`. The product's stop spins its grace (seconds)
/// until the zombie is gone, so a second only slows stops, never fails them.
#[cfg(target_os = "linux")]
const REAP_ZOMBIE_AGE: std::time::Duration = std::time::Duration::from_secs(1);

/// Children this process spawned itself and may still wait, by pid with the
/// start time at the note: the orphan reaper never touches a noted pid while
/// its start time still matches, so no `Child::wait` is ever stolen. The
/// start time keeps a stale note (a panic between note and forget) from
/// shielding a reused number: the stranger's start time differs.
#[cfg(target_os = "linux")]
static OWNED_CHILDREN: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<u32, u64>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// Note a child this process just spawned: the orphan reaper leaves it alone
/// until [`forget_spawned`]. Call between `spawn` and the wait; the reaper's
/// one-second age gate covers the nanoseconds in between. A lost lock (a
/// panicking holder poisoned it) falls back to the age gate.
#[cfg(target_os = "linux")]
pub fn note_spawned(pid: u32) {
    let started = starttime_of(pid);
    if let (Some(started), Ok(mut owned)) = (started, OWNED_CHILDREN.lock()) {
        owned.insert(pid, started);
    }
}

/// Forget a noted spawn after its wait, so a reused number is not shielded.
#[cfg(target_os = "linux")]
pub fn forget_spawned(pid: u32) {
    if let Ok(mut owned) = OWNED_CHILDREN.lock() {
        owned.remove(&pid);
    }
}

/// A noted spawn that forgets itself: hold one from `spawn` until after the
/// wait (all returns, panics included — `Drop` runs on every path). Move it
/// with the `Child` when the wait happens on another thread.
pub struct NotedSpawn(u32);

impl NotedSpawn {
    /// Note `child` with the orphan reaper; see [`note_spawned`].
    pub fn note(child: &std::process::Child) -> Self {
        Self::note_pid(child.id())
    }

    /// Note a spawn by pid (for guard wrappers that own the `Child`, like
    /// `ChildGuard`): the reaper leaves the number alone while its start
    /// time still matches.
    pub fn note_pid(pid: u32) -> Self {
        note_spawned(pid);
        Self(pid)
    }
}

impl Drop for NotedSpawn {
    fn drop(&mut self) {
        forget_spawned(self.0);
    }
}

#[cfg(not(target_os = "linux"))]
pub fn note_spawned(pid: u32) {
    let _ = pid;
}

#[cfg(not(target_os = "linux"))]
pub fn forget_spawned(pid: u32) {
    let _ = pid;
}

/// Direct children of this process, from `/proc/self/task/*/children` (union
/// over threads, which come and go: unreadable entries are skipped). Empty
/// when unreadable. Never more than one read per thread plus the listing.
#[cfg(target_os = "linux")]
fn own_children() -> Vec<u32> {
    let mut out = Vec::new();
    let Ok(tasks) = std::fs::read_dir("/proc/self/task") else {
        return out;
    };
    for task in tasks.flatten() {
        let Ok(text) = std::fs::read_to_string(task.path().join("children")) else {
            continue;
        };
        out.extend(
            text.split_whitespace()
                .filter_map(|word| word.parse::<u32>().ok()),
        );
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// One pass of the orphan reaper: a zombie among our direct children is
/// collected with a per-pid wait only when this process did not start it
/// itself (no note with the same start time) and it has been a zombie for
/// at least [`REAP_ZOMBIE_AGE`]. `seen` carries the first sighting of each
/// unreaped zombie by start time; a note lost to a poisoned lock still
/// costs the owner nothing (its wait lands long before the age is up) and
/// a number reused between passes restarts the age. Residual race,
/// accepted: a number reused AND re-exited between the state read and the
/// wait below (microseconds) would be collected — the same window every
/// reaper has.
#[cfg(target_os = "linux")]
fn reap_orphans_pass(seen: &mut std::collections::HashMap<u32, (u64, std::time::Instant)>) {
    let owned = OWNED_CHILDREN
        .lock()
        .ok()
        .map(|guard| guard.clone())
        .unwrap_or_default();
    let mut now = std::collections::HashMap::new();
    for pid in own_children() {
        if pid <= 1 || state_of(pid) != Some('Z') {
            continue;
        }
        let Some(started) = starttime_of(pid) else {
            continue;
        };
        if owned.get(&pid) == Some(&started) {
            continue;
        }
        let first = seen
            .get(&pid)
            .and_then(|(seen_started, first)| (*seen_started == started).then_some(*first));
        let first = first.unwrap_or_else(std::time::Instant::now);
        if first.elapsed() >= REAP_ZOMBIE_AGE {
            // SAFETY: waitpid on a positive pid that is this process's zombie
            // child only collects it; WNOHANG never blocks; the pid is never
            // 0, 1 or negative (checked above), was a zombie for a second
            // with the same start time, and matches no noted spawn.
            #[allow(unsafe_code)]
            let _ =
                unsafe { libc::waitpid(pid as libc::pid_t, std::ptr::null_mut(), libc::WNOHANG) };
        } else {
            now.insert(pid, (started, first));
        }
    }
    *seen = now;
}

/// True when the test runs in a process of its own under nextest: nextest
/// sets `NEXTEST=1` in every test process it starts, and plain `cargo test`
/// sets nothing of the sort.
pub fn under_nextest() -> bool {
    static CACHED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CACHED.get_or_init(|| std::env::var_os("NEXTEST").is_some())
}

/// [`Scope::All`] under nextest, [`Scope::Folder`] in a shared process.
pub fn auto_scope() -> Scope {
    if under_nextest() {
        Scope::All
    } else {
        Scope::Folder
    }
}

/// Folders with a live guard in this test process: one entry per live guard
/// ([`RunnerStopGuard`](crate::RunnerStopGuard),
/// [`ForceTempDir`](crate::ForceTempDir), [`quiesce_data_dir`](crate::quiesce_data_dir)),
/// as (raw, canonical) spellings — argv may carry either. A descendant that
/// names one of these folders is some guard's business; [`owned_descendants_in`]
/// with [`Scope::All`] skips only descendants that name ANOTHER guarded
/// folder, so two compositions in one process stop only their own runners
/// while both guards together still leave nothing. A lock lost to a poisoned
/// holder fails open (no exclusion): the old loud behavior, never silent.
#[cfg(target_os = "linux")]
static GUARDED_DIRS: std::sync::LazyLock<std::sync::Mutex<Vec<(String, String)>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(Vec::new()));

/// One guarded folder while the token lives; unregisters on drop. A guard
/// holds this as a field (fields drop after `Drop::drop`), so it stays
/// registered through its whole stop-and-wait.
pub struct GuardedDirNote {
    #[cfg(target_os = "linux")]
    spellings: (String, String),
}

#[cfg(target_os = "linux")]
impl Drop for GuardedDirNote {
    fn drop(&mut self) {
        if let Ok(mut guarded) = GUARDED_DIRS.lock()
            && let Some(at) = guarded.iter().position(|entry| *entry == self.spellings)
        {
            guarded.remove(at);
        }
    }
}

/// Note `dir` as guarded while the returned token lives; see [`GUARDED_DIRS`].
/// On non-Linux the token is a no-op (no descendant scan runs there).
pub fn note_guarded_dir(dir: &Path) -> GuardedDirNote {
    let raw = dir.to_string_lossy().into_owned();
    let canon = std::fs::canonicalize(dir)
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| raw.clone());
    #[cfg(target_os = "linux")]
    {
        if let Ok(mut guarded) = GUARDED_DIRS.lock() {
            guarded.push((raw.clone(), canon.clone()));
        }
        GuardedDirNote {
            spellings: (raw, canon),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (raw, canon);
        GuardedDirNote {}
    }
}

/// True when `pid` is a neighbour's: its command line, environment or open
/// files name a folder with a live guard in this process that is not `dir`
/// itself (`canon` is `dir`'s canonical spelling, so the guard's own folder —
/// even under another spelling — never excludes). A child that names no
/// guarded folder at all is not a neighbour: it stays the fault of the guard
/// that finds it. An empty registry excludes nothing, so single-folder tests
/// behave exactly as before.
#[cfg(target_os = "linux")]
fn belongs_to_another_guarded_dir(pid: u32, canon: &str) -> bool {
    let guarded: Vec<(String, String)> = GUARDED_DIRS
        .lock()
        .map(|guarded| guarded.clone())
        .unwrap_or_default();
    let others: Vec<&(String, String)> = guarded
        .iter()
        .filter(|(_, guarded_canon)| guarded_canon != canon)
        .collect();
    if others.is_empty() {
        return false;
    }
    let cmdline = cmdline_full_of(pid);
    if others
        .iter()
        .any(|(raw, guarded_canon)| cmdline.contains(raw) || cmdline.contains(guarded_canon))
    {
        return true;
    }
    if others
        .iter()
        .any(|(raw, guarded_canon)| environ_names(pid, raw) || environ_names(pid, guarded_canon))
    {
        return true;
    }
    others.iter().any(|(_, guarded_canon)| {
        let prefix = format!("{}/", guarded_canon.trim_end_matches('/'));
        holds_dir(pid, Path::new(guarded_canon), &prefix)
    })
}

/// One live descendant of this test process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Descendant {
    /// The process. Never 0, 1 or this test itself.
    pub pid: u32,
    /// Its start time in clock ticks since boot, read in the same scan that
    /// found it: whoever pins the pid afterwards compares this first, and a
    /// changed owner (a stranger on a reused number) gets no signal and no
    /// wait.
    pub started: u64,
    /// Its command line, spaces for NULs, at most 300 chars.
    pub cmdline: String,
}

impl std::fmt::Display for Descendant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "pid={} cmd={:?}", self.pid, self.cmdline)
    }
}

/// The text of `/proc/<pid>/stat` after the `(comm)` part, if readable.
#[cfg(target_os = "linux")]
fn stat_after_comm(pid: u32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| stat.rsplit_once(')').map(|(_, rest)| rest.to_string()))
}

/// The process state letter (field 3): R S D Z T t X x and more.
#[cfg(target_os = "linux")]
fn state_of(pid: u32) -> Option<char> {
    stat_after_comm(pid).and_then(|rest| rest.split_whitespace().next()?.chars().next())
}

/// True when `pid` names a process that can still act: present, and not a
/// zombie or dead husk. Zombies are unreaped by design (see the module docs),
/// so they count as gone instead of hanging every liveness check.
#[cfg(target_os = "linux")]
pub fn is_live_pid(pid: u32) -> bool {
    !matches!(state_of(pid), None | Some('Z') | Some('X') | Some('x'))
}

#[cfg(not(target_os = "linux"))]
pub fn is_live_pid(pid: u32) -> bool {
    let _ = pid;
    false
}

/// The parent pid (field 4). `None` when the pid is gone or unreadable.
#[cfg(target_os = "linux")]
pub fn parent_of(pid: u32) -> Option<u32> {
    stat_after_comm(pid).and_then(|rest| rest.split_whitespace().nth(1)?.parse::<u32>().ok())
}

#[cfg(not(target_os = "linux"))]
pub fn parent_of(pid: u32) -> Option<u32> {
    let _ = pid;
    None
}

/// Process start time in clock ticks since boot (field 22). `None` when the
/// pid is gone or unreadable.
#[cfg(target_os = "linux")]
pub fn starttime_of(pid: u32) -> Option<u64> {
    stat_after_comm(pid).and_then(|rest| rest.split_whitespace().nth(19)?.parse::<u64>().ok())
}

#[cfg(not(target_os = "linux"))]
pub fn starttime_of(pid: u32) -> Option<u64> {
    let _ = pid;
    None
}

/// The full command line, spaces for NULs, trimmed, for MATCHING. Never
/// truncated: a sandboxed turn's `bwrap` line names the folder thousands of
/// chars in, and cutting it hides the marker. Bounded at 128 KiB (sandbox
/// lines are a few KiB; a marker past the bound is refused, never matched).
/// Empty when unreadable (which is also what an exited-but-unreaped process
/// reads as).
#[cfg(target_os = "linux")]
pub fn cmdline_full_of(pid: u32) -> String {
    use std::io::Read;
    let mut raw = Vec::new();
    if let Ok(file) = std::fs::File::open(format!("/proc/{pid}/cmdline")) {
        let _ = file.take(131_072).read_to_end(&mut raw);
    }
    String::from_utf8_lossy(&raw)
        .replace('\0', " ")
        .trim()
        .to_string()
}

/// The command line for DISPLAY: [`cmdline_full_of`], trimmed to 300 chars
/// at a character boundary. Never match on this (see above).
#[cfg(target_os = "linux")]
pub fn cmdline_of(pid: u32) -> String {
    let mut cmdline = cmdline_full_of(pid);
    if cmdline.len() > 300 {
        let mut end = 300;
        while !cmdline.is_char_boundary(end) {
            end -= 1;
        }
        cmdline.truncate(end);
    }
    cmdline
}

#[cfg(not(target_os = "linux"))]
pub fn cmdline_of(pid: u32) -> String {
    let _ = pid;
    String::new()
}

#[cfg(not(target_os = "linux"))]
pub fn cmdline_full_of(pid: u32) -> String {
    let _ = pid;
    String::new()
}

/// True when some `KEY=VALUE` entry of the process environment names `needle`
/// (substring). Unreadable environments (another user's processes) count as
/// not naming it. Bounded read.
#[cfg(target_os = "linux")]
fn environ_names(pid: u32, needle: &str) -> bool {
    use std::io::Read;
    if needle.is_empty() {
        return false;
    }
    let Ok(file) = std::fs::File::open(format!("/proc/{pid}/environ")) else {
        return false;
    };
    let mut raw = Vec::new();
    if file.take(65_536).read_to_end(&mut raw).is_err() {
        return false;
    }
    raw.split(|byte| *byte == 0)
        .any(|entry| String::from_utf8_lossy(entry).contains(needle))
}

/// True when `pid` holds `dir` right now: cwd, root, exe or an open file
/// below it. Early exit on the first hold; bounded fd walk.
#[cfg(target_os = "linux")]
fn holds_dir(pid: u32, dir: &Path, prefix: &str) -> bool {
    let base = format!("/proc/{pid}");
    for link in ["cwd", "root", "exe"] {
        if let Ok(target) = std::fs::read_link(format!("{base}/{link}")) {
            let text = target.display().to_string();
            if text == dir.display().to_string() || text.starts_with(prefix) {
                return true;
            }
        }
    }
    if let Ok(fds) = std::fs::read_dir(format!("{base}/fd")) {
        for (index, fd) in fds.flatten().enumerate() {
            if index >= 1024 {
                break;
            }
            if let Ok(target) = std::fs::read_link(fd.path()) {
                let text = target.display().to_string();
                if text.starts_with(prefix) {
                    return true;
                }
            }
        }
    }
    false
}

/// Every live descendant of this test process that belongs to `dir`, in
/// [`Scope`] order. Zombies are not listed (see [`is_live_pid`]).
pub fn owned_descendants(dir: &Path) -> Vec<Descendant> {
    owned_descendants_in(dir, auto_scope())
}

/// [`owned_descendants`] with an explicit scope, for tests of the mechanism
/// itself running in a shared process.
#[cfg(target_os = "linux")]
pub fn owned_descendants_in(dir: &Path, scope: Scope) -> Vec<Descendant> {
    const MAX_OWNED: usize = 1024;
    let me = std::process::id();
    // The daemon's argv carries the data dir; argv may hold the raw or the
    // canonical spelling, so both name the folder.
    let raw = dir.to_string_lossy().into_owned();
    let canon = std::fs::canonicalize(dir)
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| raw.clone());
    let prefix = format!("{}/", canon.trim_end_matches('/'));
    let mut parent_of: std::collections::BTreeMap<u32, u32> = std::collections::BTreeMap::new();
    let mut started_of: std::collections::BTreeMap<u32, u64> = std::collections::BTreeMap::new();
    let mut children: std::collections::BTreeMap<u32, Vec<u32>> = std::collections::BTreeMap::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten().take(65_536) {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            if pid <= 1 || pid == me || !is_live_pid(pid) {
                continue;
            }
            let Some(rest) = stat_after_comm(pid) else {
                continue;
            };
            // Parent and start time from the SAME stat read: the pin check
            // afterwards compares exactly this identity, so a number reused
            // between the scan and the pin reads as a stranger.
            let mut fields = rest.split_whitespace();
            let (Some(ppid), Some(started)) = (
                fields.nth(1).and_then(|v| v.parse::<u32>().ok()),
                fields.nth(17).and_then(|v| v.parse::<u64>().ok()),
            ) else {
                continue;
            };
            parent_of.insert(pid, ppid);
            started_of.insert(pid, started);
            children.entry(ppid).or_default().push(pid);
        }
    }
    let names = |pid: u32| {
        let cmdline = cmdline_full_of(pid);
        cmdline.contains(&raw)
            || cmdline.contains(&canon)
            || environ_names(pid, &raw)
            || environ_names(pid, &canon)
    };
    let mut out = Vec::new();
    let mut stack = vec![me];
    while let Some(top) = stack.pop() {
        let Some(kids) = children.get(&top) else {
            continue;
        };
        for &kid in kids {
            stack.push(kid);
            if out.len() >= MAX_OWNED {
                break;
            }
            let owned = match scope {
                // Every descendant but a neighbour's: one that names another
                // guarded folder of this test is that guard's business (two
                // compositions in one process stop only their own runners).
                // One that names no folder at all stays ours: the guard that
                // finds it ends it and fails loudly.
                Scope::All => !belongs_to_another_guarded_dir(kid, &canon),
                Scope::Folder => {
                    if names(kid) || holds_dir(kid, dir, &prefix) {
                        true
                    } else {
                        // The chain above a reparented child may still name
                        // the folder (a turn below its daemon).
                        let mut named_above = false;
                        let mut walk = parent_of.get(&kid).copied();
                        for _ in 0..64 {
                            let Some(next) = walk else { break };
                            if next == me || next <= 1 {
                                break;
                            }
                            if names(next) {
                                named_above = true;
                                break;
                            }
                            walk = parent_of.get(&next).copied();
                        }
                        named_above
                    }
                }
            };
            if owned {
                let Some(started) = started_of.get(&kid).copied() else {
                    continue;
                };
                out.push(Descendant {
                    pid: kid,
                    started,
                    cmdline: cmdline_of(kid),
                });
            }
        }
    }
    out.sort_by_key(|owned| owned.pid);
    out
}

#[cfg(not(target_os = "linux"))]
pub fn owned_descendants_in(dir: &Path, scope: Scope) -> Vec<Descendant> {
    let _ = (dir, scope);
    Vec::new()
}

/// Wait (bounded, evented) until no owned descendant of this test is left.
/// Each descendant is waited on through its pidfd, so the wait ends the
/// moment the last one exits; a fresh scan at every round catches late
/// arrivals. Returns who is still there at the deadline (empty means quiet).
/// Never signals: ending stragglers is [`kill_descendants`], after the
/// product's own stop. Empty on non-Linux.
#[cfg(not(target_os = "linux"))]
pub fn wait_for_descendants_gone(
    dir: &Path,
    scope: Scope,
    timeout: std::time::Duration,
) -> Vec<Descendant> {
    let _ = (dir, scope, timeout);
    Vec::new()
}

/// Wait (bounded, evented) until no owned descendant of this test is left.
/// Each descendant is waited on through its pidfd, so the wait ends the
/// moment the last one exits; a fresh scan at every round catches late
/// arrivals. Returns who is still there at the deadline (empty means quiet).
/// Never signals: ending stragglers is [`kill_descendants`], after the
/// product's own stop.
#[cfg(target_os = "linux")]
pub fn wait_for_descendants_gone(
    dir: &Path,
    scope: Scope,
    timeout: std::time::Duration,
) -> Vec<Descendant> {
    let timeout = timeout.min(std::time::Duration::from_secs(60));
    let deadline = std::time::Instant::now() + timeout;
    let mut heartbeat = std::time::Instant::now();
    loop {
        let owned = owned_descendants_in(dir, scope);
        if owned.is_empty() {
            return Vec::new();
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return owned;
        }
        if heartbeat.elapsed() >= std::time::Duration::from_secs(15) {
            heartbeat = now;
            eprintln!(
                "TESTLEFT-WAIT dir={} still waiting for {} descendant(s): [{}]",
                dir.display(),
                owned.len(),
                owned
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ")
            );
        }
        // One evented round over pidfds pinned now: a pid reused between the
        // scan and the pin must not extend the wait, so a descendant whose
        // start time changed is skipped (the rescan below re-evaluates it).
        let slice = (deadline - now)
            .checked_div(owned.len().try_into().unwrap_or(u32::MAX))
            .unwrap_or_default()
            .max(std::time::Duration::from_millis(50));
        for owned in &owned {
            let now = std::time::Instant::now();
            if now >= deadline {
                break;
            }
            let Some(pin) = pin_process(owned.pid) else {
                continue;
            };
            if !pin_matches_scan(owned.pid, owned.started) {
                continue;
            }
            if !pin.original_alive() {
                continue;
            }
            pin.wait(slice.min(deadline - now));
        }
        // A short settle so a burst of exits is seen without another full
        // scan immediately; the loop rescans anyway.
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// End stragglers through their pidfds and wait for each exit (bounded).
/// Only ever call with owned descendants of this test: the pidfd pins the
/// exact process (a reused number cannot steer the signal), and pids 0, 1
/// and this test itself are refused. Returns who is still alive afterwards.
#[cfg(not(target_os = "linux"))]
pub fn kill_descendants(left: &[Descendant], per: std::time::Duration) -> Vec<Descendant> {
    let _ = (left, per);
    Vec::new()
}

/// End stragglers through their pidfds and wait for each exit (bounded).
/// Only ever call with owned descendants of this test: the pidfd pins the
/// exact process (a reused number cannot steer the signal), and pids 0, 1
/// and this test itself are refused. Returns who is still alive afterwards.
#[cfg(target_os = "linux")]
pub fn kill_descendants(left: &[Descendant], per: std::time::Duration) -> Vec<Descendant> {
    let me = std::process::id();
    let mut alive = Vec::new();
    for owned in left {
        if owned.pid <= 1 || owned.pid == me {
            eprintln!("TESTLEFT-KILL refused: {owned} is not a child of this test");
            continue;
        }
        let Some(pin) = pin_process(owned.pid) else {
            if is_live_pid(owned.pid) {
                alive.push(owned.clone());
            }
            continue;
        };
        if !pin_matches_scan(owned.pid, owned.started) {
            eprintln!(
                "TESTLEFT-KILL stranger: pid={} changed owners since the scan \
                 (wanted start {}); no signal sent",
                owned.pid, owned.started
            );
            continue;
        }
        if !pin.original_alive() {
            continue;
        }
        // Through the pidfd: whoever owns the number afterwards gets nothing.
        let _ = pin.signal(libc::SIGKILL);
        if pin.wait(per) {
            eprintln!("TESTLEFT-KILL ended straggler: {owned}");
        } else {
            alive.push(owned.clone());
        }
    }
    alive
}

/// What the pinned-signal helper believes about one pid. The live table reads
/// `/proc`; tests inject a fake one to replay a pid reuse without signalling
/// a real unrelated process.
pub trait ProcTable {
    /// Process start time in clock ticks since boot, if the pid names one.
    fn starttime(&self, pid: u32) -> Option<u64>;
    /// The command line, spaces for NULs; empty when unreadable.
    fn cmdline(&self, pid: u32) -> String;
}

/// [`ProcTable`] over the live `/proc`.
pub struct LiveProcTable;

#[cfg(target_os = "linux")]
impl ProcTable for LiveProcTable {
    fn starttime(&self, pid: u32) -> Option<u64> {
        starttime_of(pid)
    }

    fn cmdline(&self, pid: u32) -> String {
        cmdline_full_of(pid)
    }
}

#[cfg(not(target_os = "linux"))]
impl ProcTable for LiveProcTable {
    fn starttime(&self, pid: u32) -> Option<u64> {
        let _ = pid;
        None
    }

    fn cmdline(&self, pid: u32) -> String {
        let _ = pid;
        String::new()
    }
}

/// A process pinned by its pidfd: the descriptor names the exact process even
/// after it exits, so no later owner of the number can be mistaken for it.
#[cfg(target_os = "linux")]
pub struct PinnedProcess {
    pid: u32,
    fd: std::os::fd::OwnedFd,
}

#[cfg(not(target_os = "linux"))]
pub struct PinnedProcess {
    pid: u32,
}

impl PinnedProcess {
    /// The pinned number. The pin, not the number, steers signals and waits.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// True when the pinned process has not exited (a zombie counts as
    /// exited: it is dead, only its reaper is behind).
    #[cfg(target_os = "linux")]
    pub fn original_alive(&self) -> bool {
        use std::os::fd::AsFd;
        !crate::temp_dir::poll_fd_exit(self.fd.as_fd(), std::time::Duration::ZERO)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn original_alive(&self) -> bool {
        false
    }

    /// Signal the pinned process. ESRCH (it exited first) is `Ok`: nobody
    /// else got the signal.
    #[cfg(target_os = "linux")]
    pub fn signal(&self, signal: i32) -> std::io::Result<()> {
        real_send(self, signal)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn signal(&self, signal: i32) -> std::io::Result<()> {
        let _ = signal;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "pinned signals need Linux",
        ))
    }

    /// Wait until the pinned process exits. True when it did (a zombie
    /// counts: it is dead); false at the deadline.
    #[cfg(target_os = "linux")]
    pub fn wait(&self, timeout: std::time::Duration) -> bool {
        use std::os::fd::AsFd;
        crate::temp_dir::poll_fd_exit(self.fd.as_fd(), timeout)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn wait(&self, timeout: std::time::Duration) -> bool {
        let _ = timeout;
        false
    }
}

/// Open the pidfd for `pid` first, before any check. `None` when the pid is
/// gone or cannot be pinned. Panics for 0 and 1: those never name a child.
#[cfg(target_os = "linux")]
pub fn pin_process(pid: u32) -> Option<PinnedProcess> {
    use std::os::fd::FromRawFd;
    assert!(pid > 1, "refusing to pin pid {pid}");
    let fd = crate::temp_dir::pidfd_of(pid)?;
    // SAFETY: pidfd_of returns an owned, open pidfd; from_raw_fd takes
    // exactly that ownership once.
    #[allow(unsafe_code)]
    let owned = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) };
    Some(PinnedProcess { pid, fd: owned })
}

#[cfg(not(target_os = "linux"))]
pub fn pin_process(pid: u32) -> Option<PinnedProcess> {
    assert!(pid > 1, "refusing to pin pid {pid}");
    None
}

/// True when the pinned number still names the scanned process: its start
/// time, read AFTER the pidfd opened, matches the one seen in the scan. A
/// pidfd opened on a reused number pins the replacement faithfully, so the
/// pin alone proves nothing — this comparison is what keeps the signal and
/// the wait off a stranger. Call after [`pin_process`], before any signal.
#[cfg(target_os = "linux")]
fn pin_matches_scan(pid: u32, started: u64) -> bool {
    LiveProcTable.starttime(pid) == Some(started)
}

/// Send `signal` through the pin's pidfd. Only the pinned process can ever
/// receive it; whoever owns the number later gets nothing.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn real_send(pin: &PinnedProcess, signal: i32) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: pidfd_send_signal with a null siginfo only queues the signal
    // to the pinned process (or fails); it touches no memory.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            pin.fd.as_raw_fd() as libc::c_int,
            signal as libc::c_int,
            0 as libc::c_long,
            0 as libc::c_long,
        )
    };
    if rc == 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        // It exited between the check and the signal: a miss, not an error,
        // and nobody else got the signal.
        return Ok(());
    }
    Err(error)
}

/// Why a pinned signal was refused. Nothing was signalled in any case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinRefusal {
    /// The number changed owners between discovery and kill (different start
    /// time): the intended process is gone, a stranger owns the number.
    ReusedPid,
    /// The pinned process is alive with the discovered start time, but its
    /// command line does not name this run: it is mid-exec (a sandboxed turn
    /// becoming `bwrap`, a daemon re-executing) or it rewrote its argv. Retry
    /// boundedly: flux settles in milliseconds; a stranger never gains the
    /// marker.
    UnmarkedCommand,
    /// The number names a live process the test cannot pin (another user's,
    /// or a kernel without pidfd): signalling by number would be blind.
    Unpinnable,
    /// The kernel refused the signal to the verified process.
    KernelRefused,
}

impl std::fmt::Display for PinRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PinRefusal::ReusedPid => write!(f, "pid was reused between discovery and kill"),
            PinRefusal::UnmarkedCommand => write!(f, "pid does not name this run"),
            PinRefusal::Unpinnable => write!(f, "pid is present but cannot be pinned"),
            PinRefusal::KernelRefused => write!(f, "the kernel refused the signal"),
        }
    }
}

/// What one pinned signal found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalOutcome {
    /// The pinned process was signalled (and, with a wait, exited).
    Signalled,
    /// The pinned process had already exited; nothing was signalled.
    AlreadyGone,
    /// A live process owns the number but was not signalled; see
    /// [`PinRefusal`]. Nothing was signalled.
    Refused(PinRefusal),
    /// The pinned process was signalled but is still alive past the wait.
    Survived,
}

/// Signal one process through its pin: check the identity through `table`
/// (start time, then command line naming `marker`), signal through the pin,
/// wait through the pin. The pin precedes every check, so a number reused at
/// any point can never steer the signal to a stranger: at worst the signal
/// lands on the verified (now dead) original and reads as a miss. `send`
/// steers the signal itself (the live path sends through the pidfd); tests
/// inject a recorder to prove a stranger gets no signal.
#[cfg(target_os = "linux")]
pub fn signal_pinned_with(
    pin: &PinnedProcess,
    table: &dyn ProcTable,
    started: u64,
    marker: &str,
    signal: i32,
    wait: std::time::Duration,
    send: &dyn Fn(&PinnedProcess, i32) -> std::io::Result<()>,
) -> SignalOutcome {
    if !pin.original_alive() {
        return SignalOutcome::AlreadyGone;
    }
    // The original is alive, so the table must still describe it: a mismatch
    // past this point is a reused number (or a lying table in a test), and
    // the original's death in the same instant reads as gone, never refused.
    let still_original = || {
        if pin.original_alive() {
            None
        } else {
            Some(SignalOutcome::AlreadyGone)
        }
    };
    if table.starttime(pin.pid) != Some(started) {
        if let Some(gone) = still_original() {
            return gone;
        }
        return SignalOutcome::Refused(PinRefusal::ReusedPid);
    }
    if !table.cmdline(pin.pid).contains(marker) {
        if let Some(gone) = still_original() {
            return gone;
        }
        return SignalOutcome::Refused(PinRefusal::UnmarkedCommand);
    }
    if let Err(error) = send(pin, signal) {
        if !pin.original_alive() {
            return SignalOutcome::AlreadyGone;
        }
        eprintln!(
            "TESTLEFT-SIGNAL pid={} signal={signal} refused: {error}",
            pin.pid
        );
        return SignalOutcome::Refused(PinRefusal::KernelRefused);
    }
    if wait.is_zero() || pin.wait(wait) {
        SignalOutcome::Signalled
    } else {
        SignalOutcome::Survived
    }
}

#[cfg(not(target_os = "linux"))]
pub fn signal_pinned_with(
    pin: &PinnedProcess,
    table: &dyn ProcTable,
    started: u64,
    marker: &str,
    signal: i32,
    wait: std::time::Duration,
    send: &dyn Fn(&PinnedProcess, i32) -> std::io::Result<()>,
) -> SignalOutcome {
    let _ = (pin, table, started, marker, signal, wait, send);
    SignalOutcome::Refused(PinRefusal::Unpinnable)
}

/// [`signal_pinned_with`] with the pin opened here and the signal sent
/// through the pidfd: the one helper for every numeric kill in the tests.
#[cfg(target_os = "linux")]
pub fn signal_pinned(
    table: &dyn ProcTable,
    pid: u32,
    started: u64,
    marker: &str,
    signal: i32,
    wait: std::time::Duration,
) -> SignalOutcome {
    let Some(pin) = pin_process(pid) else {
        // Unpinnable: gone (quiet), or present but beyond our reach (loud:
        // silently skipping a premise-critical kill hides a broken test).
        if table.starttime(pid).is_none() {
            return SignalOutcome::AlreadyGone;
        }
        return SignalOutcome::Refused(PinRefusal::Unpinnable);
    };
    signal_pinned_with(
        &pin,
        table,
        started,
        marker,
        signal,
        wait,
        &|pin, signal| pin.signal(signal),
    )
}

#[cfg(not(target_os = "linux"))]
pub fn signal_pinned(
    table: &dyn ProcTable,
    pid: u32,
    started: u64,
    marker: &str,
    signal: i32,
    wait: std::time::Duration,
) -> SignalOutcome {
    let _ = (table, started, marker, signal, wait);
    assert!(pid > 1, "refusing to pin pid {pid}");
    SignalOutcome::Refused(PinRefusal::Unpinnable)
}

/// End the discovered process (`started`, command line naming `marker`) and
/// wait up to 15 seconds for the exit. A reused number, a stranger command
/// line, an already-gone premise or a survivor fails loudly: silently
/// skipping a crash the test promised to stage proves nothing.
pub fn kill9_pinned(pid: u32, started: u64, marker: &str) {
    kill9_pinned_with(&LiveProcTable, pid, started, marker);
}

/// One line describing who `pid` names right now (best effort): state,
/// command name, parent and program. For refusal panics, so a broken
/// premise names the actual process instead of a bare number.
#[cfg(target_os = "linux")]
fn describe_process(pid: u32) -> String {
    let stat = stat_after_comm(pid).unwrap_or_default();
    let mut fields = stat.split_whitespace();
    let state = fields.next().unwrap_or("?");
    let ppid = fields.next().unwrap_or("?");
    let comm = std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .map(|comm| comm.trim().to_string())
        .unwrap_or_default();
    let exe = std::fs::read_link(format!("/proc/{pid}/exe"))
        .map(|exe| exe.display().to_string())
        .unwrap_or_default();
    format!("state={state} comm={comm:?} ppid={ppid} exe={exe:?}")
}

#[cfg(not(target_os = "linux"))]
fn describe_process(pid: u32) -> String {
    let _ = pid;
    String::new()
}

/// [`kill9_pinned`] over an injected table, for tests of the helper itself.
pub fn kill9_pinned_with(table: &dyn ProcTable, pid: u32, started: u64, marker: &str) {
    match signal_pinned(
        table,
        pid,
        started,
        marker,
        kill_signal(),
        std::time::Duration::from_secs(15),
    ) {
        SignalOutcome::Signalled => {}
        SignalOutcome::AlreadyGone => panic!("pid {pid} was already gone before the kill"),
        SignalOutcome::Refused(why) => panic!(
            "refusing to kill pid {pid}: {why} (wanted start {started} marker {marker:?}; now start {:?} cmd {:?} {})",
            table.starttime(pid),
            table.cmdline(pid),
            describe_process(pid),
        ),
        SignalOutcome::Survived => panic!("pid {pid} survives kill -9"),
    }
}

/// Signal a crash victim, retrying while its command line is in flux: a
/// sandboxed turn becoming `bwrap`, or a daemon re-executing, keeps its
/// number and start time while its command line settles within
/// milliseconds. True when the victim was signalled (the crash landed);
/// false only when it was already gone. Any refusal — a reassigned number,
/// a stranger command line past the flux window, an unpinnable pid, a
/// kernel-denied signal — fails loudly: a crash that could not be carried
/// out is a failed test, never a quiet pass. The caller asserts the true
/// it needs — or, when the victim dies concurrently with the kill (a host
/// dying with its daemon: live at any gate, gone by the kill), consumes
/// the false as a logged proven exit. The return value is never thrown
/// away; no gate-then-assert on a concurrently dying victim.
pub fn kill9_transient(pid: u32, started: u64, marker: &str, what: &str) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match signal_pinned(
            &LiveProcTable,
            pid,
            started,
            marker,
            kill_signal(),
            std::time::Duration::from_secs(15),
        ) {
            SignalOutcome::Signalled => return true,
            SignalOutcome::AlreadyGone => return false,
            SignalOutcome::Refused(PinRefusal::UnmarkedCommand)
                if std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            SignalOutcome::Refused(why) => panic!(
                "{what}: pid {pid} could not be crashed ({why}); no signal sent ({})",
                describe_process(pid),
            ),
            SignalOutcome::Survived => panic!("{what}: pid {pid} survives kill -9"),
        }
    }
}

/// Freeze a discovered turn process (STOP pauses it, it never ends it),
/// retrying while its command line is in flux like [`kill9_transient`].
/// True when the process was frozen; gone or reassigned reads as quiet
/// false (the turn is over either way, and the stranger is never frozen).
pub fn stop_pinned(pid: u32, started: u64, marker: &str) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match signal_pinned(
            &LiveProcTable,
            pid,
            started,
            marker,
            stop_signal(),
            std::time::Duration::ZERO,
        ) {
            SignalOutcome::Signalled => return true,
            SignalOutcome::AlreadyGone => return false,
            SignalOutcome::Refused(PinRefusal::UnmarkedCommand)
                if std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            SignalOutcome::Refused(why) => {
                eprintln!(
                    "freeze: pid {pid} ended before the freeze ({why}); nothing frozen ({})",
                    describe_process(pid),
                );
                return false;
            }
            SignalOutcome::Survived => panic!("pid {pid} survives the freeze wait"),
        }
    }
}

/// End a process owned by a live `Child` handle and wait up to 15 seconds.
/// The handle (not the table) pins the pid: only call while the handle is
/// alive and unwaited. A gone premise reads as quiet (the handle already
/// reaped it); a survivor fails loudly.
pub fn kill9_child(pid: u32) {
    kill9_child_with(&LiveProcTable, pid);
}

/// [`kill9_child`] over an injected table, for tests of the helper itself.
pub fn kill9_child_with(table: &dyn ProcTable, pid: u32) -> SignalOutcome {
    assert!(pid > 1, "refusing to kill pid {pid}");
    let Some(pin) = pin_process(pid) else {
        if table.starttime(pid).is_none() {
            return SignalOutcome::AlreadyGone;
        }
        panic!("pid {pid} is present but cannot be pinned");
    };
    if !pin.original_alive() {
        return SignalOutcome::AlreadyGone;
    }
    if pin.signal(kill_signal()).is_err() && !pin.original_alive() {
        return SignalOutcome::AlreadyGone;
    }
    if pin.wait(std::time::Duration::from_secs(15)) {
        SignalOutcome::Signalled
    } else {
        panic!("pid {pid} survives kill -9");
    }
}

#[cfg(target_os = "linux")]
fn kill_signal() -> i32 {
    SIGNAL_KILL
}

#[cfg(not(target_os = "linux"))]
fn kill_signal() -> i32 {
    SIGNAL_KILL
}

#[cfg(target_os = "linux")]
fn stop_signal() -> i32 {
    SIGNAL_STOP
}

#[cfg(not(target_os = "linux"))]
fn stop_signal() -> i32 {
    SIGNAL_STOP
}

/// Signal numbers for [`signal_pinned`] callers outside Linux-gated modules
/// (which cannot name `libc` constants and still compile on Windows).
#[cfg(target_os = "linux")]
pub const SIGNAL_KILL: i32 = libc::SIGKILL;
#[cfg(target_os = "linux")]
pub const SIGNAL_STOP: i32 = libc::SIGSTOP;
#[cfg(target_os = "linux")]
pub const SIGNAL_CONT: i32 = libc::SIGCONT;
#[cfg(not(target_os = "linux"))]
pub const SIGNAL_KILL: i32 = 9;
#[cfg(not(target_os = "linux"))]
pub const SIGNAL_STOP: i32 = 19;
#[cfg(not(target_os = "linux"))]
pub const SIGNAL_CONT: i32 = 18;

#[cfg(target_os = "linux")]
#[cfg(test)]
mod testproc_tests {
    use super::*;
    use std::process::{Command, Stdio};

    fn quiet_dir(tag: &str, secs: u64) -> (crate::temp_dir::ForceTempDir, std::path::PathBuf) {
        let dir = crate::temp_dir::ForceTempDir::named(tag)
            .unwrap()
            .with_quiet_timeout(std::time::Duration::from_secs(secs));
        let path = dir.path().to_path_buf();
        (dir, path)
    }

    fn loud_text(result: std::thread::Result<()>) -> String {
        let message = result.expect_err("the drop must fail loudly");
        message
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| message.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_default()
    }

    /// Wait (bounded) until a just-spawned child has exec'd: immediately
    /// after the spawn its `/proc` entries may still show the parent (a
    /// pre-exec read), so fixtures settle here instead of asserting once.
    /// The mechanism itself needs no settling: the descendant wait rescans
    /// in a loop (children exec within milliseconds), and the pinned-signal
    /// helper refuses on a mismatch, which is the safe direction.
    fn settle_until(what: &str, mut ready: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !ready() {
            assert!(
                std::time::Instant::now() < deadline,
                "{what} never settled after spawn"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// The review's writer without an open file: it holds no handle below the
    /// folder (cwd is `/`, every write opens and closes), yet it recreates
    /// the folder after the removal, the way product writers remake their
    /// parents. The old holder scan saw nobody and removed silently (red: no
    /// loud failure); the descendant wait sees the still-live writer, ends
    /// it and fails loudly (green).
    #[test]
    fn writer_without_an_open_file_is_caught_before_the_folder_goes() {
        let (dir, path) = quiet_dir("testproc", 2);
        let script = format!(
            "while true; do mkdir -p {0} && echo x >> {0}/probe; sleep 0.1; done",
            path.display()
        );
        let mut child = Command::new("/bin/sh")
            .args(["-c", &script])
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let _noted = super::NotedSpawn::note(&child);
        assert!(child.id() > 1);
        let pid = child.id();
        settle_until("the writer names the folder in its command line", || {
            super::cmdline_of(pid).contains(&path.display().to_string())
        });
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            drop(dir);
        }));
        child.wait().unwrap();
        let text = loud_text(out);
        assert!(
            text.contains("TESTLEFT-LEFTOVER") && text.contains(&pid.to_string()),
            "the failure names the leftover and its writer: {text}"
        );
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(
            !path.exists(),
            "the ended writer recreates nothing after the removal"
        );
    }

    /// A daemon that leaves its parent twice (double fork below the test)
    /// still comes home to the test and is owned: red before (invisible to
    /// the holder scan, removed silently), green after (waited, ended, loud).
    /// Every level is reaped by its exact pid, so no sibling test's `wait`
    /// is ever stolen in this shared process.
    #[test]
    fn twice_orphaned_daemon_is_owned() {
        if !super::under_nextest() {
            return; // the subreaper arms under nextest only; under cargo test the old way stays.
        }
        let (dir, path) = quiet_dir("testproc", 2);
        let mark = path.display().to_string();
        // A exits at once; B outlives A, spawns C, echoes C's pid on the
        // inherited pipe and exits; C survives them both. Both pids travel
        // on the pipe, so both zombies are reaped exactly. C names the
        // folder through its environment (an `exec` keeps it; a shell may
        // exec a bare `sleep` and drop the argv mark) and execs into the
        // sleeper itself, so no grandchild is left behind.
        // B's `$!` is backslash-escaped: A expands the double-quoted
        // script first and would otherwise eat it (B would echo empty).
        let script = format!(
            "sh -c \"sleep 0.2; TL_TESTLEFT_MARK={mark} sh -c 'exec sleep 30' & echo \\$!; exit 0\" & echo $!; exit 0"
        );
        let mut outer = Command::new("/bin/sh")
            .args(["-c", &script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let _noted = super::NotedSpawn::note(&outer);
        use std::io::BufRead;
        let mut lines = std::io::BufReader::new(outer.stdout.take().unwrap()).lines();
        let middle: u32 = lines.next().unwrap().unwrap().trim().parse().unwrap();
        assert!(middle > 1);
        outer.wait().unwrap();
        let inner: u32 = lines.next().unwrap().unwrap().trim().parse().unwrap();
        assert!(inner > 1);
        // The middle is ours now (reparented) and nearly gone: reap it
        // exactly, so the inner's last chain home is this test.
        let reap = |pid: u32| {
            let mut status = 0;
            // SAFETY: waitpid on one exact child pid the test verified; it
            // reaps only that child and writes only our own status word.
            #[allow(unsafe_code)]
            unsafe {
                libc::waitpid(pid as libc::pid_t, &mut status, 0);
            }
        };
        reap(middle);
        settle_until("the twice-orphaned daemon still names the folder", || {
            super::environ_names(inner, &mark)
        });
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            drop(dir);
        }));
        reap(inner);
        let text = loud_text(out);
        assert!(
            text.contains("TESTLEFT-LEFTOVER")
                && text.contains(&inner.to_string())
                && text.contains(&mark),
            "the failure names the leftover, the daemon and the folder: {text}"
        );
        assert!(!path.exists());
    }

    /// An orphaned grandchild comes back to the test process itself (not to
    /// init): the reaper flag is really set. The sleeper exits on its own and
    /// is reaped exactly; the test signals nothing.
    #[test]
    fn subreaper_orphan_comes_back_to_test() {
        if !super::under_nextest() {
            return; // the subreaper arms under nextest only; under cargo test the old way stays.
        }
        become_subreaper();
        let me = std::process::id();
        // The orphaned sleep inherits the pipe, so the wait below lands
        // seconds after the shell's exit: only the note keeps the reaper
        // from collecting the shell first (an age gate alone cannot).
        let shell = Command::new("/bin/sh")
            .args(["-c", "sleep 3 & echo $!; exit 0"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let _shell_noted = super::NotedSpawn::note(&shell);
        let output = shell.wait_with_output().unwrap();
        let orphan: u32 = String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .unwrap();
        assert!(orphan > 1 && orphan != me);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            assert!(
                std::time::Instant::now() < deadline,
                "orphan {orphan} never came home to {me}"
            );
            match parent_of(orphan) {
                Some(parent) if parent == me => break,
                Some(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
                None => panic!("orphan {orphan} vanished before it came home"),
            }
        }
        let mut status = 0;
        // SAFETY: waitpid on the exact verified child; it reaps only that
        // child and writes only our own status word.
        #[allow(unsafe_code)]
        unsafe {
            libc::waitpid(orphan as libc::pid_t, &mut status, 0);
        }
    }

    /// `Scope::All` sees every descendant (a superset assertion: siblings in
    /// this shared process only add entries), while `Scope::Folder` ignores a
    /// descendant that neither names nor holds the folder.
    #[test]
    fn all_scope_sees_direct_children_but_folder_scope_ignores_strangers() {
        let (dir, path) = quiet_dir("testproc", 2);
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let _noted = super::NotedSpawn::note(&child);
        let pid = child.id();
        assert!(
            owned_descendants_in(&path, Scope::All)
                .iter()
                .any(|owned| owned.pid == pid),
            "Scope::All lists the direct child"
        );
        assert!(
            !owned_descendants_in(&path, Scope::Folder)
                .iter()
                .any(|owned| owned.pid == pid),
            "Scope::Folder ignores a child with no trace of the folder"
        );
        child.kill().unwrap();
        child.wait().unwrap();
        drop(dir);
        assert!(!path.exists());
    }

    /// Spawn a `/bin/sleep` fixture that holds nothing and, unless told
    /// otherwise, names nothing: empty environment (parallel tests' variables
    /// stay out of the match), cwd `/`, stdio to null.
    fn nothing_child(extra: &dyn Fn(&mut Command)) -> std::process::Child {
        let mut build = Command::new("/bin/sleep");
        build
            .arg("30")
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env_clear();
        extra(&mut build);
        build.spawn().unwrap()
    }

    /// Two guarded folders in one process (the gate's
    /// `two_compositions_in_one_process_start_only_their_own_runner`): under
    /// `Scope::All` a descendant that names folder B — by command line or by
    /// environment, the way a daemon's argv names its data dir — is B's guard's
    /// business, never A's, while both guards together still see every child.
    /// A child that names no folder at all stays the fault of the guard that
    /// finds it. Fails pre-fix, where `Scope::All` claimed every descendant
    /// for every folder.
    #[test]
    fn guarded_neighbour_is_not_owned_under_scope_all() {
        use std::os::unix::process::CommandExt;
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let _guarded_a = note_guarded_dir(a.path());
        let _guarded_b = note_guarded_dir(b.path());
        let mut by_env = nothing_child(&|build| {
            build.env("WEFTON_TEST_NEIGHBOUR_DIR", b.path());
        });
        let mut by_argv = nothing_child(&|build| {
            build.arg0(format!("sleep-for-{}", b.path().display()));
        });
        let mut stray = nothing_child(&|_| {});
        let _noted = [
            super::NotedSpawn::note(&by_env),
            super::NotedSpawn::note(&by_argv),
            super::NotedSpawn::note(&stray),
        ];
        let (env_pid, argv_pid, stray_pid) = (by_env.id(), by_argv.id(), stray.id());
        for (pid, what) in [(env_pid, "env"), (argv_pid, "argv"), (stray_pid, "stray")] {
            settle_until(&format!("the {what} sleep exec"), || {
                cmdline_full_of(pid).contains("sleep")
            });
        }
        let owned_a = owned_descendants_in(a.path(), Scope::All);
        assert!(
            !owned_a.iter().any(|owned| owned.pid == env_pid),
            "A must not claim B's env-marked child: {owned_a:?}"
        );
        assert!(
            !owned_a.iter().any(|owned| owned.pid == argv_pid),
            "A must not claim B's argv-marked child: {owned_a:?}"
        );
        assert!(
            owned_a.iter().any(|owned| owned.pid == stray_pid),
            "a folderless child stays the finder's fault: {owned_a:?}"
        );
        let owned_b = owned_descendants_in(b.path(), Scope::All);
        for (pid, what) in [(env_pid, "env"), (argv_pid, "argv"), (stray_pid, "stray")] {
            assert!(
                owned_b.iter().any(|owned| owned.pid == pid),
                "B still sees its {what} child ({pid}): {owned_b:?}"
            );
        }
        for child in [&mut by_env, &mut by_argv, &mut stray] {
            child.kill().unwrap();
            child.wait().unwrap();
        }
    }

    /// The exclusion follows the live registry: once B's guard is gone, a
    /// child naming B is nobody's neighbour, so the guard that finds it owns
    /// it again. Covers the unregister-on-drop half of the token.
    #[test]
    fn dropped_guard_note_returns_the_neighbour() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let _guarded_a = note_guarded_dir(a.path());
        let guarded_b = note_guarded_dir(b.path());
        let mut child = nothing_child(&|build| {
            build.env("WEFTON_TEST_NEIGHBOUR_DIR", b.path());
        });
        let _noted = super::NotedSpawn::note(&child);
        let pid = child.id();
        settle_until("the neighbour sleep exec", || {
            cmdline_full_of(pid).contains("sleep")
        });
        assert!(
            !owned_descendants_in(a.path(), Scope::All)
                .iter()
                .any(|owned| owned.pid == pid),
            "a guarded B keeps its child from A"
        );
        drop(guarded_b);
        assert!(
            owned_descendants_in(a.path(), Scope::All)
                .iter()
                .any(|owned| owned.pid == pid),
            "an unguarded B returns its child to the finder"
        );
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// A fake process table replaying a pid reuse: the checked number died
    /// and now names a stranger. Whatever the table claims, the stranger gets
    /// no signal: the recorder stays empty and the stranger stays alive.
    struct ReuseTable {
        pid: u32,
        started: u64,
        cmd: String,
        reads: std::sync::Mutex<usize>,
    }

    impl ProcTable for ReuseTable {
        fn starttime(&self, pid: u32) -> Option<u64> {
            *self.reads.lock().unwrap() += 1;
            (pid == self.pid).then_some(self.started)
        }

        fn cmdline(&self, pid: u32) -> String {
            if pid == self.pid {
                self.cmd.clone()
            } else {
                String::new()
            }
        }
    }

    #[test]
    fn reused_number_gets_no_signal() {
        let live = LiveProcTable;
        // The checked process exits and is reaped before the second kill.
        let mut checked = Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let _checked_noted = super::NotedSpawn::note(&checked);
        let number = checked.id();
        let started = live.starttime(number).unwrap();
        let pin = pin_process(number).unwrap();
        checked.kill().unwrap();
        checked.wait().unwrap();
        // A stranger lives on; the table claims the dead number is it now.
        let mut stranger = Command::new("/bin/sleep")
            .arg("60")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let _stranger_noted = super::NotedSpawn::note(&stranger);
        let stranger_pid = stranger.id();
        let stranger_started = live.starttime(stranger_pid).unwrap();
        let table = ReuseTable {
            pid: number,
            started: stranger_started,
            cmd: "sleep 60".to_string(),
            reads: std::sync::Mutex::new(0),
        };
        let sent = std::sync::Mutex::new(Vec::new());
        let outcome = signal_pinned_with(
            &pin,
            &table,
            started,
            "sleep",
            libc::SIGKILL,
            std::time::Duration::ZERO,
            &|pin, signal| {
                sent.lock().unwrap().push((pin.pid(), signal));
                Ok(())
            },
        );
        // The pin is dead, so the table is not even consulted: gone already.
        assert_eq!(outcome, SignalOutcome::AlreadyGone);
        assert_eq!(*table.reads.lock().unwrap(), 0);
        assert!(sent.lock().unwrap().is_empty(), "a dead pin signals nobody");
        // The mirror image: the checked number died and now names the
        // stranger. The pin is on the live stranger, the table says the
        // number belongs to another identity, and the kill for the checked
        // identity is refused. The other identity is synthetic on purpose:
        // two sleeps spawned back to back usually share one clock tick, so
        // the stranger's real start time collides with the checked one and
        // the test flakes.
        let live_pin = pin_process(stranger_pid).unwrap();
        let swap = ReuseTable {
            pid: stranger_pid,
            started: started.wrapping_add(1),
            cmd: "sleep 60".to_string(),
            reads: std::sync::Mutex::new(0),
        };
        let outcome = signal_pinned_with(
            &live_pin,
            &swap,
            started,
            "sleep",
            libc::SIGKILL,
            std::time::Duration::ZERO,
            &|pin, signal| {
                sent.lock().unwrap().push((pin.pid(), signal));
                Ok(())
            },
        );
        assert_eq!(
            outcome,
            SignalOutcome::Refused(PinRefusal::ReusedPid),
            "a reassigned number is refused"
        );
        assert!(
            sent.lock().unwrap().is_empty(),
            "the stranger gets no signal"
        );
        assert_eq!(
            live.starttime(stranger_pid),
            Some(stranger_started),
            "the stranger is still itself and alive"
        );
        stranger.kill().unwrap();
        stranger.wait().unwrap();
    }

    /// A pin whose process was reaped reads as gone through the live table,
    /// and no signal is attempted.
    #[test]
    fn stale_pin_is_not_signalled() {
        let live = LiveProcTable;
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let _noted = super::NotedSpawn::note(&child);
        let pid = child.id();
        let started = live.starttime(pid).unwrap();
        let pin = pin_process(pid).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        let sent = std::sync::Mutex::new(Vec::new());
        let outcome = signal_pinned_with(
            &pin,
            &live,
            started,
            "sleep",
            libc::SIGKILL,
            std::time::Duration::ZERO,
            &|pin, signal| {
                sent.lock().unwrap().push((pin.pid(), signal));
                Ok(())
            },
        );
        assert_eq!(outcome, SignalOutcome::AlreadyGone);
        assert!(sent.lock().unwrap().is_empty());
    }

    /// The live path end to end: pin, verify through the live table, signal
    /// through the pidfd, wait through the pidfd. The child dies by SIGKILL.
    #[test]
    fn pinned_kill_ends_a_live_child() {
        let live = LiveProcTable;
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let _noted = super::NotedSpawn::note(&child);
        let pid = child.id();
        settle_until("the child shows its own command line", || {
            live.cmdline(pid).contains("sleep")
        });
        let started = live.starttime(pid).unwrap();
        let outcome = signal_pinned(
            &live,
            pid,
            started,
            "sleep",
            libc::SIGKILL,
            std::time::Duration::from_secs(5),
        );
        assert_eq!(outcome, SignalOutcome::Signalled);
        let status = child.wait().unwrap();
        assert!(!status.success(), "the child died by the signal");
        assert!(!is_live_pid(pid));
    }

    /// The transient wrappers read a gone process as quiet false, never
    /// loud: reaped (or even recycled, which reads as reassigned) still
    /// returns false without signalling.
    #[test]
    fn transient_wrappers_of_gone_process_are_quiet_false() {
        let live = LiveProcTable;
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let started = live.starttime(pid).unwrap();
        let _noted = super::NotedSpawn::note(&child);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!kill9_transient(pid, started, "sleep", "test victim"));
        assert!(!stop_pinned(pid, started, "sleep"));
    }

    /// A reaped pid cannot be pinned.
    #[test]
    fn pin_of_gone_process_is_none() {
        let mut child = Command::new("/bin/true")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let _noted = super::NotedSpawn::note(&child);
        let pid = child.id();
        child.wait().unwrap();
        assert!(pin_process(pid).is_none());
    }

    /// An orphaned daemon that dies below the test must vanish from `/proc`
    /// without any owner wait: it reparented to the test (nobody holds its
    /// `Child`), and a zombie left behind reads as alive to the product's
    /// liveness check, so `runner stop` would spin its whole grace. Red
    /// without the orphan reaper (the zombie stays), green with it
    /// (collected about a second after the exit).
    #[test]
    fn orphaned_daemon_is_reaped_without_an_owner_wait() {
        if !super::under_nextest() {
            return; // the orphan reaper runs under nextest only; under cargo test the old way stays.
        }
        super::become_subreaper();
        let mut outer = Command::new("/bin/sh")
            .args(["-c", "sleep 0.5 & echo $!"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let _outer_noted = super::NotedSpawn::note(&outer);
        use std::io::BufRead;
        let mut line = String::new();
        std::io::BufReader::new(outer.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let orphan: u32 = line.trim().parse().unwrap();
        assert!(orphan > 1);
        outer.wait().unwrap();
        settle_until("the orphan reparents to the test", || {
            super::parent_of(orphan) == Some(std::process::id())
        });
        settle_until("the reaper collects the dead orphan", || {
            !std::path::Path::new(&format!("/proc/{orphan}")).exists()
        });
    }

    /// A noted spawn is never stolen, however late its wait comes: the kill
    /// lands, the owner's wait comes past the reaper's one-second age (an
    /// age gate alone would collect the zombie here), and the wait still
    /// succeeds. Red with a reaper that ignores notes (`wait` fails with
    /// `ECHILD`), green with the note.
    #[test]
    fn noted_spawn_survives_a_late_wait() {
        super::become_subreaper();
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let _noted = super::NotedSpawn::note(&child);
        assert!(child.id() > 1);
        child.kill().unwrap();
        if super::under_nextest() {
            std::thread::sleep(std::time::Duration::from_millis(1500));
        }
        let status = child.wait().unwrap();
        assert!(!status.success());
    }

    /// A scan entry whose number changed owners gets no signal and no wait:
    /// the kill path compares the start time AFTER opening the pidfd (a
    /// pidfd opened on a reused number pins the replacement faithfully, so
    /// the pin alone proves nothing). Red without the comparison (the
    /// living stranger dies), green with it (the stranger is skipped).
    #[test]
    fn stale_scan_entry_signals_no_stranger() {
        let live = LiveProcTable;
        let mut stranger = Command::new("/bin/sleep")
            .arg("60")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let _noted = super::NotedSpawn::note(&stranger);
        let pid = stranger.id();
        let started = live.starttime(pid).unwrap();
        // A stale scan entry: the right number, a start time that is not its
        // own. Synthetic on purpose: back-to-back spawns share a clock tick.
        let stale = super::Descendant {
            pid,
            started: started.wrapping_add(1),
            cmdline: "sleep 60".to_string(),
        };
        let alive = super::kill_descendants(
            std::slice::from_ref(&stale),
            std::time::Duration::from_secs(1),
        );
        assert!(
            alive.is_empty(),
            "a stranger is not our leftover: {alive:?}"
        );
        assert_eq!(
            live.starttime(pid),
            Some(started),
            "the stranger is still itself and alive"
        );
        assert!(super::is_live_pid(pid), "the stranger was not signalled");
        stranger.kill().unwrap();
        stranger.wait().unwrap();
    }

    /// A crash that cannot be carried out fails loudly: a live process whose
    /// recorded identity does not match its number is refused, and the
    /// refusal panics instead of reading as a quiet false. Red without the
    /// loud refusal (the helper returns false and the test would pass
    /// without any crash having landed).
    #[test]
    fn refused_crash_kill_fails_loudly() {
        let live = LiveProcTable;
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let _noted = super::NotedSpawn::note(&child);
        let pid = child.id();
        let started = live.starttime(pid).unwrap();
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            super::kill9_transient(pid, started.wrapping_add(1), "sleep", "test victim");
        }));
        let message = out.expect_err("a refused crash kill must fail loudly");
        let text = message
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| message.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_default();
        assert!(
            text.contains("could not be crashed"),
            "the failure says the crash did not land: {text}"
        );
        assert!(super::is_live_pid(pid), "the stranger was not signalled");
        child.kill().unwrap();
        child.wait().unwrap();
    }
}
