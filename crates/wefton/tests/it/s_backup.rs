#[path = "../../src/backup_space.rs"]
mod backup_space;

use std::path::Path;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_storage::st_backup::{self, DataDirClassification, RestoreEntry};

struct Classification;
impl DataDirClassification for Classification {
    fn restore_entries(&self) -> Vec<RestoreEntry> {
        Vec::new()
    }
    fn is_transient_name(&self, _: &str) -> bool {
        false
    }
    fn backup_name_allowed(&self, name: &str) -> bool {
        name == "wefton.db"
    }
    fn unclassified_names(&self, _: &[String]) -> Vec<String> {
        Vec::new()
    }
}

fn defaults() -> JsonValue {
    wefton_policy_rules::policy_limits::retention_limits_of(&JsonValue::Object(Default::default()))
        .unwrap()
}

#[test]
fn below_floor_leaves_no_output_or_temp_and_names_exact_needed_and_free() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("資料");
    let output = root.path().join("backup");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&output).unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap();
    let key = st_backup::backup_key(&[5; 32]).unwrap();
    let mut needed_bytes = 0;
    let error = st_backup::create_backup_with_space_check(
        &fs,
        &Classification,
        &data,
        &output,
        &key,
        &mut |path, needed| {
            assert_eq!(path, output);
            needed_bytes = needed;
            backup_space::check(
                &|_| Ok((100 * 1_073_741_824, 10_000)),
                path,
                needed,
                &defaults(),
            )
            .map(|_| ())
        },
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert!(
        error
            .message
            .contains(&format!("needed {needed_bytes} bytes, free 10000 bytes"))
    );
    assert!(error.message.contains("需要"));
    assert_eq!(std::fs::read_dir(&output).unwrap().count(), 0);
}

#[test]
fn warn_writes_and_measured_plan_matches_every_output_byte() {
    const G: u64 = 1_073_741_824;
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let output = root.path().join("backup");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&output).unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root.path()).unwrap();
    let key = st_backup::backup_key(&[5; 32]).unwrap();
    let mut planned = 0;
    let mut warning = None;
    st_backup::create_backup_with_space_check(
        &fs,
        &Classification,
        &data,
        &output,
        &key,
        &mut |path, needed| {
            planned = needed;
            warning = backup_space::check(&|_| Ok((1000 * G, 15 * G)), path, needed, &defaults())?;
            Ok(())
        },
    )
    .unwrap();
    assert!(warning.unwrap().contains("disk_space_warning"));
    let actual: u64 = std::fs::read_dir(&output)
        .unwrap()
        .map(|entry| entry.unwrap().metadata().unwrap().len())
        .sum();
    assert_eq!(planned, actual);
    assert!(std::fs::read_dir(&output).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp")
    }));
}

#[test]
fn effective_limits_and_floor_equality_use_the_shared_rule() {
    const G: u64 = 1_073_741_824;
    let limits = wefton_storage::st_state_files::parse_json_text(r#"{"retention":{"disk_floor_gb":1,"disk_floor_percent":1,"disk_warn_gb":2,"disk_warn_percent":2}}"#).unwrap();
    let effective = wefton_policy_rules::policy_limits::retention_limits_of(&limits).unwrap();
    assert!(backup_space::check(&|_| Ok((100 * G, G)), Path::new("output"), 0, &effective).is_ok());
    assert!(
        backup_space::check(&|_| Ok((100 * G, G)), Path::new("output"), 1, &effective).is_err()
    );
    assert!(
        backup_space::check(&|_| Ok((100 * G, G)), Path::new("output"), 0, &defaults()).is_err()
    );
    assert!(backup_space::check(&|_| Ok((0, 0)), Path::new("output"), 0, &effective).is_err());
}

#[test]
fn installed_command_uses_selected_project_limits_and_exits_one_on_floor() {
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let output = root.path().join("backup");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&output).unwrap();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.clone(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    let policy = wefton_storage::st_state_files::parse_json_text(r#"{"limits":{"retention":{"disk_floor_gb":1000000000000,"disk_warn_gb":2000000000000,"disk_floor_percent":99.9999,"disk_warn_percent":99.99999}}}"#).unwrap();
    let project = "project_00000000000000000000000000000001";
    store
        .insert(
            "projects",
            &InsertRecord {
                id: project.into(),
                fields: [("policy".into(), policy)].into(),
            },
        )
        .unwrap();
    let key = root.path().join("key");
    wefton_storage::st_backup::backup_keygen(&key).unwrap();
    let result = crate::harness::ext::wefton_command()
        .env("WEFTON_PROJECT_ID", project)
        .args(["backup", "create", "--data-dir"])
        .arg(&data)
        .arg("--output")
        .arg(&output)
        .arg("--key-file")
        .arg(&key)
        .output()
        .unwrap();
    assert_eq!(
        result.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(
        error.contains("needed") && error.contains("free") && error.contains("需要"),
        "{error}"
    );
    assert_eq!(std::fs::read_dir(&output).unwrap().count(), 0);
}
