//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use super::harness::cli::run_installed_setup;

const RUNTIME: &[u8] = b"#!/bin/sh\necho 0.163.0\n";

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
    let host = root.join("codex-code-mode-host");
    std::fs::write(&host, RUNTIME).unwrap();
    std::fs::set_permissions(&host, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn run_setup(root: &Path, binary_path: &Path, extra: &[&str]) -> String {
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
    command
        .arg("--data-dir")
        .arg(root)
        .arg("--runtime-binary")
        .arg(binary_path);
    let output = run_installed_setup(&mut command, Duration::from_secs(45));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    format!("{stdout}\n{stderr}")
}

#[test]
fn d07_acceptance_symlink_binary_resolves_and_probes_the_target() {
    // A5: setup resolves a linked program first and judges the real
    // file, so a link behaves like the regular binary.
    let root = tempfile::tempdir().unwrap();
    data_root(root.path());
    let real_binary = root.path().join("runtime.exe");
    let link_binary = root.path().join("link-codex");
    std::os::unix::fs::symlink(&real_binary, &link_binary).unwrap();
    let out = run_setup(root.path(), &link_binary, &[]);
    assert!(
        !out.contains("runtime_binary_symlink"),
        "a resolvable link is not refused: {out}"
    );
    assert!(
        !out.contains("Pass the resolved path"),
        "no resolve-it-yourself hint: {out}"
    );
    assert!(
        !out.contains("runtime_binary_unreadable"),
        "the target reads: {out}"
    );
    assert!(
        !out.contains("runtime_binary_changed"),
        "the target is unchanged: {out}"
    );
}

#[test]
fn d07_acceptance_regular_binary_still_works() {
    let root = tempfile::tempdir().unwrap();
    data_root(root.path());
    let real_binary = root.path().join("runtime.exe");
    let out = run_setup(root.path(), &real_binary, &[]);
    assert!(
        !out.contains("runtime_binary_symlink"),
        "regular file should not have symlink reason: {out}"
    );
    assert!(
        !out.contains("runtime_binary_changed"),
        "regular file should not have runtime_binary_changed: {out}"
    );
}

#[test]
fn d07_acceptance_symlink_binary_refused_with_symlink_reason() {
    // A link with no target has no real file to judge: setup refuses
    // it as unreadable. (A resolvable link resolves and probes its
    // target instead; see the test above.)
    let root = tempfile::tempdir().unwrap();
    data_root(root.path());
    let link_binary = root.path().join("link-dangling");
    std::os::unix::fs::symlink(root.path().join("no-such-target"), &link_binary).unwrap();
    let out = run_setup(root.path(), &link_binary, &[]);
    assert!(
        out.contains("runtime_binary_unreadable"),
        "a dangling link is refused: {out}"
    );
}
