//! Platform identity and rights queries; non-Windows fallbacks.

use std::path::{Path, PathBuf};

use wefton_foundation::core_error::{ErrorCode, WeftonError};

#[cfg(test)]
#[cfg(all(test, not(target_os = "windows")))]
use super::ENFORCE_BYPASS;
#[cfg(target_os = "windows")]
use super::win_impl;
#[cfg(not(target_os = "windows"))]
use super::{AceRecord, AppliedGrant, CheckedHandle, RemoveResult, io_error, refusal_reason};
use super::{
    LEDGER_DIR, ObjectIdentity, OwnerIdentity, platform_current_owner, platform_process_creation,
    profile_name_valid, refusal,
};

#[cfg(not(target_os = "windows"))]
pub(super) fn prove_under_data_root(
    root_path: &Path,
    _data_root: &Path,
    data_id: &ObjectIdentity,
    ledger_id: &Option<ObjectIdentity>,
) -> Result<(), WeftonError> {
    let root_id = capture_identity(root_path).map_err(|_| {
        refusal(
            ErrorCode::Forbidden,
            "policy_denied",
            "grant root cannot be granted",
        )
    })?;
    if root_id.volume_serial == data_id.volume_serial && root_id.file_id == data_id.file_id {
        return Err(refusal(
            ErrorCode::Forbidden,
            "scope_denied",
            "the data root itself is never granted",
        ));
    }
    if let Some(lid) = ledger_id
        && root_id.volume_serial == lid.volume_serial
        && root_id.file_id == lid.file_id
    {
        return Err(refusal(
            ErrorCode::Forbidden,
            "scope_denied",
            "the grant ledger is never granted",
        ));
    }
    let mut current = root_path.parent().map(Path::to_path_buf).ok_or_else(|| {
        refusal(
            ErrorCode::InvalidInput,
            "invalid_input",
            "root has no parent",
        )
    })?;
    for _ in 0..256 {
        let cur_id = match platform_open_no_follow(&current) {
            Ok(h) => h.identity(),
            Err(e) if refusal_reason(&e).as_deref() == Some("reparse_refused") => {
                return Err(refusal(
                    ErrorCode::Forbidden,
                    "ancestor_reparse_refused",
                    "an ancestor is a reparse point or link",
                ));
            }
            Err(_) => {
                return Err(refusal(
                    ErrorCode::Forbidden,
                    "policy_denied",
                    "ancestor cannot be inspected",
                ));
            }
        };
        if cur_id.volume_serial == data_id.volume_serial && cur_id.file_id == data_id.file_id {
            return Ok(());
        }
        if let Some(lid) = ledger_id
            && cur_id.volume_serial == lid.volume_serial
            && cur_id.file_id == lid.file_id
        {
            return Err(refusal(
                ErrorCode::Forbidden,
                "scope_denied",
                "the grant ledger is never granted",
            ));
        }
        match current.parent() {
            Some(parent) if parent != current => {
                current = parent.to_path_buf();
            }
            _ => break,
        }
    }
    Err(refusal(
        ErrorCode::Forbidden,
        "scope_denied",
        "grant root is outside the owned data root",
    ))
}

#[cfg(not(target_os = "windows"))]
pub(super) fn ancestors_include(
    descendant: &Path,
    ancestor_id: &ObjectIdentity,
) -> Result<bool, WeftonError> {
    let mut current = descendant.parent().map(Path::to_path_buf).ok_or_else(|| {
        refusal(
            ErrorCode::InvalidInput,
            "invalid_input",
            "root has no parent",
        )
    })?;
    for _ in 0..256 {
        let cur_id = match platform_open_no_follow(&current) {
            Ok(h) => h.identity(),
            Err(e) if refusal_reason(&e).as_deref() == Some("reparse_refused") => {
                return Err(refusal(
                    ErrorCode::Forbidden,
                    "ancestor_reparse_refused",
                    "an ancestor is a reparse point or link",
                ));
            }
            Err(_) => {
                return Err(refusal(
                    ErrorCode::Forbidden,
                    "policy_denied",
                    "ancestor cannot be inspected",
                ));
            }
        };
        if cur_id.volume_serial == ancestor_id.volume_serial
            && cur_id.file_id == ancestor_id.file_id
        {
            return Ok(true);
        }
        match current.parent() {
            Some(parent) if parent != current => {
                current = parent.to_path_buf();
            }
            _ => break,
        }
    }
    Ok(false)
}

pub fn profile_sid(profile: &str) -> Result<Vec<u8>, WeftonError> {
    crate::win_mxc_os::derive_sid_for_acl(profile)
}

pub fn current_owner_identity() -> Option<OwnerIdentity> {
    platform_current_owner()
}

pub fn process_creation(pid: u32) -> Option<u64> {
    platform_process_creation(pid)
}

pub fn capture_identity(path: &Path) -> Result<ObjectIdentity, WeftonError> {
    #[cfg(target_os = "windows")]
    return win_impl::open_no_follow_with(path, win_impl::handles::ATTR).map(|h| h.identity());
    #[cfg(not(target_os = "windows"))]
    platform_open_no_follow(path).map(|h| h.identity())
}

pub fn ledger_path_for(data_root: &Path, profile: &str) -> Result<PathBuf, WeftonError> {
    if !profile_name_valid(profile) {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "invalid_input",
            "profile name is missing or too long",
        ));
    }
    let mut stem = String::with_capacity(profile.len() * 2);
    for b in profile.bytes() {
        stem.push(char::from_digit(u32::from(b >> 4), 16).unwrap_or('0'));
        stem.push(char::from_digit(u32::from(b & 0x0f), 16).unwrap_or('0'));
    }
    Ok(data_root.join(LEDGER_DIR).join(format!("{stem}.json")))
}

#[cfg(not(target_os = "windows"))]
pub(super) fn platform_open_no_follow(path: &Path) -> Result<CheckedHandle, WeftonError> {
    if std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        return Err(refusal(
            ErrorCode::Forbidden,
            "reparse_refused",
            "leaf is a link or reparse point",
        ));
    }
    let file = std::fs::File::open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            refusal(ErrorCode::NotFound, "absent", "object is absent")
        } else {
            io_error(&e)
        }
    })?;
    let meta = file.metadata().map_err(|e| io_error(&e))?;
    if !meta.is_file() && !meta.is_dir() {
        return Err(refusal(
            ErrorCode::Forbidden,
            "reparse_refused",
            "object is not a regular file or directory",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(CheckedHandle {
            identity: ObjectIdentity {
                volume_serial: meta.dev(),
                file_id: u128::from(meta.ino()),
                is_dir: meta.is_dir(),
            },
        })
    }
    #[cfg(not(unix))]
    {
        Ok(CheckedHandle {
            identity: ObjectIdentity {
                volume_serial: 0,
                file_id: 0,
                is_dir: meta.is_dir(),
            },
        })
    }
}

#[cfg(not(target_os = "windows"))]
pub(super) fn platform_check_spelling(path: &Path, canon: &Path) -> Result<(), WeftonError> {
    if spellings_match(&path.to_string_lossy(), &canon.to_string_lossy(), false) {
        return Ok(());
    }
    Err(refusal(
        ErrorCode::Forbidden,
        "alias_substitution_refused",
        "path spelling does not match the canonical object spelling",
    ))
}

#[cfg(not(target_os = "windows"))]
fn spellings_match(spelled: &str, canon: &str, fold_case: bool) -> bool {
    fn normalize(text: &str, fold_case: bool) -> String {
        let s = text.replace('/', "\\");
        let mut parts: Vec<&str> = Vec::new();
        for seg in s.split('\\') {
            match seg {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                name => parts.push(name),
            }
        }
        let joined = parts.join("\\");
        if fold_case {
            joined.to_uppercase()
        } else {
            joined
        }
    }
    normalize(spelled, fold_case) == normalize(canon, fold_case)
}

#[cfg(not(target_os = "windows"))]
pub(super) fn platform_enforcement_available(_path: &Path) -> Result<bool, WeftonError> {
    Ok(false)
}

#[cfg(not(target_os = "windows"))]
pub(super) fn platform_read_aces(_handle: &CheckedHandle) -> Result<Vec<AceRecord>, WeftonError> {
    #[cfg(test)]
    if ENFORCE_BYPASS.with(|c| c.get()) {
        return Ok(Vec::new());
    }
    Err(refusal(
        ErrorCode::Unsupported,
        "windows_only",
        "DACL inspection is unavailable on this platform",
    ))
}

#[cfg(not(target_os = "windows"))]
pub(super) fn platform_apply_ace(
    _handle: &CheckedHandle,
    _grant: &AppliedGrant,
    _sid: &[u8],
) -> Result<(), WeftonError> {
    Err(refusal(
        ErrorCode::Unsupported,
        "windows_only",
        "grant enforcement is unavailable on this platform",
    ))
}

#[cfg(not(target_os = "windows"))]
pub(super) fn platform_remove_exact(
    data_root: &Path,
    path: &Path,
    expected: &ObjectIdentity,
    _sid: &[u8],
    _mask: u32,
    _inherit: u32,
) -> RemoveResult {
    if capture_identity(path)
        .as_ref()
        .is_ok_and(|id| id == expected)
    {
        return RemoveResult::Failed("windows_only".to_string());
    }
    let mut dirs = vec![data_root.to_path_buf()];
    let mut budget = 16_384;
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return RemoveResult::Failed("identity_unresolved".to_string());
        };
        for entry in entries {
            if budget == 0 {
                return RemoveResult::Failed("identity_unresolved".to_string());
            }
            budget -= 1;
            let Ok(entry) = entry else {
                return RemoveResult::Failed("identity_unresolved".to_string());
            };
            match capture_identity(&entry.path()) {
                Ok(id) if id == *expected => {
                    return RemoveResult::Failed("identity_unresolved".to_string());
                }
                Ok(id) if id.is_dir && id.volume_serial == expected.volume_serial => {
                    dirs.push(entry.path());
                }
                Ok(_) => {}
                Err(e) if refusal_reason(&e).as_deref() == Some("reparse_refused") => {}
                Err(_) => return RemoveResult::Failed("identity_unresolved".to_string()),
            }
        }
    }
    RemoveResult::Absent
}

#[cfg(not(target_os = "windows"))]
pub(super) fn platform_delete_profile(_profile: &str) -> Result<(), String> {
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub(super) fn platform_atomic_replace(tmp: &Path, target: &Path) -> Result<(), WeftonError> {
    std::fs::rename(tmp, target).map_err(|e| io_error(&e))?;
    if let Some(parent) = target.parent()
        && let Ok(d) = std::fs::File::open(parent)
    {
        let _ = d.sync_all();
    }
    Ok(())
}
