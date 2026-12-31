#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use wefton_host_state::core_synced_folders::{
    SyncedFolderFinding, resolved_folder, synced_refusal_message,
};
fn temporary_dir(label: &str) -> std::io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix(&format!("wefton-c5-{label}-"))
        .tempdir()
}
#[test]
fn resolves_existing_symlink_and_missing_tail() -> Result<(), Box<dyn std::error::Error>> {
    let dir = temporary_dir("resolution")?;
    let root = dir.path().canonicalize()?;
    let real = root.join("real");
    std::fs::create_dir(&real)?;
    crate::link_fixture::fixture_link(
        &real,
        root.join("alias"),
        wefton_host_state::fs_boundary::LinkKind::Directory,
    )
    .map_err(|error| std::io::Error::other(error.message))?;
    let expected = std::fs::canonicalize(&real)?.join("missing/child");
    assert_eq!(
        resolved_folder(&root.join("alias/missing/child")),
        Ok(expected),
    );
    assert_eq!(
        resolved_folder(Path::new(".")),
        Ok(std::fs::canonicalize(std::env::current_dir()?)?),
    );
    Ok(())
}
#[test]
fn refusal_messages_match_reference_and_fallback() {
    let finding = SyncedFolderFinding {
        folder: PathBuf::from("folder"),
        root: PathBuf::from("root"),
        tool: "Dropbox".to_string(),
    };
    let english = "folder is inside Dropbox, a syncing folder. Sync tools can change, lock or revert files while wefton runs and corrupt project, worktree or data state. Move it to a local folder outside syncing folders before using wefton.";
    let chinese = "folder 位於 Dropbox 同步資料夾內。同步工具可能在 wefton 執行時更改、鎖定或還原檔案，導致專案、工作樹或資料狀態損毀。使用 wefton 前，請先移到同步資料夾以外的本機資料夾。";
    assert_eq!(synced_refusal_message(&finding, "en"), english);
    assert_eq!(synced_refusal_message(&finding, "zh_TW.UTF-8"), chinese);
    assert_eq!(synced_refusal_message(&finding, "unknown"), english);
}
#[test]
fn guard_forwards_and_refuses() -> Result<(), Box<dyn std::error::Error>> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    use wefton_host_state::core_synced_folders::{SyncedFolderGuard, assert_local_folder};
    use wefton_state_ports::filesystem::LocalFolderGuard;
    if let Some(home) = std::env::var_os("C5_FAKE_HOME") {
        let root = PathBuf::from(home).join("Dropbox");
        let folder = root.join("repo");
        let finding = SyncedFolderFinding {
            folder: folder.clone(),
            root: root.clone(),
            tool: "Dropbox".to_string(),
        };
        let expected = Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: synced_refusal_message(&finding, "en"),
            details: [
                ("reason", "synced_folder".to_string()),
                ("folder", folder.to_string_lossy().into_owned()),
                ("root", root.to_string_lossy().into_owned()),
                ("tool", "Dropbox".to_string()),
            ]
            .into_iter()
            .map(|(key, value)| (key.to_string(), JsonValue::String(value)))
            .collect(),
        });
        assert_eq!(assert_local_folder(&folder), expected);
        assert_eq!(SyncedFolderGuard.assert_local_folder(&folder), expected);
        assert_eq!(assert_local_folder(&root.with_file_name("outside")), Ok(()));
        return Ok(());
    }
    let dir = temporary_dir("guard")?;
    let root = dir.path().canonicalize()?;
    struct ChildGuard(std::process::Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut child = ChildGuard(
        std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "u_c5_sa_folder::guard_forwards_and_refuses",
                "--nocapture",
            ])
            .env_clear()
            .env("HOME", &root)
            .env("C5_FAKE_HOME", &root)
            .env("LANG", "en")
            .spawn()?,
    );
    assert_eq!(child.0.wait()?.code(), Some(0));
    Ok(())
}
