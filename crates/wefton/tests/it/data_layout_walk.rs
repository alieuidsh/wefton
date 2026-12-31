//! Every name the product itself makes at the top of a used data folder has a class:
//! a name without one is a new top-level entry that was not added to the one table in
//! `wefton_foundation::data_layout`, and this test turns red for it.

use wefton_state_ports::store::{InsertRecord, StorePort};

/// Real uses, not helpers: the store through its port, the backup through the binary.
fn use_the_store(data: &std::path::Path) {
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    store
        .insert(
            "projects",
            &InsertRecord {
                id: "proj_0123456789abcdef0123456789abcdef".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    drop(store);
    let project =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data
                .join("projects")
                .join("proj_0123456789abcdef0123456789abcdef"),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 0,
        });
    project
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    drop(project);
}

#[test]
fn every_name_a_real_session_makes_has_a_class() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    use_the_store(&data);
    let key = root.path().join("backup.key");
    std::fs::write(&key, [7u8; 32]).unwrap();
    let backup = root.path().join("backup");
    std::fs::create_dir(&backup).unwrap();
    let created = crate::harness::ext::run_wefton(
        &data,
        &[
            "backup",
            "create",
            "--output",
            backup.to_str().unwrap(),
            "--key-file",
            key.to_str().unwrap(),
        ],
    );
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    // A second command, so lock files and the mark from real runs are all present.
    // Doctor runs as the suite runs it: no canary, loopback DNS, like
    // `doctor_01_acceptance`.
    let mut command = crate::harness::ext::wefton_command();
    let status = command
        .args(["doctor", "--no-canary", "--data-dir"])
        .arg(&data)
        .env("WEFTON_DOCTOR_DNS_HOST", "127.0.0.1")
        .env("WEFTON_DOCTOR_DNS_TIMEOUT_MS", "2000")
        .output()
        .unwrap();
    // Doctor's exit says whether the host checks ran clean, which a bare test lane
    // never promises; the summary on stdout proves it ran end to end.
    let summary: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(summary.get("ok").is_some());
    let mut unclassified = Vec::new();
    for entry in std::fs::read_dir(&data).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        if wefton_foundation::data_layout::class(&name)
            == wefton_foundation::data_layout::Class::User
        {
            unclassified.push(name);
        }
    }
    assert!(
        unclassified.is_empty(),
        "names without a class in the data folder table: {unclassified:?}"
    );
}
