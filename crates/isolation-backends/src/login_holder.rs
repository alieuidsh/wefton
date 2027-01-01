//! Unified owner of wefton's own sign-in store (`<data_dir>/logins/<vendor>/`).
//!
//! One place per vendor and data folder, one kernel lock
//! (`<data_dir>/locks/login-<vendor>.lock`), one vendor facts table, one state
//! machine (`SignedIn`, `Renewing`, `SignInNeeded`), and one lending/copy/push
//! implementation. The person's own terminal sign-ins are never read, opened,
//! stat'd, copied, moved, or linked here.
//!
//! Every file read opens the target ONCE with `O_NOFOLLOW | O_NONBLOCK`, checks
//! ownership, regular-file type, link count, `0700`/`0600` permissions, and size
//! on that exact descriptor, and reads bounded from the same handle. Every
//! write stages a unique `0600` temp file, calls `sync_all()`, `renameat()`,
//! and `dir.sync_all()` so power loss leaves either the old valid token or the
//! new one, never both lost.

use std::ffi::{CString, OsStr};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use wefton_execution_ports::person_login::{
    wefton_login_dir, wefton_login_files, wefton_login_primary_file,
};

/// Largest sign-in file handed to a seat, hashed, inspected, or accepted back.
pub const MAX_SEED_BYTES: u64 = 1024 * 1024;
/// Largest unaccepted oversized renewal copied into a kept-beside file.
const MAX_KEPT_COPY_BYTES: u64 = 8 * 1024 * 1024;
/// How many unaccepted renewal files are retained beside one holder.
const MAX_KEPT_FILES: usize = 2;
/// Added to a holder file name for kept-beside unaccepted renewals.
const KEPT_PREFIX_TAG: &str = ".wefton-kept-";
/// How long a turn waits for an exclusive loan before returning busy.
pub const LOAN_WAIT: Duration = Duration::from_millis(500);
/// How long a finishing seat waits for the vendor lock before leaving its
/// seat file and host-side record for the next seed's crash recovery.
const FINALIZE_WAIT: Duration = Duration::from_secs(10);
/// Folder beside a holder file with one host-side record per running
/// private seat (`<id>.json`) plus its liveness lock (`<id>.lock`).
const SEATS_DIR_NAME: &str = ".wefton-seats";
/// Largest host-side seat record read from disk.
const MAX_RECORD_BYTES: u64 = 64 * 1024;
/// Largest seat-record scan per recovery round.
const MAX_RECORDS_PER_SWEEP: usize = 1024;
/// How long a turn waits in the fair ticket queue for an exclusive loan
/// before returning busy (no vendor uses the loan now; the queue stays
/// for the dormant loan path and its bound still costs no failed start).
pub const LOAN_TURN_WAIT: Duration = Duration::from_secs(600);
/// How long a seed/push waits behind a Codex renewal (up to 60 s RPC).
pub const COPY_WAIT: Duration = Duration::from_secs(90);
/// How long a turn waits when a usage probe holds the vendor lock (45 s probe + 2 s).
pub const PROBE_WAIT: Duration = Duration::from_secs(47);
/// Added to a holder file name for the durable exclusive-loan record.
const PENDING: &str = ".wefton-pending";

/// Error code when the vendor sign-in lock is held.
pub const IN_USE: &str = "linux_login_lock_busy";
/// Error code when `<data_dir>/logins/<vendor>/` or its file has unsafe rights or symlinks.
pub const BAD_RIGHTS: &str = "linux_login_bad_permissions";

/// How one vendor's sign-in is given to seats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatMode {
    /// Private copy with refresh token emptied; renewed outside (`codex_renew`).
    StrippedCopy,
    /// Whole holder lent to one seat at a time with `.wefton-pending` + atomic hand-back.
    ExclusiveLoan,
    /// Positively static `api_key`-only copies concurrently; everything else takes `ExclusiveLoan`.
    StaticOrExclusiveLoan,
    /// Read-only bind under shared flock; probe takes exclusive non-blocking flock.
    SharedReadOnly,
    /// Private full copy per turn; a tick every few seconds takes a
    /// renewal back into the holder (collect only: a running seat's
    /// file is never changed). No loan, no wait, nothing shared, no
    /// second file beside the holder. The rule: under the short vendor
    /// lock, a seat's bytes are written to the holder only when the
    /// holder still holds exactly what the seat was given (same
    /// SHA-256), the seat's bytes differ, and they are the vendor's
    /// full shape. Then one atomic write, and the seat's `given`
    /// becomes the hash of what was written. Anything else is thrown
    /// away silently: a new login or another seat's renewal simply
    /// makes the hash differ, so an old turn can never write again.
    PrivateCopy,
}

/// One seat file below the seat home.
pub struct SeatFile {
    pub folder: &'static str,
    pub name: &'static str,
    pub strip: &'static [&'static str],
}

/// Proven per-vendor sign-in facts, in one place.
pub struct VendorFacts {
    pub runtime: &'static str,
    pub mode: SeatMode,
    pub seat_files: &'static [SeatFile],
    pub outside_renews: bool,
    pub rotating_refresh: bool,
    pub concurrent_turns: bool,
}

const CODEX_FILES: &[SeatFile] = &[SeatFile {
    folder: "",
    name: "auth.json",
    strip: &["tokens", "refresh_token"],
}];
const MUSE_FILES: &[SeatFile] = &[SeatFile {
    folder: ".config/muse",
    name: "auth.json",
    strip: &[],
}];
const GROK_FILES: &[SeatFile] = &[SeatFile {
    folder: ".grok",
    name: "auth.json",
    strip: &["refresh_token"],
}];
const COPILOT_FILES: &[SeatFile] = &[SeatFile {
    folder: ".copilot",
    name: "config.json",
    strip: &[],
}];
const AGY_FILES: &[SeatFile] = &[
    SeatFile {
        folder: ".gemini/antigravity-cli",
        name: "antigravity-oauth-token-unified",
        strip: &[],
    },
    SeatFile {
        folder: ".gemini/antigravity-cli",
        name: "antigravity-oauth-token-unified-session",
        strip: &[],
    },
];

/// The ONE per-vendor facts table.
/// - Codex (0.163.0): `CODEX_HOME` + `-c cli_auth_credentials_store=file`; stripped offline start proven; live reload/RPC on clean-machine checklist.
/// - Muse (1.4.28): `XDG_CONFIG_HOME`/`XDG_DATA_HOME`, no Linux keyring; every turn shares the one live holder folder (TWOMUSE: a dozen `muse exec` share one folder as one user, so turns do too).
/// - Grok: `GROK_HOME`; private copies with renewal sync (TWOMUSE).
/// - Copilot: `COPILOT_HOME`; private copies with renewal sync (TWOMUSE).
/// - agy (1.5.30): sign-in uses a private HOME because agy ignores GEMINI_HOME. AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1 disables the keyring. Turns bind the store read-only under a shared lock.
pub const VENDORS: &[VendorFacts] = &[
    VendorFacts {
        runtime: "openai.codex",
        mode: SeatMode::StrippedCopy,
        seat_files: CODEX_FILES,
        outside_renews: true,
        rotating_refresh: true,
        concurrent_turns: true,
    },
    VendorFacts {
        runtime: "meta.muse",
        mode: SeatMode::PrivateCopy,
        seat_files: MUSE_FILES,
        outside_renews: false,
        rotating_refresh: true,
        concurrent_turns: true,
    },
    VendorFacts {
        runtime: "xai.grok",
        mode: SeatMode::PrivateCopy,
        seat_files: GROK_FILES,
        outside_renews: false,
        rotating_refresh: true,
        concurrent_turns: true,
    },
    VendorFacts {
        runtime: "github.copilot",
        mode: SeatMode::PrivateCopy,
        seat_files: COPILOT_FILES,
        outside_renews: false,
        rotating_refresh: true,
        concurrent_turns: true,
    },
    VendorFacts {
        runtime: "google.agy",
        mode: SeatMode::SharedReadOnly,
        seat_files: AGY_FILES,
        outside_renews: false,
        rotating_refresh: false,
        concurrent_turns: true,
    },
];

/// Who is acquiring `login-<vendor>.lock`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockCaller {
    Turn,
    Probe,
    SignIn,
}

/// The ONE sign-in state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginState {
    SignedIn,
    Renewing,
    SignInNeeded,
}

impl LoginState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SignedIn => "signed_in",
            Self::Renewing => "renewing",
            Self::SignInNeeded => "sign_in_needed",
        }
    }
}

/// Error returned when a sign-in folder or file has unsafe permissions or symlinks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RightsError {
    pub reason: &'static str,
    pub path: PathBuf,
    pub cure: String,
}

impl RightsError {
    pub fn message(&self) -> String {
        format!(
            "{}: {} (cure: `{}`) / 登入資料夾或檔案權限不安全：{}（修復：`{}`）",
            self.reason,
            self.path.display(),
            self.cure,
            self.path.display(),
            self.cure
        )
    }
}

/// Non-secret status returned by `wefton login status --json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HolderStatus {
    pub state: LoginState,
    pub way: &'static str,
    pub changed: Option<u64>,
    pub ends: Option<u64>,
    pub holder: Option<String>,
    pub since: Option<u64>,
    pub rights_error: Option<String>,
    pub attention: Option<String>,
}

fn canonical(runtime: &str) -> String {
    wefton_contracts::runtime_list::aliases::canonical_runtime_id(runtime)
}

pub fn facts(runtime: &str) -> Option<&'static VendorFacts> {
    let id = canonical(runtime);
    VENDORS.iter().find(|v| v.runtime == id.as_str())
}

pub fn seat_mode(runtime: &str) -> Option<SeatMode> {
    facts(runtime).map(|v| v.mode)
}

/// True only for Codex (`StrippedCopy`).
pub fn is_stripped_copy(runtime: &str) -> bool {
    seat_mode(runtime) == Some(SeatMode::StrippedCopy)
}

/// True for every vendor whose turns receive a private seat copy or loan
/// (all except agy `SharedReadOnly`).
pub fn uses_seat_copies(runtime: &str) -> bool {
    matches!(
        seat_mode(runtime),
        Some(
            SeatMode::StrippedCopy
                | SeatMode::PrivateCopy
                | SeatMode::ExclusiveLoan
                | SeatMode::StaticOrExclusiveLoan
        )
    )
}

pub fn seat_files(runtime: &str) -> Option<&'static [SeatFile]> {
    facts(runtime).map(|v| v.seat_files)
}

pub fn way_words(runtime: &str) -> &'static str {
    match seat_mode(runtime) {
        Some(SeatMode::StrippedCopy | SeatMode::PrivateCopy) => "copies",
        Some(SeatMode::ExclusiveLoan | SeatMode::StaticOrExclusiveLoan) => "in turn",
        Some(SeatMode::SharedReadOnly) | None => "read only",
    }
}

/// Path to the one vendor lock inside `<data_dir>/locks/`.
pub fn lock_path(data_dir: &Path, runtime: &str) -> PathBuf {
    data_dir
        .join("locks")
        .join(format!("login-{}.lock", canonical(runtime)))
}

/// Path to the usage-probe coordination lock inside `<data_dir>/locks/`.
pub fn usage_lock_path(data_dir: &Path, runtime: &str) -> PathBuf {
    data_dir
        .join("locks")
        .join(format!("usage-{}.lock", canonical(runtime)))
}

/// The one state machine query for a vendor sign-in. Liveness of `Renewing`
/// is answered by the kernel `flock`, never by a stale record.
pub fn state_of(data_dir: &Path, runtime: &str, refused_fp: Option<&str>) -> LoginState {
    if lock_is_held(data_dir, runtime) {
        return LoginState::Renewing;
    }
    match check_rights(data_dir, runtime) {
        Ok(true) => {}
        Ok(false) | Err(_) => return LoginState::SignInNeeded,
    }
    let Some(fp) = fingerprint_for(data_dir, runtime) else {
        return LoginState::SignInNeeded;
    };
    if refused_fp.is_some_and(|refused| refused == fp) {
        return LoginState::SignInNeeded;
    }
    LoginState::SignedIn
}

fn lock_is_held(data_dir: &Path, runtime: &str) -> bool {
    let path = lock_path(data_dir, runtime);
    let Ok(file) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
    else {
        return false;
    };
    // SAFETY: flock on an owned file descriptor.
    #[allow(unsafe_code)]
    let free = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if free != 0 {
        return true;
    }
    // SAFETY: release the flock we just acquired on the same fd.
    #[allow(unsafe_code)]
    unsafe {
        libc::flock(file.as_raw_fd(), libc::LOCK_UN)
    };
    false
}

fn usage_probe_running(data_dir: &Path, runtime: &str) -> bool {
    let path = usage_lock_path(data_dir, runtime);
    let Ok(file) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
    else {
        return false;
    };
    // SAFETY: flock on an owned file descriptor.
    #[allow(unsafe_code)]
    let free = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if free != 0 {
        return true;
    }
    // SAFETY: release the flock we just acquired on the same fd.
    #[allow(unsafe_code)]
    unsafe {
        libc::flock(file.as_raw_fd(), libc::LOCK_UN)
    };
    false
}

fn open_lock_file(path: &Path) -> Result<File, String> {
    let parent = path.parent().ok_or_else(unconfirmed)?;
    std::fs::create_dir_all(parent).map_err(|_| unconfirmed())?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .mode(0o600)
        .open(path)
        .map_err(|_| unconfirmed())?;
    let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    Ok(file)
}

/// Path to the FIFO waiter ticket queue inside `<data_dir>/locks/`.
fn ticket_queue_dir(data_dir: &Path, runtime: &str) -> PathBuf {
    data_dir
        .join("locks")
        .join(format!("login-{}.queue", canonical(runtime)))
}

static TICKET_SEQ: AtomicU64 = AtomicU64::new(0);

struct TicketGuard {
    path: PathBuf,
    _file: File,
}

impl Drop for TicketGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn create_ticket(queue_dir: &Path, exclusive: bool) -> io::Result<(String, TicketGuard)> {
    make_private_dir(queue_dir).map_err(|_| io::Error::other("queue_dir_unavailable"))?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = TICKET_SEQ.fetch_add(1, Ordering::Relaxed);
    let kind = if exclusive { "ex" } else { "sh" };
    let mut rnd = [0u8; 4];
    let _ = getrandom::fill(&mut rnd);
    let name = format!("{nanos:020}-{seq:010}-{kind}-{}.ticket", hex(&rnd));
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(queue_dir)?;
    let file = create_at(&dir, OsStr::new(&name), 0o600)?;
    // SAFETY: flock on an owned descriptor we just created.
    #[allow(unsafe_code)]
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        let path = queue_dir.join(&name);
        let _ = std::fs::remove_file(&path);
        return Err(io::Error::last_os_error());
    }
    Ok((
        name.clone(),
        TicketGuard {
            path: queue_dir.join(name),
            _file: file,
        },
    ))
}

fn has_live_blocking_ticket(queue_dir: &Path, before_name: Option<&str>, exclusive: bool) -> bool {
    let Ok(read) = std::fs::read_dir(queue_dir) else {
        return false;
    };
    let mut names: Vec<String> = read
        .take(256)
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".ticket"))
        .collect();
    names.sort();
    for name in names {
        if before_name.is_some_and(|me| name.as_str() >= me) {
            break;
        }
        if !exclusive && name.contains("-sh-") {
            continue;
        }
        let path = queue_dir.join(&name);
        let Ok(file) = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)
        else {
            continue;
        };
        // SAFETY: probe flock on a descriptor we just opened.
        #[allow(unsafe_code)]
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            // Kernel proved owner is dead; unlock and reap the stale ticket.
            // SAFETY: release flock on the same descriptor.
            #[allow(unsafe_code)]
            unsafe {
                libc::flock(file.as_raw_fd(), libc::LOCK_UN)
            };
            drop(file);
            let _ = std::fs::remove_file(&path);
            continue;
        }
        return true;
    }
    false
}

/// Acquire the one lock for `(data_dir, runtime)` via a best-effort
/// kernel-locked waiter ticket queue.
///
/// `LockCaller::Probe` NEVER waits out `usage-<vendor>.lock` (prevents self-wait).
/// `LockCaller::Turn` extends its wait to `PROBE_WAIT` when a usage probe holds
/// `usage-<vendor>.lock`. On timeout the error carries
/// `holder=<agent> since=<ts>` with a live `.wefton-pending` record.
///
/// Lock order: a waiter-ticket flock, then the vendor
/// lock; a usage-probe lock (`usage-<vendor>.lock`), then the vendor
/// lock. Never the reverse: nothing holding the vendor lock acquires
/// a usage lock (`usage_probe_running` only probes it and releases it
/// at once). A rights-recheck guard is scoped to the recheck and
/// dropped before any further acquisition: two `flock`s from one
/// process on one file conflict with each other, so holding the
/// recheck across `ensure_fresh`/seed would deny the process its own
/// exclusive request.
pub fn lock_holder(
    data_dir: &Path,
    runtime: &str,
    exclusive: bool,
    wait: Duration,
    caller: LockCaller,
) -> Result<File, String> {
    let file = open_lock_file(&lock_path(data_dir, runtime))?;
    let flag = if exclusive {
        libc::LOCK_EX
    } else {
        libc::LOCK_SH
    };
    let queue_dir = ticket_queue_dir(data_dir, runtime);
    let busy_err = || {
        let held = wefton_login_primary_file(runtime, data_dir)
            .and_then(|holder| read_record(&holder))
            .map_or_else(String::new, |rec| {
                format!(" holder={} since={}", rec.holder, rec.since)
            });
        format!("{IN_USE}{held}")
    };
    if wait.is_zero() {
        if has_live_blocking_ticket(&queue_dir, None, exclusive) {
            return Err(busy_err());
        }
        // SAFETY: flock on an owned descriptor.
        #[allow(unsafe_code)]
        let rc = unsafe { libc::flock(file.as_raw_fd(), flag | libc::LOCK_NB) };
        return if rc == 0 { Ok(file) } else { Err(busy_err()) };
    }
    let ticket = create_ticket(&queue_dir, exclusive).ok();
    let ticket_name = ticket.as_ref().map(|(n, _)| n.as_str());
    let start = Instant::now();
    let mut end = start + wait;
    let mut waited_probe = false;
    // A loan turn waits minutes, not milliseconds: tell it every 30 s who
    // is before it (true words, and a printing waiter is never stall-flagged).
    let narrate = caller == LockCaller::Turn && exclusive && wait >= LOAN_TURN_WAIT;
    let mut told = 0u32;
    loop {
        if !has_live_blocking_ticket(&queue_dir, ticket_name, exclusive) {
            // SAFETY: flock on an owned descriptor.
            #[allow(unsafe_code)]
            let rc = unsafe { libc::flock(file.as_raw_fd(), flag | libc::LOCK_NB) };
            if rc == 0 {
                drop(ticket);
                return Ok(file);
            }
        }
        let now = Instant::now();
        if narrate && now.duration_since(start).as_secs() >= u64::from(told) * 30 + 5 {
            told += 1;
            wefton_foundation::eprintln_clean!("{}", wait_words(data_dir, runtime));
        }
        if now >= end {
            if caller == LockCaller::Turn && !waited_probe && usage_probe_running(data_dir, runtime)
            {
                waited_probe = true;
                end = start + PROBE_WAIT;
                continue;
            }
            drop(ticket);
            return Err(busy_err());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// True words for a turn waiting on an exclusive loan.
fn wait_words(data_dir: &Path, runtime: &str) -> String {
    let tool = canonical(runtime);
    let tool = tool.rsplit('.').next().unwrap_or(tool.as_str());
    let before = wefton_login_primary_file(runtime, data_dir)
        .and_then(|holder| read_record(&holder))
        .map_or_else(|| "another turn".to_owned(), |rec| rec.holder);
    format!(
        "one {tool} turn at a time on this machine, {before} is before you / 這台機器一次只能跑一個 {tool} 回合，{before} 在你前面"
    )
}

/// Why an unaccepted renewal file was kept beside the holder instead of
/// overwriting it or being thrown away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepReason {
    NewShape,
    HalfWritten,
    TooLarge,
    Unreadable,
    HolderChanged,
    HolderRemoved,
}

impl KeepReason {
    pub fn words(self) -> (&'static str, &'static str) {
        match self {
            Self::NewShape => ("unexpected JSON shape", "JSON 格式與原本不同"),
            Self::HalfWritten => ("empty or incomplete file", "檔案為空或不完整"),
            Self::TooLarge => ("larger than 1 MiB limit", "超過 1 MiB 上限"),
            Self::Unreadable => (
                "unsafe link count or unreadable metadata",
                "連結數不安全或無法讀取中繼資料",
            ),
            Self::HolderChanged => (
                "the store changed while the turn ran",
                "回合執行期間存放區中的登入已變更",
            ),
            Self::HolderRemoved => (
                "holder was removed (signed out) while the turn held it",
                "回合借用期間存放區中的登入已被移除（登出）",
            ),
        }
    }
}

/// Typed result of taking back a seat file (exclusive loan or private copy).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TakeBack {
    /// Seat file absent (`NotFound`) or byte-identical to the lent seed.
    /// Seat copy and pending record were removed.
    Unchanged,
    /// Valid renewal atomically written to the holder (`0600`, fsync,
    /// renameat, dirsync). Seat copy and pending record were removed.
    Taken,
    /// Vendor changed the file, not safe to overwrite the holder; bytes
    /// preserved at `path` (`0600`, beside holder, newest 2 kept).
    /// Exclusive loans only; private copies never keep anything beside.
    KeptBeside { path: PathBuf, reason: KeepReason },
    /// The vendor lock stayed busy past the finalize wait: the renewal
    /// (if any) was NOT collected. The seat file and the host-side
    /// record stay in place for the next seed's crash recovery, so the
    /// caller must keep the seat folder. Private copies only.
    Uncollected,
}

/// Typed error from `take_back`; every caller must handle it by type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TakeBackError {
    /// Holder changed out-of-band; the seat's renewal was also kept beside
    /// the holder when possible. Pending record stays until `wefton login`.
    SignInAgain {
        runtime: String,
        kept: Option<PathBuf>,
    },
    /// Could not write the holder or kept-beside file, or could not inspect
    /// the seat folder/file (non-`NotFound`). Seat file and pending record
    /// stay untouched for recovery.
    WriteBackFailed {
        runtime: String,
        detail: &'static str,
    },
}

impl TakeBackError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::SignInAgain { .. } => {
                wefton_contracts::project_autorun::REFUSED_LOGIN_SIGN_IN_AGAIN
            }
            Self::WriteBackFailed { .. } => {
                wefton_contracts::project_autorun::REFUSED_LOGIN_WRITE_BACK_FAILED
            }
        }
    }

    pub fn message(&self) -> String {
        let runtime = match self {
            Self::SignInAgain { runtime, .. } | Self::WriteBackFailed { runtime, .. } => {
                runtime.as_str()
            }
        };
        wefton_contracts::project_autorun::login_refusal_sentence(self.code(), runtime)
            .unwrap_or_else(|| self.code().to_owned())
    }
}

pub fn kept_beside_sentence(runtime: &str, kept_path: &Path, reason: KeepReason) -> String {
    let command = wefton_contracts::runtime_list::aliases::login_command(runtime)
        .unwrap_or("wefton login codex");
    let (en, zh) = reason.words();
    format!(
        "a renewed {runtime} sign-in was kept beside the store at {} ({en}); run `{command}` / 更新後的 {runtime} 登入已保留在存放區旁 {}（{zh}）；請執行 `{command}`",
        kept_path.display(),
        kept_path.display(),
    )
}

/// Exclusive hold for `wefton login` or `wefton login logout`.
///
/// The recovery record (`.wefton-pending`) and any kept-beside copies are
/// cleared ONLY when the caller proves the new sign-in works
/// ([`SignInHold::finish_sign_in`]) or the sign-out actually cleared the
/// holder ([`SignInHold::finish_sign_out`]). Dropping this hold after a
/// cancel, Ctrl+C, failure, or crash leaves the recovery record intact.
pub struct SignInHold {
    _lock: File,
    holder: Option<PathBuf>,
    runtime: String,
    before_fingerprint: Option<String>,
}

impl SignInHold {
    /// Current SHA-256 fingerprint of the holder before the sign-in runs.
    pub fn holder_fingerprint(&self) -> Option<String> {
        self.holder.as_deref().and_then(fingerprint_path)
    }

    /// Clear recovery records and kept-beside files ONLY after the vendor
    /// sign-in succeeded and produced NEW valid `0700`/`0600` holder content
    /// (different fingerprint from before the sign-in ran). The login runs
    /// under the held vendor lock, so afterwards the holder's hash differs
    /// from every running seat's `given`: an old turn can never write its
    /// bytes back over the new login. No second file is written.
    pub fn finish_sign_in(&self, data_dir: &Path) -> bool {
        if check_rights(data_dir, &self.runtime) != Ok(true) {
            return false;
        }
        let after = self.holder_fingerprint();
        if after.is_none() || after == self.before_fingerprint {
            return false;
        }
        if let Some(holder) = &self.holder {
            let _ = std::fs::remove_file(pending_path(holder));
            for kept in list_kept_beside(holder) {
                let _ = std::fs::remove_file(kept);
            }
        }
        true
    }

    /// Clear recovery records and kept-beside files ONLY after the vendor
    /// sign-out succeeded and the holder file is actually gone. The logout
    /// runs under the held vendor lock; afterwards the holder is gone, so
    /// no running or dead seat writes anything anywhere until the next
    /// login. No second file is written.
    pub fn finish_sign_out(&self) {
        let Some(holder) = &self.holder else {
            return;
        };
        let gone = std::fs::symlink_metadata(holder)
            .is_err_and(|err| err.kind() == io::ErrorKind::NotFound);
        if !gone {
            return;
        }
        let _ = std::fs::remove_file(pending_path(holder));
        for kept in list_kept_beside(holder) {
            let _ = std::fs::remove_file(kept);
        }
    }
}

/// Hold the vendor lock exclusively for `wefton login` or `wefton login logout`.
/// Attempts to recover any crashed `.wefton-pending` first, and NEVER drops a
/// pending record whose take-back did not succeed.
pub fn hold_for_sign_in(data_dir: &Path, runtime: &str) -> Result<Option<SignInHold>, String> {
    let Some(v) = facts(runtime) else {
        return Ok(None);
    };
    let lock = lock_holder(data_dir, runtime, true, LOAN_WAIT, LockCaller::SignIn)?;
    let holder = wefton_login_primary_file(runtime, data_dir);
    if v.mode == SeatMode::PrivateCopy
        && let Some(holder_path) = &holder
    {
        // Before the login runs, dead private seats are settled with the
        // same take-back rule, under the lock just taken.
        recover_dead_private_seats(data_dir, v.runtime, holder_path);
    }
    if let Some(holder_path) = &holder
        && let Some(left) = read_record(holder_path)
    {
        match take_back(holder_path, v.runtime, &left) {
            Ok(TakeBack::Unchanged | TakeBack::Taken) => {
                cleanup_probe_seat_root(data_dir, &left.slot.root);
            }
            Ok(TakeBack::KeptBeside { path, reason }) => {
                wefton_foundation::eprintln_clean!(
                    "{}",
                    kept_beside_sentence(v.runtime, &path, reason)
                );
            }
            // A loan take-back never reports this; keep everything if
            // one ever does (the seat stays for the next recovery).
            Ok(TakeBack::Uncollected) => {}
            Err(err) => {
                // Keep `.wefton-pending` intact until `finish_sign_in` or
                // `finish_sign_out` succeeds so a cancel or failure never
                // loses the newest token.
                wefton_foundation::eprintln_clean!("{}", err.message());
            }
        }
    }
    let before_fingerprint = holder.as_deref().and_then(fingerprint_path);
    Ok(Some(SignInHold {
        _lock: lock,
        holder,
        runtime: v.runtime.to_owned(),
        before_fingerprint,
    }))
}

/// Hold the vendor lock shared for a shared-mode turn (agy only).
pub fn lock_for_turn(data_dir: &Path, runtime: &str) -> Result<Option<File>, String> {
    if seat_mode(runtime) != Some(SeatMode::SharedReadOnly) {
        return Ok(None);
    }
    lock_holder(data_dir, runtime, false, PROBE_WAIT, LockCaller::Turn).map(Some)
}

/// Non-blocking exclusive lock for a shared-mode usage probe (agy).
pub fn try_lock_for_probe(data_dir: &Path, runtime: &str) -> Result<Option<File>, &'static str> {
    if seat_mode(runtime) != Some(SeatMode::SharedReadOnly) {
        return Ok(None);
    }
    lock_holder(data_dir, runtime, true, Duration::ZERO, LockCaller::Probe)
        .map(Some)
        .map_err(|_| "usage_probe_sign_in_running")
}

/// Create `<data_dir>/logins` (`0700`), `<data_dir>/logins/<vendor>` (`0700`),
/// and for Muse `<data_dir>/logins/meta.muse/muse` (`0700`), immune to `umask`.
pub fn ensure_private_dir(data_dir: &Path, runtime: &str) -> Result<PathBuf, RightsError> {
    let dir = wefton_login_dir(runtime, data_dir).ok_or_else(|| RightsError {
        reason: BAD_RIGHTS,
        path: data_dir.to_path_buf(),
        cure: "use an absolute data directory and supported runtime".into(),
    })?;
    let logins_root = data_dir.join("logins");
    make_private_dir(&logins_root)?;
    make_private_dir(&dir)?;
    if canonical(runtime).as_str() == "meta.muse" {
        make_private_dir(&dir.join("muse"))?;
    }
    Ok(dir)
}

fn make_private_dir(path: &Path) -> Result<(), RightsError> {
    let uid = current_uid();
    let cure = || format!("chmod 700 {}", path.display());
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() || meta.uid() != uid {
                return Err(RightsError {
                    reason: BAD_RIGHTS,
                    path: path.to_path_buf(),
                    cure: cure(),
                });
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            std::fs::create_dir(path).map_err(|_| RightsError {
                reason: BAD_RIGHTS,
                path: path.to_path_buf(),
                cure: cure(),
            })?;
        }
        Err(_) => {
            return Err(RightsError {
                reason: BAD_RIGHTS,
                path: path.to_path_buf(),
                cure: cure(),
            });
        }
    }
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|_| RightsError {
            reason: BAD_RIGHTS,
            path: path.to_path_buf(),
            cure: cure(),
        })?;
    let meta = dir.metadata().map_err(|_| RightsError {
        reason: BAD_RIGHTS,
        path: path.to_path_buf(),
        cure: cure(),
    })?;
    if meta.uid() != uid || !meta.is_dir() {
        return Err(RightsError {
            reason: BAD_RIGHTS,
            path: path.to_path_buf(),
            cure: cure(),
        });
    }
    if meta.mode() & 0o077 != 0 {
        dir.set_permissions(std::fs::Permissions::from_mode(0o700))
            .map_err(|_| RightsError {
                reason: BAD_RIGHTS,
                path: path.to_path_buf(),
                cure: cure(),
            })?;
    }
    Ok(())
}

/// Harden permissions inside `<data_dir>/logins/<vendor>` after `wefton login`:
/// `0700` on dirs, `0600` on regular files. A symlink in the place of a
/// sign-in file or of a folder above it is refused. Any other symlink is the
/// tool's own (Codex keeps some in `tmp/arg0-linux`): it is never followed.
pub fn harden_login_permissions(data_dir: &Path, runtime: &str) -> Result<(), RightsError> {
    let Some(dir) = wefton_login_dir(runtime, data_dir) else {
        return Ok(());
    };
    if std::fs::symlink_metadata(&dir).is_err() {
        return Ok(());
    }
    harden_tree(&dir, 0, &wefton_login_files(runtime, data_dir))
}

fn harden_tree(dir_path: &Path, depth: usize, sign_in: &[PathBuf]) -> Result<(), RightsError> {
    if depth > 4 {
        return Ok(());
    }
    let uid = current_uid();
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir_path)
        .map_err(|_| RightsError {
            reason: BAD_RIGHTS,
            path: dir_path.to_path_buf(),
            cure: format!("chmod 700 {}", dir_path.display()),
        })?;
    let dmeta = dir.metadata().map_err(|_| RightsError {
        reason: BAD_RIGHTS,
        path: dir_path.to_path_buf(),
        cure: format!("chmod 700 {}", dir_path.display()),
    })?;
    if dmeta.uid() != uid {
        return Err(RightsError {
            reason: BAD_RIGHTS,
            path: dir_path.to_path_buf(),
            cure: format!("chmod 700 {}", dir_path.display()),
        });
    }
    let _ = dir.set_permissions(std::fs::Permissions::from_mode(0o700));
    let Ok(entries) = std::fs::read_dir(dir_path) else {
        return Ok(());
    };
    for entry in entries.take(64).flatten() {
        let path = entry.path();
        // The vendor's own home (`home/`) holds its working files
        // (Grok's runtime, Copilot's cache), not sign-in files: the
        // vendor owns their modes (its binaries stay executable).
        // Wefton created the folder itself, private.
        if depth == 0 && entry.file_name().as_os_str() == "home" {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let link = meta.file_type().is_symlink();
        if link && !sign_in.iter().any(|file| file.starts_with(&path)) {
            continue;
        }
        if link || meta.uid() != uid {
            return Err(RightsError {
                reason: BAD_RIGHTS,
                path: path.clone(),
                cure: format!("rm {}", path.display()),
            });
        }
        if meta.is_dir() {
            harden_tree(&path, depth + 1, sign_in)?;
        } else if meta.is_file() {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
                .open(&path)
                .map_err(|_| RightsError {
                    reason: BAD_RIGHTS,
                    path: path.clone(),
                    cure: format!("chmod 600 {}", path.display()),
                })?;
            let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
        }
    }
    Ok(())
}

/// Check `<data_dir>/logins/<vendor>` permissions and symlinks.
/// Returns `Ok(false)` when not signed in yet, `Ok(true)` when at least one
/// regular sign-in file is present with valid `0700`/`0600` rights, and
/// `Err(RightsError)` with an exact `chmod` cure when rights are too wide or
/// a symlink is encountered.
pub fn check_rights(data_dir: &Path, runtime: &str) -> Result<bool, RightsError> {
    let Some(dir) = wefton_login_dir(runtime, data_dir) else {
        return Ok(false);
    };
    let logins_root = data_dir.join("logins");
    if !check_dir_if_exists(&logins_root)? {
        return Ok(false);
    }
    if !check_dir_if_exists(&dir)? {
        return Ok(false);
    }
    if canonical(runtime).as_str() == "meta.muse" && !check_dir_if_exists(&dir.join("muse"))? {
        return Ok(false);
    }
    let mut found = false;
    for path in wefton_login_files(runtime, data_dir) {
        match open_checked_holder(&path)? {
            Some((_file, meta)) if meta.len() > 0 => found = true,
            Some(_) => {}
            None => {}
        }
    }
    Ok(found)
}

fn check_dir_if_exists(path: &Path) -> Result<bool, RightsError> {
    let uid = current_uid();
    let cure = || format!("chmod 700 {}", path.display());
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(_) => {
            return Err(RightsError {
                reason: BAD_RIGHTS,
                path: path.to_path_buf(),
                cure: cure(),
            });
        }
    };
    let meta = file.metadata().map_err(|_| RightsError {
        reason: BAD_RIGHTS,
        path: path.to_path_buf(),
        cure: cure(),
    })?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(RightsError {
            reason: BAD_RIGHTS,
            path: path.to_path_buf(),
            cure: cure(),
        });
    }
    Ok(true)
}

/// Open a sign-in file once with `O_NOFOLLOW | O_NONBLOCK`, checking owner,
/// regular type, link count, `0600`-compatible mode, and max size on that exact
/// handle.
pub fn open_checked_holder(path: &Path) -> Result<Option<(File, std::fs::Metadata)>, RightsError> {
    let uid = current_uid();
    let cure = || {
        let dir_part = path
            .parent()
            .map_or_else(String::new, |p| format!("chmod 700 {} && ", p.display()));
        format!("{dir_part}chmod 600 {}", path.display())
    };
    if let Some(parent) = path.parent()
        && !check_dir_if_exists(parent)?
    {
        return Ok(None);
    }
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {
            return Err(RightsError {
                reason: BAD_RIGHTS,
                path: path.to_path_buf(),
                cure: cure(),
            });
        }
    };
    let meta = file.metadata().map_err(|_| RightsError {
        reason: BAD_RIGHTS,
        path: path.to_path_buf(),
        cure: cure(),
    })?;
    if !meta.is_file()
        || meta.uid() != uid
        || meta.nlink() != 1
        || meta.mode() & 0o077 != 0
        || meta.len() > MAX_SEED_BYTES
    {
        return Err(RightsError {
            reason: BAD_RIGHTS,
            path: path.to_path_buf(),
            cure: cure(),
        });
    }
    Ok(Some((file, meta)))
}

/// Read a checked holder file through a single open handle (bounded).
pub fn read_holder_checked(path: &Path) -> Result<Option<(Vec<u8>, std::fs::Metadata)>, String> {
    let Some((file, meta)) = open_checked_holder(path).map_err(|e| e.message())? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(MAX_SEED_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unconfirmed())?;
    if bytes.len() as u64 > MAX_SEED_BYTES {
        return Err(unconfirmed());
    }
    Ok(Some((bytes, meta)))
}

/// SHA-256 hex fingerprint of the holder file's content (never returns token bytes).
/// Opened with `O_NOFOLLOW`, validated on the same descriptor, bounded to `MAX_SEED_BYTES`.
pub fn fingerprint_for(data_dir: &Path, runtime: &str) -> Option<String> {
    let path = wefton_login_primary_file(runtime, data_dir)?;
    fingerprint_path(&path)
}

pub(crate) fn fingerprint_path(path: &Path) -> Option<String> {
    let (file, meta) = open_checked_holder(path).ok()??;
    if !meta.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_SEED_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_SEED_BYTES {
        return None;
    }
    Some(hex(&Sha256::digest(&bytes)))
}

/// True when the holder file is non-empty plain JSON object.
pub fn holder_is_plain_json(data_dir: &Path, runtime: &str) -> Option<bool> {
    let path = wefton_login_primary_file(runtime, data_dir)?;
    let (bytes, _) = read_holder_checked(&path).ok()??;
    Some(matches!(
        sign_in_json_for_runtime(runtime, &bytes),
        Ok(serde_json::Value::Object(map)) if !map.is_empty()
    ))
}

/// Unknown refresh-token field names (keys only, never values) across holder files.
pub fn holder_unknown_refresh(data_dir: &Path, runtime: &str) -> Vec<String> {
    let mut out = Vec::new();
    for path in wefton_login_files(runtime, data_dir) {
        if let Ok(Some((bytes, _))) = read_holder_checked(&path) {
            out.extend(unknown_refresh_names(runtime, &bytes));
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Reads a sign-in file as strict JSON, with the one reviewed exception:
/// Copilot rewrites its `config.json` with `//` banner lines above the
/// JSON (seen with 1.0.104 and with 1.0.128), so for `github.copilot`
/// only, leading `//` lines are skipped before the strict parse. A
/// strict-JSON vendor (Muse, Grok) never has a line skipped: a
/// comment-led renewal is foreign and fails the read.
fn sign_in_json_for_runtime(runtime: &str, bytes: &[u8]) -> serde_json::Result<serde_json::Value> {
    match serde_json::from_slice(bytes) {
        Ok(value) => Ok(value),
        Err(error) => {
            if runtime != "github.copilot" {
                return Err(error);
            }
            let mut rest = bytes;
            loop {
                let line_end = rest
                    .iter()
                    .position(|b| *b == b'\n')
                    .map_or(rest.len(), |i| i + 1);
                let (line, after) = rest.split_at(line_end);
                let no_nl = line.strip_suffix(b"\n").unwrap_or(line);
                let trimmed = no_nl.strip_suffix(b"\r").unwrap_or(no_nl);
                if !trimmed.starts_with(b"//") {
                    break;
                }
                rest = after;
                if rest.is_empty() {
                    break;
                }
            }
            if rest.len() == bytes.len() || rest.is_empty() {
                return Err(error);
            }
            serde_json::from_slice(rest).map_err(|_| error)
        }
    }
}

/// Reads bytes that are always strict JSON, never a vendor's file: our own
/// pending record, or a static-key shape check.
fn sign_in_json(bytes: &[u8]) -> serde_json::Result<serde_json::Value> {
    serde_json::from_slice(bytes)
}

/// Check whether `bytes` is positively a static `api_key`-only Muse holder.
pub fn is_static_api_key_only(bytes: &[u8]) -> bool {
    let Ok(value) = sign_in_json(bytes) else {
        return false;
    };
    fn ends_or_renews(flat: &str) -> bool {
        flat.contains("token")
            || flat.contains("refresh")
            || flat.contains("oauth")
            || flat.contains("expir")
            || flat == "exp"
            || flat == "iat"
    }
    fn walk(value: &serde_json::Value, api_key: &mut bool, bad: &mut bool) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, value) in map {
                    let flat = flat_key(key);
                    if flat == "apikey" {
                        if matches!(value, serde_json::Value::String(text) if !text.is_empty()) {
                            *api_key = true;
                        }
                    } else if ends_or_renews(&flat) {
                        *bad = true;
                    }
                    walk(value, api_key, bad);
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    walk(item, api_key, bad);
                }
            }
            _ => {}
        }
    }
    let (mut api_key, mut bad) = (false, false);
    walk(&value, &mut api_key, &mut bad);
    api_key && !bad
}

fn flat_key(key: &str) -> String {
    key.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase()
}

/// Unknown refresh field names (any key containing both `refresh` and `token` except `refreshtoken`).
pub fn unknown_refresh_names(runtime: &str, bytes: &[u8]) -> Vec<String> {
    let Ok(value) = sign_in_json_for_runtime(runtime, bytes) else {
        return Vec::new();
    };
    fn walk(value: &serde_json::Value, out: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, value) in map {
                    let flat = flat_key(key);
                    if flat.contains("refresh") && flat.contains("token") && flat != "refreshtoken"
                    {
                        out.push(key.clone());
                    }
                    walk(value, out);
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    walk(item, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(&value, &mut out);
    out.sort();
    out.dedup();
    out
}

/// Empty every `refreshtoken` string value at any JSON depth.
pub fn strip_refresh_bytes(runtime: &str, name: &str, bytes: &[u8]) -> Vec<u8> {
    let unknown = unknown_refresh_names(runtime, bytes);
    if !unknown.is_empty() {
        wefton_foundation::eprintln_clean!(
            "the {runtime} sign-in in {name} carries a refresh field under an unknown name ({}); it is left as is / {runtime} 登入在 {name} 有未知名稱的更新欄位（{}）；按原樣保留",
            unknown.join(", "),
            unknown.join(", ")
        );
    }
    if !is_stripped_copy(runtime) {
        return bytes.to_vec();
    }
    fn strip(value: &mut serde_json::Value) -> bool {
        let mut found = false;
        match value {
            serde_json::Value::Object(map) => {
                for (key, value) in map.iter_mut() {
                    if flat_key(key) == "refreshtoken" && value.is_string() {
                        *value = serde_json::Value::String(String::new());
                        found = true;
                    } else {
                        found |= strip(value);
                    }
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    found |= strip(item);
                }
            }
            _ => {}
        }
        found
    }
    if let Ok(mut value) = sign_in_json_for_runtime(runtime, bytes)
        && strip(&mut value)
        && let Ok(stripped) = serde_json::to_vec(&value)
    {
        return stripped;
    }
    bytes.to_vec()
}

/// Recursively find the token expiry stated in the holder file (bounded, `O_NOFOLLOW`).
pub fn stated_expiry_of(runtime: &str, path: &Path) -> Option<SystemTime> {
    let (file, meta) = open_checked_holder(path).ok()??;
    let mut bytes = Vec::new();
    file.take(MAX_SEED_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_SEED_BYTES {
        return None;
    }
    let value = sign_in_json_for_runtime(runtime, &bytes).ok()?;
    if let Some(end) = find_sign_in_time(&value, &["expiresat", "expiry"]) {
        return Some(end);
    }
    fn find_u64(value: &serde_json::Value, key: &str) -> Option<u64> {
        match value {
            serde_json::Value::Object(map) => {
                for (k, v) in map {
                    if flat_key(k) == key
                        && let Some(n) = v.as_u64()
                    {
                        return Some(n);
                    }
                }
                map.values().find_map(|v| find_u64(v, key))
            }
            _ => None,
        }
    }
    find_u64(&value, "expiresin").and_then(|secs| {
        meta.modified()
            .ok()
            .and_then(|base| base.checked_add(Duration::from_secs(secs)))
    })
}

/// First stated time under any of `names` (nested objects included).
fn find_sign_in_time(value: &serde_json::Value, names: &[&str]) -> Option<SystemTime> {
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                let flat = flat_key(k);
                if names.contains(&flat.as_str())
                    && let Some(t) = parse_time(v)
                {
                    return Some(t);
                }
            }
            for v in map.values() {
                if let Some(t) = find_sign_in_time(v, names) {
                    return Some(t);
                }
            }
            None
        }
        serde_json::Value::Array(items) => items.iter().find_map(|v| find_sign_in_time(v, names)),
        _ => None,
    }
}

fn parse_time(value: &serde_json::Value) -> Option<SystemTime> {
    match value {
        serde_json::Value::Number(n) => n
            .as_u64()
            .and_then(|s| UNIX_EPOCH.checked_add(Duration::from_secs(s))),
        serde_json::Value::String(text) => parse_rfc3339(text),
        _ => None,
    }
}

fn parse_rfc3339(text: &str) -> Option<SystemTime> {
    if text.len() > 64 {
        return None;
    }
    let b = text.as_bytes();
    if b.get(4) != Some(&b'-')
        || b.get(7) != Some(&b'-')
        || b.get(10) != Some(&b'T')
        || b.get(13) != Some(&b':')
        || b.get(16) != Some(&b':')
    {
        return None;
    }
    let year: i64 = text.get(0..4)?.parse().ok()?;
    let month: i64 = text.get(5..7)?.parse().ok()?;
    let day: i64 = text.get(8..10)?.parse().ok()?;
    let hour: i64 = text.get(11..13)?.parse().ok()?;
    let minute: i64 = text.get(14..16)?.parse().ok()?;
    let second: i64 = text.get(17..19)?.parse().ok()?;
    if !(1970..=2100).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let leap = |y: i64| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let mut days = 0i64;
    for y in 1970..year {
        days += if leap(y) { 366 } else { 365 };
    }
    let lengths = [
        31,
        28 + i64::from(leap(year)),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    for m in 0..(month - 1) {
        days += lengths[m as usize];
    }
    days += day - 1;
    let mut stamp = days * 86_400 + hour * 3600 + minute * 60 + second;
    let mut tail = text.get(19..).unwrap_or_default();
    if let Some(rest) = tail.strip_prefix('.') {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        tail = rest.get(digits..).unwrap_or_default();
    }
    if tail != "Z" && !tail.is_empty() {
        if tail.len() == 6
            && (tail.as_bytes()[0] == b'+' || tail.as_bytes()[0] == b'-')
            && tail.as_bytes()[3] == b':'
        {
            let h: i64 = tail.get(1..3)?.parse().ok()?;
            let m: i64 = tail.get(4..6)?.parse().ok()?;
            if h > 14 || m > 59 {
                return None;
            }
            let shift = h * 3600 + m * 60;
            stamp += if tail.as_bytes()[0] == b'+' {
                -shift
            } else {
                shift
            };
        } else {
            return None;
        }
    }
    UNIX_EPOCH.checked_add(Duration::from_secs(stamp.max(0) as u64))
}

fn kept_beside_status_sentence(runtime: &str, kept_path: &Path) -> String {
    let command = wefton_contracts::runtime_list::aliases::login_command(runtime)
        .unwrap_or("wefton login codex");
    format!(
        "an unaccepted renewal was kept beside wefton's store at {}; run `{command}` / 未接受的更新已保留在 wefton 存放區旁 {}；請執行 `{command}`",
        kept_path.display(),
        kept_path.display(),
    )
}

/// Strictly read-only inspection of any leftover pending record or kept-beside
/// renewal when no kernel lock is held. Returns `(attention_sentence, needs_sign_in)`.
fn read_only_attention(
    holder_path: &Path,
    runtime: &str,
    renewing: bool,
) -> (Option<String>, bool) {
    use wefton_contracts::project_autorun::{
        REFUSED_LOGIN_SIGN_IN_AGAIN, REFUSED_LOGIN_WRITE_BACK_FAILED, login_refusal_sentence,
    };
    if !renewing && pending_path(holder_path).symlink_metadata().is_ok() {
        let write_back = || {
            (
                login_refusal_sentence(REFUSED_LOGIN_WRITE_BACK_FAILED, runtime),
                true,
            )
        };
        let sign_in_again = || {
            (
                login_refusal_sentence(REFUSED_LOGIN_SIGN_IN_AGAIN, runtime),
                true,
            )
        };
        let Some(rec) = read_record(holder_path) else {
            return write_back();
        };
        let dir = match open_existing_seat_folder(
            &rec.slot.root,
            &rec.slot.home_in_root,
            &rec.slot.folder,
        ) {
            Ok(dir) => dir,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return (None, false),
            Err(_) => return write_back(),
        };
        let mut file = match open_at(
            &dir,
            OsStr::new(&rec.slot.name),
            libc::O_RDONLY | libc::O_NONBLOCK,
        ) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return (None, false),
            Err(_) => return write_back(),
        };
        let Ok(meta) = file.metadata() else {
            return write_back();
        };
        if meta.uid() != current_uid() || !meta.is_file() || meta.nlink() != 1 {
            return write_back();
        }
        let mut bytes = Vec::new();
        if (&mut file)
            .take(MAX_SEED_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
        {
            return write_back();
        }
        let changed =
            bytes.len() as u64 > MAX_SEED_BYTES || hex(&Sha256::digest(&bytes)) != rec.seed_sha256;
        if changed {
            let holder_changed = matches!(
                read_holder_checked(holder_path),
                Ok(Some((current, _))) if hex(&Sha256::digest(&current)) != rec.seed_sha256
            );
            return if holder_changed {
                sign_in_again()
            } else {
                write_back()
            };
        }
        return (None, false);
    }
    if let Some(newest_kept) = list_kept_beside(holder_path).into_iter().next() {
        return (
            Some(kept_beside_status_sentence(runtime, &newest_kept)),
            false,
        );
    }
    (None, false)
}

/// Non-secret status for `wefton login status --json`.
/// Only reports `holder`/`since` when the kernel `flock` is actually held,
/// so a crashed seat never appears live.
pub fn holder_status(data_dir: &Path, runtime: &str) -> HolderStatus {
    let way = way_words(runtime);
    let renewing = lock_is_held(data_dir, runtime);
    let rights_error = check_rights(data_dir, runtime).err().map(|e| e.message());
    let holder_path = wefton_login_primary_file(runtime, data_dir);
    let changed = holder_path.as_deref().and_then(|p| {
        open_checked_holder(p)
            .ok()??
            .1
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs())
    });
    let ends = holder_path
        .as_deref()
        .and_then(|path| stated_expiry_of(runtime, path))
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs());
    let (holder, since) = if renewing {
        match holder_path.as_deref().and_then(read_record) {
            Some(rec) => (Some(rec.holder), Some(rec.since)),
            None => (None, None),
        }
    } else {
        (None, None)
    };
    let (attention, attention_needs_sign_in) = holder_path
        .as_deref()
        .map_or((None, false), |p| read_only_attention(p, runtime, renewing));
    let state = if renewing {
        LoginState::Renewing
    } else if rights_error.is_some() || changed.is_none() || attention_needs_sign_in {
        LoginState::SignInNeeded
    } else {
        LoginState::SignedIn
    };
    HolderStatus {
        state,
        way,
        changed,
        ends,
        holder,
        since,
        rights_error,
        attention,
    }
}

/// One seat's seeded copy or exclusive loan. Intentionally NOT `Clone`;
/// `collect()` runs at most once so a delayed drop can never delete a newer
/// seat's live copy.
#[derive(Debug)]
pub struct SeededLogin {
    collected: Arc<AtomicBool>,
    outcome: std::sync::Mutex<Option<Result<TakeBack, TakeBackError>>>,
    kind: SeedKind,
}

#[derive(Debug)]
enum SeedKind {
    Copy {
        slots: Vec<SeatSlot>,
    },
    Loan {
        id: String,
        runtime: String,
        holder: PathBuf,
        slot: SeatSlot,
        lock: std::sync::Mutex<Option<File>>,
    },
    Private {
        sync: PrivateSync,
    },
}

/// One private seat's take-back state: what the seat was given lives in
/// a host-side record beside the holder (never in the seat), and a tick
/// every few seconds takes a renewal back into the holder (collect
/// only: the seat's file is never written, no seat is ever pushed to).
#[derive(Debug, Clone)]
struct PrivateSync {
    shared: Arc<PrivateShared>,
}

#[derive(Debug)]
struct PrivateShared {
    slot: SeatSlot,
    holder: PathBuf,
    data_dir: PathBuf,
    runtime: String,
    record_id: String,
    /// Who seeded this seat: a probe stays a probe in every lock wait
    /// (10 s, never extended behind its own usage lock).
    caller: LockCaller,
    stop: Arc<AtomicBool>,
    /// Set by the final sync when the vendor lock stayed busy past its
    /// wait: the renewal (if any) was not collected.
    final_busy: AtomicBool,
    /// The seat's liveness lock (`<id>.lock`), held from seed to collect;
    /// the kernel releases it on crash, which is how the next seed finds
    /// dead seats. Never replaced while the seat runs.
    lock_file: std::sync::Mutex<Option<File>>,
    /// The sync thread, joined at collect so it can never write back
    /// after the seat was collected.
    thread: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
}

/// Seconds between take-back ticks of one running private seat.
const SYNC_EVERY: Duration = Duration::from_secs(2);

impl PrivateSync {
    fn run(&self) -> Result<TakeBack, TakeBackError> {
        self.run_final(false)
    }

    fn run_final(&self, finalize: bool) -> Result<TakeBack, TakeBackError> {
        sync_private_seat(&self.shared, finalize)
    }
}

/// One host-side seat record: where the seat file is, and the SHA-256
/// of the bytes the seat was given. Written at seed (before the seat
/// file), `given` renewed only by this seat's own take-back, removed at
/// collect. Never in the seat. No generation, no second file.
#[derive(Debug, Clone)]
struct SeatRecord {
    id: String,
    runtime: String,
    root: PathBuf,
    home_in_root: PathBuf,
    folder: String,
    name: String,
    given_sha256: String,
}

fn seats_dir(holder: &Path) -> Option<PathBuf> {
    holder.parent().map(|dir| dir.join(SEATS_DIR_NAME))
}

fn record_path(holder: &Path, id: &str) -> Option<PathBuf> {
    seats_dir(holder).map(|dir| dir.join(format!("{id}.json")))
}

fn record_lock_path(holder: &Path, id: &str) -> Option<PathBuf> {
    seats_dir(holder).map(|dir| dir.join(format!("{id}.lock")))
}

fn write_seat_record(holder: &Path, record: &SeatRecord) -> io::Result<()> {
    let dir = seats_dir(holder).ok_or_else(|| io::Error::other("seats_dir_unavailable"))?;
    make_private_dir(&dir).map_err(|err| io::Error::other(err.message()))?;
    let path = dir.join(format!("{}.json", record.id));
    let doc = serde_json::json!({
        "v": 2,
        "runtime": record.runtime,
        "root": record.root.to_string_lossy(),
        "home_in_root": record.home_in_root.to_string_lossy(),
        "folder": record.folder,
        "name": record.name,
        "given_sha256": record.given_sha256,
    });
    let bytes = serde_json::to_vec(&doc).map_err(io::Error::other)?;
    write_holder_atomic(&path, &bytes, 0o600, &record.id)
}

fn read_seat_record(path: &Path, runtime: &str) -> Option<SeatRecord> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.uid() != current_uid() || meta.len() > MAX_RECORD_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_RECORD_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return None;
    }
    let value = sign_in_json(&bytes).ok()?;
    let text = |k: &str| value.get(k)?.as_str().map(str::to_owned);
    // Only the present record shape is read: anything older is not a
    // record (wefton is not released; no older form is ever read).
    if value.get("v")?.as_u64()? != 2 {
        return None;
    }
    if text("runtime")?.as_str() != runtime {
        return None;
    }
    let folder = text("folder")?;
    let name = text("name")?;
    if folder.is_empty() || name.is_empty() || name.contains('/') || name.contains("..") {
        return None;
    }
    if Path::new(&folder)
        .components()
        .any(|part| part.as_os_str() == "..")
    {
        return None;
    }
    let root = PathBuf::from(text("root")?);
    if !root.is_absolute() {
        return None;
    }
    let id = path.file_stem()?.to_string_lossy().into_owned();
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let home_in_root = PathBuf::from(text("home_in_root")?);
    if home_in_root
        .components()
        .any(|part| part.as_os_str() == "..")
    {
        return None;
    }
    let given_sha256 = text("given_sha256")?;
    if given_sha256.len() != 64 || !given_sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(SeatRecord {
        id,
        runtime: runtime.to_owned(),
        root,
        home_in_root,
        folder,
        name,
        given_sha256,
    })
}

/// True while the seat that owns `id` runs: its liveness lock is held.
/// A missing lock file, or one the kernel hands out, means the owner is
/// dead (or never started); only the kernel answers, never clocks.
fn seat_is_live(holder: &Path, id: &str) -> bool {
    let Some(path) = record_lock_path(holder, id) else {
        return false;
    };
    let Ok(file) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
    else {
        return false;
    };
    // SAFETY: flock on a descriptor just opened.
    #[allow(unsafe_code)]
    let free = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if free != 0 {
        return true;
    }
    // SAFETY: release the flock just acquired on the same descriptor.
    #[allow(unsafe_code)]
    unsafe {
        libc::flock(file.as_raw_fd(), libc::LOCK_UN);
    }
    false
}

fn remove_seat_record(holder: &Path, id: &str) {
    if let Some(dir) = seats_dir(holder) {
        let _ = std::fs::remove_file(dir.join(format!("{id}.json")));
        let _ = std::fs::remove_file(dir.join(format!("{id}.lock")));
    }
}

/// True when `bytes` is a whole sign-in file for `runtime`, by the
/// vendor's NAMED fields (never a token-shaped string at any depth):
/// - Muse: `schema_version` with `providers.meta` carrying a non-empty
///   `access_token` or `refresh_token`.
/// - Grok: a top-level object with a non-empty `access_token` or
///   `refresh_token` (strict JSON, never a comment line).
/// - Copilot: a top-level object with a non-empty `access_token` or
///   `refresh_token`, or an `authTokens` map with at least one entry
///   carrying a non-empty `token` (leading `//` banner lines skipped).
///
/// Anything else (another shape, a token under an unknown path such as
/// `{"junk": [{"access_token": ...}]}`, comments for a strict vendor, a
/// half write) is never taken back. Unknown vendors fail closed.
fn seat_bytes_are_whole_sign_in(runtime: &str, bytes: &[u8]) -> bool {
    fn non_empty(value: &serde_json::Value, key: &str) -> bool {
        value.get(key).is_some_and(
            |token| matches!(token, serde_json::Value::String(text) if !text.is_empty()),
        )
    }
    let Ok(value) = sign_in_json_for_runtime(runtime, bytes) else {
        return false;
    };
    if !matches!(value, serde_json::Value::Object(_)) {
        return false;
    }
    match runtime {
        "meta.muse" => {
            value.get("schema_version").is_some()
                && value
                    .get("providers")
                    .and_then(|providers| providers.get("meta"))
                    .is_some_and(|meta| {
                        non_empty(meta, "access_token") || non_empty(meta, "refresh_token")
                    })
        }
        "xai.grok" => non_empty(&value, "access_token") || non_empty(&value, "refresh_token"),
        "github.copilot" => {
            non_empty(&value, "access_token")
                || non_empty(&value, "refresh_token")
                || value
                    .get("authTokens")
                    .and_then(|tokens| tokens.as_object())
                    .is_some_and(|tokens| tokens.values().any(|entry| non_empty(entry, "token")))
        }
        _ => false,
    }
}

/// Write a seat file atomically (unique `0600` temp file, `sync_all`,
/// `renameat`, `dir.sync_all`), so readers see the old or the new whole
/// file, never `ENOENT` or a torn one.
fn write_seat_file_atomic(dir: &File, name: &str, bytes: &[u8], id: &str) -> io::Result<()> {
    let temp = format!("{name}.wefton-new.{id}");
    match unlink_at(dir, OsStr::new(&temp)) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let written = (|| -> io::Result<()> {
        let mut file = create_at(dir, OsStr::new(&temp), 0o600)?;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        rename_at(dir, OsStr::new(&temp), OsStr::new(name))?;
        dir.sync_all()
    })();
    if written.is_err() {
        let _ = unlink_at(dir, OsStr::new(&temp));
    }
    written
}

#[derive(Debug, Clone)]
struct SeatSlot {
    root: PathBuf,
    home_in_root: PathBuf,
    folder: String,
    name: String,
}

impl SeededLogin {
    /// Release the seat's copy (or hand back an exclusive loan with checks
    /// before removing the copy and unlocking). Idempotent; subsequent calls
    /// return the cached typed result.
    pub fn collect(&self) -> Result<TakeBack, TakeBackError> {
        if self.collected.swap(true, Ordering::AcqRel) {
            return self
                .outcome
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .unwrap_or(Ok(TakeBack::Unchanged));
        }
        let result = match &self.kind {
            SeedKind::Copy { slots } => {
                for slot in slots {
                    collect_one(&slot.root, &slot.home_in_root, &slot.folder, &slot.name);
                }
                Ok(TakeBack::Unchanged)
            }
            SeedKind::Private { sync } => collect_private(&sync.shared),
            SeedKind::Loan {
                id,
                runtime,
                holder,
                slot,
                lock,
            } => {
                let res = match read_record(holder) {
                    Some(rec) if &rec.id == id => match take_back(holder, runtime, &rec) {
                        Ok(TakeBack::Unchanged) => Ok(TakeBack::Unchanged),
                        Ok(TakeBack::Taken) => Ok(TakeBack::Taken),
                        Ok(TakeBack::KeptBeside { path, reason }) => {
                            wefton_foundation::eprintln_clean!(
                                "{}",
                                kept_beside_sentence(runtime, &path, reason)
                            );
                            Ok(TakeBack::KeptBeside { path, reason })
                        }
                        // A loan take-back never reports this.
                        Ok(TakeBack::Uncollected) => Ok(TakeBack::Uncollected),
                        Err(err) => {
                            wefton_foundation::eprintln_clean!("{}", err.message());
                            Err(err)
                        }
                    },
                    Some(_) => Ok(TakeBack::Unchanged),
                    None => {
                        collect_one(&slot.root, &slot.home_in_root, &slot.folder, &slot.name);
                        Ok(TakeBack::Unchanged)
                    }
                };
                if let Ok(mut guard) = lock.lock() {
                    guard.take();
                }
                res
            }
        };
        if let Ok(mut guard) = self.outcome.lock() {
            *guard = Some(result.clone());
        }
        result
    }
}

impl Drop for SeededLogin {
    fn drop(&mut self) {
        let _ = self.collect();
    }
}

/// Stop the tick thread, join it, run the final take-back, and remove
/// the seat file with the seat's host-side record. When the vendor lock
/// stays busy past [`FINALIZE_WAIT`], the seat file and the record stay
/// in place (the liveness lock is released) so the next seed's crash
/// recovery settles the renewal instead of silently dropping it, and the
/// caller is told so ([`TakeBack::Uncollected`]) to keep the seat folder.
fn collect_private(shared: &PrivateShared) -> Result<TakeBack, TakeBackError> {
    shared.stop.store(true, Ordering::Release);
    if let Ok(mut thread) = shared.thread.lock()
        && let Some(handle) = thread.take()
    {
        let _ = handle.join();
    }
    let res = sync_private_seat(shared, true);
    let busy_left = matches!(res, Ok(TakeBack::Unchanged)) && sync_lock_was_busy(shared);
    if busy_left {
        if let Ok(mut lock) = shared.lock_file.lock() {
            lock.take();
        }
        return Ok(TakeBack::Uncollected);
    }
    collect_one(
        &shared.slot.root,
        &shared.slot.home_in_root,
        &shared.slot.folder,
        &shared.slot.name,
    );
    remove_seat_record(&shared.holder, &shared.record_id);
    if let Ok(mut lock) = shared.lock_file.lock() {
        lock.take();
    }
    res
}

/// True when the final sync could not take the vendor lock in time: the
/// caller leaves the seat file and the record for crash recovery. The
/// final sync records the fact on the shared state.
fn sync_lock_was_busy(shared: &PrivateShared) -> bool {
    shared.final_busy.load(Ordering::Acquire)
}

impl SeededLogin {
    /// Crash-test hook: stop and join the sync thread and release the
    /// seat's liveness lock WITHOUT collecting, so the seat file and the
    /// host-side record stay exactly as a SIGKILLed turn would leave them.
    /// The caller then forgets the guard (`std::mem::forget`).
    #[cfg(test)]
    pub(crate) fn abandon_without_collect(&self) {
        if let SeedKind::Private { sync } = &self.kind {
            sync.shared.stop.store(true, Ordering::Release);
            if let Ok(mut thread) = sync.shared.thread.lock()
                && let Some(handle) = thread.take()
            {
                let _ = handle.join();
            }
            if let Ok(mut lock) = sync.shared.lock_file.lock() {
                lock.take();
            }
        }
    }
}

/// Seed a turn's seat from `<data_dir>/logins/<runtime>/`.
pub fn seed_for_turn(
    root: &Path,
    home_in_root: &Path,
    data_dir: &Path,
    runtime: &str,
    agent_id: &str,
) -> Result<Option<SeededLogin>, String> {
    seed_inner(
        root,
        home_in_root,
        data_dir,
        runtime,
        agent_id,
        LockCaller::Turn,
    )
}

/// Seed a usage probe's seat from `<data_dir>/logins/<runtime>/`: a probe
/// stays a probe in every wait (10 s, never extended behind its own
/// `usage-<vendor>.lock`).
pub fn seed_for_probe(
    root: &Path,
    home_in_root: &Path,
    data_dir: &Path,
    runtime: &str,
) -> Result<Option<SeededLogin>, String> {
    seed_inner(
        root,
        home_in_root,
        data_dir,
        runtime,
        "usage-probe",
        LockCaller::Probe,
    )
}

/// Seed a single-file seat (used by `acp_discovery` probe).
pub fn seed_file_as(
    root: &Path,
    home_in_root: &Path,
    data_dir: &Path,
    runtime: &str,
    holder_name: &str,
) -> Result<Option<SeededLogin>, String> {
    seed_inner(
        root,
        home_in_root,
        data_dir,
        runtime,
        holder_name,
        LockCaller::Probe,
    )
}

fn seed_inner(
    root: &Path,
    home_in_root: &Path,
    data_dir: &Path,
    runtime: &str,
    holder_name: &str,
    caller: LockCaller,
) -> Result<Option<SeededLogin>, String> {
    let Some(v) = facts(runtime) else {
        return Ok(None);
    };
    match v.mode {
        // No vendor lock and no renewal writer for this mode; the
        // check stays exactly where it was.
        SeatMode::SharedReadOnly => {
            check_rights(data_dir, v.runtime).map_err(|err| err.reason)?;
            Ok(None)
        }
        SeatMode::PrivateCopy => {
            let holder = wefton_login_primary_file(v.runtime, data_dir).ok_or_else(unconfirmed)?;
            // The whole seeding runs under the short exclusive vendor
            // lock with a bounded wait: dead seats are settled, the
            // holder is read, and the record lands before the seat file,
            // so a concurrent seed or take-back can neither skip the
            // recovery nor pair read bytes with a moved holder, and no
            // sweep can reap the liveness lock before the record lands.
            // Past the wait the seed is refused busy (transient: the
            // runner tries again; a probe stands its last reading down).
            let wait = if caller == LockCaller::Probe {
                FINALIZE_WAIT
            } else {
                LOAN_WAIT
            };
            let _take = lock_holder(data_dir, v.runtime, true, wait, caller)?;
            // The rights check runs UNDER the per-account vendor lock:
            // a concurrent outside renewal replaces the holder file,
            // and judging it before the lock sees it half done
            // and can falsely refuse it for bad permissions.
            check_rights(data_dir, v.runtime).map_err(|err| err.reason)?;
            recover_dead_private_seats(data_dir, v.runtime, &holder);
            let given = read_holder_checked(&holder)?
                .map(|(bytes, _)| bytes)
                .unwrap_or_default();
            let seat = v.seat_files.first().ok_or_else(unconfirmed)?;
            let slot = SeatSlot {
                root: root.to_path_buf(),
                home_in_root: home_in_root.to_path_buf(),
                folder: seat.folder.to_owned(),
                name: seat.name.to_owned(),
            };
            let record_id = random_hex16()?;
            // The host-side record is best effort: a seat seeds even when
            // no store folder exists yet (never signed in) or the record
            // cannot be written; such a seat never takes anything back.
            let lock_file = (|| -> Option<File> {
                let seats = seats_dir(&holder)?;
                make_private_dir(&seats).ok()?;
                // The liveness lock first: whoever sees the record
                // afterwards sees a live owner, never a half-seeded seat.
                let lock_file = OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .write(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                    .mode(0o600)
                    .open(seats.join(format!("{record_id}.lock")))
                    .ok()?;
                let _ = lock_file.set_permissions(std::fs::Permissions::from_mode(0o600));
                // SAFETY: flock on a descriptor just opened.
                #[allow(unsafe_code)]
                if unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX) } != 0 {
                    return None;
                }
                let record = SeatRecord {
                    id: record_id.clone(),
                    runtime: v.runtime.to_owned(),
                    root: slot.root.clone(),
                    home_in_root: slot.home_in_root.clone(),
                    folder: slot.folder.clone(),
                    name: slot.name.clone(),
                    given_sha256: hex(&Sha256::digest(&given)),
                };
                write_seat_record(&holder, &record).ok()?;
                Some(lock_file)
            })();
            let dir =
                open_seat_folder(root, home_in_root, seat.folder).map_err(|_| unconfirmed())?;
            // A leftover file, link, folder, or whole-file write the last
            // turn left is cleared (links unlinked, never traversed), then
            // the fresh copy lands atomically; readers see the old or the
            // new whole file, never `ENOENT` or a torn one.
            clear_seat_name(&dir, seat.name).map_err(|_| unconfirmed())?;
            if !given.is_empty() {
                write_seat_file_atomic(&dir, seat.name, &given, &record_id)
                    .map_err(|_| unconfirmed())?;
            }
            drop(_take);
            let shared = Arc::new(PrivateShared {
                slot,
                holder,
                data_dir: data_dir.to_path_buf(),
                runtime: v.runtime.to_owned(),
                record_id,
                caller,
                stop: Arc::new(AtomicBool::new(false)),
                final_busy: AtomicBool::new(false),
                lock_file: std::sync::Mutex::new(lock_file),
                thread: std::sync::Mutex::new(None),
            });
            if caller == LockCaller::Turn {
                let thread = PrivateSync {
                    shared: Arc::clone(&shared),
                };
                let handle = std::thread::spawn(move || {
                    // Hundred-millisecond slices, so collect joins fast.
                    let slices = (SYNC_EVERY.as_millis() / 100).max(1);
                    while !thread.shared.stop.load(Ordering::Acquire) {
                        for _ in 0..slices {
                            if thread.shared.stop.load(Ordering::Acquire) {
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(100));
                        }
                        if thread.shared.stop.load(Ordering::Acquire) {
                            return;
                        }
                        let _ = thread.run();
                    }
                });
                if let Ok(mut guard) = shared.thread.lock() {
                    *guard = Some(handle);
                }
            }
            Ok(Some(SeededLogin {
                collected: Arc::new(AtomicBool::new(false)),
                outcome: std::sync::Mutex::new(None),
                kind: SeedKind::Private {
                    sync: PrivateSync { shared },
                },
            }))
        }
        SeatMode::StrippedCopy => {
            let wait = if caller == LockCaller::Probe {
                Duration::ZERO
            } else {
                COPY_WAIT
            };
            let _shared = lock_holder(data_dir, v.runtime, false, wait, caller)?;
            // Under the per-account vendor lock (shared waits out an
            // exclusive outside renewal): never judge the holder a
            // neighbour is rewriting, or it may be falsely refused.
            check_rights(data_dir, v.runtime).map_err(|err| err.reason)?;
            let mut slots = Vec::new();
            for seat in v.seat_files {
                let holder =
                    wefton_login_primary_file(v.runtime, data_dir).ok_or_else(unconfirmed)?;
                let raw = read_holder_checked(&holder)?;
                let dir =
                    open_seat_folder(root, home_in_root, seat.folder).map_err(|_| unconfirmed())?;
                clear_seat_name(&dir, seat.name).map_err(|_| unconfirmed())?;
                if let Some((bytes, _)) = raw {
                    let stripped = strip_refresh_bytes(v.runtime, seat.name, &bytes);
                    let mut file =
                        create_at(&dir, OsStr::new(seat.name), 0o600).map_err(|_| unconfirmed())?;
                    file.write_all(&stripped).map_err(|_| unconfirmed())?;
                    file.sync_all().map_err(|_| unconfirmed())?;
                }
                slots.push(SeatSlot {
                    root: root.to_path_buf(),
                    home_in_root: home_in_root.to_path_buf(),
                    folder: seat.folder.to_owned(),
                    name: seat.name.to_owned(),
                });
            }
            Ok(Some(SeededLogin {
                collected: Arc::new(AtomicBool::new(false)),
                outcome: std::sync::Mutex::new(None),
                kind: SeedKind::Copy { slots },
            }))
        }
        SeatMode::StaticOrExclusiveLoan => {
            let wait = if caller == LockCaller::Probe {
                Duration::ZERO
            } else {
                LOAN_TURN_WAIT
            };
            let holder = wefton_login_primary_file(v.runtime, data_dir).ok_or_else(unconfirmed)?;
            let seat = v.seat_files.first().ok_or_else(unconfirmed)?;
            let shared = lock_holder(data_dir, v.runtime, false, wait, caller)?;
            // Wait for renewal before judging rights, or an in-progress
            // rewrite can be falsely refused.
            check_rights(data_dir, v.runtime).map_err(|err| err.reason)?;
            let peek = read_holder_checked(&holder)?;
            let pending_exists = pending_path(&holder).symlink_metadata().is_ok();
            let static_only = !pending_exists
                && peek
                    .as_ref()
                    .is_some_and(|(bytes, _)| is_static_api_key_only(bytes));
            if static_only {
                let dir =
                    open_seat_folder(root, home_in_root, seat.folder).map_err(|_| unconfirmed())?;
                clear_seat_name(&dir, seat.name).map_err(|_| unconfirmed())?;
                if let Some((bytes, _)) = &peek {
                    let mut file =
                        create_at(&dir, OsStr::new(seat.name), 0o600).map_err(|_| unconfirmed())?;
                    file.write_all(bytes).map_err(|_| unconfirmed())?;
                    file.sync_all().map_err(|_| unconfirmed())?;
                }
                drop(shared);
                return Ok(Some(SeededLogin {
                    collected: Arc::new(AtomicBool::new(false)),
                    outcome: std::sync::Mutex::new(None),
                    kind: SeedKind::Copy {
                        slots: vec![SeatSlot {
                            root: root.to_path_buf(),
                            home_in_root: home_in_root.to_path_buf(),
                            folder: seat.folder.to_owned(),
                            name: seat.name.to_owned(),
                        }],
                    },
                }));
            }
            drop(shared);
            seed_loan(
                root,
                home_in_root,
                data_dir,
                v,
                seat,
                &holder,
                holder_name,
                wait,
                caller,
            )
            .map(Some)
        }
        SeatMode::ExclusiveLoan => {
            let wait = if caller == LockCaller::Probe {
                Duration::ZERO
            } else {
                LOAN_TURN_WAIT
            };
            let holder = wefton_login_primary_file(v.runtime, data_dir).ok_or_else(unconfirmed)?;
            let seat = v.seat_files.first().ok_or_else(unconfirmed)?;
            seed_loan(
                root,
                home_in_root,
                data_dir,
                v,
                seat,
                &holder,
                holder_name,
                wait,
                caller,
            )
            .map(Some)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn seed_loan(
    root: &Path,
    home_in_root: &Path,
    data_dir: &Path,
    v: &VendorFacts,
    seat: &SeatFile,
    holder: &Path,
    holder_name: &str,
    wait: Duration,
    caller: LockCaller,
) -> Result<SeededLogin, String> {
    let lock = lock_holder(data_dir, v.runtime, true, wait, caller)?;
    // Wait for renewal before judging rights, or an in-progress
    // rewrite can be falsely refused.
    check_rights(data_dir, v.runtime).map_err(|err| err.reason)?;
    // Recover any crashed seat's renewal before handing out a new loan.
    if let Some(left) = read_record(holder) {
        match take_back(holder, v.runtime, &left) {
            Ok(TakeBack::Unchanged | TakeBack::Taken) => {
                cleanup_probe_seat_root(data_dir, &left.slot.root);
            }
            Ok(TakeBack::KeptBeside { path, reason }) => {
                wefton_foundation::eprintln_clean!(
                    "{}",
                    kept_beside_sentence(v.runtime, &path, reason)
                );
            }
            // A loan take-back never reports this; keep everything if
            // one ever does (the seat stays for the next recovery).
            Ok(TakeBack::Uncollected) => {}
            Err(err) => return Err(err.code().to_owned()),
        }
    }
    let id = random_hex16()?;
    let slot = SeatSlot {
        root: root.to_path_buf(),
        home_in_root: home_in_root.to_path_buf(),
        folder: seat.folder.to_owned(),
        name: seat.name.to_owned(),
    };
    let seed = read_holder_checked(holder)?;
    let dir = open_seat_folder(root, home_in_root, seat.folder).map_err(|_| unconfirmed())?;
    remove_at(&dir, seat.name).map_err(|_| unconfirmed())?;
    if let Some((bytes, _)) = seed {
        let rec = Record {
            id: id.clone(),
            seed_sha256: hex(&Sha256::digest(&bytes)),
            keys: object_keys(v.runtime, &bytes).unwrap_or_default(),
            slot: slot.clone(),
            holder: holder_name.to_owned(),
            since: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        };
        write_record(holder, &rec).map_err(|_| unconfirmed())?;
        let mut file = create_at(&dir, OsStr::new(seat.name), 0o600).map_err(|_| unconfirmed())?;
        file.write_all(&bytes).map_err(|_| unconfirmed())?;
        file.sync_all().map_err(|_| unconfirmed())?;
        let _ = dir.sync_all();
    }
    Ok(SeededLogin {
        collected: Arc::new(AtomicBool::new(false)),
        outcome: std::sync::Mutex::new(None),
        kind: SeedKind::Loan {
            id,
            runtime: v.runtime.to_owned(),
            holder: holder.to_path_buf(),
            slot,
            lock: std::sync::Mutex::new(Some(lock)),
        },
    })
}

/// Push a renewed `StrippedCopy` token into a running seat atomically.
pub fn push_to_seat(
    root: &Path,
    home_in_root: &Path,
    data_dir: &Path,
    runtime: &str,
) -> Result<bool, String> {
    if !is_stripped_copy(runtime) {
        return Ok(false);
    }
    let Some(v) = facts(runtime) else {
        return Ok(false);
    };
    let _shared = lock_holder(data_dir, v.runtime, false, COPY_WAIT, LockCaller::Turn)?;
    let holder = wefton_login_primary_file(v.runtime, data_dir).ok_or_else(unconfirmed)?;
    let Some((bytes, _)) = read_holder_checked(&holder)? else {
        return Ok(false);
    };
    let mut changed = false;
    for seat in v.seat_files {
        let stripped = strip_refresh_bytes(v.runtime, seat.name, &bytes);
        let dir = open_seat_folder(root, home_in_root, seat.folder).map_err(|_| unconfirmed())?;
        if read_seat_file(&dir, seat.name).as_deref() == Some(stripped.as_slice()) {
            continue;
        }
        let temp = format!("{}.wefton-new.{}", seat.name, random_hex16()?);
        let written = (|| -> io::Result<()> {
            let mut file = create_at(&dir, OsStr::new(&temp), 0o600)?;
            file.write_all(&stripped)?;
            file.sync_all()?;
            rename_at(&dir, OsStr::new(&temp), OsStr::new(seat.name))?;
            dir.sync_all()
        })();
        if written.is_err() {
            let _ = unlink_at(&dir, OsStr::new(&temp));
            return Err("linux_login_push_failed".to_owned());
        }
        changed = true;
    }
    Ok(changed)
}

struct Record {
    id: String,
    seed_sha256: String,
    keys: Vec<String>,
    slot: SeatSlot,
    holder: String,
    since: u64,
}

/// Read one seat file through a single open handle: regular file, owned
/// by us, link count 1, bounded. `None` for a missing, hostile, or
/// oversized file (the caller skips it and retries next round).
fn read_checked_seat_bytes(slot: &SeatSlot) -> Option<Vec<u8>> {
    let dir = open_existing_seat_folder(&slot.root, &slot.home_in_root, &slot.folder).ok()?;
    let mut file = open_at(
        &dir,
        OsStr::new(&slot.name),
        libc::O_RDONLY | libc::O_NONBLOCK,
    )
    .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.uid() != current_uid() || meta.nlink() != 1 {
        return None;
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(MAX_SEED_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= MAX_SEED_BYTES).then_some(bytes)
}

/// One private-seat take-back round: collect only, never a write into
/// a running seat's file. The seat's file is taken back into the holder
/// only when, under the short vendor lock, all hold: (a) the holder
/// exists and its SHA-256 still equals what the seat was given; (b) the
/// seat's bytes differ from it; (c) they are the vendor's full shape.
/// Then one atomic write of the holder, and `given` of this seat becomes
/// the hash of what was written. In every other case the seat's bytes
/// are thrown away silently. Removes nothing; `collect` removes the seat
/// file and the record, or leaves both for recovery past the wait.
fn sync_private_seat(shared: &PrivateShared, finalize: bool) -> Result<TakeBack, TakeBackError> {
    let holder = &shared.holder;
    let runtime = shared.runtime.as_str();
    let Some(record_path) = record_path(holder, &shared.record_id) else {
        return Ok(TakeBack::Unchanged);
    };
    let Some(record) = read_seat_record(&record_path, runtime) else {
        // Our record is gone (a best-effort seed, or never while our
        // liveness lock is held): without a `given` nothing can be
        // taken back, and nothing is touched.
        return Ok(TakeBack::Unchanged);
    };
    let Some(seat) = read_checked_seat_bytes(&shared.slot) else {
        return Ok(TakeBack::Unchanged);
    };
    if hex(&Sha256::digest(&seat)) == record.given_sha256 {
        return Ok(TakeBack::Unchanged);
    }
    // Shape pre-check before taking the lock (the rule below checks
    // again): hostile files never cost lock traffic.
    if !seat_bytes_are_whole_sign_in(runtime, &seat) {
        // Hostile, foreign, or half-written: skip silently mid-turn (a
        // half write may complete next round), drop it at finalize.
        return Ok(TakeBack::Unchanged);
    }
    let wait = if finalize { FINALIZE_WAIT } else { LOAN_WAIT };
    let _take = match lock_holder(&shared.data_dir, runtime, true, wait, shared.caller) {
        Ok(lock) => lock,
        Err(_) => {
            if finalize {
                shared.final_busy.store(true, Ordering::Release);
            }
            return Ok(TakeBack::Unchanged);
        }
    };
    take_back_under_lock(
        holder,
        runtime,
        &shared.record_id,
        &record.given_sha256,
        &seat,
    )
}

/// THE RULE, under the caller's exclusive vendor lock: `seat` reaches
/// the holder only when (a) the holder exists with SHA-256 `given`,
/// (b) `seat` differs from it, and (c) `seat` is the vendor's full
/// shape. Then ONE atomic write of the holder, and `given` of seat `id`
/// becomes the hash of what was written. In every other case the seat's
/// bytes are thrown away silently (`Unchanged`). One atomic write means
/// there is no "between": a crash leaves the old holder or the new one,
/// and the next round settles what is left.
fn take_back_under_lock(
    holder: &Path,
    runtime: &str,
    id: &str,
    given: &str,
    seat: &[u8],
) -> Result<TakeBack, TakeBackError> {
    let write_fail = |detail: &'static str| TakeBackError::WriteBackFailed {
        runtime: runtime.to_owned(),
        detail,
    };
    let Some((held, _)) =
        read_holder_checked(holder).map_err(|_| write_fail("holder_unreadable"))?
    else {
        // Logged out: the holder is gone, nothing is written anywhere.
        return Ok(TakeBack::Unchanged);
    };
    if hex(&Sha256::digest(&held)) != given {
        // The holder moved on (another seat renewed, a new login): an
        // old turn can never write again. Thrown away silently.
        return Ok(TakeBack::Unchanged);
    }
    if held.as_slice() == seat {
        return Ok(TakeBack::Unchanged);
    }
    if !seat_bytes_are_whole_sign_in(runtime, seat) {
        return Ok(TakeBack::Unchanged);
    }
    write_holder_atomic(holder, seat, 0o600, id).map_err(|_| write_fail("holder_write"))?;
    update_given(holder, runtime, id, seat);
    Ok(TakeBack::Taken)
}

/// `given` of seat `id` becomes the hash of what its own take-back just
/// wrote. Best effort; a missed update only repeats the rule check.
fn update_given(holder: &Path, runtime: &str, id: &str, bytes: &[u8]) {
    let Some(path) = record_path(holder, id) else {
        return;
    };
    let Some(mut record) = read_seat_record(&path, runtime) else {
        return;
    };
    record.given_sha256 = hex(&Sha256::digest(bytes));
    let _ = write_seat_record(holder, &record);
}

/// Settle dead private-copy seats once under the short exclusive vendor lock
/// (probes `FINALIZE_WAIT` as `Probe`, turns `LOAN_WAIT` as `Turn`; others and
/// busy locks return `None`). The guard keeps the lock for the holder open.
pub fn settle_dead_private_seats(
    data_dir: &Path,
    runtime: &str,
    caller: LockCaller,
) -> Option<File> {
    let v = facts(runtime)?;
    if v.mode != SeatMode::PrivateCopy {
        return None;
    }
    let holder = wefton_login_primary_file(v.runtime, data_dir)?;
    let wait = if caller == LockCaller::Probe {
        FINALIZE_WAIT
    } else {
        LOAN_WAIT
    };
    let lock = lock_holder(data_dir, v.runtime, true, wait, caller).ok()?;
    recover_dead_private_seats(data_dir, v.runtime, &holder);
    Some(lock)
}

/// Settle every dead private seat of this vendor once with the take-back
/// rule and remove its record. The caller holds the exclusive vendor lock.
/// Live seats are never touched. A seat file without any record (a
/// leftover whose removal once failed) is not a renewal: only records
/// drive recovery, and the next seed overwrites the leftover.
fn recover_dead_private_seats(data_dir: &Path, runtime: &str, holder: &Path) {
    let Some(dir) = seats_dir(holder) else {
        return;
    };
    let Ok(scan) = std::fs::read_dir(&dir) else {
        return;
    };
    let mut seen_json: Vec<String> = Vec::new();
    let mut seen_lock: Vec<String> = Vec::new();
    let mut records: Vec<(String, PathBuf)> = Vec::new();
    for entry in scan.take(MAX_RECORDS_PER_SWEEP).flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(id) = name.strip_suffix(".json") {
            seen_json.push(id.to_owned());
            records.push((id.to_owned(), entry.path()));
        } else if let Some(id) = name.strip_suffix(".lock") {
            seen_lock.push(id.to_owned());
        }
    }
    for (id, path) in records {
        let Some(record) = read_seat_record(&path, runtime) else {
            // Unreadable record of a dead seat: drop it; a live owner's
            // record is never touched.
            if !seat_is_live(holder, &id) {
                remove_seat_record(holder, &id);
            }
            continue;
        };
        if seat_is_live(holder, &record.id) {
            continue;
        }
        settle_dead_seat(data_dir, runtime, holder, &record);
    }
    // Lock files whose record never landed (a crash between the two
    // writes) are litter once their owner is dead.
    for id in seen_lock {
        if !seen_json.iter().any(|json| json == &id) && !seat_is_live(holder, &id) {
            remove_seat_record(holder, &id);
        }
    }
}

/// Look at one dead seat's file once with the same rule, under the
/// caller's exclusive vendor lock: taken back only when the holder
/// still holds what the seat was given, the seat's bytes differ, and
/// they are whole. A stale seat (another seat was first, a logout, a
/// new login) is thrown away. Then the record goes, with the dead
/// seat's file. On a write error the record stays; the next sweep
/// settles it once more.
fn settle_dead_seat(data_dir: &Path, runtime: &str, holder: &Path, record: &SeatRecord) {
    let done = || {
        let slot = SeatSlot {
            root: record.root.clone(),
            home_in_root: record.home_in_root.clone(),
            folder: record.folder.clone(),
            name: record.name.clone(),
        };
        collect_one(&slot.root, &slot.home_in_root, &slot.folder, &slot.name);
        remove_seat_record(holder, &record.id);
        cleanup_probe_seat_root(data_dir, &record.root);
    };
    let slot = SeatSlot {
        root: record.root.clone(),
        home_in_root: record.home_in_root.clone(),
        folder: record.folder.clone(),
        name: record.name.clone(),
    };
    let Some(seat) = read_checked_seat_bytes(&slot) else {
        done();
        return;
    };
    if hex(&Sha256::digest(&seat)) == record.given_sha256 {
        done();
        return;
    }
    if take_back_under_lock(holder, runtime, &record.id, &record.given_sha256, &seat).is_err() {
        // Not settled: leave the record; the next sweep retries.
        return;
    }
    done();
}

fn take_back(holder: &Path, runtime: &str, rec: &Record) -> Result<TakeBack, TakeBackError> {
    let done = || {
        let _ = std::fs::remove_file(pending_path(holder));
    };
    let write_fail = |detail: &'static str| TakeBackError::WriteBackFailed {
        runtime: runtime.to_owned(),
        detail,
    };
    let dir =
        match open_existing_seat_folder(&rec.slot.root, &rec.slot.home_in_root, &rec.slot.folder) {
            Ok(dir) => dir,
            Err(err)
                if err.kind() == io::ErrorKind::NotFound
                    || matches!(err.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) =>
            {
                done();
                return Ok(TakeBack::Unchanged);
            }
            Err(_) => return Err(write_fail("seat_folder_unreadable")),
        };
    let mut file = match open_at(
        &dir,
        OsStr::new(&rec.slot.name),
        libc::O_RDONLY | libc::O_NONBLOCK,
    ) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            done();
            return Ok(TakeBack::Unchanged);
        }
        Err(err) if matches!(err.raw_os_error(), Some(libc::ELOOP | libc::EISDIR)) => {
            let _ = remove_at(&dir, &rec.slot.name);
            done();
            return Ok(TakeBack::Unchanged);
        }
        Err(_) => return Err(write_fail("seat_file_unreadable")),
    };
    let meta = file
        .metadata()
        .map_err(|_| write_fail("seat_file_unreadable"))?;
    if meta.uid() != current_uid() {
        return Err(write_fail("seat_file_unreadable"));
    }
    if !meta.is_file() {
        drop(file);
        let _ = remove_at(&dir, &rec.slot.name);
        done();
        return Ok(TakeBack::Unchanged);
    }
    if meta.nlink() != 1 {
        return Err(write_fail("seat_file_hard_linked"));
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(MAX_SEED_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| write_fail("seat_file_unreadable"))?;
    if bytes.len() as u64 > MAX_SEED_BYTES {
        let path = stream_copy_kept_beside(holder, &bytes, &mut file, &rec.id)
            .map_err(|_| write_fail("kept_beside_write_failed"))?;
        done();
        return Ok(TakeBack::KeptBeside {
            path,
            reason: KeepReason::TooLarge,
        });
    }
    if hex(&Sha256::digest(&bytes)) == rec.seed_sha256 {
        let _ = remove_at(&dir, &rec.slot.name);
        done();
        return Ok(TakeBack::Unchanged);
    }
    let keys = object_keys(runtime, &bytes);
    let keep_reason = if bytes.is_empty() || keys.is_none() {
        Some(KeepReason::HalfWritten)
    } else if rec.keys.is_empty()
        || !rec
            .keys
            .iter()
            .all(|k| keys.as_ref().is_some_and(|got| got.contains(k)))
    {
        Some(KeepReason::NewShape)
    } else {
        None
    };
    if let Some(reason) = keep_reason {
        let path = write_kept_beside(holder, &bytes, &rec.id)
            .map_err(|_| write_fail("kept_beside_write_failed"))?;
        done();
        return Ok(TakeBack::KeptBeside { path, reason });
    }
    let current = match read_holder_checked(holder) {
        Ok(found) => found,
        Err(_) => return Err(write_fail("holder_unreadable")),
    };
    match current {
        None => {
            if holder.parent().is_some_and(Path::is_dir)
                && let Ok(path) = write_kept_beside(holder, &bytes, &rec.id)
            {
                let _ = remove_at(&dir, &rec.slot.name);
                done();
                return Ok(TakeBack::KeptBeside {
                    path,
                    reason: KeepReason::HolderRemoved,
                });
            }
            Err(write_fail("holder_removed_kept_write_failed"))
        }
        Some((current, meta)) => {
            if current == bytes {
                let _ = remove_at(&dir, &rec.slot.name);
                done();
                return Ok(TakeBack::Taken);
            }
            if hex(&Sha256::digest(&current)) != rec.seed_sha256 {
                let kept = write_kept_beside(holder, &bytes, &rec.id).ok();
                return Err(TakeBackError::SignInAgain {
                    runtime: runtime.to_owned(),
                    kept,
                });
            }
            write_holder_atomic(holder, &bytes, meta.mode() & 0o777, &rec.id)
                .map_err(|_| write_fail("holder_write_failed"))?;
            let _ = remove_at(&dir, &rec.slot.name);
            done();
            Ok(TakeBack::Taken)
        }
    }
}

fn kept_file_prefix(holder: &Path) -> Option<String> {
    let name = holder.file_name()?.to_string_lossy();
    Some(format!("{name}{KEPT_PREFIX_TAG}"))
}

fn parse_kept_seq(prefix: &str, name: &str) -> Option<u64> {
    let rest = name.strip_prefix(prefix)?;
    if rest.ends_with(".tmp") {
        return None;
    }
    let digits = rest.split('-').next()?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok()
}

fn next_kept_dest(holder: &Path, id: &str) -> io::Result<(PathBuf, String)> {
    let parent = holder
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let prefix =
        kept_file_prefix(holder).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let max_seq = std::fs::read_dir(parent)?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            parse_kept_seq(&prefix, &name)
        })
        .max()
        .unwrap_or(0);
    let next = max_seq.saturating_add(1);
    let dest_name = format!("{prefix}{next:012}-{id}");
    Ok((parent.join(&dest_name), dest_name))
}

pub(crate) fn list_kept_beside(holder: &Path) -> Vec<PathBuf> {
    let Some(parent) = holder.parent() else {
        return Vec::new();
    };
    let Some(prefix) = kept_file_prefix(holder) else {
        return Vec::new();
    };
    let Ok(read) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut found: Vec<(u64, String, PathBuf)> = Vec::new();
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(&prefix) || name.ends_with(".tmp") {
            continue;
        }
        let path = entry.path();
        if let Ok(meta) = std::fs::symlink_metadata(&path)
            && meta.is_file()
        {
            let seq = parse_kept_seq(&prefix, &name).unwrap_or(0);
            found.push((seq, name, path));
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    found.into_iter().map(|(_, _, p)| p).collect()
}

fn prune_kept_beside(holder: &Path, just_written: &Path) {
    let others_budget = MAX_KEPT_FILES.saturating_sub(1);
    let mut kept_others = 0usize;
    for path in list_kept_beside(holder) {
        if path == just_written {
            continue;
        }
        if kept_others < others_budget {
            kept_others += 1;
        } else {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn write_kept_beside(holder: &Path, bytes: &[u8], id: &str) -> io::Result<PathBuf> {
    let (dest, _) = next_kept_dest(holder, id)?;
    write_holder_atomic(&dest, bytes, 0o600, id)?;
    prune_kept_beside(holder, &dest);
    Ok(dest)
}

fn stream_copy_kept_beside(
    holder: &Path,
    head: &[u8],
    rest: &mut File,
    id: &str,
) -> io::Result<PathBuf> {
    let parent = holder
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let (dest, dest_name) = next_kept_dest(holder, id)?;
    let temp = format!("{dest_name}.{id}.tmp");
    if head.len() as u64 > MAX_KEPT_COPY_BYTES {
        return Err(io::Error::other("exceeds_kept_copy_cap"));
    }
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(parent)?;
    match unlink_at(&dir, OsStr::new(&temp)) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let written = (|| -> io::Result<()> {
        let mut out = create_at(&dir, OsStr::new(&temp), 0o600)?;
        out.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        out.write_all(head)?;
        let mut written_total = head.len() as u64;
        let mut buf = [0u8; 32 * 1024];
        let mut saw_eof = false;
        while written_total < MAX_KEPT_COPY_BYTES {
            let left = (MAX_KEPT_COPY_BYTES - written_total) as usize;
            let want = buf.len().min(left);
            let n = match rest.read(&mut buf[..want]) {
                Ok(n) => n,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            };
            if n == 0 {
                saw_eof = true;
                break;
            }
            out.write_all(&buf[..n])?;
            written_total += n as u64;
        }
        if !saw_eof {
            let mut extra = [0u8; 1];
            loop {
                match rest.read(&mut extra) {
                    Ok(0) => break,
                    Ok(_) => return Err(io::Error::other("exceeds_kept_copy_cap")),
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) => return Err(err),
                }
            }
        }
        out.sync_all()?;
        rename_at(&dir, OsStr::new(&temp), OsStr::new(&dest_name))?;
        dir.sync_all()
    })();
    if let Err(err) = written {
        let _ = unlink_at(&dir, OsStr::new(&temp));
        return Err(err);
    }
    prune_kept_beside(holder, &dest);
    Ok(dest)
}

fn write_holder_atomic(path: &Path, bytes: &[u8], mode: u32, id: &str) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(parent)?;
    let mut temp = name.to_os_string();
    temp.push(format!(".{id}.tmp"));
    // A process SIGKILLed between temp creation and rename leaves `temp` behind;
    // unlink it first so O_EXCL never blocks recovery with EEXIST.
    match unlink_at(&dir, &temp) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let written = (|| -> io::Result<()> {
        let mut file = create_at(&dir, &temp, mode & 0o600)?;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        rename_at(&dir, &temp, name)?;
        dir.sync_all()
    })();
    if written.is_err() {
        let _ = unlink_at(&dir, &temp);
    }
    written
}

/// Return every `slot.root` named by a live `.wefton-pending` record under
/// `<data_dir>/logins/`, plus `true` if any pending record exists on disk
/// that could not be parsed (so callers sweeping probe folders stay safe).
/// Seat roots no probe cleanup may take: exclusive-loan pending seats,
/// plus every private seat with a host-side record (a probe whose
/// renewal could not be collected keeps its seat folder through its
/// record, so its root stays protected until the next seed settles it).
pub fn pending_seat_roots(data_dir: &Path) -> (Vec<PathBuf>, bool) {
    let mut roots = Vec::new();
    let mut any_unreadable = false;
    for v in VENDORS {
        let Some(holder) = wefton_login_primary_file(v.runtime, data_dir) else {
            continue;
        };
        if pending_path(&holder).symlink_metadata().is_ok() {
            match read_record(&holder) {
                Some(rec) => roots.push(rec.slot.root),
                None => any_unreadable = true,
            }
        }
        if v.mode == SeatMode::PrivateCopy
            && let Some(dir) = seats_dir(&holder)
        {
            match std::fs::read_dir(&dir) {
                Ok(scan) => {
                    for entry in scan.take(MAX_RECORDS_PER_SWEEP).flatten() {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if !name.ends_with(".json") {
                            continue;
                        }
                        if let Some(record) = read_seat_record(&entry.path(), v.runtime) {
                            roots.push(record.root);
                        }
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(_) => any_unreadable = true,
            }
        }
    }
    (roots, any_unreadable)
}

/// Remove a recovered probe seat directory if it lives directly under
/// `<data_dir>/tmp/` and uses the `usage-probe-` or `acp-probe-` prefix.
fn cleanup_probe_seat_root(data_dir: &Path, seat_root: &Path) {
    let tmp = data_dir.join("tmp");
    if seat_root.parent() != Some(tmp.as_path()) {
        return;
    }
    let Some(name) = seat_root.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    if name.starts_with("usage-probe-") || name.starts_with("acp-probe-") {
        let _ = std::fs::remove_dir_all(seat_root);
    }
}

fn pending_path(holder: &Path) -> PathBuf {
    let mut name = holder.as_os_str().to_os_string();
    name.push(PENDING);
    PathBuf::from(name)
}

fn write_record(holder: &Path, rec: &Record) -> io::Result<()> {
    let doc = serde_json::json!({
        "id": rec.id,
        "seed_sha256": rec.seed_sha256,
        "keys": rec.keys,
        "root": rec.slot.root.to_string_lossy(),
        "home_in_root": rec.slot.home_in_root.to_string_lossy(),
        "folder": rec.slot.folder,
        "name": rec.slot.name,
        "holder": rec.holder,
        "since": rec.since,
    });
    let bytes = serde_json::to_vec(&doc).map_err(io::Error::other)?;
    write_holder_atomic(&pending_path(holder), &bytes, 0o600, &rec.id)
}

fn read_record(holder: &Path) -> Option<Record> {
    let path = pending_path(holder);
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.uid() != current_uid() || meta.len() > MAX_SEED_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_SEED_BYTES + 1).read_to_end(&mut bytes).ok()?;
    let value = sign_in_json(&bytes).ok()?;
    let text = |k: &str| value.get(k)?.as_str().map(str::to_owned);
    Some(Record {
        id: text("id")?,
        seed_sha256: text("seed_sha256")?,
        keys: value
            .get("keys")?
            .as_array()?
            .iter()
            .filter_map(|k| k.as_str().map(str::to_owned))
            .collect(),
        slot: SeatSlot {
            root: PathBuf::from(text("root")?),
            home_in_root: PathBuf::from(text("home_in_root")?),
            folder: text("folder")?,
            name: text("name")?,
        },
        holder: text("holder")?,
        since: value.get("since")?.as_u64()?,
    })
}

fn object_keys(runtime: &str, bytes: &[u8]) -> Option<Vec<String>> {
    match sign_in_json_for_runtime(runtime, bytes).ok()? {
        serde_json::Value::Object(map) => Some(map.keys().cloned().collect()),
        _ => None,
    }
}

fn open_existing_seat_folder(root: &Path, home_in_root: &Path, folder: &str) -> io::Result<File> {
    let mut dir = File::open(root)?;
    for part in home_in_root.components() {
        dir = open_dir_at(&dir, part.as_os_str())?;
    }
    for part in Path::new(folder).components() {
        dir = open_dir_at(&dir, part.as_os_str())?;
    }
    Ok(dir)
}

fn open_seat_folder(root: &Path, home_in_root: &Path, folder: &str) -> io::Result<File> {
    let mut dir = File::open(root)?;
    for part in home_in_root.components() {
        dir = open_dir_at(&dir, part.as_os_str())?;
    }
    for part in Path::new(folder).components() {
        let part = part.as_os_str();
        match open_dir_at(&dir, part) {
            Ok(found) => dir = found,
            Err(err) => {
                if err.kind() != io::ErrorKind::NotFound {
                    unlink_at(&dir, part)?;
                }
                let name = c_name(part)?;
                // SAFETY: valid dir fd and NUL-terminated single path component.
                #[allow(unsafe_code)]
                if unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
                    return Err(io::Error::last_os_error());
                }
                dir = open_dir_at(&dir, part)?;
            }
        }
    }
    Ok(dir)
}

fn collect_one(root: &Path, home_in_root: &Path, folder: &str, name: &str) {
    let Ok(mut dir) = File::open(root) else {
        return;
    };
    for part in home_in_root.components() {
        let Ok(next) = open_dir_at(&dir, part.as_os_str()) else {
            return;
        };
        dir = next;
    }
    for part in Path::new(folder).components() {
        let part = part.as_os_str();
        match open_dir_at(&dir, part) {
            Ok(next) => dir = next,
            Err(_) => {
                let _ = unlink_at(&dir, part);
                return;
            }
        }
    }
    let _ = remove_at(&dir, name);
}

fn read_seat_file(dir: &File, name: &str) -> Option<Vec<u8>> {
    let file = open_at(dir, OsStr::new(name), libc::O_RDONLY | libc::O_NONBLOCK).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_SEED_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_SEED_BYTES + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX_SEED_BYTES).then_some(bytes)
}

fn current_uid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    #[allow(unsafe_code)]
    unsafe {
        libc::geteuid()
    }
}

fn random_hex16() -> Result<String, String> {
    let mut buf = [0u8; 16];
    getrandom::fill(&mut buf).map_err(|_| unconfirmed())?;
    Ok(hex(&buf))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unconfirmed() -> String {
    "linux_login_path_unconfirmed".to_owned()
}

fn c_name(name: &OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes()).map_err(io::Error::other)
}

#[allow(unsafe_code)]
fn open_at(dir: &File, name: &OsStr, flags: i32) -> io::Result<File> {
    let name = c_name(name)?;
    // SAFETY: valid dir fd and NUL-terminated component; fresh fd wrapped in File.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn open_dir_at(dir: &File, name: &OsStr) -> io::Result<File> {
    open_at(dir, name, libc::O_RDONLY | libc::O_DIRECTORY)
}

#[allow(unsafe_code)]
fn create_at(dir: &File, name: &OsStr, mode: u32) -> io::Result<File> {
    let name = c_name(name)?;
    // SAFETY: valid dir fd and NUL-terminated component; O_EXCL avoids replacing existing entries.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            mode as libc::c_uint,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[allow(unsafe_code)]
fn rename_at(dir: &File, from: &OsStr, to: &OsStr) -> io::Result<()> {
    let from = c_name(from)?;
    let to = c_name(to)?;
    // SAFETY: valid dir fd and NUL-terminated names.
    if unsafe { libc::renameat(dir.as_raw_fd(), from.as_ptr(), dir.as_raw_fd(), to.as_ptr()) } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[allow(unsafe_code)]
fn unlink_at(dir: &File, name: &OsStr) -> io::Result<()> {
    let name = c_name(name)?;
    // SAFETY: valid dir fd and NUL-terminated name.
    if unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[allow(unsafe_code)]
fn rmdir_at(dir: &File, name: &OsStr) -> io::Result<()> {
    let name = c_name(name)?;
    // SAFETY: valid dir fd and NUL-terminated name; `AT_REMOVEDIR`
    // removes an empty directory only, never a file or a link.
    if unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn remove_at(dir: &File, name: &str) -> io::Result<()> {
    match unlink_at(dir, OsStr::new(name)) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Clear `name` inside `dir` for a fresh seat file: unlink files and
/// links; a hostile directory is emptied entry by entry and removed.
/// Links are unlinked, never traversed; anything unremovable errors.
fn clear_seat_name(dir: &File, name: &str) -> io::Result<()> {
    match unlink_at(dir, OsStr::new(name)) {
        Ok(()) => return Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => {}
    }
    let child = open_at(dir, OsStr::new(name), libc::O_RDONLY | libc::O_DIRECTORY)?;
    remove_dir_entries(&child, 0)?;
    rmdir_at(dir, OsStr::new(name))
}

/// Remove every entry of an open directory without following links.
/// Bounded: at most 32 levels deep, 4096 entries per level.
fn remove_dir_entries(dir: &File, depth: usize) -> io::Result<()> {
    struct DirStream(*mut libc::DIR);
    impl Drop for DirStream {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: a live `DIR*`; closing it closes its fd.
                #[allow(unsafe_code)]
                unsafe {
                    libc::closedir(self.0);
                }
            }
        }
    }
    if depth > 32 {
        return Err(io::Error::other("seat_dir_too_deep"));
    }
    // SAFETY: `dup` gives `fdopendir` its own fd to own and close.
    #[allow(unsafe_code)]
    let fd = unsafe { libc::dup(dir.as_raw_fd()) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is a valid open directory fd we own.
    #[allow(unsafe_code)]
    let raw = unsafe { libc::fdopendir(fd) };
    if raw.is_null() {
        // SAFETY: `fd` is ours; `fdopendir` failed, so it owns nothing.
        #[allow(unsafe_code)]
        unsafe {
            libc::close(fd);
        }
        return Err(io::Error::last_os_error());
    }
    let stream = DirStream(raw);
    let mut removed = 0usize;
    loop {
        // SAFETY: `stream` is a live `DIR*`; `readdir` is not reentrant
        // but this loop is the only user.
        #[allow(unsafe_code)]
        let entry = unsafe { libc::readdir(stream.0) };
        if entry.is_null() {
            break;
        }
        // SAFETY: `d_name` is a NUL-terminated member of the live entry,
        // valid until the next `readdir` call below.
        #[allow(unsafe_code)]
        let c_name = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) };
        let bytes = c_name.to_bytes();
        if matches!(bytes, b"." | b".." | b"") {
            continue;
        }
        removed += 1;
        if removed > 4096 {
            return Err(io::Error::other("seat_dir_too_many_entries"));
        }
        let name = OsStr::from_bytes(bytes);
        match unlink_at(dir, name) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(_) => {
                let child = open_at(dir, name, libc::O_RDONLY | libc::O_DIRECTORY)?;
                remove_dir_entries(&child, depth + 1)?;
                rmdir_at(dir, name)?;
            }
        }
    }
    Ok(())
}
