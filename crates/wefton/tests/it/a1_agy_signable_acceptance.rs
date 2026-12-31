//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::Output;

struct Rig {
    root: tempfile::TempDir,
    bin: PathBuf,
    home: PathBuf,
}

fn rig() -> Rig {
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let home = root.path().join("home");
    std::fs::create_dir(&home).unwrap();
    Rig { root, bin, home }
}

fn fixture_binary(root: &Path) -> PathBuf {
    let binary = root.join("fixture-bin");
    std::fs::write(&binary, b"#!/bin/sh\necho fixture 1.0.0\n").unwrap();
    binary
}

fn run_candidate_probe(
    rig: &Rig,
    data: &Path,
    binary: &Path,
    runtime: &str,
    extra: &[String],
) -> Output {
    let mut args = vec![
        "setup".to_owned(),
        "--candidate-probe".to_owned(),
        "--runtime".to_owned(),
        runtime.to_owned(),
        "--runtime-binary".to_owned(),
        binary.to_str().unwrap().to_owned(),
        "--machine".to_owned(),
    ];
    args.extend(extra.iter().cloned());
    crate::harness::ext::wefton_command()
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", rig.bin.display().to_string())
        .env("HOME", &rig.home)
        .env("WEFTON_LANG", "en")
        .env("GIT_CEILING_DIRECTORIES", rig.root.path())
        .args(&args)
        .arg("--data-dir")
        .arg(data)
        .current_dir(&rig.home)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap()
}

fn single_json(output: &Output) -> serde_json::Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout.lines().count(),
        1,
        "candidate stdout is one JSON document: {stdout} / {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_str(stdout.trim()).expect("one JSON document")
}

fn assert_list_unavailable(error: &str) {
    assert!(
        error.contains("A verified runtime list is unavailable."),
        "{error}"
    );
    assert!(
        error.contains("沒有可用且已驗證的執行階段清單。"),
        "{error}"
    );
    assert!(!error.is_ascii(), "{error}");
}

#[test]
fn a1_candidate_probe_without_verified_list_refuses_and_creates_nothing() {
    let rig = rig();
    let data = rig.root.path().join("data");
    let binary = fixture_binary(rig.root.path());
    let output = run_candidate_probe(&rig, &data, &binary, "fixture.unreviewed", &[]);
    assert_eq!(
        output.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed = single_json(&output);
    assert_eq!(parsed["front"], "machine", "{parsed}");
    assert_eq!(parsed["outcome"], "invalid", "{parsed}");
    assert_eq!(parsed["exit"], 2, "{parsed}");
    assert_eq!(parsed["reason"], "runtime_list_offline", "{parsed}");
    assert_list_unavailable(parsed["error"].as_str().unwrap_or_default());
    assert!(!data.exists(), "candidate probe creates no data directory");
}

#[test]
fn a1_candidate_probe_missing_list_file_is_rejected_bilingually() {
    let rig = rig();
    let data = rig.root.path().join("data");
    let binary = fixture_binary(rig.root.path());
    let missing = rig.root.path().join("no-such-list.json");
    let output = run_candidate_probe(
        &rig,
        &data,
        &binary,
        "google.agy",
        &[
            "--runtime-list-file".to_owned(),
            missing.to_str().unwrap().to_owned(),
        ],
    );
    assert_eq!(
        output.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed = single_json(&output);
    assert_eq!(parsed["front"], "machine", "{parsed}");
    assert_eq!(parsed["outcome"], "invalid", "{parsed}");
    assert_eq!(parsed["exit"], 2, "{parsed}");
    assert_eq!(parsed["reason"], "runtime_list_rejected", "{parsed}");
    assert_list_unavailable(parsed["error"].as_str().unwrap_or_default());
    assert!(!data.exists(), "candidate probe creates no data directory");
}
