//! Reconcile stale grant ledgers once their owners have exited.

use std::path::Path;

use wefton_foundation::core_error::WeftonError;

#[cfg(not(target_os = "windows"))]
use super::platform_remove_exact;
use super::validate::validate_record;
#[cfg(target_os = "windows")]
use super::{AccessClass, LedgerGrant, ledger_path_for};
use super::{
    LedgerDir, LedgerRecord, OwnerIdentity, RemoveResult, current_owner_identity, owner_state,
    parse_ledger, pinned_ledger_dir, platform_delete_profile, take_ledger_lock,
};
#[cfg(target_os = "windows")]
use super::{OwnedJobTeardownV1, job_binding_refused};
#[cfg(target_os = "windows")]
use super::{open_metadata_path, recovery_authorized, win_impl};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReconcileOutcome {
    pub scanned: usize,
    pub cleaned: usize,
    pub removed_aces: usize,
    pub profiles_cleared: usize,
    pub retained: Vec<RetainedEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetainedEntry {
    pub ledger: String,
    pub reason: String,
}

pub fn reconcile(data_root: &Path) -> Result<ReconcileOutcome, WeftonError> {
    reconcile_inner(
        data_root,
        #[cfg(target_os = "windows")]
        None,
    )
}

#[cfg(target_os = "windows")]
pub fn reconcile_with_teardown(
    data_root: &Path,
    evidence: &OwnedJobTeardownV1,
) -> Result<ReconcileOutcome, WeftonError> {
    reconcile_inner(data_root, Some(evidence))
}

fn reconcile_inner(
    data_root: &Path,
    #[cfg(target_os = "windows")] evidence: Option<&OwnedJobTeardownV1>,
) -> Result<ReconcileOutcome, WeftonError> {
    let Some(dir) = pinned_ledger_dir(data_root, false)? else {
        return Ok(ReconcileOutcome::default());
    };
    let _lock = take_ledger_lock(&dir)?;
    reconcile_scan(
        &dir,
        #[cfg(target_os = "windows")]
        evidence,
    )
}

pub(super) fn reconcile_scan(
    dir: &LedgerDir,
    #[cfg(target_os = "windows")] evidence: Option<&OwnedJobTeardownV1>,
) -> Result<ReconcileOutcome, WeftonError> {
    let mut outcome = ReconcileOutcome::default();
    #[cfg(target_os = "windows")]
    let mut names = if let Some(proof) = evidence {
        if dir.store.data.leaf.identity() != proof.data {
            return Err(job_binding_refused());
        }
        let path = ledger_path_for(&dir.data_root, &proof.profile)?;
        vec![
            path.file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(job_binding_refused)?
                .to_owned(),
        ]
    } else {
        dir.names()?
    };
    #[cfg(not(target_os = "windows"))]
    let mut names = dir.names()?;
    names.sort();
    for name in names {
        outcome.scanned += 1;
        let bytes = match dir.read(&name) {
            Ok(b) => b,
            Err(_) => {
                outcome.retained.push(RetainedEntry {
                    ledger: name,
                    reason: "ledger_corrupt".to_string(),
                });
                continue;
            }
        };
        let record = match parse_ledger(&bytes) {
            Ok(r) => r,
            Err(_) => {
                outcome.retained.push(RetainedEntry {
                    ledger: name,
                    reason: "ledger_corrupt".to_string(),
                });
                continue;
            }
        };
        if validate_record(dir, &name, &record).is_err() {
            outcome.retained.push(RetainedEntry {
                ledger: name,
                reason: "ledger_corrupt".to_string(),
            });
            continue;
        }
        #[cfg(target_os = "windows")]
        let may_reconcile = match evidence {
            Some(proof) => {
                proof.authorizes(dir, &record)
                    && owner_hold(&record.owner, OwnerRule::ExitedOrSelf).is_none()
            }
            None => owner_hold(&record.owner, OwnerRule::Exited).is_none(),
        };
        #[cfg(not(target_os = "windows"))]
        let may_reconcile = owner_hold(&record.owner, OwnerRule::Exited).is_none();
        if may_reconcile {
            reconcile_record(
                dir,
                &name,
                &record,
                &mut outcome,
                #[cfg(target_os = "windows")]
                Gate::Job(evidence),
                None,
            );
        } else {
            outcome.retained.push(RetainedEntry {
                ledger: name,
                reason: owner_hold(&record.owner, OwnerRule::Exited)
                    .map_or("job_teardown_unproven", OwnerHold::reason)
                    .to_owned(),
            });
        }
    }
    Ok(outcome)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerState {
    Live,
    Dead,
    Unknown,
}

/// Which owners the one owner rule lets a removal go ahead for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnerRule {
    /// Only an owner process proven to have exited.
    Exited,
    /// An exited owner, or this very process tearing down a space it owns.
    ExitedOrSelf,
}

/// Why the owner rule keeps a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnerHold {
    /// The owner process still runs.
    Running,
    /// The owner process cannot be checked (for example it belongs to another account),
    /// so it may still run.
    Unknown,
}

impl OwnerHold {
    pub(super) fn reason(self) -> &'static str {
        match self {
            OwnerHold::Running => "owner_live",
            OwnerHold::Unknown => "owner_unknown",
        }
    }
}

/// The one owner rule for every path that removes a record's entries, profile or file
/// (cleanup after a Job, stale removal, recovery proof and `clear-grant`): removal goes
/// ahead only when the owner process is proven to have exited, or, under
/// [`OwnerRule::ExitedOrSelf`], when this process is the owner. An owner that runs or that
/// cannot be checked keeps the record.
pub(crate) fn owner_hold(owner: &OwnerIdentity, rule: OwnerRule) -> Option<OwnerHold> {
    match owner_state(owner) {
        OwnerState::Dead => None,
        OwnerState::Live
            if rule == OwnerRule::ExitedOrSelf && current_owner_identity() == Some(*owner) =>
        {
            None
        }
        OwnerState::Live => Some(OwnerHold::Running),
        OwnerState::Unknown => Some(OwnerHold::Unknown),
    }
}

/// What lets a record be cleaned: proof that its Job is gone, or (for a stale record,
/// whose every object is already gone) that its owner process has exited.
#[cfg(target_os = "windows")]
#[derive(Clone, Copy)]
pub(super) enum Gate<'a> {
    Job(Option<&'a OwnedJobTeardownV1>),
    Stale,
}

#[cfg(target_os = "windows")]
impl Gate<'_> {
    fn owner_rule(self) -> OwnerRule {
        match self {
            Gate::Job(_) => OwnerRule::ExitedOrSelf,
            Gate::Stale => OwnerRule::Exited,
        }
    }
}

#[cfg(target_os = "windows")]
fn gate_open(dir: &LedgerDir, record: &LedgerRecord, gate: Gate<'_>) -> Result<(), &'static str> {
    match gate {
        Gate::Job(evidence) if recovery_authorized(dir, record, evidence) => Ok(()),
        Gate::Job(_) => Err("job_teardown_unproven"),
        Gate::Stale => {
            owner_hold(&record.owner, OwnerRule::Exited).map_or(Ok(()), |hold| Err(hold.reason()))
        }
    }
}

/// The two points where a removal that keeps an audit trail writes to it: before the
/// first change (so no change is ever made unaudited), and before the record file, the
/// last step, is removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AuditPoint {
    Begin,
    Commit,
}

pub(super) fn reconcile_record(
    dir: &LedgerDir,
    name: &str,
    record: &LedgerRecord,
    outcome: &mut ReconcileOutcome,
    #[cfg(target_os = "windows")] gate: Gate<'_>,
    audit: Option<&dyn Fn(AuditPoint) -> bool>,
) {
    #[cfg(target_os = "windows")]
    if let Err(reason) = gate_open(dir, record, gate) {
        outcome.retained.push(RetainedEntry {
            ledger: name.to_owned(),
            reason: reason.to_owned(),
        });
        return;
    }
    #[cfg(target_os = "windows")]
    let pinned = {
        let resolved: Result<Vec<_>, _> = record
            .grants
            .iter()
            .map(|grant| open_recorded(dir, grant))
            .collect();
        match resolved {
            Ok(paths) => paths,
            Err(reason) => {
                outcome.retained.push(RetainedEntry {
                    ledger: name.to_owned(),
                    reason: reason.to_owned(),
                });
                return;
            }
        }
    };
    if audit.is_some_and(|audit| !audit(AuditPoint::Begin)) {
        outcome.retained.push(RetainedEntry {
            ledger: name.to_owned(),
            reason: "audit_write_failed".to_owned(),
        });
        return;
    }
    let mut removed_here = 0usize;
    let mut retain_reason: Option<String> = None;
    #[cfg(target_os = "windows")]
    let mut pinned = pinned.iter();
    for grant in &record.grants {
        #[cfg(target_os = "windows")]
        if let Err(reason) = gate_open(dir, record, gate) {
            retain_reason = Some(reason.into());
            break;
        }
        #[cfg(target_os = "windows")]
        let outcome = pinned
            .next()
            .expect("preflight resolved each grant")
            .as_ref()
            .map_or(RemoveResult::Absent, |pinned| {
                win_impl::remove_exact_handle(
                    &pinned.leaf,
                    &record.sid,
                    grant.mask,
                    grant.inherit_flags,
                )
            });
        #[cfg(not(target_os = "windows"))]
        let outcome = platform_remove_exact(
            &dir.data_root,
            &grant.path,
            &grant.identity(),
            &record.sid,
            grant.mask,
            grant.inherit_flags,
        );
        match outcome {
            RemoveResult::Absent => {}
            RemoveResult::Removed(n) => {
                removed_here += n;
            }
            RemoveResult::Failed(reason) => {
                retain_reason = Some(reason);
            }
        }
    }
    outcome.removed_aces += removed_here;
    if retain_reason.is_none() {
        let delete_profile = record.profile_pending || !record.grants.is_empty();
        if delete_profile {
            #[cfg(target_os = "windows")]
            let rule = gate.owner_rule();
            #[cfg(not(target_os = "windows"))]
            let rule = OwnerRule::Exited;
            if let Some(hold) = owner_hold(&record.owner, rule) {
                outcome.retained.push(RetainedEntry {
                    ledger: name.to_string(),
                    reason: hold.reason().to_string(),
                });
                return;
            }
        }
        #[cfg(target_os = "windows")]
        if let Err(reason) = gate_open(dir, record, gate) {
            outcome.retained.push(RetainedEntry {
                ledger: name.to_string(),
                reason: reason.to_string(),
            });
            return;
        }
        if delete_profile {
            match platform_delete_profile(&record.profile_name) {
                Ok(()) => {
                    outcome.profiles_cleared += 1;
                }
                Err(reason) => {
                    outcome.retained.push(RetainedEntry {
                        ledger: name.to_string(),
                        reason,
                    });
                    return;
                }
            }
        }
        if audit.is_some_and(|audit| !audit(AuditPoint::Commit)) {
            outcome.retained.push(RetainedEntry {
                ledger: name.to_string(),
                reason: "audit_write_failed".to_string(),
            });
            return;
        }
        if dir.remove(name).is_ok() {
            outcome.cleaned += 1;
        } else {
            outcome.retained.push(RetainedEntry {
                ledger: name.to_string(),
                reason: "ledger_removal_failed".to_string(),
            });
        }
    } else {
        outcome.retained.push(RetainedEntry {
            ledger: name.to_string(),
            reason: retain_reason.unwrap_or_else(|| "removal_failed".to_string()),
        });
    }
}

/// Opens one recorded object for cleanup by its recorded identity; `None` when the object
/// is proven gone from its volume (by object ID, never by path).
#[cfg(target_os = "windows")]
pub(super) fn open_recorded(
    dir: &LedgerDir,
    grant: &LedgerGrant,
) -> Result<Option<win_impl::handles::PinnedPath>, &'static str> {
    if grant.access != AccessClass::MetadataTraverse {
        return win_impl::open_for_cleanup(
            &dir.data_root,
            &dir.store.data,
            &grant.path,
            &grant.identity(),
        );
    }
    match open_metadata_path(
        &dir.data_root,
        &dir.store.data.leaf,
        &grant.path,
        win_impl::handles::ACL_WRITE,
    ) {
        Ok(path) if path.leaf.identity() == grant.identity() => Ok(Some(path)),
        _ => {
            let volume = dir
                .store
                .data
                .parents
                .first()
                .unwrap_or(&dir.store.data.leaf);
            if win_impl::identity_state(volume, &grant.identity())
                == win_impl::handles::IdLookup::Absent
            {
                Ok(None)
            } else {
                Err("identity_unresolved")
            }
        }
    }
}
