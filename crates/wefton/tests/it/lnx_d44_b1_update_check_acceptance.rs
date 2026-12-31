//! ACCEPTANCE:
//! Installed-entry acceptance tests for `wefton setup fetch --check` (Linux +
//! Windows) and `wefton maintenance --json` `runtime-updates` (Linux).

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use sha2::{Digest, Sha256};
use wefton::app_entry::host_admission::AdmittedCandidate;
use wefton::app_entry::runtime_fetch::{RuntimeFetchPort, RuntimeListInputs};
use wefton::app_entry::runtime_isolated::{IsolatedRuntimePort, checked_launch};
use wefton::app_entry::setup_fetch::{SetupFetchInputs, run_setup_fetch};
use wefton_artifacts::http_transfer::HttpAdapter;
use wefton_state_ports::store::StatePorts;

fn wefton_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wefton"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    wefton_contracts::runtime_list::hex(&Sha256::digest(bytes))
}

fn sri(bytes: &[u8]) -> String {
    use base64::Engine as _;
    use sha2::Sha512;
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

fn schema_dump() -> BTreeMap<String, Vec<u8>> {
    [
        schema_fixture!("0.171.0", "v1/InitializeParams.json"),
        schema_fixture!("0.171.0", "v1/InitializeResponse.json"),
        schema_fixture!("0.171.0", "v2/ThreadStartParams.json"),
        schema_fixture!("0.171.0", "v2/ThreadStartResponse.json"),
        schema_fixture!("0.171.0", "v2/ThreadResumeParams.json"),
        schema_fixture!("0.171.0", "v2/ThreadResumeResponse.json"),
        schema_fixture!("0.171.0", "v2/TurnStartParams.json"),
        schema_fixture!("0.171.0", "v2/TurnStartResponse.json"),
        schema_fixture!("0.171.0", "v2/TurnInterruptParams.json"),
        schema_fixture!("0.171.0", "v2/TurnStartedNotification.json"),
        schema_fixture!("0.171.0", "v2/TurnCompletedNotification.json"),
        schema_fixture!("0.171.0", "v2/ItemCompletedNotification.json"),
        schema_fixture!("0.171.0", "v2/AgentMessageDeltaNotification.json"),
    ]
    .into_iter()
    .map(|(file, text)| (file.to_owned(), text.as_bytes().to_vec()))
    .collect()
}

struct NeverFetch;

impl RuntimeFetchPort for NeverFetch {
    fn fetch(&self, url: &str, _max_bytes: u64) -> Result<Vec<u8>, String> {
        panic!("fixture list fetch must never run: {url}");
    }
}

struct Scripted {
    version_output: String,
    dump: BTreeMap<String, Vec<u8>>,
}

impl IsolatedRuntimePort for Scripted {
    fn version_line(
        &self,
        candidate: &AdmittedCandidate,
        _timeout: Duration,
    ) -> Result<String, &'static str> {
        checked_launch(candidate)?;
        Ok(self.version_output.clone())
    }

    fn schema_files(
        &self,
        candidate: &AdmittedCandidate,
        _files: &[&str],
        _timeout: Duration,
    ) -> Result<BTreeMap<String, Vec<u8>>, &'static str> {
        checked_launch(candidate)?;
        Ok(self.dump.clone())
    }

    fn help_surface(
        &self,
        candidate: &AdmittedCandidate,
        _timeout: Duration,
    ) -> Result<Vec<u8>, &'static str> {
        checked_launch(candidate)?;
        Ok(b"--json --disable-approval --yolo --trust-workspace --model --reasoning-effort --contributor-mode --session-id".to_vec())
    }
}

struct FileServer {
    url: String,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl FileServer {
    fn start(body: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let worker = thread::spawn(move || {
            while !stop_flag.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut socket, _)) => {
                        socket.set_nonblocking(false).unwrap();
                        let _ = socket.set_read_timeout(Some(Duration::from_secs(5)));
                        let _ = socket.set_write_timeout(Some(Duration::from_secs(5)));
                        let mut buf = [0u8; 4096];
                        if socket.read(&mut buf).unwrap_or(0) == 0 {
                            continue;
                        }
                        let _ = socket.write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            )
                            .as_bytes(),
                        );
                        let _ = socket.write_all(&body);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            url: format!("http://127.0.0.1:{port}/cli.tgz"),
            stop,
            worker: Some(worker),
        }
    }
}

impl Drop for FileServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn table_row_json(
    runtime_id: &str,
    version: &str,
    url: &str,
    sri_val: &str,
    entry: &str,
) -> serde_json::Value {
    serde_json::json!({
        "runtime_id": runtime_id,
        "channel": "stable",
        "version": version,
        "source_kind": "npm_tarball",
        "artifacts": [{
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "url": url,
            "sri": sri_val,
            "triple": format!("{}-unknown-{}-musl", std::env::consts::ARCH, std::env::consts::OS),
            "windows": cfg!(windows),
            "max_bytes": 1u64 << 20,
            "entry": entry,
        }],
    })
}

fn codex_vendor_shape() -> (&'static str, &'static str) {
    if cfg!(windows) {
        ("x86_64-pc-windows-msvc", "codex.exe")
    } else {
        ("x86_64-unknown-linux-musl", "codex")
    }
}

fn stub_tarball(runtime_id: &str, entry_relpath: &str, script: &[u8]) -> (Vec<u8>, String) {
    if runtime_id == "openai.codex" {
        let (triple, exe) = codex_vendor_shape();
        let ext = if cfg!(windows) { ".exe" } else { "" };
        let main_entry = format!("vendor/{triple}/bin/{exe}");
        let mut owned: Vec<(String, &[u8])> = vec![
            (main_entry.clone(), script),
            (
                format!("vendor/{triple}/bin/codex-code-mode-host{ext}"),
                script,
            ),
            (format!("vendor/{triple}/codex-path/rg{ext}"), script),
            ("package.json".to_owned(), b"{}".as_slice()),
        ];
        if !cfg!(windows) {
            owned.push((format!("vendor/{triple}/codex-resources/bwrap"), script));
        }
        let entries: Vec<(&str, &[u8])> = owned.iter().map(|(n, c)| (n.as_str(), *c)).collect();
        return (tarball(&entries), main_entry);
    }
    (
        tarball(&[(entry_relpath, script)]),
        entry_relpath.to_owned(),
    )
}

fn fixture_floor_for(
    runtime_id: &str,
    protocol_id: &str,
    version: &str,
    exe_relpath: &str,
    exe_hash: &str,
) -> wefton_contracts::runtime_list::document::ListDocument {
    let mut floor = wefton_contracts::runtime_list::production_floor().unwrap();
    let mut block = floor
        .clis
        .iter()
        .find(|b| b.runtime_id == "openai.codex")
        .unwrap()
        .clone();
    block.runtime_id = runtime_id.to_owned();
    block.protocol_id = protocol_id.to_owned();
    block.min_version = version.to_owned();
    for row in block.versions.iter_mut() {
        row.version = version.to_owned();
        row.admission = "signed".to_owned();
        if runtime_id == "openai.codex" {
            for platform in row.platforms.iter_mut() {
                platform.executable.sha256 = exe_hash.to_owned();
                platform.npm_platform_version = None;
                for helper in platform.helpers.iter_mut() {
                    helper.sha256 = exe_hash.to_owned();
                }
            }
        } else {
            for platform in row.platforms.iter_mut() {
                platform.os = std::env::consts::OS.to_owned();
                platform.arch = std::env::consts::ARCH.to_owned();
                platform.executable.relpath = exe_relpath.to_owned();
                platform.executable.sha256 = exe_hash.to_owned();
                platform.npm_platform_version = None;
                platform.helpers.clear();
            }
        }
    }
    floor.clis = vec![block];
    // The synthetic release and its minimum are one fixture. Do not
    // also impose the production package's unrelated minimum.
    for policy in &mut floor.policies {
        if policy.runtime_id == runtime_id {
            policy.min_version = version.into();
        }
    }
    floor
}

fn open_state(root: &Path) -> Arc<dyn StatePorts> {
    wefton_host_state::data_root::create_data_root(root).unwrap();
    Arc::new(wefton_storage::st_store::storage_state_ports(
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: root.to_path_buf(),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 1024 * 1024,
        }),
        wefton_storage::st_audit_log::open_audit_log(
            wefton_storage::st_audit_log::AuditLogOptions {
                file: root.join("audit.log"),
                lock_timeout: Duration::from_secs(5),
                max_segment_bytes: 1024 * 1024,
            },
        ),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(root, vec![]).unwrap()),
    ))
}

fn admit_stub_runtime(
    data_dir: &Path,
    state: &Arc<dyn StatePorts>,
    runtime_id: &str,
    protocol_id: &str,
    version: &str,
    entry_relpath: &str,
) {
    let script = format!("#!/bin/sh\necho {version}\n").into_bytes();
    let (tgz, table_entry) = stub_tarball(runtime_id, entry_relpath, &script);
    let server = FileServer::start(tgz.clone());
    let table = serde_json::Value::Array(vec![table_row_json(
        runtime_id,
        version,
        &server.url,
        &sri(&tgz),
        &table_entry,
    )])
    .to_string();
    let exe_hash = sha256_hex(&script);
    let floor = fixture_floor_for(runtime_id, protocol_id, version, &table_entry, &exe_hash);
    let mut identity = wefton_transports::session_rpc::reviewed_codex_identity();
    let leaked_id: &'static str = Box::leak(runtime_id.to_owned().into_boxed_str());
    let leaked_ver: &'static str = Box::leak(version.to_owned().into_boxed_str());
    let leaked_hash: &'static str = Box::leak(exe_hash.into_boxed_str());
    identity.runtime_id = leaked_id;
    identity.runtime_version = leaked_ver;
    identity.binary_hash = leaked_hash;
    identity.linux_code_mode_host_hash = leaked_hash;
    identity.linux_bwrap_hash = leaked_hash;
    identity.linux_rg_hash = leaked_hash;
    let mut rt_identity: wefton_transports::runtime_identity::RuntimeIdentity = (&identity).into();
    rt_identity.os = std::env::consts::OS.to_owned();
    rt_identity.arch = std::env::consts::ARCH.to_owned();
    let clock = wefton_process::clock::NativeClock;
    let http = HttpAdapter;
    let mut out = Vec::new();
    let argv: Vec<String> = ["fetch", "--runtime", runtime_id, "--json"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let dump = if protocol_id == "openai.codex.app-server.v2" {
        schema_dump()
    } else {
        BTreeMap::new()
    };
    let status = run_setup_fetch(SetupFetchInputs {
        argv: &argv,
        data_dir,
        table_text: &table,
        actor: Some("human:test"),
        ensure_sandbox: Arc::new(|dir: &Path| {
            std::fs::write(dir.join("sandbox.json"), "{}\n").is_ok()
        }),
        state: state.as_ref(),
        clock: &clock,
        http: &http,
        isolated: Arc::new(Scripted {
            // Strict runtimes read the real first
            // line shape; the scripted probe mirrors it.
            version_output: match runtime_id {
                "github.copilot" => format!("GitHub Copilot CLI {version}."),
                "xai.grok" => format!("grok {version} (fixture)"),
                _ => format!("{runtime_id} {version}"),
            },
            dump,
        }),
        list: RuntimeListInputs {
            floor,
            list_keys: Vec::new(),
            npm_keys: Vec::new(),
            source: None,
            fetch: Arc::new(NeverFetch),
            machine_id: None,
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        },
        registry: vec![rt_identity],
        data_dir_identity: data_dir.to_string_lossy().into_owned(),
        timeout: Duration::from_secs(10),
        windows_rules: false,
        out: &mut out,
    })
    .unwrap();
    assert_eq!(
        status,
        0,
        "admit {runtime_id} failed: {}",
        String::from_utf8_lossy(&out)
    );
}

fn mark_ready_stub(state: &Arc<dyn StatePorts>, runtime_id: &str, version: &str) {
    let manifest = wefton_plugin_rules::manifest::parse_manifest_text(
        &format!(
            r#"{{"apiVersion":"wefton.dev/v1alpha1","kind":"AgentRuntimePlugin","metadata":{{"id":"{runtime_id}"}},"spec":{{"transport":{{"driver":"native-rpc"}}}}}}"#
        ),
        wefton_plugin_rules::manifest::ManifestFormat::Json,
    )
    .unwrap();
    wefton_plugins::registry::n01_runtime_ready::mark_ready(
        state.filesystem(),
        &wefton_plugins::registry::n01_runtime_ready::ReadyRuntime {
            id: runtime_id,
            plugin_version: version,
            binary_path: "/opt/stub/muse",
            digest: "deadbeef",
            manifest: &manifest,
            actor: "human:test",
            tested_at: std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000),
            data_dir_identity: "",
            schema_hash: None,
            source_path: None,
            outside_sandbox: true,
        },
    )
    .unwrap();
}

fn snapshot_tree(dir: &Path) -> BTreeMap<String, String> {
    let mut entries = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in std::fs::read_dir(&current).unwrap() {
            let path = entry.unwrap().path();
            let rel = path
                .strip_prefix(dir)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let meta = std::fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                entries.insert(rel, "<dir>".to_owned());
                stack.push(path);
            } else if meta.is_file() {
                let bytes = std::fs::read(&path).unwrap();
                entries.insert(rel, sha256_hex(&bytes));
            }
        }
    }
    entries
}

fn run_wefton(home: &Path, table_file: &Path, args: &[&str], lang: Option<&str>) -> Output {
    let mut cmd = crate::harness::ext::wefton_command_from(wefton_binary());
    cmd.args(args);
    cmd.env("HOME", home);
    cmd.env("USERPROFILE", home);
    cmd.env("WEFTON_TEST_FETCH_TABLE", table_file);
    if let Some(lang) = lang {
        cmd.env("WEFTON_LANG", lang);
    } else {
        cmd.env_remove("WEFTON_LANG");
    }
    super::harness::ext::run_command_timeout(&mut cmd, Duration::from_secs(60))
        .expect("bounded wefton command")
}

fn dummy_table_row(runtime_id: &str, version: &str) -> serde_json::Value {
    table_row_json(
        runtime_id,
        version,
        "http://127.0.0.1:9/unused.tgz",
        "sha512-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==",
        "bin/tool",
    )
}

#[test]
fn lnx_d44_b1_check_reports_update() {
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let home = temp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let data = temp.path().join("data");
    let state = open_state(&data);
    admit_stub_runtime(
        &data,
        &state,
        "openai.codex",
        "openai.codex.app-server.v2",
        "0.1.0",
        "bin/codex",
    );
    let table_file = temp.path().join("table.json");
    std::fs::write(
        &table_file,
        serde_json::Value::Array(vec![dummy_table_row("openai.codex", "0.2.0")]).to_string(),
    )
    .unwrap();

    let before_tree = snapshot_tree(&data);
    let before_registry = sha256_hex(&std::fs::read(data.join("runtimes/registry.json")).unwrap());

    let data_str = data.to_str().unwrap();
    let out = run_wefton(
        &home,
        &table_file,
        &[
            "setup",
            "fetch",
            "--check",
            "--json",
            "--data-dir",
            data_str,
        ],
        Some("en"),
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let rows: Vec<serde_json::Value> = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("json row"))
        .collect();
    assert_eq!(rows.len(), 1, "{stdout}");
    let row = &rows[0];
    assert_eq!(row["runtime_id"], "openai.codex");
    assert_eq!(row["status"], "update_available");
    assert_eq!(row["admitted"], "0.1.0");
    assert_eq!(row["reviewed"], "0.2.0");
    assert_eq!(row["command"], "wefton setup fetch --runtime openai.codex");
    assert!(
        row["message"]
            .as_str()
            .unwrap()
            .contains("wefton setup fetch --runtime openai.codex")
    );
    assert!(
        row["message_zh_tw"]
            .as_str()
            .unwrap()
            .contains("有可用更新")
    );

    // Text mode: EN + zh-TW both name the update command.
    let en = run_wefton(
        &home,
        &table_file,
        &["setup", "fetch", "--check", "--data-dir", data_str],
        Some("en"),
    );
    assert_eq!(en.status.code(), Some(0));
    let en_out = String::from_utf8_lossy(&en.stdout);
    assert!(en_out.contains("openai.codex"), "{en_out}");
    assert!(
        en_out.contains("wefton setup fetch --runtime openai.codex"),
        "{en_out}"
    );

    let zh = run_wefton(
        &home,
        &table_file,
        &["setup", "fetch", "--check", "--data-dir", data_str],
        Some("zh-TW"),
    );
    assert_eq!(zh.status.code(), Some(0));
    let zh_out = String::from_utf8_lossy(&zh.stdout);
    assert!(zh_out.contains("有可用更新"), "{zh_out}");
    assert!(
        zh_out.contains("wefton setup fetch --runtime openai.codex"),
        "{zh_out}"
    );

    assert_eq!(
        snapshot_tree(&data),
        before_tree,
        "setup fetch --check must not write to the data dir"
    );
    assert_eq!(
        sha256_hex(&std::fs::read(data.join("runtimes/registry.json")).unwrap()),
        before_registry,
        "registry bytes must be unchanged"
    );
}

#[test]
fn lnx_d44_b1_check_statuses_and_usage_errors() {
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let home = temp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let data = temp.path().join("data");
    let state = open_state(&data);
    admit_stub_runtime(
        &data,
        &state,
        "openai.codex",
        "openai.codex.app-server.v2",
        "0.2.0",
        "bin/codex",
    );
    admit_stub_runtime(
        &data,
        &state,
        "github.copilot",
        "github.copilot.acp.v1",
        "1.2.0",
        "copilot",
    );
    mark_ready_stub(&state, "meta.muse", "1.0.0");
    mark_ready_stub(&state, "xai.grok", "not-semver");

    let table_file = temp.path().join("table.json");
    std::fs::write(
        &table_file,
        serde_json::Value::Array(vec![
            dummy_table_row("openai.codex", "0.2.0"),
            dummy_table_row("github.copilot", "1.1.0"),
            dummy_table_row("xai.grok", "1.0.0"),
        ])
        .to_string(),
    )
    .unwrap();

    let data_str = data.to_str().unwrap();
    let out = run_wefton(
        &home,
        &table_file,
        &[
            "setup",
            "fetch",
            "--check",
            "--json",
            "--data-dir",
            data_str,
        ],
        Some("en"),
    );
    assert_eq!(out.status.code(), Some(0));
    let rows: Vec<serde_json::Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let by_id: BTreeMap<String, serde_json::Value> = rows
        .into_iter()
        .map(|r| (r["runtime_id"].as_str().unwrap().to_owned(), r))
        .collect();
    assert_eq!(by_id["openai.codex"]["status"], "current");
    assert_eq!(by_id["openai.codex"]["admitted"], "0.2.0");
    assert_eq!(by_id["openai.codex"]["reviewed"], "0.2.0");
    assert!(by_id["openai.codex"]["command"].is_null());

    assert_eq!(by_id["github.copilot"]["status"], "newer_than_table");
    assert_eq!(by_id["github.copilot"]["admitted"], "1.2.0");
    assert_eq!(by_id["github.copilot"]["reviewed"], "1.1.0");

    assert_eq!(by_id["xai.grok"]["status"], "unknown");
    assert_eq!(by_id["xai.grok"]["reason"], "admitted_version_unparseable");
    assert!(
        by_id["xai.grok"]["message_zh_tw"]
            .as_str()
            .unwrap()
            .contains("語意化版本")
    );

    assert_eq!(by_id["meta.muse"]["status"], "unknown");
    assert_eq!(by_id["meta.muse"]["reason"], "fetch_not_in_table");

    // --runtime filter includes unadmitted runtime as unknown.
    let filtered = run_wefton(
        &home,
        &table_file,
        &[
            "setup",
            "fetch",
            "--check",
            "--runtime",
            "openai.codex,missing.cli",
            "--json",
            "--data-dir",
            data_str,
        ],
        Some("en"),
    );
    assert_eq!(filtered.status.code(), Some(0));
    let filtered_rows: Vec<serde_json::Value> = String::from_utf8_lossy(&filtered.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(filtered_rows.len(), 2);
    assert_eq!(filtered_rows[0]["runtime_id"], "openai.codex");
    assert_eq!(filtered_rows[0]["status"], "current");
    assert_eq!(filtered_rows[1]["runtime_id"], "missing.cli");
    assert_eq!(filtered_rows[1]["status"], "unknown");
    assert_eq!(filtered_rows[1]["reason"], "runtime_not_admitted");

    // Usage errors: --check with --actor or a download flag exits 2.
    for bad_args in [
        vec![
            "setup",
            "fetch",
            "--check",
            "--actor",
            "human:test",
            "--data-dir",
            data_str,
        ],
        vec![
            "setup",
            "fetch",
            "--check",
            "--download",
            "--data-dir",
            data_str,
        ],
        vec!["setup", "fetch", "--check=true", "--data-dir", data_str],
    ] {
        let res = run_wefton(&home, &table_file, &bad_args, Some("en"));
        assert_eq!(
            res.status.code(),
            Some(2),
            "args={bad_args:?} stdout={} stderr={}",
            String::from_utf8_lossy(&res.stdout),
            String::from_utf8_lossy(&res.stderr)
        );
        let line = String::from_utf8_lossy(&res.stdout);
        assert!(line.contains("fetch_usage_error"), "{line}");
    }

    // Missing data dir stays missing (no write).
    let missing = temp.path().join("does-not-exist");
    let missing_out = run_wefton(
        &home,
        &table_file,
        &[
            "setup",
            "fetch",
            "--check",
            "--json",
            "--data-dir",
            missing.to_str().unwrap(),
        ],
        Some("en"),
    );
    assert_eq!(missing_out.status.code(), Some(0));
    assert!(
        !missing.exists(),
        "--check must not create missing data dir"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn lnx_d44_b1_maintenance_part() {
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let home = temp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let data = temp.path().join("data");
    let state = open_state(&data);
    std::fs::create_dir_all(data.join("locks")).unwrap();
    std::fs::write(
        data.join("sandbox.json"),
        r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
    )
    .unwrap();
    let init_event = wefton_state_ports::audit::sanitize_audit_event(
        "human:test",
        "test.seed",
        &wefton_foundation::core_error::JsonValue::Null,
        &wefton_foundation::core_error::JsonValue::Null,
        &wefton_foundation::core_error::JsonValue::Null,
        &wefton_foundation::redact::held_value_registry(),
    )
    .unwrap();
    state.audit().append(&init_event, &mut |_| {}).unwrap();

    admit_stub_runtime(
        &data,
        &state,
        "openai.codex",
        "openai.codex.app-server.v2",
        "0.1.0",
        "bin/codex",
    );
    admit_stub_runtime(
        &data,
        &state,
        "github.copilot",
        "github.copilot.acp.v1",
        "1.2.0",
        "copilot",
    );
    mark_ready_stub(&state, "meta.muse", "bad-ver");

    let table_file = temp.path().join("table.json");
    std::fs::write(
        &table_file,
        serde_json::Value::Array(vec![
            dummy_table_row("openai.codex", "0.2.0"),
            dummy_table_row("github.copilot", "1.1.0"),
            dummy_table_row("meta.muse", "1.0.0"),
        ])
        .to_string(),
    )
    .unwrap();

    let data_str = data.to_str().unwrap();
    let check_out = run_wefton(
        &home,
        &table_file,
        &[
            "setup",
            "fetch",
            "--check",
            "--json",
            "--data-dir",
            data_str,
        ],
        Some("en"),
    );
    assert_eq!(check_out.status.code(), Some(0));
    let expected_rows: Vec<serde_json::Value> = String::from_utf8_lossy(&check_out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(expected_rows.len(), 3);

    let before_tree = snapshot_tree(&data);
    let before_registry = sha256_hex(&std::fs::read(data.join("runtimes/registry.json")).unwrap());

    // Dry-run maintenance must leave the entire data dir and registry unchanged.
    let dry = run_wefton(
        &home,
        &table_file,
        &[
            "maintenance",
            "--dry-run",
            "--json",
            "--actor",
            "human:test",
            "--data-dir",
            data_str,
        ],
        Some("en"),
    );
    assert_eq!(
        dry.status.code(),
        Some(0),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&dry.stdout),
        String::from_utf8_lossy(&dry.stderr)
    );
    let dry_lines: Vec<serde_json::Value> = String::from_utf8_lossy(&dry.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let dry_part = dry_lines
        .iter()
        .find(|line| line["part"] == "runtime-updates")
        .expect("runtime-updates part in dry-run maintenance");
    assert_eq!(dry_part["ok"], true);
    assert_eq!(dry_part["dryRun"], true);
    assert_eq!(dry_part["updatesAvailable"], 1);
    assert_eq!(dry_part["rows"].as_array().unwrap(), &expected_rows);
    assert_eq!(
        snapshot_tree(&data),
        before_tree,
        "dry-run maintenance must not write to the data dir"
    );
    assert_eq!(
        sha256_hex(&std::fs::read(data.join("runtimes/registry.json")).unwrap()),
        before_registry,
        "registry bytes must be unchanged"
    );

    // Non-dry-run maintenance --json also emits the exact same runtime-updates rows
    // and leaves registry.json untouched.
    let live = run_wefton(
        &home,
        &table_file,
        &[
            "maintenance",
            "--json",
            "--actor",
            "human:test",
            "--data-dir",
            data_str,
        ],
        Some("en"),
    );
    assert_eq!(
        live.status.code(),
        Some(0),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&live.stdout),
        String::from_utf8_lossy(&live.stderr)
    );
    let live_lines: Vec<serde_json::Value> = String::from_utf8_lossy(&live.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let live_part = live_lines
        .iter()
        .find(|line| line["part"] == "runtime-updates")
        .expect("runtime-updates part in maintenance");
    assert_eq!(live_part["ok"], true);
    assert_eq!(live_part["updatesAvailable"], 1);
    assert_eq!(live_part["rows"].as_array().unwrap(), &expected_rows);
    assert_eq!(
        sha256_hex(&std::fs::read(data.join("runtimes/registry.json")).unwrap()),
        before_registry,
        "maintenance must leave registry.json unchanged"
    );
}

/// Synthetic credential that passes the runtime-id charset rule, so only the
/// output scrubber stands between it and the check output.
const SYNTHETIC_CREDENTIAL: &str = "ghp\x5fABCDEFGHIJKLMNOPQRSTUVWX";

#[test]
fn lnx_d44_b1_check_scrubs_credentials() {
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let home = temp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let data = temp.path().join("data");
    let state = open_state(&data);
    // Credential-shaped admitted version straight from the registry.
    mark_ready_stub(&state, "meta.muse", SYNTHETIC_CREDENTIAL);
    mark_ready_stub(&state, "xai.grok", "1.0.0");

    let table_file = temp.path().join("table.json");
    std::fs::write(
        &table_file,
        serde_json::Value::Array(vec![
            dummy_table_row("openai.codex", "0.2.0"),
            dummy_table_row("meta.muse", "1.0.0"),
            // Credential-shaped reviewed version from the table.
            dummy_table_row("xai.grok", SYNTHETIC_CREDENTIAL),
        ])
        .to_string(),
    )
    .unwrap();

    let data_str = data.to_str().unwrap();
    let out = run_wefton(
        &home,
        &table_file,
        &[
            "setup",
            "fetch",
            "--check",
            "--json",
            "--data-dir",
            data_str,
        ],
        Some("en"),
    );
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains(SYNTHETIC_CREDENTIAL),
        "check output must never echo the credential: {stdout}"
    );
    let rows: Vec<serde_json::Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let by_id: BTreeMap<String, serde_json::Value> = rows
        .into_iter()
        .map(|r| (r["runtime_id"].as_str().unwrap().to_owned(), r))
        .collect();
    assert_eq!(by_id["meta.muse"]["status"], "unknown");
    assert_eq!(by_id["meta.muse"]["reason"], "admitted_version_unparseable");
    assert!(
        by_id["meta.muse"]["admitted"].is_null(),
        "unsafe admitted version must be omitted: {}",
        by_id["meta.muse"]
    );
    assert_eq!(by_id["xai.grok"]["status"], "unknown");
    assert_eq!(by_id["xai.grok"]["reason"], "reviewed_version_unparseable");
    assert!(
        by_id["xai.grok"]["reviewed"].is_null(),
        "unsafe reviewed version must be omitted: {}",
        by_id["xai.grok"]
    );

    // Credential passed as a --runtime filter: never echoed, in neither the
    // id field nor either message.
    let filtered = run_wefton(
        &home,
        &table_file,
        &[
            "setup",
            "fetch",
            "--check",
            "--runtime",
            SYNTHETIC_CREDENTIAL,
            "--json",
            "--data-dir",
            data_str,
        ],
        Some("en"),
    );
    assert_eq!(filtered.status.code(), Some(0));
    let filtered_out = String::from_utf8_lossy(&filtered.stdout);
    assert!(
        !filtered_out.contains(SYNTHETIC_CREDENTIAL),
        "filter id must never be echoed: {filtered_out}"
    );
    let filtered_rows: Vec<serde_json::Value> = filtered_out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(filtered_rows.len(), 1);
    assert_eq!(filtered_rows[0]["runtime_id"], "invalid");
    assert_eq!(filtered_rows[0]["reason"], "runtime_id_invalid");
}

#[test]
fn lnx_d44_b1_table_override_failure_hides_path() {
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let home = temp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let data = temp.path().join("data");
    // The override path carries a marker: it must never reach the output.
    let missing = temp.path().join("override-marker-9f2c7d-table.json");
    assert!(!missing.exists());

    let out = run_wefton(
        &home,
        &missing,
        &[
            "setup",
            "fetch",
            "--check",
            "--json",
            "--data-dir",
            data.to_str().unwrap(),
        ],
        Some("en"),
    );
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("cannot read the fetch table override"),
        "{stderr}"
    );
    assert!(stderr.contains("無法讀取擷取表格覆寫"), "{stderr}");
    assert!(
        !stderr.contains("override-marker-9f2c7d"),
        "override path must never be echoed: {stderr}"
    );
    assert!(
        !String::from_utf8_lossy(&out.stdout).contains("override-marker-9f2c7d"),
        "override path must never reach stdout"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn lnx_d44_b1_maintenance_table_override_failure() {
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let home = temp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let data = temp.path().join("data");
    let state = open_state(&data);
    std::fs::create_dir_all(data.join("locks")).unwrap();
    std::fs::write(
        data.join("sandbox.json"),
        r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
    )
    .unwrap();
    let init_event = wefton_state_ports::audit::sanitize_audit_event(
        "human:test",
        "test.seed",
        &wefton_foundation::core_error::JsonValue::Null,
        &wefton_foundation::core_error::JsonValue::Null,
        &wefton_foundation::core_error::JsonValue::Null,
        &wefton_foundation::redact::held_value_registry(),
    )
    .unwrap();
    state.audit().append(&init_event, &mut |_| {}).unwrap();

    let missing = temp.path().join("override-marker-9f2c7d-table.json");
    let data_str = data.to_str().unwrap();
    let dry = run_wefton(
        &home,
        &missing,
        &[
            "maintenance",
            "--dry-run",
            "--only",
            "runtime-updates",
            "--json",
            "--actor",
            "human:test",
            "--data-dir",
            data_str,
        ],
        Some("en"),
    );
    assert_eq!(
        dry.status.code(),
        Some(0),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&dry.stdout),
        String::from_utf8_lossy(&dry.stderr)
    );
    let stdout = String::from_utf8_lossy(&dry.stdout);
    assert!(
        !stdout.contains("override-marker-9f2c7d"),
        "override path must never be echoed: {stdout}"
    );
    let lines: Vec<serde_json::Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let part = lines
        .iter()
        .find(|line| line["part"] == "runtime-updates")
        .expect("runtime-updates part in dry-run maintenance");
    assert_eq!(part["ok"], false);
    assert_eq!(part["reason"], "fetch_table_unreadable");
    assert_eq!(
        part["message"],
        "cannot read the fetch table override / 無法讀取擷取表格覆寫"
    );
}

#[test]
fn lnx_d44_b1_check_data_dir_file_is_error() {
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let home = temp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let table_file = temp.path().join("table.json");
    std::fs::write(
        &table_file,
        serde_json::Value::Array(vec![dummy_table_row("openai.codex", "0.2.0")]).to_string(),
    )
    .unwrap();

    // A regular file where the data dir belongs is surfaced, never empty.
    let file = temp.path().join("data-file");
    std::fs::write(&file, b"not a directory").unwrap();
    let out = run_wefton(
        &home,
        &table_file,
        &[
            "setup",
            "fetch",
            "--check",
            "--json",
            "--data-dir",
            file.to_str().unwrap(),
        ],
        Some("en"),
    );
    assert_eq!(
        out.status.code(),
        Some(1),
        "a file --data-dir must fail, not read empty: stdout: {} stderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("data directory path exists but is not a folder"),
        "{stderr}"
    );
    assert!(
        stderr.contains("資料目錄路徑已存在，但不是資料夾"),
        "{stderr}"
    );

    // Other metadata failures are surfaced too: a path below a regular file
    // fails metadata with ENOTDIR, never NotFound.
    #[cfg(unix)]
    {
        let below_file = file.join("child");
        let out = run_wefton(
            &home,
            &table_file,
            &[
                "setup",
                "fetch",
                "--check",
                "--json",
                "--data-dir",
                below_file.to_str().unwrap(),
            ],
            Some("en"),
        );
        assert_eq!(
            out.status.code(),
            Some(1),
            "ENOTDIR --data-dir must fail: stdout: {} stderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("cannot read the data directory"),
            "{stderr}"
        );
        assert!(stderr.contains("無法讀取資料目錄"), "{stderr}");
    }
}

#[test]
fn lnx_d44_b1_check_corrupt_registry_reason() {
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let home = temp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let data = temp.path().join("data");
    open_state(&data);
    std::fs::create_dir_all(data.join("runtimes")).unwrap();
    std::fs::write(data.join("runtimes/registry.json"), b"{corrupt").unwrap();
    let table_file = temp.path().join("table.json");
    std::fs::write(
        &table_file,
        serde_json::Value::Array(vec![dummy_table_row("openai.codex", "0.2.0")]).to_string(),
    )
    .unwrap();

    let out = run_wefton(
        &home,
        &table_file,
        &[
            "setup",
            "fetch",
            "--check",
            "--json",
            "--data-dir",
            data.to_str().unwrap(),
        ],
        Some("zh-TW"),
    );
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("cannot read the runtime registry"),
        "{stderr}"
    );
    assert!(stderr.contains("無法讀取執行環境註冊表"), "{stderr}");
}

#[cfg(target_os = "linux")]
#[test]
fn lnx_d44_b1_maintenance_corrupt_registry_reason() {
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let home = temp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let data = temp.path().join("data");
    let state = open_state(&data);
    std::fs::create_dir_all(data.join("locks")).unwrap();
    std::fs::write(
        data.join("sandbox.json"),
        r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
    )
    .unwrap();
    let init_event = wefton_state_ports::audit::sanitize_audit_event(
        "human:test",
        "test.seed",
        &wefton_foundation::core_error::JsonValue::Null,
        &wefton_foundation::core_error::JsonValue::Null,
        &wefton_foundation::core_error::JsonValue::Null,
        &wefton_foundation::redact::held_value_registry(),
    )
    .unwrap();
    state.audit().append(&init_event, &mut |_| {}).unwrap();
    std::fs::create_dir_all(data.join("runtimes")).unwrap();
    std::fs::write(data.join("runtimes/registry.json"), b"{corrupt").unwrap();
    let table_file = temp.path().join("table.json");
    std::fs::write(&table_file, "[]").unwrap();

    let data_str = data.to_str().unwrap();
    let dry = run_wefton(
        &home,
        &table_file,
        &[
            "maintenance",
            "--dry-run",
            "--only",
            "runtime-updates",
            "--json",
            "--actor",
            "human:test",
            "--data-dir",
            data_str,
        ],
        Some("en"),
    );
    assert_eq!(
        dry.status.code(),
        Some(0),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&dry.stdout),
        String::from_utf8_lossy(&dry.stderr)
    );
    let lines: Vec<serde_json::Value> = String::from_utf8_lossy(&dry.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let part = lines
        .iter()
        .find(|line| line["part"] == "runtime-updates")
        .expect("runtime-updates part in dry-run maintenance");
    assert_eq!(part["ok"], false);
    assert_eq!(part["reason"], "runtime_registry_unreadable");
    let message = part["message"].as_str().unwrap();
    assert!(
        message.contains("cannot read the runtime registry"),
        "{message}"
    );
    assert!(message.contains("無法讀取執行環境註冊表"), "{message}");
}

#[cfg(target_os = "linux")]
#[test]
fn lnx_d44_b1_table_override_fifo_refused() {
    let temp = wefton_testkit::ForceTempDir::new().unwrap();
    let home = temp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let data = temp.path().join("data");
    let state = open_state(&data);
    std::fs::create_dir_all(data.join("locks")).unwrap();
    std::fs::write(
        data.join("sandbox.json"),
        r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
    )
    .unwrap();
    let init_event = wefton_state_ports::audit::sanitize_audit_event(
        "human:test",
        "test.seed",
        &wefton_foundation::core_error::JsonValue::Null,
        &wefton_foundation::core_error::JsonValue::Null,
        &wefton_foundation::core_error::JsonValue::Null,
        &wefton_foundation::redact::held_value_registry(),
    )
    .unwrap();
    state.audit().append(&init_event, &mut |_| {}).unwrap();

    // A fifo with no writer: a blocking open would hang past the bounded
    // command timeout and fail this test; the checked reader refuses it.
    let fifo = temp.path().join("table.fifo");
    let mkfifo = Command::new("mkfifo")
        .arg(&fifo)
        .output()
        .expect("mkfifo available on Linux");
    assert!(mkfifo.status.success());

    let data_str = data.to_str().unwrap();
    let dry = run_wefton(
        &home,
        &fifo,
        &[
            "maintenance",
            "--dry-run",
            "--only",
            "runtime-updates",
            "--json",
            "--actor",
            "human:test",
            "--data-dir",
            data_str,
        ],
        Some("en"),
    );
    assert_eq!(
        dry.status.code(),
        Some(0),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&dry.stdout),
        String::from_utf8_lossy(&dry.stderr)
    );
    let lines: Vec<serde_json::Value> = String::from_utf8_lossy(&dry.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let part = lines
        .iter()
        .find(|line| line["part"] == "runtime-updates")
        .expect("runtime-updates part in dry-run maintenance");
    assert_eq!(part["ok"], false);
    assert_eq!(part["reason"], "fetch_table_unreadable");

    // The setup entry shares the same reader: prompt refusal, no hang.
    let out = run_wefton(
        &home,
        &fifo,
        &[
            "setup",
            "fetch",
            "--check",
            "--json",
            "--data-dir",
            data_str,
        ],
        Some("en"),
    );
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("cannot read the fetch table override"),
        "{stderr}"
    );
}

#[cfg(all(debug_assertions, any(target_os = "linux", windows)))]
mod trusted_updates;
