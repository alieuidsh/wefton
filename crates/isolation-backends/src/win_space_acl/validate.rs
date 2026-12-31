//! Validate specs and roots; check overlaps; apply and roll back grants.

use std::path::{Path, PathBuf};

use wefton_foundation::core_error::{ErrorCode, WeftonError};

#[cfg(all(test, target_os = "windows"))]
use super::APPLY_DIFFERENT_AT;
#[cfg(not(target_os = "windows"))]
use super::platform_remove_exact;
#[cfg(test)]
use super::{APPLY_FAIL_AT, ENFORCE_BYPASS};
use super::{
    AccessClass, AppliedGrant, CheckedHandle, CheckedRoot, LEDGER_DIR, LedgerDir, LedgerRecord,
    MAX_PROFILE_LEN, MAX_SID_LEN, OwnerIdentity, OwnerState, RemoveResult, SpaceRoot, SpaceSpec,
    ledger_path_for, owner_state, parse_ledger, platform_apply_ace, platform_enforcement_available,
    platform_read_aces, refusal, stale,
};
#[cfg(target_os = "windows")]
use super::{metadata_in_scope, platform_sid_valid, win_impl};

pub(super) fn profile_name_valid(name: &str) -> bool {
    if name.is_empty() || name.len() > MAX_PROFILE_LEN {
        return false;
    }
    if name == "." || name == ".." {
        return false;
    }
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

pub(super) fn check_profile_binding(_profile: &str, _sid: &[u8]) -> Result<(), WeftonError> {
    #[cfg(target_os = "windows")]
    if !crate::win_mxc_os::derive_sid_for_acl(_profile).is_ok_and(|sid| sid == _sid) {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "invalid_input",
            "space SID does not match the profile",
        ));
    }
    Ok(())
}

pub(super) fn require_live_owner(owner: &OwnerIdentity) -> Result<(), WeftonError> {
    if owner.pid == 0 || owner.creation == 0 || owner_state(owner) != OwnerState::Live {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "owner_unconfirmed",
            "a live owner PID and matching creation identity are required",
        ));
    }
    Ok(())
}

pub(super) fn grant_relative(data_root: &Path, path: &Path) -> Result<PathBuf, WeftonError> {
    use std::path::Component;
    let denied = || {
        refusal(
            ErrorCode::Forbidden,
            "scope_denied",
            "object is outside the grant scope",
        )
    };
    #[cfg(target_os = "windows")]
    let relative: PathBuf = {
        use std::path::Prefix;
        let mut root = data_root.components();
        let mut grant = path.components();
        let drive = |part| match part {
            Some(Component::Prefix(p)) => match p.kind() {
                Prefix::Disk(d) | Prefix::VerbatimDisk(d) => Some(d.to_ascii_uppercase()),
                _ => None,
            },
            _ => None,
        };
        let root_drive = drive(root.next()).ok_or_else(denied)?;
        if drive(grant.next()) != Some(root_drive)
            || root.next() != Some(Component::RootDir)
            || grant.next() != Some(Component::RootDir)
        {
            return Err(denied());
        }
        for part in root {
            let (Component::Normal(expected), Some(Component::Normal(actual))) =
                (part, grant.next())
            else {
                return Err(denied());
            };
            if expected.to_str().ok_or_else(denied)?.to_uppercase()
                != actual.to_str().ok_or_else(denied)?.to_uppercase()
            {
                return Err(denied());
            }
        }
        if !grant.clone().all(|c| matches!(c, Component::Normal(_))) {
            return Err(denied());
        }
        grant.collect()
    };
    #[cfg(not(target_os = "windows"))]
    let relative = path
        .strip_prefix(data_root)
        .map_err(|_| denied())?
        .to_path_buf();
    let mut parts = relative.components();
    if !matches!(parts.next(), Some(Component::Normal(first))
        if !first.to_string_lossy().eq_ignore_ascii_case(LEDGER_DIR))
        || !parts.all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(denied());
    }
    Ok(relative)
}

pub(super) fn validate_record(
    dir: &LedgerDir,
    name: &str,
    record: &LedgerRecord,
) -> Result<(), ()> {
    let data_root = &dir.data_root;
    let path = ledger_path_for(data_root, &record.profile_name).map_err(|_| ())?;
    if path.file_name().and_then(|n| n.to_str()) != Some(name) {
        return Err(());
    }
    check_profile_binding(&record.profile_name, &record.sid).map_err(|_| ())?;
    let mut identities = std::collections::BTreeSet::new();
    for grant in &record.grants {
        if grant.access == AccessClass::MetadataTraverse {
            #[cfg(not(target_os = "windows"))]
            return Err(());
            #[cfg(target_os = "windows")]
            if record.job_id.is_none()
                || !grant.is_dir
                || !record.grants.iter().any(|leaf| {
                    leaf.access != AccessClass::MetadataTraverse
                        && leaf.volume_serial == grant.volume_serial
                        && grant_relative(&grant.path, &leaf.path).is_ok()
                        && grant_relative(data_root, &leaf.path).is_ok()
                })
                || !metadata_in_scope(data_root, &grant.path)
            {
                return Err(());
            }
        } else {
            grant_relative(data_root, &grant.path).map_err(|_| ())?;
        }
        if !identities.insert((grant.volume_serial, grant.file_id)) {
            return Err(());
        }
    }
    Ok(())
}

pub(super) fn check_internal_overlap(checked: &[CheckedRoot<'_>]) -> Result<(), WeftonError> {
    for (i, a) in checked.iter().enumerate() {
        for b in &checked[i + 1..] {
            if a.root.access != b.root.access
                && (a.is_under(&b.root.identity)? || b.is_under(&a.root.identity)?)
            {
                return Err(overlap_refused());
            }
        }
    }
    Ok(())
}

pub(super) fn validate_sid(sid: &[u8]) -> Result<(), WeftonError> {
    if sid.len() < 8 || sid.len() > MAX_SID_LEN || !(sid.len() - 8).is_multiple_of(4) || sid[0] != 1
    {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "invalid_input",
            "space SID is malformed",
        ));
    }
    if sid.len() != 8 + usize::from(sid[1]) * 4 {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "invalid_input",
            "space SID is malformed",
        ));
    }
    #[cfg(target_os = "windows")]
    {
        if !platform_sid_valid(sid) {
            return Err(refusal(
                ErrorCode::InvalidInput,
                "invalid_input",
                "space SID failed OS validation",
            ));
        }
    }
    Ok(())
}

pub(super) fn overlap_refused() -> WeftonError {
    refusal(
        ErrorCode::Forbidden,
        "overlapping_grants",
        "a live space holds this object with incompatible rights",
    )
}

pub(super) fn check_cross_space_overlap(
    dir: &LedgerDir,
    names: &[String],
    _sid: &[u8],
    checked: &[CheckedRoot<'_>],
) -> Result<Vec<CheckedHandle>, WeftonError> {
    use stale::{Cause, Held};
    let mut retained_handles = Vec::new();
    let mut stale_records = Vec::new();
    for name in names {
        let bytes = dir
            .read(name)
            .map_err(|_| stale::blocked(dir, name, Cause::Unreadable, None))?;
        let record =
            parse_ledger(&bytes).map_err(|_| stale::blocked(dir, name, Cause::Damaged, None))?;
        if validate_record(dir, name, &record).is_err() {
            let (cause, folder) = stale::invalid_cause(dir, &record);
            return Err(stale::blocked(dir, name, cause, folder.as_deref()));
        }
        #[cfg(target_os = "windows")]
        if record.sid == _sid {
            return Err(overlap_refused());
        }
        let mut leaves = 0usize;
        let mut gone = Vec::new();
        for grant in &record.grants {
            if grant.access == AccessClass::MetadataTraverse {
                continue;
            }
            leaves += 1;
            let identity = grant.identity();
            let root = SpaceRoot {
                path: grant.path.clone(),
                identity,
                access: grant.access,
            };
            let state = match stale::classify(dir, &root) {
                Held::Present(held) => {
                    for new in checked {
                        if root.access != new.root.access
                            && (identity == new.root.identity
                                || new.is_under(&identity).map_err(|_| overlap_refused())?
                                || held
                                    .is_under(&new.root.identity)
                                    .map_err(|_| overlap_refused())?)
                        {
                            return Err(overlap_refused());
                        }
                    }
                    retained_handles.push(held.handle);
                    #[cfg(target_os = "windows")]
                    retained_handles.extend(held.parents);
                    continue;
                }
                other => other,
            };
            // A stored object that cannot be pinned by path still overlaps when a new
            // root is that object or lies under it.
            for new in checked {
                if root.access != new.root.access
                    && (identity == new.root.identity
                        || new.is_under(&identity).map_err(|_| overlap_refused())?)
                {
                    return Err(overlap_refused());
                }
            }
            match state {
                Held::Gone => gone.push(grant.path.clone()),
                Held::Blocked(cause) => {
                    return Err(stale::blocked(dir, name, cause, Some(&grant.path)));
                }
                Held::Present(_) => {}
            }
        }
        if leaves > 0 && gone.len() == leaves {
            stale_records.push(stale::StaleRecord {
                name: name.clone(),
                record,
                folders: gone,
            });
        }
    }
    stale::remove_stale(dir, stale_records);
    Ok(retained_handles)
}

pub(super) fn check_enforcement(checked: &[CheckedRoot<'_>]) -> Result<(), WeftonError> {
    #[cfg(test)]
    if ENFORCE_BYPASS.with(|c| c.get()) {
        return Ok(());
    }
    for c in checked {
        if !platform_enforcement_available(
            #[cfg(target_os = "windows")]
            &c.handle,
            #[cfg(not(target_os = "windows"))]
            &c.root.path,
        )? {
            return Err(refusal(
                ErrorCode::Unsupported,
                "enforcement_unavailable",
                "this root cannot provide enforcement; no overbroad parent is blessed",
            ));
        }
    }
    Ok(())
}

pub(super) fn check_ambiguous_sid(
    checked: &[CheckedRoot<'_>],
    sid: &[u8],
) -> Result<(), WeftonError> {
    for c in checked {
        let aces = platform_read_aces(&c.handle)?;
        if aces.iter().any(|a| a.sid == sid) {
            return Err(refusal(
                ErrorCode::Forbidden,
                "ambiguous_sid_grant",
                "a pre-existing grant for this SID is ambiguous; reconcile first",
            ));
        }
    }
    Ok(())
}

pub(super) fn rollback_applied(
    checked: &[CheckedRoot<'_>],
    done: usize,
    spec: &SpaceSpec,
) -> usize {
    let mut failed = 0usize;
    for c in checked.iter().take(done) {
        if matches!(rollback_one(c, spec), RemoveResult::Failed(_)) {
            failed += 1;
        }
    }
    failed
}

fn rollback_one(root: &CheckedRoot<'_>, spec: &SpaceSpec) -> RemoveResult {
    let access = root.root.access;
    let mask = access.mask();
    let inherit = access.inherit_for(root.root.identity.is_dir);
    #[cfg(target_os = "windows")]
    return win_impl::remove_exact_handle(&root.handle, &spec.sid, mask, inherit);
    #[cfg(not(target_os = "windows"))]
    platform_remove_exact(
        &spec.data_root,
        &root.root.path,
        &root.root.identity,
        &spec.sid,
        mask,
        inherit,
    )
}

#[cfg(test)]
pub(super) fn apply_one(
    handle: &CheckedHandle,
    grant: &AppliedGrant,
    sid: &[u8],
    index: usize,
) -> Result<(), WeftonError> {
    #[cfg(target_os = "windows")]
    if APPLY_DIFFERENT_AT.with(|hook| hook.get()) == index {
        let mut unexpected = grant.clone();
        unexpected.mask = AccessClass::ReadOnly.mask();
        platform_apply_ace(handle, &unexpected, sid)?;
        return Err(refusal(
            ErrorCode::IoError,
            "grant_failed",
            "injected ACE transformation",
        ));
    }
    let result = if ENFORCE_BYPASS.with(|c| c.get()) && cfg!(not(target_os = "windows")) {
        Ok(())
    } else {
        platform_apply_ace(handle, grant, sid)
    };
    result?;
    if index == APPLY_FAIL_AT.with(|c| c.get()) {
        return Err(refusal(
            ErrorCode::IoError,
            "grant_failed",
            "injected apply failure",
        ));
    }
    Ok(())
}

#[cfg(not(test))]
pub(super) fn apply_one(
    handle: &CheckedHandle,
    grant: &AppliedGrant,
    sid: &[u8],
    _index: usize,
) -> Result<(), WeftonError> {
    platform_apply_ace(handle, grant, sid)
}
