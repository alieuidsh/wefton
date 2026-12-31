//! The turn's browser worker belongs to the TURN, not to one CLI call.
//! Every Linux path that starts an agent (turn, resume, tier 2) starts it
//! below the turn supervisor: the launcher's helper re-enters this
//! executable as the supervisor, which starts the agent as its child and
//! keeps a small door: a Unix socket in the sandbox's own temporary
//! folder (mode 0600), nothing outside the sandbox, no network.
//!
//! The supervisor is turned on, and its turn folder, worker memory budget
//! and worker idle time handed over, as launcher-made ARGUMENTS of the
//! helper (see `wefton_isolation_backends::bwrap_launch::TurnOpts`),
//! never as environment variables: the agent's children can see and set
//! their own environment. The supervisor publishes the door path in the
//! turn's environment for the agent ([`TURN_DOOR_ENV`]); the value is
//! launcher-made (it comes from the helper's argv), so an agent that
//! changes its own `TMPDIR` still finds the door, and the client still
//! checks the door itself (socket, owner, private folder, supervisor
//! peer) before it asks.
//!
//! The first `wefton browser` call of the turn asks through the door; the
//! supervisor starts the worker as ITS child, in its own session, in the
//! same sandbox, user, mounts, network rule, seccomp and limits as the
//! agent: never more. Later calls find the running worker. The two
//! browser requests take no arguments. Desktop startup uses a separate
//! bounded request on the same door, only in a desktop-enabled sandbox.
//! Every connection is checked first: same user
//! and inside this turn's process tree (the supervisor or one of its
//! descendants). A stranger is dropped without a reply and costs nothing:
//! no close, no restart, no budget. Anything else on the door is dropped.
//! At most one worker per turn; a worker that died may be started again,
//! at most [`MAX_RESTARTS`] times in a turn, then the call says so with
//! the reason. Closing the worker is a door request too: the client never
//! ends a process by an id it was told; the supervisor ends its own
//! child.
//!
//! One supervisor owns one turn: it holds an exclusive lock on the turn
//! folder for its whole life, and a second supervisor on the same folder
//! leaves everything alone and says so (its agent still runs, with the
//! page tool off). Signals pass through as they came (INT as INT, TERM
//! as TERM).
//!
//! The agent comes before the browser: when the folder, the door or the
//! serving thread cannot be made, the agent runs all the same, with the
//! exit code, signals, output and descriptors it has without a turn, and
//! `wefton browser` says in one sentence that the page tool is off in
//! this turn, with the reason. The worker ends with the turn on every way
//! a turn can end: the supervisor ends the worker when the agent ends or
//! when the supervisor itself is stopped, and removes the turn folder; a
//! killed supervisor or a killed tree is reclaimed promptly by the turn
//! reaper (a child the supervisor started for that), by the next start,
//! or by the next maintenance sweep — only when the lock is free and no
//! process of that turn lives. Without a door outside a turn the browser
//! behaves as before.

use std::io::{Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use wefton_isolation_backends::bwrap_launch::{
    REAPER_FLAG, SUPERVISOR_FLAG, TURN_DIR_ARG, TURN_DIR_NAME, TURN_DOOR_NAME, TURN_IDLE_ARG,
    TURN_LOCK_NAME, TURN_MEMORY_ARG, TURN_WORKER_PIN_NAME,
};

/// The request that asks the door for the turn's worker, without any
/// argument.
pub const REQUEST_LINE: &str = "wefton-turn-browser-v1";
/// The request that asks the door to end the turn's worker, without any
/// argument. The supervisor ends its own child; the client never ends a
/// process by an id it was told.
pub const CLOSE_LINE: &str = "wefton-turn-browser-close-v1";
/// How many times a dead worker may be started again in one turn.
pub const MAX_RESTARTS: u32 = 5;
/// Set by the supervisor on the AGENT (never by the launcher) when the
/// turn has no door: the one-sentence reason the page tool is off. The
/// browser trusts it only inside a supervised turn (see
/// [`in_supervised_turn`]), so forging or unsetting it changes nothing
/// but the sentence.
pub const BROWSER_OFF_ENV: &str = "WEFTON_TURN_BROWSER_OFF";
/// The worker's memory budget, set by the supervisor on the WORKER only
/// (read by the engine worker; the agent never sees it).
pub const WORKER_MEMORY_ENV: &str = "WEFTON_BROWSER_MEMORY_MB";
/// The worker's idle time, set by the supervisor on the WORKER only.
pub const WORKER_IDLE_ENV: &str = "WEFTON_BROWSER_IDLE_SECS";
/// The work folder, set by the supervisor on the WORKER only: the engine's
/// file policy confines `file:` loads to it. Same value as the engine's
/// own `WORK_FOLDER_ENV`; the two must match.
pub const WORK_FOLDER_ENV: &str = "WEFTON_WORK_FOLDER";
/// The door socket of this turn, set by the supervisor in the turn's
/// environment on the AGENT (never by the launcher, never by the caller).
/// The value is launcher-made — the supervisor builds it from the
/// helper's `--turn-dir` argv — so an agent that legitimately changes its
/// own `TMPDIR` still finds the door. The client uses this value when it
/// is a clean absolute path and falls back to the fixed path otherwise;
/// either way the door itself is still checked (socket, owner, private
/// folder, supervisor peer) before it is asked.
pub const TURN_DOOR_ENV: &str = "WEFTON_TURN_DOOR";
/// Longest door line the supervisor reads before dropping the connection.
const MAX_LINE_BYTES: usize = 256;
/// Longest door reply the client reads before refusing the door.
const MAX_REPLY_BYTES: usize = 4096;
/// How long a door connection may take to say its line.
const DOOR_READ_SECS: u64 = 5;
/// How long a door client waits for the reply (a fresh worker boots).
const DOOR_REPLY_SECS: u64 = 90;
/// How long the supervisor waits for a fresh worker to answer.
const WORKER_READY_SECS: u64 = 30;
/// How many door connections are served at once; the rest are dropped.
/// Above a hundred real callers at once, below thread exhaustion.
const MAX_DOOR_THREADS: usize = 256;
/// The stack of one door connection thread: JSON and a mutex, nothing deep.
const DOOR_THREAD_STACK: usize = 256 * 1024;
/// How many stale entries a start clears from a reused turn folder.
const MAX_CLEAR_ENTRIES: usize = 10_000;
/// How far the parent chain is walked for supervisor/peer checks.
const ANCESTOR_LIMIT: usize = 64;
/// How long the turn reaper waits before its first look at its
/// supervisor: a killed turn's folder stays put for this long (a fast
/// next start owns it instead), then the reaper reclaims it promptly.
const REAPER_GRACE_SECS: u64 = 2;
/// How often the turn reaper looks at its supervisor.
const REAPER_POLL_MILLIS: u64 = 500;

/// The launcher-made turn configuration as the supervisor parsed it from
/// its own argv (see `TurnOpts` on the helper): a turn folder override
/// (tests and the launcher; empty means the fixed path), a worker memory
/// budget in MB and a worker idle time in seconds (zero means the
/// worker's own default).
#[derive(Debug, Clone, Default)]
pub struct SupervisorOpts {
    pub dir: Option<PathBuf>,
    pub memory_mb: u64,
    pub idle_secs: u64,
}

/// Split the supervisor's argv (everything after [`SUPERVISOR_FLAG`]) into
/// its turn options and the agent. Leading `--turn-dir`, `--turn-memory-mb`
/// and `--turn-idle-secs` with their values are options; the first `--`
/// or the first other word starts the agent, so an agent whose own argv
/// starts with flags still works. A value that is missing, empty or not
/// a number is ignored (the fixed default wins); the agent is never lost.
pub fn parse_supervisor_args(
    rest: &[std::ffi::OsString],
) -> (SupervisorOpts, Vec<std::ffi::OsString>) {
    let mut opts = SupervisorOpts::default();
    let mut index = 0;
    while index < rest.len() {
        let word = rest[index].to_string_lossy();
        if word == "--" {
            index += 1;
            break;
        }
        let value = |position: usize| {
            rest.get(position)
                .map(|arg| arg.to_string_lossy().into_owned())
                .filter(|text| !text.is_empty())
        };
        if word == TURN_DIR_ARG {
            if let Some(dir) = value(index + 1) {
                opts.dir = Some(PathBuf::from(dir));
                index += 2;
                continue;
            }
            break;
        }
        if word == TURN_MEMORY_ARG {
            if let Some(number) = value(index + 1) {
                opts.memory_mb = number.parse::<u64>().unwrap_or(0);
                index += 2;
                continue;
            }
            break;
        }
        if word == TURN_IDLE_ARG {
            if let Some(number) = value(index + 1) {
                opts.idle_secs = number.parse::<u64>().unwrap_or(0);
                index += 2;
                continue;
            }
            break;
        }
        break;
    }
    (opts, rest[index..].to_vec())
}

/// The fixed turn folder below one tmp: where the launcher puts the
/// turn when nothing else says otherwise, and where the supervisor puts
/// it when its argv names none. The supervisor never takes this from the
/// turn's environment: it defines the turn, it does not inherit it.
fn turn_dir_fixed() -> PathBuf {
    std::env::temp_dir().join(TURN_DIR_NAME)
}

/// Lexically clean one absolute path (drop `.`, resolve `..`, drop empty
/// parts). A relative path is refused (`None`): the door is never found
/// through one, and a door answer that is not absolute is outside the turn.
fn clean_abs_path(path: &std::path::Path) -> Option<PathBuf> {
    use std::path::Component;
    if !path.is_absolute() {
        return None;
    }
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Prefix(_) | Component::RootDir => clean.push(part.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            Component::Normal(word) => clean.push(word),
        }
    }
    Some(clean)
}

/// The supervisor-set door path from the turn's environment (see
/// [`TURN_DOOR_ENV`]), cleaned, or `None` when unset, empty, or not an
/// absolute path. An invalid value falls back to the fixed path, exactly
/// like an unset one; the door itself is still checked before it is asked.
fn door_env_path() -> Option<PathBuf> {
    let value = std::env::var_os(TURN_DOOR_ENV)?;
    if value.is_empty() {
        return None;
    }
    clean_abs_path(std::path::Path::new(&value))
}

/// The turn's folder: the parent of the door the supervisor set in the
/// turn's environment, or the fixed path when the turn sets none. Every
/// file of the turn's browser (door, debugging socket, session, reason,
/// log) lives below it and ends with the turn.
pub fn turn_dir() -> PathBuf {
    if let Some(door) = door_env_path()
        && let Some(parent) = door.parent()
    {
        return parent.to_path_buf();
    }
    turn_dir_fixed()
}

/// The door socket of this turn: the supervisor-set value from the
/// turn's environment, or the fixed path when the turn sets none.
pub fn door_path() -> PathBuf {
    if let Some(door) = door_env_path() {
        return door;
    }
    turn_dir_fixed().join(TURN_DOOR_NAME)
}

/// The door socket inside one (supervisor-side) turn folder.
pub fn door_path_in(turndir: &std::path::Path) -> PathBuf {
    turndir.join(TURN_DOOR_NAME)
}

/// The debugging socket of this turn's worker. It lives in the turn
/// folder, never in the shared socket base: two turns never share it,
/// and nothing of it survives the turn folder.
pub fn turn_sock_path() -> PathBuf {
    turn_dir().join("cdp.sock")
}

/// The debugging socket inside one (supervisor-side) turn folder.
pub fn turn_sock_path_in(turndir: &std::path::Path) -> PathBuf {
    turndir.join("cdp.sock")
}

/// The door path when it is really the supervisor's door: a socket
/// (never followed through a link), owned by this user, in the turn
/// folder which is a real directory of this user with mode 0700. A
/// regular file, a symlink, junk, or a door owned by somebody else is not
/// a door. The path itself comes from the turn's environment when the
/// supervisor set it there, else from the fixed path (see [`door_path`]).
pub fn checked_door_path() -> Option<PathBuf> {
    checked_door_at(door_path())
}

#[allow(unsafe_code)]
fn checked_door_at(path: PathBuf) -> Option<PathBuf> {
    use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.file_type().is_socket() || meta.uid() != unsafe { libc::getuid() } {
        return None;
    }
    let dir_meta = std::fs::symlink_metadata(path.parent()?).ok()?;
    if !dir_meta.is_dir()
        || dir_meta.file_type().is_symlink()
        || dir_meta.uid() != unsafe { libc::getuid() }
        || dir_meta.mode() & 0o777 != 0o700
    {
        return None;
    }
    Some(path)
}

/// True when this process runs in a turn whose supervisor keeps the door.
pub fn door_present() -> bool {
    checked_door_path().is_some()
}

/// True when the turn folder is exactly the private directory the
/// supervisor keeps: a real directory of this user with mode 0700 under
/// unreplaceable ancestors.
pub fn turn_dirs_ok() -> bool {
    crate::browser_session::ensure_private_dir(&turn_dir()).is_ok()
}

/// One line of the door protocol, without its newline. Only the exact
/// request lines are requests; anything else (rubbish, a prefix, trailing
/// blanks, an argument) is dropped.
pub fn is_request(line: &str) -> bool {
    line == REQUEST_LINE
}

/// One line of the door protocol: only the exact close line ends the
/// worker; anything else is dropped.
pub fn is_close_request(line: &str) -> bool {
    line == CLOSE_LINE
}

/// The credentials of the turn's worker, as the door reports them: its
/// socket (always inside the turn folder) and its token. There is
/// deliberately no process id: the client never ends a process by an id
/// it was told; closing the worker is [`CLOSE_LINE`] on the door, and the
/// supervisor ends its own child.
#[derive(Debug)]
pub struct TurnCreds {
    pub sock: PathBuf,
    pub token: String,
}

/// Why the door gave no worker.
#[derive(Debug, PartialEq, Eq)]
pub enum DoorFailure {
    /// No door to ask (or it dropped the call): run the browser as before.
    NoDoor,
    /// The door answered that there is no worker, or answered wrong: the
    /// caller reports the reason and never silently falls back.
    NoWorker(String),
}

/// This process's parent chain, nearest first, at most [`ANCESTOR_LIMIT`]
/// entries. Only positive numbers are returned; the walk stops at the
/// top, at an unreadable status, or at the limit.
fn ancestors() -> Vec<u32> {
    let mut chain = Vec::new();
    let mut pid = std::process::id();
    for _ in 0..ANCESTOR_LIMIT {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            break;
        };
        let Some(close) = stat.rfind(')') else {
            break;
        };
        let ppid = stat[close + 2..]
            .split_whitespace()
            .nth(1)
            .and_then(|word| word.parse::<u32>().ok())
            .unwrap_or(0);
        if ppid <= 1 {
            break;
        }
        chain.push(ppid);
        pid = ppid;
    }
    chain
}

/// True when one ancestor runs this executable as the turn supervisor:
/// the second word of its command line is [`SUPERVISOR_FLAG`]. This is
/// how a browser call knows it runs inside a supervised turn, whatever
/// its own environment says.
pub fn in_supervised_turn() -> bool {
    for pid in ancestors() {
        let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
            continue;
        };
        let mut words = cmdline.split(|byte| *byte == 0);
        let _exe = words.next();
        if words
            .next()
            .is_some_and(|flag| flag == SUPERVISOR_FLAG.as_bytes())
        {
            return true;
        }
    }
    false
}

/// True when the other end of a door connection may ask: the peer runs
/// as this user and inside this turn's process tree — this supervisor
/// itself or one of its descendants (the agent and whatever it started).
/// Membership is the whole tree, not one recorded number: the peer's
/// parent chain is walked up to this supervisor. A stranger (a seatmate,
/// a sibling, an escaped child of another turn) is dropped without a
/// reply and costs nothing: no close, no restart, no budget. The walk
/// reads `/proc` only, and only up to [`ANCESTOR_LIMIT`] entries.
#[allow(unsafe_code)]
fn peer_in_turn(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd as _;
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the fd is this stream's own, the buffer is a real ucred.
    let got = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast::<libc::c_void>(),
            &raw mut length,
        )
    };
    if got != 0 {
        return false;
    }
    if cred.uid != unsafe { libc::getuid() } {
        return false;
    }
    let peer = cred.pid as u32;
    if peer <= 1 {
        return false;
    }
    let here = std::process::id();
    if peer == here {
        return true;
    }
    let mut pid = peer;
    for _ in 0..ANCESTOR_LIMIT {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return false;
        };
        let Some(close) = stat.rfind(')') else {
            return false;
        };
        let ppid = stat[close + 2..]
            .split_whitespace()
            .nth(1)
            .and_then(|word| word.parse::<u32>().ok())
            .unwrap_or(0);
        if ppid == here {
            return true;
        }
        if ppid <= 1 {
            return false;
        }
        pid = ppid;
    }
    false
}

/// True when the other end of a door connection is the supervisor: the
/// peer runs as this user and is this process itself (a test that serves
/// its own door) or one of its ancestors (the supervisor above the
/// agent). A seatmate's door, or a rogue listener, is never the
/// supervisor.
#[allow(unsafe_code)]
fn peer_is_supervisor(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd as _;
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the fd is this stream's own, the buffer is a real ucred.
    let got = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast::<libc::c_void>(),
            &raw mut length,
        )
    };
    if got != 0 {
        return false;
    }
    if cred.uid != unsafe { libc::getuid() } {
        return false;
    }
    let peer = cred.pid as u32;
    if peer == std::process::id() {
        return true;
    }
    ancestors().contains(&peer)
}

/// Open the checked door for one request: the fixed path must be the
/// supervisor's door (see [`checked_door_path`]), and the other end must
/// be the supervisor (see [`peer_is_supervisor`]). A caller-chosen path
/// is never opened, a link is never followed, and a stranger behind the
/// door is refused with a reason, never used.
fn open_door(reply_timeout: std::time::Duration) -> Result<UnixStream, DoorFailure> {
    connect_door(checked_door_path(), reply_timeout)
}

fn connect_door(
    path: Option<PathBuf>,
    reply_timeout: std::time::Duration,
) -> Result<UnixStream, DoorFailure> {
    let stream =
        UnixStream::connect(path.ok_or(DoorFailure::NoDoor)?).map_err(|_| DoorFailure::NoDoor)?;
    if !peer_is_supervisor(&stream) {
        return Err(DoorFailure::NoWorker(
            "the turn's browser door is not the supervisor's".to_owned(),
        ));
    }
    stream
        .set_read_timeout(Some(reply_timeout))
        .map_err(|_| DoorFailure::NoDoor)?;
    Ok(stream)
}

/// True when a door read or write ran out of time: [`std::io::ErrorKind::TimedOut`]
/// on some platforms, [`std::io::ErrorKind::WouldBlock`] on Linux (a blocking
/// socket with a timeout reports `EAGAIN` there). Every timed door read and
/// write in this goal uses this helper, so a silent door is always "did not
/// answer in time", never "no door":
/// - the client's reply read ([`DOOR_REPLY_SECS`], [`read_reply`]),
/// - the server's request read ([`DOOR_READ_SECS`], [`serve_connection`]).
///
/// Door writes carry no timeout (one small line that fits the socket buffer),
/// so they cannot time out.
fn is_timeout(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    )
}

/// Read one door reply line. A dropped call (EOF before any byte) is
/// [`DoorFailure::NoDoor`]; a cut answer (bytes, then EOF or a broken
/// connection), an answer that is too long, or a late one is
/// [`DoorFailure::NoWorker`] with a sentence, never a silent fallback to
/// a second worker.
fn read_reply(stream: &mut UnixStream) -> Result<String, DoorFailure> {
    let mut line = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        match stream.read(&mut byte) {
            Ok(0) => {
                if line.is_empty() {
                    return Err(DoorFailure::NoDoor);
                }
                return Err(DoorFailure::NoWorker(
                    "the turn's browser door answer was cut off".to_owned(),
                ));
            }
            Ok(_) => {
                if byte[0] == b'\n' {
                    return Ok(String::from_utf8_lossy(&line).into_owned());
                }
                line.push(byte[0]);
                if line.len() > MAX_REPLY_BYTES {
                    return Err(DoorFailure::NoWorker(
                        "the turn's browser door answered too much".to_owned(),
                    ));
                }
            }
            Err(error) if is_timeout(&error) => {
                return Err(DoorFailure::NoWorker(
                    "the turn's browser door did not answer in time".to_owned(),
                ));
            }
            Err(_) => {
                if line.is_empty() {
                    return Err(DoorFailure::NoDoor);
                }
                return Err(DoorFailure::NoWorker(
                    "the turn's browser door answer was cut off".to_owned(),
                ));
            }
        }
    }
}

/// Ask the turn's door for the browser worker. The supervisor starts the
/// worker when it is not running and answers its socket and token.
/// Without a door, or when the door drops the call, this fails with
/// [`DoorFailure::NoDoor`] and the caller runs the browser as before; a
/// wrong answer (too long, broken, late, a socket outside the turn, a
/// stranger behind the door) and an exhausted restart budget fail with
/// [`DoorFailure::NoWorker`] and the caller reports the reason.
pub fn request_turn_worker() -> Result<TurnCreds, DoorFailure> {
    request_turn_worker_with_timeout(std::time::Duration::from_secs(DOOR_REPLY_SECS))
}

/// The same checked request with a caller's shorter reply budget. The
/// supervisor and the default browser client keep their normal deadlines.
pub fn request_turn_worker_with_timeout(
    reply_timeout: std::time::Duration,
) -> Result<TurnCreds, DoorFailure> {
    let mut stream = open_door(reply_timeout.min(std::time::Duration::from_secs(DOOR_REPLY_SECS)))?;
    stream
        .write_all(format!("{REQUEST_LINE}\n").as_bytes())
        .map_err(|_| DoorFailure::NoDoor)?;
    let line = read_reply(&mut stream)?;
    parse_reply(&line).map_err(DoorFailure::NoWorker)
}

/// Ask the turn's door to end the turn's worker. The supervisor ends its
/// own child; the client never ends a process by an id it was told.
/// Without a door this fails with [`DoorFailure::NoDoor`] (the worker is
/// gone with its supervisor); a wrong answer fails with
/// [`DoorFailure::NoWorker`] and its reason.
pub fn request_turn_close() -> Result<(), DoorFailure> {
    let mut stream = open_door(std::time::Duration::from_secs(DOOR_REPLY_SECS))?;
    stream
        .write_all(format!("{CLOSE_LINE}\n").as_bytes())
        .map_err(|_| DoorFailure::NoDoor)?;
    let line = read_reply(&mut stream)?;
    parse_close_reply(&line).map_err(DoorFailure::NoWorker)
}

/// Parse one door reply line into credentials or the supervisor's reason.
/// The socket is taken only when it is, after resolving, inside the turn
/// folder and a socket the supervisor keeps: a `..` that escapes the turn
/// is refused (a lexical prefix check alone would pass it), a link is
/// never followed, and an existing path must resolve inside the turn and
/// be a socket of this user. Anything outside is a rogue answer and is
/// refused. A process id in the answer is ignored: the client never ends
/// a process by an id it was told.
#[allow(unsafe_code)]
fn parse_reply(line: &str) -> Result<TurnCreds, String> {
    use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
    let reply: serde_json::Value =
        serde_json::from_str(line).map_err(|_| "door answer unreadable".to_owned())?;
    if reply.get("ok").and_then(|value| value.as_bool()) != Some(true) {
        let reason = reply
            .get("reason")
            .and_then(|value| value.as_str())
            .unwrap_or("the turn's browser worker is unavailable");
        return Err(reason.to_owned());
    }
    let sock = reply
        .get("sock")
        .and_then(|value| value.as_str())
        .filter(|sock| !sock.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "door answer names no socket".to_owned())?;
    let outside = "door answer names a socket outside the turn".to_owned();
    let turndir = turn_dir();
    let clean_turn = clean_abs_path(&turndir).unwrap_or(turndir.clone());
    let clean_sock = clean_abs_path(&sock).ok_or_else(|| outside.clone())?;
    if clean_sock == clean_turn || !clean_sock.starts_with(&clean_turn) {
        return Err(outside);
    }
    // An existing path must really be the supervisor's socket: no link,
    // resolved inside the turn, a socket of this user. A path that does
    // not exist yet passes the lexical check above (the worker creates
    // its socket as it boots).
    if let Ok(meta) = std::fs::symlink_metadata(&clean_sock) {
        if meta.file_type().is_symlink() || !meta.file_type().is_socket() {
            return Err("door answer names a path that is not a socket".to_owned());
        }
        if meta.uid() != unsafe { libc::getuid() } {
            return Err("door answer names a socket that is not the turn's".to_owned());
        }
        let resolved = std::fs::canonicalize(&clean_sock).map_err(|_| outside.clone())?;
        let resolved_turn = std::fs::canonicalize(&turndir).map_err(|_| outside.clone())?;
        if resolved == resolved_turn || !resolved.starts_with(&resolved_turn) {
            return Err(outside);
        }
    }
    let token = reply
        .get("token")
        .and_then(|value| value.as_str())
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "door answer names no token".to_owned())?;
    Ok(TurnCreds { sock, token })
}

/// Parse one door close reply: only `{"ok": true}` closes the worker.
fn parse_close_reply(line: &str) -> Result<(), String> {
    let reply: serde_json::Value =
        serde_json::from_str(line).map_err(|_| "door answer unreadable".to_owned())?;
    if reply.get("ok").and_then(|value| value.as_bool()) == Some(true) {
        return Ok(());
    }
    let reason = reply
        .get("reason")
        .and_then(|value| value.as_str())
        .unwrap_or("the turn's browser worker did not close");
    Err(reason.to_owned())
}

/// Why the page tool is off, when it is: inside a supervised turn without
/// a door the browser cannot run, so the call says so in one sentence
/// with the supervisor's reason. Outside a turn, or with a door, this is
/// `None` and the browser runs as usual.
pub fn browser_off_reason() -> Option<String> {
    if door_present() || !in_supervised_turn() {
        return None;
    }
    Some(
        std::env::var(BROWSER_OFF_ENV)
            .ok()
            .filter(|reason| !reason.is_empty())
            .unwrap_or_else(|| "the turn's browser door is unavailable".to_owned()),
    )
}

fn reply_ok(sock: &std::path::Path, token: &str, pid: u32) -> String {
    serde_json::json!({
        "ok": true,
        "sock": sock.to_string_lossy(),
        "token": token,
        "pid": pid,
    })
    .to_string()
}

fn reply_error(reason: &str) -> String {
    serde_json::json!({"ok": false, "reason": reason}).to_string()
}

const DESKTOP_LINE: &str = "wefton-turn-desktop-start-v1";
pub const DESKTOP_FLAG: &str = "--wefton-turn-desktop-start";
const START_BYTES: usize = 64 * 1024;
const VIEW_BYTES: usize = 128 * 1024;
type DesktopReply = Result<serde_json::Value, String>;

/// Read through the sender's half-close, with a total deadline even if
/// the peer sends only one byte at a time.
fn desktop_packet(stream: &mut UnixStream, limit: usize, seconds: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Error, ErrorKind};
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
    let mut data = Vec::new();
    let mut chunk = [0; 4096];
    while data.len() <= limit {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        stream.set_read_timeout(Some(left))?;
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Ok(data);
        }
        data.extend_from_slice(&chunk[..n]);
    }
    Err(Error::from(ErrorKind::InvalidData))
}

/// Only the supervisor starts the display. A lost answer may mean the
/// display already committed, so never replay a start or launch locally.
pub(crate) fn request_desktop(
    app: Option<&str>,
    display: Option<u32>,
) -> Result<serde_json::Value, wefton_foundation::core_error::WeftonError> {
    let unavailable =
        || wefton_desktop::engine_unavailable("no turn supervisor reply; check desktop tree");
    let cwd = std::env::current_dir().map_err(|_| unavailable())?;
    let body = serde_json::to_vec(&(cwd, app, display)).map_err(|_| unavailable())?;
    if body.len() > START_BYTES {
        return Err(wefton_desktop::engine_unavailable(
            "desktop start request exceeds 64 KiB",
        ));
    }
    // Some workers launch commands with a fresh environment. The production
    // launcher always mounts this turn folder, independent of TMPDIR.
    let path = door_env_path().unwrap_or_else(|| {
        let root = PathBuf::from(wefton_isolation_backends::bwrap_launch::TURN_ROOT);
        door_path_in(&root.join(TURN_DIR_NAME))
    });
    let mut stream = connect_door(
        checked_door_at(path),
        std::time::Duration::from_secs(DOOR_REPLY_SECS),
    )
    .map_err(|_| unavailable())?;
    stream
        .set_write_timeout(Some(std::time::Duration::from_secs(DOOR_READ_SECS)))
        .and_then(|()| writeln!(stream, "{DESKTOP_LINE}"))
        .and_then(|()| stream.write_all(&body))
        .and_then(|()| stream.shutdown(std::net::Shutdown::Write))
        .map_err(|_| unavailable())?;
    let bytes =
        desktop_packet(&mut stream, VIEW_BYTES, DOOR_REPLY_SECS).map_err(|_| unavailable())?;
    serde_json::from_slice::<DesktopReply>(&bytes)
        .map_err(|_| unavailable())?
        .map_err(|message| wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IoError,
            message,
            details: Default::default(),
        })
}

/// Re-enter only our own program for the short startup transaction. Its
/// private wait for xauth cannot race the supervisor's waitpid(-1). It
/// replies directly, then the subreaper adopts the display, bus and app.
/// All of them stay in the turn's PID namespace and die with it.
fn start_desktop(mut stream: UnixStream) -> std::io::Result<()> {
    use std::os::fd::OwnedFd;
    use std::process::{Command, Stdio};
    if wefton_desktop::sandbox_roots().is_err() {
        return Ok(());
    }
    let body = desktop_packet(&mut stream, START_BYTES, DOOR_READ_SECS)?;
    let (cwd, app, display): (PathBuf, Option<String>, Option<u32>) =
        serde_json::from_slice(&body)?;
    if !cwd.is_absolute() {
        return Ok(());
    }
    stream.set_write_timeout(Some(std::time::Duration::from_secs(DOOR_READ_SECS)))?;
    let _starter = Command::new("/proc/self/exe")
        .arg(DESKTOP_FLAG)
        .arg(serde_json::to_string(&(app, display))?)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(OwnedFd::from(stream)))
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

// A plain X client may be the first operation of a turn. Use the very
// same re-entry as desktop start, never spawn the server below the client.
fn activate_desktop() -> std::io::Result<()> {
    let (mut request, server) = UnixStream::pair()?;
    request.set_write_timeout(Some(std::time::Duration::from_secs(DOOR_READ_SECS)))?;
    request.write_all(br#"["/",null,null]"#)?;
    request.shutdown(std::net::Shutdown::Write)?;
    start_desktop(server)?;
    desktop_packet(&mut request, VIEW_BYTES, DOOR_REPLY_SECS)?;
    Ok(())
}

/// The supervisor's short-lived starter. Resolve the launch markers here
/// as well, including on a direct invocation of this internal entry.
pub fn desktop_start_main(body: &str) -> std::io::Result<()> {
    let (app, display): (Option<String>, Option<u32>) = serde_json::from_str(body)?;
    let reply: DesktopReply = wefton_desktop::sandbox_roots()
        .and_then(|roots| wefton_desktop::start(&roots, app.as_deref(), display))
        .map_err(|error| {
            format!(
                "{}{}",
                error.message,
                wefton_cli::cli_output::refusal_detail_suffix(&error)
            )
        });
    let mut out = wefton_foundation::redact::RedactingWriter::new(std::io::stdout());
    serde_json::to_writer(&mut out, &reply)?;
    out.flush()
}

/// One worker incarnation the supervisor owns.
struct Worker {
    pid: u32,
    token: String,
}

/// What the supervisor remembers for the turn: the running worker, how
/// many times a dead one was started again after a crash, and why the
/// last one died. A close and an idle end are no crash: they never count
/// toward the restart budget, and an explicit close resets it.
struct TurnState {
    worker: Option<Worker>,
    starts: u32,
    last_cause: String,
    /// The last end was clean (close or idle time): the next start does
    /// not count. Consumed by the start.
    clean_end: bool,
    /// A worker start is running without the lock: another call waits for
    /// it instead of starting a second one.
    starting: bool,
    /// A close arrived while a start was running: the start ends what it
    /// produced instead of installing it, so close leaves no worker.
    close_requested: bool,
}

impl TurnState {
    fn fresh() -> Self {
        TurnState {
            worker: None,
            starts: 0,
            last_cause: "no worker started yet".to_owned(),
            clean_end: false,
            starting: false,
            close_requested: false,
        }
    }
}

/// Where the worker writes why it ended itself (`idle`, `memory N`).
fn worker_reason_path(turndir: &std::path::Path) -> std::path::PathBuf {
    crate::browser_session::control_dir(turndir, crate::browser_session::SANDBOX_SPACE)
        .join("ended")
}

/// True when the last worker ended itself after the idle time: its reason
/// file says `idle`. Anything else (missing, memory, a crash) is no
/// clean end. The file is cleared on every start, so whatever it says is
/// from the incarnation that just died.
fn worker_end_clean(turndir: &std::path::Path) -> bool {
    std::fs::read_to_string(worker_reason_path(turndir))
        .map(|text| text.trim() == "idle")
        .unwrap_or(false)
}

/// Whether one process id names a live process. Only a number above 1 is
/// ever asked; 0, 1 and recycled numbers never count as the worker.
fn pid_live(pid: u32) -> bool {
    if pid <= 1 {
        return false;
    }
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

/// Reap one child without waiting: the process id it reports when that
/// child ended, or `None` when it still runs or is not ours.
#[allow(unsafe_code)]
fn reap_child(pid: u32) -> Option<i32> {
    if pid <= 1 {
        return Some(-1);
    }
    let mut status = 0_i32;
    // SAFETY: only the supervisor's own children are reaped, and the
    // number is checked above; a child that is not ours reports an error.
    let outcome = unsafe { libc::waitpid(pid as libc::pid_t, &mut status, libc::WNOHANG) };
    if outcome == pid as libc::pid_t {
        Some(status)
    } else {
        None
    }
}

/// Why one of our children ended, from its wait status.
fn end_cause(status: i32) -> String {
    // Plain integer tests on a status our own waitpid reported.
    if libc::WIFEXITED(status) {
        format!("exit {}", libc::WEXITSTATUS(status))
    } else if libc::WIFSIGNALED(status) {
        format!("signal {}", libc::WTERMSIG(status))
    } else {
        "ended".to_owned()
    }
}

/// Every process of one tree, root first: the root and, by repeated
/// `/proc` walks, every descendant. Only positive numbers are returned;
/// 0, 1 and the caller itself are never listed, so killing the list can
/// never end the wrong process by id.
fn tree_pids(root: u32) -> Vec<u32> {
    if root <= 1 {
        return Vec::new();
    }
    let here = std::process::id();
    let mut children: std::collections::HashMap<u32, Vec<u32>> = Default::default();
    let mut live: Vec<u32> = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return vec![root];
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if pid <= 1 || pid == here {
            continue;
        }
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let Some(close) = stat.rfind(')') else {
            continue;
        };
        let ppid = stat[close + 2..]
            .split_whitespace()
            .nth(1)
            .and_then(|word| word.parse::<u32>().ok())
            .unwrap_or(0);
        live.push(pid);
        children.entry(ppid).or_default().push(pid);
    }
    if !live.contains(&root) {
        return Vec::new();
    }
    let mut tree = vec![root];
    let mut index = 0;
    while index < tree.len() {
        let parent = tree[index];
        index += 1;
        if let Some(more) = children.get(&parent) {
            for child in more {
                if !tree.contains(child) {
                    tree.push(*child);
                }
            }
        }
    }
    tree
}

/// End one of our trees: TERM first, then KILL what stays. Every number
/// killed comes from [`tree_pids`], so only positive numbers of the
/// tree itself are signalled, never 0, 1 or a group.
#[allow(unsafe_code)]
fn end_tree(root: u32) {
    if root <= 1 {
        return;
    }
    for pass in [libc::SIGTERM, libc::SIGKILL] {
        for pid in tree_pids(root) {
            if pid <= 1 || pid == std::process::id() {
                continue;
            }
            // SAFETY: the number is a positive member of our own tree,
            // rechecked here; signalling it can only reach that tree.
            unsafe {
                libc::kill(pid as libc::pid_t, pass);
            }
        }
        if pass == libc::SIGTERM {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while std::time::Instant::now() < deadline && pid_live(root) {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
}

/// Forget the recorded worker when it ended, keeping why. A live worker
/// is untouched; a dead one leaves its cause behind, and an idle end
/// (the reason file says `idle`) marks a clean end that the next start
/// does not count toward the restart budget.
fn note_worker_end(state: &mut TurnState, turndir: &std::path::Path) {
    let Some(worker) = state.worker.take() else {
        return;
    };
    match reap_child(worker.pid) {
        Some(status) if status >= 0 => {
            state.last_cause = format!("worker {}", end_cause(status));
        }
        Some(_) => {
            state.last_cause = "worker gone".to_owned();
        }
        None if pid_live(worker.pid) => {
            state.worker = Some(worker);
            return;
        }
        None => {
            state.last_cause = "worker gone".to_owned();
        }
    }
    if worker_end_clean(turndir) {
        state.last_cause = "ended after the idle time".to_owned();
        state.clean_end = true;
    }
}

/// The supervisor's answer to one door connection from the turn's own
/// tree (strangers are dropped by the accept loop before this runs, so
/// they cost no serving thread and no budget). It starts the worker as
/// its own child when none runs and answers the credentials; a turn that
/// used up its restarts answers the reason instead. A close request ends
/// the supervisor's own worker child. Anything but the two request lines
/// is dropped without a reply.
fn serve_connection(
    stream: UnixStream,
    state: &Arc<Mutex<TurnState>>,
    turndir: &std::path::Path,
    opts: &SupervisorOpts,
) {
    let mut stream = stream;
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(DOOR_READ_SECS)));
    let mut line = Vec::new();
    let mut byte = [0_u8; 1];
    let request = loop {
        match stream.read(&mut byte) {
            Ok(0) => return,
            Ok(_) => {
                if byte[0] == b'\n' {
                    break String::from_utf8_lossy(&line).into_owned();
                }
                line.push(byte[0]);
                if line.len() > MAX_LINE_BYTES {
                    return;
                }
            }
            // A slow caller costs nothing: dropped, whether it ran out of
            // time (see [`is_timeout`]) or broke the connection.
            Err(error) if is_timeout(&error) => return,
            Err(_) => return,
        }
    };
    if request == DESKTOP_LINE {
        let _ = start_desktop(stream);
        return;
    }
    if is_close_request(&request) {
        let reply = close_worker(state);
        let _ = stream.write_all(format!("{reply}\n").as_bytes());
        return;
    }
    if !is_request(&request) {
        return;
    }
    let reply = ensure_worker(state, turndir, opts);
    let _ = stream.write_all(format!("{reply}\n").as_bytes());
}

/// End the turn's worker on a close request: the supervisor ends its own
/// child (TERM, then KILL) and forgets it. An explicit close is a fresh
/// start, not a crash: the crash count resets, so the next open always
/// starts a worker. Idempotent: without a worker it still answers closed.
/// When a start is running, the close is remembered and the start ends
/// what it produced instead of installing it.
fn close_worker(state: &Arc<Mutex<TurnState>>) -> String {
    let mut guarded = state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(worker) = guarded.worker.take() {
        end_tree(worker.pid);
        reap_child(worker.pid);
        guarded.last_cause = "closed by the turn".to_owned();
    }
    guarded.starts = 0;
    guarded.clean_end = true;
    if guarded.starting {
        guarded.close_requested = true;
    }
    serde_json::json!({"ok": true}).to_string()
}

/// Make sure the turn's worker runs and report its credentials, or why
/// there is none. At most one worker per turn; a dead one is started
/// again at most [`MAX_RESTARTS`] times after a crash. The lock is held
/// only for the state itself, never while the worker starts.
fn ensure_worker(
    state: &Arc<Mutex<TurnState>>,
    turndir: &std::path::Path,
    opts: &SupervisorOpts,
) -> String {
    ensure_worker_with(state, turndir, opts, start_worker)
}

/// [`ensure_worker`] with the starter as a function, so tests hold the
/// start open and prove the lock stays free while it runs.
fn ensure_worker_with(
    state: &Arc<Mutex<TurnState>>,
    turndir: &std::path::Path,
    opts: &SupervisorOpts,
    starter: impl FnOnce(&std::path::Path, &SupervisorOpts) -> Result<(u32, String), String>,
) -> String {
    {
        let mut guarded = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        note_worker_end(&mut guarded, turndir);
        if let Some(worker) = &guarded.worker {
            let sock = turn_sock_path_in(turndir);
            return reply_ok(&sock, &worker.token, worker.pid);
        }
        if guarded.starts > MAX_RESTARTS {
            return reply_error(&format!(
                "the turn's browser worker ended {} times; the last worker {}",
                guarded.starts, guarded.last_cause
            ));
        }
        if guarded.starting {
            drop(guarded);
            return wait_for_worker_start(state, turndir);
        }
        guarded.starting = true;
    }
    // The lock is free while the worker starts (up to WORKER_READY_SECS):
    // a stop lands within a round, and a close answers at once.
    let outcome = starter(turndir, opts);
    let mut guarded = state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guarded.starting = false;
    match outcome {
        Ok((pid, token)) => {
            if guarded.close_requested {
                // A close arrived while this start ran: end what it
                // produced without installing it, so close leaves no
                // worker. The close already reset the budget.
                guarded.close_requested = false;
                guarded.last_cause = "closed by the turn".to_owned();
                drop(guarded);
                end_tree(pid);
                reap_child(pid);
                return reply_error(
                    "the turn's browser worker was closed while it started; open a page again",
                );
            }
            if guarded.clean_end {
                guarded.clean_end = false;
            } else {
                guarded.starts += 1;
            }
            guarded.worker = Some(Worker {
                pid,
                token: token.clone(),
            });
            pin_worker(turndir, pid);
            reply_ok(&turn_sock_path_in(turndir), &token, pid)
        }
        Err(reason) => {
            guarded.starts += 1;
            guarded.clean_end = false;
            // A close that arrived during this start is satisfied: nothing
            // was produced, so there is nothing to end.
            guarded.close_requested = false;
            guarded.last_cause = reason.clone();
            reply_error(&format!(
                "the turn's browser worker did not start: {reason}"
            ))
        }
    }
}

/// Wait, without the lock, for a worker start another call runs, then
/// report whatever it produced. Bounded: the start takes at most
/// [`WORKER_READY_SECS`], and this wait a little more. The waiter never
/// starts a second worker and never burns the budget twice: when the
/// start produced no worker, the next call tries again.
fn wait_for_worker_start(state: &Arc<Mutex<TurnState>>, turndir: &std::path::Path) -> String {
    let start = std::time::Instant::now();
    let limit = std::time::Duration::from_secs(WORKER_READY_SECS + 5);
    loop {
        if let Ok(mut guarded) = state.try_lock() {
            note_worker_end(&mut guarded, turndir);
            if let Some(worker) = &guarded.worker {
                let sock = turn_sock_path_in(turndir);
                return reply_ok(&sock, &worker.token, worker.pid);
            }
            if !guarded.starting {
                return reply_error(&format!(
                    "the turn's browser worker did not start: {}",
                    guarded.last_cause
                ));
            }
        }
        if start.elapsed() > limit {
            return reply_error("the turn's browser worker is still starting; open a page again");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// The folder whose files the turn's browser may open: `/work` when the
/// sandbox has one, else this supervisor's own folder (the launcher
/// starts it in the work folder). Falls back to the turn folder itself,
/// which confines file loads to nothing useful but never lets them out.
fn turn_work_folder() -> std::path::PathBuf {
    let work = std::path::Path::new("/work");
    if work.is_dir() {
        return work.to_owned();
    }
    std::env::current_dir().unwrap_or_else(|_| turn_dir())
}

/// Start the worker: this same program in its in-sandbox host mode, as
/// our own child in its own session. Same user, mounts, network rule,
/// seccomp and limits as the agent: the child inherits everything the
/// launcher gave this sandbox — except the environment, which is small
/// and named (none of the agent's leaks in). The worker memory budget,
/// idle time and work folder are the launcher's values, set on the
/// WORKER only; the agent never sees them, so it can neither raise nor
/// lower its own browser's budget.
fn start_worker(turndir: &std::path::Path, opts: &SupervisorOpts) -> Result<(u32, String), String> {
    let exe = std::env::current_exe().map_err(|error| format!("own program: {error}"))?;
    let token = crate::browser_session::new_token().map_err(|error| error.message.clone())?;
    let sock = turn_sock_path_in(turndir);
    let _ = std::fs::remove_file(&sock);
    let control =
        crate::browser_session::control_dir(turndir, crate::browser_session::SANDBOX_SPACE);
    std::fs::create_dir_all(&control).map_err(|error| format!("control folder: {error}"))?;
    // A stale reason from the last incarnation would mislabel this one.
    let _ = std::fs::remove_file(worker_reason_path(turndir));
    let log = std::fs::File::create(control.join("browser-output.log"))
        .map_err(|error| format!("worker log: {error}"))?;
    let mut command = std::process::Command::new(&exe);
    command.env_clear();
    // The sandbox may set proxy and certificate variables the worker needs
    // to reach the network the same way the agent does: keep
    // exactly these five, nothing else of the agent's environment.
    for name in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "NO_PROXY",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .arg("--wefton-browser-in-sandbox")
        .arg(&sock)
        .arg(&token)
        .arg("--")
        .arg(&exe)
        .arg(crate::browser_embedded::ENGINE_FLAG)
        .env("PATH", "/usr/bin:/bin")
        .env("OBSCURA_ALLOW_PRIVATE_NETWORK", "1")
        .env(
            crate::browser_embedded::REASON_ENV,
            worker_reason_path(turndir),
        )
        .env(WORK_FOLDER_ENV, turn_work_folder())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(log);
    // The launcher's budget and idle time, on the worker only. Zero
    // means the worker's own default (the launcher passes the real
    // values; a hand-started supervisor passes none).
    if opts.memory_mb > 0 {
        command.env(WORKER_MEMORY_ENV, opts.memory_mb.to_string());
    }
    if opts.idle_secs > 0 {
        command.env(WORKER_IDLE_ENV, opts.idle_secs.to_string());
    }
    #[allow(unsafe_code)]
    unsafe {
        use std::os::unix::process::CommandExt as _;
        command.pre_exec(|| {
            // A session of its own: a CLI call ending its own group or
            // session never reaches this worker. The child after fork is
            // never a group leader, so this cannot fail that way.
            // SAFETY: only the child runs this, before it becomes the worker.
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command
        .spawn()
        .map_err(|error| format!("worker spawn: {error}"))?;
    let pid = child.id();
    std::mem::forget(child);
    // Wait until the worker answers on its socket, or end what started.
    let start = std::time::Instant::now();
    let mut lay =
        crate::browser_session::layout(turndir, crate::browser_session::SANDBOX_SPACE, None);
    lay.sock = sock.clone();
    loop {
        if crate::browser_session::cdp_ready(&lay, &token) {
            return Ok((pid, token));
        }
        if !pid_live(pid) {
            let cause = reap_child(pid).map(end_cause).unwrap_or("gone".to_owned());
            return Err(format!("worker {cause} before it answered"));
        }
        if start.elapsed() > std::time::Duration::from_secs(WORKER_READY_SECS) {
            end_tree(pid);
            return Err("the worker did not answer in time".to_owned());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

static STOP_TERM: AtomicBool = AtomicBool::new(false);
static STOP_INT: AtomicBool = AtomicBool::new(false);

/// Remember which stop arrived: signals pass through as they came (INT
/// as INT, TERM as TERM), so a graceful cancel never behaves like a stop.
#[allow(unsafe_code)]
extern "C" fn on_stop(signal: libc::c_int) {
    if signal == libc::SIGINT {
        STOP_INT.store(true, Ordering::Relaxed);
    } else if signal == libc::SIGTERM {
        STOP_TERM.store(true, Ordering::Relaxed);
    }
}

/// Clear what an earlier turn left in a reused turn folder: every
/// entry goes (sessions, profiles, stale sockets, stale worker pins), so
/// the next turn never sees the page state of the turn before. The
/// supervisor lock stays: it is this turn's, held for its whole life. At
/// most [`MAX_CLEAR_ENTRIES`] entries; more, or an entry that cannot go,
/// is a setup failure and the turn runs degraded instead.
fn clear_turn_dir(turndir: &std::path::Path) -> Result<(), String> {
    let entries = std::fs::read_dir(turndir).map_err(|error| format!("turn folder: {error}"))?;
    let mut count = 0;
    for entry in entries {
        let entry = entry.map_err(|error| format!("turn folder: {error}"))?;
        if entry.file_name().to_string_lossy() == TURN_LOCK_NAME {
            continue;
        }
        count += 1;
        if count > MAX_CLEAR_ENTRIES {
            return Err("turn folder holds too much of an earlier turn".to_owned());
        }
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| format!("turn folder: {error}"))?;
        // A link is removed as a link, never followed.
        let gone = if file_type.is_dir() && !file_type.is_symlink() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        gone.map_err(|error| format!("turn folder: {error}"))?;
    }
    Ok(())
}

/// Reap one ended child of ours, whichever it is: the pid and wait status
/// it reports, or `None` when no child ended or none is ours. This WAITS
/// (it never ends anything); it is how the supervisor reaps the agent,
/// the worker and every reparented grandchild, so no zombie is left.
#[allow(unsafe_code)]
fn reap_any_child() -> Option<(u32, i32)> {
    let mut status = 0_i32;
    // SAFETY: waitpid(-1, WNOHANG) only reports children of this process
    // that already ended; it signals nothing and waits for nothing.
    let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
    if pid > 1 {
        Some((pid as u32, status))
    } else {
        None
    }
}

/// The turn's exit code for one of our children that ended: its exit code,
/// or 128 plus its signal, the way a shell reports it.
fn status_code(status: i32) -> i32 {
    if libc::WIFEXITED(status) {
        libc::WEXITSTATUS(status)
    } else if libc::WIFSIGNALED(status) {
        128 + libc::WTERMSIG(status)
    } else {
        1
    }
}

/// Remove the turn's files at its end: the door, the debugging socket,
/// and the folder itself, but only when this supervisor set the folder
/// up. A folder it could not make is not its own and is left alone.
fn cleanup_turn_files(turndir: &std::path::Path, setup_ok: bool) {
    let _ = std::fs::remove_file(door_path_in(turndir));
    let _ = std::fs::remove_file(turn_sock_path_in(turndir));
    if setup_ok {
        let _ = std::fs::remove_dir_all(turndir);
    }
}

/// Take the turn's supervisor lock: an exclusive non-blocking `flock` on
/// the lock file inside the turn folder, held for the supervisor's whole
/// life — the open file must stay alive until the turn ends (it is never
/// passed to a child: files open close-on-exec, so the lock releases
/// exactly when the supervisor dies). `None` means a supervisor already
/// owns this turn. After the lock the supervisor writes its own number
/// as the turn's identity, so the reaper and the sweep tell turns apart.
#[allow(unsafe_code)]
fn take_turn_lock(turndir: &std::path::Path) -> Option<std::fs::File> {
    use std::os::fd::AsRawFd as _;
    let path = turndir.join(TURN_LOCK_NAME);
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .ok()?;
    // SAFETY: the fd is this lock file's own; a non-blocking exclusive
    // take that changes nothing when it fails.
    let busy = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0;
    if busy {
        return None;
    }
    // Only the holder ever truncates: a second supervisor must not empty
    // the live turn's identity.
    let _ = file.set_len(0);
    let _ = std::io::Write::write_all(&mut file, format!("{}\n", std::process::id()).as_bytes());
    Some(file)
}

/// Record the worker where the next start and the reaper find it: its
/// number pinned by its start tick, so a reused number never names a
/// stranger. Best-effort: without a pin a killed turn's worker ends on
/// its own idle time instead. Pins are write-only: a stale one is always
/// safe, because the pin is verified before it is ever used, and the
/// next start clears it away.
fn pin_worker(turndir: &std::path::Path, pid: u32) {
    if pid <= 1 || pid == std::process::id() {
        return;
    }
    if let Some(start) = crate::browser_session::proc_start_time(pid) {
        let _ = wefton_isolation_backends::bwrap_launch::write_turn_pin(
            &turndir.join(TURN_WORKER_PIN_NAME),
            (pid, start),
        );
    }
}

/// End the worker a killed turn left behind: only the verified pin (a
/// number above 1, never this process, start tick still matched) is ever
/// signalled, never 0, 1 or a group. Best-effort: whatever stays ends on
/// its own idle time, and the next round sweeps the files then.
fn reap_orphaned_worker(turndir: &std::path::Path) {
    let pin = turndir.join(TURN_WORKER_PIN_NAME);
    let Some((pid, start)) = wefton_isolation_backends::bwrap_launch::read_turn_pin(&pin) else {
        return;
    };
    if pid <= 1 || pid == std::process::id() {
        return;
    }
    if crate::browser_session::proc_start_time(pid) != Some(start) {
        return;
    }
    end_tree(pid);
    reap_child(pid);
}

/// Spawn the turn reaper: this same program re-entered with
/// [`REAPER_FLAG`], watching this supervisor from outside its threads (a
/// thread would die with it). The caller spawns it AFTER the agent, so
/// the agent keeps the lowest number below the supervisor. Its standard
/// streams are closed, so it never holds a test pipe open; it outlives
/// the supervisor by design, and an early exit of its own is reaped by
/// the wait loop like any other child. Best-effort: without a reaper a
/// killed turn waits for the next start or the next sweep.
fn spawn_reaper(turndir: &std::path::Path) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let _ = std::process::Command::new(exe)
        .arg(REAPER_FLAG)
        .arg("--turn-dir")
        .arg(turndir)
        .arg("--sup-pid")
        .arg(std::process::id().to_string())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// Split the reaper's argv into its turn folder and the supervisor number
/// it watches. Anything else is refused: in particular 0 and 1 never
/// name the supervisor (comparing against them would watch the wrong
/// parent forever).
fn parse_reaper_args(rest: &[std::ffi::OsString]) -> Option<(PathBuf, u32)> {
    let mut dir: Option<PathBuf> = None;
    let mut sup: Option<u32> = None;
    let mut index = 0;
    while index < rest.len() {
        let word = rest[index].to_string_lossy();
        if word == "--turn-dir" {
            index += 1;
            dir = rest.get(index).map(PathBuf::from);
        } else if word == "--sup-pid" {
            index += 1;
            sup = rest
                .get(index)
                .and_then(|value| value.to_string_lossy().parse::<u32>().ok())
                .filter(|pid| *pid > 1);
        } else {
            return None;
        }
        index += 1;
    }
    Some((dir?, sup?))
}

/// True while the watched supervisor lives: this reaper's parent number
/// is still the supervisor's. The number cannot lie: it changes exactly
/// when the supervisor dies (the reaper is reparented then), and a reused
/// number never becomes this reaper's parent.
#[allow(unsafe_code)]
fn reaper_parent_alive(sup: u32) -> bool {
    if sup <= 1 {
        return false;
    }
    // SAFETY: reads only this process's own parent number.
    unsafe { libc::getppid() as u32 == sup }
}

/// Reclaim one turn folder for a dead supervisor: only when the folder
/// is still this turn's — the lock is free, the identity still names the
/// watched supervisor, and the locked file is still the one at the path.
/// A busy lock or a new identity means a new supervisor owns the turn
/// now, and the folder is left alone. The worker the killed turn left
/// (verified pin) ends first; then the folder is renamed aside — the
/// live path frees at once, so a slow delete never blocks the next
/// start — and deleted without the lock. Always one attempt, then done:
/// whatever stays is the next start's or the next sweep's.
#[allow(unsafe_code)]
fn reclaim_turn(turndir: &std::path::Path, sup: u32) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let lock_path = turndir.join(TURN_LOCK_NAME);
    let Ok(lock) = std::fs::File::open(&lock_path) else {
        return true;
    };
    {
        use std::os::fd::AsRawFd as _;
        // SAFETY: the fd is this lock file's own; a non-blocking
        // exclusive take that changes nothing when it fails.
        let busy = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0;
        if busy {
            return true;
        }
    }
    let identity = std::fs::read_to_string(&lock_path).unwrap_or_default();
    if identity.trim() != sup.to_string() {
        return true;
    }
    let same = lock
        .metadata()
        .ok()
        .zip(std::fs::symlink_metadata(&lock_path).ok())
        .is_some_and(|(open, at_path)| open.dev() == at_path.dev() && open.ino() == at_path.ino());
    if !same {
        return true;
    }
    reap_orphaned_worker(turndir);
    let staged = PathBuf::from(format!(
        "{}.dead-{}",
        turndir.to_string_lossy(),
        std::process::id()
    ));
    if std::fs::rename(turndir, &staged).is_err() {
        return true;
    }
    drop(lock);
    let _ = std::fs::remove_dir_all(&staged);
    true
}

/// The turn reaper: watches the supervisor named by
/// `--sup-pid` and reclaims the turn folder promptly when that supervisor
/// is killed. Takes `--turn-dir <dir> --sup-pid <pid>`; anything else
/// exits 1. It is the supervisor's child with closed streams, in its own
/// session (group kills of agent calls never reach it), and it outlives
/// the supervisor by design. After a grace (a fast next start owns the
/// folder instead) it looks every half second; on the supervisor's death
/// it reclaims once (see [`reclaim_turn`]) and exits. It never ends a
/// process by an unverified number, and never 0, 1 or a group.
pub fn run_reaper(rest: &[std::ffi::OsString]) -> i32 {
    let Some((turndir, sup)) = parse_reaper_args(rest) else {
        return 1;
    };
    #[allow(unsafe_code)]
    {
        // A session of its own: a CLI call ending its own group or
        // session never reaches this reaper. Best-effort; failure only
        // means it stays in the supervisor's session.
        // SAFETY: only this fresh process runs this, before it watches.
        unsafe {
            libc::setsid();
        }
    }
    std::thread::sleep(std::time::Duration::from_secs(REAPER_GRACE_SECS));
    loop {
        if reaper_parent_alive(sup) {
            std::thread::sleep(std::time::Duration::from_millis(REAPER_POLL_MILLIS));
            continue;
        }
        reclaim_turn(&turndir, sup);
        return 0;
    }
}

/// The turn supervisor: serve the door, run the agent as our child, and
/// end the worker with the turn. Takes everything after
/// [`SUPERVISOR_FLAG`]: the launcher-made turn options, then the agent
/// (see [`parse_supervisor_args`]). Returns the agent's exit status: its
/// exit code, or 128 plus its signal.
///
/// One supervisor owns one turn (see [`take_turn_lock`]): a second
/// supervisor on the same folder leaves everything alone and says so —
/// its agent still runs, with the page tool off.
///
/// The agent comes first: when the folder, the door or the serving thread
/// cannot be made, the agent still runs with the exit code, signals,
/// output and descriptors it has without a turn, and `wefton browser`
/// says the page tool is off in this turn, with the reason. An empty
/// agent line exits 2 and an agent that cannot start exits 127, both
/// after removing what this turn set up.
pub fn run_supervisor(rest: &[std::ffi::OsString]) -> i32 {
    #[allow(unsafe_code)]
    unsafe {
        // A door reply to a caller that went away must never end the turn.
        // (The agent keeps the default SIGPIPE: std resets it on spawn.)
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        libc::signal(libc::SIGTERM, on_stop as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, on_stop as *const () as libc::sighandler_t);
        // Every orphan below the turn comes home to the supervisor, so a
        // zombie grandchild is reaped here instead of lingering.
        libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0);
    }
    let (opts, agent) = parse_supervisor_args(rest);
    let turndir = opts.dir.clone().unwrap_or_else(turn_dir_fixed);
    let state = Arc::new(Mutex::new(TurnState::fresh()));
    // Set the door up; whatever fails, the agent still runs.
    let mut setup_ok = false;
    let mut degraded: Option<String> = None;
    let mut listener: Option<UnixListener> = None;
    // The turn lock, held for the whole life of this supervisor. A second
    // supervisor finds it held and leaves the live turn alone.
    let mut second = false;
    let _held_lock = match crate::browser_session::ensure_private_dir(&turndir)
        .map_err(|error| error.message.clone())
    {
        Ok(()) => match take_turn_lock(&turndir) {
            None => {
                second = true;
                degraded = Some("another supervisor already holds this turn".to_owned());
                wefton_foundation::eprintln_clean!(
                    "wefton: another supervisor already holds this turn; the agent runs without the page tool"
                );
                None
            }
            Some(held) => {
                // A killed turn's worker ends here (verified pin), before
                // its files go: no process and no file is left.
                reap_orphaned_worker(&turndir);
                match clear_turn_dir(&turndir) {
                    Ok(()) => {
                        setup_ok = true;
                        // A killed turn leaves its socket behind; only this
                        // turn's folder holds it, and only this supervisor
                        // serves it.
                        let door = door_path_in(&turndir);
                        let _ = std::fs::remove_file(&door);
                        // No moment with wider rights: the folder is 0700
                        // above (made so before the bind), the socket is
                        // born 0600 under umask 0177 (0777 & ~0177), then
                        // chmod by path to 0600. `fchmod` on a unix-socket
                        // fd succeeds on Linux without changing the path
                        // mode, so only the path chmod counts.
                        // (Still single-threaded here: the door thread
                        // spawns below, so the umask touches only us.)
                        #[allow(unsafe_code)]
                        let bound = unsafe {
                            let old = libc::umask(0o177);
                            let bound = UnixListener::bind(&door);
                            libc::umask(old);
                            bound
                        };
                        match bound {
                            Ok(bound) => {
                                {
                                    use std::os::unix::fs::PermissionsExt as _;
                                    let _ = std::fs::set_permissions(
                                        &door,
                                        std::fs::Permissions::from_mode(0o600),
                                    );
                                }
                                listener = Some(bound);
                            }
                            Err(error) => {
                                degraded =
                                    Some(format!("the turn's browser door did not bind: {error}"));
                            }
                        }
                        Some(held)
                    }
                    Err(reason) => {
                        degraded = Some(format!("the turn's browser folder is unusable: {reason}"));
                        Some(held)
                    }
                }
            }
        },
        Err(reason) => {
            degraded = Some(format!("the turn's browser folder is unusable: {reason}"));
            None
        }
    };
    if let Some(bound) = listener {
        let outcome = std::thread::Builder::new()
            .name("turn-door".to_owned())
            .spawn({
                let state = state.clone();
                let turndir = turndir.clone();
                let opts = opts.clone();
                move || {
                    let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
                    for stream in bound.incoming().flatten() {
                        // A stranger costs nothing: dropped before any
                        // serving thread, any close, any restart, any
                        // budget — without a reply.
                        if !peer_in_turn(&stream) {
                            continue;
                        }
                        // Past the serving limit a connection is dropped
                        // instead of growing threads without bounds.
                        if active.fetch_add(1, Ordering::Relaxed) >= MAX_DOOR_THREADS {
                            active.fetch_sub(1, Ordering::Relaxed);
                            continue;
                        }
                        let state = state.clone();
                        let turndir = turndir.clone();
                        let opts = opts.clone();
                        let serving = active.clone();
                        let outcome = std::thread::Builder::new()
                            .name("turn-door-conn".to_owned())
                            .stack_size(DOOR_THREAD_STACK)
                            .spawn(move || {
                                serve_connection(stream, &state, &turndir, &opts);
                                serving.fetch_sub(1, Ordering::Relaxed);
                            });
                        if outcome.is_err() {
                            active.fetch_sub(1, Ordering::Relaxed);
                        }
                    }
                }
            });
        if outcome.is_err() {
            degraded = Some("the turn's browser door did not start".to_owned());
            let _ = std::fs::remove_file(door_path_in(&turndir));
        }
    }
    let has_door = _held_lock.is_some() && degraded.is_none();
    let Some(program) = agent.first() else {
        if !second {
            cleanup_turn_files(&turndir, setup_ok);
        }
        return 2;
    };
    let mut command = std::process::Command::new(program);
    command.args(&agent[1..]);
    // The turn's door, for the agent: the launcher-made path, so an agent
    // that changes its own TMPDIR still finds the door. A turn without a
    // door of its own (degraded, or a second supervisor) sets none and
    // tells its agent why instead, so `wefton browser` says the page tool
    // is off in this turn, with the reason.
    if has_door {
        command.env(TURN_DOOR_ENV, door_path_in(&turndir));
    }
    if let Some(reason) = &degraded {
        command.env(BROWSER_OFF_ENV, reason);
    }
    let mut desktop = if has_door {
        wefton_desktop::linux::Activation::prepare()
    } else {
        None
    };
    // Only our own children are reaped below; the agent's number is
    // checked before any signal is ever sent to it.
    let agent_pid = match command.spawn() {
        Ok(child) => child.id(),
        Err(_) => {
            if !second {
                cleanup_turn_files(&turndir, setup_ok);
            }
            return 127;
        }
    };
    // The reaper goes after the agent, so the agent keeps the lowest
    // number below the supervisor; a second supervisor owns nothing, so
    // it starts none.
    if !second && _held_lock.is_some() {
        spawn_reaper(&turndir);
    }
    // The agent's status is the turn's status. A stop is forwarded to
    // the agent as it came (INT as INT, TERM as TERM), so it ends the way
    // the launcher asked. Every other ended child (the worker, the
    // reaper, a reparented grandchild) is reaped here too, so the turn
    // leaves no zombie behind.
    let mut forwarded_term = false;
    let mut forwarded_int = false;
    let mut stopping_since: Option<std::time::Instant> = None;
    let code = loop {
        wefton_desktop::linux::Activation::poll(&mut desktop, activate_desktop);
        let stop_term = STOP_TERM.load(Ordering::Relaxed);
        let stop_int = STOP_INT.load(Ordering::Relaxed);
        if stop_term && !forwarded_term {
            forwarded_term = true;
            if stopping_since.is_none() {
                stopping_since = Some(std::time::Instant::now());
            }
            #[allow(unsafe_code)]
            unsafe {
                if agent_pid > 1 {
                    libc::kill(agent_pid as libc::pid_t, libc::SIGTERM);
                }
            }
        }
        if stop_int && !forwarded_int {
            forwarded_int = true;
            if stopping_since.is_none() {
                stopping_since = Some(std::time::Instant::now());
            }
            #[allow(unsafe_code)]
            unsafe {
                if agent_pid > 1 {
                    libc::kill(agent_pid as libc::pid_t, libc::SIGINT);
                }
            }
        }
        let mut agent_status = None;
        while let Some((pid, status)) = reap_any_child() {
            if pid == agent_pid {
                agent_status = Some(status);
            } else {
                // The worker or a reparented grandchild: the worker's
                // cause is kept for the restart budget, a grandchild's
                // status is simply reaped away. Never blocked here: the
                // lock is only tried, so a stop lands within a round even
                // while a door call updates the worker state. A skipped
                // round heals itself: the next door call re-checks the
                // recorded worker before it trusts it.
                if let Ok(mut guarded) = state.try_lock()
                    && guarded
                        .worker
                        .as_ref()
                        .is_some_and(|worker| worker.pid == pid)
                {
                    guarded.worker = None;
                    guarded.last_cause = format!("worker {}", end_cause(status));
                    if worker_end_clean(&turndir) {
                        guarded.last_cause = "ended after the idle time".to_owned();
                        guarded.clean_end = true;
                    }
                }
            }
        }
        if let Some(status) = agent_status {
            break status_code(status);
        }
        let stopped = STOP_TERM.load(Ordering::Relaxed) || STOP_INT.load(Ordering::Relaxed);
        if stopped && (forwarded_term || forwarded_int) {
            // The namespace launcher owns the grace deadline, including
            // session stop --grace values over five seconds. Keep only a
            // bounded failsafe for a lost caller. Standalone stops retain
            // the supervisor's own five-second deadline.
            let seconds =
                if rustix::process::getppid().is_some_and(|pid| pid.as_raw_nonzero().get() == 1) {
                    301
                } else {
                    5
                };
            let waited = stopping_since
                .map(|since| since.elapsed() >= std::time::Duration::from_secs(seconds))
                .unwrap_or(true);
            if waited {
                end_tree(agent_pid);
                // The tree is ended after the agent did not leave on the
                // stop. An agent that exited by itself honored the stop
                // (just slowly: a trapped INT runs only after our TERM ends
                // its sleep): its own code wins. One that died by signal
                // (we killed it: it ignored the stop) or is still unreaped
                // gets the stop's code (TERM 143, INT 130), not how the
                // process died (a KILLed agent would report 137).
                std::thread::sleep(std::time::Duration::from_millis(200));
                while let Some((pid, status)) = reap_any_child() {
                    if pid == agent_pid {
                        agent_status = Some(status);
                    }
                }
                if let Some(status) = agent_status
                    && libc::WIFEXITED(status)
                {
                    break libc::WEXITSTATUS(status);
                }
                let code = if STOP_TERM.load(Ordering::Relaxed) {
                    143
                } else {
                    130
                };
                break code;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    // The turn ends: no process and no file of the worker is left. One
    // last sweep reaps grandchildren orphaned at the agent's death.
    std::thread::sleep(std::time::Duration::from_millis(100));
    while reap_any_child().is_some() {}
    if let Ok(guarded) = state.lock()
        && let Some(worker) = &guarded.worker
        && pid_live(worker.pid)
    {
        end_tree(worker.pid);
        reap_child(worker.pid);
    }
    // A second supervisor leaves everything alone, to its last step.
    if !second {
        cleanup_turn_files(&turndir, setup_ok);
    }
    drop(_held_lock);
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_door_knows_exactly_two_browser_requests() {
        assert!(is_request(REQUEST_LINE));
        assert!(!is_request(""));
        assert!(!is_request("wefton-turn-browser-v1\n"));
        assert!(!is_request(&format!("{REQUEST_LINE} now")));
        assert!(!is_request(&format!(" {REQUEST_LINE}")));
        assert!(!is_request("WEFTON-TURN-BROWSER-V1"));
        assert!(!is_request("browser worker please"));
        assert!(!is_request(CLOSE_LINE));
        assert!(is_close_request(CLOSE_LINE));
        assert!(!is_close_request(REQUEST_LINE));
        assert!(!is_close_request(""));
        assert!(!is_close_request(&format!("{CLOSE_LINE} now")));
        assert!(!is_close_request("browser close please"));
    }

    #[test]
    fn desktop_packet_requires_a_bounded_complete_request() {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        client.write_all(b"abc").unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(desktop_packet(&mut server, 3, 1).unwrap(), b"abc");
        let (mut client, mut server) = UnixStream::pair().unwrap();
        client.write_all(b"abcd").unwrap();
        assert_eq!(
            desktop_packet(&mut server, 3, 1).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        assert_eq!(
            desktop_packet(&mut server, 3, 0).unwrap_err().kind(),
            std::io::ErrorKind::TimedOut
        );
    }

    #[test]
    fn unit_reply_round_trip() {
        let sock = turn_dir().join("cdp.sock");
        let line = reply_ok(&sock, "tok", 42);
        let creds = parse_reply(&line).unwrap();
        assert_eq!(creds.sock, sock);
        assert_eq!(creds.token, "tok");
        assert!(parse_reply(&reply_error("some reason")).is_err());
        assert_eq!(
            parse_reply(&reply_error("some reason")).unwrap_err(),
            "some reason"
        );
        assert!(parse_reply("not json").is_err());
        assert!(parse_reply(&serde_json::json!({"ok": true}).to_string()).is_err());
        // A process id in the answer is ignored, never stored: the client
        // never ends a process by an id it was told.
        for pid in [0, 1, 42, 999_999] {
            let line = serde_json::json!({
                "ok": true,
                "sock": sock.to_string_lossy(),
                "token": "t",
                "pid": pid,
            })
            .to_string();
            assert!(
                parse_reply(&line).is_ok(),
                "a told pid ({pid}) is ignored, never refused or stored"
            );
        }
        // The socket must lie in the turn folder.
        let outside = serde_json::json!({
            "ok": true,
            "sock": "/tmp/elsewhere/cdp.sock",
            "token": "t",
            "pid": 42,
        })
        .to_string();
        assert_eq!(
            parse_reply(&outside).unwrap_err(),
            "door answer names a socket outside the turn"
        );
    }

    #[test]
    fn unit_close_reply_round_trip() {
        assert!(parse_close_reply(&serde_json::json!({"ok": true}).to_string()).is_ok());
        assert_eq!(
            parse_close_reply(&serde_json::json!({"ok": false, "reason": "busy"}).to_string())
                .unwrap_err(),
            "busy"
        );
        assert!(parse_close_reply("not json").is_err());
        assert!(
            parse_close_reply(&serde_json::json!({"ok": true, "sock": "s"}).to_string()).is_ok()
        );
    }

    #[test]
    fn unit_supervisor_args_split_options_from_agent() {
        use std::ffi::OsString;
        let words = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
        let (opts, agent) = parse_supervisor_args(&words(&[
            "--turn-dir",
            "/tmp/t",
            "--turn-memory-mb",
            "512",
            "--turn-idle-secs",
            "60",
            "--",
            "/bin/echo",
            "hi",
        ]));
        assert_eq!(opts.dir, Some(PathBuf::from("/tmp/t")));
        assert_eq!(opts.memory_mb, 512);
        assert_eq!(opts.idle_secs, 60);
        assert_eq!(agent, words(&["/bin/echo", "hi"]));
        // No separator: the agent starts at the first other word, and an
        // agent whose own argv starts with flags still works.
        let (opts, agent) = parse_supervisor_args(&words(&["--", "/bin/true"]));
        assert_eq!(opts.dir, None);
        assert_eq!(agent, words(&["/bin/true"]));
        let (_, agent) = parse_supervisor_args(&words(&["/bin/sh", "-c", "echo x"]));
        assert_eq!(agent, words(&["/bin/sh", "-c", "echo x"]));
        let (_, agent) = parse_supervisor_args(&[]);
        assert!(agent.is_empty());
        // A bad value never loses the agent.
        let (opts, agent) = parse_supervisor_args(&words(&["--turn-memory-mb", "much"]));
        assert_eq!(opts.memory_mb, 0);
        assert!(agent.is_empty());
        let (opts, agent) = parse_supervisor_args(&words(&["--turn-dir"]));
        assert_eq!(opts.dir, None);
        assert_eq!(agent, words(&["--turn-dir"]));
    }

    #[test]
    fn unit_tree_lists_only_positive_members() {
        assert!(tree_pids(0).is_empty());
        assert!(tree_pids(1).is_empty());
        if !std::path::Path::new("/proc/self").exists() {
            eprintln!("SKIP tree test: no /proc in this sandbox");
            return;
        }
        // Only positive numbers ever come back, whatever /proc shows.
        // Membership itself is proven where /proc is complete: the real
        // sandbox tests drive the whole tree kill through this function.
        let here = std::process::id();
        let tree = tree_pids(here);
        assert!(tree.iter().all(|pid| *pid > 1));
    }

    #[test]
    fn unit_clean_abs_path_resolves_dotdot() {
        assert_eq!(
            clean_abs_path(std::path::Path::new("/a/b/../c")),
            Some(PathBuf::from("/a/c"))
        );
        assert_eq!(
            clean_abs_path(std::path::Path::new("/a/./b")),
            Some(PathBuf::from("/a/b"))
        );
        assert_eq!(
            clean_abs_path(std::path::Path::new("/../x")),
            Some(PathBuf::from("/x"))
        );
        assert_eq!(clean_abs_path(std::path::Path::new("relative/x")), None);
        assert_eq!(clean_abs_path(std::path::Path::new("")), None);
    }

    #[test]
    fn unit_parse_reply_dotdot_refused() {
        // A `..` that escapes the turn resolves outside it: refused with
        // the outside sentence, even though the raw text starts with the
        // turn folder.
        let turndir = turn_dir();
        let evil = format!("{}/../evil.sock", turndir.display());
        let line = serde_json::json!({"ok": true, "sock": evil, "token": "t"}).to_string();
        assert_eq!(
            parse_reply(&line).unwrap_err(),
            "door answer names a socket outside the turn"
        );
        // A relative socket is refused the same way.
        let line = serde_json::json!({"ok": true, "sock": "cdp.sock", "token": "t"}).to_string();
        assert_eq!(
            parse_reply(&line).unwrap_err(),
            "door answer names a socket outside the turn"
        );
    }

    #[test]
    fn unit_reaper_args_refuse_garbage() {
        use std::ffi::OsString;
        let words = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
        let ok = parse_reaper_args(&words(&["--turn-dir", "/tmp/t", "--sup-pid", "4242"])).unwrap();
        assert_eq!(ok, (PathBuf::from("/tmp/t"), 4242));
        // 0 and 1 never name the supervisor.
        assert!(parse_reaper_args(&words(&["--turn-dir", "/tmp/t", "--sup-pid", "1"])).is_none());
        assert!(parse_reaper_args(&words(&["--turn-dir", "/tmp/t", "--sup-pid", "0"])).is_none());
        assert!(parse_reaper_args(&words(&["--sup-pid", "42"])).is_none());
        assert!(parse_reaper_args(&words(&["--turn-dir", "/tmp/t"])).is_none());
        assert!(
            parse_reaper_args(&words(&[
                "--turn-dir",
                "/tmp/t",
                "--sup-pid",
                "42",
                "--extra"
            ]))
            .is_none()
        );
        assert!(parse_reaper_args(&words(&[])).is_none());
    }

    #[test]
    fn unit_second_lock_holder_is_refused() {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let base = std::env::temp_dir().join(format!(
            "wefton-lock-unit-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&base).unwrap();
        let first = take_turn_lock(&base);
        assert!(first.is_some());
        assert!(
            take_turn_lock(&base).is_none(),
            "a second supervisor finds the live turn's lock held"
        );
        drop(first);
        assert!(
            take_turn_lock(&base).is_some(),
            "a dead supervisor's lock frees"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unit_timeout_covers_both_platforms() {
        // A read that runs out of time is WouldBlock on Linux and TimedOut
        // elsewhere: both count as a time-out, anything else does not.
        for kind in [std::io::ErrorKind::TimedOut, std::io::ErrorKind::WouldBlock] {
            assert!(
                is_timeout(&std::io::Error::new(kind, "out of time")),
                "{kind:?} is a time-out"
            );
        }
        for kind in [
            std::io::ErrorKind::BrokenPipe,
            std::io::ErrorKind::UnexpectedEof,
            std::io::ErrorKind::ConnectionReset,
        ] {
            assert!(
                !is_timeout(&std::io::Error::new(kind, "not a time-out")),
                "{kind:?} is not a time-out"
            );
        }
    }

    #[test]
    fn unit_restart_budget_counts_starts() {
        // One initial start plus at most MAX_RESTARTS restarts: the next
        // request after that answers the reason, not credentials.
        let state = Arc::new(Mutex::new(TurnState::fresh()));
        {
            let mut guarded = state.lock().unwrap();
            guarded.starts = 1 + MAX_RESTARTS;
            guarded.last_cause = "signal 9".to_owned();
        }
        let reply = ensure_worker(
            &state,
            std::path::Path::new("/nonexistent-turn-dir"),
            &SupervisorOpts::default(),
        );
        let error = parse_reply(&reply).unwrap_err();
        assert!(
            error.contains("5 times") || error.contains("ended"),
            "the call says why there is no worker: {error}"
        );
    }

    /// A process number that can never name a process: Linux pids stay
    /// below PID_MAX_LIMIT (4194304), so nothing is ever signalled,
    /// reaped or found alive under it.
    const NO_SUCH_PID: u32 = 4194304;

    fn assert_reply_ok(reply: &str) {
        // parse_reply is not used here: it checks the socket against the
        // real turn folder, and these tests run in a scratch one.
        let value: serde_json::Value = serde_json::from_str(reply).unwrap();
        assert_eq!(
            value.get("ok"),
            Some(&serde_json::Value::Bool(true)),
            "{reply}"
        );
    }

    fn unit_turndir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "wefton-turn-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn unit_close_resets_the_crash_budget() {
        let turndir = unit_turndir("close-budget");
        let state = Arc::new(Mutex::new(TurnState::fresh()));
        let starter = |_: &std::path::Path, _: &SupervisorOpts| {
            Ok::<(u32, String), String>((NO_SUCH_PID, "tok".to_string()))
        };
        let first = ensure_worker_with(&state, &turndir, &SupervisorOpts::default(), starter);
        assert_reply_ok(&first);
        assert_eq!(state.lock().unwrap().starts, 1);
        // A close is no crash: the count resets instead of growing.
        let closed = close_worker(&state);
        assert!(closed.contains("\"ok\":true"), "{closed}");
        {
            let guarded = state.lock().unwrap();
            assert!(guarded.worker.is_none());
            assert_eq!(guarded.starts, 0);
        }
        let starter = |_: &std::path::Path, _: &SupervisorOpts| {
            Ok::<(u32, String), String>((NO_SUCH_PID, "tok".to_string()))
        };
        let second = ensure_worker_with(&state, &turndir, &SupervisorOpts::default(), starter);
        assert_reply_ok(&second);
        assert_eq!(
            state.lock().unwrap().starts,
            0,
            "the start after a close does not count"
        );
        // A crash still counts: the dead fake worker is gone, so the next
        // start burns one.
        note_worker_end(&mut state.lock().unwrap(), &turndir);
        assert!(!state.lock().unwrap().clean_end);
        let starter = |_: &std::path::Path, _: &SupervisorOpts| {
            Ok::<(u32, String), String>((NO_SUCH_PID, "tok".to_string()))
        };
        let third = ensure_worker_with(&state, &turndir, &SupervisorOpts::default(), starter);
        assert_reply_ok(&third);
        assert_eq!(state.lock().unwrap().starts, 1);
        let _ = std::fs::remove_dir_all(&turndir);
    }

    #[test]
    fn unit_idle_end_does_not_count_but_memory_does() {
        let turndir = unit_turndir("idle-budget");
        let state = Arc::new(Mutex::new(TurnState::fresh()));
        {
            let mut guarded = state.lock().unwrap();
            guarded.starts = 3;
            guarded.worker = Some(Worker {
                pid: NO_SUCH_PID,
                token: "tok".to_string(),
            });
        }
        let control =
            crate::browser_session::control_dir(&turndir, crate::browser_session::SANDBOX_SPACE);
        std::fs::create_dir_all(&control).unwrap();
        std::fs::write(worker_reason_path(&turndir), "idle").unwrap();
        note_worker_end(&mut state.lock().unwrap(), &turndir);
        {
            let guarded = state.lock().unwrap();
            assert!(guarded.worker.is_none());
            assert!(guarded.clean_end);
            assert!(
                guarded.last_cause.contains("idle"),
                "{}",
                guarded.last_cause
            );
        }
        let starter = |_: &std::path::Path, _: &SupervisorOpts| {
            Ok::<(u32, String), String>((NO_SUCH_PID, "tok".to_string()))
        };
        let reply = ensure_worker_with(&state, &turndir, &SupervisorOpts::default(), starter);
        assert_reply_ok(&reply);
        assert_eq!(
            state.lock().unwrap().starts,
            3,
            "the restart after the idle time does not count"
        );
        // A memory end is a crash, not a clean end.
        std::fs::write(worker_reason_path(&turndir), "memory 20").unwrap();
        note_worker_end(&mut state.lock().unwrap(), &turndir);
        assert!(!state.lock().unwrap().clean_end);
        let starter = |_: &std::path::Path, _: &SupervisorOpts| {
            Ok::<(u32, String), String>((NO_SUCH_PID, "tok".to_string()))
        };
        let reply = ensure_worker_with(&state, &turndir, &SupervisorOpts::default(), starter);
        assert_reply_ok(&reply);
        assert_eq!(state.lock().unwrap().starts, 4);
        let _ = std::fs::remove_dir_all(&turndir);
    }

    #[test]
    fn unit_lock_is_free_while_the_worker_starts() {
        let turndir = unit_turndir("lock-free-start");
        let state = Arc::new(Mutex::new(TurnState::fresh()));
        let (release, hold) = std::sync::mpsc::channel::<()>();
        let moved = state.clone();
        let dir = turndir.clone();
        let starting = std::thread::spawn(move || {
            ensure_worker_with(&moved, &dir, &SupervisorOpts::default(), |_, _| {
                let _ = hold.recv();
                Ok::<(u32, String), String>((NO_SUCH_PID, "tok".to_string()))
            })
        });
        // Wait until the start is in flight.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            if state.try_lock().is_ok_and(|guarded| guarded.starting) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the start never began"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            state.try_lock().is_ok(),
            "the lock stays free while the worker starts"
        );
        // A close answers at once while the start runs.
        let began = std::time::Instant::now();
        let closed = close_worker(&state);
        assert!(
            began.elapsed() < std::time::Duration::from_secs(60),
            "a close waits for no start"
        );
        assert!(closed.contains("\"ok\":true"), "{closed}");
        drop(release);
        let reply = starting.join().unwrap();
        assert!(reply.contains("closed while it started"), "{reply}");
        // The close won: nothing installed, budget reset.
        let guarded = state.lock().unwrap();
        assert!(guarded.worker.is_none());
        assert_eq!(guarded.starts, 0);
        drop(guarded);
        let _ = std::fs::remove_dir_all(&turndir);
    }
}
