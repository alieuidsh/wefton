//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use super::harness::cli::run_installed_setup;

const RUNTIME: &[u8] = b"#!/bin/sh\necho 0.163.0\n";
const ABSENT_MESSAGE: &str = "setup commit requires authorized durable setup owner operations";

fn data_root(root: &Path) {
    let sandbox = root.join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();
    std::fs::write(
        sandbox.join("approved-roots.json"),
        serde_json::json!({"write":[root],"read_only":[]}).to_string(),
    )
    .unwrap();
    std::fs::write(sandbox.join("git-metadata.json"), br#"{"git":false}"#).unwrap();
    crate::harness::cli::seed_settled_sandbox_authorization(root);
    std::fs::write(
        root.join("sandbox.json"),
        serde_json::json!({
            "runtime":"bubblewrap", "executable":"/usr/bin/bwrap",
            "write":[root], "read_only":[]
        })
        .to_string(),
    )
    .unwrap();
    let runtime = root.join("runtime.exe");
    std::fs::write(&runtime, RUNTIME).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn run_setup(root: &Path, extra: &[&str]) -> String {
    let mut command = crate::harness::ext::wefton_command();
    command.current_dir(root);
    command.args([
        "setup",
        "--actor",
        "human:test",
        "--runtime",
        "openai.codex",
    ]);
    command.args(extra);
    command.arg("--data-dir").arg(root);
    command
        .arg("--runtime-binary")
        .arg(root.join("runtime.exe"));
    let output = run_installed_setup(&mut command, Duration::from_secs(45));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    format!("{stdout}\n{stderr}")
}

fn assert_admission_shown_without_internal_message(out: &str) {
    assert!(out.contains("\"runtime\":\"openai.codex\""), "{out}");
    assert!(out.contains("selected_launch_unverified"), "{out}");
    assert!(out.contains("\"field\":\"binary_hash\""), "{out}");
    assert!(!out.contains(ABSENT_MESSAGE), "{out}");
    assert!(
        !out.contains("setup flag-to-answer binding is unavailable"),
        "{out}"
    );
}

#[test]
fn d20_acceptance_no_machine_shows_admission_result() {
    let root = tempfile::tempdir().unwrap();
    data_root(root.path());
    let out = run_setup(root.path(), &[]);
    assert_admission_shown_without_internal_message(&out);
}

#[test]
fn d20_acceptance_confirm_runtime_flag_shows_admission_result() {
    let root = tempfile::tempdir().unwrap();
    data_root(root.path());
    let out = run_setup(root.path(), &["--confirm", "--defaults"]);
    assert_admission_shown_without_internal_message(&out);
}
