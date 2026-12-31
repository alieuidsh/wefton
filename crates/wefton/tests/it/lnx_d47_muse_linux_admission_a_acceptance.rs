//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;

const MUSE: &str = "meta.muse";
const MUSE_VERSION: &str = "1.5.5-R11585.1";
const NOT_SUPPLIED: &str = "runtime binary not supplied";
const MUSE_SHIM: &[u8] = b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\necho \"muse 1.4.28-R10562.1\"\nelse\necho \"muse --json --disable-approval --yolo --trust-workspace --model --reasoning-effort --contributor-mode --session-id\"\nfi\n";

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

fn plant_muse_on_path(rig: &Rig) {
    let path = rig.bin.join("muse");
    std::fs::write(&path, MUSE_SHIM).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn write_answers(root: &Path, name: &str, body: &str) -> PathBuf {
    let path = root.join(name);
    std::fs::write(&path, body).unwrap();
    path
}

fn plant_committed_sandbox(data: &Path) {
    std::fs::create_dir_all(data.join("sandbox")).unwrap();
    std::fs::write(data.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    std::fs::write(
        data.join("sandbox/approved-roots.json"),
        r#"{"write":[],"read_only":[]}"#,
    )
    .unwrap();
    std::fs::write(data.join("sandbox/git-metadata.json"), r#"{"git":false}"#).unwrap();
    crate::harness::cli::seed_settled_sandbox_authorization(data);
    std::fs::set_permissions(data, std::fs::Permissions::from_mode(0o700)).unwrap();
}

fn run_setup(rig: &Rig, answers: &Path, data: &Path) -> Output {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let connect = listener.local_addr().unwrap().to_string();
    let output = crate::harness::ext::wefton_command()
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", rig.bin.display().to_string())
        .env("HOME", &rig.home)
        .env("WEFTON_LANG", "en")
        .env("WEFTON_TEST_FETCH_TABLE", "loopback-only")
        .env("WEFTON_CANARY_CONNECT", &connect)
        .env("GIT_CEILING_DIRECTORIES", rig.root.path())
        // No `--defaults`: the front refuses it combined with `--answers-file`.
        .args([
            "setup",
            "--no-project",
            "--machine",
            "--answers-file",
            answers.to_str().unwrap(),
            "--confirm",
        ])
        .arg("--data-dir")
        .arg(data)
        .current_dir(&rig.home)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    drop(listener);
    output
}

fn last_json(output: &Output) -> serde_json::Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix('{').map(|_| line))
        .and_then(|line| serde_json::from_str(line).ok())
        .unwrap_or_else(|| {
            panic!(
                "no JSON report; stdout: {stdout}\nstderr: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        })
}

fn host_probe_line(output: &Output) -> serde_json::Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .find(|line| line.contains("\"hostProbe\""))
        .unwrap_or_else(|| {
            panic!(
                "installed setup emitted no hostProbe line: stdout: {stdout}\nstderr: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
    serde_json::from_str(line).unwrap_or_else(|_| panic!("hostProbe line is not JSON: {line}"))
}

fn assert_no_binary_refusals(output: &Output) {
    assert_eq!(
        output.status.code(),
        Some(3),
        "nothing is probed without a binary, so setup settles missing_items: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let probe = host_probe_line(output);
    assert_eq!(probe["outcome"], "missing_items", "{probe}");
    assert_eq!(probe["reasonCode"], "no_runtime_probed", "{probe}");
    let muse = probe["hostProbe"]
        .as_array()
        .unwrap_or_else(|| panic!("no hostProbe array: {probe}"))
        .iter()
        .find(|entry| entry["runtime"].as_str() == Some(MUSE))
        .unwrap_or_else(|| panic!("no {MUSE} result in hostProbe: {probe}"));
    assert_eq!(muse["reason"], NOT_SUPPLIED, "{probe}");
    let en = muse["message"].as_str().unwrap_or_default();
    let zh = muse["messageZh"].as_str().unwrap_or_default();
    assert!(
        en.contains(MUSE) && en.contains(MUSE_VERSION) && en.contains("no binary was supplied"),
        "EN names Muse, its reviewed version and the missing binary: {en}"
    );
    assert!(
        zh.contains(MUSE) && zh.contains(MUSE_VERSION) && zh.contains("未提供執行檔"),
        "zh-TW names Muse, its reviewed version and the missing binary: {zh}"
    );
    assert!(!zh.is_ascii(), "zh-TW is translated: {zh}");
}

fn plant_muse_login_in_data(data: &Path) {
    let logins = data.join("logins");
    let dir = logins.join("meta.muse/muse");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&logins, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(
        logins.join("meta.muse"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let auth = dir.join("auth.json");
    std::fs::write(&auth, b"{\"fixture\":true}").unwrap();
    std::fs::set_permissions(&auth, std::fs::Permissions::from_mode(0o600)).unwrap();
    let lock = dir.join(".auth.json.lock");
    std::fs::write(&lock, b"").unwrap();
    std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn lnx_d47_acceptance_installed_setup_ignores_muse_on_path_with_login() {
    let rig = rig();
    plant_muse_on_path(&rig);
    let data = rig.root.path().join("data");
    plant_muse_login_in_data(&data);
    plant_committed_sandbox(&data);
    let answers = write_answers(
        rig.root.path(),
        "muse.json",
        r#"{"useDefaults":true,"runtime":"meta.muse"}"#,
    );
    let output = run_setup(&rig, &answers, &data);
    let report = last_json(&output);
    let steps = report["human_steps"]
        .as_array()
        .unwrap_or_else(|| panic!("installed setup reports no human_steps: {report}"));
    assert_eq!(steps.len(), 1, "{report}");
    assert_eq!(steps[0]["code"], "runtime_binary_unavailable", "{report}");
    assert_no_binary_refusals(&output);
}

#[test]
fn lnx_d47_acceptance_installed_setup_names_missing_muse_install() {
    let rig = rig();
    let data = rig.root.path().join("data");
    plant_committed_sandbox(&data);
    let answers = write_answers(
        rig.root.path(),
        "muse.json",
        r#"{"useDefaults":true,"runtime":"meta.muse"}"#,
    );
    let output = run_setup(&rig, &answers, &data);
    let report = last_json(&output);
    let steps = report["human_steps"]
        .as_array()
        .unwrap_or_else(|| panic!("installed setup reports no human_steps: {report}"));
    assert_eq!(steps.len(), 1, "one Muse step: {report}");
    let step = &steps[0];
    assert_eq!(step["code"], "runtime_binary_unavailable", "{report}");
    let detail = step["detail"].as_str().unwrap_or_default();
    assert!(detail.starts_with("meta.muse:"), "names Muse: {detail}");
    assert!(
        detail.contains("wefton setup fetch --runtime meta.muse"),
        "names the missing install: {detail}"
    );
    assert!(
        !detail.contains("wefton login muse"),
        "the missing program only needs installation: {detail}"
    );
    for key in ["cause", "fix"] {
        let en = step[key]["en"].as_str().unwrap_or_default();
        let zh = step[key]["zh-TW"].as_str().unwrap_or_default();
        assert!(!en.is_empty() && !zh.is_empty(), "{key}: {step}");
        assert!(!zh.is_ascii(), "{key}: {step}");
    }
    assert_no_binary_refusals(&output);
}
