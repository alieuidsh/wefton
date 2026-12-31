//! Windows half of `win_agent_token`: restricted identification tokens and `AccessCheck`.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, HANDLE, HLOCAL,
    LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSidToSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
};
use windows::Win32::Security::{
    AccessCheck, CreateRestrictedToken, DACL_SECURITY_INFORMATION, DISABLE_MAX_PRIVILEGE,
    DuplicateTokenEx, GENERIC_MAPPING, GROUP_SECURITY_INFORMATION, GetLengthSid,
    GetTokenInformation, LABEL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PRIVILEGE_SET,
    PSECURITY_DESCRIPTOR, PSID, SID_AND_ATTRIBUTES, SecurityIdentification, SetTokenInformation,
    TOKEN_ADJUST_DEFAULT, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_IMPERSONATE,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenElevation, TokenImpersonation, TokenIntegrityLevel,
};
use windows::Win32::Storage::FileSystem::{
    FILE_ALL_ACCESS, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{BOOL, PCWSTR};

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

use super::{LOW_INTEGRITY_SID, SidRole};
use crate::win_launch_env::{Access, AccessDecision};

const SE_GROUP_INTEGRITY: u32 = 0x20;

struct Token(HANDLE);

impl Drop for Token {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: the handle was returned open by the token API and is closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct Sid(PSID);

impl Sid {
    #[allow(unsafe_code)]
    fn parse(text: &str) -> Result<Self, WeftonError> {
        let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        let mut sid = PSID::default();
        // SAFETY: `wide` is NUL-terminated and outlives the call; the SID is freed in Drop.
        unsafe { ConvertStringSidToSidW(PCWSTR(wide.as_ptr()), &mut sid) }
            .map_err(|_| failure("sid_invalid", "a SID could not be parsed", "無法解析 SID"))?;
        Ok(Self(sid))
    }
}

impl Drop for Sid {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: ConvertStringSidToSidW allocated the SID with LocalAlloc.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.0.0)));
        }
    }
}

struct Descriptor(PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: GetNamedSecurityInfoW allocated the descriptor with LocalAlloc.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.0.0)));
        }
    }
}

fn failure(reason: &str, en: &str, zh: &str) -> WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert("reason".to_owned(), JsonValue::String(reason.to_owned()));
    details.insert("message_zh_tw".to_owned(), JsonValue::String(zh.to_owned()));
    wefton_error(
        ErrorCode::IoError,
        &format!("{en} / {zh}"),
        &details,
        &held_value_registry(),
    )
}

fn token_failure() -> WeftonError {
    failure(
        "agent_token_unavailable",
        "the agent token could not be built",
        "無法建立代理身分",
    )
}

/// This process's token as an identification-level impersonation token.
#[allow(unsafe_code)]
fn base_token() -> Result<Token, WeftonError> {
    let mut process = HANDLE::default();
    // SAFETY: the pseudo handle of this process is always valid; the out handle is owned below.
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_QUERY,
            &mut process,
        )
    }
    .map_err(|_| token_failure())?;
    let process = Token(process);
    let mut duplicate = HANDLE::default();
    // SAFETY: `process` is a live token handle opened with TOKEN_DUPLICATE.
    unsafe {
        DuplicateTokenEx(
            process.0,
            TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_IMPERSONATE | TOKEN_ADJUST_DEFAULT,
            None,
            SecurityIdentification,
            TokenImpersonation,
            &mut duplicate,
        )
    }
    .map_err(|_| token_failure())?;
    Ok(Token(duplicate))
}

/// `CreateRestrictedToken(base, DISABLE_MAX_PRIVILEGE, restricting = sids)`, then low integrity.
#[allow(unsafe_code)]
fn restricted(base: &Token, sids: &[&Sid], low: bool) -> Result<Token, WeftonError> {
    let list: Vec<SID_AND_ATTRIBUTES> = sids
        .iter()
        .map(|sid| SID_AND_ATTRIBUTES {
            Sid: sid.0,
            Attributes: 0,
        })
        .collect();
    let mut token = HANDLE::default();
    // SAFETY: the SIDs in `list` are owned by `sids` and live across the call.
    unsafe {
        CreateRestrictedToken(
            base.0,
            DISABLE_MAX_PRIVILEGE,
            None,
            None,
            Some(&list),
            &mut token,
        )
    }
    .map_err(|_| token_failure())?;
    let token = Token(token);
    if low {
        let label_sid = Sid::parse(LOW_INTEGRITY_SID)?;
        let label = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: label_sid.0,
                Attributes: SE_GROUP_INTEGRITY,
            },
        };
        // SAFETY: `label` and its SID are live; the length covers the structure and the SID.
        unsafe {
            let length =
                std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32 + GetLengthSid(label_sid.0);
            SetTokenInformation(
                token.0,
                TokenIntegrityLevel,
                std::ptr::addr_of!(label).cast::<std::ffi::c_void>(),
                length,
            )
        }
        .map_err(|_| token_failure())?;
    }
    Ok(token)
}

enum Read {
    Found(Descriptor),
    Missing,
    Unreadable,
}

#[allow(unsafe_code)]
fn descriptor(path: &Path) -> Read {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    if wide[..wide.len() - 1].contains(&0) {
        return Read::Unreadable;
    }
    let mut sd = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
    // SAFETY: `wide` is NUL-terminated; the returned descriptor is owned by `Descriptor`.
    let status = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION
                | GROUP_SECURITY_INFORMATION
                | DACL_SECURITY_INFORMATION
                | LABEL_SECURITY_INFORMATION,
            None,
            None,
            None,
            None,
            &mut sd,
        )
    };
    if status == ERROR_SUCCESS && !sd.0.is_null() {
        Read::Found(Descriptor(sd))
    } else if status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
        Read::Missing
    } else {
        Read::Unreadable
    }
}

#[allow(unsafe_code)]
fn granted(sd: &Descriptor, token: &Token, mask: u32) -> Result<bool, WeftonError> {
    let mapping = GENERIC_MAPPING {
        GenericRead: FILE_GENERIC_READ.0,
        GenericWrite: FILE_GENERIC_WRITE.0,
        GenericExecute: FILE_GENERIC_EXECUTE.0,
        GenericAll: FILE_ALL_ACCESS.0,
    };
    let mut privileges = [0u64; 32];
    let mut length = std::mem::size_of_val(&privileges) as u32;
    let mut access = 0u32;
    let mut status = BOOL(0);
    // SAFETY: every pointer refers to a live, aligned local; the descriptor and token are open.
    unsafe {
        AccessCheck(
            sd.0,
            token.0,
            mask,
            &mapping,
            Some(privileges.as_mut_ptr().cast::<PRIVILEGE_SET>()),
            &mut length,
            &mut access,
            &mut status,
        )
    }
    .map_err(|_| {
        failure(
            "access_check_failed",
            "the OS access check failed",
            "作業系統存取檢查失敗",
        )
    })?;
    Ok(status.as_bool() && access & mask == mask)
}

pub(super) fn decide(
    sids: &[(SidRole, String)],
    path: &Path,
    access: Access,
) -> Result<AccessDecision, WeftonError> {
    let sd = match descriptor(path) {
        Read::Found(sd) => sd,
        Read::Missing => return Ok(denied("path_missing")),
        Read::Unreadable => return Ok(denied("security_unreadable")),
    };
    let parsed = sids
        .iter()
        .map(|(role, text)| Sid::parse(text).map(|sid| (*role, sid)))
        .collect::<Result<Vec<_>, _>>()?;
    let all: Vec<&Sid> = parsed.iter().map(|(_, sid)| sid).collect();
    let base = base_token()?;
    let mask = access.mask();
    if granted(&sd, &restricted(&base, &all, true)?, mask)? {
        for (role, sid) in &parsed {
            if granted(&sd, &restricted(&base, &[sid], true)?, mask)? {
                return Ok(AccessDecision {
                    allowed: true,
                    rule: role.granted_rule(),
                });
            }
        }
        return Ok(AccessDecision {
            allowed: true,
            rule: "granted_by_restricting_sids",
        });
    }
    if !granted(&sd, &base, mask)? {
        return Ok(denied("owner_denied"));
    }
    if granted(&sd, &restricted(&base, &all, false)?, mask)? {
        return Ok(denied("integrity_low"));
    }
    Ok(denied("restricting_check_denied"))
}

fn denied(rule: &'static str) -> AccessDecision {
    AccessDecision {
        allowed: false,
        rule,
    }
}

#[allow(unsafe_code)]
pub(super) fn elevated() -> Result<bool, WeftonError> {
    let mut handle = HANDLE::default();
    // SAFETY: the pseudo handle is valid; the token handle is owned below.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle) }
        .map_err(|_| token_failure())?;
    let token = Token(handle);
    let mut elevation = TOKEN_ELEVATION::default();
    let mut returned = 0u32;
    // SAFETY: `elevation` is a live TOKEN_ELEVATION of the stated size.
    unsafe {
        GetTokenInformation(
            token.0,
            TokenElevation,
            Some(std::ptr::addr_of_mut!(elevation).cast::<std::ffi::c_void>()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    }
    .map_err(|_| token_failure())?;
    Ok(elevation.TokenIsElevated != 0)
}
