//! CLIFRESH THE FIRST USE: on a fresh empty data dir with no reachable
//! list, `setup fetch` sets up every first-release runtime from the one
//! table. Five fetch over loopback (codex, copilot, muse, agy, grok); pi's
//! origin is down, so the run prints the one-sentence message and records
//! the attempts. Nothing here touches the internet.

use sha2::Digest;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use wefton::app_entry::host_admission::AdmittedCandidate;
use wefton::app_entry::runtime_fetch::{RuntimeFetchPort, RuntimeListInputs};
use wefton::app_entry::runtime_isolated::{IsolatedRuntimePort, checked_launch};
use wefton::app_entry::setup_fetch::{SetupFetchInputs, run_setup_fetch};
use wefton_artifacts::http_transfer::HttpAdapter;
use wefton_state_ports::store::StatePorts;
use wefton_testkit::snapshot_tempdir::{SnapshotTempDir, snapshot_tempdir};

/// The one table's rows: id, version, source kind, entry, executable name.
const ROWS: [(&str, &str, &str, &str, &str); 6] = [
    (
        "openai.codex",
        "0.180.0",
        "npm_tarball",
        "vendor/x86_64-unknown-linux-musl/bin/codex",
        "codex",
    ),
    (
        "github.copilot",
        "1.0.129",
        "npm_tarball",
        "copilot",
        "copilot",
    ),
    (
        "meta.muse",
        "1.5.5-R11585.1",
        "https_binary",
        "muse",
        "muse",
    ),
    (
        "google.agy",
        "1.6.7",
        "https_archive",
        "antigravity",
        "antigravity",
    ),
    ("xai.grok", "2.0.31", "https_binary", "grok", "grok"),
    ("pi.pi", "1.12.0", "https_archive", "pi/pi", "pi"),
];

fn script_for(id: &str, version: &str) -> Vec<u8> {
    // Grok and Copilot admission reads the first version line by a
    // strict rule: the fixture prints a real-shaped line carrying the
    // table's version, like the real binaries do.
    let line = match id {
        "github.copilot" => format!("GitHub Copilot CLI {version}."),
        "xai.grok" => format!("grok {version}"),
        _ => format!("fixture-{id}"),
    };
    format!("#!/bin/sh\necho {line}\n").into_bytes()
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn sri(bytes: &[u8]) -> String {
    use base64::Engine as _;
    format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(sha2::Sha512::digest(bytes))
    )
}

/// An npm tarball: members under `package/`, POSIX ustar headers.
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

/// A release archive: literal member paths, GNU-format headers, like the
/// real pi archive (magic `ustar  \0`).
fn gnu_tarball(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (name, content) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder.append_data(&mut header, name, *content).unwrap();
    }
    let raw = builder.into_inner().unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&raw).unwrap();
    gz.finish().unwrap()
}

/// The real codex release shape: the executable deep in
/// `vendor/<triple>/bin/` with its helper closure beside it, plus payload
/// files no pin covers. All pinned files carry the fixture script bytes.
fn codex_layout_tarball(exe: &[u8]) -> Vec<u8> {
    // The real npm layout: every member under vendor/<triple>/ (`tarball`
    // adds the `package/` wrapper itself), exactly the executable and the
    // helper relpaths the row pins.
    let triple = "x86_64-unknown-linux-musl";
    let root = format!("vendor/{triple}");
    tarball(&[
        (&format!("{root}/bin/codex"), exe),
        (&format!("{root}/bin/codex-code-mode-host"), exe),
        (&format!("{root}/codex-path/rg"), exe),
        (&format!("{root}/codex-resources/bwrap"), exe),
    ])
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

fn codex_schema_dump() -> BTreeMap<String, Vec<u8>> {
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

/// The isolated port answers from the candidate's path: the fetched layout
/// names the runtime, so one port serves all six version lines. Only codex
/// has schema files to dump; the rest are empty-contract runtimes.
struct VersionByPath {
    dump: BTreeMap<String, Vec<u8>>,
}

fn fixture_registry(codex_hash: &str) -> Vec<wefton_transports::runtime_identity::RuntimeIdentity> {
    let mut identity = wefton_transports::session_rpc::reviewed_codex_identity();
    // The registry mirrors the fixture pins (leaked statics are fine in
    // tests: one rig per test).
    let leaked: &'static str = Box::leak(codex_hash.to_owned().into_boxed_str());
    identity.binary_hash = leaked;
    identity.linux_code_mode_host_hash = leaked;
    identity.linux_bwrap_hash = leaked;
    identity.linux_rg_hash = leaked;
    vec![(&identity).into()]
}

fn runtime_of(candidate: &AdmittedCandidate) -> &str {
    // The candidate launches from an isolation snapshot, sometimes via a
    // /proc fd path, so match the executable's own name after resolving
    // links: every runtime's name is unique across the six.
    let launch = checked_launch(candidate).unwrap_or("");
    let resolved = std::fs::read_link(launch)
        .map(|target| target.to_string_lossy().into_owned())
        .unwrap_or_default();
    for (id, _, _, _, exe) in ROWS {
        let suffix = format!("/{exe}");
        if [launch, resolved.as_str()]
            .iter()
            .any(|path| *path == exe || path.ends_with(suffix.as_str()))
        {
            return id;
        }
    }
    panic!("unknown candidate: {launch} -> {resolved}")
}

impl IsolatedRuntimePort for VersionByPath {
    fn version_line(
        &self,
        candidate: &AdmittedCandidate,
        _timeout: Duration,
    ) -> Result<String, &'static str> {
        checked_launch(candidate)?;
        let id = runtime_of(candidate);
        let (_, version, _, _, exe) = ROWS.iter().find(|row| row.0 == id).unwrap();
        // The fake stands in for the real binaries: Grok and Copilot
        // admission reads the first version line by a strict rule, so
        // the fake prints their real shapes.
        match id {
            "github.copilot" => Ok(format!("GitHub Copilot CLI {version}.")),
            "xai.grok" => Ok(format!("grok {version}")),
            _ => Ok(format!("{exe} {version}")),
        }
    }

    fn agy_login_status(&self, candidate: &AdmittedCandidate, _timeout: Duration) -> bool {
        checked_launch(candidate).is_ok() && runtime_of(candidate) == "google.agy"
    }

    fn help_surface(
        &self,
        candidate: &AdmittedCandidate,
        _timeout: Duration,
    ) -> Result<Vec<u8>, &'static str> {
        checked_launch(candidate)?;
        match runtime_of(candidate) {
            "meta.muse" => Ok(
                b"muse --json --disable-approval --yolo --trust-workspace --model --reasoning-effort --contributor-mode --session-id"
                    .to_vec(),
            ),
            "xai.grok" => Ok(b"grok -p --output-format --always-approve".to_vec()),
            "pi.pi" => Ok(
                b"pi -p --mode --provider --tools --no-context-files --extension --skill --session-dir --session-id"
                    .to_vec(),
            ),
            _ => Err("no help surface"),
        }
    }

    fn schema_files(
        &self,
        candidate: &AdmittedCandidate,
        _files: &[&str],
        _timeout: Duration,
    ) -> Result<BTreeMap<String, Vec<u8>>, &'static str> {
        checked_launch(candidate)?;
        if runtime_of(candidate) == "openai.codex" {
            Ok(self.dump.clone())
        } else {
            Ok(BTreeMap::new())
        }
    }
}

struct NeverFetch;

impl RuntimeFetchPort for NeverFetch {
    fn fetch(&self, url: &str, _max_bytes: u64) -> Result<Vec<u8>, String> {
        panic!("trial list fetch must never run: {url}");
    }
}

/// A loopback origin serving one body per path.
struct RouteServer {
    base: String,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl RouteServer {
    fn start(routes: BTreeMap<String, Vec<u8>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let stop = Arc::clone(&stop);
            thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut socket, _)) => {
                            socket.set_nonblocking(false).unwrap();
                            let _ = socket.set_read_timeout(Some(Duration::from_secs(10)));
                            let _ = socket.set_write_timeout(Some(Duration::from_secs(10)));
                            let mut buf = [0u8; 8192];
                            let n = socket.read(&mut buf).unwrap_or(0);
                            if n == 0 {
                                continue;
                            }
                            let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                            let path = head
                                .lines()
                                .next()
                                .and_then(|line| line.split_whitespace().nth(1))
                                .unwrap_or("/");
                            match routes.get(path) {
                                Some(body) => {
                                    let _ = socket.write_all(
                                        format!(
                                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                            body.len()
                                        )
                                        .as_bytes(),
                                    );
                                    let _ = socket.write_all(body);
                                }
                                None => {
                                    let _ = socket.write_all(
                                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                    );
                                }
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(1));
                        }
                        Err(_) => break,
                    }
                }
            })
        };
        Self {
            base: format!("http://127.0.0.1:{port}"),
            stop,
            worker: Some(worker),
        }
    }
}

impl Drop for RouteServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// The one table: all six rows with the packed versions, stub URLs, and
/// SRIs of the served bytes. pi's URL names a port nothing listens on.
fn table_text(base: &str, bodies: &BTreeMap<String, Vec<u8>>, dead: &str) -> String {
    let rows: Vec<serde_json::Value> = ROWS
        .iter()
        .map(|(id, version, kind, entry, _)| {
            let (url, body) = if *id == "pi.pi" {
                (format!("{dead}/pi.tgz"), bodies["/grok"].clone())
            } else {
                let route = match *id {
                    "openai.codex" => "/codex.tgz",
                    "github.copilot" => "/copilot.tgz",
                    "meta.muse" => "/muse",
                    "google.agy" => "/agy.tgz",
                    _ => "/grok",
                };
                (format!("{base}{route}"), bodies[route].clone())
            };
            serde_json::json!({
                "runtime_id": id,
                "channel": "stable",
                "version": version,
                "source_kind": kind,
                "artifacts": [{
                    "os": std::env::consts::OS,
                    "arch": std::env::consts::ARCH,
                    "url": url,
                    "sri": sri(&body),
                    "triple": format!("{}-unknown-{}-musl", std::env::consts::ARCH, std::env::consts::OS),
                    "windows": cfg!(windows),
                    "max_bytes": 1u64 << 20,
                    "entry": entry,
                }],
            })
        })
        .collect();
    serde_json::Value::Array(rows).to_string()
}

/// Only pin the served version. Reusing the script hash for another
/// release would make the hash lookup identify the wrong version.
fn fixture_floor(
    scripts: &BTreeMap<String, Vec<u8>>,
    bodies: &BTreeMap<String, Vec<u8>>,
) -> wefton_contracts::runtime_list::document::ListDocument {
    let mut floor = wefton_contracts::runtime_list::production_floor().unwrap();
    for block in &mut floor.clis {
        let Some(&(_, version, _, _, _)) = ROWS.iter().find(|row| row.0 == block.runtime_id) else {
            continue;
        };
        let hash = sha256_hex(&scripts[&block.runtime_id]);
        let row = block
            .versions
            .iter_mut()
            .find(|row| row.version == version)
            .unwrap();
        for platform in &mut row.platforms {
            if platform.os != std::env::consts::OS || platform.arch != std::env::consts::ARCH {
                continue;
            }
            platform.executable.sha256 = hash.clone();
            for helper in &mut platform.helpers {
                helper.sha256 = hash.clone();
            }
            if let Some(sha) = platform.manifest_sha256.as_mut() {
                *sha = hash.clone();
            }
            if block.runtime_id == "google.agy" {
                platform.archive_sri = Some(sri(&bodies["/agy.tgz"]));
            }
        }
    }
    floor
}

struct Rig {
    _temp: SnapshotTempDir,
    root: PathBuf,
    state: Arc<dyn StatePorts>,
    _server: RouteServer,
    table: String,
    floor: wefton_contracts::runtime_list::document::ListDocument,
    registry: Vec<wefton_transports::runtime_identity::RuntimeIdentity>,
    dead_pi_url: String,
}

impl Rig {
    fn open() -> Self {
        let scripts: BTreeMap<String, Vec<u8>> = ROWS
            .iter()
            .map(|(id, version, _, _, _)| (id.to_string(), script_for(id, version)))
            .collect();
        let bodies = BTreeMap::from([
            (
                "/codex.tgz".to_owned(),
                codex_layout_tarball(&scripts["openai.codex"]),
            ),
            (
                "/copilot.tgz".to_owned(),
                tarball(&[("copilot", &scripts["github.copilot"])]),
            ),
            ("/muse".to_owned(), scripts["meta.muse"].clone()),
            (
                "/agy.tgz".to_owned(),
                gnu_tarball(&[("antigravity", &scripts["google.agy"])]),
            ),
            ("/grok".to_owned(), scripts["xai.grok"].clone()),
        ]);
        let server = RouteServer::start(bodies.clone());
        // A port nothing listens on: pi's origin is down.
        let dead = {
            let probe = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = probe.local_addr().unwrap().port();
            drop(probe);
            format!("http://127.0.0.1:{port}")
        };
        let table = table_text(&server.base, &bodies, &dead);
        let floor = fixture_floor(&scripts, &bodies);
        let registry = fixture_registry(&sha256_hex(&scripts["openai.codex"]));
        let temp = snapshot_tempdir();
        let root = temp.path().to_path_buf();
        let state: Arc<dyn StatePorts> = Arc::new(wefton_storage::st_store::storage_state_ports(
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: root.clone(),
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
            Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap()),
            Box::new(
                wefton_host_state::signin_store::host_credential_store(&root, vec![]).unwrap(),
            ),
        ));
        let dead_pi_url = format!("{dead}/pi.tgz");
        Self {
            _temp: temp,
            root,
            state,
            _server: server,
            table,
            floor,
            registry,
            dead_pi_url,
        }
    }

    fn run(&self, dir: &Path, argv: &[&str]) -> (i32, String) {
        let argv: Vec<String> = argv.iter().map(ToString::to_string).collect();
        let mut out = Vec::new();
        let clock = wefton_process::clock::NativeClock;
        let http = HttpAdapter;
        let status = run_setup_fetch(SetupFetchInputs {
            argv: &argv,
            data_dir: dir,
            table_text: &self.table,
            actor: Some("human:test"),
            ensure_sandbox: Arc::new(|dir: &Path| {
                std::fs::write(dir.join("sandbox.json"), "{}\n").is_ok()
            }),
            state: self.state.as_ref(),
            clock: &clock,
            http: &http,
            isolated: Arc::new(VersionByPath {
                dump: codex_schema_dump(),
            }),
            list: RuntimeListInputs {
                floor: self.floor.clone(),
                list_keys: Vec::new(),
                npm_keys: Vec::new(),
                source: None,
                fetch: Arc::new(NeverFetch),
                // The hashless fetched-copy path binds its record to a
                // machine; the signed fast path (codex and friends) does
                // not need one.
                machine_id: Some("trial-machine".into()),
                os: std::env::consts::OS,
                arch: std::env::consts::ARCH,
            },
            registry: self.registry.clone(),
            data_dir_identity: self.root.to_string_lossy().into_owned(),
            timeout: Duration::from_secs(10),
            windows_rules: false,
            out: &mut out,
        })
        .unwrap();
        (status, String::from_utf8(out).unwrap())
    }
}

fn json_rows(output: &str) -> Vec<serde_json::Value> {
    output
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

#[test]
fn first_use_sets_up_every_runtime_from_one_table() {
    // The one table names the packed versions.
    let packed = wefton_contracts::runtime_list::production_floor().unwrap();
    for (id, version, _, _, _) in ROWS {
        let block = packed.block(id).unwrap_or_else(|| panic!("{id} packed"));
        assert!(
            block.versions.iter().any(|row| row.version == version),
            "{id} {version} packed"
        );
    }
    let rig = Rig::open();
    // A fresh empty data folder: nothing fetched, no list, no attempts.
    let data = rig.root.join("data");
    std::fs::create_dir(&data).unwrap();
    assert!(std::fs::read_dir(&data).unwrap().next().is_none());

    // Five runtimes fetch and admit over loopback.
    for (id, version, _, _, exe) in ROWS.iter().filter(|row| row.0 != "pi.pi") {
        let (status, output) = rig.run(&data, &["fetch", "--runtime", id, "--json"]);
        assert_eq!(status, 0, "{id}: {output}");
        let rows = json_rows(&output);
        assert_eq!(rows.len(), 1, "{id}: {output}");
        assert_eq!(rows[0]["runtime_id"], *id, "{id}: {output}");
        assert_eq!(rows[0]["ok"], true, "{id}: {output}");
        assert_eq!(rows[0]["version"], *version, "{id}: {output}");
        assert_eq!(rows[0]["admitted"], true, "{id}: {output}");
        assert_ne!(rows[0]["admission"], "user_confirmed", "{id}: {output}");
        let executable = rows[0]["executable"].as_str().unwrap().to_owned();
        assert!(
            executable.contains(&format!("fetched/{id}/")),
            "{id}: {executable}"
        );
        assert!(Path::new(&executable).is_file(), "{id}: {executable}");
        assert!(
            executable.ends_with(exe),
            "{id}: the placed executable keeps its name: {executable}"
        );
    }

    let (status, output) = rig.run(&data, &["fetch", "--runtime", "pi.pi"]);
    assert_eq!(status, 2, "{output}");
    assert!(output.contains("api_key_models_disabled"), "{output}");
    std::fs::write(
        data.join("context.json"),
        br#"{"answers":{"allowApiKeyModels":"on"}}"#,
    )
    .unwrap();
    // With consent, pi's origin is down and nothing is packed.
    let (status, output) = rig.run(&data, &["fetch", "--runtime", "pi.pi"]);
    assert_eq!(status, 1, "{output}");
    assert_eq!(
        output.lines().last().unwrap_or_default(),
        format!(
            "cannot set up pi.pi 1.12.0: {} is unreachable and no usable copy is on disk, \
             check the proxy and run `wefton setup fetch --runtime pi.pi` again. To use a local program, enter `wefton setup --runtime pi.pi --runtime-binary` followed by its path.",
            rig.dead_pi_url
        )
    );

    // The attempts file shows the order and what was tried, per runtime.
    let attempts = std::fs::read(data.join("runtimes").join("setup-attempts.json")).unwrap();
    let attempts: serde_json::Value = serde_json::from_slice(&attempts).unwrap();
    for (id, _, _, _, _) in ROWS.iter().filter(|row| row.0 != "pi.pi") {
        let entries = attempts[id].as_array().unwrap();
        assert_eq!(entries.len(), 1, "{id}: {attempts}");
        assert_eq!(entries[0]["kind"], "fetch");
        assert_eq!(entries[0]["outcome"], "ok");
    }
    let pi = attempts["pi.pi"].as_array().unwrap();
    assert_eq!(pi.len(), 1, "{attempts}");
    assert_eq!(pi[0]["kind"], "fetch");
    assert_eq!(pi[0]["outcome"], "unreachable");
    assert_eq!(pi[0]["address"], rig.dead_pi_url);

    // A second fetch is a verified no-op, not a second download.
    let (status, output) = rig.run(&data, &["fetch", "--runtime", "openai.codex"]);
    assert_eq!(status, 0, "{output}");
    assert!(output.contains("already present"), "{output}");
}
