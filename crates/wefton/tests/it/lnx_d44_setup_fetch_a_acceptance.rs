//! `setup fetch` through the
//! production handler, against a loopback fixture server. The fixture table
//! row and the fixture signed-list floor are data; the code path (fetch,
//! verify, place, admit) is the production one. Nothing here touches the
//! internet.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use wefton::app_entry::host_admission::AdmittedCandidate;
use wefton::app_entry::runtime_fetch::{RuntimeFetchPort, RuntimeListInputs};
use wefton::app_entry::runtime_isolated::{IsolatedRuntimePort, checked_launch};
use wefton::app_entry::setup_fetch::{SetupFetchInputs, run_setup_fetch};
use wefton_artifacts::http_transfer::HttpAdapter;
use wefton_state_ports::store::StatePorts;
use wefton_testkit::snapshot_tempdir::{SnapshotTempDir, snapshot_tempdir};

const ID: &str = "openai.codex";
const VERSION: &str = "0.163.0";
const SCRIPT: &[u8] = b"#!/bin/sh\necho 0.163.0\n";

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    wefton_contracts::runtime_list::hex(&Sha256::digest(bytes))
}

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

/// The fixture signed-list floor: the production floor with the codex row's
/// executable and helper pins replaced by the fixture binary hash. Trusted
/// directly (no signature, no fetch), like the unit-test floors.
fn fixture_floor(exe_hash: &str) -> wefton_contracts::runtime_list::document::ListDocument {
    let mut floor = wefton_contracts::runtime_list::production_floor().unwrap();
    for block in floor.clis.iter_mut().filter(|block| block.runtime_id == ID) {
        for row in block.versions.iter_mut() {
            for platform in row.platforms.iter_mut() {
                platform.executable.sha256 = exe_hash.to_owned();
                for helper in platform.helpers.iter_mut() {
                    helper.sha256 = exe_hash.to_owned();
                }
            }
        }
    }
    floor
}

/// The fixture floor renamed to another runtime id: the production codex
/// block (the only one the floor ships) with fixture hashes and the fixture
/// version, so admission verifies content the same way for any id under
/// test. The id itself is cosmetic to fetch and admission; the bytes and
/// the layout are what the tests vary.
fn fixture_floor_renamed(
    id: &str,
    exe_hash: &str,
    exe_relpath: &str,
) -> wefton_contracts::runtime_list::document::ListDocument {
    let mut floor = wefton_contracts::runtime_list::production_floor().unwrap();
    let mut block = floor
        .clis
        .iter()
        .find(|block| block.runtime_id == ID)
        .unwrap()
        .clone();
    block.runtime_id = id.to_owned();
    block.min_version = VERSION.to_owned();
    for row in block.versions.iter_mut() {
        row.version = VERSION.to_owned();
        row.admission = "signed".to_owned();
        for platform in row.platforms.iter_mut() {
            platform.executable.relpath = exe_relpath.to_owned();
            platform.executable.sha256 = exe_hash.to_owned();
            for helper in platform.helpers.iter_mut() {
                helper.sha256 = exe_hash.to_owned();
            }
        }
    }
    // This synthetic release has its own minimum. The production
    // policy belongs to the real package, not to the renamed fixture.
    floor.policies.retain(|policy| policy.runtime_id != id);
    floor.clis = vec![block];
    floor
}

fn floor_without_runtime() -> wefton_contracts::runtime_list::document::ListDocument {
    let mut floor = wefton_contracts::runtime_list::production_floor().unwrap();
    floor.clis.clear();
    floor.policies.clear();
    floor
}

struct NeverFetch;

impl RuntimeFetchPort for NeverFetch {
    fn fetch(&self, url: &str, _max_bytes: u64) -> Result<Vec<u8>, String> {
        panic!("fixture list fetch must never run: {url}");
    }
}

struct Scripted {
    dump: BTreeMap<String, Vec<u8>>,
    calls: Arc<AtomicUsize>,
}

impl IsolatedRuntimePort for Scripted {
    fn version_line(
        &self,
        candidate: &AdmittedCandidate,
        _timeout: Duration,
    ) -> Result<String, &'static str> {
        checked_launch(candidate)?;
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(format!("codex-cli {VERSION}"))
    }

    fn schema_files(
        &self,
        candidate: &AdmittedCandidate,
        _files: &[&str],
        _timeout: Duration,
    ) -> Result<BTreeMap<String, Vec<u8>>, &'static str> {
        checked_launch(candidate)?;
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.dump.clone())
    }
}

enum Serve {
    File(Vec<u8>),
    Redirect(String),
}

struct Server {
    url: String,
    hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
}

impl Server {
    fn start(serve: Serve) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let (stop, hits) = (Arc::clone(&stop), Arc::clone(&hits));
            thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut socket, _)) => {
                            socket.set_nonblocking(false).unwrap();
                            let _ = socket.set_read_timeout(Some(Duration::from_secs(5)));
                            let _ = socket.set_write_timeout(Some(Duration::from_secs(5)));
                            let mut buf = [0u8; 4096];
                            let n = socket.read(&mut buf).unwrap_or(0);
                            if n == 0 {
                                continue;
                            }
                            hits.fetch_add(1, Ordering::SeqCst);
                            match &serve {
                                Serve::File(body) => {
                                    let _ = socket.write_all(
                                        format!(
                                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                            body.len()
                                        )
                                        .as_bytes(),
                                    );
                                    let _ = socket.write_all(body);
                                }
                                Serve::Redirect(target) => {
                                    let _ = socket.write_all(
                                        format!(
                                            "HTTP/1.1 302 Found\r\nContent-Length: 0\r\nConnection: close\r\nLocation: {target}\r\n\r\n"
                                        )
                                        .as_bytes(),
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
            url: format!("http://127.0.0.1:{port}/artifact"),
            hits,
            stop,
            workers: vec![worker],
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

/// A vendor-like origin: serves one body in chunks with multi-second pauses
/// between them (the reviewed Muse binary is ~415 MB served over tens of
/// seconds; a gap between chunks is normal traffic, not an expired
/// deadline) and records the client's User-Agent. One connection at a time
/// is enough: a fetch makes one request.
struct SlowServer {
    url: String,
    ua: Arc<Mutex<Option<String>>>,
    hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl SlowServer {
    fn start(body: Vec<u8>, chunk: usize, pause: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let ua: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let (stop, hits, ua) = (Arc::clone(&stop), Arc::clone(&hits), Arc::clone(&ua));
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
                            hits.fetch_add(1, Ordering::SeqCst);
                            let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                            for line in head.lines().skip(1) {
                                if let Some((name, value)) = line.split_once(':')
                                    && name.eq_ignore_ascii_case("user-agent")
                                {
                                    *ua.lock().unwrap() = Some(value.trim().to_owned());
                                    break;
                                }
                            }
                            let _ = socket.write_all(
                                format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    body.len()
                                )
                                .as_bytes(),
                            );
                            let _ = socket.flush();
                            let mut pieces = body.chunks(chunk).peekable();
                            while let Some(piece) = pieces.next() {
                                if socket.write_all(piece).is_err() {
                                    break;
                                }
                                let _ = socket.flush();
                                if pieces.peek().is_some() {
                                    thread::sleep(pause);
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
            url: format!("http://127.0.0.1:{port}/artifact"),
            ua,
            hits,
            stop,
            worker: Some(worker),
        }
    }
}

impl Drop for SlowServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Deterministic incompressible padding: a gzip pass must not shrink the
/// slow body back into a fast one.
fn pad_bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed | 1;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.push((x >> 11) as u8);
    }
    out
}

/// The fixture tarball grown past 200 KB with padding entries: the CLI entry
/// and every floor-pinned helper still carry the fixture script bytes, so
/// admission passes exactly like the fast test.
fn large_fixture_tarball() -> Vec<u8> {
    let floor = fixture_floor(&sha256_hex(SCRIPT));
    let block = floor
        .clis
        .iter()
        .find(|block| block.runtime_id == ID)
        .unwrap();
    let row = &block.versions[0];
    let platform = row
        .platforms
        .iter()
        .find(|platform| {
            platform.os == std::env::consts::OS && platform.arch == std::env::consts::ARCH
        })
        .unwrap();
    let mut owned: Vec<(String, Vec<u8>)> = vec![("bin/fixcli".to_owned(), SCRIPT.to_vec())];
    for helper in &platform.helpers {
        owned.push((helper.relpath.clone(), SCRIPT.to_vec()));
    }
    for n in 0..8u64 {
        owned.push((
            format!("zz-pad/{n:04}.bin"),
            pad_bytes(0x9e37 + n, 32 * 1024),
        ));
    }
    let entries: Vec<(&str, &[u8])> = owned
        .iter()
        .map(|(name, content)| (name.as_str(), content.as_slice()))
        .collect();
    tarball(&entries)
}

fn table_for_full(
    url: &str,
    tgz: &[u8],
    max_bytes: u64,
    id: &str,
    entry: &str,
    kind: &str,
) -> String {
    serde_json::json!([{
        "runtime_id": id,
        "channel": "stable",
        "version": VERSION,
        "source_kind": kind,
        "artifacts": [{
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "url": url,
            "sri": sri(tgz),
            "triple": format!("{}-unknown-{}-{}", std::env::consts::ARCH, std::env::consts::OS, "musl"),
            "windows": cfg!(windows),
            "max_bytes": max_bytes,
            "entry": entry,
        }],
    }])
    .to_string()
}

fn table_for(url: &str, tgz: &[u8], max_bytes: u64) -> String {
    table_for_full(url, tgz, max_bytes, ID, "bin/fixcli", "npm_tarball")
}

/// The real codex vendor triple and executable name for this host: the
/// reviewed linux row ships `x86_64-unknown-linux-musl/bin/codex`, the
/// windows row `x86_64-pc-windows-msvc/bin/codex.exe` (both verified
/// against the real tarballs).
fn codex_vendor_shape() -> (&'static str, &'static str) {
    if cfg!(windows) {
        ("x86_64-pc-windows-msvc", "codex.exe")
    } else {
        ("x86_64-unknown-linux-musl", "codex")
    }
}

/// The real codex release shape: an npm tarball (`package/` root), POSIX
/// ustar headers, the executable deep in `vendor/<triple>/bin/` with its
/// helper closure beside it (the code-mode host next to it, bwrap one level
/// up under `codex-resources/` on linux; the floor's windows row pins no
/// bwrap, matching the real win32 tarball), plus payload files no pin
/// covers.
fn codex_layout_tarball() -> Vec<u8> {
    let (triple, exe) = codex_vendor_shape();
    let ext = if cfg!(windows) { ".exe" } else { "" };
    let mut owned: Vec<(String, &[u8])> = vec![
        (format!("vendor/{triple}/bin/{exe}"), SCRIPT),
        (
            format!("vendor/{triple}/bin/codex-code-mode-host{ext}"),
            SCRIPT,
        ),
        (format!("vendor/{triple}/codex-path/rg{ext}"), SCRIPT),
        (
            format!("vendor/{triple}/codex-resources/voice/lib/libz.so.1"),
            b"payload".as_slice(),
        ),
        ("package.json".to_owned(), b"{}".as_slice()),
    ];
    if !cfg!(windows) {
        owned.push((format!("vendor/{triple}/codex-resources/bwrap"), SCRIPT));
    }
    let entries: Vec<(&str, &[u8])> = owned
        .iter()
        .map(|(name, content)| (name.as_str(), *content))
        .collect();
    tarball(&entries)
}

/// A hand-built ustar symlink record: the tar builder's link output trips
/// this tar crate's raw iterator before the kind gate, so the link header
/// is written byte-exact here (name, `2` typeflag, link target, valid
/// checksum). The kind gate is header-flavor-independent.
fn ustar_symlink_header(name: &str, target: &str) -> [u8; 512] {
    let mut header = [0_u8; 512];
    header[..name.len()].copy_from_slice(name.as_bytes());
    header[100..108].copy_from_slice(b"0000777\0");
    header[124..136].copy_from_slice(b"00000000000\0");
    header[136..148].copy_from_slice(b"00000000000\0");
    header[148..156].copy_from_slice(b"        ");
    header[156] = b'2';
    header[157..157 + target.len()].copy_from_slice(target.as_bytes());
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    let sum: u32 = header.iter().map(|byte| u32::from(*byte)).sum();
    let digits = format!("{sum:06o}\0 ");
    header[148..156].copy_from_slice(digits.as_bytes());
    header
}

/// A tarball with literal member paths (no prefix added) and GNU-format
/// headers, like the real pi release archive (magic `ustar  \0`).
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

/// The fixture tarball: the CLI entry plus every helper the fixture floor's
/// host row pins, all carrying the fixture script bytes.
fn fixture_tarball() -> Vec<u8> {
    let floor = fixture_floor(&sha256_hex(SCRIPT));
    let block = floor
        .clis
        .iter()
        .find(|block| block.runtime_id == ID)
        .unwrap();
    let row = &block.versions[0];
    let platform = row
        .platforms
        .iter()
        .find(|platform| {
            platform.os == std::env::consts::OS && platform.arch == std::env::consts::ARCH
        })
        .unwrap();
    let mut entries = vec![("bin/fixcli", SCRIPT)];
    for helper in &platform.helpers {
        entries.push((helper.relpath.as_str(), SCRIPT));
    }
    tarball(&entries)
}

/// The real pi archive shape: GNU-format headers, a top-level `pi/` dir with
/// the `pi/pi` executable plus nested payload files, and every helper the
/// renamed floor's host row pins (same closure mechanics as production).
/// The version file pi answers from: pi reads its version from the
/// `package.json` helper beside its executable, and admission checks the
/// helper's hash and version against the signed row, so the fixture's
/// bytes and the fixture floor's helper entry must agree.
fn pi_package_json() -> Vec<u8> {
    format!(r#"{{"name":"pi","version":"{VERSION}"}}"#).into_bytes()
}

/// The renamed floor with the pi `package.json` helper the version probe
/// requires (`host_probe::pi_helper_version`): without it admission
/// refuses with `runtime_helper_unverified`.
fn pi_floor() -> wefton_contracts::runtime_list::document::ListDocument {
    let mut floor = fixture_floor_renamed("pi.pi", &sha256_hex(SCRIPT), "pi/pi");
    let package = pi_package_json();
    for block in floor
        .clis
        .iter_mut()
        .filter(|block| block.runtime_id == "pi.pi")
    {
        for row in block.versions.iter_mut() {
            for platform in row.platforms.iter_mut() {
                platform
                    .helpers
                    .push(wefton_contracts::runtime_list::document::HelperEntry {
                        name: "package.json".to_owned(),
                        relpath: "pi/package.json".to_owned(),
                        sha256: sha256_hex(&package),
                        gates_nested_sandbox_off: false,
                    });
            }
        }
    }
    floor
}

fn pi_layout_tarball() -> Vec<u8> {
    let floor = fixture_floor_renamed("pi.pi", &sha256_hex(SCRIPT), "pi/pi");
    let block = floor
        .clis
        .iter()
        .find(|block| block.runtime_id == "pi.pi")
        .unwrap();
    let row = &block.versions[0];
    let platform = row
        .platforms
        .iter()
        .find(|platform| {
            platform.os == std::env::consts::OS && platform.arch == std::env::consts::ARCH
        })
        .unwrap();
    let package = pi_package_json();
    // The tarball is built from owned bytes: the version file first, then
    // every helper the floor names (none of them is `package.json` here;
    // that entry lives on the test's floor only).
    let mut owned: Vec<(String, Vec<u8>)> = vec![
        ("pi/pi".to_owned(), SCRIPT.to_vec()),
        ("pi/package.json".to_owned(), package),
        ("pi/export-html/index.html".to_owned(), b"<x>".to_vec()),
    ];
    for helper in &platform.helpers {
        owned.push((helper.relpath.clone(), SCRIPT.to_vec()));
    }
    let entries: Vec<(&str, &[u8])> = owned
        .iter()
        .map(|(name, content)| (name.as_str(), content.as_slice()))
        .collect();
    gnu_tarball(&entries)
}

struct Rig {
    _temp: SnapshotTempDir,
    root: PathBuf,
    state: Arc<dyn StatePorts>,
    server: Option<Server>,
    table: String,
    floor: wefton_contracts::runtime_list::document::ListDocument,
    registry: Vec<wefton_transports::runtime_identity::RuntimeIdentity>,
    version_calls: Arc<AtomicUsize>,
}

fn fixture_registry() -> Vec<wefton_transports::runtime_identity::RuntimeIdentity> {
    let mut identity = wefton_transports::session_rpc::reviewed_codex_identity();
    // The registry mirrors the fixture pins (leaked statics are fine in
    // tests: one rig per test).
    let leaked: &'static str = Box::leak(sha256_hex(SCRIPT).into_boxed_str());
    identity.binary_hash = leaked;
    identity.linux_code_mode_host_hash = leaked;
    identity.linux_bwrap_hash = leaked;
    identity.linux_rg_hash = leaked;
    vec![(&identity).into()]
}

impl Rig {
    fn open(
        server: Option<Server>,
        table: String,
        floor: wefton_contracts::runtime_list::document::ListDocument,
    ) -> Self {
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
        Self {
            _temp: temp,
            root,
            state,
            server,
            table,
            floor,
            registry: fixture_registry(),
            version_calls: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// The standard rig: the fixture tarball served over loopback, the signed
    /// fixture floor, real file state.
    fn file() -> Self {
        let tgz = fixture_tarball();
        let server = Server::start(Serve::File(tgz.clone()));
        let table = table_for(&server.url, &tgz, 1 << 20);
        let floor = fixture_floor(&sha256_hex(SCRIPT));
        Self::open(Some(server), table, floor)
    }

    fn run_in(&self, dir: &Path, argv: &[&str]) -> (i32, String) {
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
            isolated: Arc::new(Scripted {
                dump: schema_dump(),
                calls: Arc::clone(&self.version_calls),
            }),
            list: RuntimeListInputs {
                floor: self.floor.clone(),
                list_keys: Vec::new(),
                npm_keys: Vec::new(),
                source: None,
                fetch: Arc::new(NeverFetch),
                machine_id: None,
                os: std::env::consts::OS,
                arch: std::env::consts::ARCH,
            },
            registry: self.registry.clone(),
            data_dir_identity: self.root.to_string_lossy().into_owned(),
            timeout: Duration::from_secs(10),
            // The Windows gate needs a signed list file, which fixtures
            // cannot provide; the admission core below it is identical.
            windows_rules: false,
            out: &mut out,
        })
        .unwrap();
        (status, String::from_utf8(out).unwrap())
    }

    fn run(&self, argv: &[&str]) -> (i32, String) {
        self.run_in(&self.root, argv)
    }

    fn probe_rows(&self) -> Vec<wefton_state_ports::store::StoredRecord> {
        self.state
            .store()
            .list("runtime-probes", &|_| true)
            .unwrap()
    }

    fn staging_leftovers(&self) -> Vec<String> {
        let staging = self.root.join("runtimes").join("fetch-staging");
        if !staging.is_dir() {
            return Vec::new();
        }
        let mut out: Vec<String> = std::fs::read_dir(&staging)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        out.sort();
        out
    }
}

fn field(fields: &BTreeMap<String, wefton_foundation::core_error::JsonValue>, key: &str) -> String {
    match fields.get(key) {
        Some(wefton_foundation::core_error::JsonValue::String(value)) => value.clone(),
        other => panic!("probe row lacks string field {key}: {other:?}"),
    }
}

fn registry_contains(root: &Path, id: &str) -> bool {
    fn walk(dir: &Path, id: &str, found: &mut bool) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, id, found);
            } else if path.file_name().and_then(|name| name.to_str()) == Some("registry.json")
                && let Ok(text) = std::fs::read_to_string(&path)
                && text.contains(id)
            {
                *found = true;
            }
        }
    }
    let mut found = false;
    walk(root, id, &mut found);
    found
}

/// Handler-level unit test (fixture ports, direct `run_setup_fetch` call): it
/// pins the success mechanics but is NOT the acceptance proof, because it
/// bypasses the installed `setup fetch` dispatch. The acceptance proof is
/// `real_iso_installed_fetch_admits_signed_copilot_fixture_and_second_fetch_is_a_noop`.
#[test]
fn unit_handler_fetch_ok_admits_and_second_fetch_is_a_noop() {
    let rig = Rig::file();
    let (status, out) = rig.run(&["fetch", "--runtime", ID, "--json"]);
    assert_eq!(status, 0, "{out}");
    let row: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(row["runtime_id"], ID);
    assert_eq!(row["ok"], true);
    assert_eq!(row["version"], VERSION);
    assert_eq!(row["already_present"], false);
    assert!(row["bytes"].as_u64().unwrap() > 0);
    assert_eq!(row["admitted"], true);
    assert_eq!(row["admission"], "signed");
    let exe = PathBuf::from(row["executable"].as_str().unwrap());
    assert!(exe.is_file(), "placed executable missing");
    assert_eq!(std::fs::read(&exe).unwrap(), SCRIPT);
    // The admission record: one fresh probe row, which is what a following
    // `wefton setup` offers.
    let rows = rig.probe_rows();
    assert_eq!(rows.len(), 1, "one probe row");
    let fields = &rows[0].fields;
    assert_eq!(field(fields, "runtime"), ID);
    assert_eq!(field(fields, "runtimeVersion"), VERSION);
    assert_eq!(field(fields, "binaryHash"), sha256_hex(SCRIPT));
    assert!(!fields.contains_key("agentId"), "a host row has no agent");
    assert!(
        rig.version_calls.load(Ordering::SeqCst) > 0,
        "the version probe never ran"
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let observed: u128 = field(fields, "observedAtNanos").parse().unwrap();
    let expires: u128 = field(fields, "expiresAtNanos").parse().unwrap();
    assert!(
        observed <= now && now < expires,
        "a following setup offers it"
    );
    assert!(registry_contains(&rig.root, ID), "ready mark missing");
    // The signed path writes no local admission file (that shape belongs to
    // the local path, covered by the admission unit tests).
    let admissions =
        wefton_plugins::registry::n01_runtime_list_store::read_admissions(rig.state.filesystem())
            .unwrap();
    assert!(admissions.is_empty());
    // Second fetch: nothing downloads, the same record stands.
    let seen = rig.server.as_ref().unwrap().hits.load(Ordering::SeqCst);
    let (status, out) = rig.run(&["fetch", "--runtime", ID, "--json"]);
    assert_eq!(status, 0, "{out}");
    let row: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(row["already_present"], true);
    assert_eq!(row["bytes"], 0);
    assert_eq!(row["admitted"], true);
    assert_eq!(
        rig.server.as_ref().unwrap().hits.load(Ordering::SeqCst),
        seen,
        "no-op must not download"
    );
    // Admission re-runs and republishes (one row per run, like every setup
    // run); both rows are fresh and offered.
    let rows = rig.probe_rows();
    assert_eq!(rows.len(), 2);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    for row in &rows {
        assert_eq!(field(&row.fields, "runtime"), ID);
        let observed: u128 = field(&row.fields, "observedAtNanos").parse().unwrap();
        let expires: u128 = field(&row.fields, "expiresAtNanos").parse().unwrap();
        assert!(observed <= now && now < expires);
    }
    assert!(rig.staging_leftovers().is_empty());
}

#[test]
fn slow_large_body_is_served_within_the_deadline() {
    // Real-entry repro of the large-body failure: the vendor serves a large body
    // with multi-second gaps between chunks. Red on the base: the first
    // 650 ms pause trips the 250 ms stall tripwire and the row refuses
    // fetch_deadline_expired after less than a second.
    let tgz = large_fixture_tarball();
    assert!(tgz.len() > 200_000, "the body must be large: {}", tgz.len());
    let server = SlowServer::start(tgz.clone(), 32 * 1024, Duration::from_millis(650));
    let table = table_for(&server.url, &tgz, 1 << 20);
    let rig = Rig::open(None, table, fixture_floor(&sha256_hex(SCRIPT)));
    let started = Instant::now();
    let (status, out) = rig.run(&["fetch", "--runtime", ID, "--json"]);
    let elapsed = started.elapsed();
    assert_eq!(status, 0, "{out}");
    let row: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(row["ok"], true, "{out}");
    assert_eq!(row["admitted"], true, "{out}");
    assert_eq!(row["bytes"], tgz.len() as u64, "{out}");
    assert!(
        elapsed >= Duration::from_secs(4),
        "the body was not actually slow: {elapsed:?}"
    );
    assert_eq!(server.hits.load(Ordering::SeqCst), 1);
    let want_ua = wefton_artifacts::http_transfer::product_user_agent();
    assert_eq!(
        server.ua.lock().unwrap().as_deref(),
        Some(want_ua.as_str()),
        "the vendor sees the product User-Agent"
    );
    let exe = PathBuf::from(row["executable"].as_str().unwrap());
    assert_eq!(std::fs::read(&exe).unwrap(), SCRIPT);
    assert!(rig.staging_leftovers().is_empty());
}

#[test]
fn slow_large_body_behind_the_declared_redirect_is_served() {
    // The same slow body reached through the row's one declared redirect hop
    // (the pi row pattern): the hop is followed once and the SRI-verified
    // slow bytes behind it are served. Red on the base for the same reason.
    let tgz = large_fixture_tarball();
    let sink = SlowServer::start(tgz.clone(), 32 * 1024, Duration::from_millis(650));
    let source = Server::start(Serve::Redirect(sink.url.clone()));
    let mut table: serde_json::Value =
        serde_json::from_str(&table_for(&source.url, &tgz, 1 << 20)).unwrap();
    table[0]["redirect_host"] = serde_json::Value::String("127.0.0.1".into());
    let rig = Rig::open(
        Some(source),
        table.to_string(),
        fixture_floor(&sha256_hex(SCRIPT)),
    );
    let started = Instant::now();
    let (status, out) = rig.run(&["fetch", "--runtime", ID, "--json"]);
    let elapsed = started.elapsed();
    assert_eq!(status, 0, "{out}");
    let row: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(row["ok"], true, "{out}");
    assert_eq!(row["admitted"], true, "{out}");
    assert_eq!(row["bytes"], tgz.len() as u64, "{out}");
    assert!(
        elapsed >= Duration::from_secs(4),
        "the body was not actually slow: {elapsed:?}"
    );
    assert_eq!(
        sink.hits.load(Ordering::SeqCst),
        1,
        "the sink serves the body"
    );
    let exe = PathBuf::from(row["executable"].as_str().unwrap());
    assert_eq!(std::fs::read(&exe).unwrap(), SCRIPT);
    assert!(rig.staging_leftovers().is_empty());
}

#[test]
fn fetch_records_sandbox_for_version_probe() {
    // On a fresh data dir nothing recorded the sandbox backend, so the
    // version probe was built unprobed and every admission failed
    // version_unreadable. The handler records through its injected port.
    // 1a oracle: deleting the `(ensure_sandbox)(data_dir)` line in
    // run_setup_fetch leaves no sandbox.json and this test goes red.
    let rig = Rig::file();
    let (status, out) = rig.run(&["fetch", "--runtime", ID, "--json"]);
    assert_eq!(status, 0, "{out}");
    let row: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(row["ok"], true, "{out}");
    assert_eq!(row["admitted"], true, "{out}");
    assert_eq!(
        std::fs::read(rig.root.join("sandbox.json")).unwrap(),
        b"{}\n",
        "the injected recorder ran through the handler"
    );
}

#[test]
fn codex_vendor_tree_is_served() {
    // Fetch of the real codex tarball layout (npm root, deep vendor
    // tree, reviewed entry path) through the production handler. This pins
    // the layout, not the sandbox fix: the rig's probe is
    // record-independent, so this stays green with the ensure_sandbox call
    // removed (verified by revert); the red oracles for the sandbox fix are
    // fetch_records_sandbox_for_version_probe and
    // installed_fetch_records_sandbox_backend. The fixture mirrors the real
    // bytes on each host (archive layout: linux 45 ustar members,
    // win32 47 ustar members, both under package/, no links, SRI match);
    // the suffix check is component-wise so `\` separators match too.
    let (triple, exe_name) = codex_vendor_shape();
    let entry = format!("vendor/{triple}/bin/{exe_name}");
    let tgz = codex_layout_tarball();
    let server = Server::start(Serve::File(tgz.clone()));
    let table = table_for_full(&server.url, &tgz, 1 << 20, ID, &entry, "npm_tarball");
    let rig = Rig::open(Some(server), table, fixture_floor(&sha256_hex(SCRIPT)));
    let (status, out) = rig.run(&["fetch", "--runtime", ID, "--json"]);
    assert_eq!(status, 0, "{out}");
    let row: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(row["ok"], true, "{out}");
    assert_eq!(row["admitted"], true, "{out}");
    let exe = PathBuf::from(row["executable"].as_str().unwrap());
    assert_eq!(std::fs::read(&exe).unwrap(), SCRIPT);
    let want = Path::new("vendor").join(triple).join("bin").join(exe_name);
    assert!(exe.ends_with(&want), "{exe:?}");
    assert!(rig.staging_leftovers().is_empty());
}

#[test]
fn gnu_archive_with_nested_tree_is_served() {
    // The real pi release archive uses GNU-format tar headers, which the
    // ustar-only extractor refused. Red on the base (fetch_extract_failed);
    // green once the bytes extract, place and admit: pi is a send_turn-only
    // one-shot runtime like Muse, so the profile check no longer asks it
    // for stream_events. A one-shot profile requires only its declared
    // turn capability, so pi.pi admits once extracted; launch-time
    // capability rulings live outside fetch admission and are not this
    // test's ruling. This row proves the archive extracts through the
    // full success path.
    let tgz = pi_layout_tarball();
    let server = Server::start(Serve::File(tgz.clone()));
    let table = table_for_full(
        &server.url,
        &tgz,
        1 << 20,
        "pi.pi",
        "pi/pi",
        "https_archive",
    );
    let rig = Rig::open(Some(server), table, pi_floor());
    std::fs::write(
        rig.root.join("context.json"),
        br#"{"answers":{"allowApiKeyModels":"on"}}"#,
    )
    .unwrap();
    let (status, out) = rig.run(&["fetch", "--runtime", "pi.pi", "--json"]);
    assert_eq!(status, 0, "{out}");
    let row: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(row["runtime_id"], "pi.pi");
    assert_eq!(row["ok"], true, "{out}");
    assert_eq!(row["admitted"], true, "{out}");
    assert_eq!(row["admission"], "signed", "{out}");
    let exe = PathBuf::from(row["executable"].as_str().unwrap());
    assert_eq!(std::fs::read(&exe).unwrap(), SCRIPT);
    assert!(exe.ends_with(Path::new("pi").join("pi")), "{exe:?}");
    assert!(rig.staging_leftovers().is_empty());
    let rows = rig.probe_rows();
    assert_eq!(rows.len(), 1, "one probe row");
    assert_eq!(field(&rows[0].fields, "runtime"), "pi.pi");
    assert!(registry_contains(&rig.root, "pi.pi"), "ready mark missing");
}

#[test]
fn extract_failure_names_missing_entry() {
    // An extract failure must name its cause. Base has no extract_detail
    // key at all, so this is red there and green with the detail plumbed.
    let tgz = gnu_tarball(&[("pi/package.json", b"{}".as_slice())]);
    let server = Server::start(Serve::File(tgz.clone()));
    let table = table_for_full(
        &server.url,
        &tgz,
        1 << 20,
        "pi.pi",
        "pi/pi",
        "https_archive",
    );
    let rig = Rig::open(
        Some(server),
        table,
        fixture_floor_renamed("pi.pi", &sha256_hex(SCRIPT), "pi/pi"),
    );
    std::fs::write(
        rig.root.join("context.json"),
        br#"{"answers":{"allowApiKeyModels":"on"}}"#,
    )
    .unwrap();
    let (status, out) = rig.run(&["fetch", "--runtime", "pi.pi", "--json"]);
    assert_eq!(status, 1, "{out}");
    let row: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(row["ok"], false, "{out}");
    assert_eq!(row["reason"], "fetch_extract_failed", "{out}");
    assert_eq!(
        row["extract_detail"], "wanted entry 'pi/pi' not in archive",
        "{out}"
    );
}

#[test]
fn extract_failure_names_symlink_entry() {
    // Symlinks never unpack; the error names the entry and the index.
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(SCRIPT.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    builder.append_data(&mut header, "pi/pi", SCRIPT).unwrap();
    let file_part = builder.into_inner().unwrap();
    // Link first: this tar crate's raw iterator does not advance onto a
    // hand-built record after a builder-made entry, so the gate is
    // exercised at index 0 (the gate itself is position-independent).
    let mut raw = ustar_symlink_header("pi/link", "pi/pi").to_vec();
    raw.extend_from_slice(&file_part);
    raw.extend_from_slice(&[0_u8; 1024]);
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&raw).unwrap();
    let tgz = gz.finish().unwrap();
    let server = Server::start(Serve::File(tgz.clone()));
    let table = table_for_full(
        &server.url,
        &tgz,
        1 << 20,
        "pi.pi",
        "pi/pi",
        "https_archive",
    );
    let rig = Rig::open(
        Some(server),
        table,
        fixture_floor_renamed("pi.pi", &sha256_hex(SCRIPT), "pi/pi"),
    );
    std::fs::write(
        rig.root.join("context.json"),
        br#"{"answers":{"allowApiKeyModels":"on"}}"#,
    )
    .unwrap();
    let (status, out) = rig.run(&["fetch", "--runtime", "pi.pi", "--json"]);
    assert_eq!(status, 1, "{out}");
    let row: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(row["ok"], false, "{out}");
    assert_eq!(row["reason"], "fetch_extract_failed", "{out}");
    assert_eq!(
        row["extract_detail"], "entry 0 'pi/link': not a file or directory",
        "{out}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn setup_surfaces_fetched_runtime_as_probed() {
    // `setup --json` with no --runtime-binary reported every runtime
    // not_probed even right after a fetch verified one. Fetch first through
    // the production handler (writes a real probe row + admission record),
    // then run the installed setup on the same data dir: the fetched runtime
    // surfaces as probed with its recorded version and admission.
    // 1a oracle: deleting the surface_stored_probes call in setup_handler
    // leaves the row not_probed and this test goes red.
    let rig = Rig::file();
    let (status, out) = rig.run(&["fetch", "--runtime", ID, "--json"]);
    assert_eq!(status, 0, "{out}");
    let row: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(row["ok"], true, "{out}");
    assert_eq!(row["admitted"], true, "{out}");
    // The child setup must reach signin, so the data dir gets the same
    // sandbox trio the d08 acceptance uses (the fetch rig's fake
    // sandbox.json would fail the sandbox step). The probe itself never
    // executes here (no binary is passed and rows surface from state).
    let sandbox = rig.root.join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();
    std::fs::write(
        sandbox.join("approved-roots.json"),
        serde_json::json!({"write":[rig.root],"read_only":[]}).to_string(),
    )
    .unwrap();
    std::fs::write(sandbox.join("git-metadata.json"), br#"{"git":false}"#).unwrap();
    #[cfg(target_os = "linux")]
    crate::harness::cli::seed_settled_sandbox_authorization(&rig.root);
    std::fs::write(
        rig.root.join("sandbox.json"),
        serde_json::json!({
            "runtime":"bubblewrap", "executable":"/usr/bin/bwrap",
            "write":[rig.root], "read_only":[]
        })
        .to_string(),
    )
    .unwrap();
    // Run from a scratch dir like d08: inheriting the test runner's cwd
    // (a git checkout) trips the sandbox step's git metadata lookup.
    let scratch = tempfile::tempdir().unwrap();
    let mut command = crate::harness::ext::wefton_command();
    command.current_dir(scratch.path());
    command.args(["setup", "--json", "--data-dir"]);
    command.arg(&rig.root);
    let output = super::harness::cli::run_installed_setup(&mut command, Duration::from_secs(120));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("\"runtime\":\"openai.codex\""),
        "codex missing from setup report: {stdout}"
    );
    assert!(
        stdout.contains("\"status\":\"probed\""),
        "codex not probed: {stdout}"
    );
    assert!(
        stdout.contains("\"version\":\"0.163.0\""),
        "recorded version missing: {stdout}"
    );
    // Signed verifications write no admission record; the surfaced row
    // carries the signed kind, like a live signed probe.
    assert!(
        stdout.contains("\"admission\":\"signed\""),
        "signed admission missing: {stdout}"
    );
}

#[test]
fn tampered_artifact_is_refused_and_nothing_is_left() {
    let good = fixture_tarball();
    let mut bad = good.clone();
    let mid = bad.len() / 2;
    bad[mid] ^= 0x01;
    let server = Server::start(Serve::File(bad));
    let table = table_for(&server.url, &good, 1 << 20);
    let rig = Rig::open(Some(server), table, fixture_floor(&sha256_hex(SCRIPT)));
    let (status, out) = rig.run(&["fetch", "--runtime", ID, "--json"]);
    assert_eq!(status, 1, "{out}");
    let row: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(row["ok"], false);
    assert_eq!(row["reason"], "fetch_digest_mismatch");
    assert!(!row["message_zh_tw"].as_str().unwrap().is_empty());
    assert!(rig.staging_leftovers().is_empty());
    assert!(!rig.root.join("runtimes").join("fetched").exists());
    assert!(rig.probe_rows().is_empty());
}

#[test]
fn oversized_artifact_is_refused_and_nothing_is_left() {
    let tgz = fixture_tarball();
    let server = Server::start(Serve::File(tgz.clone()));
    let table = table_for(&server.url, &tgz, 16);
    let rig = Rig::open(Some(server), table, fixture_floor(&sha256_hex(SCRIPT)));
    let (status, out) = rig.run(&["fetch", "--runtime", ID, "--json"]);
    assert_eq!(status, 1, "{out}");
    let row: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(row["reason"], "fetch_size_exceeded");
    assert!(rig.staging_leftovers().is_empty());
    assert!(!rig.root.join("runtimes").join("fetched").exists());
    assert!(rig.probe_rows().is_empty());
}

#[test]
fn undeclared_host_is_refused_and_nothing_is_left() {
    let tgz = fixture_tarball();
    let server = Server::start(Serve::Redirect("http://127.0.0.1:9/x".into()));
    let table = table_for(&server.url, &tgz, 1 << 20);
    let rig = Rig::open(Some(server), table, fixture_floor(&sha256_hex(SCRIPT)));
    let (status, out) = rig.run(&["fetch", "--runtime", ID, "--json"]);
    assert_eq!(status, 1, "{out}");
    let row: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(row["reason"], "fetch_host_refused");
    assert!(rig.staging_leftovers().is_empty());
    assert!(!rig.root.join("runtimes").join("fetched").exists());
    assert!(rig.probe_rows().is_empty());
}

#[test]
fn offline_source_is_refused_and_nothing_is_left() {
    let tgz = fixture_tarball();
    let table = table_for("http://127.0.0.1:9/x", &tgz, 1 << 20);
    let rig = Rig::open(None, table, fixture_floor(&sha256_hex(SCRIPT)));
    let (status, out) = rig.run(&["fetch", "--runtime", ID, "--json"]);
    assert_eq!(status, 1, "{out}");
    let row: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(row["reason"], "fetch_offline");
    assert!(rig.staging_leftovers().is_empty());
    assert!(!rig.root.join("runtimes").join("fetched").exists());
    assert!(rig.probe_rows().is_empty());
}

#[test]
fn unknown_flag_is_refused_before_the_data_dir_is_created() {
    let rig = Rig::file();
    let missing = rig.root.join("missing-dir");
    let (status, out) = rig.run_in(&missing, &["fetch", "--bogus"]);
    assert_eq!(status, 2, "{out}");
    assert!(out.contains("fetch_usage_error"), "{out}");
    assert!(out.contains("unknown setup fetch flag"), "{out}");
    assert!(out.contains("未知的 setup fetch 旗標"), "{out}");
    assert!(!missing.exists(), "data dir written before refusal");
}

#[test]
fn fetch_args_are_validated_bilingually() {
    use wefton::app_entry::setup_fetch::{FetchPlan, parse_fetch_args};
    let args = |words: &[&str]| words.iter().map(ToString::to_string).collect::<Vec<_>>();
    let plan = parse_fetch_args(&args(&[
        "fetch",
        "--runtime",
        "a.b,c.d",
        "--json",
        "--actor",
        "human:x",
    ]))
    .unwrap();
    assert_eq!(
        plan,
        FetchPlan {
            runtime_ids: vec!["a.b".into(), "c.d".into()],
            json: true,
            actor: Some("human:x".into()),
        }
    );
    let plan = parse_fetch_args(&args(&["fetch", "--runtime=a.b, c.d"])).unwrap();
    assert_eq!(plan.runtime_ids, ["a.b", "c.d"]);
    assert!(!plan.json);
    for argv in [
        vec!["fetch"],
        vec!["fetch", "--json"],
        vec!["fetch", "--runtime", "a", "--runtime", "b"],
        vec!["fetch", "--runtime", ""],
        vec!["fetch", "--runtime", "a,,b"],
        // Path- and secret-shaped ids are argument errors, refused
        // before any output line can echo them.
        vec!["fetch", "--runtime", "secret=synthetic-canary"],
        vec!["fetch", "--runtime", "a.b,secret=x"],
        vec!["fetch", "--runtime", "../evil"],
        vec!["fetch", "--runtime", "a/b"],
        vec!["fetch", "--runtime", ".hidden"],
        vec!["fetch", "--runtime", "has space"],
        vec!["fetch", "--json=x"],
        vec!["fetch", "--runtime", "a", "--actor"],
        vec!["fetch", "--runtime", "a", "--bogus"],
        vec!["fetch", "--runtime", "a", "positional"],
        vec!["setup"],
    ] {
        let error = parse_fetch_args(&args(&argv)).expect_err("must refuse");
        match error.details.get("reason") {
            Some(wefton_foundation::core_error::JsonValue::String(reason)) => {
                assert_eq!(reason, "fetch_usage_error")
            }
            other => panic!("stable reason missing: {other:?}"),
        }
        assert!(
            error.message.contains(" / "),
            "bilingual message: {}",
            error.message
        );
    }
    // The 64-char cap is enforced too (65 a's refuse, and the message
    // never echoes the id).
    let long = "a".repeat(65);
    let error =
        parse_fetch_args(&args(&["fetch", "--runtime", long.as_str()])).expect_err("must refuse");
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "fetch_usage_error".to_owned()
        ))
    );
    assert!(
        !error.message.contains(&long),
        "id echoed: {}",
        error.message
    );
}

#[test]
fn admission_refused_missing_block_never_requests_the_tree() {
    let tgz = fixture_tarball();
    let server = Server::start(Serve::File(tgz.clone()));
    let table = table_for(&server.url, &tgz, 1 << 20);
    let rig = Rig::open(Some(server), table, floor_without_runtime());
    let (status, out) = rig.run(&["fetch", "--runtime", ID, "--json"]);
    assert_eq!(status, 1, "{out}");
    let row: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(row["ok"], false);
    assert_ne!(row["ok"], true);
    assert!(
        row["next"]
            .as_str()
            .unwrap()
            .contains("wefton setup --runtime openai.codex"),
        "{row}"
    );
    assert_eq!(rig.server.as_ref().unwrap().hits.load(Ordering::SeqCst), 0);
    assert!(!rig.root.join("runtimes/fetched").exists());
    assert!(rig.staging_leftovers().is_empty());
    assert!(rig.probe_rows().is_empty());
}

#[test]
fn admission_refused_unknown_runtime() {
    // A registry or table entry cannot supply the missing release block.
    let tgz = fixture_tarball();
    let server = Server::start(Serve::File(tgz.clone()));
    let table = table_for(&server.url, &tgz, 1 << 20);
    let mut rig = Rig::open(Some(server), table, floor_without_runtime());
    rig.registry.clear();
    let (status, out) = rig.run(&["fetch", "--runtime", ID, "--json"]);
    assert_eq!(status, 1, "{out}");
    let row: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_ne!(row["ok"], true);
    assert!(
        row["next"]
            .as_str()
            .unwrap()
            .contains("wefton setup --runtime openai.codex"),
        "{row}"
    );
    assert_eq!(rig.server.as_ref().unwrap().hits.load(Ordering::SeqCst), 0);
    assert!(!rig.root.join("runtimes/fetched").exists());
    assert!(rig.staging_leftovers().is_empty());
    assert!(rig.probe_rows().is_empty());
}

#[test]
fn mixed_runtimes_report_per_runtime() {
    let rig = Rig::file();
    let (status, out) = rig.run(&["fetch", "--runtime", "openai.codex,no.such", "--json"]);
    assert_eq!(status, 1, "{out}");
    let rows: Vec<serde_json::Value> = out
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["runtime_id"], "openai.codex");
    assert_eq!(rows[0]["ok"], true);
    assert_eq!(rows[1]["runtime_id"], "no.such");
    assert_eq!(rows[1]["ok"], false);
    assert_eq!(rows[1]["reason"], "fetch_not_in_table");
}

#[test]
fn firstday_multi_fetch_finishes_with_one_command() {
    let rig = Rig::file();
    let (status, out) = rig.run(&["fetch", "--runtime", "no.such,openai.codex"]);
    assert_eq!(status, 1, "{out}");
    assert_eq!(
        out.lines()
            .filter(|line| line.starts_with("Next: ") || line.starts_with("下一步："))
            .count(),
        1,
        "{out}"
    );
    assert!(
        out.trim_end().ends_with("wefton setup --runtime no.such"),
        "{out}"
    );
}

#[test]
fn text_mode_reports_progress() {
    let rig = Rig::file();
    let (status, out) = rig.run(&["fetch", "--runtime", ID]);
    assert_eq!(status, 0, "{out}");
    assert!(out.contains(ID) && out.contains(VERSION), "{out}");
    assert!(out.lines().count() >= 3, "progress lines: {out}");
}

fn wefton_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wefton"))
}

#[test]
fn binary_dispatch_accepts_setup_fetch() {
    // Through the real binary with the embedded table: an unknown id never
    // reaches the network, so this proves the installed dispatch with no
    // internet. Red when only the dispatch is reverted.
    let home = wefton_testkit::ForceTempDir::new().unwrap();
    let data = home.path().join("data");
    let output = wefton_testkit::command_from(wefton_binary())
        .args([
            "setup",
            "fetch",
            "--runtime",
            "no.such.runtime",
            "--json",
            "--data-dir",
        ])
        .arg(&data)
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let row: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim()).unwrap();
    assert_eq!(row["runtime_id"], "no.such.runtime");
    assert_eq!(row["reason"], "fetch_not_in_table");
}

#[cfg(target_os = "linux")]
#[test]
fn installed_fetch_records_sandbox_backend() {
    // The installed `setup fetch` records the sandbox backend before it
    // builds the version-probe port; without the record the port is built
    // unprobed and every admission fails runtime_version_unreadable (the R2
    // codex symptom). An unknown id never reaches the network, so this
    // proves the installed entry with no internet. Red only when BOTH
    // record sites are reverted (the setup_real.rs record_if_missing call
    // and the setup_fetch.rs ensure_sandbox call: either one writes the
    // file). What this does NOT pin is the ordering itself (record before
    // isolated_launch in run_fetch_command): that is by inspection plus the
    // real-entry run, since file existence cannot tell before-build from
    // after-build.
    let home = wefton_testkit::ForceTempDir::new().unwrap();
    let data = home.path().join("data");
    let output = wefton_testkit::command_from(wefton_binary())
        .args([
            "setup",
            "fetch",
            "--runtime",
            "no.such.runtime",
            "--json",
            "--data-dir",
        ])
        .arg(&data)
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let row: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim()).unwrap();
    assert_eq!(row["reason"], "fetch_not_in_table");
    assert!(
        data.join("sandbox.json").is_file(),
        "installed fetch left no sandbox record"
    );
}

#[test]
fn binary_unknown_flag_refused_before_data_dir() {
    let home = wefton_testkit::ForceTempDir::new().unwrap();
    let missing = home.path().join("missing");
    let output = wefton_testkit::command_from(wefton_binary())
        .args(["setup", "fetch", "--bogus", "--data-dir"])
        .arg(&missing)
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!missing.exists(), "data dir written before refusal");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("fetch_usage_error"), "{text}");
}

#[test]
fn binary_malformed_runtime_id_json_refused_without_echo() {
    // The reviewer's canary is an
    // argument error, refused before any write, and never echoed. Red
    // before the fix: exit 1 with
    // "runtime_id":"secret=synthetic-canary" in the row.
    let home = wefton_testkit::ForceTempDir::new().unwrap();
    let missing = home.path().join("missing");
    let output = wefton_testkit::command_from(wefton_binary())
        .args([
            "setup",
            "fetch",
            "--runtime",
            "secret=synthetic-canary",
            "--json",
            "--data-dir",
        ])
        .arg(&missing)
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!missing.exists(), "data dir written before refusal");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.contains("fetch_usage_error"), "{stdout}");
    assert!(stdout.contains("letters, digits"), "{stdout}");
    assert!(stdout.contains("英數字"), "{stdout}");
    assert!(!stdout.contains("synthetic-canary"), "{stdout}");
    assert!(!stderr.contains("synthetic-canary"), "{stderr}");
}

#[test]
fn binary_malformed_runtime_id_text_refused_without_echo() {
    // Same canary without --json. No
    // progress line may carry it. Red before the fix: exit 1 with
    // "fetching secret=synthetic-canary ..." on stdout.
    let home = wefton_testkit::ForceTempDir::new().unwrap();
    let missing = home.path().join("missing");
    let output = wefton_testkit::command_from(wefton_binary())
        .args([
            "setup",
            "fetch",
            "--runtime",
            "secret=synthetic-canary",
            "--data-dir",
        ])
        .arg(&missing)
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!missing.exists(), "data dir written before refusal");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.contains("fetch_usage_error"), "{stdout}");
    assert!(!stdout.contains("synthetic-canary"), "{stdout}");
    assert!(!stderr.contains("synthetic-canary"), "{stderr}");
}

#[test]
fn binary_fixture_table_download_places_and_second_fetch_is_a_noop() {
    // The fixture table + loopback download through the installed
    // dispatch (real binary). The debug-only table override swaps table
    // DATA only: download, verify, place and admission all run production
    // code. Fixture bytes are unsigned, so production admission honestly
    // refuses; what this proves is dispatch + download + verify + place +
    // no-op through the installed entry (admission success through the
    // installed entry is proven by
    // real_iso_installed_fetch_admits_signed_copilot_fixture_and_second_fetch_is_a_noop;
    // the handler-level unit pin stays in
    // unit_handler_fetch_ok_admits_and_second_fetch_is_a_noop). Red when the
    // installed fetch dispatch is removed (the setup flow output is not a
    // fetch row).
    let tgz = fixture_tarball();
    let server = Server::start(Serve::File(tgz.clone()));
    let table = table_for(&server.url, &tgz, 1 << 20);
    let home = wefton_testkit::ForceTempDir::new().unwrap();
    let table_file = home.path().join("table.json");
    std::fs::write(&table_file, &table).unwrap();
    let data = home.path().join("data");
    let fetch = || {
        let mut command = wefton_testkit::command_from(wefton_binary());
        command.args(["setup", "fetch", "--runtime", ID, "--json", "--data-dir"]);
        command.arg(&data);
        command.env("HOME", home.path());
        command.env("USERPROFILE", home.path());
        command.env("WEFTON_TEST_FETCH_TABLE", &table_file);
        super::harness::ext::run_command_timeout(&mut command, Duration::from_secs(120))
            .expect("bounded installed setup fetch")
    };
    let first = fetch();
    assert_eq!(
        first.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let row: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&first.stdout).trim()).unwrap();
    assert_eq!(row["ok"], false);
    assert_eq!(row["reason"], "fetch_admission_refused");
    let install = data.join("runtimes").join("fetched").join(ID).join(format!(
        "{VERSION}-{}-{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    let exe = PathBuf::from(row["executable"].as_str().unwrap());
    assert!(
        exe.starts_with(&install),
        "placed outside the tree: {exe:?}"
    );
    assert!(exe.is_file(), "placed executable missing");
    assert_eq!(std::fs::read(&exe).unwrap(), SCRIPT);
    // The receipt pins the FIXTURE SRI (the embedded row's SRI differs), so
    // this proves the download came from the fixture table.
    let receipt: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(install.join("fetch-receipt.json")).unwrap())
            .unwrap();
    assert_eq!(receipt["sri"], sri(&tgz));
    assert_eq!(
        server.hits.load(Ordering::SeqCst),
        1,
        "one loopback download"
    );
    let staging = data.join("runtimes").join("fetch-staging");
    let leftovers: Vec<String> = if staging.is_dir() {
        std::fs::read_dir(&staging)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect()
    } else {
        Vec::new()
    };
    assert!(leftovers.is_empty(), "staging left behind: {leftovers:?}");
    // Second fetch: already present, nothing downloads, admission refuses
    // the same unsigned bytes again.
    let second = fetch();
    assert_eq!(
        second.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    let row: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&second.stdout).trim()).unwrap();
    assert_eq!(row["reason"], "fetch_admission_refused");
    assert_eq!(
        server.hits.load(Ordering::SeqCst),
        1,
        "second fetch downloads nothing"
    );
}

#[cfg(target_os = "linux")]
const COPILOT_ID: &str = "github.copilot";
#[cfg(target_os = "linux")]
const COPILOT_VERSION: &str = "9.9.9";
#[cfg(target_os = "linux")]
const COPILOT_SCRIPT: &[u8] = b"#!/bin/sh\necho 'GitHub Copilot CLI 9.9.9.'\n";
#[cfg(target_os = "linux")]
const COPILOT_ENTRY: &str = "bin/copilot-fake";

/// The signed-list envelope pinning the copilot fixture: the production
/// floor with one new `github.copilot` row for the fixture script hash,
/// signed with the fixture key the installed binary trusts
/// when WEFTON_TEST_RUNTIME_LIST=sr-rp-05 (debug builds only). The ACP
/// contract pins no schema files, so a shell fixture that echoes its
/// version exercises the full version-probe plus signed-row admission.
/// The floor's own copilot block stays (same identity, same reviewed
/// rows): a second block for the runtime would be a duplicate id and
/// the whole list would be rejected, like any real release with one.
#[cfg(target_os = "linux")]
fn signed_copilot_list() -> Vec<u8> {
    use base64::Engine as _;
    use wefton_contracts::runtime_list::document::{FileEntry, PlatformRow, VersionRow};
    let script_hash = sha256_hex(COPILOT_SCRIPT);
    let mut document = crate::harness::time_fmt::list_for_signing();
    document.sequence = document.sequence.saturating_add(1);
    // The installed binary trusts the fixture signer through the extended
    // floor (production floor plus the fixture block), so the
    // signed document must carry that block unchanged, like a real release
    // carries every block.
    document.clis.extend(
        wefton_contracts::runtime_list::document::parse_document(include_bytes!(
            "fixtures/sr_rp_05_floor.json"
        ))
        .unwrap()
        .clis,
    );
    let block = document
        .clis
        .iter_mut()
        .find(|block| block.runtime_id == COPILOT_ID)
        .expect("the production floor carries a copilot block");
    // An npm block row must carry its npm coordinates; the fixture row
    // mirrors the reviewed row's, pinning only the executable bytes.
    let platform = |os: &str| {
        let reviewed = block
            .versions
            .iter()
            .flat_map(|row| row.platforms.iter())
            .find(|platform| platform.os == os && platform.arch == "x86_64")
            .expect("the floor pins copilot for this platform");
        PlatformRow {
            download: None,
            os: os.into(),
            arch: "x86_64".into(),
            npm_platform_version: reviewed.npm_platform_version.clone(),
            archive_sri: None,
            package_root: reviewed.package_root.clone(),
            manifest_sha256: None,
            manifest_url: None,
            executable: FileEntry {
                relpath: COPILOT_ENTRY.into(),
                sha256: script_hash.clone(),
            },
            helpers: Vec::new(),
            egress_hosts: Vec::new(),
            fallback_models: None,

            replaces: None,
        }
    };
    let row = VersionRow {
        version: COPILOT_VERSION.into(),
        admission: "signed".into(),
        platforms: vec![platform("linux"), platform("windows")],
    };
    block.versions.push(row);
    let payload = wefton_contracts::runtime_list::document::render_document(&document);
    // RFC 8032 test vector 1: the compiled fixture trusts this public key.
    let seed = [
        0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec, 0x2c,
        0xc4, 0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03, 0x1c, 0xae,
        0x7f, 0x60,
    ];
    let signer = ring::signature::Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
    let signature = signer.sign(&payload);
    serde_json::to_vec(&serde_json::json!({
        "key_id": "sr-rp-05-fixture",
        "payload": base64::engine::general_purpose::STANDARD.encode(payload),
        "signature": base64::engine::general_purpose::STANDARD.encode(signature.as_ref()),
    }))
    .unwrap()
}

#[cfg(target_os = "linux")]
fn copilot_table_for(url: &str, tgz: &[u8]) -> String {
    serde_json::json!([{
        "runtime_id": COPILOT_ID,
        "channel": "stable",
        "version": COPILOT_VERSION,
        "source_kind": "npm_tarball",
        "artifacts": [{
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "url": url,
            "sri": sri(tgz),
            "triple": format!("{}-unknown-{}-{}", std::env::consts::ARCH, std::env::consts::OS, "musl"),
            "windows": cfg!(windows),
            "max_bytes": 1u64 << 20,
            "entry": COPILOT_ENTRY,
        }],
    }])
    .to_string()
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_installed_fetch_admits_signed_copilot_fixture_and_second_fetch_is_a_noop() {
    // R94 acceptance proof: setup fetch of an admissible fixture runtime
    // through the INSTALLED dispatch (the real `wefton` binary) admits
    // signed, and a second fetch is a no-op. The signed envelope above and
    // the table override swap list/table DATA only; download, verify, place
    // and admission all run production code, including the real sandboxed
    // version probe (hence real_iso_: this needs a working Bubblewrap).
    // Red oracle: with the installed `setup fetch` dispatch removed, the
    // binary runs the setup flow instead and emits no fetch row, so the
    // exit-code and row assertions below fail.
    let _bwrap =
        std::fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let tgz = tarball(&[(COPILOT_ENTRY, COPILOT_SCRIPT)]);
    let server = Server::start(Serve::File(tgz.clone()));
    let table = copilot_table_for(&server.url, &tgz);
    let home = wefton_testkit::ForceTempDir::new().unwrap();
    let table_file = home.path().join("table.json");
    std::fs::write(&table_file, &table).unwrap();
    let list_file = home.path().join("list.json");
    std::fs::write(&list_file, signed_copilot_list()).unwrap();
    // The data dir gets its own guard: only it may hold read-only snapshots.
    let data_guard = snapshot_tempdir();
    let data = data_guard.path().to_path_buf();
    let install = data
        .join("runtimes")
        .join("fetched")
        .join(COPILOT_ID)
        .join(format!(
            "{COPILOT_VERSION}-{}-{}",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
    let fetch = || {
        let mut command = wefton_testkit::command_from(wefton_binary());
        command.args([
            "setup",
            "fetch",
            "--runtime",
            COPILOT_ID,
            "--json",
            "--data-dir",
        ]);
        command.arg(&data);
        command.env("HOME", home.path());
        command.env("USERPROFILE", home.path());
        command.env("WEFTON_TEST_FETCH_TABLE", &table_file);
        command.env("WEFTON_TEST_RUNTIME_LIST", "sr-rp-05");
        command.env(
            "WEFTON_RUNTIME_LIST_URL",
            format!("file://{}", list_file.display()),
        );
        super::harness::ext::run_command_timeout(&mut command, Duration::from_secs(120))
            .expect("bounded installed setup fetch")
    };
    let first = fetch();
    assert_eq!(
        first.status.code(),
        Some(0),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&first.stdout),
        String::from_utf8_lossy(&first.stderr)
    );
    let row: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&first.stdout).trim()).unwrap();
    assert_eq!(row["runtime_id"], COPILOT_ID);
    assert_eq!(row["ok"], true);
    assert_eq!(row["version"], COPILOT_VERSION);
    assert_eq!(row["already_present"], false);
    assert_eq!(row["bytes"], tgz.len() as u64);
    assert_eq!(row["admitted"], true);
    assert_eq!(row["admission"], "signed");
    let exe = PathBuf::from(row["executable"].as_str().unwrap());
    assert!(
        exe.starts_with(&install),
        "placed outside the tree: {exe:?}"
    );
    assert!(exe.is_file(), "placed executable missing");
    assert_eq!(std::fs::read(&exe).unwrap(), COPILOT_SCRIPT);
    // The receipt pins the FIXTURE SRI, so this proves the download came
    // from the fixture table through the installed dispatch.
    let receipt: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(install.join("fetch-receipt.json")).unwrap())
            .unwrap();
    assert_eq!(receipt["sri"], sri(&tgz));
    assert!(registry_contains(&data, COPILOT_ID), "ready mark missing");
    assert_eq!(
        server.hits.load(Ordering::SeqCst),
        1,
        "one loopback download"
    );
    let staging = data.join("runtimes").join("fetch-staging");
    let leftovers: Vec<String> = if staging.is_dir() {
        std::fs::read_dir(&staging)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect()
    } else {
        Vec::new()
    };
    assert!(leftovers.is_empty(), "staging left behind: {leftovers:?}");
    // Second fetch: already present, nothing downloads, admission still
    // reports the signed row.
    let second = fetch();
    assert_eq!(
        second.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    let row: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&second.stdout).trim()).unwrap();
    assert_eq!(row["runtime_id"], COPILOT_ID);
    assert_eq!(row["ok"], true);
    assert_eq!(row["already_present"], true);
    assert_eq!(row["bytes"], 0);
    assert_eq!(row["admitted"], true);
    assert_eq!(row["admission"], "signed");
    assert_eq!(
        server.hits.load(Ordering::SeqCst),
        1,
        "second fetch downloads nothing"
    );
}

#[test]
fn binary_fixture_table_over_cap_is_refused_before_write() {
    // Rule-9 boundary for the override: the table file is capped at
    // 1 MiB; anything larger refuses before the data dir is created.
    let home = wefton_testkit::ForceTempDir::new().unwrap();
    let big = home.path().join("big.json");
    std::fs::write(&big, vec![b'x'; (1 << 20) + 1]).unwrap();
    let missing = home.path().join("missing");
    let mut command = wefton_testkit::command_from(wefton_binary());
    command.args(["setup", "fetch", "--runtime", ID, "--json", "--data-dir"]);
    command.arg(&missing);
    command.env("HOME", home.path());
    command.env("USERPROFILE", home.path());
    command.env("WEFTON_TEST_FETCH_TABLE", &big);
    let output = super::harness::ext::run_command_timeout(&mut command, Duration::from_secs(120))
        .expect("bounded installed setup fetch");
    assert_eq!(
        output.status.code(),
        Some(1),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!missing.exists(), "data dir written before refusal");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("fetch table override"), "{stderr}");
    assert!(stderr.contains("擷取表格覆寫"), "{stderr}");
}

/// A registry row for another platform offers nothing: the fetch is
/// refused before anything is downloaded.
#[test]
fn fetch_refuses_registry_row_for_another_platform_without_downloading() {
    let tgz = fixture_tarball();
    let server = Server::start(Serve::File(tgz.clone()));
    let table = table_for(&server.url, &tgz, 1 << 20);
    let mut floor = floor_without_runtime();
    floor.policies.clear();
    let mut rig = Rig::open(Some(server), table, floor);
    let mut row = fixture_registry().pop().unwrap();
    row.os = if std::env::consts::OS == "windows" {
        "linux"
    } else {
        "windows"
    }
    .into();
    rig.registry = vec![row];
    let (status, out) = rig.run(&["fetch", "--runtime", ID, "--json"]);
    assert_eq!(status, 1, "{out}");
    let row: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(row["reason"], "runtime_not_offered");
    assert!(
        row["message"]
            .as_str()
            .unwrap()
            .contains("Nothing was downloaded"),
        "{out}"
    );
    assert!(rig.staging_leftovers().is_empty());
}

/// An empty-hash placeholder registry row offers nothing.
#[test]
fn fetch_refuses_registry_row_with_empty_hash_without_downloading() {
    let tgz = fixture_tarball();
    let server = Server::start(Serve::File(tgz.clone()));
    let table = table_for(&server.url, &tgz, 1 << 20);
    let mut floor = floor_without_runtime();
    floor.policies.clear();
    let mut rig = Rig::open(Some(server), table, floor);
    let mut row = fixture_registry().pop().unwrap();
    row.binary_hash = String::new();
    rig.registry = vec![row];
    let (status, out) = rig.run(&["fetch", "--runtime", ID, "--json"]);
    assert_eq!(status, 1, "{out}");
    let row: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(row["reason"], "runtime_not_offered");
    assert!(
        row["message"]
            .as_str()
            .unwrap()
            .contains("Nothing was downloaded"),
        "{out}"
    );
    assert!(rig.staging_leftovers().is_empty());
}

/// A list block with no platform row for this machine offers
/// nothing, even though the runtime id is known.
#[test]
fn fetch_refuses_list_block_without_this_platform_without_downloading() {
    let tgz = fixture_tarball();
    let server = Server::start(Serve::File(tgz.clone()));
    let table = table_for(&server.url, &tgz, 1 << 20);
    let mut floor = fixture_floor(&sha256_hex(SCRIPT));
    floor.policies.clear();
    assert!(
        floor.clis.iter().any(|block| block.runtime_id == ID
            && block.versions.iter().any(|row| row
                .platforms
                .iter()
                .any(|platform| platform.os == std::env::consts::OS
                    && platform.arch == std::env::consts::ARCH))),
        "the fixture starts offered on this platform"
    );
    for block in floor.clis.iter_mut().filter(|block| block.runtime_id == ID) {
        for row in block.versions.iter_mut() {
            row.platforms.retain(|platform| {
                platform.os != std::env::consts::OS || platform.arch != std::env::consts::ARCH
            });
        }
    }
    let mut rig = Rig::open(Some(server), table, floor);
    rig.registry.clear();
    let (status, out) = rig.run(&["fetch", "--runtime", ID, "--json"]);
    assert_eq!(status, 1, "{out}");
    let row: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(row["reason"], "runtime_not_offered");
    assert!(
        row["message"]
            .as_str()
            .unwrap()
            .contains("Nothing was downloaded"),
        "{out}"
    );
    assert!(rig.staging_leftovers().is_empty());
}

#[test]
fn fetch_names_the_download_once_before_it_starts() {
    // One word before a download (name, version,
    // size), each sentence once.
    let rig = Rig::file();
    let (status, out) = rig.run(&["fetch", "--runtime", ID]);
    assert_eq!(status, 0, "{out}");
    let downloads: Vec<&str> = out
        .lines()
        .filter(|line| line.starts_with("downloading openai.codex 0.163.0 ("))
        .collect();
    assert_eq!(downloads.len(), 1, "{out}");
    let download_at = out.find("downloading openai.codex").unwrap();
    let verified_at = out.find("verified openai.codex").unwrap();
    assert!(download_at < verified_at, "{out}");
}

#[test]
fn fetch_refuses_a_version_admission_would_refuse_before_downloading() {
    // Fetch asks admission's rule
    // before the download, so a too-old table version is never
    // downloaded at all.
    let tgz = fixture_tarball();
    let server = Server::start(Serve::File(tgz.clone()));
    let table = table_for(&server.url, &tgz, 1 << 20);
    let mut floor = fixture_floor(&sha256_hex(SCRIPT));
    for block in floor.clis.iter_mut().filter(|block| block.runtime_id == ID) {
        block.min_version = "0.164.0".into();
    }
    let hits = Arc::clone(&server.hits);
    let rig = Rig::open(Some(server), table, floor);
    let (status, out) = rig.run(&["fetch", "--runtime", ID]);
    assert_ne!(status, 0, "{out}");
    assert_eq!(hits.load(Ordering::SeqCst), 0, "a request went out: {out}");
    assert!(!out.contains("runtime_version_downgrade"), "{out}");
    assert!(out.contains("below the minimum version"), "{out}");
    assert!(
        out.ends_with("Next: wefton setup --runtime openai.codex\n"),
        "{out}"
    );
    assert!(!out.contains("downloading"), "{out}");
}
