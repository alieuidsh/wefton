//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;
use wefton_testkit::snapshot_tempdir::{SnapshotTempDir, snapshot_tempdir};

const MUSE: &str = "meta.muse";
const CODEX: &str = "openai.codex";
const NOT_SUPPLIED: &str = "runtime binary not supplied";
const MUSE_VERSION: &str = "1.4.28-R10562.1";
const MUSE_SRI: &str = "sha512-vzxOPeBqvEunmqG4pn0qrITetpxlpHdizlaRFL3KusqW7570rl7Dab8K4E7gIM9gRxvp7f2XY6viKzvMjkne5w==";
const MUSE_SHIM: &[u8] = b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\necho \"muse 1.4.28-R10562.1\"\nelse\necho \"muse --json --disable-approval --yolo --trust-workspace --model --reasoning-effort --contributor-mode --session-id\"\nfi\n";
const CODEX_VERSION: &str = "0.171.0";

macro_rules! schema_fixture {
    ($version:literal, $file:literal) => {
        (
            $file,
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../transports/tests/it/fixtures/codex-schema/",
                $version,
                "/",
                $file
            )),
        )
    };
}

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

fn plant_shim(rig: &Rig, name: &str, body: &[u8]) {
    let path = rig.bin.join(name);
    std::fs::write(&path, body).unwrap();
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

fn plant_codex_login(home: &Path) {
    let dir = home.join(".codex");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("auth.json"), b"{\"fixture\":true}").unwrap();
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
    let mut command = crate::harness::ext::wefton_command();
    command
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
        .stdin(std::process::Stdio::null());
    let output = crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(300))
        .expect("bounded installed setup command");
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

fn probe_result<'a>(probe: &'a serde_json::Value, runtime: &str) -> &'a serde_json::Value {
    probe["hostProbe"]
        .as_array()
        .unwrap_or_else(|| panic!("no hostProbe array: {probe}"))
        .iter()
        .find(|entry| entry["runtime"].as_str() == Some(runtime))
        .unwrap_or_else(|| panic!("no {runtime} result in hostProbe: {probe}"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn write_codex_shim(bin: &Path) -> PathBuf {
    write_codex_shim_with_models(
        bin,
        "for a in \"$@\"; do\nif [ \"$a\" = \"models\" ]; then\necho '{\"models\":[{\"slug\":\"gpt-5\",\"display_name\":\"GPT-5\"}]}'\nexit 0\nfi\ndone\n",
    )
}

/// The codex shim with a chosen `models` branch: the stock branch
/// above keeps the stock bytes, while the alternate branch answers
/// from a sidecar file so one run's discovery can break (exit 3,
/// rubbish, a hang) while the admitted binary bytes never change.
fn write_codex_shim_with_models(bin: &Path, models_branch: &str) -> PathBuf {
    let script = format!(
        "#!/bin/sh\n{models_branch}if [ \"$1\" = \"app-server\" ] && [ \"$2\" = \"generate-json-schema\" ]; then\nout=\"\"\nprev=\"\"\nfor a in \"$@\"; do\nif [ \"$prev\" = \"--out\" ]; then out=\"$a\"; fi\nprev=\"$a\"\ndone\nmkdir -p \"$out/v1\" \"$out/v2\"\ncat > \"$out/v1/InitializeParams.json\" <<'CODEX_SCHEMA_EOF'\n{}\nCODEX_SCHEMA_EOF\ncat > \"$out/v1/InitializeResponse.json\" <<'CODEX_SCHEMA_EOF'\n{}\nCODEX_SCHEMA_EOF\ncat > \"$out/v2/ThreadStartParams.json\" <<'CODEX_SCHEMA_EOF'\n{}\nCODEX_SCHEMA_EOF\ncat > \"$out/v2/ThreadStartResponse.json\" <<'CODEX_SCHEMA_EOF'\n{}\nCODEX_SCHEMA_EOF\ncat > \"$out/v2/ThreadResumeParams.json\" <<'CODEX_SCHEMA_EOF'\n{}\nCODEX_SCHEMA_EOF\ncat > \"$out/v2/ThreadResumeResponse.json\" <<'CODEX_SCHEMA_EOF'\n{}\nCODEX_SCHEMA_EOF\ncat > \"$out/v2/TurnStartParams.json\" <<'CODEX_SCHEMA_EOF'\n{}\nCODEX_SCHEMA_EOF\ncat > \"$out/v2/TurnStartResponse.json\" <<'CODEX_SCHEMA_EOF'\n{}\nCODEX_SCHEMA_EOF\ncat > \"$out/v2/TurnInterruptParams.json\" <<'CODEX_SCHEMA_EOF'\n{}\nCODEX_SCHEMA_EOF\ncat > \"$out/v2/TurnStartedNotification.json\" <<'CODEX_SCHEMA_EOF'\n{}\nCODEX_SCHEMA_EOF\ncat > \"$out/v2/TurnCompletedNotification.json\" <<'CODEX_SCHEMA_EOF'\n{}\nCODEX_SCHEMA_EOF\ncat > \"$out/v2/ItemCompletedNotification.json\" <<'CODEX_SCHEMA_EOF'\n{}\nCODEX_SCHEMA_EOF\ncat > \"$out/v2/AgentMessageDeltaNotification.json\" <<'CODEX_SCHEMA_EOF'\n{}\nCODEX_SCHEMA_EOF\nfi\necho 0.171.0\n",
        schema_fixture!("0.171.0", "v1/InitializeParams.json").1,
        schema_fixture!("0.171.0", "v1/InitializeResponse.json").1,
        schema_fixture!("0.171.0", "v2/ThreadStartParams.json").1,
        schema_fixture!("0.171.0", "v2/ThreadStartResponse.json").1,
        schema_fixture!("0.171.0", "v2/ThreadResumeParams.json").1,
        schema_fixture!("0.171.0", "v2/ThreadResumeResponse.json").1,
        schema_fixture!("0.171.0", "v2/TurnStartParams.json").1,
        schema_fixture!("0.171.0", "v2/TurnStartResponse.json").1,
        schema_fixture!("0.171.0", "v2/TurnInterruptParams.json").1,
        schema_fixture!("0.171.0", "v2/TurnStartedNotification.json").1,
        schema_fixture!("0.171.0", "v2/TurnCompletedNotification.json").1,
        schema_fixture!("0.171.0", "v2/ItemCompletedNotification.json").1,
        schema_fixture!("0.171.0", "v2/AgentMessageDeltaNotification.json").1,
    );
    let path = bin.join("codex");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn plant_codex_helpers(bin: &Path) -> Vec<wefton_contracts::runtime_list::document::HelperEntry> {
    use wefton_contracts::runtime_list::document::HelperEntry;
    [
        ("codex-code-mode-host", "bin/codex-code-mode-host", true),
        ("bwrap", "codex-resources/bwrap", true),
        ("rg", "codex-path/rg", false),
    ]
    .into_iter()
    .map(|(name, relpath, gates)| {
        let path = bin.join(relpath);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let body = format!("#!/bin/sh\necho fixture-{name}\n");
        std::fs::write(&path, &body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        HelperEntry {
            name: name.to_owned(),
            relpath: relpath.to_owned(),
            sha256: sha256_hex(body.as_bytes()),
            gates_nested_sandbox_off: gates,
        }
    })
    .collect()
}

fn signed_dual_list(
    codex_sha: &str,
    helpers: Vec<wefton_contracts::runtime_list::document::HelperEntry>,
    agy: Option<&str>,
) -> Vec<u8> {
    use base64::Engine as _;
    use wefton_contracts::runtime_list::document::{FileEntry, PlatformRow, VersionRow};
    let mut document = crate::harness::time_fmt::list_for_signing();
    document.sequence = 10;
    // The packed floor already carries a muse block, so the fixture row is
    // merged into it instead of appended as a second block (a duplicate
    // runtime_id): the fixture version replaces the floor's muse rows, and
    // the codex version below is what this list adds.
    let fixture = wefton_contracts::runtime_list::document::parse_document(include_bytes!(
        "fixtures/lnx_d47_muse_floor.json"
    ))
    .unwrap();
    document
        .clis
        .iter_mut()
        .find(|block| block.runtime_id == MUSE)
        .unwrap()
        .versions = fixture.clis.into_iter().next().unwrap().versions;
    document
        .clis
        .iter_mut()
        .find(|block| block.runtime_id == CODEX)
        .unwrap()
        .versions
        .push(VersionRow {
            version: CODEX_VERSION.to_owned(),
            admission: "signed".to_owned(),
            platforms: vec![PlatformRow {
                download: None,
                os: std::env::consts::OS.to_owned(),
                arch: std::env::consts::ARCH.to_owned(),
                npm_platform_version: Some(format!("{CODEX_VERSION}-linux-x64")),
                archive_sri: None,
                package_root: Some("package/vendor/x86_64-unknown-linux-musl".to_owned()),
                manifest_sha256: None,
                manifest_url: None,
                executable: FileEntry {
                    relpath: "codex".to_owned(),
                    sha256: codex_sha.to_owned(),
                },
                helpers,
                egress_hosts: Vec::new(),
                fallback_models: None,

                replaces: None,
            }],
        });
    if let Some(hash) = agy {
        let agy = serde_json::json!({
            "schema": 1, "sequence": 0, "issued_at": "2026-12-01T00:00:00Z",
            "expires_at": "2027-01-31T00:00:00Z", "deny": [],
            "clis": [{
                "runtime_id": "google.agy", "protocol_id": "google.agy.print.v1",
                "min_version": "1.5.30", "vendor_evidence_kind": "none",
                "versions": [{
                    "version": "1.5.30", "admission": "signed", "platforms": [{
                        "os": "linux", "arch": std::env::consts::ARCH,
                        "executable": {"relpath": "bin/antigravity", "sha256": hash}, "helpers": []
                    }]
                }]
            }]
        });
        // The packed floor already carries an agy block, so the fixture
        // row is merged into it instead of appended as a second block (a
        // duplicate runtime_id). The floor's agy block is an
        // https-archive block, so the row names its archive.
        let mut row =
            wefton_contracts::runtime_list::document::parse_document(agy.to_string().as_bytes())
                .unwrap()
                .clis
                .pop()
                .unwrap()
                .versions
                .pop()
                .unwrap();
        row.platforms[0].archive_sri = Some(format!(
            "sha512-{}",
            base64::engine::general_purpose::STANDARD.encode([7u8; 64])
        ));
        let agy_block = document
            .clis
            .iter_mut()
            .find(|block| block.runtime_id == "google.agy")
            .unwrap();
        agy_block
            .versions
            .retain(|existing| existing.version != row.version);
        agy_block.versions.push(row);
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

fn plant_muse_on_path(rig: &Rig) {
    let path = rig.bin.join("muse");
    std::fs::write(&path, MUSE_SHIM).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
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

fn run_setup_signed(
    rig: &Rig,
    answers: &Path,
    data: &Path,
    list: &Path,
    actor: &str,
    extra: &[String],
) -> Output {
    let host_path = std::env::var_os("PATH").unwrap_or_default();
    let has_bwrap = std::env::split_paths(&host_path).any(|dir| dir.join("bwrap").is_file());
    assert!(
        has_bwrap,
        "real_iso: this test needs real bubblewrap on the vm host PATH"
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let connect = listener.local_addr().unwrap().to_string();
    let mut path = rig.bin.display().to_string();
    path.push(':');
    path.push_str(&host_path.to_string_lossy());
    let mut command = crate::harness::ext::wefton_command();
    eprintln!("setup program: {:?}", command.get_program());
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("PATH", path)
        .env("HOME", &rig.home)
        .env("WEFTON_LANG", "en")
        .env("WEFTON_TEST_FETCH_TABLE", "loopback-only")
        .env("WEFTON_CANARY_CONNECT", &connect)
        .env("GIT_CEILING_DIRECTORIES", rig.root.path())
        .env("WEFTON_TEST_RUNTIME_LIST", "lnx-d47-muse")
        .env(
            "WEFTON_RUNTIME_LIST_URL",
            format!("file://{}", list.display()),
        )
        // No `--defaults`: the front refuses it combined with `--answers-file`.
        .args([
            "setup",
            "--no-project",
            "--machine",
            "--answers-file",
            answers.to_str().unwrap(),
            "--actor",
            actor,
            "--confirm",
        ]);
    for arg in extra {
        command.arg(arg);
    }
    command
        .arg("--data-dir")
        .arg(data)
        .current_dir(&rig.home)
        .stdin(std::process::Stdio::null());
    let output = crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(300))
        .expect("bounded installed setup command");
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

fn both_answers(root: &Path) -> PathBuf {
    write_answers(
        root,
        "both.json",
        r#"{"useDefaults":true,"runtime":"meta.muse","loginRuntimes":["meta.muse","openai.codex"]}"#,
    )
}

#[test]
fn real_iso_setup_two_runtimes_setup_admits_muse_and_codex_in_one_data_dir() {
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
        "real_iso_setup_two_runtimes requires a working bubblewrap on PATH ({host_path}) and a host \
         where it may create namespaces; this host has none, so the real setup cannot \
         be proven here (the gate split runs real_iso_ tests on the vm host only)"
    );
    let rig = rig();
    plant_muse_on_path(&rig);
    plant_muse_login(&rig.home);
    plant_codex_login(&rig.home);
    let codex = write_codex_shim(&rig.bin);
    let codex_sha = sha256_hex(&std::fs::read(&codex).unwrap());
    let codex_helpers = plant_codex_helpers(&rig.bin);
    let data = rig.data.path().to_path_buf();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    plant_muse_login_in_data(&data);
    let (_fetched, muse_hash) = plant_fetched_muse(&data);
    let list = rig.root.path().join("dual-list.json");
    std::fs::write(&list, signed_dual_list(&codex_sha, codex_helpers, None)).unwrap();
    let codex_answers = write_answers(
        rig.root.path(),
        "codex.json",
        r#"{"useDefaults":true,"runtime":"openai.codex","environmentReady":true,"loginRuntimes":["openai.codex"]}"#,
    );
    let first_extra = vec![
        "--runtime-binary".to_owned(),
        codex.to_str().unwrap().to_owned(),
        "--login-volume".to_owned(),
        rig.home.join(".codex").to_str().unwrap().to_owned(),
        "--login-file".to_owned(),
        "auth.json".to_owned(),
        "--login-not-before".to_owned(),
        "0".to_owned(),
    ];
    let first = run_setup_signed(
        &rig,
        &codex_answers,
        &data,
        &list,
        "human:fixture",
        &first_extra,
    );
    assert_eq!(
        first.status.code(),
        Some(0),
        "signed listed Codex is probed, offered and admitted: {} {}",
        String::from_utf8_lossy(&first.stdout),
        String::from_utf8_lossy(&first.stderr)
    );
    let first_report = last_json(&first);
    assert_eq!(first_report["ok"], true, "{first_report}");
    let first_admission = runtime_admission_line(&first);
    let codex_row = first_admission["runtimeAdmission"]
        .as_array()
        .unwrap_or_else(|| panic!("no runtimeAdmission array: {first_admission}"))
        .iter()
        .find(|entry| entry["runtime"].as_str() == Some(CODEX))
        .unwrap_or_else(|| panic!("no {CODEX} row in runtimeAdmission: {first_admission}"));
    assert_eq!(codex_row["status"], "probed", "{codex_row}");
    assert_eq!(codex_row["admission"], "signed", "{codex_row}");
    assert_eq!(codex_row["version"], CODEX_VERSION, "{codex_row}");
    assert_eq!(codex_row["binaryHash"], codex_sha, "{codex_row}");
    assert_eq!(codex_row["ready"], true, "{codex_row}");
    let muse_answers = write_answers(
        rig.root.path(),
        "muse.json",
        r#"{"useDefaults":true,"runtime":"meta.muse","environmentReady":true,"loginRuntimes":["meta.muse"]}"#,
    );
    let second = run_setup_signed(&rig, &muse_answers, &data, &list, "human:op", &[]);
    assert!(
        second.status.success(),
        "{} {}",
        String::from_utf8_lossy(&second.stdout),
        String::from_utf8_lossy(&second.stderr)
    );
    let second_admission = runtime_admission_line(&second);
    let muse_row = second_admission["runtimeAdmission"]
        .as_array()
        .unwrap_or_else(|| panic!("no runtimeAdmission array: {second_admission}"))
        .iter()
        .find(|entry| entry["runtime"].as_str() == Some(MUSE))
        .unwrap_or_else(|| panic!("no {MUSE} row in runtimeAdmission: {second_admission}"));
    assert_eq!(muse_row["status"], "probed", "{muse_row}");
    assert_eq!(muse_row["admission"], "signed", "{muse_row}");
    assert_eq!(muse_row["version"], MUSE_VERSION, "{muse_row}");
    assert_eq!(muse_row["binaryHash"], muse_hash, "{muse_row}");
    assert_eq!(muse_row["ready"], true, "{muse_row}");
    let updated: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.join("context.json")).unwrap()).unwrap();
    assert_eq!(updated["answers"]["runtime"], CODEX);
    assert_eq!(
        updated["answers"]["loginRuntimes"],
        serde_json::json!([CODEX, MUSE])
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
fn setup_two_runtimes_reports_both_missing_despite_path_muse() {
    let rig = rig();
    plant_shim(&rig, "muse", MUSE_SHIM);
    let data = rig.data.path().to_path_buf();
    plant_muse_login_in_data(&data);
    plant_committed_sandbox(&data);
    let answers = both_answers(rig.root.path());
    let output = run_setup(&rig, &answers, &data);
    let report = last_json(&output);
    let steps = report["human_steps"]
        .as_array()
        .unwrap_or_else(|| panic!("installed setup reports no human_steps: {report}"));
    assert_eq!(steps.len(), 2, "both downloads are needed: {report}");
    assert!(
        steps
            .iter()
            .all(|row| row["code"] == "runtime_binary_unavailable")
    );
    let step = steps
        .iter()
        .find(|row| row["detail"].as_str().unwrap().starts_with(CODEX))
        .unwrap();
    assert_eq!(step["code"], "runtime_binary_unavailable", "{report}");
    let detail = step["detail"].as_str().unwrap_or_default();
    assert!(detail.starts_with("openai.codex:"), "names Codex: {detail}");
    assert!(
        detail.contains("wefton setup fetch --runtime openai.codex"),
        "names the missing install: {detail}"
    );
    assert!(
        !detail.contains("wefton login codex"),
        "the missing program only needs installation: {detail}"
    );
    for key in ["cause", "fix"] {
        let en = step[key]["en"].as_str().unwrap_or_default();
        let zh = step[key]["zh-TW"].as_str().unwrap_or_default();
        assert!(!en.is_empty() && !zh.is_empty(), "{key}: {step}");
        assert!(!zh.is_ascii(), "{key}: {step}");
    }
    let probe = host_probe_line(&output);
    assert_eq!(
        probe_result(&probe, CODEX)["reason"],
        NOT_SUPPLIED,
        "{probe}"
    );
    assert_eq!(
        probe_result(&probe, MUSE)["reason"],
        NOT_SUPPLIED,
        "{probe}"
    );
}

const AGY_SHIM: &[u8] = b"#!/bin/sh\ncase \"$*\" in\n--version) echo '1.5.30';;\n'login --status') exit 0;;\n*) exit 1;;\nesac\n";

fn onevendor_setup_list(rig: &Rig) -> (PathBuf, PathBuf) {
    let codex = write_codex_shim(&rig.bin);
    let codex_hash = sha256_hex(&std::fs::read(&codex).unwrap());
    let helpers = plant_codex_helpers(&rig.bin);
    let list = rig.root.path().join("onevendor-list.json");
    std::fs::write(
        &list,
        signed_dual_list(&codex_hash, helpers, Some(&sha256_hex(AGY_SHIM))),
    )
    .unwrap();
    (codex, list)
}

#[test]
fn real_iso_onevendor_setup_admission_does_not_count_as_login() {
    let rig = rig();
    let (codex, list) = onevendor_setup_list(&rig);
    let data = rig.data.path();
    std::fs::set_permissions(data, std::fs::Permissions::from_mode(0o700)).unwrap();
    let answers = write_answers(
        rig.root.path(),
        "codex.json",
        r#"{"useDefaults":true,"runtime":"openai.codex","environmentReady":true,"loginRuntimes":["openai.codex"]}"#,
    );
    let output = run_setup_signed(
        &rig,
        &answers,
        data,
        &list,
        "human:fixture",
        &["--runtime-binary".into(), codex.to_str().unwrap().into()],
    );
    let admission = runtime_admission_line(&output);
    let row = admission["runtimeAdmission"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["runtime"] == CODEX)
        .unwrap();
    assert_eq!(row["admission"], "signed", "{admission}");
    assert_eq!(row["ready"], true, "{admission}");
    assert_eq!(admission["exit"], 3, "{admission}");
    assert_eq!(
        admission["missing"],
        serde_json::json!(["signin:openai.codex"]),
        "{admission}"
    );
    assert!(!data.join("context.json").exists());
}

#[test]
fn real_iso_onevendor_setup_looks_for_other_logins_with_agy_selected() {
    let rig = rig();
    let (codex, list) = onevendor_setup_list(&rig);
    let data = rig.data.path();
    std::fs::set_permissions(data, std::fs::Permissions::from_mode(0o700)).unwrap();
    {
        let logins = data.join("logins");
        let codex_dir = logins.join("openai.codex");
        std::fs::create_dir_all(&codex_dir).unwrap();
        std::fs::set_permissions(&logins, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&codex_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let auth = codex_dir.join("auth.json");
        std::fs::write(&auth, b"{\"fixture\":true}").unwrap();
        std::fs::set_permissions(&auth, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let codex_answers = write_answers(
        rig.root.path(),
        "codex.json",
        r#"{"useDefaults":true,"runtime":"openai.codex","environmentReady":true,"loginRuntimes":["openai.codex"]}"#,
    );
    let first = run_setup_signed(
        &rig,
        &codex_answers,
        data,
        &list,
        "human:fixture",
        &[
            "--runtime-binary".into(),
            codex.to_str().unwrap().into(),
            "--login-volume".into(),
            rig.home.join(".codex").to_str().unwrap().into(),
            "--login-file".into(),
            "auth.json".into(),
            "--login-not-before".into(),
            "0".into(),
        ],
    );
    assert!(first.status.success(), "{first:?}");

    plant_shim(&rig, "antigravity", AGY_SHIM);
    let agy_dir = data.join("logins/google.agy");
    std::fs::create_dir_all(&agy_dir).unwrap();
    std::fs::set_permissions(&agy_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let agy_tok = agy_dir.join("antigravity-oauth-token-unified");
    std::fs::write(&agy_tok, b"{\"fixture\":true}").unwrap();
    std::fs::set_permissions(&agy_tok, std::fs::Permissions::from_mode(0o600)).unwrap();
    let agy_answers = write_answers(
        rig.root.path(),
        "agy.json",
        r#"{"useDefaults":true,"runtime":"google.agy","environmentReady":true,"loginRuntimes":["google.agy","openai.codex"]}"#,
    );
    // Watch only the fixture file. The setup packet carries the requested
    // loginRuntimes, so that field alone cannot prove the file was verified.
    use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
    let watcher = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).unwrap();
    inotify::add_watch(
        &watcher,
        data.join("logins/openai.codex/auth.json"),
        WatchFlags::OPEN,
    )
    .unwrap();
    let output = run_setup_signed(
        &rig,
        &agy_answers,
        data,
        &list,
        "human:fixture",
        &[
            "--runtime".into(),
            "google.agy".into(),
            "--runtime-binary".into(),
            rig.bin.join("antigravity").to_str().unwrap().into(),
        ],
    );
    assert!(output.status.success(), "{output:?}");
    let mut buffer = [std::mem::MaybeUninit::uninit(); 512];
    let mut events = inotify::Reader::new(watcher, &mut buffer);
    let event = events
        .next()
        .expect("setup must inspect the Codex login with Antigravity selected");
    assert_eq!(event.events(), ReadFlags::OPEN);
    let updated: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.join("context.json")).unwrap()).unwrap();
    let logins = updated["answers"]["loginRuntimes"].as_array().unwrap();
    assert_eq!(logins.len(), 2, "{updated}");
    assert!(
        logins.contains(&serde_json::json!("google.agy")),
        "{updated}"
    );
    assert!(logins.contains(&serde_json::json!(CODEX)), "{updated}");
}

/// The codex `models` branch that reads a sidecar
/// file from its working directory (discovery runs it with the
/// data dir as cwd). The binary bytes (and so the admission hash)
/// never change; only the sidecar flips discovery between good,
/// exit 3, rubbish and a hang. The executed copy lives in a
/// read-only tree, so beside-the-binary is read-only fallback.
const SETUPONE_CODEX_MODELS: &str = "for a in \"$@\"; do\nif [ \"$a\" = \"models\" ]; then\nmode_file=\"./codex-discovery-mode\"\nif [ ! -f \"$mode_file\" ]; then mode_file=\"$(dirname \"$0\")/codex-discovery-mode\"; fi\nif [ -f \"$mode_file\" ]; then\nmode=\"$(cat \"$mode_file\")\"\nif [ \"$mode\" = \"exit3\" ]; then echo boom >&2; exit 3; fi\nif [ \"$mode\" = \"rubbish\" ]; then echo 'NOT JSON{{{{'; exit 0; fi\nif [ \"$mode\" = \"hang\" ]; then exec /bin/sleep 300; fi\nfi\necho '{\"models\":[{\"slug\":\"gpt-5\",\"display_name\":\"GPT-5\"}]}'\nexit 0\nfi\ndone\n";

/// The stored model catalog: (short cli, cli id, listed available).
fn read_policy_catalog(data: &Path) -> Vec<(String, String, bool)> {
    use wefton_state_ports::store::StatePorts;
    let state = wefton_storage::st_store::storage_state_ports(
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        }),
        wefton_storage::st_audit_log::open_audit_log(
            wefton_storage::st_audit_log::AuditLogOptions {
                file: data.join("audit.log"),
                lock_timeout: Duration::from_secs(2),
                max_segment_bytes: 4096,
            },
        ),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(data, vec![]).unwrap()),
    );
    let row = state
        .store()
        .get("model-policy", "policy")
        .unwrap()
        .expect("setup wrote the model policy");
    wefton_model_rules::model_policy::decode_model_policy(
        &wefton_foundation::core_error::JsonValue::Object(row.fields),
    )
    .unwrap()
    .catalog
    .iter()
    .map(|entry| {
        (
            entry.cli.clone(),
            entry.cli_id.clone().unwrap_or_default(),
            entry.available != Some(false),
        )
    })
    .collect()
}

fn assert_setupone_catalog(data: &Path, context: &str, muse_usable: bool, codex_last_good: bool) {
    let catalog = read_policy_catalog(data);
    assert_eq!(
        catalog
            .iter()
            .any(|(cli, id, available)| cli == "muse" && id == "muse-spark-1.3" && *available),
        muse_usable,
        "muse usable afterwards ({context}): {catalog:?}"
    );
    assert_eq!(
        catalog
            .iter()
            .any(|(cli, id, available)| cli == "codex" && id == "gpt-5" && *available),
        codex_last_good,
        "codex keeps its last good rows ({context}): {catalog:?}"
    );
}

/// Named good + broken other from the installed CLI: exit 0, the
/// JSON ok, and the broken program's own progress line.
fn assert_setupone_named_good(output: &Output, reason: &str) {
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report = last_json(output);
    assert_eq!(report["ok"], true, "{report}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let notes: Vec<&str> = stderr
        .lines()
        .filter(|line| line.starts_with("[setup] models sync: openai.codex"))
        .collect();
    assert_eq!(
        notes.len(),
        1,
        "one progress line for the broken program ({reason}): {stderr}"
    );
    assert!(notes[0].contains(reason), "{stderr}");
    assert!(
        notes[0].contains("wefton setup fetch --runtime openai.codex"),
        "{stderr}"
    );
    // Both languages on the one line.
    assert!(notes[0].contains("下一步"), "{stderr}");
}

#[test]
fn real_iso_setupone_broken_codex_discovery_fails_no_other_setup() {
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
        "real_iso_setupone requires a working bubblewrap on PATH ({host_path}) and a host \
         where it may create namespaces"
    );
    let rig = rig();
    plant_muse_on_path(&rig);
    plant_muse_login(&rig.home);
    plant_codex_login(&rig.home);
    plant_muse_login_in_data(rig.data.path());
    let codex = write_codex_shim_with_models(&rig.bin, SETUPONE_CODEX_MODELS);
    let codex_sha = sha256_hex(&std::fs::read(&codex).unwrap());
    let codex_helpers = plant_codex_helpers(&rig.bin);
    let data = rig.data.path().to_path_buf();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    let (_fetched, _muse_hash) = plant_fetched_muse(&data);
    let list = rig.root.path().join("dual-list.json");
    std::fs::write(&list, signed_dual_list(&codex_sha, codex_helpers, None)).unwrap();
    let codex_answers = write_answers(
        rig.root.path(),
        "codex.json",
        r#"{"useDefaults":true,"runtime":"openai.codex","environmentReady":true,"loginRuntimes":["openai.codex"]}"#,
    );
    let first_extra = vec![
        "--runtime-binary".to_owned(),
        codex.to_str().unwrap().to_owned(),
        "--login-volume".to_owned(),
        rig.home.join(".codex").to_str().unwrap().to_owned(),
        "--login-file".to_owned(),
        "auth.json".to_owned(),
        "--login-not-before".to_owned(),
        "0".to_owned(),
    ];
    let first = run_setup_signed(
        &rig,
        &codex_answers,
        &data,
        &list,
        "human:fixture",
        &first_extra,
    );
    assert_eq!(
        first.status.code(),
        Some(0),
        "codex admitted: {} {}",
        String::from_utf8_lossy(&first.stdout),
        String::from_utf8_lossy(&first.stderr)
    );
    let muse_answers = write_answers(
        rig.root.path(),
        "muse.json",
        r#"{"useDefaults":true,"runtime":"meta.muse","environmentReady":true,"loginRuntimes":["meta.muse"]}"#,
    );
    let second = run_setup_signed(&rig, &muse_answers, &data, &list, "human:op", &[]);
    assert!(
        second.status.success(),
        "{} {}",
        String::from_utf8_lossy(&second.stdout),
        String::from_utf8_lossy(&second.stderr)
    );
    // Canary: discovery really executed both programs' lists.
    assert_setupone_catalog(&data, "admission", true, true);
    let mode_file = data.join("codex-discovery-mode");
    let muse_named = vec!["--runtime".to_owned(), MUSE.to_owned()];
    for (mode, reason) in [("exit3", "exec_failed"), ("rubbish", "parse_failed")] {
        std::fs::write(&mode_file, mode).unwrap();
        let output = run_setup_signed(&rig, &muse_answers, &data, &list, "human:op", &muse_named);
        assert_setupone_named_good(&output, reason);
        assert_setupone_catalog(&data, mode, true, true);
    }
    // The unchanged second run says the same.
    let again = run_setup_signed(&rig, &muse_answers, &data, &list, "human:op", &muse_named);
    assert_setupone_named_good(&again, "parse_failed");
    assert_setupone_catalog(&data, "second run", true, true);
    // A program that hangs to its limit is that program's line too.
    std::fs::write(&mode_file, "hang").unwrap();
    let hung = run_setup_signed(&rig, &muse_answers, &data, &list, "human:op", &muse_named);
    assert_setupone_named_good(&hung, "exec_timeout");
    assert_setupone_catalog(&data, "hang", true, true);
    // The named broken program is an error that names it.
    std::fs::write(&mode_file, "exit3").unwrap();
    let mut codex_named = vec!["--runtime".to_owned(), CODEX.to_owned()];
    codex_named.extend(first_extra.iter().cloned());
    let broken = run_setup_signed(
        &rig,
        &codex_answers,
        &data,
        &list,
        "human:fixture",
        &codex_named,
    );
    assert!(
        !broken.status.success(),
        "named broken program fails: {}",
        String::from_utf8_lossy(&broken.stdout)
    );
    let broken_stderr = String::from_utf8_lossy(&broken.stderr);
    assert!(
        broken_stderr.contains("openai.codex"),
        "the error names the broken program: {broken_stderr}"
    );
    // No --runtime flag: one good and one broken is exit 0 and
    // both told. (The front needs a runtime choice, so answers
    // without one stop at sign-in; the truly unnamed targets are
    // covered below the front by setup_models_unnamed_mixed_is_ok_with_note.)
    let unnamed = run_setup_signed(&rig, &muse_answers, &data, &list, "human:op", &[]);
    assert_eq!(
        unnamed.status.code(),
        Some(0),
        "unnamed mixed setup stays green: {} {}",
        String::from_utf8_lossy(&unnamed.stdout),
        String::from_utf8_lossy(&unnamed.stderr)
    );
    assert_eq!(last_json(&unnamed)["ok"], true);
    let unnamed_stderr = String::from_utf8_lossy(&unnamed.stderr);
    assert_eq!(
        unnamed_stderr
            .lines()
            .filter(|line| line.starts_with("[setup] models sync: openai.codex"))
            .count(),
        1,
        "the broken program is told: {unnamed_stderr}"
    );
    assert_setupone_catalog(&data, "unnamed", true, true);
}

#[test]
fn real_iso_setup_stores_the_answer_about_search_by_meaning() {
    let rig = rig();
    let (codex, list) = onevendor_setup_list(&rig);
    let data = rig.data.path();
    std::fs::set_permissions(data, std::fs::Permissions::from_mode(0o700)).unwrap();
    {
        let logins = data.join("logins");
        let codex_dir = logins.join("openai.codex");
        std::fs::create_dir_all(&codex_dir).unwrap();
        std::fs::set_permissions(&logins, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&codex_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let auth = codex_dir.join("auth.json");
        std::fs::write(&auth, b"{\"fixture\":true}").unwrap();
        std::fs::set_permissions(&auth, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let answers = write_answers(
        rig.root.path(),
        "meaning.json",
        r#"{"useDefaults":true,"runtime":"openai.codex","environmentReady":true,"loginRuntimes":["openai.codex"],"searchByMeaning":"on"}"#,
    );
    let output = run_setup_signed(
        &rig,
        &answers,
        data,
        &list,
        "human:fixture",
        &["--runtime-binary".into(), codex.to_str().unwrap().into()],
    );
    let stored = std::fs::read_to_string(data.join("config/embed.json")).unwrap_or_else(|error| {
        panic!(
            "setup stored no answer: {error}; stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    let stored: serde_json::Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(stored["meaning"], true, "{stored}");
}
