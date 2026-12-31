use wefton_storage::st_backup::{DataDirClassification, RestoreEntry, unclassified_entries};

struct Classification;

impl DataDirClassification for Classification {
    fn restore_entries(&self) -> Vec<RestoreEntry> {
        Vec::new()
    }

    fn is_transient_name(&self, name: &str) -> bool {
        name.ends_with(".tmp")
    }

    fn backup_name_allowed(&self, name: &str) -> bool {
        name == "wefton.db"
    }

    fn unclassified_names(&self, names: &[String]) -> Vec<String> {
        names
            .iter()
            .filter(|name| !self.backup_name_allowed(name))
            .cloned()
            .collect()
    }
}

#[test]
fn reports_unclassified_entries_without_reporting_transient_files() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["wefton.db", "forgotten", "work.tmp"] {
        std::fs::write(dir.path().join(name), b"fixture").unwrap();
    }
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(dir.path()).unwrap();
    assert_eq!(
        unclassified_entries(&fs, &Classification, dir.path()).unwrap(),
        ["forgotten"]
    );
}

#[test]
fn rejects_data_path_that_is_not_a_directory() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    std::fs::write(&file, b"fixture").unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(dir.path()).unwrap();
    let error = unclassified_entries(&fs, &Classification, &file).unwrap_err();
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::InvalidInput
    );
}

#[test]
fn snapshot_includes_active_and_legacy_audit_files() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("source 空 間");
    let backup = temp.path().join("backup");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&backup).unwrap();
    std::fs::write(data.join(wefton_foundation::AUDIT_LOG_FILE), b"active").unwrap();
    std::fs::write(
        data.join(wefton_foundation::LEGACY_AUDIT_LOG_FILE),
        b"legacy",
    )
    .unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(temp.path()).unwrap();
    let key = wefton_storage::st_backup::backup_key(&[7; 32]).unwrap();
    let manifest =
        wefton_storage::st_backup::create_backup(&fs, &Classification, &data, &backup, &key)
            .unwrap();
    for (name, expected) in [
        (wefton_foundation::AUDIT_LOG_FILE, b"active".as_slice()),
        (
            wefton_foundation::LEGACY_AUDIT_LOG_FILE,
            b"legacy".as_slice(),
        ),
    ] {
        assert!(manifest.files.iter().any(|entry| entry.name == name));
        assert_eq!(std::fs::read(backup.join(name)).unwrap(), expected);
    }
}

#[test]
fn snapshot_keeps_nested_files_named_like_library_databases() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("source");
    let backup = temp.path().join("backup");
    let nested = "libraries/example/notes/library.db";
    std::fs::create_dir_all(data.join("libraries/example/notes")).unwrap();
    std::fs::create_dir(&backup).unwrap();
    std::fs::write(data.join(nested), b"user file").unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(temp.path()).unwrap();
    let key = wefton_storage::st_backup::backup_key(&[7; 32]).unwrap();
    let manifest =
        wefton_storage::st_backup::create_backup(&fs, &Classification, &data, &backup, &key)
            .unwrap();
    assert!(manifest.files.iter().any(|entry| entry.name == nested));
    assert_eq!(std::fs::read(backup.join(nested)).unwrap(), b"user file");
}
