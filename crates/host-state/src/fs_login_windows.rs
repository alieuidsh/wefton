use std::fs::File;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
use windows::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetLengthSid,
    GetTokenInformation, IsValidSid, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

const ACCESS_ALLOWED: u8 = 0;
const ACCESS_DENIED: u8 = 1;

fn refused(reason: &str, message: &str) -> WeftonError {
    let check = if reason == "login_file_owner_mismatch" {
        "owner"
    } else {
        "acl"
    };
    crate::fs_identity::with_check(
        WeftonError {
            code: ErrorCode::Forbidden,
            message: message.to_string(),
            details: [("reason".to_string(), JsonValue::String(reason.to_string()))]
                .into_iter()
                .collect(),
        },
        check,
    )
}

#[allow(unsafe_code)]
fn current_user_sid() -> Result<Vec<usize>, WeftonError> {
    let io_error = |message: &str| WeftonError {
        code: ErrorCode::IoError,
        message: message.to_string(),
        details: Default::default(),
    };
    // SAFETY: Query TokenUser into an aligned buffer, then copy the SID before that buffer is dropped.
    unsafe {
        let process = GetCurrentProcess();
        let mut token = HANDLE(std::ptr::null_mut());
        OpenProcessToken(process, TOKEN_QUERY, &mut token)
            .map_err(|_| io_error("the process token could not be opened"))?;
        let owned = OwnedHandle::from_raw_handle(token.0);
        let raw = HANDLE(owned.as_raw_handle());
        let mut needed = 0u32;
        let _ = GetTokenInformation(raw, TokenUser, None, 0, &mut needed);
        if needed == 0 || needed > 4096 {
            return Err(io_error("the process user could not be read"));
        }
        let mut buffer = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
        GetTokenInformation(
            raw,
            TokenUser,
            Some(buffer.as_mut_ptr().cast::<std::ffi::c_void>()),
            needed,
            &mut needed,
        )
        .map_err(|_| io_error("the process user could not be read"))?;
        let user = &*(buffer.as_ptr().cast::<TOKEN_USER>());
        let length = GetLengthSid(user.User.Sid) as usize;
        if length == 0 || length > needed as usize {
            return Err(io_error("the process user SID is not usable"));
        }
        let mut sid = vec![0usize; length.div_ceil(size_of::<usize>())];
        std::ptr::copy_nonoverlapping(
            user.User.Sid.0.cast::<u8>(),
            sid.as_mut_ptr().cast::<u8>(),
            length,
        );
        Ok(sid)
    }
}

#[allow(unsafe_code)]
pub(crate) fn verify_owner_only(file: &File) -> Result<(), WeftonError> {
    let owner_sid = current_user_sid()?;
    // SAFETY: The file and token SID remain live and the returned descriptor owns the ACL and owner SID.
    unsafe {
        let mut owner = PSID(std::ptr::null_mut());
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut descriptor = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
        let status = GetSecurityInfo(
            HANDLE(file.as_raw_handle()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner as *mut PSID),
            None,
            Some(&mut dacl as *mut *mut ACL),
            None,
            Some(&mut descriptor as *mut PSECURITY_DESCRIPTOR),
        );
        if status != ERROR_SUCCESS {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "the login file security could not be read".to_string(),
                details: Default::default(),
            });
        }
        let outcome = verify_descriptor(owner, dacl, PSID(owner_sid.as_ptr().cast_mut().cast()));
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        outcome
    }
}

#[allow(unsafe_code)]
unsafe fn verify_descriptor(
    owner: PSID,
    dacl: *mut ACL,
    owner_sid: PSID,
) -> Result<(), WeftonError> {
    // SAFETY: The security descriptor owns the ACL and SID pointers throughout this call.
    unsafe {
        if owner.0.is_null() || EqualSid(owner, owner_sid).is_err() {
            return Err(refused(
                "login_file_owner_mismatch",
                "the login file is not owned by the current user",
            ));
        }
        if dacl.is_null() {
            return Err(refused(
                "login_file_not_private",
                "the login file grants access to everyone",
            ));
        }
        for index in 0..(*dacl).AceCount {
            let mut ace: *mut std::ffi::c_void = std::ptr::null_mut();
            if GetAce(dacl, u32::from(index), &mut ace).is_err() || ace.is_null() {
                return Err(refused(
                    "login_file_not_private",
                    "the login file access list could not be read",
                ));
            }
            let header = &*ace.cast::<ACE_HEADER>();
            match header.AceType {
                ACCESS_DENIED => continue,
                ACCESS_ALLOWED if owner_allow_ace(ace.cast(), header.AceSize, owner) => continue,
                _ => {
                    return Err(refused(
                        "login_file_not_private",
                        "the login file access list is not owner-only",
                    ));
                }
            }
        }
        Ok(())
    }
}

#[allow(unsafe_code)]
unsafe fn owner_allow_ace(ace: *const ACCESS_ALLOWED_ACE, size: u16, owner: PSID) -> bool {
    let sid_offset = std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart);
    let sid_bytes = usize::from(size).saturating_sub(sid_offset);
    if sid_bytes < 8 {
        return false;
    }
    // SAFETY: GetAce supplied a basic allow ACE. Check the embedded SID fits before calling Windows.
    unsafe {
        let start = ace.cast::<u8>().add(sid_offset);
        let sub_authorities = usize::from(*start.add(1));
        if sid_bytes < 8 + 4 * sub_authorities {
            return false;
        }
        let sid = PSID(start.cast_mut().cast());
        IsValidSid(sid).as_bool() && EqualSid(sid, owner).is_ok()
    }
}

/// Accept an ordinary owned file only when untrusted principals cannot modify it.
#[allow(unsafe_code)]
pub(crate) fn verify_no_untrusted_writers(file: &File) -> Result<(), WeftonError> {
    use windows::Win32::Security::{
        IsWellKnownSid, WinBuiltinAdministratorsSid, WinLocalSystemSid,
    };
    const WRITE_ACCESS: u32 = 0x500d_0116; // generic write/all, delete, DAC, owner, and file writes
    const INHERIT_ONLY: u8 = 0x08;
    let current = current_user_sid()?;
    // SAFETY: the descriptor owns the ACL and SID pointers until it is freed below.
    unsafe {
        let mut owner = PSID(std::ptr::null_mut());
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut descriptor = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
        let status = GetSecurityInfo(
            HANDLE(file.as_raw_handle()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut dacl),
            None,
            Some(&mut descriptor),
        );
        if status != ERROR_SUCCESS || descriptor.0.is_null() {
            return Err(refused(
                "l1_instruction_file_invalid",
                "cannot inspect file access list",
            ));
        }
        let result = (|| {
            let denied = || {
                refused(
                    "l1_instruction_file_invalid",
                    "existing instruction file has untrusted writers",
                )
            };
            if owner.0.is_null()
                || EqualSid(owner, PSID(current.as_ptr().cast_mut().cast())).is_err()
            {
                return Err(crate::fs_identity::with_check(denied(), "owner"));
            }
            if dacl.is_null() {
                return Err(denied());
            }
            for index in 0..(*dacl).AceCount {
                let mut ace: *mut std::ffi::c_void = std::ptr::null_mut();
                if GetAce(dacl, u32::from(index), &mut ace).is_err() || ace.is_null() {
                    return Err(denied());
                }
                let header = &*ace.cast::<ACE_HEADER>();
                if header.AceFlags & INHERIT_ONLY != 0 || header.AceType == ACCESS_DENIED {
                    continue;
                }
                if header.AceType != ACCESS_ALLOWED {
                    return Err(denied());
                }
                let offset = std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart);
                let size = usize::from(header.AceSize);
                if size < offset + 8 {
                    return Err(denied());
                }
                let start = ace.cast::<u8>().add(offset);
                if size < offset + 8 + 4 * usize::from(*start.add(1)) {
                    return Err(denied());
                }
                let sid = PSID(start.cast());
                if !IsValidSid(sid).as_bool() {
                    return Err(denied());
                }
                let allowed = &*ace.cast::<ACCESS_ALLOWED_ACE>();
                if allowed.Mask & WRITE_ACCESS != 0
                    && EqualSid(sid, owner).is_err()
                    && !IsWellKnownSid(sid, WinLocalSystemSid).as_bool()
                    && !IsWellKnownSid(sid, WinBuiltinAdministratorsSid).as_bool()
                {
                    return Err(denied());
                }
            }
            Ok(())
        })();
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        result
    }
}
