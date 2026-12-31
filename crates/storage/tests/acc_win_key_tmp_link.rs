//! ACCEPTANCE:

#[cfg(unix)]
#[test]
fn keygen_creates_private_key_and_leaves_no_temp() {
    use std::os::unix::fs::PermissionsExt;
    use wefton_storage::st_backup::{backup_keygen, read_key_file};

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("backup.key");
    let created = backup_keygen(&path).unwrap();
    assert_eq!(created, path);
    assert_eq!(read_key_file(&created).unwrap().len(), 32);
    assert_eq!(
        std::fs::metadata(&created).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let names: Vec<String> = std::fs::read_dir(directory.path())
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["backup.key"], "temporary key file left behind");
}

#[cfg(unix)]
#[test]
fn keygen_refuses_existing_key_and_leaves_no_temp() {
    use wefton_foundation::core_error::ErrorCode;
    use wefton_storage::st_backup::backup_keygen;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("backup.key");
    backup_keygen(&path).unwrap();
    assert_eq!(backup_keygen(&path).unwrap_err().code, ErrorCode::IoError);
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
}
