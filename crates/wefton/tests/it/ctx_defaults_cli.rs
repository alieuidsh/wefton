#![cfg(target_os = "linux")]

use std::path::Path;
use std::process::{Command, Output};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::{InsertRecord, StatePorts};

const A: &str = "project_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn bare(home: &Path, cwd: &Path) -> Command {
    let mut command = crate::harness::ext::wefton_command();
    command
        .current_dir(cwd)
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .stdin(std::process::Stdio::null());
    command
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn ctx_status_uses_default_dir() {
    let home = tempfile::tempdir().unwrap();
    let output = bare(home.path(), home.path())
        .arg("status")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["data_dir_missing"], true);
    assert!(report["version"]["version"].is_string());
    assert!(!home.path().join(".wefton").exists());
    std::fs::create_dir_all(home.path().join(".local/share/wefton")).unwrap();
    let output = bare(home.path(), home.path())
        .arg("status")
        .output()
        .unwrap();
    let error = stderr(&output);
    assert!(!error.contains("data_dir_missing"), "{error}");
    assert!(
        !error.contains("the data directory does not exist"),
        "{error}"
    );
    assert!(!error.contains("missing input: data dir"), "{error}");
}

fn seed(data: &Path, repo: &Path) {
    std::fs::create_dir_all(data.join("locks")).unwrap();
    std::fs::write(data.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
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
                max_segment_bytes: 1 << 20,
            },
        ),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(data, vec![]).unwrap()),
    );
    let text = |v: &str| JsonValue::String(v.into());
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: A.into(),
                fields: [
                    ("name".to_owned(), text("a")),
                    ("repo".to_owned(), text(repo.to_str().unwrap())),
                    ("createdAt".to_owned(), text("2026-01-01T00:00:00.000Z")),
                ]
                .into(),
            },
        )
        .unwrap();
}

#[test]
fn ctx_handlers_use_fallback() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let data = root.join("data");
    let repo = root.join("repo-a");
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    seed(&data, &repo);
    let cases: [&[&str]; 2] = [
        &[
            "agent",
            "ask",
            "--actor",
            "human:test",
            "--agent",
            "worker-1",
            "--task",
            "task_1",
            "--task-text",
            "x",
        ],
        &[
            "agent",
            "spawn",
            "--actor",
            "human:test",
            "--name",
            "worker",
            "--task-title",
            "work",
            "--runtime",
            "example.tool",
        ],
    ];
    for args in cases {
        let output = bare(&root, &root)
            .args(args)
            .arg("--data-dir")
            .arg(&data)
            .output()
            .unwrap();
        let error = stderr(&output);
        assert_ne!(output.status.code(), Some(0), "{error}");
        assert!(
            error.contains("missing input: project"),
            "{args:?}: {error}"
        );
        let output = bare(&root, &repo.join("sub"))
            .args(args)
            .arg("--data-dir")
            .arg(&data)
            .output()
            .unwrap();
        let error = stderr(&output);
        assert!(
            !error.contains("missing input: project"),
            "{args:?}: {error}"
        );
        assert!(!error.contains("panicked"), "{error}");
        let named = bare(&root, &root)
            .args(args)
            .args(["--project", A, "--data-dir"])
            .arg(&data)
            .output()
            .unwrap();
        assert_eq!(stderr(&named), error, "{args:?}");
        assert_eq!(named.status.code(), output.status.code(), "{args:?}");
    }
}
