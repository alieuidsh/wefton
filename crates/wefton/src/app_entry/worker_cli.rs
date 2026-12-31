use crate::worker_cli_wire as wire;
use crate::worker_serve::WorkerScope;
use std::collections::HashMap;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
use wefton_contracts::platform_records::{BackendSpawnRequest, PlatformScope};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_isolation_backends::worker_cli_mount::{
    ChannelParent, WorkerCliMount, WorkerPidNamespace,
};
use wefton_process::bounded::{BoundedCleanup, BoundedSpec, BoundedStdin, spawn_bounded};

/// One helper the server started: the nonce it must present on the callback
/// socket, the process id it must connect from, the admitted request the
/// server runs for it, and the recorded guest frame. Single-use: the first
/// verified callback consumes it.
struct PendingSpawn {
    pid: Option<u32>,
    scope: WorkerScope,
    args: Vec<String>,
    frame: Vec<u8>,
    /// The one deadline of the request, made when the worker asked.
    deadline: Instant,
}

struct Session {
    dir: PathBuf,
    /// The open parent and the open folder: entries are removed through
    /// these handles, never through the path again.
    parent: ChannelParent,
    dir_fd: OwnedFd,
    /// The owner lock, held from before the sockets are made until the
    /// folder is removed: whoever takes it with `LOCK_NB` knows this
    /// owner is dead, however it died. Fields drop after [`Drop::drop`],
    /// so the folder goes while the lock is still held.
    _owner_lock: std::fs::File,
    executable: String,
    scope: PlatformScope,
    agent: String,
    task: String,
    role: String,
    /// The running turn, for what it decides.
    turn: String,
    pid_namespace: OnceLock<WorkerPidNamespace>,
    spawns: Mutex<HashMap<String, PendingSpawn>>,
    spawn_changed: Condvar,
    // Both listener threads poll the other end. Closing this end wakes them
    // even if there has never been a connection.
    _stop: UnixStream,
    /// Ends with the channel.
    tool_servers: Option<super::tool_servers::ToolServers>,
}

impl Drop for Session {
    fn drop(&mut self) {
        close_session_dir(self);
    }
}

/// Take away one turn's channel folder: entries by handle, then the
/// folder, then the path fallback. Idempotent: the mount's close and the
/// session's own drop both run it, whichever comes second finds nothing.
fn close_session_dir(session: &Session) {
    remove_broker_entries(&session.dir_fd);
    if let Some(name) = session.dir.file_name() {
        let _ = rustix::fs::unlinkat(session.parent.fd(), name, rustix::fs::AtFlags::REMOVEDIR);
    }
    // Best effort over the path, for a parent replaced under us.
    remove_channel_dir(&session.dir);
}

/// The folder goes with the mount, not with the session: a server thread
/// that is still answering a queued connection holds the session past the
/// mount's drop, so the session's own drop alone takes the folder a
/// moment too late. Dropped from the mount's bind closure before the
/// session it points at, while the owner lock is still held.
struct MountClose {
    session: Arc<Session>,
}

impl Drop for MountClose {
    fn drop(&mut self) {
        close_session_dir(&self.session);
    }
}

/// Take away one channel folder of exactly the shape the server makes: the
/// two sockets, the owner lock, then the folder itself. Never a recursive
/// removal. Only the fallback behind the handle-based removal.
fn remove_channel_dir(dir: &Path) {
    let _ = std::fs::remove_file(dir.join("cli.sock"));
    let _ = std::fs::remove_file(dir.join("cb.sock"));
    let _ = std::fs::remove_file(dir.join(OWNER_LOCK));
    let _ = std::fs::remove_dir(dir);
}

/// The owner lock: the owner of a `broker_<hex>` folder holds an exclusive
/// flock on this file in it from before the sockets are made until the
/// folder is removed. The kernel releases it however the owner dies, so a
/// clean-up that takes it with `LOCK_NB` knows the owner is dead without
/// connecting to any socket; a lock that stays busy means alive, never
/// touched. Only the sockets are bound into the sandbox, never this file.
pub(super) const OWNER_LOCK: &str = "owner.lock";

/// Every entry a broker folder may hold: the channel pair, the tool
/// server's program copy, and the owner lock. Anything else is foreign.
const KNOWN_ENTRIES: [&str; 4] = ["cli.sock", "cb.sock", "program", OWNER_LOCK];

/// Take away the known entries below an open broker folder, by handle.
pub(super) fn remove_broker_entries(dir_fd: &OwnedFd) {
    for name in KNOWN_ENTRIES {
        let _ = rustix::fs::unlinkat(dir_fd, name, rustix::fs::AtFlags::empty());
    }
}

/// How many stale broker folders one turn start takes away at most, per
/// parent: the round stays bounded, and neither parent starves the other.
const REAP_PER_ROUND: usize = 32;
/// How many folder names one turn start looks at at most, per parent: a
/// plain name scan is cheap (only `broker_*` names cost a closer look),
/// and busy hosts hold thousands of entries below `/tmp`.
const REAP_SCAN_PER_PARENT: usize = 65536;
/// A folder of the old form (no owner lock) is only taken when older than
/// the longest turn. A living old turn still holds its sockets, which the
/// open scan finds whatever the age, so the age only hurries nothing.
const REAP_LEGACY_AGE: Duration = Duration::from_secs(24 * 3600);

/// Take away the broker folders of turns that never ended cleanly (killed,
/// crashed): only folders of this user, of an exact shape the server
/// makes, whose owner lock can be taken (the owner is dead however it
/// died). No connection to any socket is ever made: a full accept queue,
/// which a sandboxed agent can cause on its own socket, cannot hang the
/// clean-up. Bounded per round. Runs at every turn start, so what a crash
/// leaves is gone at the next start. Returns how many went.
pub fn reap_stale_broker_dirs() -> usize {
    use wefton_isolation_backends::worker_cli_mount::{channel_parent, tmp_parent};
    // Each parent gets its own round: one parent's strays must never
    // starve the other's clean-up.
    let mut reaped = 0;
    if let Some(tmp) = tmp_parent() {
        reaped += reap_open_parent(&tmp, REAP_PER_ROUND, Duration::ZERO, false);
    }
    if let Some(parent) = channel_parent()
        && parent.path() != Path::new("/tmp")
    {
        reaped += reap_open_parent(&parent, REAP_PER_ROUND, Duration::ZERO, false);
    }
    reaped
}

/// How many [`reap_stale_broker_dirs`] would take, without taking any:
/// the maintenance dry run reports it.
pub fn count_stale_broker_dirs() -> usize {
    use wefton_isolation_backends::worker_cli_mount::{channel_parent, tmp_parent};
    let mut found = 0;
    if let Some(tmp) = tmp_parent() {
        found += reap_open_parent(&tmp, REAP_PER_ROUND, Duration::ZERO, true);
    }
    if let Some(parent) = channel_parent()
        && parent.path() != Path::new("/tmp")
    {
        found += reap_open_parent(&parent, REAP_PER_ROUND, Duration::ZERO, true);
    }
    found
}

/// [`reap_stale_broker_dirs`] below one parent, with the round's bounds:
/// the tests plant stale and live folders in a scratch parent.
pub fn reap_stale_broker_dirs_in(parent: &Path, max: usize, min_age: Duration) -> usize {
    open_parent_fd(parent).map_or(0, |fd| reap_in(parent, &fd, max, min_age, false))
}

/// [`count_stale_broker_dirs`] below one parent: the tests plant stale and
/// live folders in a scratch parent and assert the count changes nothing.
pub fn count_stale_broker_dirs_in(parent: &Path, max: usize, min_age: Duration) -> usize {
    open_parent_fd(parent).map_or(0, |fd| reap_in(parent, &fd, max, min_age, true))
}

fn open_parent_fd(parent: &Path) -> Option<OwnedFd> {
    use rustix::fs::{Mode, OFlags};
    let fd = rustix::fs::open(
        parent,
        OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let stat = rustix::fs::fstat(&fd).ok()?;
    rustix::fs::FileType::from_raw_mode(stat.st_mode)
        .is_dir()
        .then_some(fd)
}

/// [`reap_stale_broker_dirs_in`] below an already open parent.
fn reap_open_parent(parent: &ChannelParent, max: usize, min_age: Duration, dry: bool) -> usize {
    reap_in(parent.path(), parent.fd(), max, min_age, dry)
}

fn reap_in(
    parent_path: &Path,
    parent_fd: &OwnedFd,
    max: usize,
    min_age: Duration,
    dry: bool,
) -> usize {
    use rustix::fs::{Mode, OFlags};
    if max == 0 {
        return 0;
    }
    let own = rustix::process::geteuid();
    let now = std::time::SystemTime::now();
    let Ok(mut rows) = rustix::fs::Dir::read_from(parent_fd) else {
        return 0;
    };
    let mut scanned = 0;
    let mut reaped = 0;
    while reaped < max && scanned < REAP_SCAN_PER_PARENT {
        let Some(row) = rows.read() else {
            break;
        };
        scanned += 1;
        let Ok(row) = row else {
            continue;
        };
        let name = row.file_name().to_string_lossy().into_owned();
        // Never by the name alone: the shape below must match too.
        if !is_broker_dir_name(&name) {
            continue;
        }
        // Open by handle: a link, a stranger's folder, or a wrong mode is
        // refused here, and everything below goes through this handle.
        let dir_fd = rustix::fs::openat(
            parent_fd,
            name.as_str(),
            OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        );
        let Ok(dir_fd) = dir_fd else {
            continue;
        };
        let Ok(stat) = rustix::fs::fstat(&dir_fd) else {
            continue;
        };
        if stat.st_uid != own.as_raw() || stat.st_mode & 0o777 != 0o700 {
            continue;
        }
        let Some(entries) = broker_entries(&dir_fd, own.as_raw()) else {
            continue;
        };
        if entries.has_lock {
            // The lock decides, whatever the age: taken means the owner is
            // dead, however it died; busy means alive, never touched. The
            // folder goes while the lock is held.
            if try_owner_lock(&dir_fd).is_some_and(|lock| {
                let gone = dry || {
                    remove_broker_entries(&dir_fd);
                    rustix::fs::unlinkat(parent_fd, name.as_str(), rustix::fs::AtFlags::REMOVEDIR)
                        .is_ok()
                };
                drop(lock);
                gone
            }) {
                reaped += 1;
            }
            continue;
        }
        // The old form, without the lock: only when older than the
        // longest turn and no process of ours still has it open.
        if !entries.legacy_shape() {
            continue;
        }
        let mtime =
            std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(stat.st_mtime.max(0) as u64);
        let old = now
            .duration_since(mtime)
            .is_ok_and(|age| age >= min_age.max(REAP_LEGACY_AGE));
        if !old {
            continue;
        }
        // The path below is only ever asked about the bound table, never
        // acted on: every removal goes through the handles.
        if ours_has_open(&dir_fd, &parent_path.join(&name), &entries) {
            continue;
        }
        if dry {
            reaped += 1;
            continue;
        }
        remove_broker_entries(&dir_fd);
        if rustix::fs::unlinkat(parent_fd, name.as_str(), rustix::fs::AtFlags::REMOVEDIR).is_ok() {
            reaped += 1;
        }
    }
    reaped
}

/// The exact folder name the server makes: `broker_` plus 32 lowercase hex.
fn is_broker_dir_name(name: &str) -> bool {
    name.len() == 39
        && name.as_bytes().starts_with(b"broker_")
        && name
            .bytes()
            .skip(7)
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// What a broker-named folder holds, read by handle: which of the known
/// entries are present, each checked (no link, owned by this user, the
/// kind the maker gives it). `None` is foreign: an unknown entry, a wrong
/// kind, a refused look.
struct BrokerEntries {
    cli: bool,
    cb: bool,
    program: bool,
    has_lock: bool,
}

impl BrokerEntries {
    /// A shape the old makers left: a channel pair or less, or a lone
    /// tool program copy.
    fn legacy_shape(&self) -> bool {
        if self.has_lock {
            return false;
        }
        if self.program {
            return !self.cli && !self.cb;
        }
        true
    }
}

fn broker_entries(dir_fd: &OwnedFd, own: u32) -> Option<BrokerEntries> {
    let mut rows = rustix::fs::Dir::read_from(dir_fd).ok()?;
    let mut entries = BrokerEntries {
        cli: false,
        cb: false,
        program: false,
        has_lock: false,
    };
    let mut count = 0;
    while let Some(row) = rows.read() {
        let row = row.ok()?;
        let dot = row.file_name().to_bytes();
        if dot == b"." || dot == b".." {
            continue;
        }
        count += 1;
        if count > KNOWN_ENTRIES.len() {
            return None;
        }
        let name = row.file_name().to_string_lossy();
        let slot = if name == "cli.sock" {
            &mut entries.cli
        } else if name == "cb.sock" {
            &mut entries.cb
        } else if name == "program" {
            &mut entries.program
        } else if name == OWNER_LOCK {
            &mut entries.has_lock
        } else {
            return None;
        };
        if *slot {
            return None;
        }
        *slot = true;
        // The kind the maker gives it, judged by handle, never followed.
        let stat = rustix::fs::statat(
            dir_fd,
            row.file_name(),
            rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
        )
        .ok()?;
        if stat.st_uid != own {
            return None;
        }
        let kind = rustix::fs::FileType::from_raw_mode(stat.st_mode);
        let right_kind = if name == OWNER_LOCK || name == "program" {
            kind.is_file()
        } else {
            kind.is_socket()
        };
        if !right_kind {
            return None;
        }
    }
    Some(entries)
}

/// Take the owner lock without waiting: `Some` means the owner is dead and
/// the folder may go while the returned guard is held; `None` means alive
/// (busy) or unknown, never touched.
fn try_owner_lock(dir_fd: &OwnedFd) -> Option<OwnedFd> {
    use rustix::fs::{Mode, OFlags};
    let lock = rustix::fs::openat(
        dir_fd,
        OWNER_LOCK,
        OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive).ok()?;
    Some(lock)
}

/// Whether any process of this user still holds one of the folder's entries:
/// a socket that is still bound, or the program still open or running.
/// Answered from `/proc`, never by connecting. Only entries are asked,
/// never the folder itself: the clean-up holds the folder open for the
/// look, and so does any concurrent clean-up, and neither keeps a turn
/// alive. An unreadable table or a scan past its bound counts as held.
/// One of ours that cannot be looked through does not: a live turn's
/// server runs plain and dumpable, so it is always looked through, and
/// only it can keep a legacy folder alive.
fn ours_has_open(dir_fd: &OwnedFd, dir_path: &Path, entries: &BrokerEntries) -> bool {
    // Sockets: a stat cannot name them (the path's device and inode are
    // not the socket's), so the bound table answers: a living old turn
    // holds both listeners from its bind to its end.
    if entries.cli || entries.cb {
        let Some(bound) = unix_bound_paths() else {
            return true;
        };
        use std::os::unix::ffi::OsStrExt;
        for (present, name) in [(entries.cli, "cli.sock"), (entries.cb, "cb.sock")] {
            if present && bound.contains(dir_path.join(name).as_os_str().as_bytes()) {
                return true;
            }
        }
    }
    if entries.program {
        return program_has_hands(dir_fd);
    }
    // Nothing to hold: an empty old folder is judged by its age alone.
    false
}

/// Every socket path bound on this host, from the kernel's own table.
fn unix_bound_paths() -> Option<std::collections::HashSet<Vec<u8>>> {
    let bytes = std::fs::read("/proc/net/unix").ok()?;
    let mut bound = std::collections::HashSet::new();
    for line in bytes.split(|byte| *byte == b'\n').skip(1) {
        // Seven fixed columns, then the path (if any), which may itself
        // hold spaces: cut after the seventh column, byte-exact.
        let mut columns = 0;
        let mut at = 0;
        let mut start = None;
        while at < line.len() {
            while at < line.len() && (line[at] == b' ' || line[at] == b'\t') {
                at += 1;
            }
            if at >= line.len() {
                break;
            }
            columns += 1;
            if columns == 8 {
                start = Some(at);
                break;
            }
            while at < line.len() && line[at] != b' ' && line[at] != b'\t' {
                at += 1;
            }
        }
        if let Some(start) = start {
            let mut end = line.len();
            while end > start && (line[end - 1] == b' ' || line[end - 1] == b'\t') {
                end -= 1;
            }
            bound.insert(line[start..end].to_vec());
        }
    }
    Some(bound)
}

/// Whether any process of this user still has the tool program copy open
/// or runs it: answered from `/proc`, never by connecting.
fn program_has_hands(dir_fd: &OwnedFd) -> bool {
    const MAX_PIDS: usize = 65536;
    const MAX_FDS: usize = 16384;
    let Ok(stat) = rustix::fs::statat(dir_fd, "program", rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
    else {
        return true;
    };
    let target = (stat.st_dev, stat.st_ino);
    let own = rustix::process::geteuid().as_raw();
    let Ok(proc) = std::fs::read_dir("/proc") else {
        return true;
    };
    let hit = |path: &Path| {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).is_ok_and(|meta| (meta.dev(), meta.ino()) == target)
    };
    let mut pids = 0;
    for entry in proc.flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .filter(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()))
        else {
            continue;
        };
        pids += 1;
        if pids > MAX_PIDS {
            return true;
        }
        // Only our own processes can hold our 0700 folders; anything else
        // is skipped, never trusted.
        use std::os::unix::fs::MetadataExt;
        let pid_dir = format!("/proc/{pid}");
        let Ok(meta) = std::fs::metadata(&pid_dir) else {
            continue;
        };
        if meta.uid() != own {
            continue;
        }
        // A running tool copy answers through its program link.
        if hit(Path::new(&format!("{pid_dir}/exe"))) || hit(Path::new(&format!("{pid_dir}/cwd"))) {
            return true;
        }
        let fds = match std::fs::read_dir(format!("{pid_dir}/fd")) {
            Ok(fds) => fds,
            // Ours but unreadable (a privileged helper, a sandbox child the
            // kernel will not let us look through) or raced its exit: a
            // live turn's server runs plain and dumpable and is always
            // looked through above, so what cannot be looked through is
            // never what keeps a turn alive.
            Err(_) => continue,
        };
        let mut open = 0;
        for fd in fds.flatten() {
            open += 1;
            if open > MAX_FDS {
                return true;
            }
            // `metadata` follows the fd to the open file itself.
            if hit(&fd.path()) {
                return true;
            }
        }
    }
    false
}

/// This turn's channel parent: the runtime folder when one is usable (a
/// reboot empties it), else `/tmp`. A parent that would push the socket
/// path past the socket length falls back to `/tmp`.
fn channel_parent_for(name: &str) -> Option<ChannelParent> {
    let parent = wefton_isolation_backends::worker_cli_mount::channel_parent()?;
    if parent.path() != Path::new("/tmp") && !socket_fits(parent.path(), name) {
        return wefton_isolation_backends::worker_cli_mount::tmp_parent();
    }
    Some(parent)
}

/// Whether a channel folder below `parent` keeps its socket path below the
/// Unix socket length.
fn socket_fits(parent: &Path, name: &str) -> bool {
    parent.join(name).join("cli.sock").as_os_str().len() < 108
}

/// This turn's channel folder: below the runtime folder when one is usable
/// (a reboot empties it), else below `/tmp`.
fn channel_dir(name: &str) -> PathBuf {
    channel_parent_for(name).map_or_else(
        || Path::new("/tmp").join(name),
        |parent| parent.path().join(name),
    )
}

/// Open the turn's own channel endpoint: one socket, one role binding
/// from the launch policy, one server thread. Public so the role
/// boundary tests drive the production open/bind/serve path.
pub fn open(
    request: &BackendSpawnRequest,
    covers: super::tool_servers::TurnCovers,
) -> Result<WorkerCliMount, WeftonError> {
    let unavailable = || {
        super::native_runtime_router::refused(
            ErrorCode::IoError,
            wire::UNAVAILABLE,
            "worker_task_unavailable",
        )
    };
    if request.scope.project_id.as_deref() != Some(&request.work.project_id)
        || !wire::valid_id(&request.work.project_id)
        || !wire::valid_id(&request.work.agent_id)
        || request
            .scope
            .data_dir_identity
            .chars()
            .any(char::is_control)
    {
        return Err(unavailable());
    }
    // The procfs link names the binary already executing on the host. Keep
    // using that inode if the installed path is replaced during the turn.
    let executable = format!("/proc/{}/exe", std::process::id());
    let mount_executable = wefton_isolation_backends::self_executable::self_executable()
        .map_err(|error| {
            super::native_runtime_router::refused(
                ErrorCode::IoError,
                &error.to_string(),
                "wefton_upgraded_restart_required",
            )
        })?
        .canonicalize()
        .map_err(|_| unavailable())?;
    open_with_paths(request, &executable, &mount_executable, covers, unavailable)
}

/// Open the turn's endpoint with explicit host binaries: `executable`
/// spawns the host dispatch, `mount_executable` is bind-mounted as the
/// guest helper. The tests pass the production binary for both; the
/// running server, bind, and dispatch path are otherwise identical.
pub fn open_with(
    request: &BackendSpawnRequest,
    executable: &Path,
) -> Result<WorkerCliMount, WeftonError> {
    let unavailable = || {
        super::native_runtime_router::refused(
            ErrorCode::IoError,
            wire::UNAVAILABLE,
            "worker_task_unavailable",
        )
    };
    let mount_executable = executable.canonicalize().map_err(|_| unavailable())?;
    let executable = executable.to_string_lossy().into_owned();
    open_with_paths(
        request,
        &executable,
        &mount_executable,
        super::tool_servers::TurnCovers::default(),
        unavailable,
    )
}

fn open_with_paths(
    request: &BackendSpawnRequest,
    executable: &str,
    mount_executable: &Path,
    covers: super::tool_servers::TurnCovers,
    unavailable: impl Fn() -> WeftonError,
) -> Result<WorkerCliMount, WeftonError> {
    // Every turn start takes away what killed or crashed turns left, bounded.
    let _ = reap_stale_broker_dirs();
    // A reaper that takes our fresh folder between its mkdir and our lock
    // is answered by a fresh name, never by a refused turn: every attempt
    // cleans itself through the guard below.
    let mut last = unavailable();
    for _ in 0..3 {
        match open_attempt(
            request,
            executable,
            mount_executable,
            covers.clone(),
            &unavailable,
        ) {
            Ok(mount) => return Ok(mount),
            Err(error) => last = error,
        }
    }
    Err(last)
}

/// Owns a fresh folder between its mkdir and the session: dropping it
/// armed takes the folder away again (entries by handle, then the folder),
/// so a refused launch leaves nothing on every error path past the mkdir.
struct FreshDirGuard<'a> {
    parent_fd: &'a OwnedFd,
    name: Option<String>,
}

impl<'a> FreshDirGuard<'a> {
    fn armed(parent_fd: &'a OwnedFd, name: &str) -> Self {
        Self {
            parent_fd,
            name: Some(name.to_string()),
        }
    }

    /// The session owns the folder from here: nothing more to take away.
    fn disarm(mut self) {
        self.name = None;
    }
}

impl Drop for FreshDirGuard<'_> {
    fn drop(&mut self) {
        let Some(name) = self.name.take() else {
            return;
        };
        use rustix::fs::{Mode, OFlags};
        if let Ok(dir_fd) = rustix::fs::openat(
            self.parent_fd,
            name.as_str(),
            OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            remove_broker_entries(&dir_fd);
        }
        let _ = rustix::fs::unlinkat(
            self.parent_fd,
            name.as_str(),
            rustix::fs::AtFlags::REMOVEDIR,
        );
    }
}

/// One fresh folder below the open parent, by handle throughout: mkdir,
/// open, the owner lock (before the sockets are made), then the session.
/// The guard owns the folder until the session does: every error here
/// takes it away again, so a refused launch leaves nothing.
fn open_attempt(
    request: &BackendSpawnRequest,
    executable: &str,
    mount_executable: &Path,
    covers: super::tool_servers::TurnCovers,
    unavailable: &impl Fn() -> WeftonError,
) -> Result<WorkerCliMount, WeftonError> {
    use rustix::fs::{Mode, OFlags};
    let id = wefton_foundation::core_ids::new_id("broker").map_err(|_| unavailable())?;
    let name = wefton_foundation::core_ids::opaque_id_text(&id).to_string();
    let parent = channel_parent_for(&name).ok_or_else(unavailable)?;
    let dir = parent.path().join(&name);
    rustix::fs::mkdirat(parent.fd(), name.as_str(), Mode::from_bits_truncate(0o700))
        .map_err(|_| unavailable())?;
    let guard = FreshDirGuard::armed(parent.fd(), &name);
    let dir_fd = rustix::fs::openat(
        parent.fd(),
        name.as_str(),
        OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| unavailable())?;
    // The folder we just made, by its own handle: anything else is
    // interference, answered by a fresh name.
    {
        let stat = rustix::fs::fstat(&dir_fd).map_err(|_| unavailable())?;
        if stat.st_uid != rustix::process::geteuid().as_raw() || stat.st_mode & 0o777 != 0o700 {
            return Err(unavailable());
        }
    }
    // The owner lock, before the sockets are made: a reaper that won the
    // race for this folder shows as a busy lock, answered by a fresh name.
    let owner_lock = rustix::fs::openat(
        &dir_fd,
        OWNER_LOCK,
        OFlags::CREATE | OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_bits_truncate(0o600),
    )
    .map_err(|_| unavailable())?;
    rustix::fs::flock(
        &owner_lock,
        rustix::fs::FlockOperation::NonBlockingLockExclusive,
    )
    .map_err(|_| unavailable())?;
    let owner_lock = std::fs::File::from(owner_lock);
    let (stop, stopped) = UnixStream::pair().map_err(|_| unavailable())?;
    // Past this point the session's drop owns the folder on every error
    // path; nothing between here and its creation can fail.
    guard.disarm();
    let session = Arc::new(Session {
        dir,
        parent,
        dir_fd,
        _owner_lock: owner_lock,
        executable: executable.to_owned(),
        scope: request.scope.clone(),
        agent: request.work.agent_id.clone(),
        role: request.policy.role.clone(),
        turn: wefton_sessions::turn_decision::turn_key(
            &request.work.project_id,
            &request.work.run_id,
        ),
        // The session's first task id (host-side, may be empty): the
        // host dispatch resolves the reviewer's authorized overlay
        // from it. Never guest input.
        task: request.work.task_ids.first().cloned().unwrap_or_default(),
        pid_namespace: OnceLock::new(),
        spawns: Mutex::new(HashMap::new()),
        spawn_changed: Condvar::new(),
        _stop: stop,
        tool_servers: crate::channel_permission::permit(
            &request.policy.role,
            "tool-server call",
            &request.work.agent_id,
            &[],
        )
        .and_then(|_| {
            super::tool_servers::ToolServers::open(
                Path::new(&request.scope.data_dir_identity),
                &request.work.project_id,
                &request.work.agent_id,
                super::tool_servers::TurnView {
                    folder: request
                        .policy
                        .approved_root_identities
                        .first()
                        .map(PathBuf::from),
                    writable: request.policy.work_access == "rw",
                    network: request.policy.network.mode
                        == wefton_contracts::platform_policy_records::NetworkMode::Full,
                    covers,
                },
            )
        }),
    });
    let tool_servers = session
        .tool_servers
        .as_ref()
        .map_or_else(Vec::new, super::tool_servers::ToolServers::names);
    let socket = session.dir.join("cli.sock");
    let listener = UnixListener::bind(&socket).map_err(|_| unavailable())?;
    // The bind went through the path: the listener must be bound at the
    // socket below our open folder, or this attempt is interfered with.
    verify_bound(&session.dir_fd, &session.dir, "cli.sock", &listener)
        .map_err(|_| unavailable())?;
    // By handle; `fchmod` on a socket silently changes nothing.
    rustix::fs::chmodat(
        &session.dir_fd,
        "cli.sock",
        rustix::fs::Mode::from_bits_truncate(0o600),
        rustix::fs::AtFlags::empty(),
    )
    .map_err(|_| unavailable())?;
    listener.set_nonblocking(true).map_err(|_| unavailable())?;
    // The helper's way back: it proves it was started by this server by
    // presenting its nonce from the process id the server spawned. Never
    // mounted into the sandbox; the guest cannot reach it.
    let callback = session.dir.join("cb.sock");
    let callback_listener = UnixListener::bind(&callback).map_err(|_| unavailable())?;
    verify_bound(&session.dir_fd, &session.dir, "cb.sock", &callback_listener)
        .map_err(|_| unavailable())?;
    rustix::fs::chmodat(
        &session.dir_fd,
        "cb.sock",
        rustix::fs::Mode::from_bits_truncate(0o600),
        rustix::fs::AtFlags::empty(),
    )
    .map_err(|_| unavailable())?;
    callback_listener
        .set_nonblocking(true)
        .map_err(|_| unavailable())?;
    // A retry must reach serve_until's running-request guard before the
    // first call finishes. Both hops used to queue it behind that call.
    // Keep a fixed pair of acceptors on each nonblocking listener.
    for _ in 0..2 {
        let requests = listener.try_clone().map_err(|_| unavailable())?;
        let stop = stopped.try_clone().map_err(|_| unavailable())?;
        let owner = Arc::downgrade(&session);
        std::thread::Builder::new()
            .name("worker-task-cli".into())
            .spawn(move || serve(requests, stop, owner, handle))
            .map_err(|_| unavailable())?;
        let callbacks = callback_listener.try_clone().map_err(|_| unavailable())?;
        let stop = stopped.try_clone().map_err(|_| unavailable())?;
        let owner = Arc::downgrade(&session);
        std::thread::Builder::new()
            .name("worker-task-callback".into())
            .spawn(move || serve(callbacks, stop, owner, callback_response))
            .map_err(|_| unavailable())?;
    }
    // The closure captures `bound` whole (a value with a `Drop` is never
    // captured by field): dropping the mount drops the close, which takes
    // the folder while the session it points at — and the owner lock —
    // is still held, even if a server thread still answers on it.
    let bound = MountClose { session };
    Ok(WorkerCliMount {
        tool_servers,
        socket,
        executable: mount_executable.to_path_buf(),
        bind_tree: Box::new(move |tree, namespace| {
            let session = &bound.session;
            tree.scope == session.scope && session.pid_namespace.set(namespace).is_ok()
        }),
    })
}

/// The listener is bound at the socket below our open folder: its own
/// bound address names that path, and the entry there is a socket owned
/// by this user. (A stat cannot tie them: a socket path's device and
/// inode are not the socket's.)
fn verify_bound(
    dir_fd: &OwnedFd,
    dir_path: &Path,
    name: &str,
    listener: &UnixListener,
) -> std::io::Result<()> {
    let address = listener.local_addr()?;
    let bound = address
        .as_pathname()
        .ok_or_else(|| std::io::Error::from(io::ErrorKind::NotFound))?;
    if bound != dir_path.join(name) {
        return Err(std::io::Error::from(io::ErrorKind::NotFound));
    }
    let entry = rustix::fs::statat(dir_fd, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)?;
    if rustix::fs::FileType::from_raw_mode(entry.st_mode).is_socket()
        && entry.st_uid == rustix::process::geteuid().as_raw()
    {
        return Ok(());
    }
    Err(std::io::Error::from(io::ErrorKind::NotFound))
}

fn serve(
    listener: UnixListener,
    stopped: UnixStream,
    session: Weak<Session>,
    handle: fn(&mut UnixStream, &Session, Instant) -> Option<Vec<u8>>,
) {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let mut fds = [
        PollFd::new(&stopped, PollFlags::IN),
        PollFd::new(&listener, PollFlags::IN),
    ];
    let timeout = Timespec {
        tv_sec: 60,
        tv_nsec: 0,
    };
    while session.strong_count() != 0 {
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => continue,
            Ok(_) if fds[0].revents().is_empty() && fds[1].revents().contains(PollFlags::IN) => {}
            _ => return,
        }
        match listener.accept() {
            Ok((mut socket, _)) => {
                let Some(owner) = session.upgrade() else {
                    return;
                };
                let deadline = Instant::now() + wire::TIMEOUT;
                let response = handle(&mut socket, &owner, deadline).unwrap_or_default();
                let _ = wire::write(&mut socket, &response, deadline);
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(_) => return,
        }
    }
}

fn handle(socket: &mut UnixStream, session: &Session, deadline: Instant) -> Option<Vec<u8>> {
    let namespace = session.pid_namespace.get()?;
    let (pid, pidfd) = peer(socket)?;
    let frame = wire::read(
        socket,
        wire::MAX_REQUEST,
        deadline.min(Instant::now() + Duration::from_secs(2)),
    )
    .ok()?;
    let args: Vec<String> = if frame.first() == Some(&b'{') {
        let obj: serde_json::Value = serde_json::from_slice(&frame).ok()?;
        serde_json::from_value(obj.get("args")?.clone()).ok()?
    } else {
        serde_json::from_slice(&frame).ok()?
    };
    let is_integrate = args.first().map(String::as_str) == Some("review")
        && args.get(1).map(String::as_str) == Some("integrate");
    let valid_for_role = if session.role == "integrator" {
        is_integrate && wire::valid_integrator_request(&args)
    } else {
        !is_integrate && wire::valid_request_with_optional_positional(&args)
    };
    // Every refusal here is the host's, with an audit line on the seat
    // the server recorded: a malformed shape (a missing or empty actor
    // value lands here), or a peer outside the turn's own namespace.
    let scope_of = || crate::worker_serve::WorkerScope {
        root: session.scope.data_dir_identity.clone(),
        project: session.scope.project_id.clone().unwrap_or_default(),
        agent: session.agent.clone(),
        role: session.role.clone(),
        task: session.task.clone(),
        turn: session.turn.clone(),
    };
    if !valid_for_role {
        let command = crate::channel_permission::command_of(&args).unwrap_or("unknown");
        crate::worker_serve::audit_channel_refusal(
            &scope_of(),
            command,
            "malformed_request",
            &crate::worker_serve::claimed_identity(&args),
        );
        return Some(wire::request_refusal(&args).into_bytes());
    }
    if !pid_matches(&pidfd, pid) || !namespace.contains(pid) || !pid_matches(&pidfd, pid) {
        let command = crate::channel_permission::command_of(&args).unwrap_or("unknown");
        crate::worker_serve::audit_channel_refusal(&scope_of(), command, "foreign_peer", "");
        return None;
    }
    // Tool messages stay in this process: the servers live as long as the
    // turn does.
    if args[0] == "tool-server" {
        if crate::channel_permission::permit(
            &session.role,
            "tool-server call",
            &session.agent,
            &args,
        )
        .is_none()
        {
            crate::worker_serve::audit_channel_refusal(
                &scope_of(),
                "tool-server call",
                "role_not_permitted",
                "",
            );
            return None;
        }
        return Some(match session.tool_servers.as_ref() {
            Some(servers) => servers.handle(&args[1], &args[2]),
            None => super::tool_servers::ToolServers::refuse_without_servers(&args[2]),
        });
    }
    if wire::is_reply(&args) {
        let (ok, bytes) = crate::worker_serve::serve_until(deadline, &scope_of(), &args, None);
        let mut reply = Vec::with_capacity(bytes.len() + 1);
        reply.push(if ok {
            wire::CALLBACK_OK
        } else {
            wire::CALLBACK_REFUSED
        });
        reply.extend(bytes);
        return Some(reply);
    }
    // These answer a refusal with its reason, behind one byte for the exit.
    let framed = is_integrate
        || wire::is_turn_command(&args)
        || args.get(1).map(String::as_str) == Some("precheck");
    let cleanup = Duration::from_secs(2);
    let timeout = deadline
        .checked_duration_since(Instant::now())?
        .checked_sub(cleanup + Duration::from_millis(100))?;
    // The helper proves it was started here: a fresh nonce on its stdin
    // (no process listing shows it) plus the callback socket in its
    // environment. The server runs the admitted request itself for the
    // recorded scope; the helper's own words attribute nothing, and its
    // spawn environment carries no identity for any route.
    let nonce = wire::mint_nonce();
    let mut stdin = Vec::new();
    wire::write_frame(&mut stdin, nonce.as_bytes()).ok()?;
    session.spawns.lock().ok()?.insert(
        nonce.clone(),
        PendingSpawn {
            pid: None,
            scope: WorkerScope {
                root: session.scope.data_dir_identity.clone(),
                project: session.scope.project_id.clone()?,
                agent: session.agent.clone(),
                role: session.role.clone(),
                task: session.task.clone(),
                turn: session.turn.clone(),
            },
            args,
            frame,
            deadline,
        },
    );
    let callback = session.dir.join("cb.sock");
    let env = std::collections::BTreeMap::from([
        ("PATH".into(), "/usr/bin:/bin".into()),
        (
            wire::CALLBACK_ENV.into(),
            callback.to_string_lossy().into_owned(),
        ),
    ]);
    let child = spawn_bounded(BoundedSpec {
        program: session.executable.clone(),
        args: vec![
            wire::HOST_FLAG.into(),
            session.scope.data_dir_identity.clone(),
            session.scope.project_id.clone()?,
            session.agent.clone(),
            session.role.clone(),
            session.task.clone(),
        ],
        env,
        cwd: session.scope.data_dir_identity.clone().into(),
        stdin: BoundedStdin::Bytes(stdin),
        timeout,
        cleanup,
        max_output: wire::MAX_RESPONSE,
        stdout_cap: wire::MAX_RESPONSE,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    let child = match child {
        Ok(child) => child,
        Err(_) => {
            session.spawns.lock().ok()?.remove(&nonce);
            session.spawn_changed.notify_all();
            return None;
        }
    };
    if let Some(mut table) = session.spawns.lock().ok()
        && let Some(pending) = table.get_mut(&nonce)
    {
        pending.pid = child.id();
        session.spawn_changed.notify_all();
    }
    let result = child.wait();
    session.spawns.lock().ok()?.remove(&nonce);
    session.spawn_changed.notify_all();
    // A request that ran out of time says so on every route.
    if result.stdout.starts_with(crate::worker_serve::LATE_PREFIX) {
        return Some(result.stdout);
    }
    if result.timed_out || result.output_overflow || result.cleanup != BoundedCleanup::VerifiedDead
    {
        return None;
    }
    if framed {
        let exit = u8::try_from(result.exit_code().unwrap_or(1)).unwrap_or(1);
        let mut framed = Vec::with_capacity(1 + result.stdout.len());
        framed.push(exit);
        framed.extend(result.stdout);
        return (exit == 0 || framed.len() > 1).then_some(framed);
    }
    (result.exit_code() == Some(0) || result.stdout.starts_with(wire::REFUSED_PREFIX))
        .then_some(result.stdout)
}

/// How long before its deadline a request stops being served: the helper is
/// killed about two seconds before the deadline, and the serving side answers
/// first.
const SERVE_MARGIN: Duration = Duration::from_secs(10);

fn callback_response(
    socket: &mut UnixStream,
    session: &Session,
    deadline: Instant,
) -> Option<Vec<u8>> {
    Some(handle_callback(socket, session, deadline).unwrap_or_else(|| vec![wire::CALLBACK_REFUSED]))
}

/// Runs the recorded request for a helper that proves its spawn: the nonce
/// the server minted for it, presented from the process id the server
/// spawned. Anything else learns nothing and runs nothing. A wrong process
/// id does not consume the nonce, so a probe cannot deny the helper.
fn handle_callback(
    socket: &mut UnixStream,
    session: &Session,
    deadline: Instant,
) -> Option<Vec<u8>> {
    let (pid, _) = peer(socket)?;
    let frame = wire::read(
        socket,
        256,
        deadline.min(Instant::now() + Duration::from_secs(10)),
    )
    .ok()?;
    let nonce = String::from_utf8(frame).ok()?;
    if nonce.len() != wire::NONCE_BYTES * 2 {
        return None;
    }
    // The helper may connect before the spawner records its process id;
    // that window is one lock past the spawn.
    let admitted = {
        let table = session.spawns.lock().ok()?;
        let end = deadline.min(table.get(&nonce)?.deadline);
        let budget = Duration::from_secs(5).min(end.saturating_duration_since(Instant::now()));
        let (mut table, _) = session
            .spawn_changed
            .wait_timeout_while(table, budget, |table| {
                table
                    .get(&nonce)
                    .is_some_and(|pending| pending.pid.is_none())
            })
            .ok()?;
        if table.get(&nonce)?.pid != Some(pid) {
            return None;
        }
        table.remove(&nonce)?
    };
    // Every route runs here for the recorded scope: who the caller is
    // comes from this connection's recorded launch, never from words a
    // caller sends. The routes that carry the caller's input take it from
    // the recorded guest frame.
    let input = callback_input(&admitted.frame);
    let end = admitted.deadline.checked_sub(SERVE_MARGIN)?;
    let (ran, bytes) =
        crate::worker_serve::serve_until(end, &admitted.scope, &admitted.args, input);
    let mut reply = Vec::with_capacity(bytes.len() + 1);
    reply.push(if ran {
        wire::CALLBACK_OK
    } else {
        wire::CALLBACK_REFUSED
    });
    reply.extend(bytes);
    Some(reply)
}

/// The recorded frame's caller input, if it carries any: a guest frame is
/// either a bare argument list or an object holding the words plus the
/// input under `stdin`.
fn callback_input(frame: &[u8]) -> Option<Vec<u8>> {
    if frame.first() != Some(&b'{') {
        return None;
    }
    let object: serde_json::Value = serde_json::from_slice(frame).ok()?;
    object
        .get("stdin")
        .and_then(serde_json::Value::as_str)
        .map(|input| input.as_bytes().to_vec())
}

pub(super) fn peer(socket: &UnixStream) -> Option<(u32, OwnedFd)> {
    let credentials = rustix::net::sockopt::socket_peercred(socket).ok()?;
    if credentials.uid != rustix::process::geteuid() {
        return None;
    }
    let pid = u32::try_from(credentials.pid.as_raw_nonzero().get()).ok()?;
    let fd = wefton_process::linux_peer::peer_pidfd(socket)?;
    pid_matches(&fd, pid).then_some((pid, fd))
}

pub(super) fn pid_matches(fd: &OwnedFd, pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/self/fdinfo/{}", fd.as_raw_fd())).is_ok_and(|info| {
        info.lines()
            .find_map(|line| line.strip_prefix("Pid:")?.trim().parse::<u32>().ok())
            == Some(pid)
    })
}

#[cfg(test)]
mod reap_tests {
    use super::*;
    use std::os::unix::fs::DirBuilderExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn scratch_parent() -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let parent = std::env::temp_dir().join(format!("wefton-reap-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&parent);
        std::fs::create_dir(&parent).unwrap();
        parent
    }

    fn broker_dir(parent: &Path, hex: &str) -> PathBuf {
        let dir = parent.join(format!("broker_{hex}"));
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        dir
    }

    /// Two socket files with nobody listening, as a killed turn leaves them.
    fn dead_pair(dir: &Path) {
        for name in ["cli.sock", "cb.sock"] {
            drop(UnixListener::bind(dir.join(name)).unwrap());
        }
    }

    /// The owner lock file, present but free, as a killed owner leaves it.
    fn free_lock(dir: &Path) {
        std::fs::write(dir.join(OWNER_LOCK), b"r3").unwrap();
    }

    /// The owner lock file, locked and held: the returned file is the
    /// living owner. Dropping it frees the lock, as a kill would.
    fn held_lock(dir: &Path) -> std::fs::File {
        let lock = std::fs::File::create(dir.join(OWNER_LOCK)).unwrap();
        rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive).unwrap();
        lock
    }

    /// Move a folder's mtime back, as an old form left long ago.
    #[allow(unsafe_code)]
    fn set_mtime_ago(path: &Path, secs_ago: u64) {
        use std::os::unix::ffi::OsStrExt;
        let when = std::time::SystemTime::now() - Duration::from_secs(secs_ago);
        let since = when.duration_since(std::time::UNIX_EPOCH).unwrap();
        let stamp = libc::timespec {
            tv_sec: since.as_secs() as libc::time_t,
            tv_nsec: since.subsec_nanos() as libc::c_long,
        };
        let stamps = [stamp, stamp];
        let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: a valid path and two valid stamps; the folder is the
        // test's own scratch.
        let rc = unsafe { libc::utimensat(libc::AT_FDCWD, path.as_ptr(), stamps.as_ptr(), 0) };
        assert_eq!(rc, 0);
    }

    #[test]
    fn reap_takes_only_exact_new_shape() {
        let parent = scratch_parent();
        // A killed turn: the pair plus a free lock. No age is asked: the
        // lock alone says the owner is dead.
        let stale = broker_dir(&parent, "00000000000000000000000000000001");
        dead_pair(&stale);
        free_lock(&stale);
        // Killed between the lock and the binds: the lock, no sockets.
        let early = broker_dir(&parent, "00000000000000000000000000000008");
        free_lock(&early);
        // A living turn: the pair, one listener held, the lock held.
        let live = broker_dir(&parent, "00000000000000000000000000000002");
        let _live_cli = UnixListener::bind(live.join("cli.sock")).unwrap();
        drop(UnixListener::bind(live.join("cb.sock")).unwrap());
        let _live_lock = held_lock(&live);
        // A busy lock keeps the folder even with dead sockets (a stopped
        // runner that drains nothing still owns its folder).
        let stopped = broker_dir(&parent, "00000000000000000000000000000009");
        dead_pair(&stopped);
        let _stopped_lock = held_lock(&stopped);
        // Wrong names, wrong entries, wrong kinds, wrong mode.
        let odd_name = parent.join("broker_nothex");
        std::fs::create_dir(&odd_name).unwrap();
        let upper = broker_dir(&parent, "0000000000000000000000000000000A");
        dead_pair(&upper);
        free_lock(&upper);
        let extra = broker_dir(&parent, "00000000000000000000000000000003");
        dead_pair(&extra);
        free_lock(&extra);
        std::fs::write(extra.join("third"), b"x").unwrap();
        let plain = broker_dir(&parent, "00000000000000000000000000000004");
        std::fs::write(plain.join("cli.sock"), b"not a socket").unwrap();
        std::fs::write(plain.join("cb.sock"), b"not a socket").unwrap();
        free_lock(&plain);
        let wide = parent.join("broker_00000000000000000000000000000005");
        std::fs::DirBuilder::new()
            .mode(0o755)
            .create(&wide)
            .unwrap();
        dead_pair(&wide);
        free_lock(&wide);
        // A link in the lock's place is foreign, never followed.
        let linked = broker_dir(&parent, "0000000000000000000000000000000b");
        dead_pair(&linked);
        std::os::unix::fs::symlink("cb.sock", linked.join(OWNER_LOCK)).unwrap();

        let reaped = reap_stale_broker_dirs_in(&parent, 32, Duration::ZERO);
        assert_eq!(reaped, 2);
        for gone in [&stale, &early] {
            assert!(!gone.exists(), "gone: {}", gone.display());
        }
        for kept in [
            &live, &stopped, &odd_name, &upper, &extra, &plain, &wide, &linked,
        ] {
            assert!(kept.exists(), "kept: {}", kept.display());
        }
        let _ = std::fs::remove_dir_all(&parent);
    }

    /// Lasting form of the review's `rvq_tool_server_copy_of_a_killed_runner_is_reaped`.
    #[test]
    fn tool_server_copy_of_a_killed_runner_is_reaped() {
        let parent = scratch_parent();
        // The new form: a program copy plus a free lock goes at once.
        let copy = broker_dir(&parent, "00000000000000000000000000000021");
        std::fs::write(copy.join("program"), b"tool").unwrap();
        free_lock(&copy);
        // A live server's copy: the lock is held.
        let running = broker_dir(&parent, "00000000000000000000000000000022");
        std::fs::write(running.join("program"), b"tool").unwrap();
        let _running_lock = held_lock(&running);
        // The old form: a day-old lone program with nobody holding it.
        let old = broker_dir(&parent, "00000000000000000000000000000023");
        std::fs::write(old.join("program"), b"tool").unwrap();
        set_mtime_ago(&old, 25 * 3600);
        // A fresh old form waits out the longest turn.
        let fresh = broker_dir(&parent, "00000000000000000000000000000024");
        std::fs::write(fresh.join("program"), b"tool").unwrap();
        // A day-old copy one of ours still holds open (the open file
        // below): left, whatever the age.
        let open = broker_dir(&parent, "00000000000000000000000000000025");
        std::fs::write(open.join("program"), b"tool").unwrap();
        let _held = std::fs::File::open(open.join("program")).unwrap();
        set_mtime_ago(&open, 25 * 3600);

        let reaped = reap_stale_broker_dirs_in(&parent, 32, Duration::ZERO);
        assert_eq!(reaped, 2);
        assert!(!copy.exists(), "the killed copy goes");
        assert!(!old.exists(), "the day-old copy goes");
        for kept in [&running, &fresh, &open] {
            assert!(kept.exists(), "kept: {}", kept.display());
        }
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn legacy_pair_needs_age_and_no_open_hands() {
        let parent = scratch_parent();
        // A day-old dead pair with nobody holding it: the old form goes.
        let old = broker_dir(&parent, "00000000000000000000000000000031");
        dead_pair(&old);
        set_mtime_ago(&old, 25 * 3600);
        // A fresh old form is left, whatever it holds.
        let fresh = broker_dir(&parent, "00000000000000000000000000000032");
        dead_pair(&fresh);
        // A day-old pair one of ours still listens on: left.
        let held = broker_dir(&parent, "00000000000000000000000000000033");
        let _held_cli = UnixListener::bind(held.join("cli.sock")).unwrap();
        drop(UnixListener::bind(held.join("cb.sock")).unwrap());
        set_mtime_ago(&held, 25 * 3600);
        // A day-old half-made folder of the old form goes too.
        let empty = broker_dir(&parent, "00000000000000000000000000000034");
        set_mtime_ago(&empty, 25 * 3600);

        let reaped = reap_stale_broker_dirs_in(&parent, 32, Duration::ZERO);
        assert_eq!(reaped, 2);
        assert!(!old.exists(), "the day-old pair goes");
        assert!(!empty.exists(), "the day-old empty folder goes");
        for kept in [&fresh, &held] {
            assert!(kept.exists(), "kept: {}", kept.display());
        }
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn reap_respects_bound() {
        let parent = scratch_parent();
        for n in 0..40u32 {
            let dir = broker_dir(&parent, &format!("{n:032x}"));
            dead_pair(&dir);
            free_lock(&dir);
        }
        assert_eq!(reap_stale_broker_dirs_in(&parent, 0, Duration::ZERO), 0);
        assert_eq!(reap_stale_broker_dirs_in(&parent, 32, Duration::ZERO), 32);
        // The rest waits for later rounds.
        assert_eq!(reap_stale_broker_dirs_in(&parent, 32, Duration::ZERO), 8);
        let _ = std::fs::remove_dir_all(&parent);
    }

    /// The maintenance dry run counts what a real pass would take and
    /// changes nothing.
    #[test]
    fn dry_count_changes_nothing() {
        let parent = scratch_parent();
        let stale = broker_dir(&parent, "00000000000000000000000000000061");
        dead_pair(&stale);
        free_lock(&stale);
        let live = broker_dir(&parent, "00000000000000000000000000000062");
        dead_pair(&live);
        let _live_lock = held_lock(&live);
        assert_eq!(count_stale_broker_dirs_in(&parent, 32, Duration::ZERO), 1);
        assert!(stale.exists(), "a count takes nothing");
        assert!(live.exists(), "a count keeps the live one");
        assert_eq!(reap_stale_broker_dirs_in(&parent, 32, Duration::ZERO), 1);
        assert!(!stale.exists(), "the real pass takes it");
        let _ = std::fs::remove_dir_all(&parent);
    }

    /// One start with 900 dead folders stays under 100 ms and takes one
    /// round; the rest waits for later rounds.
    #[test]
    fn nine_hundred_dead_folders_stay_under_100ms() {
        let parent = scratch_parent();
        for n in 0..900u32 {
            let dir = broker_dir(&parent, &format!("a{n:031x}"));
            dead_pair(&dir);
            free_lock(&dir);
        }
        let start = Instant::now();
        let reaped = reap_stale_broker_dirs_in(&parent, 32, Duration::ZERO);
        let elapsed = start.elapsed();
        assert_eq!(reaped, 32);
        assert!(
            elapsed < Duration::from_millis(100),
            "one round over 900 dead folders took {elapsed:?}"
        );
        assert_eq!(reap_stale_broker_dirs_in(&parent, 32, Duration::ZERO), 32);
        let _ = std::fs::remove_dir_all(&parent);
    }

    /// The r2 fix, lasting: between the mkdir and the session the guard
    /// owns the fresh folder, so a refused launch leaves nothing.
    #[test]
    fn fresh_dir_guard_takes_a_refused_folder() {
        use rustix::fs::{Mode, OFlags};
        let parent = scratch_parent();
        let fd = rustix::fs::open(
            &parent,
            OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();
        let name = "broker_00000000000000000000000000000041";
        rustix::fs::mkdirat(&fd, name, Mode::from_bits_truncate(0o700)).unwrap();
        std::fs::write(parent.join(name).join(OWNER_LOCK), b"r3").unwrap();
        drop(FreshDirGuard::armed(&fd, name));
        assert!(!parent.join(name).exists(), "an armed guard takes it away");
        rustix::fs::mkdirat(&fd, name, Mode::from_bits_truncate(0o700)).unwrap();
        FreshDirGuard::armed(&fd, name).disarm();
        assert!(parent.join(name).exists(), "a disarmed guard keeps it");
        let _ = std::fs::remove_dir_all(&parent);
    }

    /// A parent that would push the socket path past the Unix length falls
    /// back to `/tmp`.
    #[test]
    fn socket_path_past_the_limit_falls_back() {
        let name = "broker_00000000000000000000000000000051";
        assert!(socket_fits(Path::new("/tmp"), name));
        let long = Path::new("/run/user/1000").join("d".repeat(200));
        assert!(!socket_fits(&long, name));
    }
}
