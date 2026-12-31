//! Red-list enforcement for restricted-token launches on Windows.
//!
//! The agent token (restricting SIDs `[A, E, L?, RESTRICTED, Users, Everyone]`, low integrity)
//! already cannot read the owner's profile, but it reads everything the `Users` group reads
//! (on a data drive with the default ACL, every folder) and everything granted to its own SIDs.
//! For that readable part, each launch:
//!
//! 1. walks the same places the Linux host view scans (the data folder, the homes, the active
//!    space and project roots, the literal folders in front of glob rules) and checks the exact
//!    paths named by rules, classifying with the shared rule compiler (`red_list_rules`);
//! 2. walks every red root as the owner and keeps each object inside it that the agent token can
//!    actually read (`AccessCheck` with the launch's restricting SIDs, the way the kernel will
//!    check them). A red folder is walked even when the agent cannot list it, because the agent
//!    may still open a readable child by its full path; any object inside a red root that the
//!    owner cannot enumerate or read the security of refuses the launch, naming it. Network
//!    paths and volumes without Windows access lists are refused, and every limit is checked
//!    before the first entry is written;
//! 3. writes every object it will change to a ledger record under the data folder (in a folder
//!    only the owner and SYSTEM can use, created with that access list in one step), makes the
//!    record durable, then puts one deny entry for the agent SID first in the DACL of each such
//!    object (folders: inherited by objects created inside during the run). The deny names only
//!    the agent SID, which no logon has, so the owner and every other program keep exactly the
//!    access they had. Each record line stands for exactly one added entry (type, mask, SID and
//!    flags), so release removes that one entry and leaves any equal entry wefton did not add;
//! 4. on release, removes exactly the recorded entries (and the copies inheritance made of them
//!    in objects created during the run). While another launch of the same agent still runs, the
//!    entries pass to that launch's record instead, so they stay until the last one ends. A launch
//!    that ended without release (crash, kill) is repaired by `reconcile`, which every new launch
//!    runs first, under the same lock as planning; a damaged record refuses the launch.
//!
//! Names and attributes stay visible (like a Linux mask, which leaves the path in place); data,
//! listing, writing, deleting the object itself and changing its security are denied.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use crate::red_list_rules::{
    CompiledRedList, PRIVATE_KEY_CONTENT_HEAD_BYTES, RedListMatch, private_key_header,
    windows_red_path,
};

#[path = "win_window_ledger.rs"]
pub mod window_ledger;

#[path = "win_red_list_native.rs"]
#[allow(unsafe_code)]
mod native;

mod enforce;
mod ledger;
mod scan;

pub use enforce::{RedListHold, TurnStart, enforce, enforce_turn, needs_admin};
pub(crate) use enforce::{enforce_at, owner_alive};
#[cfg(test)]
use ledger::Record;
use ledger::{
    Held, Settled, header_line, object_line, parse_record, read_records, reconcile_locked, settle,
    strip_record,
};
pub use ledger::{audit, reconcile};
pub use scan::plan;
#[cfg(test)]
use scan::read_roots;
use scan::{check_sid, plan_with};

/// Denied to the agent SID: read data / list, write data / add file, append / add folder,
/// read and write extended attributes, execute / traverse, delete child, write attributes,
/// delete, change permissions, take ownership. Read attributes, read permissions and
/// synchronize stay allowed.
pub const DENY_MASK: u32 = 0x000D_017F;

/// Folder of the ledger under the data folder.
pub const LEDGER_DIR: &str = "red-list-acl";
const LEDGER_LOCK: &str = "ledger.lock";
const LEDGER_FORMAT: &str = "win-red-list-ledger/2";
const RECORD_SUFFIX: &str = ".jsonl";
const MAX_ENTRIES: usize = 1_000_000;
const MAX_DEPTH: usize = 128;
const MAX_ROOTS: usize = 4096;
const MAX_OBJECTS: usize = 65_536;
const MAX_RECORD_BYTES: u64 = 64 * 1024 * 1024;
const MAX_WALKERS: usize = 8;
const TURN_READING_LIFE: std::time::Duration = std::time::Duration::from_secs(15);
const PRIVATE_KEY_HEADER_BYTES: u64 = 16 * 1024;
#[cfg(not(test))]
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(15);
#[cfg(test)]
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

#[cfg(test)]
std::thread_local! {
    /// Lower object limit for one test thread.
    static OBJECT_LIMIT: std::cell::Cell<usize> = const { std::cell::Cell::new(MAX_OBJECTS) };
}

fn object_limit() -> usize {
    #[cfg(test)]
    {
        OBJECT_LIMIT.with(std::cell::Cell::get)
    }
    #[cfg(not(test))]
    {
        MAX_OBJECTS
    }
}

/// What one launch needs enforced.
#[derive(Debug, Clone)]
pub struct RedListLaunch {
    /// wefton's data folder: `@data` rules, `red-list.txt` and the ledger live here.
    pub data_root: PathBuf,
    /// The owner's home folder(s).
    pub homes: Vec<String>,
    /// The active space and project roots: walked, never hidden themselves.
    pub scope_roots: Vec<PathBuf>,
    /// Other paths the launch hands to the agent on purpose (its login folder, its own space,
    /// its runtime images): never hidden, nor is anything below them or any folder leading to
    /// them.
    pub granted: Vec<PathBuf>,
    /// The agent SID the deny entries name (first restricting SID of the launch token).
    pub agent_sid: String,
    /// The launch token's restricting SIDs, in launch order.
    pub restricting_sids: Vec<String>,
}

/// One red object the agent token can read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedObject {
    pub path: PathBuf,
    pub directory: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedListPlan {
    /// The red roots found (a folder covers everything below it).
    pub objects: Vec<RedObject>,
    /// Every object inside those roots the agent token can read now: what a hold changes.
    pub targets: Vec<PathBuf>,
    pub entries_scanned: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReconcileReport {
    /// Records of ended launches whose entries were removed.
    pub repaired: usize,
    /// Records of ended launches whose entries passed to a running launch of the same agent.
    pub transferred: usize,
    /// Records of launches still running (or not provably ended), left alone.
    pub kept: usize,
    /// Records of ended launches whose entries could not all be removed yet.
    pub failed: usize,
}

/// What `doctor` reports about the ledger.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LedgerAudit {
    /// The ledger folder exists.
    pub present: bool,
    /// The folder is not the owner-only folder wefton creates (names it).
    pub untrusted: Option<PathBuf>,
    /// Records of running launches.
    pub running: usize,
    /// Records of ended launches that `reconcile` will repair.
    pub ended: usize,
    /// Files that are not valid records (each refuses every launch until removed).
    pub damaged: Vec<PathBuf>,
}

/// The bilingual refusal of this module; `path` names the object or folder concerned.
pub(crate) fn refused(reason: &str, path: Option<&Path>) -> WeftonError {
    let mut details = BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]);
    let place = path.map(|path| {
        let text = path.to_string_lossy().into_owned();
        details.insert("path".into(), JsonValue::String(text.clone()));
        text
    });
    // One line for people: English, then Traditional Chinese. The reason id stays in `details`.
    let message = match &place {
        Some(place) => format!(
            "the red list could not be enforced for {place}; no agent was started. / 無法對 {place} 套用隔離路徑清單，未啟動代理。"
        ),
        None => "the red list could not be enforced; no agent was started. / 無法套用隔離路徑清單，未啟動代理。".into(),
    };
    details.insert(
        "message_zh_tw".into(),
        JsonValue::String(match &place {
            Some(place) => format!("無法對 {place} 套用隔離路徑清單，未啟動代理。"),
            None => "無法套用隔離路徑清單，未啟動代理。".into(),
        }),
    );
    WeftonError {
        code: ErrorCode::Forbidden,
        message,
        details,
    }
}

fn reason_of(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        _ => "red_list_failed".into(),
    }
}

/// Comparison key: lower case, `/` separators, no verbatim prefix, no trailing `/`.
fn key(path: &Path) -> String {
    let text = windows_red_path(&path.to_string_lossy());
    match text.strip_suffix('/') {
        Some(trimmed) if !trimmed.ends_with(':') && !trimmed.is_empty() => trimmed.to_owned(),
        _ => text,
    }
}

/// `inner` is `outer` or below it.
fn under(inner: &str, outer: &str) -> bool {
    inner == outer
        || (inner.len() > outer.len()
            && inner.starts_with(outer)
            && (outer.ends_with('/') || inner.as_bytes()[outer.len()] == b'/'))
}

/// Whether a key-named file holds a private key. A file the owner cannot read counts as one
/// (fail closed): hiding it changes nothing for a file the agent cannot read either.
fn private_key(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return true;
    };
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return false;
    }
    let mut header = Vec::new();
    if file
        .take(PRIVATE_KEY_HEADER_BYTES)
        .read_to_end(&mut header)
        .is_err()
    {
        return true;
    }
    // The one header matcher (age, BOM, PuTTY, PARAMETERS), like the Linux
    // scanner; the old any-line PEM backstop stays, so nothing once hidden
    // comes back.
    let head = &header[..header.len().min(PRIVATE_KEY_CONTENT_HEAD_BYTES)];
    if private_key_header(head) {
        return true;
    }
    header.split(|byte| *byte == b'\n').any(|line| {
        line.starts_with(b"-----BEGIN ")
            && [b"PRIVATE KEY-----".as_slice(), b"PRIVATE KEY BLOCK-----"]
                .iter()
                .any(|end| line.strip_suffix(b"\r").unwrap_or(line).ends_with(end))
    })
}

/// Same decision as the Linux scanner: core rules always, broad `.pem`/`.key`/`.asc` rules only
/// for files that hold a private key.
fn is_red(red: &CompiledRedList, path: &Path, directory: bool) -> Result<bool, WeftonError> {
    match red.classify_path(path)? {
        RedListMatch::CoreDenied => Ok(true),
        RedListMatch::Allowed => Ok(false),
        RedListMatch::BroadDenied => {
            let keyed = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    matches!(ext.to_ascii_lowercase().as_str(), "pem" | "key" | "asc")
                });
            Ok(if keyed {
                !directory && private_key(path)
            } else {
                true
            })
        }
    }
}

/// A refusal from the native layer, re-issued with the object it concerns.
fn at(path: &Path) -> impl Fn(WeftonError) -> WeftonError + '_ {
    move |error| {
        let mut named = refused(&reason_of(&error), Some(path));
        if let Some(cause) = error.details.get("cause") {
            named.details.insert("cause".into(), cause.clone());
        }
        named
    }
}

/// The real location of an existing object; `None` when nothing exists at `path`. An object
/// that exists but cannot be resolved refuses the launch.
fn canonical(path: &Path) -> Result<Option<PathBuf>, WeftonError> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(refused("red_list_scan_failed", Some(path))),
        Ok(_) => {}
    }
    match std::fs::canonicalize(path) {
        Ok(real) => Ok(Some(real)),
        // A link whose target is gone points at nothing the agent could read.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(refused("red_list_scan_failed", Some(path))),
    }
}

fn check_walk(end: Option<std::time::Instant>) -> Result<(), WeftonError> {
    if end.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
        return Err(crate::win_mxc_plan::launch_deadline("red_list"));
    }
    Ok(())
}

/// One object a hold puts a deny entry on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    path: PathBuf,
    identity: native::Identity,
    /// Equal entries (type, mask, SID, flags) the object carried before this hold.
    present: usize,
}

fn flags_of(identity: &native::Identity) -> u8 {
    if identity.directory {
        native::FOLDER_FLAGS
    } else {
        native::FILE_FLAGS
    }
}

struct Seen {
    path: PathBuf,
    identity: native::Identity,
    security: Arc<native::Security>,
}

#[derive(Default)]
struct Reading {
    groups: BTreeMap<String, Vec<Seen>>,
    shared_roots: usize,
}

fn held<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The ledger folder, created with its owner-only access list in one step or, when it exists,
/// verified to be exactly that folder. Anything else refuses the launch naming the folder.
fn ledger_dir(data_root: &Path) -> Result<PathBuf, WeftonError> {
    if !data_root.is_dir() {
        return Err(refused("red_list_data_dir_missing", Some(data_root)));
    }
    let dir = data_root.join(LEDGER_DIR);
    if native::create_owner_only_dir(&dir)? {
        native::flush_dir(data_root)?;
    }
    native::verify_owner_only_dir(&dir).map_err(|reason| refused(reason, Some(&dir)))?;
    Ok(dir)
}

/// The ledger lock: an exclusively opened file, released when the handle closes (also when
/// the process dies).
struct LedgerLock(#[allow(dead_code)] std::fs::File);

fn lock(dir: &Path) -> Result<LedgerLock, WeftonError> {
    lock_until(dir, None)
}
fn lock_until(dir: &Path, end: Option<std::time::Instant>) -> Result<LedgerLock, WeftonError> {
    use std::os::windows::fs::OpenOptionsExt;
    let start = std::time::Instant::now();
    loop {
        check_walk(end)?;
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(dir.join(LEDGER_LOCK))
        {
            Ok(file) => return Ok(LedgerLock(file)),
            Err(_) if start.elapsed() < LOCK_WAIT => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(_) => return Err(refused("red_list_ledger_busy", Some(dir))),
        }
    }
}

#[cfg(test)]
#[path = "win_red_list_tests.rs"]
pub(crate) mod tests;
