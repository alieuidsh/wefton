//! ACCEPTANCE:

use wefton_foundation::core_error::JsonValue;
use wefton_isolation_rules::mount_plan::{
    HostMaskInputs, MountAccess, external_login_dir, host_masks,
};

fn masks_for(
    homes: &[String],
    data_dir: &str,
    logins: &[String],
    host_login: Option<&str>,
) -> Vec<String> {
    host_masks(&HostMaskInputs {
        user_homes: homes,
        data_dir,
        login_dirs: logins,
        host_login_dir: host_login,
    })
    .expect("production masks build")
    .into_iter()
    .map(|mount| mount.target)
    .collect()
}

#[test]
fn windows_drive_home_masks_match_posix_shape() {
    let targets = masks_for(&["C:/Users/alice".to_string()], "/data/wefton", &[], None);
    for expected in [
        "/host/C:/Users/alice/.ssh",
        "/host/C:/Users/alice/.codex",
        "/host/C:/Users/alice/logins",
        "/host/C:/Users/alice/secret.key",
        "/host/C:/Users/alice/credentials.json",
        "/host/data/wefton",
    ] {
        assert!(
            targets.contains(&expected.to_string()),
            "drive home masks like POSIX: missing {expected}"
        );
    }
    assert!(
        targets.iter().all(|target| !target.contains("//")),
        "no doubled separator in guest targets"
    );
}

#[test]
fn windows_backslash_spellings_are_accepted() {
    let targets = masks_for(
        &[r"C:\Users\bob".to_string()],
        r"D:\wefton-data",
        &[r"F:\logins\shared".to_string()],
        Some(r"E:\sign-in\ext"),
    );
    for expected in [
        "/host/C:/Users/bob/.ssh",
        "/host/D:/wefton-data",
        "/host/F:/logins/shared",
        "/host/F:/logins/shared/auth.json",
        "/host/E:/sign-in/ext",
        "/host/E:/sign-in/ext/auth.json",
    ] {
        assert!(
            targets.contains(&expected.to_string()),
            "Windows spelling masks: missing {expected}"
        );
    }
}

#[test]
fn unsafe_windows_spellings_stay_refused() {
    for bad in [
        "C:/Users/../etc",
        r"C:\Users\..\etc",
        "C:/Users/a:bad",
        "C:/Users/a,bad",
        "C:/",
        "C:relative",
        "relative/path",
        "",
        "//",
        "//server",
        "C://",
        "//server/share/login",
        r"\\server\share\login",
        r"\\?\C:\Users\carol",
        r"\\.\C:\Users\carol",
        r"C:\Users/alice",
        r"C:/Users\alice",
        "C:/Users/.. /alice",
        "C:/Users/alice.",
        r"/home/alice\credentials",
    ] {
        let homes = vec![bad.to_string()];
        let error = host_masks(&HostMaskInputs {
            user_homes: &homes,
            data_dir: "/data",
            login_dirs: &[],
            host_login_dir: None,
        })
        .unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("host_mask_invalid".into())),
            "still refused: {bad}"
        );
    }
}

#[test]
fn access_types_match_posix_masks() {
    let mounts = host_masks(&HostMaskInputs {
        user_homes: &["C:/Users/alice".to_string()],
        data_dir: "/data",
        login_dirs: &[],
        host_login_dir: None,
    })
    .expect("production masks build");
    let dir = mounts
        .iter()
        .find(|mount| mount.target == "/host/C:/Users/alice/.ssh")
        .expect("drive mask directory exists");
    assert_eq!(dir.access, MountAccess::MaskDirectory);
    let file = mounts
        .iter()
        .find(|mount| mount.target == "/host/C:/Users/alice/secret.key")
        .expect("drive mask file exists");
    assert_eq!(file.access, MountAccess::MaskFile);
}

#[test]
fn external_login_dir_handles_windows_spellings() {
    assert_eq!(
        external_login_dir("C:\\Logins\\ext\\auth.json", "C:\\Agent\\state"),
        Some(r"C:\Logins\ext".to_string()),
        "a drive-letter sign-in file masks its parent"
    );
    assert_eq!(
        external_login_dir("C:/Agent/state/auth.json", "C:/Agent/state"),
        None,
        "the agent state's own auth.json adds no external dir"
    );
    assert_eq!(
        external_login_dir("/data/logins/ext/auth.json", "/data/agent-state/a1/codex"),
        Some("/data/logins/ext".to_string()),
        "POSIX behaviour is unchanged"
    );
    assert_eq!(
        external_login_dir("relative/auth.json", "/data/agent-state/a1/codex"),
        None,
        "a relative ref adds no external dir"
    );
    assert_eq!(
        external_login_dir("", "/data/agent-state/a1/codex"),
        None,
        "an empty ref adds no external dir"
    );
}
