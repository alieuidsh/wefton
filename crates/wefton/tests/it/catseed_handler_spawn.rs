#![cfg(target_os = "linux")]
use std::time::Duration;
use wefton_state_ports::store::StatePorts;
use wefton_storage::{
    st_audit_log::{AuditLogOptions, open_audit_log},
    st_store::{FileStoreOptions, open_file_store, storage_state_ports},
};

#[test]
fn sync_handler_catalog_passes_spawn_model_check() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::write(root.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    std::fs::create_dir(root.join("runtimes")).unwrap();
    let binary = root.join("discovery");
    wefton_testkit::exec_fixture::write_executable(&binary, b"#!/bin/sh\nprintf '%s' '{\"models\":[{\"slug\":\"fixture-delta\",\"display_name\":\"Fixture Delta\"},{\"slug\":\"fixture-echo\",\"display_name\":\"Fixture Echo\"},{\"slug\":\"fixture-hidden\",\"visibility\":\"hide\"}]}'\n", 0o755).unwrap();
    std::fs::write(root.join("runtimes/registry.json"), format!(r#"{{"version":1,"runtimes":[{{"id":"example.tool","state":"READY","path":"{}","spec":{{"model":{{"discover":{{"command":["ignored"],"parser":"slug-json-models"}}}}}}}}]}}"#, binary.display())).unwrap();
    let output = crate::harness::ext::wefton_command()
        .args([
            "maintenance",
            "--only",
            "models",
            "--actor",
            "human:tester",
            "--data-dir",
        ])
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let result: serde_json::Value = serde_json::from_str(stdout.lines().next().unwrap()).unwrap();
    assert_eq!(result["part"], "models");
    assert_eq!(result["applied"], true);
    assert_eq!(result["catalog"].as_array().unwrap().len(), 2);
    assert_preview(&root, 0, 2);
    let id = result["catalog"][0]["cli_id"].as_str().unwrap();
    let state = storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: root.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        }),
        open_audit_log(AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: Duration::from_secs(2),
            max_segment_bytes: 4096,
        }),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(&root, vec![]).unwrap()),
    );
    let project = "project_0123456789abcdef0123456789abcdef";
    state
        .store()
        .insert(
            "projects",
            &wefton_state_ports::store::InsertRecord {
                id: project.into(),
                fields: [
                    (
                        "name".into(),
                        wefton_foundation::core_error::JsonValue::String("fixture".into()),
                    ),
                    (
                        "createdAt".into(),
                        wefton_foundation::core_error::JsonValue::String(
                            "2026-01-01T00:00:00.000Z".into(),
                        ),
                    ),
                    // No background runner: a CLI child that queues work
                    // must not start a detached runner that outlives the
                    // test's temp dir.
                    (
                        "policy".into(),
                        wefton_foundation::core_error::JsonValue::Object(
                            [(
                                "limits".into(),
                                wefton_foundation::core_error::JsonValue::Object(
                                    [(
                                        "runner".into(),
                                        wefton_foundation::core_error::JsonValue::Object(
                                            [(
                                                "auto_start".into(),
                                                wefton_foundation::core_error::JsonValue::Bool(
                                                    false,
                                                ),
                                            )]
                                            .into(),
                                        ),
                                    )]
                                    .into(),
                                ),
                            )]
                            .into(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    let spawn = |model: &str| {
        crate::harness::ext::wefton_command()
            .args([
                "agent",
                "spawn",
                "--project",
                project,
                "--actor",
                "human:tester",
                "--name",
                "worker",
                "--task-title",
                "work",
                "--runtime",
                "example.tool",
                "--model",
                model,
                "--data-dir",
            ])
            .arg(&root)
            .output()
            .unwrap()
    };
    let unknown = spawn("unknown-fixture");
    // The join keeps the quad core: an unknown name on a non-empty
    // catalog is refused with the closest catalog id, for spawn and
    // for the launch alike (restored from the quad assertion; the
    // the forwarding expectation belonged to our old model gate).
    assert!(
        String::from_utf8_lossy(&unknown.stderr).contains("closest catalog id:"),
        "{}",
        String::from_utf8_lossy(&unknown.stderr)
    );
    let known = spawn(id);
    assert!(
        !String::from_utf8_lossy(&known.stderr).contains("not in the tool catalog"),
        "{}",
        String::from_utf8_lossy(&known.stderr)
    );
    let row = state
        .store()
        .get("model-policy", "policy")
        .unwrap()
        .unwrap();
    let policy = wefton_model_rules::model_policy::decode_model_policy(
        &wefton_foundation::core_error::JsonValue::Object(row.fields),
    )
    .unwrap();
    wefton_model_rules::model_policy::validate_model_policy(&policy).unwrap();
    assert_eq!(policy.catalog.len(), 2);
    assert!(policy.assignments.leader.is_none());
    assert!(
        wefton_agents::agent_lifecycle::validate_spawn_model(&policy, "tool", Some(id), None)
            .unwrap()
            .is_some()
    );
    let error = wefton_agents::agent_lifecycle::validate_spawn_model(
        &policy,
        "tool",
        Some("unknown-fixture"),
        None,
    )
    .unwrap_err();
    assert!(error.message.contains("closest catalog id:"));
}

#[test]
fn maintenance_models_dry_run_reports_without_writing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::write(root.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    std::fs::create_dir(root.join("runtimes")).unwrap();
    let binary = root.join("discovery");
    wefton_testkit::exec_fixture::write_executable(
        &binary,
        b"#!/bin/sh\nprintf '%s' '{\"models\":[{\"slug\":\"fixture-delta\"}]}'\n",
        0o755,
    )
    .unwrap();
    std::fs::write(root.join("runtimes/registry.json"), format!(r#"{{"version":1,"runtimes":[{{"id":"example.tool","state":"READY","path":"{}","spec":{{"model":{{"discover":{{"command":["ignored"],"parser":"slug-json-models"}}}}}}}}]}}"#, binary.display())).unwrap();
    assert_preview(&root, 1, 0);
}

fn assert_preview(root: &std::path::Path, added: u64, unchanged: u64) {
    let before = crate::harness::snapshot_dir::snapshot_dir(root);
    let output = crate::harness::ext::wefton_command()
        .args([
            "maintenance",
            "--only",
            "models",
            "--dry-run",
            "--actor",
            "human:tester",
            "--data-dir",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let result: serde_json::Value = serde_json::from_str(stdout.lines().next().unwrap()).unwrap();
    assert_eq!(result["part"], "models");
    assert_eq!(result["applied"], false, "{stdout}");
    assert_eq!(result["added"], added, "{stdout}");
    assert_eq!(result["unchanged"], unchanged, "{stdout}");
    assert_eq!(crate::harness::snapshot_dir::snapshot_dir(root), before);
}
