use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use windows::Win32::Foundation::{
    ERROR_SUCCESS, GENERIC_ALL, GENERIC_READ, GENERIC_WRITE, HANDLE, HLOCAL, LocalFree,
};
use windows::Win32::Security::Authorization::{
    EXPLICIT_ACCESS_W, GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, SetEntriesInAclW, TRUSTEE_IS_SID,
    TRUSTEE_IS_USER, TRUSTEE_W,
};
use windows::Win32::Security::{
    ACL, GetLengthSid, GetTokenInformation, InitializeSecurityDescriptor, NO_INHERITANCE,
    PSECURITY_DESCRIPTOR, SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR,
    SetSecurityDescriptorControl, SetSecurityDescriptorDacl, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    CREATE_NEW, CreateFileW, CreateHardLinkW, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_MODE, FILE_SHARE_READ,
    OPEN_EXISTING,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{PCWSTR, PWSTR};

const SECURITY_DESCRIPTOR_REVISION: u32 = 1;

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

struct AclGuard(*mut ACL);

#[allow(unsafe_code)]
fn free_acl(acl: *mut ACL) {
    if !acl.is_null() {
        unsafe {
            LocalFree(Some(HLOCAL(acl as *mut std::ffi::c_void)));
        }
    }
}

impl Drop for AclGuard {
    fn drop(&mut self) {
        free_acl(self.0);
    }
}

#[allow(unsafe_code)]
fn current_user_sid() -> Result<Vec<u8>, ()> {
    unsafe {
        let process = GetCurrentProcess();
        let mut token = HANDLE(std::ptr::null_mut());
        OpenProcessToken(process, TOKEN_QUERY, &mut token).map_err(|_| ())?;
        let owned = OwnedHandle::from_raw_handle(token.0);
        let raw = HANDLE(owned.as_raw_handle());
        let mut needed = 0u32;
        let _ = GetTokenInformation(raw, TokenUser, None, 0, &mut needed);
        if needed == 0 || needed > 4096 {
            return Err(());
        }
        let mut buffer = vec![0u8; needed as usize];
        GetTokenInformation(
            raw,
            TokenUser,
            Some(buffer.as_mut_ptr().cast::<std::ffi::c_void>()),
            needed,
            &mut needed,
        )
        .map_err(|_| ())?;
        let user = &*(buffer.as_ptr().cast::<TOKEN_USER>());
        let length = GetLengthSid(user.User.Sid) as usize;
        if length == 0 || length > buffer.len() {
            return Err(());
        }
        let mut sid = vec![0u8; length];
        std::ptr::copy_nonoverlapping(user.User.Sid.0.cast::<u8>(), sid.as_mut_ptr(), length);
        Ok(sid)
    }
}

#[allow(unsafe_code)]
fn protected_owner_only_acl(sid: &[u8]) -> Result<AclGuard, ()> {
    unsafe {
        let trustee = TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: PWSTR(sid.as_ptr() as *mut u16),
        };
        let entry = EXPLICIT_ACCESS_W {
            grfAccessPermissions: GENERIC_ALL.0,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: NO_INHERITANCE,
            Trustee: trustee,
        };
        let mut acl: *mut ACL = std::ptr::null_mut();
        if SetEntriesInAclW(Some(std::slice::from_ref(&entry)), None, &mut acl) != ERROR_SUCCESS
            || acl.is_null()
        {
            return Err(());
        }
        Ok(AclGuard(acl))
    }
}

#[allow(unsafe_code)]
fn create_private(path: &Path, key: &[u8; 32]) -> Result<(), ()> {
    let wide = wide_path(path);
    let sid = current_user_sid()?;
    unsafe {
        let acl = protected_owner_only_acl(&sid)?;
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let raw = PSECURITY_DESCRIPTOR(
            (&mut descriptor as *mut SECURITY_DESCRIPTOR).cast::<std::ffi::c_void>(),
        );
        InitializeSecurityDescriptor(raw, SECURITY_DESCRIPTOR_REVISION).map_err(|_| ())?;
        SetSecurityDescriptorDacl(raw, true, Some(acl.0 as *const ACL), false).map_err(|_| ())?;
        SetSecurityDescriptorControl(raw, SE_DACL_PROTECTED, SE_DACL_PROTECTED).map_err(|_| ())?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: (&mut descriptor as *mut SECURITY_DESCRIPTOR)
                .cast::<std::ffi::c_void>(),
            bInheritHandle: false.into(),
        };
        let handle = CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_MODE(0),
            Some(&attributes as *const SECURITY_ATTRIBUTES),
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .map_err(|_| ())?;
        let mut file = std::fs::File::from(OwnedHandle::from_raw_handle(handle.0));
        use std::io::Write;
        file.write_all(key)
            .and_then(|()| file.flush())
            .map_err(|_| ())?;
        Ok(())
    }
}

fn sync_directory(path: &Path) -> std::io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut options = std::fs::OpenOptions::new();
    options.write(true);
    options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0);
    options.open(path)?.sync_all()
}

#[allow(unsafe_code)]
fn link_no_replace(temporary: &Path, destination: &Path) -> Result<(), ()> {
    let from = wide_path(temporary);
    let to = wide_path(destination);
    unsafe { CreateHardLinkW(PCWSTR(to.as_ptr()), PCWSTR(from.as_ptr()), None).map_err(|_| ()) }
}

#[cfg(test)]
thread_local! {
    static TEMP_HOLD: std::cell::RefCell<Option<std::fs::File>> =
        const { std::cell::RefCell::new(None) };
    static TEMP_HOLD_MODE: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    static TEMP_REMOVE_CALLS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn set_temp_hold_for_test(mode: u8) {
    TEMP_HOLD_MODE.with(|cell| cell.set(mode));
    TEMP_REMOVE_CALLS.with(|cell| cell.set(0));
    TEMP_HOLD.with(|hold| *hold.borrow_mut() = None);
}

#[cfg(test)]
fn arm_temp_hold_for_test(temporary: &Path) {
    use std::os::windows::fs::OpenOptionsExt;
    if TEMP_HOLD_MODE.with(|cell| cell.get()) == 0 {
        return;
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(temporary)
        .expect("hold temporary key file");
    TEMP_HOLD.with(|hold| *hold.borrow_mut() = Some(file));
}

#[cfg(test)]
pub(super) fn before_temp_remove_attempt_for_test() {
    let calls = TEMP_REMOVE_CALLS.with(|cell| {
        let next = cell.get() + 1;
        cell.set(next);
        next
    });
    if TEMP_HOLD_MODE.with(|cell| cell.get()) == 2 && calls == 2 {
        TEMP_HOLD.with(|hold| *hold.borrow_mut() = None);
    }
}

#[cfg(test)]
fn clear_temp_hold_for_test() {
    TEMP_HOLD_MODE.with(|cell| cell.set(0));
    TEMP_REMOVE_CALLS.with(|cell| cell.set(0));
    TEMP_HOLD.with(|hold| *hold.borrow_mut() = None);
}

pub fn generate(path: &Path) -> Result<PathBuf, WeftonError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent =
        std::fs::canonicalize(parent).map_err(|_| super::file_error(path, ErrorCode::IoError))?;
    let name = path
        .file_name()
        .ok_or_else(|| super::file_error(path, ErrorCode::InvalidInput))?;
    let destination = parent.join(name);
    let mut key = [0u8; 32];
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut key).map_err(|_| super::file_error(path, ErrorCode::IoError))?;
    getrandom::fill(&mut nonce).map_err(|_| super::file_error(path, ErrorCode::IoError))?;
    let suffix = nonce
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let temporary = parent.join(format!(".wefton-backup-key-{suffix}"));
    create_private(&temporary, &key).map_err(|_| super::file_error(path, ErrorCode::IoError))?;
    let result = (|| {
        link_no_replace(&temporary, &destination)
            .map_err(|_| super::file_error(path, ErrorCode::IoError))?;
        sync_directory(&parent).map_err(|_| super::file_error(path, ErrorCode::IoError))?;
        Ok(destination.clone())
    })();
    #[cfg(test)]
    arm_temp_hold_for_test(&temporary);
    let settled = super::settle_keygen(result, path, &temporary);
    #[cfg(test)]
    clear_temp_hold_for_test();
    settled
}

#[allow(unsafe_code)]
pub fn read(path: &Path) -> Result<Vec<u8>, WeftonError> {
    use std::io::Read;
    let wide = wide_path(path);
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ.0,
            FILE_SHARE_READ,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    }
    .map_err(|_| super::file_error(path, ErrorCode::IoError))?;
    let file = unsafe { std::fs::File::from(OwnedHandle::from_raw_handle(handle.0)) };
    let metadata = file
        .metadata()
        .map_err(|_| super::file_error(path, ErrorCode::IoError))?;
    let reparse = {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
    };
    if reparse || !metadata.is_file() {
        return Err(super::file_error(path, ErrorCode::Forbidden));
    }
    let links = winapi_util::file::information(&file)
        .map_err(|_| super::file_error(path, ErrorCode::IoError))?
        .number_of_links();
    if links != 1 {
        return Err(super::file_error(path, ErrorCode::Forbidden));
    }
    // A key file is tiny; never load an unbounded file into memory.
    const MAX_KEY_FILE_BYTES: u64 = 1_048_576;
    if metadata.len() > MAX_KEY_FILE_BYTES {
        return Err(super::file_error(path, ErrorCode::Forbidden));
    }
    let mut bytes = Vec::new();
    file.take(MAX_KEY_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| super::file_error(path, ErrorCode::IoError))?;
    if bytes.len() as u64 > MAX_KEY_FILE_BYTES {
        return Err(super::file_error(path, ErrorCode::Forbidden));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::super::file_error;
    use super::*;

    fn leftovers(directory: &Path) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = std::fs::read_dir(directory)
            .unwrap()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(".wefton-backup-key-"))
            })
            .collect();
        found.sort();
        found
    }

    #[test]
    fn keygen_blocked_temp_removal_names_leftover() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("backup.key");
        set_temp_hold_for_test(1);
        let error = crate::st_backup::backup_keygen(&path).unwrap_err();
        clear_temp_hold_for_test();
        assert_eq!(error.code, ErrorCode::IoError);
        let left = leftovers(directory.path());
        assert_eq!(left.len(), 1, "leftover temp key file missing");
        assert!(
            error.message.contains(&left[0].display().to_string()),
            "{}",
            error.message
        );
        std::fs::remove_file(&left[0]).unwrap();
    }

    #[test]
    fn keygen_link_failure_keeps_cause_and_names_leftover() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("backup.key");
        std::fs::write(&path, [0u8; 32]).unwrap();
        set_temp_hold_for_test(1);
        let error = crate::st_backup::backup_keygen(&path).unwrap_err();
        clear_temp_hold_for_test();
        let primary = file_error(&path, ErrorCode::IoError);
        assert_eq!(error.code, primary.code);
        assert!(
            error.message.starts_with(&primary.message),
            "{}",
            error.message
        );
        let left = leftovers(directory.path());
        assert_eq!(left.len(), 1, "leftover temp key file missing");
        assert!(
            error.message.contains(&left[0].display().to_string()),
            "{}",
            error.message
        );
        std::fs::remove_file(&left[0]).unwrap();
    }

    #[test]
    fn keygen_temp_removal_retry_succeeds() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("backup.key");
        set_temp_hold_for_test(2);
        let created = crate::st_backup::backup_keygen(&path).unwrap();
        clear_temp_hold_for_test();
        assert!(created.exists());
        assert!(
            leftovers(directory.path()).is_empty(),
            "leftover temp key file remains"
        );
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
