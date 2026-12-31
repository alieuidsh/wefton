#[cfg(windows)]
#[path = "windows_login_files.rs"]
pub(crate) mod windows_login_files;

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
#[cfg(unix)]
use std::fs::OpenOptions;
#[cfg(any(unix, windows))]
use std::io::Write;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::{
    credentials::{
        CredentialLease, CredentialReference, credential_reference, credential_reference_text,
    },
    store::DurableCommit,
};
pub(crate) fn error(code: ErrorCode) -> WeftonError {
    let message = match code {
        ErrorCode::IntegrityFailure => "credential store is corrupt",
        ErrorCode::Forbidden => "credential store identity or access mismatch",
        ErrorCode::NotFound => "credential not found",
        ErrorCode::Unsupported => "credential store unavailable on this platform",
        ErrorCode::InvalidInput => "invalid credential store root",
        _ => "credential store operation failed",
    };
    WeftonError {
        code,
        message: message.into(),
        details: BTreeMap::new(),
    }
}
fn io(_: impl std::fmt::Debug) -> WeftonError {
    error(ErrorCode::IoError)
}
#[cfg(target_os = "linux")]
fn current_user() -> Result<String, WeftonError> {
    Ok(format!("uid:{}", rustix::process::geteuid().as_raw()))
}
#[cfg(all(unix, not(target_os = "linux")))]
fn current_user() -> Result<String, WeftonError> {
    let output = std::process::Command::new("/usr/bin/id")
        .arg("-u")
        .output()
        .map_err(io)?;
    let uid = std::str::from_utf8(&output.stdout).map_err(io)?.trim();
    if !output.status.success() || uid.is_empty() || !uid.bytes().all(|b| b.is_ascii_digit()) {
        return Err(error(ErrorCode::IoError));
    }
    Ok(format!("uid:{uid}"))
}
#[cfg(not(any(unix, windows)))]
fn current_user() -> Result<String, WeftonError> {
    Err(error(ErrorCode::Unsupported))
}
#[cfg(windows)]
#[repr(C, align(4))]
pub(crate) struct ProcessSid {
    bytes: [u8; 68],
    len: usize,
}

#[cfg(windows)]
impl ProcessSid {
    pub(crate) fn as_sid(&self) -> windows::Win32::Security::PSID {
        windows::Win32::Security::PSID(self.bytes.as_ptr().cast_mut().cast())
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) fn current_sid() -> Result<ProcessSid, WeftonError> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows::Win32::Security::{GetLengthSid, GetTokenInformation, TOKEN_USER, TokenUser};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    // SAFETY: TOKEN_USER is aligned and its SID is copied while the buffer and handle are live.
    unsafe {
        let mut token = windows::Win32::Foundation::HANDLE(std::ptr::null_mut());
        OpenProcessToken(
            GetCurrentProcess(),
            windows::Win32::Security::TOKEN_QUERY,
            &mut token,
        )
        .map_err(io)?;
        let owned = OwnedHandle::from_raw_handle(token.0);
        let raw = windows::Win32::Foundation::HANDLE(owned.as_raw_handle());
        let mut needed = 0;
        let mut buffer = [0usize; 32];
        GetTokenInformation(
            raw,
            TokenUser,
            Some(buffer.as_mut_ptr().cast::<std::ffi::c_void>()),
            std::mem::size_of_val(&buffer) as u32,
            &mut needed,
        )
        .map_err(io)?;
        let user = &*(buffer.as_ptr().cast::<TOKEN_USER>());
        let length = GetLengthSid(user.User.Sid) as usize;
        let mut sid = ProcessSid {
            bytes: [0; 68],
            len: length,
        };
        if length == 0 || length > sid.bytes.len() {
            return Err(error(ErrorCode::IoError));
        }
        sid.bytes[..length].copy_from_slice(std::slice::from_raw_parts(
            user.User.Sid.0.cast::<u8>(),
            length,
        ));
        Ok(sid)
    }
}
#[cfg(windows)]
use crate::folder_access::sid_text;
#[cfg(windows)]
fn current_user() -> Result<String, WeftonError> {
    let sid = current_sid()?;
    sid_text(sid.as_bytes())
        .map(|sid| format!("sid:{sid}"))
        .ok_or_else(|| error(ErrorCode::IoError))
}
#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) fn with_owner_only_attributes<T>(
    inheritance: u32,
    use_attributes: impl FnOnce(
        &windows::Win32::Security::SECURITY_ATTRIBUTES,
    ) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        EXPLICIT_ACCESS_W, GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, SetEntriesInAclW, TRUSTEE_IS_SID,
        TRUSTEE_IS_USER, TRUSTEE_W,
    };
    use windows::Win32::Security::{
        ACL, InitializeSecurityDescriptor, PSECURITY_DESCRIPTOR, SE_DACL_PROTECTED,
        SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SetSecurityDescriptorControl,
        SetSecurityDescriptorDacl, SetSecurityDescriptorOwner,
    };
    use windows::core::PWSTR;
    let sid = current_sid()?;
    // SAFETY: the SID, descriptor and ACL stay live for the callback, then the ACL is freed once.
    unsafe {
        let trustee = TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: PWSTR(sid.as_sid().0.cast()),
        };
        let entry = EXPLICIT_ACCESS_W {
            grfAccessPermissions: windows::Win32::Foundation::GENERIC_ALL.0,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: windows::Win32::Security::ACE_FLAGS(inheritance),
            Trustee: trustee,
        };
        let mut acl: *mut ACL = std::ptr::null_mut();
        if SetEntriesInAclW(Some(std::slice::from_ref(&entry)), None, &mut acl)
            != windows::Win32::Foundation::ERROR_SUCCESS
            || acl.is_null()
        {
            return Err(error(ErrorCode::IoError));
        }
        let result = (|| {
            let mut descriptor = SECURITY_DESCRIPTOR::default();
            let raw = PSECURITY_DESCRIPTOR(
                (&mut descriptor as *mut SECURITY_DESCRIPTOR).cast::<std::ffi::c_void>(),
            );
            InitializeSecurityDescriptor(raw, 1).map_err(io)?;
            SetSecurityDescriptorOwner(raw, Some(sid.as_sid()), false).map_err(io)?;
            SetSecurityDescriptorDacl(raw, true, Some(acl as *const ACL), false).map_err(io)?;
            SetSecurityDescriptorControl(raw, SE_DACL_PROTECTED, SE_DACL_PROTECTED).map_err(io)?;
            let attributes = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: (&mut descriptor as *mut SECURITY_DESCRIPTOR)
                    .cast::<std::ffi::c_void>(),
                bInheritHandle: false.into(),
            };
            use_attributes(&attributes)
        })();
        let _ = LocalFree(Some(HLOCAL(acl.cast::<std::ffi::c_void>())));
        result
    }
}

#[cfg(windows)]
const DELETE_ACCESS: u32 = 0x0001_0000;
#[cfg(windows)]
pub(crate) const FILE_SHARE_ALL: u32 = 0x0000_0001 | 0x0000_0002 | 0x0000_0004;

#[cfg(windows)]
#[repr(C)]
struct NtUnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *mut u16,
}

#[cfg(windows)]
#[repr(C)]
struct NtObjectAttributes {
    length: u32,
    root_directory: windows::Win32::Foundation::HANDLE,
    object_name: *const NtUnicodeString,
    attributes: u32,
    security_descriptor: *mut std::ffi::c_void,
    security_quality_of_service: *mut std::ffi::c_void,
}

#[cfg(windows)]
#[repr(C)]
struct NtIoStatusBlock {
    status: usize,
    information: usize,
}

#[cfg(windows)]
#[allow(unsafe_code)]
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtCreateFile(
        file_handle: *mut windows::Win32::Foundation::HANDLE,
        desired_access: u32,
        object_attributes: *const NtObjectAttributes,
        io_status_block: *mut NtIoStatusBlock,
        allocation_size: *const i64,
        file_attributes: u32,
        share_access: u32,
        create_disposition: u32,
        create_options: u32,
        ea_buffer: *const std::ffi::c_void,
        ea_length: u32,
    ) -> i32;
    fn NtSetInformationFile(
        file_handle: windows::Win32::Foundation::HANDLE,
        io_status_block: *mut NtIoStatusBlock,
        file_information: *const std::ffi::c_void,
        length: u32,
        file_information_class: u32,
    ) -> i32;
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) fn nt_open_relative(
    dir: &File,
    name: &str,
    access: u32,
    share: u32,
    disposition: u32,
    directory: bool,
    descriptor: Option<*mut std::ffi::c_void>,
) -> std::io::Result<File> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    let mut wide: Vec<u16> = name.encode_utf16().collect();
    let byte_len = u16::try_from(wide.len() * 2).map_err(std::io::Error::other)?;
    let unicode = NtUnicodeString {
        length: byte_len,
        maximum_length: byte_len,
        buffer: wide.as_mut_ptr(),
    };
    let attributes = NtObjectAttributes {
        length: u32::try_from(std::mem::size_of::<NtObjectAttributes>())
            .map_err(std::io::Error::other)?,
        root_directory: windows::Win32::Foundation::HANDLE(dir.as_raw_handle()),
        object_name: &unicode,
        attributes: 0x0000_0040,
        security_descriptor: descriptor.unwrap_or(std::ptr::null_mut()),
        security_quality_of_service: std::ptr::null_mut(),
    };
    let mut io_status = NtIoStatusBlock {
        status: 0,
        information: 0,
    };
    let mut handle = windows::Win32::Foundation::HANDLE(std::ptr::null_mut());
    let options = if directory {
        0x0000_0001 | 0x0020_0000 | 0x0000_0020
    } else {
        0x0000_0040 | 0x0020_0000 | 0x0000_0020
    };
    // SAFETY: the name, attributes and status block stay live for NtCreateFile, and a successful handle is owned exactly once.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access | 0x0010_0000,
            &attributes,
            &mut io_status,
            std::ptr::null(),
            if directory { 0 } else { 128 },
            share,
            disposition,
            options,
            std::ptr::null(),
            0,
        )
    };
    if status < 0 {
        return Err(match status as u32 {
            0xC000_0034 | 0xC000_003A => {
                std::io::Error::new(std::io::ErrorKind::NotFound, "relative entry not found")
            }
            0xC000_0035 => {
                std::io::Error::new(std::io::ErrorKind::AlreadyExists, "relative entry exists")
            }
            0xC000_0022 => std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "relative entry access denied",
            ),
            _ => std::io::Error::from_raw_os_error(status),
        });
    }
    // SAFETY: the handle was just created by NtCreateFile and is owned exactly once.
    Ok(File::from(unsafe {
        OwnedHandle::from_raw_handle(handle.0)
    }))
}

#[cfg(windows)]
fn nt_create_relative_private(
    dir: &File,
    name: &str,
    access: u32,
    share: u32,
    disposition: u32,
) -> Result<File, WeftonError> {
    with_owner_only_attributes(0, |attributes| {
        nt_open_relative(
            dir,
            name,
            access,
            share,
            disposition,
            false,
            Some(attributes.lpSecurityDescriptor),
        )
        .map_err(io)
    })
}

/// The data folder (or a folder above it) does not exist yet: the store never creates it, so
/// say which folder and that `wefton setup` creates it, instead of a generic failure.
#[cfg(windows)]
fn missing_root(root: &Path) -> WeftonError {
    let shown = root.display();
    let setup = wefton_foundation::next_command::PrintedCommand::wefton(&["setup"])
        .flag("data-dir", root.to_string_lossy());
    WeftonError {
        code: ErrorCode::NotFound,
        message: format!(
            "the data directory {shown} does not exist; create it with `{setup}` first / 資料目錄 {shown} 不存在；請先以 `{setup}` 建立"
        ),
        details: BTreeMap::new(),
    }
}

#[cfg(windows)]
fn open_root_by_handle(
    root: &Path,
) -> Result<(File, wefton_state_ports::filesystem::EntryIdentity), WeftonError> {
    use std::path::Component;
    use windows::Win32::Foundation::GENERIC_READ;
    let mut components = root.components();
    let prefix = match components.next() {
        Some(Component::Prefix(prefix)) => prefix.as_os_str(),
        _ => return Err(error(ErrorCode::InvalidInput)),
    };
    if !matches!(components.next(), Some(Component::RootDir)) {
        return Err(error(ErrorCode::InvalidInput));
    }
    let mut names = Vec::new();
    for component in components {
        match component {
            Component::Normal(name) => names.push(
                name.to_str()
                    .ok_or_else(|| error(ErrorCode::InvalidInput))?
                    .to_string(),
            ),
            _ => return Err(error(ErrorCode::InvalidInput)),
        }
    }
    let missing = |failure: std::io::Error| {
        if failure.kind() == std::io::ErrorKind::NotFound {
            missing_root(root)
        } else {
            io(failure)
        }
    };
    let mut volume = PathBuf::from(prefix);
    volume.push(std::path::MAIN_SEPARATOR.to_string());
    let mut file = crate::fs_identity::open_no_follow(&volume).map_err(missing)?;
    let (mut identity, _) = crate::fs_identity::identity_of(&file)?;
    if identity.kind != wefton_state_ports::filesystem::EntryKind::Directory {
        return Err(error(ErrorCode::Forbidden));
    }
    verify_ancestor_access(&file, &volume, names.is_empty())?;
    let mut folder = volume;
    for (index, name) in names.iter().enumerate() {
        let next = nt_open_relative(&file, name, GENERIC_READ.0, FILE_SHARE_ALL, 1, true, None)
            .map_err(missing)?;
        let (next_identity, _) = crate::fs_identity::identity_of(&next)?;
        if next_identity.kind != wefton_state_ports::filesystem::EntryKind::Directory {
            return Err(error(ErrorCode::Forbidden));
        }
        folder.push(name);
        verify_ancestor_access(&next, &folder, index + 1 == names.len())?;
        file = next;
        identity = next_identity;
    }
    Ok((file, identity))
}

/// Refuses `file` (the open folder `folder`) when an account other than the current user,
/// SYSTEM, Administrators or TrustedInstaller owns it or can delete, rename, re-own or
/// re-permission it (`crate::folder_access` has the rule). The error names the folder, the
/// account and its rights.
#[cfg(windows)]
pub(crate) fn verify_ancestor_access(
    file: &File,
    folder: &Path,
    is_leaf: bool,
) -> Result<(), WeftonError> {
    match crate::folder_access::check_open_folder(file, is_leaf) {
        None => Ok(()),
        Some(refusal) => Err(crate::data_root::refusal_error(
            &crate::folder_access::RefusedFolder {
                folder: folder.to_path_buf(),
                refusal,
            },
        )),
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn rename_by_handle(file: &File, dir: &File, name: &str) -> Result<(), WeftonError> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    let wide: Vec<u16> = name.encode_utf16().collect();
    let mut buffer = vec![0u8; 20 + wide.len() * 2];
    buffer[0] = 1;
    buffer[8..16].copy_from_slice(&(dir.as_raw_handle() as usize).to_ne_bytes());
    buffer[16..20].copy_from_slice(&u32::try_from(wide.len() * 2).map_err(io)?.to_ne_bytes());
    for (index, unit) in wide.iter().enumerate() {
        buffer[20 + index * 2..22 + index * 2].copy_from_slice(&unit.to_ne_bytes());
    }
    let mut io_status = NtIoStatusBlock {
        status: 0,
        information: 0,
    };
    // SAFETY: the rename buffer and status block stay live for NtSetInformationFile on two live handles.
    let status = unsafe {
        NtSetInformationFile(
            HANDLE(file.as_raw_handle()),
            &mut io_status,
            buffer.as_ptr().cast::<std::ffi::c_void>(),
            u32::try_from(buffer.len()).map_err(io)?,
            10,
        )
    };
    if status < 0 {
        return Err(io(format!("nt rename status {status:#x}")));
    }
    Ok(())
}

#[cfg(all(windows, test))]
#[allow(unsafe_code)]
fn create_private_file(path: &Path, share_write: bool) -> Result<File, WeftonError> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    use windows::Win32::Storage::FileSystem::{
        CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_ALWAYS,
    };
    use windows::core::PCWSTR;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    with_owner_only_attributes(0, |attributes| {
        let (share, disposition) = if share_write {
            (FILE_SHARE_READ | FILE_SHARE_WRITE, OPEN_ALWAYS)
        } else {
            (FILE_SHARE_MODE(0), CREATE_NEW)
        };
        // SAFETY: the wide path and attributes stay live for CreateFileW.
        let handle = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                (GENERIC_READ | GENERIC_WRITE).0,
                share,
                Some(attributes),
                disposition,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        }
        .map_err(io)?;
        // SAFETY: the handle was just created by CreateFileW and is owned exactly once.
        Ok(File::from(unsafe {
            std::os::windows::io::OwnedHandle::from_raw_handle(handle.0)
        }))
    })
}

#[cfg(windows)]
fn ensure_store_directory(
    root_handle: &File,
) -> Result<(File, wefton_state_ports::filesystem::EntryIdentity), WeftonError> {
    use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    let access = (GENERIC_READ | GENERIC_WRITE).0;
    let file = match nt_open_relative(
        root_handle,
        "credentials",
        access,
        FILE_SHARE_ALL,
        1,
        true,
        None,
    ) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let created = with_owner_only_attributes(0, |attributes| {
                nt_open_relative(
                    root_handle,
                    "credentials",
                    access,
                    FILE_SHARE_ALL,
                    2,
                    true,
                    Some(attributes.lpSecurityDescriptor),
                )
                .map_err(io)
            });
            match created {
                Ok(file) => file,
                Err(_) => nt_open_relative(
                    root_handle,
                    "credentials",
                    access,
                    FILE_SHARE_ALL,
                    1,
                    true,
                    None,
                )
                .map_err(io)?,
            }
        }
        Err(error) => return Err(io(error)),
    };
    let (identity, _) = crate::fs_identity::identity_of(&file)?;
    if identity.kind != wefton_state_ports::filesystem::EntryKind::Directory {
        return Err(error(ErrorCode::Forbidden));
    }
    verify_owner_only(&file)?;
    Ok((file, identity))
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn delete_by_handle(file: &File) -> Result<(), WeftonError> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
    };
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the disposition struct stays live for the call on a live handle.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfo,
            (&info as *const FILE_DISPOSITION_INFO).cast::<std::ffi::c_void>(),
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    }
    .map_err(io)
}
#[cfg(windows)]
fn verify_owner_only(file: &File) -> Result<(), WeftonError> {
    verify_owner_only_for(file, &current_sid()?, 0)
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) fn verify_owner_only_for(
    file: &File,
    expected: &ProcessSid,
    flags: u8,
) -> Result<(), WeftonError> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
    use windows::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
        GetSecurityDescriptorControl, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SE_DACL_PROTECTED,
    };
    // SAFETY: all returned pointers borrow the descriptor until LocalFree, and the ACE payload is size-checked.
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
            return Err(error(ErrorCode::Forbidden));
        }
        let forbidden = || error(ErrorCode::Forbidden);
        let result = (|| {
            if owner.0.is_null() || dacl.is_null() {
                return Err(forbidden());
            }
            EqualSid(owner, expected.as_sid()).map_err(|_| forbidden())?;
            let mut control = 0;
            let mut revision = 0;
            GetSecurityDescriptorControl(descriptor, &mut control, &mut revision)
                .map_err(|_| forbidden())?;
            if control & SE_DACL_PROTECTED.0 != SE_DACL_PROTECTED.0 || (*dacl).AceCount != 1 {
                return Err(forbidden());
            }
            let mut ace: *mut std::ffi::c_void = std::ptr::null_mut();
            GetAce(dacl, 0, &mut ace).map_err(|_| forbidden())?;
            let header = &*ace.cast::<ACE_HEADER>();
            let sid_offset = std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart);
            if header.AceType != 0
                || header.AceFlags != flags
                || usize::from(header.AceSize) != sid_offset + expected.len
            {
                return Err(forbidden());
            }
            let allowed = &*ace.cast::<ACCESS_ALLOWED_ACE>();
            if allowed.Mask != 0x1F01FF
                || std::slice::from_raw_parts(ace.cast::<u8>().add(sid_offset), expected.len)
                    != &expected.bytes[..expected.len]
            {
                return Err(forbidden());
            }
            Ok(())
        })();
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        result
    }
}
#[cfg(windows)]
fn protect_secret(secret: &[u8]) -> Result<Vec<u8>, WeftonError> {
    if secret.is_empty() {
        return Ok(Vec::new());
    }
    crate::windows_credential::protect(secret)
}
#[cfg(not(windows))]
fn protect_secret(secret: &[u8]) -> Result<Vec<u8>, WeftonError> {
    Ok(secret.to_vec())
}
#[cfg(windows)]
fn unprotect_secret(secret: &[u8]) -> Result<Vec<u8>, WeftonError> {
    if secret.is_empty() {
        return Ok(Vec::new());
    }
    crate::windows_credential::unprotect(secret)
}
#[cfg(not(windows))]
fn unprotect_secret(secret: &[u8]) -> Result<Vec<u8>, WeftonError> {
    Ok(secret.to_vec())
}
pub(crate) fn identity(root: &Path) -> Result<(PathBuf, String), WeftonError> {
    if !root.is_absolute() {
        return Err(error(ErrorCode::InvalidInput));
    }
    let root = fs::canonicalize(root).map_err(io)?;
    if !root.is_dir() || root.to_str().is_none() {
        return Err(error(ErrorCode::InvalidInput));
    }
    Ok((root, current_user()?))
}
pub(crate) struct FileCredentialStore {
    pub(crate) root: PathBuf,
    pub(crate) user: String,
    #[cfg(windows)]
    root_handle: File,
    #[cfg(windows)]
    root_identity: wefton_state_ports::filesystem::EntryIdentity,
    #[cfg(windows)]
    dir_handle: File,
    #[cfg(windows)]
    dir_identity: wefton_state_ports::filesystem::EntryIdentity,
}
#[cfg(all(test, windows))]
thread_local! {
    static BOOTSTRAP_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = std::cell::RefCell::new(None);
}

#[cfg(all(test, windows))]
fn run_bootstrap_hook() {
    BOOTSTRAP_HOOK.with(|hook| {
        if let Some(hook) = hook.borrow_mut().take() {
            hook();
        }
    });
}

impl FileCredentialStore {
    pub(crate) fn open(root: &Path) -> Result<Self, WeftonError> {
        #[cfg(windows)]
        let (root_handle, root_identity) = open_root_by_handle(root)?;
        #[cfg(all(test, windows))]
        run_bootstrap_hook();
        let (root, user) = identity(root)?;
        #[cfg(windows)]
        {
            let canonical = crate::fs_identity::open_no_follow(&root).map_err(io)?;
            let (canonical_identity, _) = crate::fs_identity::identity_of(&canonical)?;
            if !crate::fs_identity::same_entry(&root_identity, &canonical_identity) {
                return Err(error(ErrorCode::Forbidden));
            }
        }
        #[cfg(windows)]
        let (dir_handle, dir_identity) = ensure_store_directory(&root_handle)?;
        let store = Self {
            root,
            user,
            #[cfg(windows)]
            root_handle,
            #[cfg(windows)]
            root_identity,
            #[cfg(windows)]
            dir_handle,
            #[cfg(windows)]
            dir_identity,
        };
        let _lock = store.lock()?;
        store.read()?;
        Ok(store)
    }
    #[cfg(windows)]
    fn verify_root(&self) -> Result<(), WeftonError> {
        let (identity, _) = crate::fs_identity::identity_of(&self.root_handle)?;
        if identity.kind != wefton_state_ports::filesystem::EntryKind::Directory
            || !crate::fs_identity::same_entry(&self.root_identity, &identity)
        {
            return Err(error(ErrorCode::Forbidden));
        }
        Ok(())
    }
    #[cfg(windows)]
    fn verify_dir(&self) -> Result<(), WeftonError> {
        let (identity, _) = crate::fs_identity::identity_of(&self.dir_handle)?;
        if identity.kind != wefton_state_ports::filesystem::EntryKind::Directory
            || !crate::fs_identity::same_entry(&self.dir_identity, &identity)
        {
            return Err(error(ErrorCode::Forbidden));
        }
        verify_owner_only(&self.dir_handle)
    }
    #[cfg(not(windows))]
    fn store_dir(&self) -> &Path {
        &self.root
    }
    pub(crate) fn check_identity(&self) -> Result<(), WeftonError> {
        #[cfg(windows)]
        {
            if current_user()? != self.user {
                return Err(error(ErrorCode::Forbidden));
            }
            self.verify_root()?;
            self.verify_dir()?;
            Ok(())
        }
        #[cfg(not(windows))]
        {
            if identity(&self.root)? != (self.root.clone(), self.user.clone()) {
                return Err(error(ErrorCode::Forbidden));
            }
            Ok(())
        }
    }
    #[cfg(unix)]
    fn lock(&self) -> Result<File, WeftonError> {
        use std::os::unix::fs::OpenOptionsExt;
        self.check_identity()?;
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.root.join("credentials.lock"))
            .map_err(io)?;
        self.check_file(&f)?;
        f.lock().map_err(io)?;
        Ok(f)
    }
    #[cfg(windows)]
    fn lock(&self) -> Result<File, WeftonError> {
        use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
        self.check_identity()?;
        self.verify_dir()?;
        let file = nt_create_relative_private(
            &self.dir_handle,
            "credentials.lock",
            (GENERIC_READ | GENERIC_WRITE).0,
            0x0000_0001 | 0x0000_0002,
            3,
        )?;
        self.check_file(&file)?;
        self.verify_dir()?;
        file.lock().map_err(io)?;
        Ok(file)
    }
    #[cfg(not(any(unix, windows)))]
    fn lock(&self) -> Result<File, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    #[cfg(unix)]
    fn check_file(&self, file: &File) -> Result<(), WeftonError> {
        use std::os::unix::fs::MetadataExt;
        let m = file.metadata().map_err(io)?;
        if !m.is_file()
            || m.nlink() != 1
            || m.mode() & 0o777 != 0o600
            || format!("uid:{}", m.uid()) != self.user
        {
            return Err(error(ErrorCode::Forbidden));
        }
        Ok(())
    }
    #[cfg(windows)]
    fn check_file(&self, file: &File) -> Result<(), WeftonError> {
        let (identity, links) = crate::fs_identity::identity_of(file)?;
        if identity.kind != wefton_state_ports::filesystem::EntryKind::File || links != 1 {
            return Err(error(ErrorCode::Forbidden));
        }
        verify_owner_only(file)
    }
    #[cfg(not(any(unix, windows)))]
    fn check_file(&self, _: &File) -> Result<(), WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn read(&self) -> Result<serde_json::Map<String, Value>, WeftonError> {
        #[cfg(windows)]
        self.verify_dir()?;
        #[cfg(not(windows))]
        let path = self.store_dir().join("credentials.json");
        #[cfg(not(windows))]
        let mut file = match crate::fs_identity::open_no_follow(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(serde_json::Map::new()),
            Err(e) => return Err(io(e)),
        };
        #[cfg(windows)]
        let mut file = match nt_open_relative(
            &self.dir_handle,
            "credentials.json",
            windows::Win32::Foundation::GENERIC_READ.0,
            0x0000_0001 | 0x0000_0002,
            1,
            false,
            None,
        ) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(serde_json::Map::new()),
            Err(e) => return Err(io(e)),
        };
        self.check_file(&file)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(io)?;
        let value: Value =
            serde_json::from_slice(&bytes).map_err(|_| error(ErrorCode::IntegrityFailure))?;
        let obj = value
            .as_object()
            .ok_or_else(|| error(ErrorCode::IntegrityFailure))?;
        if obj.len() != 4 || obj.get("version").and_then(Value::as_u64) != Some(1) {
            return Err(error(ErrorCode::IntegrityFailure));
        }
        let root = obj
            .get("root")
            .and_then(Value::as_str)
            .ok_or_else(|| error(ErrorCode::IntegrityFailure))?;
        let user = obj
            .get("user")
            .and_then(Value::as_str)
            .ok_or_else(|| error(ErrorCode::IntegrityFailure))?;
        if root != self.root.to_str().unwrap_or("") || user != self.user {
            return Err(error(ErrorCode::Forbidden));
        }
        let rows = obj
            .get("entries")
            .and_then(Value::as_object)
            .ok_or_else(|| error(ErrorCode::IntegrityFailure))?;
        for (key, row) in rows {
            let row = row
                .as_object()
                .ok_or_else(|| error(ErrorCode::IntegrityFailure))?;
            if credential_reference(key).is_err()
                || row.len() != 3
                || !row.get("context").is_some_and(valid_context)
                || row.get("namespace").and_then(Value::as_str).is_none()
                || row
                    .get("secret")
                    .and_then(Value::as_str)
                    .and_then(|v| STANDARD.decode(v).ok())
                    .is_none()
            {
                return Err(error(ErrorCode::IntegrityFailure));
            }
        }
        Ok(rows.clone())
    }
    #[allow(dead_code)] // CALL-DEFERRED: protected credential backend
    fn context(context: &UsageLaunchContext) -> Value {
        json!({"identity": context.effective_os_identity, "launch": context.launch_context_ref, "reference": context.credential_reference, "requirements": context.access_requirements})
    }
    #[cfg(unix)]
    #[allow(dead_code)] // CALL-DEFERRED: protected credential backend
    fn write(&self, rows: serde_json::Map<String, Value>) -> Result<(), WeftonError> {
        use std::os::unix::fs::OpenOptionsExt;
        self.check_identity()?;
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(io)?;
        let temp = self.root.join(format!(".credentials-{}", hex(&random)));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&temp)
            .map_err(io)?;
        let result = (|| {
            self.check_file(&file)?;
            let data = json!({"version": 1, "root": self.root.to_str(), "user": self.user, "entries": rows});
            serde_json::to_writer(&mut file, &data).map_err(io)?;
            file.flush().map_err(io)?;
            file.sync_all().map_err(io)?;
            self.check_identity()?;
            fs::rename(&temp, self.root.join("credentials.json")).map_err(io)?;
            File::open(&self.root)
                .and_then(|f| f.sync_all())
                .map_err(io)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }
    #[cfg(windows)]
    fn write(&self, rows: serde_json::Map<String, Value>) -> Result<(), WeftonError> {
        use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
        self.check_identity()?;
        self.verify_dir()?;
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(io)?;
        let temp_name = format!(".credentials-{}", hex(&random));
        let mut file = nt_create_relative_private(
            &self.dir_handle,
            &temp_name,
            (GENERIC_READ | GENERIC_WRITE).0 | DELETE_ACCESS,
            0,
            2,
        )?;
        let mut temp_identity = None;
        let mut renamed = false;
        let result = (|| {
            self.check_file(&file)?;
            let (identity, _) = crate::fs_identity::identity_of(&file)?;
            temp_identity = Some(identity);
            let data = json!({"version": 1, "root": self.root.to_str(), "user": self.user, "entries": rows});
            serde_json::to_writer(&mut file, &data).map_err(io)?;
            file.flush().map_err(io)?;
            file.sync_all().map_err(io)?;
            self.verify_dir()?;
            rename_by_handle(&file, &self.dir_handle, "credentials.json")?;
            renamed = true;
            self.verify_dir()?;
            self.check_file(&file)?;
            let (placed_identity, _) = crate::fs_identity::identity_of(&file)?;
            if !temp_identity
                .as_ref()
                .is_some_and(|expected| crate::fs_identity::same_entry(expected, &placed_identity))
            {
                return Err(error(ErrorCode::Forbidden));
            }
            Ok(())
        })();
        if result.is_err() && !renamed {
            delete_by_handle(&file)?;
        }
        result
    }
    #[cfg(not(any(unix, windows)))]
    fn write(&self, _: serde_json::Map<String, Value>) -> Result<(), WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    #[allow(dead_code)] // CALL-DEFERRED: protected credential backend
    fn put(
        &self,
        reference: &CredentialReference,
        context: &UsageLaunchContext,
        namespace: &str,
        secret: &[u8],
        replace: bool,
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        let _lock = self.lock()?;
        let mut rows = self.read()?;
        let key = credential_reference_text(reference);
        if replace {
            Self::find(&rows, reference, context, namespace)?;
        } else if rows.contains_key(key) {
            return Err(error(ErrorCode::Conflict));
        }
        rows.insert(key.into(), json!({"context": Self::context(context), "namespace": namespace, "secret": STANDARD.encode(protect_secret(secret)?)}));
        self.write(rows)?;
        Ok(DurableCommit {
            value: reference.clone(),
        })
    }
    #[allow(dead_code)] // CALL-DEFERRED: protected credential backend
    pub(crate) fn save(
        &self,
        context: &UsageLaunchContext,
        namespace: &str,
        secret: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(io)?;
        let reference = credential_reference(&format!("WEFTON_SAVED_API_{}", hex(&random)))?;
        self.put(&reference, context, namespace, secret, false)
    }
    #[allow(dead_code)] // CALL-DEFERRED: protected credential backend
    fn find(
        rows: &serde_json::Map<String, Value>,
        reference: &CredentialReference,
        context: &UsageLaunchContext,
        namespace: &str,
    ) -> Result<Vec<u8>, WeftonError> {
        let row = rows
            .get(credential_reference_text(reference))
            .ok_or_else(|| error(ErrorCode::NotFound))?;
        if row.get("context") != Some(&Self::context(context))
            || row.get("namespace").and_then(Value::as_str) != Some(namespace)
        {
            return Err(error(ErrorCode::Forbidden));
        }
        let stored = STANDARD
            .decode(
                row["secret"]
                    .as_str()
                    .ok_or_else(|| error(ErrorCode::IntegrityFailure))?,
            )
            .map_err(|_| error(ErrorCode::IntegrityFailure))?;
        unprotect_secret(&stored)
    }
    #[allow(dead_code)] // CALL-DEFERRED: protected credential backend
    pub(crate) fn acquire(
        self: &Arc<Self>,
        reference: &CredentialReference,
        context: &UsageLaunchContext,
        namespace: &str,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        let _lock = self.lock()?;
        let secret = Self::find(&self.read()?, reference, context, namespace)?;
        Ok(Box::new(Lease {
            store: self.clone(),
            reference: reference.clone(),
            context: context.clone(),
            namespace: namespace.into(),
            secret,
        }))
    }
}
#[rustfmt::skip]
fn valid_context(value: &Value) -> bool {
    let Some(c) = value.as_object() else { return false };
    c.len() == 4 && c.get("identity").is_some_and(Value::is_string)
        && c.get("launch").is_some_and(Value::is_string)
        && c.get("reference").is_some_and(|v| v.is_null() || v.is_string())
        && c.get("requirements").and_then(Value::as_array).is_some_and(|v| v.iter().all(Value::is_string))
}
#[allow(dead_code)] // CALL-DEFERRED: protected credential backend
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}
#[allow(dead_code)] // CALL-DEFERRED: protected credential backend
struct Lease {
    store: Arc<FileCredentialStore>,
    reference: CredentialReference,
    context: UsageLaunchContext,
    namespace: String,
    secret: Vec<u8>,
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.secret.fill(0);
    }
}
impl CredentialLease for Lease {
    fn launch_context(&self) -> &UsageLaunchContext {
        &self.context
    }
    fn with_secret(
        &self,
        callback: &mut dyn FnMut(&[u8]) -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        self.store.check_identity()?;
        callback(&self.secret).map_err(|_| error(ErrorCode::IoError))
    }
    fn persist_refresh_token(
        &mut self,
        secret: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        let result = self.store.put(
            &self.reference,
            &self.context,
            &self.namespace,
            secret,
            true,
        )?;
        self.secret.fill(0);
        self.secret = secret.to_vec();
        Ok(result)
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

#[cfg(all(test, windows))]
#[test]
fn credstore_redirected_bootstrap_never_creates_lock_outside_verified_tree() {
    let fixture = tempfile::tempdir().unwrap();
    let root = bootstrap_swap_fixture(fixture.path());
    let result = FileCredentialStore::open(&root);
    BOOTSTRAP_HOOK.with(|hook| drop(hook.borrow_mut().take()));
    assert!(
        !fixture
            .path()
            .join("evil/root/credentials/credentials.lock")
            .exists(),
        "redirected lock creation reached the untrusted target"
    );
    assert_eq!(result.err().unwrap().code, ErrorCode::Forbidden);
}

#[cfg(all(test, windows))]
#[test]
fn credstore_redirected_bootstrap_never_replaces_outside_verified_tree() {
    let fixture = tempfile::tempdir().unwrap();
    let evil = fixture.path().join("evil/root");
    std::fs::create_dir_all(&evil).unwrap();
    let target = FileCredentialStore::open(&evil).unwrap();
    target.write(serde_json::Map::new()).unwrap();
    drop(target);
    let path = evil.join("credentials/credentials.json");
    let before = std::fs::read(&path).unwrap();
    let root = bootstrap_swap_fixture(fixture.path());
    let result = FileCredentialStore::open(&root);
    BOOTSTRAP_HOOK.with(|hook| drop(hook.borrow_mut().take()));
    if let Ok(store) = &result {
        let mut rows = serde_json::Map::new();
        rows.insert("fixture".into(), json!("replacement reached target"));
        store
            .write(rows)
            .expect("redirected replacement must execute");
    }
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "redirected replacement changed the untrusted target"
    );
    assert_eq!(result.err().unwrap().code, ErrorCode::Forbidden);
}

#[cfg(all(test, windows))]
fn bootstrap_swap_fixture(base: &Path) -> PathBuf {
    let parent = base.join("parent");
    let root = parent.join("root");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(base.join("evil").join("root")).unwrap();
    let base = base.to_path_buf();
    BOOTSTRAP_HOOK.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            std::fs::rename(
                base.join("parent").join("root"),
                base.join("parent").join("pinned"),
            )
            .unwrap();
            let status = std::process::Command::new("cmd.exe")
                .args(["/C", "mklink", "/J", "root"])
                .arg(base.join("evil").join("root"))
                .current_dir(base.join("parent"))
                .output()
                .unwrap();
            assert!(
                status.status.success(),
                "junction fixture setup failed: {}",
                String::from_utf8_lossy(&status.stderr)
            );
        }));
    });
    root
}

#[cfg(all(test, windows))]
#[test]
fn credstore_missing_data_folder_is_named_not_a_generic_failure() {
    let base = tempfile::tempdir().unwrap();
    for root in [
        base.path().join("data"),
        base.path().join("absent").join("data"),
    ] {
        let Err(refused) = FileCredentialStore::open(&root) else {
            panic!("a missing data folder must not open: {}", root.display());
        };
        assert_eq!(refused.code, ErrorCode::NotFound, "{}", refused.message);
        let shown = root.display().to_string();
        for needle in [
            shown.as_str(),
            "wefton setup --data-dir",
            "does not exist",
            "資料目錄",
        ] {
            assert!(
                refused.message.contains(needle),
                "{needle}: {}",
                refused.message
            );
        }
        assert!(
            !refused
                .message
                .contains("credential store operation failed"),
            "{}",
            refused.message
        );
        assert!(
            !root.exists(),
            "opening the store never creates the data folder"
        );
    }
    let file = base.path().join("plain-file");
    std::fs::write(&file, b"not a folder").unwrap();
    let refused = FileCredentialStore::open(&file.join("data")).err().unwrap();
    assert_ne!(refused.code, ErrorCode::NotFound, "{}", refused.message);
}

#[cfg(all(test, windows))]
#[test]
fn credstore_rejects_untrusted_ancestor_write_access() {
    let dir = tempfile::tempdir().unwrap();
    let handle = crate::fs_identity::open_no_follow(dir.path()).unwrap();
    verify_ancestor_access(&handle, dir.path(), false).unwrap();
    let result = std::process::Command::new("icacls.exe")
        .arg(dir.path())
        .args(["/grant", "*S-1-1-0:(M)"])
        .output()
        .unwrap();
    assert!(result.status.success());
    let refused = verify_ancestor_access(&handle, dir.path(), false).unwrap_err();
    assert_eq!(refused.code, ErrorCode::Forbidden);
    assert!(
        refused.message.contains(&dir.path().display().to_string())
            && refused.message.contains("S-1-1-0"),
        "{}",
        refused.message
    );
}

#[cfg(all(test, windows))]
#[test]
fn credstore_accepts_default_volume_root_ancestry() {
    use std::path::Component;
    let dir = tempfile::tempdir().unwrap();
    let mut components = dir.path().components();
    let prefix = match components.next() {
        Some(Component::Prefix(prefix)) => prefix.as_os_str(),
        _ => panic!(),
    };
    assert!(matches!(components.next(), Some(Component::RootDir)));
    let mut volume = PathBuf::from(prefix);
    volume.push(std::path::MAIN_SEPARATOR.to_string());
    let handle = crate::fs_identity::open_no_follow(&volume).unwrap();
    verify_ancestor_access(&handle, &volume, false).unwrap();
}

#[cfg(all(test, windows))]
#[test]
fn credstore_refuses_owner_sid_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("credentials.lock");
    let file = create_private_file(&path, true).unwrap();
    verify_owner_only(&file).unwrap();
    let owner = current_sid().unwrap();
    let owner = format!("*{}", sid_text(&owner.bytes[..owner.len]).unwrap());
    for args in [["/grant:r", "*S-1-1-0:(F)"], ["/remove:g", &owner]] {
        let result = std::process::Command::new("icacls.exe")
            .arg(&path)
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "ownership fixture ACL setup failed"
        );
    }
    let mut other = ProcessSid {
        bytes: [0; 68],
        len: 12,
    };
    other.bytes[..other.len].copy_from_slice(&[1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
    assert_eq!(
        verify_owner_only_for(&file, &other, 0).unwrap_err().code,
        ErrorCode::Forbidden
    );
}
