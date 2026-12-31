//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use super::harness::cli::run_installed_setup;

fn sandbox_fixtures(root: &Path) {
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
}

fn collect_files(root: &Path, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_files(&path, out);
        } else {
            out.push(path.display().to_string());
        }
    }
}

fn assert_no_runtime_artifact(data_dir: &Path, runtime: &str, out: &str) {
    let mut files = Vec::new();
    collect_files(data_dir, &mut files);
    // Relative paths: the tempdir prefix itself is random bytes.
    let relative: Vec<String> = files
        .iter()
        .map(|path| {
            path.strip_prefix(&data_dir.display().to_string())
                .unwrap_or(path)
                .to_owned()
        })
        .collect();
    assert!(
        relative.iter().all(|path| !path.contains(runtime)),
        "refused setup must write no {runtime} artifact into the data dir: {relative:?}\n{out}"
    );
}

fn run_setup(data_dir: &Path, scratch: &Path, runtime: &str) -> (String, Option<i32>) {
    let binary = scratch.join("probe-input.exe");
    std::fs::write(&binary, b"#!/bin/sh\necho 0.0.0\n").unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut command = crate::harness::ext::wefton_command();
    command.current_dir(scratch);
    command.args([
        "setup",
        "--actor",
        "human:test",
        "--runtime",
        runtime,
        "--runtime-binary",
    ]);
    command.arg(&binary);
    if runtime == "pi.pi" {
        // Reach the deliberately mismatched binary after explicit consent.
        let answers = scratch.join("answers.json");
        std::fs::write(&answers, br#"{"runtime":"pi.pi"}"#).unwrap();
        command.arg("--answers-file").arg(answers).arg("--confirm");
    }
    command.arg("--data-dir").arg(data_dir);
    let output = run_installed_setup(&mut command, Duration::from_secs(120));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    (format!("{stdout}\n{stderr}"), output.status.code())
}

fn assert_offered_but_refused(runtime: &str, canonical: &str) {
    let data = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    sandbox_fixtures(data.path());
    let (out, code) = run_setup(data.path(), scratch.path(), runtime);
    assert_eq!(code, Some(3), "{out}");
    assert!(
        out.contains(&format!("\"runtime\":\"{canonical}\""))
            || out.contains(&format!("\"runtime\": \"{canonical}\"")),
        "the answer must carry the canonical id: {out}"
    );
    assert!(
        out.contains("selected_launch_unverified"),
        "the mismatched fixture binary must refuse: {out}"
    );
    assert!(
        !data.path().join("context.json").exists(),
        "refused setup must not commit context.json: {out}"
    );
    assert!(
        !data.path().join("runtimes").exists(),
        "refused setup must not copy the runtime into the data dir: {out}"
    );
    assert_no_runtime_artifact(data.path(), canonical, &out);
}
#[test]
fn d08_acceptance_agy_alias_is_offered_but_refused() {
    let data = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    sandbox_fixtures(data.path());
    let (out, code) = run_setup(data.path(), scratch.path(), "agy");
    assert_eq!(code, Some(3), "{out}");
    assert!(
        out.contains("\"runtime\":\"google.agy\"") || out.contains("\"runtime\": \"google.agy\""),
        "the `agy` alias must answer with the canonical id: {out}"
    );
    assert!(
        out.contains("selected_launch_unverified"),
        "the mismatched fixture binary must refuse: {out}"
    );
    assert!(
        !data.path().join("context.json").exists(),
        "refused setup must not commit context.json: {out}"
    );
    assert!(
        !data.path().join("runtimes").exists(),
        "refused setup must not copy the runtime into the data dir: {out}"
    );
    assert_no_runtime_artifact(data.path(), "agy", &out);
}

#[test]
fn d08_acceptance_pi_pi_is_offered_but_refused() {
    // pi.pi ships a registry entry like the other first-release runtimes,
    // so setup offers it and refuses the mismatched fixture binary (the
    // product-policy admission refusal for pi.pi belongs to main, as the
    // fetch test pins). The refusal must commit nothing.
    assert_offered_but_refused("pi.pi", "pi.pi");
}
