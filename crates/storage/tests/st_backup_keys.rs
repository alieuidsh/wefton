use wefton_foundation::core_error::ErrorCode;
use wefton_storage::st_backup::{backup_key, restore_secret_key};

#[test]
fn backup_key_accepts_at_least_32_bytes_and_keeps_the_value_private() {
    match backup_key(&[1; 31]) {
        Ok(_) => panic!("short backup key unexpectedly accepted"),
        Err(error) => assert_eq!(error.code, ErrorCode::InvalidInput),
    }
    let key = backup_key(&[42; 32]).unwrap();
    assert!(
        key == backup_key(&[42; 32]).unwrap(),
        "backup key round-trip differs"
    );
    assert!(
        key != backup_key(&[43; 32]).unwrap(),
        "distinct backup key compares equal"
    );
    assert!(backup_key(&[1; 33]).is_ok());
    assert!(!format!("{key:?}").contains("42"));
}

#[test]
fn restore_secret_key_requires_exactly_32_bytes() {
    for length in [0, 31, 33] {
        match restore_secret_key(&vec![42; length]) {
            Ok(_) => panic!("short secret key unexpectedly accepted"),
            Err(error) => {
                assert_eq!(error.code, ErrorCode::InvalidInput);
                assert!(!format!("{error:?}").contains("42"));
            }
        }
    }
    let key = restore_secret_key(&[42; 32]).unwrap();
    assert!(
        key == restore_secret_key(&[42; 32]).unwrap(),
        "secret key round-trip differs"
    );
    assert!(
        key != restore_secret_key(&[43; 32]).unwrap(),
        "distinct secret key compares equal"
    );
    assert!(!format!("{key:?}").contains("42"));
}

#[cfg(unix)]
#[test]
fn keygen_writes_private_random_key_without_replacing_existing_file() {
    use std::os::unix::fs::PermissionsExt;
    use wefton_storage::st_backup::{
        backup_keygen, min_key_bytes, read_key_file, secret_key_bytes,
    };

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("backup.key");
    let created = backup_keygen(&path).unwrap();
    assert_eq!(created, path);
    let bytes = read_key_file(&created).unwrap();
    assert_eq!(bytes.len(), min_key_bytes());
    assert_eq!(secret_key_bytes(), 32);
    assert_eq!(
        std::fs::metadata(&created).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(backup_keygen(&path).unwrap_err().code, ErrorCode::IoError);
    assert!(
        read_key_file(&created).unwrap() == bytes,
        "reread key bytes differ"
    );
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn key_read_refuses_symlinks_and_hard_links() {
    use std::os::unix::fs::symlink;
    use wefton_storage::st_backup::read_key_file;

    let directory = tempfile::tempdir().unwrap();
    let key = directory.path().join("key");
    let alias = directory.path().join("alias");
    std::fs::write(&key, [7; 32]).unwrap();
    symlink(&key, &alias).unwrap();
    assert!(read_key_file(&alias).is_err());
    std::fs::remove_file(&alias).unwrap();
    std::fs::hard_link(&key, &alias).unwrap();
    match read_key_file(&key) {
        Ok(_) => panic!("key read unexpectedly succeeded"),
        Err(error) => assert_eq!(error.code, ErrorCode::Forbidden),
    }
}

#[cfg(unix)]
#[test]
fn key_read_refuses_oversize_files() {
    use wefton_storage::st_backup::read_key_file;

    let directory = tempfile::tempdir().unwrap();
    let key = directory.path().join("key");
    std::fs::write(&key, vec![7_u8; 1_048_577]).unwrap();
    assert!(
        read_key_file(&key).is_err(),
        "an oversize key file must be refused without loading it whole"
    );
}

#[cfg(windows)]
#[test]
fn key_read_refuses_oversize_files() {
    use wefton_storage::st_backup::read_key_file;

    let directory = tempfile::tempdir().unwrap();
    let key = directory.path().join("key");
    std::fs::write(&key, vec![7_u8; 1_048_577]).unwrap();
    assert!(
        read_key_file(&key).is_err(),
        "an oversize key file must be refused without loading it whole"
    );
}

#[cfg(windows)]
#[test]
fn keygen_creates_owner_only_key_with_protected_dacl() {
    use wefton_storage::st_backup::{backup_keygen, read_key_file};

    let directory = tempfile::tempdir().unwrap();

    let grant = std::process::Command::new("icacls")
        .arg(directory.path())
        .arg("/grant")
        .arg("*S-1-1-0:(OI)(CI)R")
        .output()
        .expect("icacls grant");
    assert!(
        grant.status.success(),
        "{}",
        String::from_utf8_lossy(&grant.stderr)
    );
    let path = directory.path().join("backup.key");
    let created = backup_keygen(&path).unwrap();
    let bytes = read_key_file(&created).unwrap();
    assert_eq!(bytes.len(), 32);
    assert_owner_only_protected_dacl(&created);
    assert!(
        read_key_file(&path).unwrap() == bytes,
        "reread key bytes differ"
    );
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[cfg(windows)]
#[test]
fn keygen_refuses_to_replace_existing_key() {
    use wefton_storage::st_backup::{backup_keygen, read_key_file};

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("backup.key");
    let created = backup_keygen(&path).unwrap();
    let bytes = read_key_file(&created).unwrap();
    assert_eq!(bytes.len(), 32);
    assert_eq!(backup_keygen(&path).unwrap_err().code, ErrorCode::IoError);
    assert!(
        read_key_file(&created).unwrap() == bytes,
        "reread key bytes differ"
    );
    assert!(
        std::fs::read(&created).unwrap() == bytes,
        "raw key read differs"
    );
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[cfg(windows)]
#[test]
fn key_read_refuses_symlinks_and_hard_links() {
    use wefton_storage::st_backup::read_key_file;

    let directory = tempfile::tempdir().unwrap();
    let key = directory.path().join("key");
    let alias = directory.path().join("alias");
    std::fs::write(&key, [7; 32]).unwrap();
    if std::os::windows::fs::symlink_file(&key, &alias).is_ok() {
        match read_key_file(&alias) {
            Ok(_) => panic!("key read unexpectedly succeeded"),
            Err(error) => assert_eq!(error.code, ErrorCode::Forbidden),
        }
        std::fs::remove_file(&alias).unwrap();
    } else {
        let target = directory.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let junction = directory.path().join("junction");
        let output = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&target)
            .output()
            .expect("mklink");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        match read_key_file(&junction) {
            Ok(_) => panic!("key read unexpectedly succeeded"),
            Err(error) => assert_eq!(error.code, ErrorCode::Forbidden),
        }
        std::fs::remove_dir(&junction).unwrap();
    }
    std::fs::hard_link(&key, &alias).unwrap();
    match read_key_file(&key) {
        Ok(_) => panic!("key read unexpectedly succeeded"),
        Err(error) => assert_eq!(error.code, ErrorCode::Forbidden),
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn current_user_sid() -> Vec<u8> {
    use windows::Win32::Security::{GetTokenInformation, TOKEN_USER, TokenUser};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::Win32::{Foundation::HANDLE, Security::TOKEN_QUERY};

    unsafe {
        let mut token = HANDLE(std::ptr::null_mut());
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).expect("open token");
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed as *mut u32);
        assert!(needed > 0 && needed <= 4096);
        let mut buffer = vec![0u8; needed as usize];
        GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr() as *mut std::ffi::c_void),
            needed,
            &mut needed as *mut u32,
        )
        .expect("token user");
        let user = &*(buffer.as_ptr() as *const TOKEN_USER);
        let length = windows::Win32::Security::GetLengthSid(user.User.Sid) as usize;
        assert!(length > 0 && length <= buffer.len());
        let mut sid = vec![0u8; length];
        std::ptr::copy_nonoverlapping(user.User.Sid.0 as *const u8, sid.as_mut_ptr(), length);
        windows::Win32::Foundation::CloseHandle(token).expect("close token");
        sid
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn assert_owner_only_protected_dacl(path: &std::path::Path) {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{ERROR_SUCCESS, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACL, DACL_SECURITY_INFORMATION, GetAce, INHERITED_ACE,
        PSECURITY_DESCRIPTOR, SE_DACL_PROTECTED, SECURITY_DESCRIPTOR,
    };
    use windows::core::PCWSTR;

    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0x0;

    const FILE_ALL_ACCESS: u32 = 0x1F01FF;

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
    let status = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut dacl as *mut *mut ACL),
            None,
            &mut descriptor as *mut PSECURITY_DESCRIPTOR,
        )
    };
    assert_eq!(status, ERROR_SUCCESS);
    assert!(!dacl.is_null());
    let sd = unsafe { &*(descriptor.0 as *const SECURITY_DESCRIPTOR) };
    assert_eq!(
        sd.Control & SE_DACL_PROTECTED,
        SE_DACL_PROTECTED,
        "DACL must be protected"
    );
    assert_eq!(unsafe { (*dacl).AceCount }, 1, "exactly one ACE expected");
    let mut ace: *mut std::ffi::c_void = std::ptr::null_mut();
    unsafe { GetAce(dacl, 0, &mut ace as *mut *mut std::ffi::c_void).expect("GetAce") };
    let allowed = unsafe { &*(ace as *const ACCESS_ALLOWED_ACE) };
    assert_eq!(
        allowed.Header.AceType, ACCESS_ALLOWED_ACE_TYPE,
        "allow ACE expected"
    );
    assert_eq!(
        u32::from(allowed.Header.AceFlags) & INHERITED_ACE.0,
        0,
        "no inherited ACE"
    );
    assert_eq!(allowed.Mask, FILE_ALL_ACCESS, "full control expected");
    let expected = current_user_sid();
    let actual = unsafe {
        std::slice::from_raw_parts(&allowed.SidStart as *const u32 as *const u8, expected.len())
    };
    assert_eq!(
        actual,
        expected.as_slice(),
        "ACE must name the current user"
    );
    unsafe { LocalFree(Some(HLOCAL(descriptor.0))) };
}
