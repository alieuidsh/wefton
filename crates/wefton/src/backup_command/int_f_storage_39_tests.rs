use std::path::{Path, PathBuf};
use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::ErrorCode;

use super::run;

#[path = "int_f_storage_39_tests/create_restore_flows_tests.rs"]
mod create_restore_flows_tests;
#[path = "int_f_storage_39_tests/legacy_keys_and_output_tests.rs"]
mod legacy_keys_and_output_tests;
#[path = "int_f_storage_39_tests/problem_manifests_tests.rs"]
mod problem_manifests_tests;
#[path = "int_f_storage_39_tests/snapshot_entry_names_tests.rs"]
mod snapshot_entry_names_tests;

const KEY: [u8; 32] = [7; 32];
const PROJECT_ID: &str = "project_00000000000000000000000000000001";

fn context_for(data_dir: PathBuf) -> GlobalContext {
    GlobalContext {
        data_dir,
        data_source: "none".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    }
}

fn fixture_base(tag: &str) -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join(format!("wefton int 39 {tag} 備份"));
    std::fs::create_dir(&base).unwrap();
    println!("fixture root: {}", root.path().display());
    (root, base)
}

fn write_key(path: &Path) {
    std::fs::write(path, KEY).unwrap();
}

fn seed_root_db(data: &Path, sentinel: &str) {
    let db = rusqlite::Connection::open(data.join("wefton.db")).unwrap();
    db.execute_batch(&format!(
        "CREATE TABLE items(value TEXT); INSERT INTO items VALUES ('{sentinel}');"
    ))
    .unwrap();
    drop(db);
}

fn register_project(data: &Path) {
    use wefton_state_ports::store::{InsertRecord, StorePort};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store};
    let store = open_file_store(FileStoreOptions {
        dir: data.to_path_buf(),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    });
    store
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT_ID.into(),
                fields: [
                    (
                        "name".into(),
                        wefton_foundation::core_error::JsonValue::String("backup fixture".into()),
                    ),
                    (
                        "createdAt".into(),
                        wefton_foundation::core_error::JsonValue::String(
                            "2026-11-18T00:00:00.000Z".into(),
                        ),
                    ),
                    (
                        "policy".into(),
                        wefton_foundation::core_error::JsonValue::Object(Default::default()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    let project = data.join("projects").join(PROJECT_ID);
    std::fs::create_dir_all(&project).unwrap();
    let db = rusqlite::Connection::open(project.join("wefton.db")).unwrap();
    db.execute_batch("CREATE TABLE items(value TEXT); INSERT INTO items VALUES ('project-kept');")
        .unwrap();
    drop(db);
}

fn run_create(
    context: &GlobalContext,
    data: &Path,
    backup: &Path,
    key: &Path,
) -> (
    Vec<u8>,
    Result<ExitCode, wefton_foundation::core_error::WeftonError>,
) {
    let argv = [
        "backup".to_string(),
        "create".to_string(),
        "--data-dir".to_string(),
        data.display().to_string(),
        "--output".to_string(),
        backup.display().to_string(),
        "--key-file".to_string(),
        key.display().to_string(),
    ];
    let mut out = Vec::new();
    let result = run(&argv, context, &mut out);
    (out, result)
}

fn run_verify(
    context: &GlobalContext,
    backup: &Path,
    key: &Path,
    data_dir: Option<&Path>,
) -> (
    Vec<u8>,
    Result<ExitCode, wefton_foundation::core_error::WeftonError>,
) {
    let mut argv = vec![
        "backup".to_string(),
        "verify".to_string(),
        backup.display().to_string(),
        "--key-file".to_string(),
        key.display().to_string(),
    ];
    if let Some(data_dir) = data_dir {
        argv.push("--data-dir".to_string());
        argv.push(data_dir.display().to_string());
    }
    let mut out = Vec::new();
    let result = run(&argv, context, &mut out);
    (out, result)
}

fn run_restore(
    context: &GlobalContext,
    backup: &Path,
    dest: &Path,
    key: &Path,
) -> (
    Vec<u8>,
    Result<ExitCode, wefton_foundation::core_error::WeftonError>,
) {
    run_restore_flags(context, backup, dest, key, &[])
}

fn run_restore_flags(
    context: &GlobalContext,
    backup: &Path,
    dest: &Path,
    key: &Path,
    extra: &[&str],
) -> (
    Vec<u8>,
    Result<ExitCode, wefton_foundation::core_error::WeftonError>,
) {
    let mut argv = vec![
        "backup".to_string(),
        "restore".to_string(),
        backup.display().to_string(),
        "--data-dir".to_string(),
        dest.display().to_string(),
        "--key-file".to_string(),
        key.display().to_string(),
    ];
    argv.extend(extra.iter().map(|flag| flag.to_string()));
    let mut out = Vec::new();
    let result = run(&argv, context, &mut out);
    (out, result)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn key_fingerprint() -> String {
    wefton_storage::st_backup::backup_key_fingerprint(
        &wefton_storage::st_backup::backup_key(&KEY).unwrap(),
    )
}

fn sign_entries(entries: &[(&str, Vec<u8>)]) -> serde_json::Value {
    let files: Vec<serde_json::Value> = entries
        .iter()
        .map(|(name, bytes)| {
            serde_json::json!({"name": name, "sha256": hex(&Sha256::digest(bytes)), "bytes": bytes.len()})
        })
        .collect();
    let body = serde_json::json!({"createdAt": "2026-11-18T00:00:00.000Z", "files": files, "keyFingerprint": key_fingerprint()});
    let mut mac = Hmac::<Sha256>::new_from_slice(&KEY).unwrap();
    mac.update(&serde_json::to_vec(&body).unwrap());
    serde_json::json!({"createdAt": body["createdAt"], "files": files, "keyFingerprint": body["keyFingerprint"], "hmac": hex(&mac.finalize().into_bytes())})
}

fn write_signed_backup(dir: &Path, entries: &[(&str, Vec<u8>)]) {
    for (name, bytes) in entries {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, bytes).unwrap();
    }
    let manifest = sign_entries(entries);
    std::fs::write(
        dir.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
}

fn valid_backup_entries() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("state.sqlite", b"sqlite-state".to_vec()),
        (
            "project-project_00000000000000000000000000000001.sqlite",
            b"sqlite-project".to_vec(),
        ),
        ("audit.log", b"active-audit\n".to_vec()),
        ("audit.jsonl", b"{\"seq\":1}\n".to_vec()),
        ("audit-segments.json", b"{\"version\":1}".to_vec()),
        ("audit-segments/audit-1-9.log", b"sealed-log".to_vec()),
        (
            "audit-segments/audit-10-20.jsonl",
            b"{\"seq\":10}\n{\"seq\":11}\n".to_vec(),
        ),
        ("sandbox.json", b"{\"kind\":\"container\"}".to_vec()),
        ("red-list.txt", b"deny-me\n".to_vec()),
        ("runtimes/runtime-list.json", b"{\"version\":1}".to_vec()),
        ("runtimes/runtime-list.seq", b"42\n".to_vec()),
    ]
}

/// Every path below `root`, relative to it, without following links.
fn tree(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            found.push(path.strip_prefix(root).unwrap().to_path_buf());
            if entry.file_type().unwrap().is_dir() {
                pending.push(path);
            }
        }
    }
    found.sort();
    found
}

/// A command that fails after creating its folder leaves that folder with whatever was
/// written into it and names it in one bilingual line; nothing is deleted. An existing
/// folder gets no such line.
#[test]
fn failed_command_leaves_its_new_folder_and_names_it() {
    let (_root, base) = fixture_base("partial");
    let fail = |path: &Path| -> Result<(), wefton_foundation::core_error::WeftonError> {
        std::fs::write(path.join("state.sqlite"), b"partial").unwrap();
        std::fs::create_dir(path.join("audit-segments")).unwrap();
        std::fs::write(path.join("audit-segments").join("0001"), b"x").unwrap();
        Err(super::usage("injected failure after writes"))
    };
    let partial = |error: &wefton_foundation::core_error::WeftonError| match error
        .details
        .get("partial_folder")
    {
        Some(wefton_foundation::core_error::JsonValue::String(path)) => Some(path.clone()),
        None => None,
        other => panic!("partial_folder is not text: {other:?}"),
    };

    let new = base.join("new backup");
    let error = super::in_target_folder(&new, super::Partial::Backup, || fail(&new)).unwrap_err();
    let shown = new.display().to_string();
    assert!(
        error.message.starts_with("injected failure after writes. "),
        "{}",
        error.message
    );
    assert!(
        error.message.ends_with(&format!(
            "The backup did not finish: {shown} holds partial files; remove it before retrying. / 備份未完成：{shown} 內有不完整的檔案；請先移除再重試。"
        )),
        "{}",
        error.message
    );
    assert_eq!(partial(&error), Some(shown));
    assert_eq!(
        tree(&new),
        [
            PathBuf::from("audit-segments"),
            Path::new("audit-segments").join("0001"),
            PathBuf::from("state.sqlite"),
        ],
        "the folder and its partial files stay"
    );

    let restore = base.join("new data");
    let error =
        super::in_target_folder(&restore, super::Partial::Restore, || fail(&restore)).unwrap_err();
    let shown = restore.display().to_string();
    assert!(
        error.message.ends_with(&format!(
            "The restore did not finish: {shown} holds a partial data folder; remove it before retrying. / 還原未完成：{shown} 是不完整的資料資料夾；請先移除再重試。"
        )),
        "{}",
        error.message
    );
    assert_eq!(partial(&error), Some(shown));
    assert!(restore.join("state.sqlite").is_file());

    let existing = base.join("existing");
    std::fs::create_dir(&existing).unwrap();
    let error =
        super::in_target_folder(&existing, super::Partial::Backup, || fail(&existing)).unwrap_err();
    assert_eq!(error.message, "injected failure after writes");
    assert_eq!(partial(&error), None);
    assert!(existing.join("state.sqlite").is_file());

    let kept = base.join("kept");
    super::in_target_folder(&kept, super::Partial::Backup, || Ok(())).unwrap();
    assert!(kept.is_dir(), "a successful command keeps its folder");
}
