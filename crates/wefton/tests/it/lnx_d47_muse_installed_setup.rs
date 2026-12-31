#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use wefton_testkit::snapshot_tempdir::{SnapshotTempDir, snapshot_tempdir};

const MUSE: &str = "meta.muse";
const MUSE_VERSION: &str = "1.4.28-R10562.1";
const NOT_SUPPLIED: &str = "runtime binary not supplied";

const MUSE_SHIM: &[u8] = b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\necho \"muse 1.4.28-R10562.1\"\nelse\necho \"muse --json --disable-approval --yolo --trust-workspace --model --reasoning-effort --contributor-mode --session-id\"\nfi\n";

struct Rig {
    root: tempfile::TempDir,
    data: SnapshotTempDir,
    bin: PathBuf,
    home: PathBuf,
}

fn rig() -> Rig {
    let root = tempfile::tempdir().unwrap();
    // The data dir gets its own guard: only it may hold read-only snapshots.
    let data = snapshot_tempdir();
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let home = root.path().join("home");
    std::fs::create_dir(&home).unwrap();
    Rig {
        root,
        data,
        bin,
        home,
    }
}

fn plant_muse_on_path(rig: &Rig) {
    let path = rig.bin.join("muse");
    std::fs::write(&path, MUSE_SHIM).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn plant_muse_in_home_bin(rig: &Rig) {
    let dir = rig.home.join("bin");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("muse");
    std::fs::write(&path, MUSE_SHIM).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn plant_muse_login(home: &Path) {
    let dir = home.join(".config/muse");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("auth.json"), b"{\"fixture\":true}").unwrap();
    // Only wefton's own sign-in counts.
    let own = home.join(".local/share/wefton/sign-ins/meta.muse/muse");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join("auth.json"), b"{\"fixture\":true}").unwrap();
    std::fs::write(own.join(".auth.json.lock"), b"").unwrap();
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
    run_setup_with(rig, answers, data, &[])
}

fn run_setup_with(rig: &Rig, answers: &Path, data: &Path, extra: &[&str]) -> Output {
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
        .args(extra)
        .arg("--data-dir")
        .arg(data)
        .current_dir(&rig.home)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    drop(listener);
    output
}

const SENDER: &str = "agent_0000000000000000000000000000d47a";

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

fn probe_result<'a>(probe: &'a serde_json::Value, runtime: &str) -> &'a serde_json::Value {
    probe["hostProbe"]
        .as_array()
        .unwrap_or_else(|| panic!("no hostProbe array: {probe}"))
        .iter()
        .find(|entry| entry["runtime"].as_str() == Some(runtime))
        .unwrap_or_else(|| panic!("no {runtime} result in hostProbe: {probe}"))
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
    assert_eq!(probe["hostProbe"].as_array().unwrap().len(), 1, "{probe}");
    let muse = probe_result(&probe, MUSE);
    assert_eq!(muse["reason"], NOT_SUPPLIED, "{probe}");
    let en = muse["message"].as_str().unwrap_or_default();
    let zh = muse["messageZh"].as_str().unwrap_or_default();
    assert!(
        en.contains(MUSE) && en.contains("1.5.5-R11585.1") && en.contains("no binary was supplied"),
        "EN names Muse, its reviewed version and the missing binary: {en}"
    );
    assert!(
        zh.contains(MUSE) && zh.contains("1.5.5-R11585.1") && zh.contains("未提供執行檔"),
        "zh-TW names Muse, its reviewed version and the missing binary: {zh}"
    );
    assert!(!zh.is_ascii(), "zh-TW is translated: {zh}");
}

fn assert_step_bilingual(step: &serde_json::Value) {
    for key in ["cause", "fix"] {
        let en = step[key]["en"].as_str().unwrap_or_default();
        let zh = step[key]["zh-TW"].as_str().unwrap_or_default();
        assert!(!en.is_empty() && !zh.is_empty(), "{key}: {step}");
        assert!(!zh.is_ascii(), "{key}: {step}");
    }
}

#[test]
fn lnx_d47_filtered_setup_ignores_muse_in_home_bin_without_a_binary_flag() {
    let rig = rig();
    plant_muse_in_home_bin(&rig);
    let data = rig.data.path().to_path_buf();
    plant_committed_sandbox(&data);
    let answers = write_answers(rig.root.path(), "answers.json", r#"{"useDefaults":true}"#);
    let output = run_setup_with(&rig, &answers, &data, &["--runtime", MUSE]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .find(|line| line.contains("hostProbe") || line.contains("runtimeAdmission"))
        .unwrap_or_else(|| {
            panic!(
                "filtered setup emitted no probe rows: stdout: {stdout}\nstderr: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
    let probe: serde_json::Value = serde_json::from_str(line).unwrap();
    let rows = probe
        .get("hostProbe")
        .or_else(|| probe.get("runtimeAdmission"))
        .and_then(|rows| rows.as_array())
        .unwrap_or_else(|| panic!("no probe rows: {probe}"));
    let muse = rows
        .iter()
        .find(|entry| entry["runtime"].as_str() == Some(MUSE))
        .unwrap_or_else(|| panic!("no {MUSE} result: {probe}"));
    assert_eq!(
        muse["reason"].as_str().unwrap_or_default(),
        NOT_SUPPLIED,
        "setup must ignore ~/bin: {probe}"
    );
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
fn lnx_d47_installed_setup_ignores_muse_on_path_with_login() {
    let rig = rig();
    plant_muse_on_path(&rig);
    let data = rig.data.path().to_path_buf();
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
fn lnx_d47_installed_setup_names_missing_muse_install() {
    let rig = rig();
    let data = rig.data.path().to_path_buf();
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
    assert_step_bilingual(step);
    assert_no_binary_refusals(&output);
}

const MUSE_SRI: &str = "sha512-vzxOPeBqvEunmqG4pn0qrITetpxlpHdizlaRFL3KusqW7570rl7Dab8K4E7gIM9gRxvp7f2XY6viKzvMjkne5w==";
const CODEX_SRI: &str = "sha512-uwRaOsrYogLQhcxAM/GoeWrw0QIWEMRo7c9gM8sKAviVkZQHlu9kRLJ5PkufbV+ABGjyZgIwiFdJ0LCJ0N6e8w==";
const CODEX_VERSION: &str = "0.999.999"; // Unlisted and newer than the floor to avoid an upgrade.

const CODEX_SHIM: &[u8] = b"#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = \"models\" ]; then\n    echo '{\"models\":[{\"slug\":\"gpt-5\",\"display_name\":\"GPT-5\"}]}'\n    exit 0\n  fi\ndone\necho 0.999.999\n";

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn plant_fetched_muse(data: &Path) -> (PathBuf, String) {
    let dir = data
        .join("runtimes")
        .join("fetched")
        .join(MUSE)
        .join(format!(
            "{MUSE_VERSION}-{}-{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("muse");
    std::fs::write(&path, MUSE_SHIM).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let hash = sha256_hex(MUSE_SHIM);
    let receipt = serde_json::json!({
        "runtime_id": MUSE,
        "version": MUSE_VERSION,
        "sri": MUSE_SRI,
        "executable": "muse",
        "executable_sha256": hash,
    });
    std::fs::write(dir.join("fetch-receipt.json"), receipt.to_string()).unwrap();
    (path, hash)
}

fn plant_fetched_codex(data: &Path) -> (PathBuf, String) {
    let dir = data
        .join("runtimes")
        .join("fetched")
        .join("openai.codex")
        .join(format!(
            "{CODEX_VERSION}-{}-{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("codex");
    std::fs::write(&path, CODEX_SHIM).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let hash = sha256_hex(CODEX_SHIM);
    let receipt = serde_json::json!({
        "runtime_id": "openai.codex",
        "version": CODEX_VERSION,
        "sri": CODEX_SRI,
        "executable": "codex",
        "executable_sha256": hash,
    });
    std::fs::write(dir.join("fetch-receipt.json"), receipt.to_string()).unwrap();
    (path, hash)
}

fn signed_muse_list() -> Vec<u8> {
    use base64::Engine as _;
    let mut document = crate::harness::time_fmt::list_for_signing();
    document.sequence = 10;
    // Replace the shipped block, just as the fixture floor does. A
    // duplicate would reject the list before setup could try the CLI.
    for block in wefton_contracts::runtime_list::document::parse_document(include_bytes!(
        "fixtures/lnx_d47_muse_floor.json"
    ))
    .unwrap()
    .clis
    {
        crate::harness::time_fmt::put_block(&mut document, block);
    }
    let payload = wefton_contracts::runtime_list::document::render_document(&document);
    let seed = [
        0x4c, 0xcd, 0x08, 0x9b, 0x28, 0xff, 0x96, 0xda, 0x9d, 0xb6, 0xc3, 0x46, 0xec, 0x11, 0x4e,
        0x0f, 0x5b, 0x8a, 0x31, 0x9f, 0x35, 0xab, 0xa6, 0x24, 0xda, 0x8c, 0xf6, 0xed, 0x4f, 0xb8,
        0xa6, 0xfb,
    ];
    let signer = ring::signature::Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
    let signature = signer.sign(&payload);
    serde_json::to_vec(&serde_json::json!({
        "key_id": "lnx-d47-muse-fixture",
        "payload": base64::engine::general_purpose::STANDARD.encode(payload),
        "signature": base64::engine::general_purpose::STANDARD.encode(signature.as_ref()),
    }))
    .unwrap()
}

fn run_setup_real_path(
    rig: &Rig,
    answers: &Path,
    data: &Path,
    test_list: Option<&str>,
    list: Option<&Path>,
    extra: &[&str],
) -> Output {
    // Keep the system tools for the real sandbox, but don't discover a
    // reviewed Codex on the builder's PATH beside our unreviewed copy.
    let path = format!("{}:/usr/bin:/bin", rig.bin.display());
    assert!(Path::new("/usr/bin/bwrap").is_file(), "real_iso: bwrap");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let connect = listener.local_addr().unwrap().to_string();
    let mut command = crate::harness::ext::wefton_command();
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", path)
        .env("HOME", &rig.home)
        .env("WEFTON_LANG", "en")
        .env("WEFTON_TEST_FETCH_TABLE", "loopback-only")
        .env("WEFTON_CANARY_CONNECT", &connect)
        .env("GIT_CEILING_DIRECTORIES", rig.root.path());
    if let Some(test_list) = test_list {
        command.env("WEFTON_TEST_RUNTIME_LIST", test_list);
    }
    if let Some(list) = list {
        command.env(
            "WEFTON_RUNTIME_LIST_URL",
            format!("file://{}", list.display()),
        );
    }
    // No `--defaults`: the front refuses it combined with `--answers-file`.
    let output = command
        .args([
            "setup",
            "--no-project",
            "--machine",
            "--answers-file",
            answers.to_str().unwrap(),
            "--actor",
            "human:op",
            "--confirm",
        ])
        .args(extra)
        .arg("--data-dir")
        .arg(data)
        .current_dir(&rig.home)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    drop(listener);
    output
}

fn runtime_admission_line(output: &Output) -> serde_json::Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .find(|line| line.contains("\"runtimeAdmission\""))
        .unwrap_or_else(|| {
            panic!(
                "installed setup emitted no runtimeAdmission line: stdout: {stdout}\nstderr: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
    serde_json::from_str(line)
        .unwrap_or_else(|_| panic!("runtimeAdmission line is not JSON: {line}"))
}

#[test]
fn real_iso_lnx_d47_installed_setup_admits_fetched_muse() {
    let rig = rig();
    plant_muse_on_path(&rig);
    plant_muse_login(&rig.home);
    let data = rig.data.path().to_path_buf();
    let (_fetched, hash) = plant_fetched_muse(&data);
    plant_fetched_codex(&data);
    plant_muse_login_in_data(&data);
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    let answers = write_answers(
        rig.root.path(),
        "muse.json",
        r#"{"useDefaults":true,"runtime":"meta.muse","environmentReady":true,"loginRuntimes":["meta.muse"]}"#,
    );
    let list = rig.root.path().join("muse-list.json");
    std::fs::write(&list, signed_muse_list()).unwrap();
    let output = run_setup_real_path(
        &rig,
        &answers,
        &data,
        Some("lnx-d47-muse"),
        Some(&list),
        &["--review", "t3-only"],
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "fetched Muse is probed, offered and admitted: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report = last_json(&output);
    assert_eq!(report["ok"], true, "{report}");
    assert!(
        report["platform_faults"]
            .as_array()
            .is_some_and(|faults| faults.is_empty()),
        "no platform faults: {report}"
    );
    let steps = report["human_steps"]
        .as_array()
        .unwrap_or_else(|| panic!("installed setup reports no human_steps: {report}"));
    assert!(
        steps.is_empty(),
        "admitted Muse needs no human step: {report}"
    );
    let admission = runtime_admission_line(&output);
    let muse = admission["runtimeAdmission"]
        .as_array()
        .unwrap_or_else(|| panic!("no runtimeAdmission array: {admission}"))
        .iter()
        .find(|entry| entry["runtime"].as_str() == Some(MUSE))
        .unwrap_or_else(|| panic!("no {MUSE} row in runtimeAdmission: {admission}"));
    assert_eq!(muse["status"], "probed", "{muse}");
    assert_eq!(muse["admission"], "signed", "{muse}");
    assert_eq!(muse["version"], MUSE_VERSION, "{muse}");
    assert_eq!(muse["binaryHash"], hash, "{muse}");
    assert!(
        admission["runtimeAdmission"]
            .as_array()
            .unwrap_or_else(|| panic!("no runtimeAdmission array: {admission}"))
            .iter()
            .all(|entry| entry["runtime"].as_str() != Some("openai.codex")),
        "codex is never admitted: {admission}"
    );
    let context =
        std::fs::read_to_string(data.join("context.json")).expect("setup commits context.json");
    let context: serde_json::Value = serde_json::from_str(&context).expect("context.json parses");
    assert_eq!(
        context["answers"]["reviewMode"], "t3-only",
        "the committed setup keeps the --review answer: {context}"
    );
    assert!(
        context.to_string().contains(MUSE),
        "committed setup names Muse: {context}"
    );
    let mut previous = context;
    previous["answers"]["runtime"] = "openai.codex".into();
    previous["answers"]["loginRuntimes"] = serde_json::json!(["openai.codex"]);
    std::fs::write(data.join("context.json"), previous.to_string()).unwrap();
    let second = run_setup_real_path(
        &rig,
        &answers,
        &data,
        Some("lnx-d47-muse"),
        Some(&list),
        &["--review", "t3-only"],
    );
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stdout)
    );
    let updated: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.join("context.json")).unwrap()).unwrap();
    assert_eq!(updated["answers"]["runtime"], "openai.codex");
    assert_eq!(
        updated["answers"]["loginRuntimes"],
        serde_json::json!(["openai.codex", MUSE])
    );
}

#[test]
fn real_iso_lnx_d47_installed_setup_refuses_fetched_muse_without_signed_row() {
    let rig = rig();
    plant_muse_on_path(&rig);
    plant_muse_login(&rig.home);
    let data = rig.data.path().to_path_buf();
    plant_fetched_muse(&data);
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    let answers = write_answers(
        rig.root.path(),
        "muse.json",
        r#"{"useDefaults":true,"runtime":"meta.muse","environmentReady":true,"loginRuntimes":["meta.muse"]}"#,
    );
    let output = run_setup_real_path(
        &rig,
        &answers,
        &data,
        Some("lnx-d47-muse-no-linux"),
        None,
        &[],
    );
    assert_eq!(
        output.status.code(),
        Some(3),
        "fetched Muse with no signed row is refused: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let probe = host_probe_line(&output);
    assert_eq!(probe["outcome"], "missing_items", "{probe}");
    assert_eq!(probe["reasonCode"], "runtime_probe_refused", "{probe}");
    let muse = probe_result(&probe, MUSE);
    assert_eq!(muse["status"], "refused", "{muse}");
    assert_eq!(muse["reason"], "selected_launch_unverified", "{muse}");
    assert_eq!(muse["field"], "binary_hash", "{muse}");
    let en = muse["message"].as_str().unwrap_or_default();
    let zh = muse["messageZh"].as_str().unwrap_or_default();
    assert!(en.contains(MUSE), "EN names Muse: {en}");
    assert!(zh.contains(MUSE), "zh-TW names Muse: {zh}");
    assert!(!zh.is_ascii(), "zh-TW is translated: {zh}");
}

#[test]
fn real_iso_lnx_d47_installed_setup_refuses_fetched_codex_without_signed_row() {
    let rig = rig();
    let data = rig.data.path().to_path_buf();
    plant_fetched_codex(&data);
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    let answers = write_answers(
        rig.root.path(),
        "codex.json",
        r#"{"useDefaults":true,"runtime":"openai.codex","environmentReady":true}"#,
    );
    let list = rig.root.path().join("muse-list.json");
    std::fs::write(&list, signed_muse_list()).unwrap();
    let output = run_setup_real_path(
        &rig,
        &answers,
        &data,
        Some("lnx-d47-muse"),
        Some(&list),
        &[],
    );
    assert_eq!(
        output.status.code(),
        Some(3),
        "fetched Codex with no signed row is refused: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let probe = host_probe_line(&output);
    assert_eq!(probe["outcome"], "missing_items", "{probe}");
    assert_eq!(probe["reasonCode"], "runtime_probe_refused", "{probe}");
    let codex = probe_result(&probe, "openai.codex");
    assert_eq!(codex["status"], "refused", "{codex}");
    assert_eq!(codex["reason"], "selected_launch_unverified", "{codex}");
    let en = codex["message"].as_str().unwrap_or_default();
    let zh = codex["messageZh"].as_str().unwrap_or_default();
    assert!(en.contains("openai.codex"), "EN names Codex: {en}");
    assert!(zh.contains("openai.codex"), "zh-TW names Codex: {zh}");
    assert!(!zh.is_ascii(), "zh-TW is translated: {zh}");
}

#[test]
fn lnx_d47_installed_setup_requires_a_checked_copy_before_login() {
    let rig = rig();
    plant_muse_on_path(&rig);
    let data = rig.data.path().to_path_buf();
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
    let detail = steps[0]["detail"].as_str().unwrap_or_default();
    assert!(detail.starts_with("meta.muse:"), "names Muse: {detail}");
    assert!(
        !detail.contains("Install the muse CLI"),
        "installed Muse needs no install step: {detail}"
    );
    assert_eq!(steps[0]["code"], "runtime_binary_unavailable", "{report}");
    assert!(!steps[0].to_string().contains("wefton login muse"));
    let next = steps[0]["next"].as_str().unwrap();
    assert!(
        next.starts_with("wefton setup ") && next.contains("--runtime meta.muse"),
        "{report}"
    );
    assert!(next.contains(data.to_str().unwrap()), "{report}");
    let row = report["vendors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["runtime"] == MUSE)
        .unwrap();
    assert_eq!(row["command"], next, "{report}");
    // The rig supplies only Muse on PATH. Sandbox repair precedes
    // either vendor until bubblewrap is installed.
    assert_eq!(
        report["platform_faults"][0]["code"], "bwrap_missing",
        "{report}"
    );
    assert_eq!(
        report["next"],
        format!("wefton setup --data-dir {}", data.display())
    );
    assert_no_binary_refusals(&output);
}

const R94_MUSE_VERSION: &str = "1.4.29";
const R94_MUSE_SHIM: &[u8] = b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\necho \"muse 1.4.29\"\nelse\necho \"muse --json --disable-approval --yolo --trust-workspace --model --reasoning-effort --contributor-mode --session-id\"\nfi\n";

fn signed_muse_candidate_list(shim_hash: &str) -> Vec<u8> {
    use base64::Engine as _;
    use wefton_contracts::runtime_list::document::{FileEntry, PlatformRow, VersionRow};
    let mut document = crate::harness::time_fmt::list_for_signing();
    document.sequence = 11;
    // The packed floor already carries a muse block, so the fixture row is
    // merged into it instead of appended as a second block (a duplicate
    // runtime_id): the fixture version replaces the floor's muse rows, and
    // the candidate version below is what this list adds.
    let fixture = wefton_contracts::runtime_list::document::parse_document(include_bytes!(
        "fixtures/lnx_d47_muse_floor.json"
    ))
    .unwrap();
    let block = document
        .clis
        .iter_mut()
        .find(|block| block.runtime_id == "meta.muse")
        .expect("packed floor carries a muse block");
    block.versions = fixture.clis.into_iter().next().unwrap().versions;
    block.versions.push(VersionRow {
        version: R94_MUSE_VERSION.into(),
        admission: "signed".into(),
        platforms: vec![PlatformRow {
            download: None,
            os: "linux".into(),
            arch: "x86_64".into(),
            npm_platform_version: None,
            archive_sri: None,
            package_root: None,
            manifest_sha256: Some(shim_hash.into()),
            manifest_url: Some(
                "https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.4.15&file=manifest.json"
                    .into(),
            ),
            executable: FileEntry {
                relpath: "muse".into(),
                sha256: shim_hash.into(),
            },
            helpers: Vec::new(),
            egress_hosts: Vec::new(),
            fallback_models: None,
            replaces: None,
        }],
    });
    let payload = wefton_contracts::runtime_list::document::render_document(&document);
    let seed = [
        0x4c, 0xcd, 0x08, 0x9b, 0x28, 0xff, 0x96, 0xda, 0x9d, 0xb6, 0xc3, 0x46, 0xec, 0x11, 0x4e,
        0x0f, 0x5b, 0x8a, 0x31, 0x9f, 0x35, 0xab, 0xa6, 0x24, 0xda, 0x8c, 0xf6, 0xed, 0x4f, 0xb8,
        0xa6, 0xfb,
    ];
    let signer = ring::signature::Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
    let signature = signer.sign(&payload);
    serde_json::to_vec(&serde_json::json!({
        "key_id": "lnx-d47-muse-fixture",
        "payload": base64::engine::general_purpose::STANDARD.encode(payload),
        "signature": base64::engine::general_purpose::STANDARD.encode(signature.as_ref()),
    }))
    .unwrap()
}

fn run_installed_candidate(
    rig: &Rig,
    data: &Path,
    binary: &Path,
    list: &Path,
    staged: Option<&Path>,
) -> Output {
    let host_path = std::env::var_os("PATH").unwrap_or_default();
    assert!(
        std::env::split_paths(&host_path).any(|dir| dir.join("bwrap").is_file()),
        "real_iso: this test needs real bubblewrap on the vm host PATH"
    );
    let mut path = rig.bin.display().to_string();
    path.push(':');
    path.push_str(&host_path.to_string_lossy());
    let mut command = crate::harness::ext::wefton_command();
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", path)
        .env("HOME", &rig.home)
        .env("WEFTON_LANG", "en")
        .env("WEFTON_TEST_RUNTIME_LIST", "lnx-d47-muse")
        .env("GIT_CEILING_DIRECTORIES", rig.root.path())
        .args([
            "setup",
            "--candidate-probe",
            "--runtime",
            "meta.muse",
            "--runtime-binary",
        ])
        .arg(binary)
        .args(["--runtime-list-file"])
        .arg(list)
        .args(["--data-dir"])
        .arg(data);
    if let Some(staged) = staged {
        command.args(["--vendor-evidence"]).arg(staged);
    }
    command.output().unwrap()
}

fn installed_candidate_row(output: &Output) -> serde_json::Value {
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.lines().count(), 1, "one JSON document: {stdout}");
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).expect("parses");
    assert_eq!(parsed["front"], "machine", "{stdout}");
    assert_eq!(parsed["outcome"], "candidate", "{stdout}");
    assert_eq!(parsed["exit"], 0, "{stdout}");
    parsed["hostProbe"][0].clone()
}

fn bubblewrap_can_launch() -> bool {
    std::process::Command::new("bwrap")
        .args(["--ro-bind", "/usr", "/usr", "--", "true"])
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
}

#[test]
fn real_iso_r94_installed_candidate_probes_through_the_dispatch() {
    let rig = rig();
    let shim = rig.bin.join("muse");
    std::fs::write(&shim, R94_MUSE_SHIM).unwrap();
    let mut permissions = std::fs::metadata(&shim).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&shim, permissions).unwrap();
    let shim_hash = wefton_contracts::runtime_list::hex(
        ring::digest::digest(&ring::digest::SHA256, R94_MUSE_SHIM).as_ref(),
    );
    let data = rig.data.path().to_path_buf();
    let list = rig.root.path().join("explicit.json");
    std::fs::write(&list, signed_muse_candidate_list(&shim_hash)).unwrap();

    let staged = rig.root.path().join("staged");
    std::fs::create_dir(&staged).unwrap();
    std::fs::write(
        staged.join("vendor.json"),
        format!(
            "{{\"kind\":\"meta-manifest-sha256\",\"runtime\":\"meta.muse\",\"executable_sha256\":\"{shim_hash}\"}}"
        ),
    )
    .unwrap();
    std::fs::write(staged.join("artifact"), R94_MUSE_SHIM).unwrap();

    let row = installed_candidate_row(&run_installed_candidate(
        &rig,
        &data,
        &shim,
        &list,
        Some(&staged),
    ));
    assert_eq!(row["runtime"], "meta.muse", "{row}");
    assert_eq!(row["admitted"], false, "{row}");
    if bubblewrap_can_launch() {
        assert_eq!(row["status"], "candidate", "{row}");
        assert!(row.get("reason").is_none(), "{row}");
        assert_eq!(row["version"], R94_MUSE_VERSION, "{row}");
        assert_eq!(row["artifactSha256"], shim_hash.as_str(), "{row}");
        assert_eq!(row["listSource"], "fetched", "{row}");
    } else {
        assert_eq!(row["status"], "refused", "{row}");
        assert_eq!(row["reason"], "runtime_version_unreadable", "{row}");
        assert_eq!(row["field"], "version", "{row}");
    }

    let foreign = rig.root.path().join("foreign");
    std::fs::create_dir(&foreign).unwrap();
    std::fs::write(
        foreign.join("vendor.json"),
        format!(
            "{{\"kind\":\"meta-manifest-sha256\",\"runtime\":\"google.agy\",\"executable_sha256\":\"{shim_hash}\"}}"
        ),
    )
    .unwrap();
    std::fs::write(foreign.join("artifact"), R94_MUSE_SHIM).unwrap();
    let row = installed_candidate_row(&run_installed_candidate(
        &rig,
        &data,
        &shim,
        &list,
        Some(&foreign),
    ));
    assert_eq!(row["status"], "refused", "{row}");
    if bubblewrap_can_launch() {
        assert_eq!(row["reason"], "runtime_vendor_evidence_failed", "{row}");
        assert_eq!(row["field"], "vendor_evidence", "{row}");
    } else {
        assert_eq!(row["reason"], "runtime_version_unreadable", "{row}");
        assert_eq!(row["field"], "version", "{row}");
    }

    let hollow = rig.root.path().join("hollow");
    std::fs::create_dir(&hollow).unwrap();
    let row = installed_candidate_row(&run_installed_candidate(
        &rig,
        &data,
        &shim,
        &list,
        Some(&hollow),
    ));
    assert_eq!(row["status"], "refused", "{row}");
    if bubblewrap_can_launch() {
        assert_eq!(row["reason"], "runtime_vendor_evidence_failed", "{row}");
        assert_eq!(row["field"], "vendor_evidence", "{row}");
    } else {
        assert_eq!(row["reason"], "runtime_version_unreadable", "{row}");
        assert_eq!(row["field"], "version", "{row}");
    }
}

/// The stand-in as a turn: it writes down which of the project's settings it can read.
const PROBING_MUSE: &[u8] = b"#!/bin/sh
if [ \"$1\" = \"--version\" ]; then
echo \"muse 1.4.29\"
elif [ \"$1\" = \"exec\" ]; then
for f in AGENTS.md CLAUDE.md .claude/CLAUDE.md .mcp.json opencode.json .claude/settings.json .codex/config.toml; do
if [ -s \"$f\" ]; then echo \"$f\"; fi
done > probe-seen.txt
if [ -e opencode.json ] && [ -z \"$(cat opencode.json)\" ]; then echo empty-file-is-there >> probe-seen.txt; fi
echo '{\"payload\":{\"kind\":\"run_terminal\",\"terminal\":\"completed\",\"text\":\"done\"}}'
else
echo \"muse --json --disable-approval --yolo --trust-workspace --model --reasoning-effort --contributor-mode --session-id\"
fi
";

#[test]
fn real_iso_muse_turn_does_not_see_the_projects_own_settings() {
    let rig = rig();
    plant_muse_login(&rig.home);
    let data = rig.data.path().to_path_buf();
    plant_muse_login_in_data(&data);
    // The stand-in is a version of its own in the signed list, fetched as the program does.
    let (planted, _) = plant_fetched_muse(&data);
    let fetched_dir = planted.parent().unwrap();
    let dir = fetched_dir.with_file_name(
        fetched_dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .replace(MUSE_VERSION, R94_MUSE_VERSION),
    );
    std::fs::rename(fetched_dir, &dir).unwrap();
    let probe_binary = dir.join("muse");
    std::fs::write(&probe_binary, PROBING_MUSE).unwrap();
    let hash = sha256_hex(PROBING_MUSE);
    let receipt = dir.join("fetch-receipt.json");
    let mut row: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&receipt).unwrap()).unwrap();
    row["executable_sha256"] = hash.clone().into();
    row["version"] = R94_MUSE_VERSION.into();
    std::fs::write(&receipt, row.to_string()).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    let repo = rig.root.path().join("repo");
    for (path, text) in [
        ("AGENTS.md", "plain\n"),
        ("CLAUDE.md", "plain\n"),
        (".mcp.json", "{}"),
        ("opencode.json", "{}"),
        (".claude/settings.json", "{}"),
        (".codex/config.toml", "a = 1\n"),
    ] {
        let path = repo.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    std::os::unix::fs::symlink("../CLAUDE.md", repo.join(".claude/CLAUDE.md")).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["add", "-A"],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.test",
            "commit",
            "-qm",
            "base",
        ],
    ] {
        let done = std::process::Command::new("/usr/bin/git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .status()
            .unwrap();
        assert!(done.success(), "{args:?}");
    }
    let answers = write_answers(
        rig.root.path(),
        "muse.json",
        r#"{"useDefaults":true,"runtime":"meta.muse","environmentReady":true,"loginRuntimes":["meta.muse"]}"#,
    );
    let list = rig.root.path().join("muse-list.json");
    std::fs::write(&list, signed_muse_candidate_list(&sha256_hex(PROBING_MUSE))).unwrap();
    let host_path = std::env::var_os("PATH").unwrap_or_default();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let connect = listener.local_addr().unwrap().to_string();
    let wefton = |args: &[&str]| {
        let output = crate::harness::ext::wefton_command()
            .env_clear()
            .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
            .env(
                "PATH",
                format!("{}:{}", rig.bin.display(), host_path.to_string_lossy()),
            )
            .env("HOME", &rig.home)
            .env("WEFTON_LANG", "en")
            .env("WEFTON_CANARY_CONNECT", &connect)
            .env("WEFTON_TEST_RUNTIME_LIST", "lnx-d47-muse")
            .env(
                "WEFTON_RUNTIME_LIST_URL",
                format!("file://{}", list.display()),
            )
            .args(args)
            .arg("--data-dir")
            .arg(&data)
            .current_dir(&repo)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        println!(
            "{args:?}\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        output
    };
    let done = wefton(&[
        "setup",
        "--defaults",
        "--runtime",
        MUSE,
        "--runtime-binary",
        probe_binary.to_str().unwrap(),
        "--answers-file",
        answers.to_str().unwrap(),
        "--actor",
        "human:op",
        "--confirm",
    ]);
    assert!(done.status.success(), "setup");
    let context: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.join("context.json")).unwrap()).unwrap();
    println!("context {context}");
    let opened = wefton(&["project", "open", "--actor", "human:op"]);
    assert!(opened.status.success(), "project open");
    // This runtime takes no leader seat, and only a seat can ask: give the project one.
    {
        use crate::linux_prod_path::{close, compose, object, put, text};
        let mut services = compose(&data);
        let state = services.state_inputs().unwrap().state.clone();
        let project = state.store().list("projects", &|_| true).unwrap()[0]
            .id
            .clone();
        put(
            state.project_store(&project).unwrap(),
            "agents",
            SENDER,
            [
                ("projectId", text(&project)),
                ("name", text("lead")),
                ("runtimePluginId", text("openai.codex")),
                ("role", text("leader")),
                ("status", text("IDLE")),
                ("worktree", wefton_foundation::core_error::JsonValue::Null),
                ("modelId", text("gpt-5.6-terra")),
                ("effort", text("high")),
                (
                    "modelSelection",
                    object([("model", text("explicit")), ("effort", text("explicit"))]),
                ),
                ("createdAt", text("2026-01-01T00:00:00.000Z")),
            ],
        );
        close(&mut services);
    }
    let spawned = wefton(&[
        "agent",
        "spawn",
        "--name",
        "probe",
        "--role",
        "worker",
        "--runtime",
        MUSE,
        "--model",
        "muse-spark-1.3",
        "--effort",
        "high",
        "--task-title",
        "probe",
        "--task-text",
        "go",
        "--from",
        SENDER,
        "--actor",
        "human:op",
    ]);
    assert!(spawned.status.success(), "spawn");
    let spawned = last_json(&spawned);
    let turn = wefton(&[
        "session",
        "run",
        "--once",
        "--write",
        "--agent",
        spawned["agentId"].as_str().unwrap(),
        "--run-id",
        spawned["runId"].as_str().unwrap(),
        "--actor",
        "human:op",
    ]);
    assert!(turn.status.success(), "turn");
    let seen = find(&data.join("worktrees"), "probe-seen.txt").expect("the turn ran in a seat");
    assert_eq!(
        std::fs::read_to_string(seen).unwrap(),
        "AGENTS.md\nCLAUDE.md\n.claude/CLAUDE.md\nempty-file-is-there\n"
    );
}

fn find(folder: &Path, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(folder).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        if entry.file_name() == name {
            Some(path)
        } else if path.is_dir() {
            find(&path, name)
        } else {
            None
        }
    })
}
