//! ACCEPTANCE:
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_foundation::core_error::ErrorCode;
use wefton_host_state::platform_scope::platform_scope;
use wefton_host_state::signin_store::{credential_identity_binding, host_credential_store};
use wefton_state_ports::credentials::{CredentialPort, credential_reference};

fn context(root: &std::path::Path) -> UsageLaunchContext {
    UsageLaunchContext {
        effective_os_identity: platform_scope(root).unwrap().user_identity,
        launch_context_ref: "acceptance-launch".into(),
        credential_reference: None,
        access_requirements: vec!["usage-reading".into()],
    }
}

#[test]
fn credstore_acceptance_round_trip_refresh_reopen_and_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    let binding = credential_identity_binding(dir.path(), &ctx, "acceptance").unwrap();
    let store = host_credential_store(dir.path(), vec![binding]).unwrap();
    let secret = "\x61cceptance-secret-value";
    let reference = store.save(&ctx, secret.as_bytes()).unwrap().value;
    #[cfg(windows)]
    let stored_path = dir.path().join("credentials").join("credentials.json");
    #[cfg(not(windows))]
    let stored_path = dir.path().join("credentials.json");
    let stored = std::fs::read(&stored_path).unwrap();
    assert!(!String::from_utf8_lossy(&stored).contains(secret));
    #[cfg(windows)]
    {
        use base64::Engine;
        let plaintext_base64 = base64::engine::general_purpose::STANDARD.encode(secret);
        assert!(!String::from_utf8_lossy(&stored).contains(&plaintext_base64));
    }
    let mut lease = store.acquire(&reference, &ctx).unwrap();
    lease
        .with_secret(&mut |value| {
            assert_eq!(value, secret.as_bytes());
            Ok(())
        })
        .unwrap();
    lease
        .persist_refresh_token(b"acceptance-refreshed")
        .unwrap();
    lease.close().unwrap();
    drop(store);
    let binding = credential_identity_binding(dir.path(), &ctx, "acceptance").unwrap();
    let reopened = host_credential_store(dir.path(), vec![binding]).unwrap();
    reopened
        .acquire(&reference, &ctx)
        .unwrap()
        .with_secret(&mut |value| {
            assert_eq!(value, b"acceptance-refreshed");
            Ok(())
        })
        .unwrap();
    let missing =
        credential_reference("WEFTON_SAVED_API_00000000000000000000000000000000").unwrap();
    assert_eq!(
        reopened.acquire(&missing, &ctx).err().unwrap().code,
        ErrorCode::NotFound
    );
    let mut other = ctx.clone();
    other.launch_context_ref = "other-launch".into();
    assert_eq!(
        reopened.acquire(&reference, &other).err().unwrap().code,
        ErrorCode::Forbidden
    );
    #[cfg(windows)]
    let store_dir = dir.path().join("credentials");
    #[cfg(not(windows))]
    let store_dir = dir.path().to_path_buf();
    for name in ["credentials.json", "credentials.lock"] {
        assert!(store_dir.join(name).is_file(), "{name} must exist");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for name in ["credentials.json", "credentials.lock"] {
            assert_eq!(
                std::fs::metadata(dir.path().join(name))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600,
                "{name} must be owner-only"
            );
        }
    }
    #[cfg(windows)]
    assert_owner_only(&dir.path().join("credentials").join("credentials.json"));
    #[cfg(windows)]
    assert_owner_only(&dir.path().join("credentials").join("credentials.lock"));
    #[cfg(windows)]
    assert_owner_only(&dir.path().join("credentials"));
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn assert_owner_only(path: &std::path::Path) {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{ERROR_SUCCESS, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorControl, PSECURITY_DESCRIPTOR,
        SE_DACL_PROTECTED,
    };
    use windows::core::PCWSTR;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
    // SAFETY: the returned descriptor is freed once below.
    unsafe {
        let status = GetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut dacl),
            None,
            &mut descriptor,
        );
        assert_eq!(status, ERROR_SUCCESS);
        let mut control = 0;
        let mut revision = 0;
        let control_result = GetSecurityDescriptorControl(descriptor, &mut control, &mut revision);
        let count = dacl.as_ref().map(|acl| acl.AceCount);
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        control_result.unwrap();
        assert_eq!(control & SE_DACL_PROTECTED.0, SE_DACL_PROTECTED.0);
        assert_eq!(count, Some(1));
    }
}

#[cfg(windows)]
#[test]
fn credstore_refuses_preplanted_permissive_lock() {
    let dir = tempfile::tempdir().unwrap();
    let _store = host_credential_store(dir.path(), vec![]).unwrap();
    drop(_store);
    let lock = dir.path().join("credentials").join("credentials.lock");
    std::fs::write(&lock, b"fixture").unwrap();
    let result = std::process::Command::new("icacls.exe")
        .arg(&lock)
        .args(["/grant", "*S-1-1-0:(R)"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "permissive ACL fixture setup failed"
    );
    assert_eq!(
        host_credential_store(dir.path(), vec![]).unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert_eq!(std::fs::read(lock).unwrap(), b"fixture");
}

#[cfg(windows)]
#[test]
fn credstore_refuses_junction_in_store_path() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("target")).unwrap();
    std::fs::create_dir(dir.path().join("target/store")).unwrap();
    let result = std::process::Command::new("cmd.exe")
        .args(["/C", "mklink", "/J", "junction", "target"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(result.status.success(), "junction fixture setup failed");
    let through_junction = dir.path().join("junction/store");
    assert_eq!(
        host_credential_store(&through_junction, vec![])
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert!(!dir.path().join("target/store/credentials.lock").exists());
}

#[cfg(windows)]
#[test]
fn credstore_refuses_permissive_store_directory() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("credentials")).unwrap();
    let result = std::process::Command::new("icacls.exe")
        .arg(dir.path().join("credentials"))
        .args(["/grant", "*S-1-1-0:(F)"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "permissive directory fixture setup failed"
    );
    assert_eq!(
        host_credential_store(dir.path(), vec![]).unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert!(
        !dir.path()
            .join("credentials")
            .join("credentials.lock")
            .exists()
    );
}

#[cfg(windows)]
#[test]
fn credstore_refuses_store_directory_junction() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("target")).unwrap();
    let result = std::process::Command::new("cmd.exe")
        .args(["/C", "mklink", "/J", "credentials", "target"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(result.status.success(), "junction fixture setup failed");
    assert_eq!(
        host_credential_store(dir.path(), vec![]).unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert!(!dir.path().join("target/credentials.lock").exists());
}

#[cfg(windows)]
fn make_junction(parent: &std::path::Path, name: &str, target: &std::path::Path) {
    let result = std::process::Command::new("cmd.exe")
        .args(["/C", "mklink", "/J", name])
        .arg(target)
        .current_dir(parent)
        .output()
        .unwrap();
    assert!(result.status.success(), "junction fixture setup failed");
}

#[cfg(windows)]
fn entry_names(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[cfg(windows)]
fn swap_store_directory(dir: &std::path::Path) {
    std::fs::rename(dir.join("credentials"), dir.join("credentials-pinned"))
        .expect("verified store directory must be renamable while pinned by handle");
    make_junction(dir, "credentials", &dir.join("evil-target"));
}

#[cfg(windows)]
#[test]
fn credstore_swap_ancestor_after_open_keeps_writes_in_pinned_root() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("evil-target")).unwrap();
    let ctx = context(dir.path());
    let binding = credential_identity_binding(dir.path(), &ctx, "acceptance").unwrap();
    let store = host_credential_store(dir.path(), vec![binding]).unwrap();
    swap_store_directory(dir.path());
    let reference = store.save(&ctx, b"swap-secret").unwrap().value;
    assert_eq!(
        entry_names(&dir.path().join("evil-target")),
        Vec::<String>::new()
    );
    let pinned = dir.path().join("credentials-pinned");
    assert_eq!(
        entry_names(&pinned),
        vec![
            "credentials.json".to_string(),
            "credentials.lock".to_string()
        ]
    );
    store
        .acquire(&reference, &ctx)
        .unwrap()
        .with_secret(&mut |value| {
            assert_eq!(value, b"swap-secret");
            Ok(())
        })
        .unwrap();
}

#[cfg(windows)]
#[test]
fn credstore_replace_after_ancestor_swap_targets_pinned_directory() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("evil-target")).unwrap();
    let ctx = context(dir.path());
    let binding = credential_identity_binding(dir.path(), &ctx, "acceptance").unwrap();
    let store = host_credential_store(dir.path(), vec![binding]).unwrap();
    store.save(&ctx, b"before-swap").unwrap();
    swap_store_directory(dir.path());
    let reference = store.save(&ctx, b"after-swap").unwrap().value;
    store
        .acquire(&reference, &ctx)
        .unwrap()
        .with_secret(&mut |value| {
            assert_eq!(value, b"after-swap");
            Ok(())
        })
        .unwrap();
    assert!(
        dir.path()
            .join("credentials-pinned/credentials.json")
            .is_file()
    );
    assert_eq!(
        entry_names(&dir.path().join("evil-target")),
        Vec::<String>::new()
    );
}

#[cfg(windows)]
#[test]
fn credstore_failed_write_cleanup_removes_temp_file() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    let binding = credential_identity_binding(dir.path(), &ctx, "acceptance").unwrap();
    let store = host_credential_store(dir.path(), vec![binding]).unwrap();
    let reference = store.save(&ctx, b"first-secret").unwrap().value;
    let stored = dir.path().join("credentials/credentials.json");
    let before = std::fs::read(&stored).unwrap();
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0x0000_0001 | 0x0000_0002)
        .open(&stored)
        .unwrap();
    assert!(store.save(&ctx, b"second-secret").is_err());
    drop(held);
    assert_eq!(
        entry_names(&dir.path().join("credentials")),
        vec![
            "credentials.json".to_string(),
            "credentials.lock".to_string()
        ]
    );
    assert_eq!(std::fs::read(&stored).unwrap(), before);
    store
        .acquire(&reference, &ctx)
        .unwrap()
        .with_secret(&mut |value| {
            assert_eq!(value, b"first-secret");
            Ok(())
        })
        .unwrap();
}

#[cfg(windows)]
#[test]
fn credstore_refuses_writable_ancestor() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let result = std::process::Command::new("icacls.exe")
        .arg(dir.path())
        .args(["/grant", "*S-1-1-0:(M)"])
        .output()
        .unwrap();
    assert!(result.status.success());
    assert_eq!(
        host_credential_store(&root, vec![]).unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert!(!root.join("credentials").exists());
}

#[cfg(windows)]
#[test]
fn credstore_accepts_default_volume_root() {
    let dir = tempfile::tempdir().unwrap();
    host_credential_store(dir.path(), vec![]).unwrap();
}

#[cfg(windows)]
#[test]
fn credstore_refuses_hardlinked_store_file() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = context(dir.path());
    let binding = credential_identity_binding(dir.path(), &ctx, "acceptance").unwrap();
    let store = host_credential_store(dir.path(), vec![binding]).unwrap();
    store.save(&ctx, b"hardlink-secret").unwrap();
    drop(store);
    let stored = dir.path().join("credentials").join("credentials.json");
    std::fs::hard_link(&stored, dir.path().join("credentials").join("copy.json")).unwrap();
    assert_eq!(
        host_credential_store(dir.path(), vec![]).unwrap_err().code,
        ErrorCode::Forbidden
    );
}
