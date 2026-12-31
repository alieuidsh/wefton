//! ACCEPTANCE:
use wefton_host_state::fs_boundary::host_filesystem_adapter;
use wefton_state_ports::filesystem::FilesystemPort;

fn fresh_file(dir: &std::path::Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn winfix_misc_login_file_metadata_verifies_owner_only_regular_file() {
    let dir = tempfile::tempdir().unwrap();
    let adapter = host_filesystem_adapter(dir.path()).expect("host adapter");
    let path = fresh_file(dir.path(), "auth.json", b"fixture");
    #[cfg(windows)]
    windows::make_private(&path);
    let metadata = adapter
        .credential_file_metadata(&path)
        .expect("login file metadata");
    assert!(metadata.size > 0);
    assert_eq!(metadata.mode & 0o170000, 0o100000);
    assert_eq!(metadata.owner_uid, metadata.effective_uid);
    #[cfg(windows)]
    assert_eq!(
        metadata.mode, 0o100600,
        "the Windows adapter reports a synthetic owner-only mode"
    );
}

#[test]
fn winfix_misc_login_file_metadata_refuses_non_files() {
    let dir = tempfile::tempdir().unwrap();
    let adapter = host_filesystem_adapter(dir.path()).expect("host adapter");
    assert!(
        adapter
            .credential_file_metadata(&dir.path().join("missing"))
            .is_err()
    );
    let folder = dir.path().join("folder");
    std::fs::create_dir(&folder).unwrap();
    let _refusal = adapter.credential_file_metadata(&folder).unwrap_err();
    #[cfg(any(target_os = "linux", windows))]
    assert_eq!(
        _refusal.code,
        wefton_foundation::core_error::ErrorCode::Forbidden
    );
    #[cfg(unix)]
    {
        let target = fresh_file(dir.path(), "auth.json", b"secret");
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(adapter.credential_file_metadata(&link).is_err());
    }
}

#[cfg(windows)]
mod windows {
    use super::{fresh_file, host_filesystem_adapter};
    use std::path::Path;
    use std::process::Command;
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    use wefton_state_ports::filesystem::FilesystemPort;

    fn icacls(path: &Path, verb: &str, argument: &str) {
        let output = Command::new("icacls")
            .arg(path)
            .args([verb, argument])
            .output()
            .expect("run icacls");
        assert!(
            output.status.success(),
            "icacls {verb} failed with {}",
            output.status
        );
    }

    pub(super) fn make_private(path: &Path) {
        let output = Command::new("whoami")
            .args(["/user", "/fo", "csv", "/nh"])
            .output()
            .expect("read current SID");
        assert!(output.status.success());
        let line = String::from_utf8_lossy(&output.stdout);
        let sid = line.trim().rsplit_once(',').unwrap().1.trim_matches('"');
        assert!(sid.starts_with("S-1-"));
        icacls(path, "/setowner", &format!("*{sid}"));
        let output = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$ErrorActionPreference='Stop'; $p=$env:WEFTON_TEST_ACL_PATH; \
                 $acl=Get-Acl -LiteralPath $p; \
                 $acl.SetSecurityDescriptorSddlForm($env:WEFTON_TEST_ACL_SDDL, 'Access'); \
                 Set-Acl -LiteralPath $p -AclObject $acl",
            ])
            .env("WEFTON_TEST_ACL_PATH", path)
            .env("WEFTON_TEST_ACL_SDDL", format!("D:P(A;;FA;;;{sid})"))
            .output()
            .expect("replace login fixture DACL");
        assert!(
            output.status.success(),
            "setting the fixture DACL failed with {}",
            output.status
        );
    }

    fn assert_refused(root: &Path, path: &Path, reason: &str) {
        let adapter = host_filesystem_adapter(root).expect("host adapter");
        let error = adapter.credential_file_metadata(path).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(reason.into()))
        );
    }

    #[test]
    fn winfix_misc_login_file_refuses_another_owner() {
        let root = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let path = root.join(r"System32\drivers\etc\hosts");
        assert_refused(&root, &path, "login_file_owner_mismatch");
    }

    #[test]
    fn winfix_misc_login_file_refuses_other_group_access() {
        for rights in ["RD", "WD"] {
            let dir = tempfile::tempdir().unwrap();
            let path = fresh_file(dir.path(), "auth.json", b"fixture");
            make_private(&path);
            icacls(&path, "/grant:r", &format!("*S-1-1-0:({rights})"));
            assert_refused(dir.path(), &path, "login_file_not_private");
        }
    }

    #[test]
    fn winfix_misc_login_file_refuses_symlink() {
        let public = std::path::PathBuf::from(std::env::var_os("PUBLIC").unwrap());
        let profiles = public.parent().unwrap();
        let link = profiles.join("All Users");
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_refused(profiles, &link.join("auth.json"), "EUNSAFE");
    }

    #[test]
    fn winfix_misc_login_file_refuses_junction_ancestor() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::create_dir(&target).unwrap();
        make_private(&fresh_file(&target, "auth.json", b"fixture"));
        let junction = dir.path().join("junction");
        let status = Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&target)
            .output()
            .expect("create junction");
        assert!(status.status.success());
        assert_refused(dir.path(), &junction.join("auth.json"), "EUNSAFE");
    }
}
