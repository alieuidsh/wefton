#![cfg(target_os = "linux")]
//! `setup` lists human steps only
//! for the selected runtimes, the same rule `doctor` uses.
//!
//! Linux-only: the fixtures rely on the Unix `HOME/.codex` login layout,
//! executable-bit runtime shims on `PATH`, and the Linux-only
//! `platform_check` report path.
//!
//! Two kinds of test live here, split by what they need from the host:
//!
//! * The plain tests drive the real `wefton` binary with a PATH that holds no
//!   bubblewrap, so they behave the same on every host and cannot skip. They
//!   prove which human steps `setup` and `doctor` list; the sandbox faults of
//!   such a host are expected and are not asserted away. The success side
//!   (exit status and `ok` of a healthy setup) is proven in-process on a fake
//!   host by `setup_real_tests::d42_selected_steps`.
//! * `real_iso_d42_*` runs a full real setup through a real sandbox. It is
//!   named `real_iso_` so the gate's test split runs it on the vm host (part
//!   B2) and skips it where no working bubblewrap exists (part A); it never
//!   skips itself: without bubblewrap it fails, naming the precondition.
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use wefton_testkit::snapshot_tempdir::{SnapshotTempDir, snapshot_tempdir};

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

fn plant_executable(dir: &Path, name: &str) {
    let path = dir.join(name);
    std::fs::write(&path, b"#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn plant_codex_login(home: &Path) {
    let dir = home.join(".codex");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("auth.json"), b"{\"fixture\":true}").unwrap();
}

fn plant_codex_login_in_data(data: &Path) {
    let logins = data.join("logins");
    let dir = logins.join("openai.codex");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&logins, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let auth = dir.join("auth.json");
    std::fs::write(&auth, b"{\"fixture\":true}").unwrap();
    std::fs::set_permissions(&auth, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// The rig bin dir only: no bubblewrap on PATH, so the canary reports
/// `bwrap_missing` on every host and the run never starts a sandbox.
fn run_wefton(rig: &Rig, args: &[&str], data: &Path) -> Output {
    run_wefton_on(rig, args, data, &rig.bin.display().to_string())
}

/// A live loopback listener so the sandbox canary's outbound check can
/// succeed; `path` decides whether bubblewrap is found.
fn run_wefton_on(rig: &Rig, args: &[&str], data: &Path, path: &str) -> Output {
    run_wefton_extra(rig, args, data, path, &[])
}

fn run_wefton_extra(
    rig: &Rig,
    args: &[&str],
    data: &Path,
    path: &str,
    extra: &[(&str, &str)],
) -> Output {
    run_wefton_extra_full(rig, args, data, path, extra, "en", None)
}

/// `run_wefton_extra` with a language and an optional stderr file: with
/// a file, stderr streams there while the child runs (for tests that
/// watch the screen before the transfer), and `output.stderr` is empty.
fn run_wefton_extra_full(
    rig: &Rig,
    args: &[&str],
    data: &Path,
    path: &str,
    extra: &[(&str, &str)],
    lang: &str,
    stderr_path: Option<&Path>,
) -> Output {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let connect = listener.local_addr().unwrap().to_string();
    let mut command = crate::harness::ext::wefton_command();
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", path)
        .env("HOME", &rig.home)
        .env("WEFTON_LANG", lang)
        .env("WEFTON_TEST_FETCH_TABLE", "loopback-only")
        .env("WEFTON_CANARY_CONNECT", &connect)
        .env(
            "WEFTON_TEST_NPM_FIXTURE",
            rig.root.path().join("npm-fixture"),
        );
    for (key, value) in extra {
        command.env(key, value);
    }
    if let Some(path) = stderr_path {
        command.stderr(std::fs::File::create(path).unwrap());
    }
    command
        .args(args)
        .arg("--data-dir")
        .arg(data)
        .current_dir(&rig.home)
        .stdin(std::process::Stdio::null());
    let output = if stderr_path.is_some() {
        // The notice-order test directs stderr to the loopback gate.
        command.output().unwrap()
    } else {
        crate::harness::ext::run_command_timeout(&mut command, std::time::Duration::from_secs(90))
            .unwrap()
    };
    drop(listener);
    output
}

fn setup_args(answers: &Path) -> Vec<String> {
    // No `--defaults`: the front refuses it combined with `--answers-file`.
    vec![
        "setup".to_owned(),
        "--no-project".to_owned(),
        "--machine".to_owned(),
        "--answers-file".to_owned(),
        answers.to_str().unwrap().to_owned(),
        "--confirm".to_owned(),
    ]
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

fn human_steps(report: &serde_json::Value) -> Vec<serde_json::Value> {
    report["human_steps"].as_array().unwrap().clone()
}

fn fault_codes(report: &serde_json::Value) -> Vec<String> {
    report["platform_faults"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["code"].as_str().unwrap().to_owned())
        .collect()
}

fn write_answers(root: &Path, name: &str, body: &str) -> PathBuf {
    let path = root.join(name);
    std::fs::write(&path, body).unwrap();
    path
}

/// A fixture codex install the sign-in front can verify: the shim reports a
/// version newer than every signed row, and a `LocalVerified` admission for
/// its hash is pre-planted so the front admits it without the reviewed binary.
const CODEX_VERSION: &str = "0.171.0";
const CODEX_SHIM: &[u8] = b"#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = \"models\" ]; then\n    echo '{\"models\":[{\"slug\":\"gpt-5\",\"display_name\":\"GPT-5\"}]}'\n    exit 0\n  fi\ndone\necho 0.171.0\n";
const HELPER_SHIM: &[u8] = b"#!/bin/sh\n# unused fixture companion\nexit 99\n";

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn plant_verified_codex(rig: &Rig, data: &Path) -> PathBuf {
    use wefton_contracts::runtime_list::admissions::{
        LocalAdmission, LocalKind, VendorEvidence, render_admissions,
    };
    // The vendor package, laid out as npm installs it in its own folder; the
    // shim on PATH is the same file.
    let package = rig.root.path().join("codex-package");
    let codex = package.join("bin/codex");
    std::fs::create_dir_all(codex.parent().unwrap()).unwrap();
    for shim in [&codex, &rig.bin.join("codex")] {
        std::fs::write(shim, CODEX_SHIM).unwrap();
        std::fs::set_permissions(shim, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let version_file = format!("{{\"name\":\"@openai/codex\",\"version\":\"{CODEX_VERSION}\"}}");
    std::fs::write(package.join("codex-package.json"), &version_file).unwrap();
    let mut packaged: Vec<(String, Vec<u8>)> = vec![
        ("bin/codex".into(), CODEX_SHIM.to_vec()),
        ("codex-package.json".into(), version_file.into_bytes()),
    ];
    // Template helper companions, resolved relative to the install root
    // exactly like the product resolves them.
    let mut helpers = Vec::new();
    for relpath in [
        "bin/codex-code-mode-host",
        "codex-resources/bwrap",
        "codex-path/rg",
    ] {
        let file = package.join(relpath);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, HELPER_SHIM).unwrap();
        packaged.push((relpath.to_owned(), HELPER_SHIM.to_vec()));
        helpers.push(wefton_contracts::runtime_list::admissions::AdmittedHelper {
            name: file.file_name().unwrap().to_str().unwrap().to_owned(),
            relpath: relpath.to_owned(),
            sha256: sha256_hex(HELPER_SHIM),
        });
    }
    let machine_id = std::fs::read_to_string("/etc/machine-id")
        .unwrap()
        .trim()
        .to_ascii_lowercase();
    let admission = LocalAdmission {
        runtime_id: "openai.codex".into(),
        version: CODEX_VERSION.into(),
        os: "linux".into(),
        arch: std::env::consts::ARCH.into(),
        admission: LocalKind::LocalVerified,
        executable_sha256: sha256_hex(CODEX_SHIM),
        helpers,
        protocol_id: "openai.codex.app-server.v2".into(),
        contract_digest: "c".repeat(64),
        vendor_evidence: Some(VendorEvidence {
            kind: "npm-registry-signature".into(),
            package: "@openai/codex".into(),
            npm_platform_version: format!("{CODEX_VERSION}-linux-fixture"),
            integrity: "sha512-fixture".into(),
            keyid: "fixture".into(),
            signature: "fixture".into(),
        }),
        data_dir_identity: data.canonicalize().unwrap().to_str().unwrap().to_owned(),
        machine_id: Some(machine_id),
        actor: "human:fixture".into(),
        confirmed_warning: None,
        snapshot: None,
        admitted_at: "2026-01-01T00:00:00Z".into(),
    };
    std::fs::create_dir_all(data.join("runtimes")).unwrap();
    std::fs::write(
        data.join("runtimes/local-admissions.json"),
        render_admissions(&[admission]),
    )
    .unwrap();
    // Setup checks the vendor's signed package again before it runs the
    // kept runtime; the registry answers from a local fixture signed by a
    // test key (debug builds only), so nothing is downloaded.
    serve_npm_fixture(&rig.root.path().join("npm-fixture"), &packaged);
    codex
}

fn serve_npm_fixture(dir: &Path, files: &[(String, Vec<u8>)]) {
    use base64::Engine as _;
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair as _};
    use sha2::{Digest, Sha512};
    std::fs::create_dir_all(dir).unwrap();
    let mut builder = tar::Builder::new(Vec::new());
    for (relpath, bytes) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o755);
        header.set_entry_type(tar::EntryType::Regular);
        builder
            .append_data(
                &mut header,
                format!("package/vendor/x86_64-unknown-linux-musl/{relpath}"),
                bytes.as_slice(),
            )
            .unwrap();
    }
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    std::io::Write::write_all(&mut gz, &builder.into_inner().unwrap()).unwrap();
    let tarball = gz.finish().unwrap();
    let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    let integrity = format!("sha512-{}", b64(&Sha512::digest(&tarball)));
    let platform_version = format!("{CODEX_VERSION}-linux-x64");
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
    let key =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let message = format!("@openai/codex@{platform_version}:{integrity}");
    let signature = key.sign(&rng, message.as_bytes()).unwrap();
    std::fs::write(
        dir.join("key.spki"),
        wefton_contracts::runtime_list::verify::p256_spki_from_point(key.public_key().as_ref()),
    )
    .unwrap();
    let registry = "https://registry.npmjs.org/@openai/codex";
    let tarball_url = format!("{registry}/-/codex-{platform_version}.tgz");
    let document = serde_json::json!({
        "name": "@openai/codex",
        "version": platform_version,
        "dist": {
            "integrity": integrity,
            "tarball": tarball_url,
            "signatures": [{"keyid": "wefton-test-npm-fixture", "sig": b64(signature.as_ref())}],
        },
    });
    let named = |url: &str| dir.join(sha256_hex(url.as_bytes()));
    std::fs::write(
        named(&format!("{registry}/{platform_version}")),
        serde_json::to_vec(&document).unwrap(),
    )
    .unwrap();
    std::fs::write(named(&tarball_url), tarball).unwrap();
}

/// Full real setup with only a signed-in Codex selected. Needs a working
/// bubblewrap and a root-owned /usr; where it has none it FAILS with the
/// precondition named, it never passes without proving success.
#[test]
fn real_iso_d42_selected_signed_in_codex_setup_succeeds_with_no_human_steps() {
    let host_path = "/usr/local/bin:/usr/bin:/bin";
    let bwrap_ok = Command::new("bwrap")
        .env("PATH", host_path)
        .args([
            "--ro-bind",
            "/",
            "/",
            "--unshare-pid",
            "--unshare-net",
            "--",
            "/usr/bin/true",
        ])
        .status()
        .is_ok_and(|status| status.success());
    assert!(
        bwrap_ok,
        "real_iso_d42 requires a working bubblewrap on PATH ({host_path}) and a host \
         where it may create namespaces; this host has none, so the real setup cannot \
         be proven here (the gate split runs real_iso_ tests on the vm host only)"
    );
    let rig = rig();
    let data = rig.data.path().to_path_buf();
    plant_codex_login_in_data(&data);
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    let codex = plant_verified_codex(&rig, &data);
    let answers = write_answers(
        rig.root.path(),
        "codex.json",
        r#"{"useDefaults":true,"runtime":"openai.codex","environmentReady":true,"loginRuntimes":["openai.codex"]}"#,
    );
    // As in the manual repro, the pinned runtime binary is handed to setup
    // explicitly and the front runs under an actor.
    let mut args = setup_args(&answers);
    args.push("--runtime-binary".to_owned());
    args.push(codex.to_str().unwrap().to_owned());
    args.push("--actor".to_owned());
    args.push("human:fixture".to_owned());
    args.push("--login-volume".to_owned());
    args.push(rig.home.join(".codex").to_str().unwrap().to_owned());
    args.push("--login-file".to_owned());
    args.push("auth.json".to_owned());
    args.push("--login-not-before".to_owned());
    args.push("0".to_owned());
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let path = format!("{}:{host_path}", rig.bin.display());
    let output = run_wefton_on(&rig, &arg_refs, &data, &path);
    let report = last_json(&output);
    assert_eq!(
        fault_codes(&report),
        Vec::<String>::new(),
        "a healthy host reports no fault: {report}"
    );
    assert!(
        output.status.success(),
        "setup itself succeeds: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        report["ok"], true,
        "successful setup reports ok:true: {report}"
    );
    assert!(
        human_steps(&report).is_empty(),
        "only codex is selected and it is signed in: {report}"
    );
}

#[test]
fn d42_only_the_two_selected_programs_need_downloads() {
    let rig = rig();
    plant_executable(&rig.bin, "codex");
    plant_executable(&rig.bin, "copilot");
    let data = rig.data.path().to_path_buf();
    plant_codex_login_in_data(&data);
    let answers = write_answers(
        rig.root.path(),
        "codex-copilot.json",
        r#"{"useDefaults":true,"runtime":"openai.codex","loginRuntimes":["openai.codex","github.copilot"]}"#,
    );
    let args = setup_args(&answers);
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let report = last_json(&run_wefton(&rig, &arg_refs, &data));
    let steps = human_steps(&report);
    assert_eq!(steps.len(), 2, "{report}");
    assert!(
        steps
            .iter()
            .all(|step| step["code"] == "runtime_binary_unavailable")
    );
    let copilot = steps
        .iter()
        .find(|step| step["detail"].as_str().unwrap().contains("github.copilot"))
        .unwrap();
    let next = copilot["next"].as_str().unwrap();
    assert_eq!(
        next,
        format!(
            "wefton setup fetch --runtime github.copilot --data-dir {}",
            data.display()
        )
    );
    assert!(!copilot.to_string().contains("wefton login copilot"));
}

#[test]
fn d42_retired_cursor_is_never_probed() {
    let rig = rig();
    let data = rig.data.path().to_path_buf();
    let answers = write_answers(
        rig.root.path(),
        "cursor.json",
        r#"{"useDefaults":true,"runtime":"cursor.cursor"}"#,
    );
    let args = setup_args(&answers);
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let report = last_json(&run_wefton(&rig, &arg_refs, &data));
    let steps = human_steps(&report);
    assert!(
        steps.iter().all(|step| {
            !step["detail"]
                .as_str()
                .unwrap_or_default()
                .contains("cursor")
        }),
        "retired cursor is never probed: {report}"
    );
    assert!(
        steps.is_empty(),
        "a retired-only selection probes nothing: {report}"
    );
}

#[test]
fn d42_setup_and_doctor_agree_on_human_steps_for_the_same_data_dir() {
    let rig = rig();
    plant_executable(&rig.bin, "codex");
    let data = rig.data.path().to_path_buf();
    plant_codex_login_in_data(&data);
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    // A committed setup state in exactly the shape the setup front writes:
    // the selected runtime lives under `answers`.
    std::fs::write(
        data.join("context.json"),
        format!(
            "{{\"installed_command\":\"test\",\"dataDir\":{},\"answers\":{{\"runtime\":\"openai.codex\",\"loginRuntimes\":[]}}}}",
            serde_json::to_string(&data).unwrap(),
        ),
    )
    .unwrap();
    let answers = write_answers(
        rig.root.path(),
        "codex.json",
        r#"{"useDefaults":true,"runtime":"openai.codex"}"#,
    );
    let args = setup_args(&answers);
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let setup_report = last_json(&run_wefton(&rig, &arg_refs, &data));
    let doctor_report = last_json(&run_wefton(&rig, &["doctor", "--no-canary"], &data));
    assert_eq!(
        setup_report["human_steps"], doctor_report["human_steps"],
        "setup and doctor report the same human steps: setup={setup_report} doctor={doctor_report}"
    );
    assert_eq!(
        setup_report["platform_advisories"], doctor_report["platform_advisories"],
        "setup and doctor give the same advice when neither has a live canary result"
    );
    assert_eq!(
        human_steps(&setup_report)[0]["code"],
        "runtime_binary_unavailable",
        "{setup_report}"
    );
}

// Setup never signs in by itself; it only detects the login
// file on disk. The sign-in step therefore names the file it saw instead
// of claiming a sign-in happened. A real setup like its sibling below,
// so `real_iso_` for the sandbox host.
#[test]
fn real_iso_d42_signin_step_names_the_file_it_saw() {
    let host_path = std::env::var("PATH").unwrap_or_default();
    let bwrap_ok = std::process::Command::new("bwrap")
        .args([
            "--ro-bind",
            "/",
            "/",
            "--unshare-pid",
            "--unshare-net",
            "--",
            "/usr/bin/true",
        ])
        .status()
        .is_ok_and(|status| status.success());
    assert!(
        bwrap_ok,
        "real_iso_d42 requires a working bubblewrap on PATH ({host_path}) and a host \
         where it may create namespaces; this host has none, so the real setup cannot \
         be proven here (the gate split runs real_iso_ tests on the vm host only)"
    );
    let rig = rig();
    let data = rig.data.path().to_path_buf();
    plant_codex_login_in_data(&data);
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    let codex = plant_verified_codex(&rig, &data);
    // No context.json: a first setup, where the sign-in is only detected,
    // never performed.
    let answers = write_answers(
        rig.root.path(),
        "codex.json",
        r#"{"useDefaults":true,"runtime":"openai.codex","environmentReady":true,"loginRuntimes":["openai.codex"]}"#,
    );
    let mut args = setup_args(&answers);
    args.push("--runtime-binary".to_owned());
    args.push(codex.to_str().unwrap().to_owned());
    args.push("--actor".to_owned());
    args.push("human:fixture".to_owned());
    args.push("--login-volume".to_owned());
    args.push(rig.home.join(".codex").to_str().unwrap().to_owned());
    args.push("--login-file".to_owned());
    args.push("auth.json".to_owned());
    args.push("--login-not-before".to_owned());
    args.push("0".to_owned());
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let path = format!("{}:{host_path}", rig.bin.display());
    let output = run_wefton_on(&rig, &arg_refs, &data, &path);
    let report = last_json(&output);
    assert!(
        output.status.success(),
        "setup itself succeeds: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let signin = report["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| step["step"] == "signin")
        .unwrap();
    assert_eq!(
        signin["ok"], true,
        "a detected login file signs the step off: {report}"
    );
    assert_eq!(
        signin["detail"], "sign-in file found",
        "setup only saw a file, so it names a file: {report}"
    );
}

// First use fetches only the selected vendor from the loopback fixture,
// reports the checked version, size and location, and leaves the user’s
// newer program outside PATH byte-identical.
mod first_use_loopback {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    const INSTALLED: &str = "9.9.9";

    fn sri(bytes: &[u8]) -> String {
        use base64::Engine as _;
        use sha2::{Digest, Sha512};
        format!(
            "sha512-{}",
            base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes))
        )
    }

    fn tarball(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (name, content) in entries {
            let mut header = tar::Header::new_ustar();
            header.set_size(content.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, format!("package/{name}"), *content)
                .unwrap();
        }
        let raw = builder.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(&raw).unwrap();
        gz.finish().unwrap()
    }

    /// The ordering gate: the server watches the child's screen and
    /// records whether the download words were already there before it
    /// read the request's first byte.
    struct ReadGate {
        screen: std::path::PathBuf,
        needle: String,
        noticed: AtomicBool,
    }

    struct LoopServer {
        port: u16,
        hits: Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
        worker: Option<std::thread::JoinHandle<()>>,
    }

    impl LoopServer {
        fn start(body: Vec<u8>) -> Self {
            Self::start_with(body, 200, None)
        }

        fn start_failing() -> Self {
            Self::start_with(Vec::new(), 503, None)
        }

        fn start_gated(body: Vec<u8>, gate: Arc<ReadGate>) -> Self {
            Self::start_with(body, 200, Some(gate))
        }

        fn start_with(body: Vec<u8>, status: u16, gate: Option<Arc<ReadGate>>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let port = listener.local_addr().unwrap().port();
            let hits = Arc::new(AtomicUsize::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let hits_moved = hits.clone();
            let stop_moved = stop.clone();
            let worker = std::thread::spawn(move || {
                let mut scratch = [0u8; 4096];
                while !stop_moved.load(Ordering::SeqCst) {
                    let Ok((mut stream, _)) = listener.accept() else {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                        continue;
                    };
                    // Gated: watch the screen first, and only then read
                    // the request. A notice printed after the transfer
                    // could never be seen here.
                    if let Some(gate) = gate.as_ref() {
                        for _ in 0..2000 {
                            let screen = std::fs::read_to_string(&gate.screen).unwrap_or_default();
                            if screen.contains(&gate.needle) {
                                gate.noticed.store(true, Ordering::SeqCst);
                                break;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(10));
                        }
                    }
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(5)));
                    let _ = stream.read(&mut scratch);
                    let line = if status == 200 {
                        "HTTP/1.1 200 OK"
                    } else {
                        "HTTP/1.1 503 Service Unavailable"
                    };
                    let head = format!(
                        "{line}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&body);
                    hits_moved.fetch_add(1, Ordering::SeqCst);
                }
            });
            Self {
                port,
                hits,
                stop,
                worker: Some(worker),
            }
        }
    }

    impl Drop for LoopServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }

    fn bwrap_works() -> bool {
        let host_path = std::env::var("PATH").unwrap_or_default();
        let ok = Command::new("bwrap")
            .args([
                "--ro-bind",
                "/",
                "/",
                "--unshare-pid",
                "--unshare-net",
                "--",
                "/usr/bin/true",
            ])
            .status()
            .is_ok_and(|status| status.success());
        assert!(
            ok,
            "real_iso_d42 needs a working bubblewrap on PATH ({host_path})"
        );
        true
    }

    #[test]
    fn real_iso_d42_first_use_fetch_notices_and_leaves_install_untouched() {
        bwrap_works();
        let rig = super::rig();
        plant_codex_login(&rig.home);
        let data = rig.data.path().to_path_buf();
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
        plant_verified_codex(&rig, &data);
        // Watch actual opens, including a read for hashing that never starts
        // the program. Keep a valid Codex on PATH so discovery would win.
        use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
        let watcher = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).unwrap();
        for dir in [
            &rig.bin,
            &rig.home.join("bin"),
            &rig.home.join(".local/bin"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
            for tool in ["codex", "muse", "copilot", "grok", "antigravity", "pi"] {
                if !dir.join(tool).exists() {
                    plant_executable(dir, tool);
                }
                inotify::add_watch(&watcher, dir.join(tool), WatchFlags::OPEN).unwrap();
            }
        }
        let tools = rig.root.path().join("tools");
        std::fs::create_dir(&tools).unwrap();
        for tool in ["bwrap", "git", "id"] {
            let target = std::path::Path::new("/usr/bin").join(tool);
            assert!(target.is_file(), "host tool missing: {}", target.display());
            std::os::unix::fs::symlink(&target, tools.join(tool)).unwrap();
        }
        // The checked 0.171.0 tarball, byte-identical to the admitted
        // tree: the same five files the planter serves, so the probe
        // admits the fetched copy exactly like the pinned one.
        let version_file =
            format!("{{\"name\":\"@openai/codex\",\"version\":\"{CODEX_VERSION}\"}}");
        let body = tarball(&[
            ("bin/codex", CODEX_SHIM),
            ("codex-package.json", version_file.as_bytes()),
            ("bin/codex-code-mode-host", HELPER_SHIM),
            ("codex-resources/bwrap", HELPER_SHIM),
            ("codex-path/rg", HELPER_SHIM),
        ]);
        let server = LoopServer::start(body.clone());
        let table = serde_json::json!([{
            "runtime_id": "openai.codex",
            "channel": "stable",
            "version": CODEX_VERSION,
            "source_kind": "npm_tarball",
            "artifacts": [{
                "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
                "url": format!("http://127.0.0.1:{}/codex.tgz", server.port),
                "sri": sri(&body),
                "triple": "x86_64-unknown-linux-gnu",
                "windows": false,
                "max_bytes": 1u64 << 20,
                "entry": "bin/codex",
            }],
        }])
        .to_string();
        let table_file = rig.root.path().join("fetch-table.json");
        std::fs::write(&table_file, &table).unwrap();
        let answers = write_answers(
            rig.root.path(),
            "codex.json",
            r#"{"useDefaults":true,"runtime":"openai.codex","environmentReady":true,"loginRuntimes":["openai.codex"]}"#,
        );
        let mut args = setup_args(&answers);
        // The drill's cure command: select the runtime on argv, with no
        // binary pinned, so the first use fetches the checked copy.
        args.push("--runtime".to_owned());
        args.push("openai.codex".to_owned());
        args.push("--actor".to_owned());
        args.push("human:fixture".to_owned());
        args.push("--login-volume".to_owned());
        args.push(rig.home.join(".codex").to_str().unwrap().to_owned());
        args.push("--login-file".to_owned());
        args.push("auth.json".to_owned());
        args.push("--login-not-before".to_owned());
        args.push("0".to_owned());
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let path = format!("{}:{}", rig.bin.display(), tools.display());
        let unchosen = run_wefton_extra(
            &rig,
            &["setup", "--no-project", "--json"],
            &data,
            &path,
            &[("WEFTON_TEST_FETCH_TABLE", table_file.to_str().unwrap())],
        );
        assert_eq!(server.hits.load(Ordering::SeqCst), 0);
        assert_eq!(last_json(&unchosen)["vendors"], serde_json::json!([]));
        let output = run_wefton_extra(
            &rig,
            &arg_refs,
            &data,
            &path,
            &[("WEFTON_TEST_FETCH_TABLE", table_file.to_str().unwrap())],
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        // Before anything is loaded: no checked copy is installed; the
        // planned copy (what, version, size, source); the installed
        // program is not touched. Nothing is claimed in use yet.
        for needle in [
            "no checked copy of openai.codex is installed",
            &format!("fetching {CODEX_VERSION}"),
            "up to 1 MB",
            &format!("from http://127.0.0.1:{}/codex.tgz", server.port),
            "not touched",
        ] {
            assert!(
                stderr.contains(needle),
                "stderr names no unchecked install:\n{stderr}\nstdout:\n{stdout}"
            );
        }
        // Afterwards one line names the copy in use, after the notice.
        let notice_at = stderr.find("no checked copy of").unwrap();
        let in_use = format!("using wefton-fetched openai.codex {CODEX_VERSION}");
        let use_at = stderr.find(&in_use);
        assert!(
            use_at.is_some_and(|at| at > notice_at),
            "no in-use line after the notice:\n{stderr}\nstdout:\n{stdout}"
        );
        assert!(stderr.contains("190 to 410 MB"), "{stderr}");
        let vendors = last_json(&output)["vendors"].clone();
        assert_eq!(vendors.as_array().unwrap().len(), 1, "{vendors}");
        assert_eq!(vendors[0]["runtime"], "openai.codex");
        let again = run_wefton_extra(
            &rig,
            &arg_refs,
            &data,
            &path,
            &[("WEFTON_TEST_FETCH_TABLE", table_file.to_str().unwrap())],
        );
        assert!(again.status.success(), "{again:?}");
        assert_eq!(
            server.hits.load(Ordering::SeqCst),
            1,
            "one download across two runs"
        );
        for words in [
            &["login", "status", "--json"][..],
            &["doctor", "--no-canary", "--json"][..],
            &["setup", "fetch", "--check", "--json"][..],
        ] {
            let result = run_wefton_extra(
                &rig,
                words,
                &data,
                &path,
                &[("WEFTON_TEST_FETCH_TABLE", table_file.to_str().unwrap())],
            );
            assert!(!result.stdout.is_empty(), "{words:?} {result:?}");
        }
        let mut buffer = [std::mem::MaybeUninit::uninit(); 4096];
        let mut events = inotify::Reader::new(watcher, &mut buffer);
        assert!(
            matches!(events.next(), Err(rustix::io::Errno::AGAIN)),
            "a personal vendor program was opened"
        );
        // Positive control: naming a different, unverified program really
        // opens it. A cached copy must not silently override that refusal.
        let other = rig.home.join("bin/codex");
        let mut named = arg_refs.clone();
        named.extend(["--runtime-binary", other.to_str().unwrap()]);
        let refused = run_wefton_extra(
            &rig,
            &named,
            &data,
            &path,
            &[("WEFTON_TEST_FETCH_TABLE", table_file.to_str().unwrap())],
        );
        assert!(!refused.status.success(), "{refused:?}");
        assert_eq!(server.hits.load(Ordering::SeqCst), 1);
        assert!(
            events.next().is_ok(),
            "the detector missed the planted open"
        );
        let placed = data
            .join("runtimes")
            .join("fetched")
            .join("openai.codex")
            .join(format!(
                "{CODEX_VERSION}-{}-{}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ))
            .join("extracted")
            .join("bin")
            .join("codex");
        assert!(
            placed.is_file(),
            "checked copy not placed beside the install:\n{stderr}\nstdout:\n{stdout}"
        );
        assert!(
            server.hits.load(Ordering::SeqCst) >= 1,
            "nothing was fetched from loopback"
        );
        assert!(
            output.status.success(),
            "setup itself succeeds: stdout={stdout} stderr={stderr}"
        );
    }

    /// The undiscovered-install drill without a server: the rig, the
    /// tarball the server would serve, and the setup argv. Each test
    /// starts its own loopback server, writes its table, and runs.
    struct UndiscoveredDrill {
        rig: super::Rig,
        data: std::path::PathBuf,
        path: String,
        body: Vec<u8>,
        args: Vec<String>,
    }

    impl UndiscoveredDrill {
        fn setup() -> Self {
            bwrap_works();
            let rig = super::rig();
            plant_codex_login(&rig.home);
            let data = rig.data.path().to_path_buf();
            std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
            plant_verified_codex(&rig, &data);
            std::fs::remove_file(rig.bin.join("codex")).unwrap();
            let cellar = rig.root.path().join("cellar");
            std::fs::create_dir(&cellar).unwrap();
            let installed = format!("#!/bin/sh\necho {INSTALLED}\n");
            std::fs::write(cellar.join("codex"), &installed).unwrap();
            let tools = rig.root.path().join("tools");
            std::fs::create_dir(&tools).unwrap();
            for tool in ["bwrap", "git", "id"] {
                let target = std::path::Path::new("/usr/bin").join(tool);
                assert!(target.is_file(), "host tool missing: {}", target.display());
                std::os::unix::fs::symlink(&target, tools.join(tool)).unwrap();
            }
            let version_file =
                format!("{{\"name\":\"@openai/codex\",\"version\":\"{CODEX_VERSION}\"}}");
            let body = tarball(&[
                ("bin/codex", CODEX_SHIM),
                ("codex-package.json", version_file.as_bytes()),
                ("bin/codex-code-mode-host", HELPER_SHIM),
                ("codex-resources/bwrap", HELPER_SHIM),
                ("codex-path/rg", HELPER_SHIM),
            ]);
            let answers = write_answers(
                rig.root.path(),
                "codex.json",
                r#"{"useDefaults":true,"runtime":"openai.codex","environmentReady":true,"loginRuntimes":["openai.codex"]}"#,
            );
            let mut args = setup_args(&answers);
            args.push("--runtime".to_owned());
            args.push("openai.codex".to_owned());
            args.push("--actor".to_owned());
            args.push("human:fixture".to_owned());
            args.push("--login-volume".to_owned());
            args.push(rig.home.join(".codex").to_str().unwrap().to_owned());
            args.push("--login-file".to_owned());
            args.push("auth.json".to_owned());
            args.push("--login-not-before".to_owned());
            args.push("0".to_owned());
            let path = format!("{}:{}", rig.bin.display(), tools.display());
            Self {
                rig,
                data,
                path,
                body,
                args,
            }
        }

        fn table_file(&self, port: u16) -> std::path::PathBuf {
            let table = serde_json::json!([{
                "runtime_id": "openai.codex",
                "channel": "stable",
                "version": CODEX_VERSION,
                "source_kind": "npm_tarball",
                "artifacts": [{
                    "os": std::env::consts::OS,
                    "arch": std::env::consts::ARCH,
                    "url": format!("http://127.0.0.1:{port}/codex.tgz"),
                    "sri": sri(&self.body),
                    "triple": "x86_64-unknown-linux-gnu",
                    "windows": false,
                    "max_bytes": 1u64 << 20,
                    "entry": "bin/codex",
                }],
            }])
            .to_string();
            let table_file = self.rig.root.path().join("fetch-table.json");
            std::fs::write(&table_file, &table).unwrap();
            table_file
        }
    }

    // The word about a download comes before the
    // download — also when it then breaks off. The server answers 503;
    // stderr still names what, version, size and source, then says the
    // transfer failed and nothing was installed.
    #[test]
    fn real_iso_d42_first_use_fetch_breakoff_still_notices() {
        for lang in ["en", "zh-TW"] {
            let drill = UndiscoveredDrill::setup();
            let server = LoopServer::start_failing();
            let table_file = drill.table_file(server.port);
            let arg_refs: Vec<&str> = drill.args.iter().map(String::as_str).collect();
            let output = run_wefton_extra_full(
                &drill.rig,
                &arg_refs,
                &drill.data,
                &drill.path,
                &[("WEFTON_TEST_FETCH_TABLE", table_file.to_str().unwrap())],
                lang,
                None,
            );
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                server.hits.load(Ordering::SeqCst) >= 1,
                "[{lang}] nothing was asked from loopback"
            );
            assert!(
                !output.status.success(),
                "[{lang}] a broken transfer must not succeed: stdout={stdout} stderr={stderr}"
            );
            let needles: &[String] = if lang == "en" {
                &[
                    "no checked copy of openai.codex is installed".into(),
                    format!("fetching {CODEX_VERSION}"),
                    "up to 1 MB".into(),
                    format!("from http://127.0.0.1:{}/codex.tgz", server.port),
                    format!("fetching openai.codex {CODEX_VERSION} failed"),
                    "Nothing was installed".into(),
                    "wefton setup --runtime openai.codex --runtime-binary".into(),
                    "not touched".into(),
                ]
            } else {
                &[
                    "沒有已安裝的已檢查副本".into(),
                    format!("正在下載 {CODEX_VERSION}"),
                    "至多 1 MB".into(),
                    format!("來自 http://127.0.0.1:{}/codex.tgz", server.port),
                    format!("下載 openai.codex {CODEX_VERSION} 失敗"),
                    "未安裝任何副本".into(),
                    "wefton setup --runtime openai.codex --runtime-binary".into(),
                    "不會被更動".into(),
                ]
            };
            for needle in needles {
                assert!(
                    stderr.contains(needle),
                    "[{lang}] stderr names no broken download ({needle}):\n{stderr}\nstdout:\n{stdout}"
                );
            }
            assert!(
                !stderr.contains("using wefton-fetched"),
                "[{lang}] a broken transfer claims no copy in use:\n{stderr}"
            );
            // Nothing was placed beside the install either.
            assert!(
                !drill
                    .data
                    .join("runtimes")
                    .join("fetched")
                    .join("openai.codex")
                    .join(format!(
                        "{CODEX_VERSION}-{}-{}",
                        std::env::consts::OS,
                        std::env::consts::ARCH
                    ))
                    .exists(),
                "[{lang}] a broken transfer placed a copy:\n{stderr}"
            );
        }
    }

    // The download words reach the screen before the
    // server reads the request's first byte. The server watches the
    // child's stderr and only then reads; a notice printed after the
    // transfer could never be seen there.
    #[test]
    fn real_iso_d42_first_use_fetch_notice_precedes_the_request() {
        let drill = UndiscoveredDrill::setup();
        let screen = drill.rig.root.path().join("screen.log");
        std::fs::write(&screen, "").unwrap();
        let gate = Arc::new(ReadGate {
            screen: screen.clone(),
            needle: format!("fetching {CODEX_VERSION}"),
            noticed: AtomicBool::new(false),
        });
        let server = LoopServer::start_gated(drill.body.clone(), gate.clone());
        let table_file = drill.table_file(server.port);
        let arg_refs: Vec<&str> = drill.args.iter().map(String::as_str).collect();
        let output = run_wefton_extra_full(
            &drill.rig,
            &arg_refs,
            &drill.data,
            &drill.path,
            &[("WEFTON_TEST_FETCH_TABLE", table_file.to_str().unwrap())],
            "en",
            Some(&screen),
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = std::fs::read_to_string(&screen).unwrap();
        assert!(
            gate.noticed.load(Ordering::SeqCst),
            "the notice was not on the screen before the request was read:\n{stderr}\nstdout:\n{stdout}"
        );
        assert!(
            server.hits.load(Ordering::SeqCst) >= 1,
            "nothing was fetched from loopback"
        );
        assert!(
            output.status.success(),
            "setup itself succeeds: stdout={stdout} stderr={stderr}"
        );
    }
}
