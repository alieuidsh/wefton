//! The folder check behind the credential store and the data directory.
//!
//! A data root is refused when the root, or any folder above it, can be deleted, renamed,
//! re-owned or re-permissioned by someone other than the current user, SYSTEM,
//! Administrators or TrustedInstaller. This module judges one folder's owner and access
//! list, says in plain words what failed, and gives the access list of every folder the data
//! root creates ([`private_folder_entries`]).
//!
//! Entries for app package SIDs (`S-1-15-2-...`) and app capability SIDs (`S-1-15-3-...`) of
//! the forms Windows defines are not refused (the forms are listed at
//! `is_app_container_sid`). Windows matches these SIDs only in the second access check it
//! runs for an app-container process, and such a process gets only the access that both its
//! user and group check and that second check allow. Such an entry therefore gives no process
//! a right that the folder's other entries do not already give it, and those entries are
//! judged here. Any other SID under the app package authority is judged like any account.
//! An app-container process of the current user that holds the capability can change the
//! folder, as any process of the current user can: the check trusts the current user as a
//! whole, not single processes of that user.

use std::path::Path;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// Rights that let the holder delete, rename, re-own or re-permission a folder above the data
/// root, or delete and rename what is inside it: GENERIC_ALL, WRITE_OWNER, WRITE_DAC, DELETE
/// and FILE_DELETE_CHILD.
pub const ABOVE_ROOT_RIGHTS: u32 = 0x100d_0040;
/// The same rights on the data root itself, without FILE_DELETE_CHILD.
pub const ROOT_RIGHTS: u32 = 0x100d_0000;

/// FILE_ALL_ACCESS: what [`private_folder_entries`] grants.
pub const FULL_ACCESS: u32 = 0x001f_01ff;

const ACCESS_ALLOWED: u8 = 0;
const ACCESS_DENIED: u8 = 1;
const OBJECT_INHERIT: u8 = 0x01;
const CONTAINER_INHERIT: u8 = 0x02;
const INHERIT_ONLY: u8 = 0x08;

const SYSTEM: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
const ADMINISTRATORS: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0];
const TRUSTED_INSTALLER: [u8; 32] = [
    1, 6, 0, 0, 0, 0, 0, 5, 80, 0, 0, 0, 181, 137, 251, 56, 25, 132, 194, 203, 92, 108, 35, 109,
    87, 0, 119, 110, 192, 2, 100, 135,
];
const APP_PACKAGE_AUTHORITY: [u8; 6] = [0, 0, 0, 0, 0, 15];
const APP_PACKAGE_BASE_RID: u32 = 2;
const CAPABILITY_BASE_RID: u32 = 3;
/// SECURITY_CAPABILITY_APP_RID: the RID after the capability base RID of a capability SID
/// derived from a capability name.
const CAPABILITY_APP_RID: u32 = 0x400;
/// The most sub-authorities a SID can have ("The maximum number of elements allowed is 15":
/// MS-DTYP RPC_SID,
/// <https://learn.microsoft.com/openspecs/windows_protocols/ms-dtyp/5cb97814-a1c2-4215-b7dc-76d1f4bfad01>).
const MAX_SUB_AUTHORITIES: usize = 15;

/// One entry of a folder's access list, as read from the folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessEntry {
    /// ACE type: 0 allow, 1 deny, anything else is a kind this check does not judge.
    pub kind: u8,
    /// ACE flags (inheritance).
    pub flags: u8,
    /// Access mask of an allow or deny entry.
    pub mask: u32,
    /// The entry's SID; empty when the entry could not be read.
    pub sid: Vec<u8>,
    /// The entry is too short for its SID.
    pub malformed: bool,
}

/// How the check treats the SID an allow entry names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trustee {
    /// The current user, SYSTEM, Administrators or TrustedInstaller.
    Trusted,
    /// An app package or app capability SID: grants nothing on its own (see the module notes).
    AppContainerOnly,
    /// Any other account or group.
    Other,
}

/// What makes a folder unsafe for the data root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderRefusal {
    /// The folder is owned by an account other than the trusted ones.
    Owner { sid: Vec<u8> },
    /// An allow entry gives another account or group these watched rights.
    Grant { sid: Vec<u8>, rights: u32 },
    /// An entry of a kind this check does not judge (only allow and deny entries are judged).
    UncheckedEntry { kind: u8 },
    /// The folder has no access list, which gives every account full control.
    NoAccessList,
    /// The folder's owner or access list could not be read.
    Unreadable,
}

/// A refused folder and the reason, for messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedFolder {
    pub folder: std::path::PathBuf,
    pub refusal: FolderRefusal,
}

/// Classifies the SID an allow entry names. `current_user` is the SID of this process's user.
pub fn classify(sid: &[u8], current_user: &[u8]) -> Trustee {
    if sid == current_user || sid == SYSTEM || sid == ADMINISTRATORS || sid == TRUSTED_INSTALLER {
        Trustee::Trusted
    } else if is_app_container_sid(sid) {
        Trustee::AppContainerOnly
    } else {
        Trustee::Other
    }
}

/// Whether `sid` is an app package or app capability SID of a form Windows defines, with
/// exactly the documented number of sub-authorities (revision 1, authority 15):
///
/// - app package SID: base RID 2 and seven more RIDs, eight sub-authorities in all
///   (SECURITY_APP_PACKAGE_BASE_RID, SECURITY_APP_PACKAGE_RID_COUNT = 8: "AppContainer SID
///   constants", <https://learn.microsoft.com/windows/win32/secauthz/app-container-sid-constants>);
/// - well-known app capability SID: base RID 3 and one RID, two sub-authorities
///   (SECURITY_CAPABILITY_BASE_RID, SECURITY_BUILTIN_CAPABILITY_RID_COUNT = 2: "Capability SID
///   constants", <https://learn.microsoft.com/windows/win32/secauthz/capability-sid-constants>);
/// - capability form of an app package SID: base RID 3 and the seven RIDs of a package SID,
///   eight sub-authorities like the package SID (SECURITY_APP_PACKAGE_RID_COUNT = 8, same
///   page). An installed packaged app can grant this SID on a profile's AppData folder;
/// - app capability SID derived from a capability name: base RID 3, RID 1024
///   (SECURITY_CAPABILITY_APP_RID) and the eight RIDs of the SHA-256 hash of the name, ten
///   sub-authorities (DeriveCapabilitySidsFromName,
///   <https://learn.microsoft.com/windows/win32/api/securitybaseapi/nf-securitybaseapi-derivecapabilitysidsfromname>;
///   layout: <https://devblogs.microsoft.com/oldnewthing/20220503-00/?p=106557>).
///
/// Any other SID, built-in package SIDs such as `S-1-15-2-1` and every other count included,
/// is not one of these forms and is judged like any other account.
fn is_app_container_sid(sid: &[u8]) -> bool {
    if sid_text(sid).is_none() || sid[0] != 1 || sid[2..8] != APP_PACKAGE_AUTHORITY {
        return false;
    }
    let rids: Vec<u32> = sid[8..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| u32::from_le_bytes(*chunk))
        .collect();
    match rids.as_slice() {
        [APP_PACKAGE_BASE_RID, rest @ ..] => rest.len() == 7,
        [CAPABILITY_BASE_RID, _] => true,
        [CAPABILITY_BASE_RID, rest @ ..] if rest.len() == 7 => true,
        [CAPABILITY_BASE_RID, CAPABILITY_APP_RID, rest @ ..] => rest.len() == 8,
        _ => false,
    }
}

/// Judges one folder: its owner, and every allow entry that is not inherit-only. `entries` is
/// `None` for a folder without an access list. `is_root` selects the data root's own rule.
pub fn judge(
    owner: &[u8],
    entries: Option<&[AccessEntry]>,
    current_user: &[u8],
    is_root: bool,
) -> Option<FolderRefusal> {
    if classify(owner, current_user) != Trustee::Trusted {
        return Some(FolderRefusal::Owner {
            sid: owner.to_vec(),
        });
    }
    let Some(entries) = entries else {
        return Some(FolderRefusal::NoAccessList);
    };
    let watched = if is_root {
        ROOT_RIGHTS
    } else {
        ABOVE_ROOT_RIGHTS
    };
    for entry in entries {
        if entry.flags & INHERIT_ONLY != 0 || entry.kind == ACCESS_DENIED {
            continue;
        }
        if entry.kind != ACCESS_ALLOWED {
            return Some(FolderRefusal::UncheckedEntry { kind: entry.kind });
        }
        if entry.malformed {
            return Some(FolderRefusal::Unreadable);
        }
        let rights = entry.mask & watched;
        if rights != 0 && classify(&entry.sid, current_user) == Trustee::Other {
            return Some(FolderRefusal::Grant {
                sid: entry.sid.clone(),
                rights,
            });
        }
    }
    None
}

/// The access list of every folder the data root creates, from the first missing folder above
/// it down to the root itself: full access, inherited by everything inside, for `user`,
/// SYSTEM and Administrators, and nobody else. Such a folder is also owned by `user` and does
/// not inherit from the folder it is created in. Creation and the check before it
/// (`data_root::would_refuse`) both use this list.
pub fn private_folder_entries(user: &[u8]) -> Vec<AccessEntry> {
    [user, &SYSTEM[..], &ADMINISTRATORS[..]]
        .into_iter()
        .map(|sid| AccessEntry {
            kind: ACCESS_ALLOWED,
            flags: OBJECT_INHERIT | CONTAINER_INHERIT,
            mask: FULL_ACCESS,
            sid: sid.to_vec(),
            malformed: false,
        })
        .collect()
}

/// `S-R-A-S1-...` text of a SID, or `None` when the bytes are not one SID.
pub fn sid_text(sid: &[u8]) -> Option<String> {
    if sid.len() < 8 {
        return None;
    }
    let count = usize::from(sid[1]);
    if count > MAX_SUB_AUTHORITIES || sid.len() != 8 + count * 4 {
        return None;
    }
    let authority = sid[2..8].iter().fold(0u64, |a, b| (a << 8) | u64::from(*b));
    let mut text = format!("S-{}-{}", sid[0], authority);
    for chunk in sid[8..].as_chunks::<4>().0 {
        text.push_str(&format!("-{}", u32::from_le_bytes(*chunk)));
    }
    Some(text)
}

/// The watched rights in `rights`, in plain English and Traditional Chinese.
pub fn rights_words(rights: u32) -> (Vec<&'static str>, Vec<&'static str>) {
    const WORDS: [(u32, &str, &str); 5] = [
        (0x1000_0000, "full control", "完全控制"),
        (0x0001_0000, "delete or rename it", "刪除或重新命名它"),
        (0x0004_0000, "change its permissions", "變更其權限"),
        (0x0008_0000, "take ownership of it", "取得其擁有權"),
        (
            0x0000_0040,
            "delete or rename anything inside it",
            "刪除或重新命名其中的任何項目",
        ),
    ];
    WORDS
        .iter()
        .filter(|(bit, _, _)| rights & bit != 0)
        .map(|(_, en, zh)| (*en, *zh))
        .unzip()
}

fn who(sid: &[u8], name: Option<&str>) -> String {
    let text = sid_text(sid).unwrap_or_else(|| "an unreadable SID".to_owned());
    match name.filter(|name| !name.is_empty()) {
        Some(name) => format!("{name} ({text})"),
        None => text,
    }
}

/// What failed, in English and Traditional Chinese, without the fix. `name` is the account
/// name of the SID the refusal names, when it could be looked up.
pub fn refusal_text(
    folder: &Path,
    refusal: &FolderRefusal,
    name: Option<&str>,
) -> (String, String) {
    let folder = folder.display();
    match refusal {
        FolderRefusal::Grant { sid, rights } => {
            let (en, zh) = rights_words(*rights);
            let who = who(sid, name);
            (
                format!(
                    "data folder refused: other accounts can change {folder}: {who} can {}",
                    en.join(", ")
                ),
                format!(
                    "資料資料夾遭拒：其他帳號可以變更 {folder}：{who} 可以{}",
                    zh.join("、")
                ),
            )
        }
        FolderRefusal::Owner { sid } => {
            let who = who(sid, name);
            (
                format!(
                    "data folder refused: {folder} is owned by {who}, not by you, SYSTEM or Administrators"
                ),
                format!(
                    "資料資料夾遭拒：{folder} 的擁有者是 {who}，不是您、SYSTEM 或 Administrators"
                ),
            )
        }
        FolderRefusal::UncheckedEntry { kind } => (
            format!(
                "data folder refused: {folder} has an access entry of a kind wefton cannot check (type {kind})"
            ),
            format!("資料資料夾遭拒：{folder} 有 wefton 無法檢查的存取項目（類型 {kind}）"),
        ),
        FolderRefusal::NoAccessList => (
            format!(
                "data folder refused: {folder} has no access list, so every account has full control"
            ),
            format!("資料資料夾遭拒：{folder} 沒有存取清單，因此所有帳號都擁有完全控制"),
        ),
        FolderRefusal::Unreadable => (
            format!("data folder refused: the owner and permissions of {folder} could not be read"),
            format!("資料資料夾遭拒：無法讀取 {folder} 的擁有者與權限"),
        ),
    }
}

/// The fix for a refused data folder when no checked folder can be recommended.
pub const CHOOSE_PRIVATE_FOLDER: (&str, &str) = (
    "choose a data folder under your user profile that only you can change, and pass it with --data-dir or WEFTON_DATA_DIR",
    "請選擇使用者設定檔下只有您能變更的資料夾，並以 --data-dir 或 WEFTON_DATA_DIR 指定",
);

/// The error every refusal of a data folder returns: code `Forbidden`, reason
/// `data_dir_folder_unsafe`, a bilingual message naming the folder, the account and the
/// rights, and the same facts as details.
pub fn refusal_error(refused: &RefusedFolder, name: Option<&str>) -> WeftonError {
    let (en, zh) = refusal_text(&refused.folder, &refused.refusal, name);
    let (fix_en, fix_zh) = CHOOSE_PRIVATE_FOLDER;
    let mut details = std::collections::BTreeMap::new();
    let text = |value: String| JsonValue::String(value);
    details.insert(
        "reason".to_owned(),
        text("data_dir_folder_unsafe".to_owned()),
    );
    details.insert(
        "folder".to_owned(),
        text(refused.folder.display().to_string()),
    );
    details.insert("message_zh_tw".to_owned(), text(format!("{zh}；{fix_zh}")));
    let sid = match &refused.refusal {
        FolderRefusal::Grant { sid, rights } => {
            details.insert(
                "rights".to_owned(),
                text(rights_words(*rights).0.join(", ")),
            );
            Some(sid)
        }
        FolderRefusal::Owner { sid } => Some(sid),
        _ => None,
    };
    if let Some(sid) = sid {
        details.insert("sid".to_owned(), text(sid_text(sid).unwrap_or_default()));
        if let Some(name) = name {
            details.insert("account".to_owned(), text(name.to_owned()));
        }
    }
    WeftonError {
        code: ErrorCode::Forbidden,
        message: format!("{en}; {fix_en} / {zh}；{fix_zh}"),
        details,
    }
}

/// Says that the data folder was set by the pointer file `file`, and how to change that.
pub fn pointer_note(file: &Path) -> (String, String) {
    let file = file.display();
    (
        format!("this data folder is set by {file}; edit or remove that file, or pass --data-dir"),
        format!("此資料資料夾由 {file} 指定；請修改或移除該檔案，或改用 --data-dir"),
    )
}

/// Adds [`pointer_note`] to a refusal from [`refusal_error`] (reason `data_dir_folder_unsafe`)
/// in both languages and records the file as detail `set_by`; other errors are returned as
/// they are.
pub fn with_pointer_note(mut error: WeftonError, file: &Path) -> WeftonError {
    let refused = matches!(
        error.details.get("reason"),
        Some(JsonValue::String(reason)) if reason == "data_dir_folder_unsafe"
    );
    let zh = match error.details.get("message_zh_tw") {
        Some(JsonValue::String(zh)) if refused => zh.clone(),
        _ => return error,
    };
    let (note_en, note_zh) = pointer_note(file);
    let en = error
        .message
        .strip_suffix(&format!(" / {zh}"))
        .unwrap_or(&error.message)
        .to_owned();
    let zh = format!("{zh}；{note_zh}");
    error.message = format!("{en}; {note_en} / {zh}");
    error
        .details
        .insert("message_zh_tw".to_owned(), JsonValue::String(zh));
    error.details.insert(
        "set_by".to_owned(),
        JsonValue::String(file.display().to_string()),
    );
    error
}

/// The SID a refusal names, if any.
pub fn refusal_sid(refusal: &FolderRefusal) -> Option<&[u8]> {
    match refusal {
        FolderRefusal::Grant { sid, .. } | FolderRefusal::Owner { sid } => Some(sid),
        _ => None,
    }
}

#[cfg(windows)]
/// Check that the current user owns this held folder handle.
pub fn folder_owned_by_current_user(folder: &std::fs::File) -> std::io::Result<bool> {
    let current = crate::file_credential_store::current_sid()
        .map_err(|_| std::io::Error::other("cannot read current user identity"))?;
    let (owner, _) = windows_read::read_folder(folder)
        .map_err(|()| std::io::Error::other("cannot read config folder owner"))?;
    Ok(owner == current.as_bytes())
}

#[cfg(all(windows, test))]
pub(crate) use windows_read::read_folder;
#[cfg(windows)]
pub(crate) use windows_read::{account_name, check_open_folder};

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows_read {
    use super::{AccessEntry, FolderRefusal, judge};
    use std::fs::File;

    /// Reads a folder's owner and access list through an open handle. The access list is
    /// `None` when the folder has none.
    pub(crate) fn read_folder(file: &File) -> Result<(Vec<u8>, Option<Vec<AccessEntry>>), ()> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree};
        use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
        use windows::Win32::Security::{
            ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce, GetLengthSid,
            OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        };
        // SAFETY: the security information owns every returned pointer until the descriptor is
        // freed; ACE and SID lengths are checked before their bytes are read.
        unsafe {
            let mut owner = PSID(std::ptr::null_mut());
            let mut dacl: *mut ACL = std::ptr::null_mut();
            let mut descriptor = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
            if GetSecurityInfo(
                HANDLE(file.as_raw_handle()),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                Some(&mut owner),
                None,
                Some(&mut dacl),
                None,
                Some(&mut descriptor),
            ) != ERROR_SUCCESS
                || descriptor.0.is_null()
            {
                return Err(());
            }
            let result = (|| {
                if owner.0.is_null() {
                    return Err(());
                }
                let owner_len = GetLengthSid(owner) as usize;
                if owner_len == 0 {
                    return Err(());
                }
                let owner = std::slice::from_raw_parts(owner.0.cast::<u8>(), owner_len).to_vec();
                if dacl.is_null() {
                    return Ok((owner, None));
                }
                let mut entries = Vec::new();
                for index in 0..u32::from((*dacl).AceCount) {
                    let mut ace = std::ptr::null_mut();
                    GetAce(dacl, index, &mut ace).map_err(|_| ())?;
                    let header = &*ace.cast::<ACE_HEADER>();
                    let size = usize::from(header.AceSize);
                    let mut entry = AccessEntry {
                        kind: header.AceType,
                        flags: header.AceFlags,
                        mask: 0,
                        sid: Vec::new(),
                        malformed: false,
                    };
                    if matches!(header.AceType, 0 | 1) {
                        let bytes = std::slice::from_raw_parts(ace.cast::<u8>(), size.max(4));
                        if size < 16 {
                            entry.malformed = true;
                        } else {
                            entry.mask =
                                u32::from_ne_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
                            let sid_len = 8 + usize::from(bytes[9]) * 4;
                            if size < 8 + sid_len {
                                entry.malformed = true;
                            } else {
                                entry.sid = bytes[8..8 + sid_len].to_vec();
                            }
                        }
                    }
                    entries.push(entry);
                }
                Ok((owner, Some(entries)))
            })();
            let _ = LocalFree(Some(HLOCAL(descriptor.0)));
            result
        }
    }

    /// Judges an open folder for the current user. `None` when the folder passes.
    pub(crate) fn check_open_folder(file: &File, is_root: bool) -> Option<FolderRefusal> {
        let Ok(current) = crate::file_credential_store::current_sid() else {
            return Some(FolderRefusal::Unreadable);
        };
        match read_folder(file) {
            Ok((owner, entries)) => judge(&owner, entries.as_deref(), current.as_bytes(), is_root),
            Err(()) => Some(FolderRefusal::Unreadable),
        }
    }

    /// The `DOMAIN\name` (or plain name) of a SID on this PC, when Windows can name it.
    pub(crate) fn account_name(sid: &[u8]) -> Option<String> {
        use windows::Win32::Security::{LookupAccountSidW, PSID, SID_NAME_USE};
        use windows::core::{PCWSTR, PWSTR};
        super::sid_text(sid)?;
        let mut aligned = [0u32; 17];
        if sid.len() > aligned.len() * 4 {
            return None;
        }
        // SAFETY: the SID is copied into a 4-byte aligned buffer of sufficient size first.
        unsafe {
            std::ptr::copy_nonoverlapping(
                sid.as_ptr(),
                aligned.as_mut_ptr().cast::<u8>(),
                sid.len(),
            );
        }
        let mut name = [0u16; 256];
        let mut domain = [0u16; 256];
        let (mut name_len, mut domain_len) = (name.len() as u32, domain.len() as u32);
        let mut kind = SID_NAME_USE::default();
        // SAFETY: the SID buffer and both output buffers stay live for the call, with their
        // capacities passed in characters.
        unsafe {
            LookupAccountSidW(
                PCWSTR::null(),
                PSID(aligned.as_mut_ptr().cast()),
                Some(PWSTR(name.as_mut_ptr())),
                &mut name_len,
                Some(PWSTR(domain.as_mut_ptr())),
                &mut domain_len,
                &mut kind,
            )
        }
        .ok()?;
        let name = String::from_utf16_lossy(&name[..name_len as usize]);
        let domain = String::from_utf16_lossy(&domain[..domain_len as usize]);
        if name.is_empty() {
            None
        } else if domain.is_empty() {
            Some(name)
        } else {
            Some(format!("{domain}\\{name}"))
        }
    }
}

#[cfg(test)]
#[path = "folder_access_tests.rs"]
mod tests;
