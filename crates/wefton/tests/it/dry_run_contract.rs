#![cfg(target_os = "linux")]

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Output;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::{InsertRecord, StatePorts};

const PROJECT: &str = "project_00000000000000000000000000000d01";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn insert(
    store: &dyn wefton_state_ports::store::StorePort,
    collection: &str,
    id: &str,
    fields: &[(&str, &str)],
) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields
                    .iter()
                    .map(|(key, value)| ((*key).to_string(), text(value)))
                    .collect(),
            },
        )
        .unwrap();
}

fn seed(data: &Path, repo: &Path) {
    std::fs::create_dir_all(data.join("locks")).unwrap();
    std::fs::write(data.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    std::fs::create_dir_all(data.join("projects").join(PROJECT).join("locks")).unwrap();
    let reports = data.join("reports").join(PROJECT);
    std::fs::create_dir_all(&reports).unwrap();
    let old = reports.join("old.md");
    std::fs::write(&old, "old report").unwrap();
    std::fs::File::open(&old)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(4000 * 86_400))
        .unwrap();
    std::fs::write(reports.join("new.md"), "new report").unwrap();
    let state = wefton_storage::st_store::storage_state_ports(
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(2),
            max_cache_bytes: 0,
        }),
        wefton_storage::st_audit_log::open_audit_log(
            wefton_storage::st_audit_log::AuditLogOptions {
                file: data.join("audit.log"),
                lock_timeout: std::time::Duration::from_secs(2),
                max_segment_bytes: 5_000_000,
            },
        ),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(data, vec![]).unwrap()),
    );
    insert(
        state.store(),
        "projects",
        PROJECT,
        &[
            ("name", "dryrun"),
            ("repo", repo.to_str().unwrap()),
            ("createdAt", "2026-01-01T00:00:00.000Z"),
        ],
    );
    let project_store = state.project_store(PROJECT).unwrap();
    for (collection, id) in [
        ("agents", "lead"),
        ("tasks", "task-1"),
        ("messages", "msg-1"),
        ("receipts", "rcpt-1"),
        ("packets", "pkt-1"),
    ] {
        let fields: &[(&str, &str)] = if collection == "agents" {
            &[
                ("projectId", PROJECT),
                ("role", "leader"),
                ("status", "IDLE"),
                ("name", "lead"),
                ("createdAt", "2026-01-02T00:00:00.000Z"),
            ]
        } else {
            &[("projectId", PROJECT), ("state", "done")]
        };
        insert(project_store, collection, id, fields);
    }

    let event = wefton_state_ports::audit::sanitize_audit_event(
        "human:test",
        "test.seed",
        &JsonValue::String(PROJECT.into()),
        &JsonValue::Null,
        &JsonValue::Object(std::collections::BTreeMap::new()),
        &wefton_foundation::redact::held_value_registry(),
    )
    .unwrap();
    state.audit().append(&event, &mut |_| {}).unwrap();
}

fn checksum(dir: &Path) -> BTreeMap<String, String> {
    let mut entries = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in std::fs::read_dir(&current).unwrap() {
            let path = entry.unwrap().path();
            let relative = path
                .strip_prefix(dir)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let metadata = std::fs::symlink_metadata(&path).unwrap();
            if metadata.file_type().is_symlink() {
                let target = std::fs::read_link(&path).unwrap();
                entries.insert(relative, format!("link:{}", target.display()));
            } else if metadata.is_dir() {
                entries.insert(relative, "dir".to_string());
                stack.push(path);
            } else {
                let bytes = std::fs::read(&path).unwrap();
                entries.insert(relative, format!("sha256:{}", hex(&Sha256::digest(&bytes))));
            }
        }
    }
    entries
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn changed_paths(
    before: &BTreeMap<String, String>,
    after: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut changed: Vec<String> = before
        .iter()
        .filter(|(path, hash)| after.get(*path) != Some(*hash))
        .map(|(path, _)| path.clone())
        .collect();
    changed.extend(
        after
            .keys()
            .filter(|path| !before.contains_key(*path))
            .cloned(),
    );
    changed.sort();
    changed
}

fn run(data: &Path, dry_run: bool) -> Output {
    let mut command = crate::harness::ext::wefton_command();
    command
        .arg("maintenance")
        .args(["--project", PROJECT, "--actor", "human:test"])
        .arg("--data-dir")
        .arg(data);
    if dry_run {
        command.arg("--dry-run");
    }
    command.output().unwrap()
}

fn parts(output: &Output) -> BTreeMap<String, serde_json::Value> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|value| value.get("part").is_some())
        .map(|value| (value["part"].as_str().unwrap().to_string(), value))
        .collect()
}

fn count(part: &serde_json::Value, field: &str) -> u64 {
    part.get(field)
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0)
}

#[test]
fn dry_run_changes_nothing_and_counts_match_real_removals() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data: PathBuf = root.join("data 資料 dry");
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    println!("dry-run data dir: {}", data.display());
    seed(&data, &repo);

    let before = checksum(&data);
    let dry = run(&data, true);
    let after_dry = checksum(&data);
    assert!(
        dry.status.success(),
        "dry run failed: {} stdout: {}",
        String::from_utf8_lossy(&dry.stderr),
        String::from_utf8_lossy(&dry.stdout)
    );
    let changed = changed_paths(&before, &after_dry);
    assert!(
        changed.is_empty(),
        "dry run changed files: {changed:?} stdout: {}",
        String::from_utf8_lossy(&dry.stdout)
    );
    assert!(
        String::from_utf8_lossy(&dry.stderr).contains("試運行"),
        "dry-run report is not bilingual: {}",
        String::from_utf8_lossy(&dry.stderr)
    );

    let real = run(&data, false);
    assert!(
        real.status.success(),
        "real pass failed: {}",
        String::from_utf8_lossy(&real.stderr)
    );
    let after_real = checksum(&data);
    assert_ne!(before, after_real, "real pass changed nothing");

    let dry_parts = parts(&dry);
    let real_parts = parts(&real);
    assert_eq!(dry_parts["prune"]["dryRun"], serde_json::json!(true));
    for (part, field) in [
        ("prune", "pruned"),
        ("cleanup", "removed"),
        ("containers", "reaped"),
        ("images", "removed"),
    ] {
        let dry_count = dry_parts
            .get(part)
            .map(|value| count(value, field))
            .unwrap_or(0);
        let real_count = real_parts
            .get(part)
            .map(|value| count(value, field))
            .unwrap_or(0);
        assert_eq!(
            dry_count, real_count,
            "{part}.{field}: dry report differs from the real pass"
        );
    }
    assert!(
        count(&dry_parts["prune"], "pruned") >= 1,
        "the seeded aged report must be counted by the dry run: {dry_parts:?}"
    );
    assert!(
        !data.join("reports").join(PROJECT).join("old.md").exists(),
        "the real pass must remove the aged report"
    );
}

#[test]
fn dry_run_revert_proof_stray_lock_write_is_detected() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let dry_data: PathBuf = root.join("dry 資料 dry");
    let real_data: PathBuf = root.join("real 資料 dry");
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    println!("revert-proof dry data dir: {}", dry_data.display());
    println!("revert-proof real data dir: {}", real_data.display());
    seed(&dry_data, &repo);
    seed(&real_data, &repo);

    assert!(
        !dry_data.join("maintenance.lock").exists(),
        "seed must not create maintenance.lock"
    );
    let before = checksum(&dry_data);
    let dry = run(&dry_data, true);
    assert!(
        dry.status.success(),
        "dry run failed: {} stdout: {}",
        String::from_utf8_lossy(&dry.stderr),
        String::from_utf8_lossy(&dry.stdout)
    );
    assert!(
        !dry_data.join("maintenance.lock").exists(),
        "dry run took the maintenance lock gate: maintenance.lock was created"
    );
    let changed = changed_paths(&before, &checksum(&dry_data));
    assert!(
        changed.is_empty(),
        "dry run changed files: {changed:?} stdout: {}",
        String::from_utf8_lossy(&dry.stdout)
    );

    let real = run(&real_data, false);
    assert!(
        real.status.success(),
        "real pass failed: {}",
        String::from_utf8_lossy(&real.stderr)
    );
    assert!(
        real_data.join("maintenance.lock").exists(),
        "sibling real pass did not take the maintenance lock; the lock-gate proof is vacuous"
    );
}

#[test]
fn dry_run_models_previews_changes_without_writing_or_audit_refusal() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("data");
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    seed(&data, &repo);
    std::fs::create_dir_all(data.join("runtimes")).unwrap();
    let script = root.join("discover");
    wefton_testkit::exec_fixture::write_executable(
        &script,
        b"#!/bin/sh\nprintf '%s' '{\"models\":[{\"slug\":\"alpha-1\",\"display_name\":\"Alpha 1\",\"supported_reasoning_levels\":[{\"effort\":\"medium\"}]},{\"slug\":\"beta-1\",\"display_name\":\"Beta 1\",\"supported_reasoning_levels\":[{\"effort\":\"high\"}]}]}'\n",
        0o755,
    )
    .unwrap();
    std::fs::write(
        data.join("runtimes/registry.json"),
        format!(
            r#"{{"version":1,"runtimes":[{{"id":"fixture.cli","state":"READY","path":"{}","spec":{{"model":{{"discover":{{"command":["ignored"],"parser":"slug-json-models"}}}}}}}}]}}"#,
            script.display()
        ),
    )
    .unwrap();

    let before = checksum(&data);
    let dry = crate::harness::ext::wefton_command()
        .args([
            "maintenance",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--dry-run",
            "--json",
            "--data-dir",
        ])
        .arg(&data)
        .output()
        .unwrap();
    assert!(
        dry.status.success(),
        "dry run failed: {} stdout: {}",
        String::from_utf8_lossy(&dry.stderr),
        String::from_utf8_lossy(&dry.stdout)
    );
    let changed = changed_paths(&before, &checksum(&data));
    assert!(
        changed.is_empty(),
        "dry run wrote files: {changed:?} stdout: {}",
        String::from_utf8_lossy(&dry.stdout)
    );
    let dry_parts = parts(&dry);
    let models = &dry_parts["models"];
    assert_eq!(models["ok"], serde_json::json!(true), "{models}");
    assert_eq!(models["dryRun"], serde_json::json!(true), "{models}");
    assert_eq!(models["applied"], serde_json::json!(false), "{models}");
    assert_eq!(models["added"], serde_json::json!(2), "{models}");
    assert_eq!(models["updated"], serde_json::json!(0), "{models}");
    assert_eq!(models["unchanged"], serde_json::json!(0), "{models}");
    assert!(models.get("reason").is_none(), "{models}");

    let real = crate::harness::ext::wefton_command()
        .args([
            "maintenance",
            "--only",
            "models",
            "--actor",
            "human:test",
            "--json",
            "--data-dir",
        ])
        .arg(&data)
        .output()
        .unwrap();
    assert!(real.status.success());
    let real_models = &parts(&real)["models"];
    assert_eq!(real_models["ok"], serde_json::json!(true), "{real_models}");
    assert_eq!(
        real_models["applied"],
        serde_json::json!(true),
        "{real_models}"
    );
    assert_eq!(real_models["added"], serde_json::json!(2), "{real_models}");

    wefton_testkit::exec_fixture::write_executable(
        &script,
        b"#!/bin/sh\nprintf '%s' '{\"models\":[{\"slug\":\"alpha-1\",\"display_name\":\"Alpha 1\",\"supported_reasoning_levels\":[{\"effort\":\"medium\"},{\"effort\":\"high\"}]},{\"slug\":\"beta-1\",\"display_name\":\"Beta 1\",\"supported_reasoning_levels\":[{\"effort\":\"high\"}]},{\"slug\":\"gamma-1\",\"display_name\":\"Gamma 1\",\"supported_reasoning_levels\":[{\"effort\":\"low\"}]}]}'\n",
        0o755,
    )
    .unwrap();
    let before_second = checksum(&data);
    let second_dry = crate::harness::ext::wefton_command()
        .args([
            "maintenance",
            "--only",
            "models",
            "--actor",
            "human:test",
            "--dry-run",
            "--json",
            "--data-dir",
        ])
        .arg(&data)
        .output()
        .unwrap();
    assert!(second_dry.status.success());
    assert!(
        changed_paths(&before_second, &checksum(&data)).is_empty(),
        "second dry run wrote files"
    );
    let second_models = &parts(&second_dry)["models"];
    assert_eq!(
        second_models["ok"],
        serde_json::json!(true),
        "{second_models}"
    );
    assert_eq!(
        second_models["applied"],
        serde_json::json!(false),
        "{second_models}"
    );
    assert_eq!(
        second_models["added"],
        serde_json::json!(1),
        "{second_models}"
    );
    assert_eq!(
        second_models["updated"],
        serde_json::json!(1),
        "{second_models}"
    );
    assert_eq!(
        second_models["unchanged"],
        serde_json::json!(1),
        "{second_models}"
    );
}
