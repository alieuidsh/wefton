use std::os::windows::io::AsRawHandle;

use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::filesystem::EntryKind;
use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    EXPLICIT_ACCESS_W, GRANT_ACCESS, GetSecurityInfo, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT,
    SetEntriesInAclW, SetSecurityInfo, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
};
use windows::Win32::Security::{
    ACE_FLAGS, ACL, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, EqualSid,
    InitializeSecurityDescriptor, OBJECT_INHERIT_ACE, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
    SECURITY_DESCRIPTOR, SetSecurityDescriptorControl, SetSecurityDescriptorDacl,
    SetSecurityDescriptorOwner,
};
use windows::core::PWSTR;

use crate::file_credential_store::{ProcessSid, current_sid, verify_owner_only_for};
use crate::fs_boundary::{io_error, unsafe_path};
use crate::fs_identity::with_check;

const FILE_ALL_ACCESS: u32 = 0x001F_01FF;
const INHERIT_FLAGS: u32 = OBJECT_INHERIT_ACE.0 | CONTAINER_INHERIT_ACE.0;

#[allow(unsafe_code)]
fn with_owner_only_dacl<T>(
    sid: &ProcessSid,
    f: impl FnOnce(*const ACL, PSECURITY_DESCRIPTOR) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    // SAFETY: sid, trustee, descriptor, and ACL remain live across `f`; ACL is freed once below.
    unsafe {
        let trustee = TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: PWSTR(sid.as_sid().0.cast()),
        };
        let entry = EXPLICIT_ACCESS_W {
            grfAccessPermissions: FILE_ALL_ACCESS,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: ACE_FLAGS(INHERIT_FLAGS),
            Trustee: trustee,
        };
        let mut acl: *mut ACL = std::ptr::null_mut();
        if SetEntriesInAclW(Some(std::slice::from_ref(&entry)), None, &mut acl) != ERROR_SUCCESS
            || acl.is_null()
        {
            return Err(io_error(&std::io::Error::other(
                "cannot build owner-only directory ACL",
            )));
        }
        let result = (|| {
            let mut descriptor = SECURITY_DESCRIPTOR::default();
            let raw = PSECURITY_DESCRIPTOR(
                (&mut descriptor as *mut SECURITY_DESCRIPTOR).cast::<std::ffi::c_void>(),
            );
            InitializeSecurityDescriptor(raw, 1)
                .map_err(|e| io_error(&std::io::Error::other(e.message())))?;
            SetSecurityDescriptorOwner(raw, Some(sid.as_sid()), false)
                .map_err(|e| io_error(&std::io::Error::other(e.message())))?;
            SetSecurityDescriptorDacl(raw, true, Some(acl as *const ACL), false)
                .map_err(|e| io_error(&std::io::Error::other(e.message())))?;
            SetSecurityDescriptorControl(raw, SE_DACL_PROTECTED, SE_DACL_PROTECTED)
                .map_err(|e| io_error(&std::io::Error::other(e.message())))?;
            f(acl as *const ACL, raw)
        })();
        let _ = LocalFree(Some(HLOCAL(acl.cast::<std::ffi::c_void>())));
        result
    }
}

#[allow(unsafe_code)]
fn verify_current_owner(file: &std::fs::File, expected: &ProcessSid) -> Result<(), WeftonError> {
    // SAFETY: descriptor owns `owner` until `LocalFree`; handle stays live across the call.
    unsafe {
        let mut owner = PSID(std::ptr::null_mut());
        let mut descriptor = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
        let status = GetSecurityInfo(
            HANDLE(file.as_raw_handle()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            Some(&mut descriptor),
        );
        if status != ERROR_SUCCESS || descriptor.0.is_null() {
            return Err(unsafe_path());
        }
        let ok = !owner.0.is_null() && EqualSid(owner, expected.as_sid()).is_ok();
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        if !ok {
            return Err(unsafe_path());
        }
        Ok(())
    }
}

pub(crate) fn with_private_descriptor<T>(
    f: impl FnOnce(*mut std::ffi::c_void) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    let sid = current_sid()?;
    with_owner_only_dacl(&sid, |_acl, raw| f(raw.0))
}

#[allow(unsafe_code)]
pub(crate) fn restrict_owner_only(
    file: &std::fs::File,
    path: &std::path::Path,
) -> Result<(u64, u64), WeftonError> {
    use crate::fs_identity::PathRefusal;
    let sid = current_sid()?;
    let before = crate::fs_boundary::win::LiveEntry::capture(file)?;
    if before.identity.kind != EntryKind::Directory {
        return Err(PathRefusal::DirectoryRequired.at(path));
    }
    verify_current_owner(file, &sid)
        .map_err(|_| with_check(PathRefusal::Owner.at(path), "owner"))?;
    with_owner_only_dacl(&sid, |acl, _raw| {
        // SAFETY: handle and ACL remain live throughout `SetSecurityInfo`.
        let status = unsafe {
            SetSecurityInfo(
                HANDLE(file.as_raw_handle()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(acl),
                None,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(io_error(&std::io::Error::from_raw_os_error(
                status.0 as i32,
            )));
        }
        Ok(())
    })
    .map_err(|e| with_check(e, "acl"))?;
    crate::fs_login_windows::verify_owner_only(file).map_err(|error| {
        let cause = if matches!(error.details.get("check"), Some(wefton_foundation::core_error::JsonValue::String(check)) if check == "owner") {
            PathRefusal::Owner
        } else {
            PathRefusal::Mode
        };
        let mut mapped = cause.at(path);
        if let Some(check) = error.details.get("check") {
            mapped.details.insert("check".into(), check.clone());
        }
        mapped
    })?;
    verify_owner_only_for(file, &sid, INHERIT_FLAGS as u8)
        .map_err(|_| with_check(PathRefusal::Mode.at(path), "acl"))?;
    let (after, same) = before.compare(file)?;
    if !same {
        return Err(PathRefusal::Changed.at(path));
    }
    Ok((after.device, after.inode))
}
