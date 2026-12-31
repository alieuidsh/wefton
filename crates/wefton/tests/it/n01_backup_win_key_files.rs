#[test]
fn backup_create_round_trips_key_in_space_and_cjk_directory() {
    let root = tempfile::tempdir().unwrap();
    let work = root.path().join("backup key 備份");
    std::fs::create_dir(&work).unwrap();
    let data = work.join("data");
    let output = work.join("output");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&output).unwrap();
    let key = work.join("backup key.key");
    let created = wefton_storage::st_backup::backup_keygen(&key).unwrap();
    let bytes = wefton_storage::st_backup::read_key_file(&created).unwrap();
    assert_eq!(bytes.len(), 32);
    assert!(
        wefton_storage::st_backup::read_key_file(&key).unwrap() == bytes,
        "key reread differs"
    );
    let run = crate::harness::ext::wefton_command()
        .args(["backup", "create", "--data-dir"])
        .arg(&data)
        .arg("--output")
        .arg(&output)
        .arg("--key-file")
        .arg(&created)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(output.join("manifest.json")).unwrap()).unwrap();
    assert!(
        manifest["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file["name"] == "state.sqlite")
    );
}
