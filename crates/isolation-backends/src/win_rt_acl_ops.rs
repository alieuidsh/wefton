use super::os::{self, Dacl, Object, RawAce};
use super::{
    INSTALL_FILE, InstallRecord, LEDGER_FILE, LEDGER_LOCK_FILE, LedgerRow, LedgerView, RowState,
    encode_header, encode_intent, encode_mark, failure, parse_ledger, same_target,
};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use wefton_contracts::win_acl_records::{
    AclRow, AclRowKind, AclTarget, ENVIRONMENT_RID, INHERIT_DIR, INHERIT_NONE, InstallPrefix,
    LABEL_LOW_RID, LABEL_NO_WRITE_UP, MASK_FULL, MASK_LIST_ONLY, MASK_READ_EXECUTE,
    MASK_TRAVERSE_ONLY, RowOwner, control_dir, login_dir, logins_dir, runtimes_dir,
    sid_text_to_bytes, space_dir, spaces_dir, valid_folder_id,
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

const LOCK_WAIT: Duration = Duration::from_secs(10);
const WALK_MAX_ENTRIES: usize = 50_000;
const WALK_MAX_TIME: Duration = Duration::from_secs(30);
const WALK_MAX_DEPTH: usize = 64;
const MAX_LOGIN_FOLDERS: usize = 64;

pub trait AclProgress {
    fn intent_durable(&mut self, row: &LedgerRow);
    fn ace_written(&mut self, _row: &LedgerRow) {}
}

#[derive(Debug, Default)]
pub struct RowCounter {
    pub intents: usize,
}

impl AclProgress for RowCounter {
    fn intent_durable(&mut self, _row: &LedgerRow) {
        self.intents += 1;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallFacts {
    pub data_dir: String,
    pub prefix: InstallPrefix,
    pub ancestors: Vec<(String, bool)>,
    pub agents: Vec<(String, u32)>,
    pub logins: Vec<(String, u32)>,
    pub registry_keys: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReconcileReport {
    pub completed: usize,
    pub reapplied: usize,
    pub retired: usize,
    pub torn_tail_dropped: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupReport {
    pub prefix: String,
    pub rows_planned: usize,
    pub rows_written: usize,
    pub reconcile: ReconcileReport,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceReport {
    pub agent: String,
    pub sid: String,
    pub path: String,
    pub rows_written: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevokeReport {
    pub rows_removed: usize,
    pub swept_removed: usize,
    pub labels_restored: usize,
    pub remaining: Vec<String>,
    pub labels_not_restored: Vec<String>,
    pub truncated: bool,
    /// Entries for the install's environment SID removed from the window station and desktop
    /// objects of this logon session (restricted launches stamp them).
    pub window_entries_removed: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskAce {
    pub target: AclTarget,
    pub kind: AclRowKind,
    pub sid: String,
    pub mask: u32,
    pub inherit: u8,
    pub inherited: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub reason: &'static str,
    pub target: AclTarget,
    pub sid: Option<String>,
    pub kind: &'static str,
    pub mask: u32,
    pub inherit: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditReport {
    pub installed: bool,
    pub live_rows: usize,
    pub explicit_aces: usize,
    pub missing: Vec<Finding>,
    /// Entries of a closed ledger row still on disk; `doctor --fix` removes them.
    pub orphans: Vec<Finding>,
    pub orphans_removed: usize,
    /// Entries with this install's SID prefix that no ledger row records; never removed.
    pub unrecorded: Vec<Finding>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchIdentities {
    pub agent: Vec<u8>,
    pub environment: Vec<u8>,
    pub login: Option<Vec<u8>>,
    pub space: PathBuf,
}

type Planner<'a, T> = &'a dyn Fn(&T) -> Result<Vec<AclRow>, WeftonError>;

struct Paths {
    data: PathBuf,
    data_text: String,
    control: PathBuf,
    /// Folders outside the data folder that wefton manages as a whole (an approved dedicated
    /// login folder): an inherited entry there reaches the objects already inside.
    managed: Vec<String>,
}

impl Paths {
    fn new(data: &Path) -> Result<Self, WeftonError> {
        let absolute = std::path::absolute(data).map_err(|_| invalid_data(data))?;
        let text = absolute
            .to_string_lossy()
            .trim_end_matches('\\')
            .to_string();
        let text = text.strip_prefix("\\\\?\\").unwrap_or(&text).to_string();
        let b = text.as_bytes();
        if b.len() < 4 || !b[0].is_ascii_alphabetic() || b[1] != b':' || b[2] != b'\\' {
            return Err(invalid_data(data));
        }
        Ok(Self {
            data: PathBuf::from(&text),
            control: PathBuf::from(control_dir(&text)),
            data_text: text,
            managed: Vec::new(),
        })
    }
}

fn invalid_data(data: &Path) -> WeftonError {
    failure(
        ErrorCode::InvalidInput,
        "acl_plan_refused",
        &data.to_string_lossy(),
    )
}

struct LedgerLock(#[allow(dead_code)] std::fs::File);

fn lock(control: &Path) -> Result<LedgerLock, WeftonError> {
    use std::os::windows::fs::OpenOptionsExt;
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(control.join(LEDGER_LOCK_FILE))
        {
            Ok(file) => return Ok(LedgerLock(file)),
            Err(e) if e.raw_os_error() == Some(32) && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) if e.raw_os_error() == Some(32) => {
                return Err(failure(ErrorCode::Conflict, "acl_ledger_busy", ""));
            }
            // No control folder: the data folder was never set up for restricted launches.
            Err(e) if e.raw_os_error() == Some(3) && !control.exists() => {
                return Err(failure(
                    ErrorCode::Conflict,
                    "sandbox_setup_required",
                    &control.parent().unwrap_or(control).to_string_lossy(),
                ));
            }
            Err(_) => {
                return Err(failure(
                    ErrorCode::IoError,
                    "acl_ledger_io",
                    LEDGER_LOCK_FILE,
                ));
            }
        }
    }
}

struct Ledger {
    file: std::fs::File,
    view: LedgerView,
}

impl Ledger {
    fn open(control: &Path, prefix: &InstallPrefix) -> Result<Self, WeftonError> {
        let path = control.join(LEDGER_FILE);
        let io = || failure(ErrorCode::IoError, "acl_ledger_io", LEDGER_FILE);
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|_| io())?;
        let mut bytes = Vec::new();
        {
            use std::io::Read;
            (&file)
                .take(super::MAX_LEDGER_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| io())?;
        }
        if bytes.is_empty() {
            file.write_all(encode_header(prefix).as_bytes())
                .and_then(|()| file.sync_all())
                .map_err(|_| io())?;
            bytes = encode_header(prefix).into_bytes();
        }
        let view = parse_ledger(&bytes)?;
        if view.prefix != *prefix {
            return Err(failure(
                ErrorCode::IntegrityFailure,
                "acl_ledger_corrupt",
                "prefix",
            ));
        }
        Ok(Self { file, view })
    }

    fn drop_torn_tail(&mut self) -> Result<bool, WeftonError> {
        if !self.view.torn {
            return Ok(false);
        }
        self.file
            .set_len(self.view.valid_len)
            .and_then(|()| self.file.sync_all())
            .map_err(|_| failure(ErrorCode::IoError, "acl_ledger_io", LEDGER_FILE))?;
        self.view.torn = false;
        Ok(true)
    }

    fn append(&mut self, line: &str) -> Result<(), WeftonError> {
        use std::io::Seek;
        self.file
            .seek(std::io::SeekFrom::Start(self.view.valid_len))
            .and_then(|_| self.file.write_all(line.as_bytes()))
            .and_then(|()| self.file.sync_all())
            .map_err(|_| failure(ErrorCode::IoError, "acl_ledger_io", LEDGER_FILE))?;
        self.view.valid_len += line.len() as u64;
        Ok(())
    }

    fn intent(&mut self, row: LedgerRow) -> Result<usize, WeftonError> {
        self.append(&encode_intent(&row))?;
        self.view.rows.push((row, RowState::Intent));
        Ok(self.view.rows.len() - 1)
    }

    fn mark(&mut self, index: usize, state: RowState) -> Result<(), WeftonError> {
        let seq = self.view.rows[index].0.seq;
        self.append(&encode_mark(seq, state))?;
        self.view.rows[index].1 = state;
        Ok(())
    }
}

fn read_record(control: &Path) -> Result<Option<InstallRecord>, WeftonError> {
    match std::fs::read(control.join(INSTALL_FILE)) {
        Ok(bytes) => InstallRecord::parse(&bytes).map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(failure(ErrorCode::IoError, "acl_ledger_io", INSTALL_FILE)),
    }
}

fn write_record(control: &Path, record: &InstallRecord) -> Result<(), WeftonError> {
    let io = || failure(ErrorCode::IoError, "acl_ledger_io", INSTALL_FILE);
    let temp = control.join(format!("{INSTALL_FILE}.tmp"));
    let mut file = std::fs::File::create(&temp).map_err(|_| io())?;
    file.write_all(record.encode().as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|_| io())?;
    drop(file);
    std::fs::rename(&temp, control.join(INSTALL_FILE)).map_err(|_| io())
}

fn installed(paths: &Paths) -> Result<InstallRecord, WeftonError> {
    read_record(&paths.control)?
        .ok_or_else(|| failure(ErrorCode::NotFound, "acl_install_missing", ""))
}

#[path = "win_rt_acl_ops/install_setup.rs"]
mod install_setup;
#[path = "win_rt_acl_ops/launch_convergence.rs"]
mod launch_convergence;
#[path = "win_rt_acl_ops/revoke_audit.rs"]
mod revoke_audit;
#[path = "win_rt_acl_ops/row_application.rs"]
mod row_application;

use install_setup::{KeyState, ancestors_of, ensure_dir, key_state};
pub use install_setup::{
    LEADER_KEY_FILE, create_space, leader_key_state, probe_launch_sids,
    registry_keys_needing_admin, retire_space, setup,
};
use launch_convergence::drive_text;
pub use launch_convergence::{GrantAccess, LaunchConvergence, LaunchGrant, converge_launch};
pub use revoke_audit::{GrantedEntry, audit, granted_entries, launch_identities, revoke_all};
use row_application::{
    Entry, apply_row, open_target, parse_label, present, reconcile_locked, remove_one, subject,
    sweep_explicit, unperform, within,
};
