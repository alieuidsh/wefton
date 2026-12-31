#[cfg(windows)]
#[path = "win_space_acl_recovery.rs"]
mod recovery;
#[cfg(windows)]
use recovery::recovery_authorized;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

#[path = "win_space_acl_roots.rs"]
mod roots;
#[cfg(all(test, windows))]
use roots::INHERIT_DIR;
#[cfg(target_os = "windows")]
use roots::{metadata_ancestors, metadata_in_scope, open_metadata_path};
use roots::{open_and_verify, validate_spec};

#[path = "win_space_acl/platform.rs"]
mod platform;
#[path = "win_space_acl/reconcile.rs"]
mod reconcile;
#[path = "win_space_acl/validate.rs"]
mod validate;

#[cfg(not(target_os = "windows"))]
use platform::{
    ancestors_include, platform_apply_ace, platform_atomic_replace, platform_check_spelling,
    platform_delete_profile, platform_enforcement_available, platform_open_no_follow,
    platform_read_aces, platform_remove_exact, prove_under_data_root,
};
pub use platform::{
    capture_identity, current_owner_identity, ledger_path_for, process_creation, profile_sid,
};
#[cfg(target_os = "windows")]
use reconcile::reconcile_record;
use reconcile::reconcile_scan;
#[cfg(target_os = "windows")]
pub use reconcile::reconcile_with_teardown;
#[cfg(target_os = "windows")]
pub(super) use reconcile::{AuditPoint, OwnerHold, OwnerRule, owner_hold};
#[cfg(target_os = "windows")]
use reconcile::{Gate, open_recorded};
pub use reconcile::{OwnerState, ReconcileOutcome, RetainedEntry, reconcile};
#[cfg(target_os = "windows")]
use validate::validate_record;
use validate::{
    apply_one, check_ambiguous_sid, check_cross_space_overlap, check_enforcement,
    check_internal_overlap, check_profile_binding, grant_relative, overlap_refused,
    profile_name_valid, require_live_owner, rollback_applied, validate_sid,
};

#[cfg(target_os = "windows")]
pub(super) fn verify_host_only_directory(path: &Path) -> Result<(), WeftonError> {
    store::verify_host_only_directory(path)
}

#[cfg(target_os = "windows")]
pub(super) fn verify_host_only_directory_reading(
    path: &Path,
    reader: &dyn Fn(&[u8], u32, u8) -> bool,
) -> Result<(), WeftonError> {
    store::verify_host_only_directory_reading(path, reader)
}

#[cfg(target_os = "windows")]
pub(super) fn create_host_only_directory(
    parent: &Path,
    name: &str,
) -> Result<ObjectIdentity, WeftonError> {
    store::create_host_only_directory(parent, name)
}

const LEDGER_FORMAT: &str = "win-space-acl-ledger/1";
const LEDGER_DIR: &str = "win-space-acl";
const LEDGER_LOCK: &str = "ledger.lock";
const MAX_PROFILE_LEN: usize = 128;
const MAX_SID_LEN: usize = 68;

#[cfg(test)]
std::thread_local! {
    pub(crate) static APPLY_FAIL_AT: std::cell::Cell<usize> =
        const { std::cell::Cell::new(usize::MAX) };
    #[cfg(target_os = "windows")]
    static APPLY_DIFFERENT_AT: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
    pub(crate) static DURABILITY_FAIL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static COMMIT_OBSERVER: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
    pub(crate) static ENFORCE_BYPASS: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessClass {
    ReadWrite,
    ReadOnly,
    ReadExecuteEa,
    MetadataTraverse,
    ReadOnlyRootTraverse,
    ReadWriteRootTraverse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectIdentity {
    pub volume_serial: u64,
    pub file_id: u128,
    pub is_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceRoot {
    pub path: PathBuf,
    pub identity: ObjectIdentity,
    pub access: AccessClass,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnerIdentity {
    pub pid: u32,
    pub creation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceSpec {
    pub profile_name: String,
    pub sid: Vec<u8>,
    pub roots: Vec<SpaceRoot>,
    pub owner: OwnerIdentity,
    pub space_id: String,
    pub run_id: String,
    pub attempt_id: String,
    pub data_root: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedGrant {
    pub path: PathBuf,
    pub identity: ObjectIdentity,
    pub access: AccessClass,
    pub mask: u32,
    pub inherit_flags: u32,
    pub kind: AceKind,
}

#[derive(Debug)]
pub struct WinSpaceGrants {
    spec: SpaceSpec,
    applied: Vec<AppliedGrant>,
    ledger_path: PathBuf,
    #[cfg(target_os = "windows")]
    owned_job: Option<(u128, ObjectIdentity)>,
}

#[cfg(target_os = "windows")]
pub struct OwnedJobTeardownV1 {
    stopped: wefton_process::win_process::StoppedOwnedJob,
    data: ObjectIdentity,
    owner: OwnerIdentity,
    profile: String,
    sid: Vec<u8>,
}

#[cfg(target_os = "windows")]
impl OwnedJobTeardownV1 {
    fn authorizes(&self, dir: &LedgerDir, record: &LedgerRecord) -> bool {
        self.stopped.is_fresh()
            && record.job_id == Some(self.stopped.id())
            && dir.store.data.leaf.identity() == self.data
            && record.owner == self.owner
            && record.profile_name == self.profile
            && record.sid == self.sid
    }

    pub(super) fn stop(
        grants: &WinSpaceGrants,
        job: wefton_process::win_process::JobObject,
        deadline: std::time::Instant,
    ) -> Result<Self, WeftonError> {
        let (_, data) = grants
            .owned_job
            .filter(|(id, _)| job.teardown_id() == Some(*id))
            .ok_or_else(job_binding_refused)?;
        let stopped = job.stop_for_teardown(deadline)?;
        Ok(Self {
            stopped,
            data,
            owner: grants.spec.owner,
            profile: grants.spec.profile_name.clone(),
            sid: grants.spec.sid.clone(),
        })
    }
}

#[cfg(target_os = "windows")]
fn job_binding_refused() -> WeftonError {
    refusal(
        ErrorCode::Forbidden,
        "job_binding_unavailable",
        "launcher and Job must match the profile grant",
    )
}

impl WinSpaceGrants {
    pub fn acquire(spec: SpaceSpec) -> Result<WinSpaceGrants, WeftonError> {
        Self::acquire_inner(spec, None, false)
    }

    #[cfg(target_os = "windows")]
    pub(super) fn acquire_for_job(
        spec: SpaceSpec,
        job: &mut wefton_process::win_process::JobObject,
    ) -> Result<Self, WeftonError> {
        Self::acquire_owned(spec, job, false)
    }

    #[cfg(target_os = "windows")]
    pub(super) fn acquire_owned(
        spec: SpaceSpec,
        job: &mut wefton_process::win_process::JobObject,
        metadata_ancestors: bool,
    ) -> Result<Self, WeftonError> {
        if current_owner_identity() != Some(spec.owner) {
            return Err(job_binding_refused());
        }
        Self::acquire_inner(spec, Some(job.bind_for_teardown()?), metadata_ancestors)
    }

    fn acquire_inner(
        spec: SpaceSpec,
        job_id: Option<u128>,
        _metadata_ancestors: bool,
    ) -> Result<Self, WeftonError> {
        validate_spec(&spec)?;
        let pinned = pinned_ledger_dir(&spec.data_root, true)?;
        let Some(pinned_dir) = pinned else {
            return Err(refusal(
                ErrorCode::Forbidden,
                "policy_denied",
                "grant ledger path is not a directory",
            ));
        };
        let _lock = take_ledger_lock(&pinned_dir)?;
        reconcile_scan(
            &pinned_dir,
            #[cfg(target_os = "windows")]
            None,
        )?;
        let ledger_path = ledger_path_for(&spec.data_root, &spec.profile_name)?;
        let name = ledger_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(overlap_refused)?;
        let names = pinned_dir.names()?;
        if names.iter().any(|stored| stored.eq_ignore_ascii_case(name)) {
            return Err(refusal(
                ErrorCode::InvalidInput,
                "grant_already_held",
                "this profile already holds a live grant; reconcile first",
            ));
        }
        let mut checked = Vec::with_capacity(spec.roots.len());
        for root in &spec.roots {
            checked.push(open_and_verify(
                root,
                &spec.data_root,
                #[cfg(target_os = "windows")]
                &pinned_dir.store.data.leaf,
            )?);
        }
        check_internal_overlap(&checked)?;
        let _held = check_cross_space_overlap(&pinned_dir, &names, &spec.sid, &checked)?;
        #[cfg(target_os = "windows")]
        let metadata_roots = if _metadata_ancestors {
            metadata_ancestors(&pinned_dir, &spec.roots)?
        } else {
            Vec::new()
        };
        #[cfg(target_os = "windows")]
        for root in &metadata_roots {
            checked.push(open_and_verify(
                root,
                &spec.data_root,
                &pinned_dir.store.data.leaf,
            )?);
        }
        check_enforcement(&checked)?;
        check_ambiguous_sid(&checked, &spec.sid)?;
        let applied: Vec<AppliedGrant> = checked
            .iter()
            .map(|c| AppliedGrant {
                path: c.root.path.clone(),
                identity: c.root.identity,
                access: c.root.access,
                mask: c.root.access.mask(),
                inherit_flags: c.root.access.inherit_for(c.root.identity.is_dir),
                kind: AceKind::Allow,
            })
            .collect();
        write_ledger(&pinned_dir, name, &spec, &applied, job_id)?;
        #[cfg(test)]
        COMMIT_OBSERVER.with(|hook| {
            if let Some(observer) = hook.take() {
                observer();
            }
        });
        for (done, (c, grant)) in checked.iter().zip(applied.iter()).enumerate() {
            if let Err(e) = require_live_owner(&spec.owner)
                .and_then(|()| apply_one(&c.handle, grant, &spec.sid, done))
            {
                let failed = rollback_applied(&checked, done + 1, &spec);
                if failed == 0 {
                    let _ = pinned_dir.remove(name);
                }
                return Err(e);
            }
        }
        Ok(WinSpaceGrants {
            spec,
            applied,
            ledger_path,
            #[cfg(target_os = "windows")]
            owned_job: job_id.map(|id| (id, pinned_dir.store.data.leaf.identity())),
        })
    }

    pub fn spec(&self) -> &SpaceSpec {
        &self.spec
    }

    pub fn applied(&self) -> &[AppliedGrant] {
        &self.applied
    }

    pub fn ledger_path(&self) -> &Path {
        &self.ledger_path
    }
}

struct CheckedRoot<'a> {
    root: &'a SpaceRoot,
    handle: CheckedHandle,
    #[cfg(target_os = "windows")]
    parents: Vec<CheckedHandle>,
}

impl CheckedRoot<'_> {
    fn is_under(&self, id: &ObjectIdentity) -> Result<bool, WeftonError> {
        #[cfg(target_os = "windows")]
        return Ok(self.parents.iter().any(|p| p.identity() == *id));
        #[cfg(not(target_os = "windows"))]
        ancestors_include(&self.root.path, id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LedgerGrant {
    path: PathBuf,
    volume_serial: u64,
    file_id: u128,
    is_dir: bool,
    access: AccessClass,
    mask: u32,
    inherit_flags: u32,
}

impl LedgerGrant {
    fn identity(&self) -> ObjectIdentity {
        ObjectIdentity {
            volume_serial: self.volume_serial,
            file_id: self.file_id,
            is_dir: self.is_dir,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LedgerRecord {
    profile_name: String,
    sid: Vec<u8>,
    owner: OwnerIdentity,
    #[cfg(target_os = "windows")]
    job_id: Option<u128>,
    #[cfg(target_os = "windows")]
    recovery: Option<(u32, u64)>,
    space_id: String,
    run_id: String,
    attempt_id: String,
    grants: Vec<LedgerGrant>,
    profile_pending: bool,
}

fn refusal(code: ErrorCode, reason: &str, message: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_error(code, message, &details, &held_value_registry())
}

fn io_error(err: &std::io::Error) -> WeftonError {
    let code = if err.kind() == std::io::ErrorKind::NotFound {
        ErrorCode::NotFound
    } else {
        ErrorCode::IoError
    };
    refusal(code, "io_error", "filesystem operation failed")
}

fn refusal_reason(err: &WeftonError) -> Option<String> {
    match err.details.get("reason") {
        Some(JsonValue::String(s)) => Some(s.clone()),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AceRecord {
    pub kind: AceKind,
    pub flags: u32,
    pub mask: u32,
    pub sid: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AceKind {
    Allow,
    Deny,
    Other(u8),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoveResult {
    Removed(usize),
    Absent,
    Failed(String),
}

pub struct CheckedHandle {
    #[cfg(target_os = "windows")]
    pub(super) handle: windows::Win32::Foundation::HANDLE,
    identity: ObjectIdentity,
}

impl CheckedHandle {
    pub fn identity(&self) -> ObjectIdentity {
        self.identity
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
impl Drop for CheckedHandle {
    fn drop(&mut self) {
        // SAFETY: handle came from CreateFileW and is closed exactly once here.
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

#[cfg(not(target_os = "windows"))]
#[path = "win_space_acl_portable_owner.rs"]
mod portable_owner;

#[cfg(not(target_os = "windows"))]
use portable_owner::{owner_state, platform_current_owner, platform_process_creation};

#[cfg(not(target_os = "windows"))]
pub fn platform_effective_rights(_path: &Path, _sid: &[u8]) -> Result<u32, WeftonError> {
    Err(refusal(
        ErrorCode::Unsupported,
        "windows_only",
        "effective-rights inspection is unavailable on this platform",
    ))
}

#[path = "win_space_acl_store.rs"]
mod store;

#[cfg(target_os = "windows")]
#[path = "win_space_acl_control.rs"]
mod control;
#[cfg(target_os = "windows")]
pub(crate) use control::{ControlDir, ControlLock};
#[path = "win_space_acl_stale.rs"]
mod stale;
#[cfg(target_os = "windows")]
pub use stale::set_grant_audit_mirror;
pub use stale::{ClearedGrant, clear_record};

use store::{LedgerDir, parse_ledger, pinned_ledger_dir, take_ledger_lock, write_ledger};

#[cfg(target_os = "windows")]
#[path = "win_space_acl_win.rs"]
mod win_impl;

#[cfg(target_os = "windows")]
use win_impl::{
    owner_state, platform_apply_ace, platform_check_spelling, platform_current_owner,
    platform_delete_profile, platform_enforcement_available, platform_process_creation,
    platform_read_aces, platform_sid_valid,
};

#[cfg(all(test, target_os = "windows"))]
use win_impl::{platform_open_no_follow, platform_remove_exact};

#[cfg(target_os = "windows")]
pub use win_impl::platform_effective_rights;

#[cfg(test)]
#[path = "win_space_acl_testkit.rs"]
mod testkit;

#[cfg(test)]
#[path = "win_space_acl_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "win_space_acl_tests2.rs"]
mod tests2;

#[cfg(all(test, target_os = "windows"))]
#[path = "win_space_acl_win_tests.rs"]
mod win_tests;

#[cfg(all(test, target_os = "windows"))]
#[path = "win_space_acl_stale_tests.rs"]
mod stale_tests;
