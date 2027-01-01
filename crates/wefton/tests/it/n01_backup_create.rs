use sha2::{Digest, Sha256};

#[test]
fn backup_create_snapshots_database_and_hashes_files() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let backup = root.path().join("backup's");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&backup).unwrap();
    let connection = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
    connection.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE items(value TEXT); INSERT INTO items VALUES ('kept');").unwrap();
    let key = data.join("backup.key");
    wefton_storage::st_backup::backup_keygen(&key).unwrap();
    let output = crate::harness::ext::wefton_command()
        .args(["backup", "create", "--data-dir"])
        .arg(&data)
        .arg("--output")
        .arg(&backup)
        .arg("--key-file")
        .arg(&key)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let snapshot = rusqlite::Connection::open(backup.join("state.sqlite")).unwrap();
    let row: String = snapshot
        .query_row("SELECT value FROM items", [], |row| row.get(0))
        .unwrap();
    assert_eq!(row, "kept");
    assert!(
        !backup.join("backup.key").exists(),
        "the integrity key must never go into the backup"
    );
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(backup.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest.as_object().unwrap().len(), 10);
    // The key file stays out of the backup and is named in the
    // manifest's left-out list instead of silently missing.
    assert_eq!(
        manifest["skipped"],
        serde_json::json!([{ "name": "backup.key", "reason": "yours" }])
    );
    assert_eq!(manifest["skippedOverflow"], serde_json::json!(0));
    assert_eq!(manifest["format"], serde_json::json!(1));
    assert!(manifest["weftonVersion"].is_string());
    assert!(manifest["storeFormat"].is_number());
    assert!(manifest["auditCut"].is_object());
    let key_bytes = std::fs::read(&key).unwrap();
    let plain_hash = Sha256::digest(&key_bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let expected_fingerprint = wefton_storage::st_backup::backup_key_fingerprint(
        &wefton_storage::st_backup::backup_key(&key_bytes).unwrap(),
    );
    let recorded = manifest["keyFingerprint"].as_str().unwrap();
    assert_eq!(recorded, expected_fingerprint);
    assert_ne!(
        recorded, plain_hash,
        "the fingerprint must not be a plain hash of the key"
    );
    for file in manifest["files"].as_array().unwrap() {
        let bytes = std::fs::read(backup.join(file["name"].as_str().unwrap())).unwrap();
        let digest = Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        assert!(
            file["sha256"].as_str().unwrap() == digest.as_str(),
            "backup file hash mismatch"
        );
        assert_eq!(file["bytes"].as_u64().unwrap(), bytes.len() as u64);
    }
    assert_eq!(manifest["files"].as_array().unwrap().len(), 1);
    let size: u64 = manifest["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["bytes"].as_u64().unwrap())
        .sum();
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .ends_with(&format!(
                "created backup: {} (1 files, {size} bytes)\n",
                backup.display()
            ))
    );
}

#[test]
fn backup_create_refuses_nonempty_destination_without_overwriting() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let backup = root.path().join("backup");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&backup).unwrap();
    let db = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
    db.execute_batch("CREATE TABLE items(value TEXT)").unwrap();
    let key = data.join("backup.key");
    wefton_storage::st_backup::backup_keygen(&key).unwrap();
    std::fs::write(backup.join("existing"), b"unchanged").unwrap();
    let output = crate::harness::ext::wefton_command()
        .args(["backup", "create", "--data-dir"])
        .arg(&data)
        .arg("--output")
        .arg(&backup)
        .arg("--key-file")
        .arg(&key)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(
        std::fs::read(backup.join("existing")).unwrap(),
        b"unchanged"
    );
    assert_eq!(std::fs::read_dir(&backup).unwrap().count(), 1);
}

#[test]
fn backup_create_fresh_data_directory() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let backup = root.path().join("backup");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&backup).unwrap();
    let key = root.path().join("key");
    wefton_storage::st_backup::backup_keygen(&key).unwrap();
    let output = crate::harness::ext::wefton_command()
        .args(["backup", "create", "--data-dir"])
        .arg(&data)
        .arg("--output")
        .arg(&backup)
        .arg("--key-file")
        .arg(&key)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(backup.join("manifest.json")).unwrap()).unwrap();
    assert!(
        manifest["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file["name"] == "state.sqlite")
    );
    let db = rusqlite::Connection::open(backup.join("state.sqlite")).unwrap();
    let count: i64 = db
        .query_row("SELECT count(*) FROM records", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn post_run_backup_restores_project_owner_rows() {
    use std::{fs, time::Duration};
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store};

    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let backup = root.path().join("backup");
    let restored = root.path().join("restored");
    let rejected = root.path().join("rejected");
    for directory in [&data, &backup, &restored, &rejected] {
        fs::create_dir(directory).unwrap();
    }

    let open = |dir| {
        open_file_store(FileStoreOptions {
            dir,
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        })
    };
    let project_id = "project_00000000000000000000000000000001";
    let project_path = std::path::Path::new("projects").join(project_id);
    let global = open(data.clone());
    global
        .insert(
            "projects",
            &InsertRecord {
                id: project_id.into(),
                fields: [
                    ("name".into(), JsonValue::String("backup fixture".into())),
                    (
                        "createdAt".into(),
                        JsonValue::String("2026-11-18T00:00:00.000Z".into()),
                    ),
                    ("policy".into(), JsonValue::Object(Default::default())),
                ]
                .into(),
            },
        )
        .unwrap();
    let project = open(data.join(&project_path));
    let collections = ["tasks", "reply-settlements", "messages"];
    for collection in collections {
        project
            .insert(
                collection,
                &InsertRecord {
                    id: "owner-row".into(),
                    fields: [("state".into(), JsonValue::String(collection.into()))].into(),
                },
            )
            .unwrap();
    }

    let key = data.join("backup.key");
    wefton_storage::st_backup::backup_keygen(&key).unwrap();
    let create = crate::harness::ext::wefton_command()
        .args(["backup", "create", "--data-dir"])
        .arg(&data)
        .arg("--output")
        .arg(&backup)
        .arg("--key-file")
        .arg(&key)
        .output()
        .unwrap();
    assert!(
        create.status.success(),
        "{}",
        String::from_utf8_lossy(&create.stderr)
    );
    let restore = |target: &std::path::Path| {
        crate::harness::ext::wefton_command()
            .args(["backup", "restore"])
            .arg(&backup)
            .arg("--key-file")
            .arg(&key)
            .arg("--data-dir")
            .arg(target)
            .output()
            .unwrap()
    };
    let outcome = restore(&restored);
    assert!(
        outcome.status.success(),
        "{}",
        String::from_utf8_lossy(&outcome.stderr)
    );
    let restored_project = open(restored.join(&project_path));
    for collection in collections {
        let before = project.get(collection, "owner-row").unwrap().unwrap();
        let after = restored_project
            .get(collection, "owner-row")
            .unwrap()
            .unwrap();
        assert_eq!(after.id, before.id);
        assert_eq!(after.version, before.version);
        assert_eq!(after.fields, before.fields);
    }
    assert!(restored.join(&project_path).join("locks").is_dir());
    #[cfg(target_os = "linux")]
    {
        std::fs::write(restored.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
        let status = crate::harness::ext::wefton_command()
            .args(["status", "--data-dir"])
            .arg(&restored)
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        assert!(String::from_utf8_lossy(&status.stdout).contains(project_id));
    }

    let project_snapshot = backup.join(format!("project-{project_id}.sqlite"));
    fs::write(project_snapshot, b"bad snapshot").unwrap();
    let outcome = restore(&rejected);
    assert!(!outcome.status.success());
    assert!(String::from_utf8_lossy(&outcome.stderr).contains("backup hash mismatch"));
    assert_eq!(fs::read_dir(&rejected).unwrap().count(), 0);
}

struct BackupCase {
    root: tempfile::TempDir,
    data: std::path::PathBuf,
    backup: std::path::PathBuf,
}

impl BackupCase {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let backup = root.path().join("copy = 1");
        std::fs::create_dir(&data).unwrap();
        std::fs::write(root.path().join("fixture"), [9u8; 32]).unwrap();
        Self { root, data, backup }
    }

    fn command(&self, verb: &str) -> std::process::Command {
        let mut command = crate::harness::ext::wefton_command();
        command.args(["backup", verb]);
        if verb == "create" {
            command.arg("--data-dir").arg(&self.data).arg("--output");
        }
        command
            .arg(&self.backup)
            .arg("--key-file")
            .arg(self.root.path().join("fixture"));
        command
    }

    fn succeed(&self, verb: &str) {
        let mut cmd = self.command(verb);
        if verb == "restore" {
            cmd.arg("--data-dir").arg(self.root.path().join("restored"));
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{verb}: {out:?}");
    }
}

#[test]
fn backup_create_inline_paths_use_the_same_validation() {
    let f = BackupCase::new();
    let run = |extra: &[&str]| {
        crate::harness::ext::wefton_command()
            .args(["backup", "create"])
            .arg(format!("--output={}", f.backup.display()))
            .arg(format!(
                "--key-file={}",
                f.root.path().join("fixture").display()
            ))
            .arg(format!("--data-dir={}", f.data.display()))
            .args(extra)
            .output()
            .unwrap()
    };
    assert_eq!(run(&["--output", "duplicate"]).status.code(), Some(2));
    assert_eq!(run(&["--key-file="]).status.code(), Some(2));
    assert!(!f.backup.exists());
    let created = run(&[]);
    assert!(created.status.success(), "{created:?}");
    f.succeed("verify");
}

#[test]
fn backup_first_create_does_not_initialize_the_source_on_failure_or_retry() {
    let f = BackupCase::new();
    std::fs::create_dir(f.data.join("audit-segments")).unwrap();
    let bad = f.data.join("audit-segments/notes.txt");
    std::fs::write(&bad, "invalid segment").unwrap();
    let out = f.command("create").output().unwrap();
    assert!(!out.status.success());
    assert!(!f.data.join("wefton.db").exists());
    assert!(!f.backup.join("manifest.json").exists());
    std::fs::remove_file(bad).unwrap();
    f.succeed("create");
    assert!(!f.data.join("wefton.db").exists());
    f.succeed("verify");
    f.succeed("restore");
    let db = rusqlite::Connection::open(f.root.path().join("restored/wefton.db")).unwrap();
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM records", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn backup_create_refuses_unrestorable_state_paths_before_publishing() {
    let f = BackupCase::new();
    let config = f.data.join("config");
    std::fs::write(&config, "keep").unwrap();
    let out = f.command("create").output().unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && error.contains("config"), "{out:?}");
    assert!(!error.contains("remove it"), "{error}");
    assert_eq!(std::fs::read(&config).unwrap(), b"keep");
    assert_eq!(std::fs::read_dir(&f.backup).unwrap().count(), 0);
    std::fs::rename(config, f.data.join("notes")).unwrap();
    f.succeed("create");
    f.succeed("verify");
}

#[test]
fn backup_restore_inside_snapshot_keeps_the_original_verifiable() {
    let f = BackupCase::new();
    f.succeed("create");
    let bad = f.backup.join("recovered");
    let out = f
        .command("restore")
        .arg("--data-dir")
        .arg(&bad)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && error.contains("outside the backup"),
        "{out:?}"
    );
    assert!(!error.contains("remove it"), "{error}");
    assert!(!bad.join("wefton.db").exists());
    f.succeed("verify");
    f.succeed("restore");
}

#[test]
fn backup_worktree_preserves_project_inputs_and_dependency_manifests() {
    let f = BackupCase::new();
    let checkout = "worktrees/p/worker";
    let tree = f.data.join(checkout);
    std::fs::create_dir_all(tree.join(".git")).unwrap();
    let names = [
        "Cargo.lock",
        "yarn.lock",
        "draft.new",
        "sample.cut",
        "case.tmp",
    ];
    for name in names {
        std::fs::write(tree.join(name), name).unwrap();
    }
    std::fs::write(tree.join(".git/index.lock"), "busy").unwrap();
    std::fs::write(f.data.join("usage.json.tmp"), "partial").unwrap();
    f.succeed("create");
    f.succeed("verify");
    f.succeed("restore");
    let dest = f.root.path().join("restored");
    for name in names {
        assert_eq!(
            std::fs::read(dest.join(checkout).join(name)).unwrap(),
            name.as_bytes()
        );
    }
    assert!(!dest.join(checkout).join(".git/index.lock").exists());
    assert!(!dest.join("usage.json.tmp").exists());
}

#[test]
fn backup_verify_checks_worktree_jsonl_as_bytes() {
    let f = BackupCase::new();
    let name = "worktrees/p/worker/invalid.jsonl";
    std::fs::create_dir_all(f.data.join("worktrees/p/worker")).unwrap();
    std::fs::write(f.data.join(name), "deliberately broken\n").unwrap();
    f.succeed("create");
    f.succeed("verify");
    f.succeed("restore");
    assert_eq!(
        std::fs::read(f.root.path().join("restored").join(name)).unwrap(),
        b"deliberately broken\n"
    );
    std::fs::write(f.backup.join(name), "different\n").unwrap();
    let out = f.command("verify").output().unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("changed"),
        "{out:?}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn backup_full_stdout_does_not_recommend_removing_finished_data() {
    let f = BackupCase::new();
    // A skipped item makes both create and restore write a summary.
    std::fs::write(f.data.join("notes"), "keep").unwrap();
    let restored = f.root.path().join("restored");
    for verb in ["create", "restore"] {
        let mut cmd = f.command(verb);
        if verb == "restore" {
            cmd.arg("--data-dir").arg(&restored);
        }
        let full = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap();
        let out = cmd.stdout(full).output().unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && error.contains("completed"),
            "{verb}: {out:?}"
        );
        assert!(
            !error.contains("partial") && !error.contains("remove"),
            "{error}"
        );
        f.succeed("verify");
    }
    assert!(restored.join("wefton.db").is_file());
    assert!(!restored.join("restore-incomplete").exists());
}

#[test]
fn backup_legacy_only_audit_cut_matches_the_restored_history() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::audit::{AuditPort, sanitize_audit_event};
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    let f = BackupCase::new();
    let legacy = f.data.join("audit.jsonl");
    let log = open_audit_log(AuditLogOptions {
        file: legacy.clone(),
        lock_timeout: std::time::Duration::from_secs(10),
        max_segment_bytes: 5_242_880,
    });
    let event = sanitize_audit_event(
        "human:test",
        "test",
        &JsonValue::Null,
        &JsonValue::Null,
        &JsonValue::Null,
        &wefton_foundation::redact::held_value_registry(),
    )
    .unwrap();
    log.append(&event, &mut |_| {}).unwrap();
    let bytes = std::fs::read(&legacy).unwrap();
    assert!(!f.data.join("audit.log").exists());
    f.succeed("create");
    f.succeed("verify");
    f.succeed("restore");
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(f.backup.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["auditCut"]["verified"], true);
    assert_eq!(manifest["auditCut"]["seq"], 1);
    assert_eq!(manifest["auditCut"]["bytes"], bytes.len());
    for file in ["audit.jsonl", "audit.log"] {
        assert_eq!(
            std::fs::read(f.root.path().join("restored").join(file)).unwrap(),
            bytes
        );
    }
}
