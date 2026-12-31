use super::write_new_manifest;
use std::fs;

#[test]
fn restore_into_an_empty_folder_works_with_a_selected_project() {
    let tmp = tempfile::tempdir().unwrap();
    let backup = tmp.path().join("backup");
    let data = tmp.path().join("data");
    fs::create_dir(&backup).unwrap();
    let db = rusqlite::Connection::open(backup.join("state.sqlite")).unwrap();
    db.execute_batch("CREATE TABLE example (value TEXT);")
        .unwrap();
    drop(db);
    let key = tmp.path().join("key");
    fs::write(&key, [3u8; 32]).unwrap();
    write_new_manifest(&backup, &["state.sqlite"], &[3u8; 32]);
    let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["backup", "restore"])
        .arg(&backup)
        .arg("--data-dir")
        .arg(&data)
        .arg("--key-file")
        .arg(&key)
        .env("WEFTON_PROJECT", "project_0123456789abcdef0123456789abcdef")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(data.join("wefton.db").is_file());
}

#[test]
fn restore_without_a_key_file_is_a_usage_error_that_names_it() {
    let tmp = tempfile::tempdir().unwrap();
    let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["backup", "restore"])
        .arg(tmp.path())
        .arg("--data-dir")
        .arg(tmp.path().join("data"))
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{error}");
    assert!(error.contains("--key-file"), "{error}");
}

#[test]
fn restore_key_flags_do_not_swallow_the_next_option() {
    let tmp = tempfile::tempdir().unwrap();
    let backup = tmp.path().join("backup");
    fs::create_dir(&backup).unwrap();
    let data = tmp.path().join("data");
    let key = tmp.path().join("key");
    fs::write(&key, [3u8; 32]).unwrap();
    for flag in ["--key-file", "--secret-key-file"] {
        let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        command
            .args(["backup", "restore"])
            .arg(&backup)
            .arg("--data-dir")
            .arg(&data);
        if flag == "--secret-key-file" {
            command.arg("--key-file").arg(&key);
        }
        let output = command.arg(flag).arg("--replace-audit").output().unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{flag}: {error}");
        assert!(error.contains("usage: backup restore"), "{flag}: {error}");
    }
}
