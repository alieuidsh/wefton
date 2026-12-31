//! Snapshot entry-name validation for verify, create, and restore.
use super::*;

#[test]
fn int_f_storage_39_cli_verify_snapshot_accepted_forms() {
    let (_root, base) = fixture_base("accepted");
    let backup = base.join("backup");
    let key = base.join("backup.key");
    std::fs::create_dir(&backup).unwrap();
    write_key(&key);
    write_signed_backup(&backup, &valid_backup_entries());
    let context = context_for(base.join("data"));
    let (out, verified) = run_verify(&context, &backup, &key, None);
    assert!(
        verified.is_ok(),
        "every accepted payload form must verify: {:?} {}",
        verified.as_ref().err(),
        String::from_utf8_lossy(&out)
    );
    let verdict: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(verdict["ok"], true);
    assert_eq!(verdict["problems"].as_array().unwrap().len(), 0);
}

fn malformed_backup_fixture(
    tag: &str,
    bad_name: &str,
) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf, GlobalContext) {
    let (root, base) = fixture_base(tag);
    let backup = base.join("backup");
    let key = base.join("backup.key");
    std::fs::create_dir(&backup).unwrap();
    write_key(&key);
    let owned: Vec<(String, Vec<u8>)> = vec![
        ("state.sqlite".to_string(), b"sqlite-state".to_vec()),
        (bad_name.to_string(), b"payload".to_vec()),
    ];
    for (name, bytes) in &owned {
        if Path::new(name).is_absolute()
            || name.contains("..")
            || name.contains('\\')
            || name.is_empty()
            || name.split('/').any(|part| part.is_empty() || part == ".")
        {
            continue;
        }
        let path = backup.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, bytes).unwrap();
    }
    let manifest = sign_entries(
        &owned
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.clone()))
            .collect::<Vec<_>>(),
    );
    std::fs::write(
        backup.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    let sentinel = base.join("outside-sentinel");
    std::fs::write(&sentinel, b"untouched").unwrap();
    let context = context_for(base.join("data"));
    (root, base, backup, key, context)
}

fn assert_entry_malformed(tag: &str, bad_name: &str) {
    let (_root, base, backup, key, context) = malformed_backup_fixture(tag, bad_name);
    let (out, verified) = run_verify(&context, &backup, &key, None);
    assert!(
        verified.is_err(),
        "{bad_name} must be refused with INTEGRITY_FAILURE"
    );
    assert_eq!(verified.unwrap_err().code, ErrorCode::IntegrityFailure);
    let verdict: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(verdict["ok"], false);
    assert!(
        verdict["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|problem| {
                problem
                    .as_str()
                    .is_some_and(|text| text.starts_with("manifest entry 1 malformed"))
            }),
        "{bad_name} must report ManifestEntryMalformed, got {}",
        String::from_utf8_lossy(&out)
    );
    assert_eq!(
        std::fs::read(base.join("outside-sentinel")).unwrap(),
        b"untouched",
        "no outside bytes may be accessed or changed"
    );
}

#[test]
fn int_f_storage_39_cli_verify_snapshot_rejects_arbitrary_sqlite() {
    let (_root, base) = fixture_base("arbitrary-sqlite");
    let backup = base.join("backup");
    let key = base.join("backup.key");
    std::fs::create_dir(&backup).unwrap();
    write_key(&key);
    let owned: Vec<(String, Vec<u8>)> = vec![
        ("state.sqlite".to_string(), b"sqlite-state".to_vec()),
        ("evil.sqlite".to_string(), b"payload".to_vec()),
        ("project-badid.sqlite".to_string(), b"payload".to_vec()),
    ];
    for (name, bytes) in &owned {
        std::fs::write(backup.join(name), bytes).unwrap();
    }
    let manifest = sign_entries(
        &owned
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.clone()))
            .collect::<Vec<_>>(),
    );
    std::fs::write(
        backup.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    let sentinel = base.join("outside-sentinel");
    std::fs::write(&sentinel, b"untouched").unwrap();
    let context = context_for(base.join("data"));
    let (out, verified) = run_verify(&context, &backup, &key, None);
    assert!(
        verified.is_err(),
        "arbitrary SQLite names must be refused with INTEGRITY_FAILURE"
    );
    assert_eq!(verified.unwrap_err().code, ErrorCode::IntegrityFailure);
    let verdict: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(verdict["ok"], false);
    for index in [1, 2] {
        let expected = format!("manifest entry {index} malformed");
        assert!(
            verdict["problems"]
                .as_array()
                .unwrap()
                .iter()
                .any(|problem| {
                    problem
                        .as_str()
                        .is_some_and(|text| text.starts_with(&expected))
                }),
            "arbitrary SQLite names must report {expected}, got {}",
            String::from_utf8_lossy(&out)
        );
    }
    assert_eq!(
        std::fs::read(&sentinel).unwrap(),
        b"untouched",
        "no outside bytes may be accessed or changed"
    );
}

#[test]
fn int_f_storage_39_cli_verify_snapshot_rejects_arbitrary_segment_basename() {
    let (_root, base) = fixture_base("arbitrary-segment");
    let backup = base.join("backup");
    let key = base.join("backup.key");
    std::fs::create_dir(&backup).unwrap();
    write_key(&key);
    let owned: Vec<(String, Vec<u8>)> = vec![
        ("state.sqlite".to_string(), b"sqlite-state".to_vec()),
        ("audit-segments/evil.log".to_string(), b"payload".to_vec()),
        (
            "audit-segments/audit-x-y.log".to_string(),
            b"payload".to_vec(),
        ),
        (
            "audit-segments/audit-1-2.txt".to_string(),
            b"payload".to_vec(),
        ),
    ];
    for (name, bytes) in &owned {
        let path = backup.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, bytes).unwrap();
    }
    let manifest = sign_entries(
        &owned
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.clone()))
            .collect::<Vec<_>>(),
    );
    std::fs::write(
        backup.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    let sentinel = base.join("outside-sentinel");
    std::fs::write(&sentinel, b"untouched").unwrap();
    let context = context_for(base.join("data"));
    let (out, verified) = run_verify(&context, &backup, &key, None);
    assert!(
        verified.is_err(),
        "arbitrary segment basenames must be refused with INTEGRITY_FAILURE"
    );
    assert_eq!(verified.unwrap_err().code, ErrorCode::IntegrityFailure);
    let verdict: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(verdict["ok"], false);
    for index in [1, 2, 3] {
        let expected = format!("manifest entry {index} malformed");
        assert!(
            verdict["problems"]
                .as_array()
                .unwrap()
                .iter()
                .any(|problem| {
                    problem
                        .as_str()
                        .is_some_and(|text| text.starts_with(&expected))
                }),
            "arbitrary segment basenames must report {expected}, got {}",
            String::from_utf8_lossy(&out)
        );
    }
    assert_eq!(
        std::fs::read(&sentinel).unwrap(),
        b"untouched",
        "no outside bytes may be accessed or changed"
    );
}

#[test]
fn int_f_storage_39_cli_verify_snapshot_rejects_absolute_path() {
    assert_entry_malformed("absolute-path", "/state.sqlite");
}

#[test]
fn int_f_storage_39_cli_verify_snapshot_rejects_backslash() {
    assert_entry_malformed("backslash-path", "audit-segments\\audit-1-2.log");
}

#[test]
fn int_f_storage_39_cli_verify_snapshot_rejects_dot_components() {
    assert_entry_malformed("dot-components", "audit-segments/../audit-1-2.log");
}

#[test]
fn win_storage39_abspath_fixture_preserves_payload_and_cli_refusal() {
    for (index, bad_name) in [
        "./state.sqlite",
        "/state.sqlite",
        "audit-segments\\audit-1-2.log",
        "audit-segments/../audit-1-2.log",
        "",
    ]
    .iter()
    .enumerate()
    {
        let (_root, base, backup, key, context) =
            malformed_backup_fixture(&format!("abspath-{index}"), bad_name);
        println!("fixture base: {}", base.display());
        let manifest_bytes = std::fs::read(backup.join("manifest.json")).unwrap();
        let manifest: serde_json::Value = serde_json::from_slice(&manifest_bytes).unwrap();
        assert_eq!(manifest["files"][1]["name"], *bad_name);
        let argv = vec![
            "backup".to_string(),
            "verify".to_string(),
            backup.display().to_string(),
            "--key-file".to_string(),
            key.display().to_string(),
        ];
        let mut out = Vec::new();
        let result = run(&argv, &context, &mut out);
        assert!(
            result.is_err(),
            "{bad_name} must be refused with INTEGRITY_FAILURE"
        );
        assert_eq!(result.unwrap_err().code, ErrorCode::IntegrityFailure);
        let verdict: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(verdict["ok"], false);
        assert!(
            verdict["problems"]
                .as_array()
                .unwrap()
                .iter()
                .any(|problem| {
                    problem
                        .as_str()
                        .is_some_and(|text| text.starts_with("manifest entry 1 malformed"))
                }),
            "{bad_name} must report manifest entry 1 malformed, got {}",
            String::from_utf8_lossy(&out)
        );
        assert!(
            !verdict["problems"]
                .as_array()
                .unwrap()
                .iter()
                .any(|problem| {
                    problem
                        .as_str()
                        .is_some_and(|text| text.contains("manifest hmac mismatch"))
                }),
            "{bad_name} must not report hmac mismatch, got {}",
            String::from_utf8_lossy(&out)
        );
        assert_eq!(
            std::fs::read(backup.join("state.sqlite")).unwrap(),
            b"sqlite-state",
            "{bad_name} must not overwrite backup/state.sqlite"
        );
    }
}

#[test]
fn int_f_storage_39_cli_verify_snapshot_rejects_transient_names() {
    for owner in [
        "state.sqlite",
        "project-project_00000000000000000000000000000001.sqlite",
        "audit-segments/audit-1-2.log",
        "audit-segments/audit-3-4.jsonl",
    ] {
        for suffix in ["-wal", "-shm", ".lock", ".tmp", ".restore-aside-123"] {
            assert_entry_malformed("transient-name", &format!("{owner}{suffix}"));
        }
    }
    assert_entry_malformed("transient-unknown-owner", "notes-wal");
}

#[test]
fn int_f_storage_39_cli_verify_snapshot_rejects_secret_key() {
    assert_entry_malformed("secret-key", "secret.key");
}

#[test]
fn int_f_storage_39_cli_verify_snapshot_rejects_unknown_names() {
    assert_entry_malformed("unknown-name", "notes.json");
}

#[test]
fn int_f_storage_39_cli_verify_snapshot_creator_refuses_invalid_segment() {
    let (_root, base) = fixture_base("creator-segment");
    let data = base.join("data");
    let backup = base.join("backup");
    let key = base.join("backup.key");
    for dir in [&data, &backup] {
        std::fs::create_dir(dir).unwrap();
    }
    write_key(&key);
    seed_root_db(&data, "creator-kept");
    std::fs::create_dir(data.join("audit-segments")).unwrap();
    std::fs::write(data.join("audit-segments").join("evil.log"), b"sealed").unwrap();
    let context = context_for(data.clone());
    let (_, created) = run_create(&context, &data, &backup, &key);
    assert!(
        created.is_err(),
        "creator must refuse an invalid sealed basename before publication"
    );
    assert!(!backup.join("manifest.json").exists());
}

#[test]
fn int_f_storage_39_cli_verify_snapshot_restore_refuses_invalid_segment() {
    let (_root, base) = fixture_base("restore-segment");
    let backup = base.join("backup");
    let dest = base.join("dest");
    let key = base.join("backup.key");
    for dir in [&backup, &dest] {
        std::fs::create_dir(dir).unwrap();
    }
    write_key(&key);
    write_signed_backup(
        &backup,
        &[
            ("state.sqlite", b"sqlite-state".to_vec()),
            ("audit-segments/audit-1-2.log", b"sealed".to_vec()),
            ("audit-segments/evil.log", b"payload".to_vec()),
        ],
    );
    let context = context_for(base.join("data"));
    let (_, restored) = run_restore(&context, &backup, &dest, &key);
    assert!(
        restored.is_err(),
        "restore must refuse a signed invalid segment basename"
    );
    assert!(!dest.join("audit-segments").join("evil.log").exists());
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
}
