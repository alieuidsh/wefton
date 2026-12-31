#![cfg(target_os = "linux")]
use wefton_host_state::core_locations::{PointerRecord, read_pointer, write_pointer};

#[test]
fn pointer_round_trip_in_isolated_config() {
    if let Some(root) = std::env::var_os("INT_HOST_STATE_POINTER_ROOT") {
        let root = std::path::PathBuf::from(root);
        let record = PointerRecord {
            data_dir: root.join("data"),
            sandbox: Some(root.join("sandbox")),
        };
        let file = write_pointer(&record).unwrap();
        assert_eq!(file, root.join("wefton/config.json"));
        assert_eq!(read_pointer().unwrap(), Some(record));
        return;
    }
    let root = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "int_f_host_state_181_pointer::pointer_round_trip_in_isolated_config",
        ])
        .env("INT_HOST_STATE_POINTER_ROOT", root.path())
        .env("XDG_CONFIG_HOME", root.path())
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn pointer_rejects_invalid_record_without_overwrite() {
    if let Some(root) = std::env::var_os("INT_HOST_STATE_POINTER_ROOT") {
        let root = std::path::PathBuf::from(root);
        let file = root.join("wefton/config.json");
        let old = PointerRecord {
            data_dir: root.join("data"),
            sandbox: None,
        };
        wefton_host_state::setup_store::write_recorded_sandbox(&file, &old).unwrap();
        let before = std::fs::read(&file).unwrap();
        let invalid = PointerRecord {
            data_dir: "relative".into(),
            sandbox: None,
        };
        assert!(write_pointer(&invalid).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), before);
        return;
    }
    let root = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "int_f_host_state_181_pointer::pointer_rejects_invalid_record_without_overwrite",
        ])
        .env("INT_HOST_STATE_POINTER_ROOT", root.path())
        .env("XDG_CONFIG_HOME", root.path())
        .status()
        .unwrap();
    assert!(status.success());
}
