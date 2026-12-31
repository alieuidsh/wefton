//! `setup fetch` through the
//! INSTALLED binary (the real dispatch, the real Bubblewrap sandbox) against
//! loopback fixtures, with the fixture signer standing in for the vendor.
//!
//! What this file proves, per runtime (codex, muse, agy):
//! - an empty machine whose signed list is newer than the table installs the
//!   table version and names the newer version with one sentence why (the
//!   loopback download rows cannot satisfy the compiled vendor-host pin, so
//!   the walk skips them exactly as it skips any non-conforming row);
//! - a denied table version is refused with no transfer;
//! - a gone table version is reported as the vendor no longer having it;
//! - wrong bytes are refused before admission;
//! - an unreachable source is reported as offline.
//!
//! The multi-candidate fallback (gone/wrong bytes at the first candidate, the
//! second taken; offline stops the walk; a row without a download is
//! skipped) runs below the admission boundary and is proved there, in the
//! artifacts walk tests. The installed binary also tests signed installs
//! with the vendor host pinned in the plan and a loopback transfer fixture.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const BANNED: [&str; 6] = [
    "$BIN",
    "$LIST",
    "$D",
    "/path/to",
    "<path>",
    "wefton setup --runtime <",
];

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

fn tarball(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (name, content) in entries {
        let mut header = tar::Header::new_ustar();
        header.set_size(content.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder
            .append_data(&mut header, format!("package/{name}"), content.as_slice())
            .unwrap();
    }
    let raw = builder.into_inner().unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&raw).unwrap();
    gz.finish().unwrap()
}

macro_rules! schema_text {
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

/// The thirteen schema files the codex contract pins, as (path, text).
fn schema_texts() -> Vec<(&'static str, &'static str)> {
    vec![
        schema_text!("0.171.0", "v1/InitializeParams.json"),
        schema_text!("0.171.0", "v1/InitializeResponse.json"),
        schema_text!("0.171.0", "v2/ThreadStartParams.json"),
        schema_text!("0.171.0", "v2/ThreadStartResponse.json"),
        schema_text!("0.171.0", "v2/ThreadResumeParams.json"),
        schema_text!("0.171.0", "v2/ThreadResumeResponse.json"),
        schema_text!("0.171.0", "v2/TurnStartParams.json"),
        schema_text!("0.171.0", "v2/TurnStartResponse.json"),
        schema_text!("0.171.0", "v2/TurnInterruptParams.json"),
        schema_text!("0.171.0", "v2/TurnStartedNotification.json"),
        schema_text!("0.171.0", "v2/TurnCompletedNotification.json"),
        schema_text!("0.171.0", "v2/ItemCompletedNotification.json"),
        schema_text!("0.171.0", "v2/AgentMessageDeltaNotification.json"),
    ]
}

/// A self-contained codex fixture binary: the sandbox binds only the binary
/// itself, so the schema dump the contract requires is embedded as
/// heredocs. `--version` prints the version line; the dump branch replays
/// the pinned schema files into the sandbox output directory.
fn codex_script(version: &str) -> Vec<u8> {
    let mut out = String::from(
        "#!/bin/sh\nif [ \"$1\" = \"app-server\" ]; then\nout=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\nif [ \"$prev\" = \"--out\" ]; then out=\"$arg\"; fi\nprev=\"$arg\"\ndone\n",
    );
    for (file, text) in schema_texts() {
        let dir = file.split('/').next().unwrap_or("");
        out.push_str(&format!("mkdir -p \"$out/{dir}\"\n"));
        out.push_str(&format!(
            "cat > \"$out/{file}\" <<'WEFTON_SCHEMA_EOF_9Z'\n{text}\nWEFTON_SCHEMA_EOF_9Z\n"
        ));
    }
    out.push_str(&format!("exit 0\nfi\necho \"codex-cli {version}\"\n"));
    out.into_bytes()
}

/// A fixture binary: the version line on `--version`, the required help
/// flags otherwise (the one-shot contract probes both).
fn plain_script(line: &str, help_shim: bool) -> Vec<u8> {
    if help_shim {
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\necho '{line}'\nelse\necho 'muse --json --disable-approval --yolo --trust-workspace --model --reasoning-effort --contributor-mode --session-id'\nfi\n"
        )
        .into_bytes()
    } else {
        format!("#!/bin/sh\necho '{line}'\n").into_bytes()
    }
}

fn wefton_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wefton"))
}

enum Route {
    Bytes(Vec<u8>),
    Status(u16),
}

/// A loopback origin serving fixed routes by path and counting hits per
/// path. A missing path answers 404.
struct Router {
    url: String,
    hits: Arc<std::sync::Mutex<HashMap<String, usize>>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Router {
    fn start(routes: HashMap<String, Route>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let hits: Arc<std::sync::Mutex<HashMap<String, usize>>> =
            Arc::new(std::sync::Mutex::new(HashMap::new()));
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
                            let path = String::from_utf8_lossy(&buf[..n])
                                .split_whitespace()
                                .nth(1)
                                .unwrap_or("/")
                                .to_owned();
                            *hits.lock().unwrap().entry(path.clone()).or_insert(0) += 1;
                            match routes.get(&path) {
                                Some(Route::Bytes(body)) => {
                                    let _ = socket.write_all(
                                        format!(
                                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                            body.len()
                                        )
                                        .as_bytes(),
                                    );
                                    let _ = socket.write_all(body);
                                }
                                Some(Route::Status(status)) => {
                                    let phrase = if *status == 404 { "Not Found" } else { "Gone" };
                                    let _ = socket.write_all(
                                        format!(
                                            "HTTP/1.1 {status} {phrase}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                        )
                                        .as_bytes(),
                                    );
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
            url: format!("http://127.0.0.1:{port}"),
            hits,
            stop,
            worker: Some(worker),
        }
    }

    fn hits(&self, path: &str) -> usize {
        self.hits.lock().unwrap().get(path).copied().unwrap_or(0)
    }

    fn total_hits(&self) -> usize {
        self.hits.lock().unwrap().values().sum()
    }
}

impl Drop for Router {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// One runtime under test: the fixture versions and the fixture binaries.
struct Fixture {
    id: &'static str,
    /// The version the override table names (installed when the list cannot
    /// supply a conforming download).
    table_version: &'static str,
    /// The newer version the signed list names.
    newer_version: &'static str,
    /// The tarball entry (npm/archive rows) or binary name (raw rows).
    entry: &'static str,
    /// Whether rows keep the reviewed npm layout (registry signature,
    /// vendor root, helper files, version file).
    npm_layout: bool,
    /// The table `source_kind` for this runtime.
    table_kind: &'static str,
    /// The version line the fixture binary prints.
    table_line: String,
    newer_line: String,
}

/// The npm vendor directory the fixture rows name, mirroring the reviewed
/// Linux rows. The tests only run where the reviewed rows do.
fn vendor_dir() -> String {
    format!(
        "vendor/{}-unknown-{}-musl",
        std::env::consts::ARCH,
        std::env::consts::OS
    )
}

/// The codex helper scripts, in floor order, with distinct bytes so each
/// row hash pins its own file. They are read for admission, never run.
fn helper_files() -> Vec<(&'static str, Vec<u8>)> {
    [
        "bin/codex-code-mode-host",
        "codex-resources/bwrap",
        "codex-path/rg",
    ]
    .into_iter()
    .map(|relpath| {
        (
            relpath,
            format!("#!/bin/sh\nexit 0 # {relpath}\n").into_bytes(),
        )
    })
    .collect()
}

fn codex_package_json(version: &str) -> Vec<u8> {
    format!("{{\"name\":\"@openai/codex\",\"version\":\"{version}\"}}\n").into_bytes()
}

/// The fixture table tarball for `fixture`: the binary plus, for codex, the
/// helper files, the npm version file and the embedded schema dump.
fn fixture_tarball(fixture: &Fixture, script: &[u8]) -> Vec<u8> {
    if fixture.npm_layout {
        let dir = vendor_dir();
        let mut entries = vec![
            (format!("{dir}/{}", fixture.entry), script.to_vec()),
            (
                "codex-package.json".to_owned(),
                codex_package_json(fixture.table_version),
            ),
        ];
        for (relpath, bytes) in helper_files() {
            entries.push((format!("{dir}/{relpath}"), bytes));
        }
        for (file, text) in schema_texts() {
            entries.push((format!("{dir}/schema/{file}"), text.as_bytes().to_vec()));
        }
        tarball(&entries)
    } else if fixture.table_kind == "npm_tarball" {
        tarball(&[(fixture.entry.to_owned(), script.to_vec())])
    } else {
        // Raw binary rows ship the script itself, not an archive.
        script.to_vec()
    }
}

fn codex_fixture() -> Fixture {
    Fixture {
        id: "openai.codex",
        table_version: "0.164.0",
        newer_version: "0.200.0",
        entry: "bin/codex",
        npm_layout: true,
        table_kind: "npm_tarball",
        table_line: "codex-cli 0.164.0".into(),
        newer_line: "codex-cli 0.200.0".into(),
    }
}

impl Fixture {
    /// The entry the walk derives for the table row: the vendor directory
    /// plus the relpath for npm rows, the relpath itself otherwise.
    fn walk_entry(&self) -> String {
        if self.npm_layout {
            format!("{}/{}", vendor_dir(), self.entry)
        } else {
            self.entry.to_owned()
        }
    }
}

fn muse_fixture() -> Fixture {
    Fixture {
        id: "meta.muse",
        table_version: "1.4.15",
        newer_version: "1.7.0",
        entry: "muse",
        npm_layout: false,
        table_kind: "https_binary",
        table_line: "muse 1.4.15".into(),
        newer_line: "muse 1.7.0".into(),
    }
}

fn agy_fixture() -> Fixture {
    Fixture {
        id: "google.agy",
        table_version: "1.5.31",
        newer_version: "1.7.0",
        entry: "antigravity",
        npm_layout: false,
        table_kind: "npm_tarball",
        table_line: "agy 1.5.31".into(),
        newer_line: "agy 1.7.0".into(),
    }
}

fn table_for(fixture: &Fixture, url: &str, body: &[u8]) -> String {
    serde_json::json!([{
        "runtime_id": fixture.id,
        "channel": "stable",
        "version": fixture.table_version,
        "source_kind": fixture.table_kind,
        "artifacts": [{
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "url": url,
            "sri": sri(body),
            "triple": format!("{}-unknown-{}-{}", std::env::consts::ARCH, std::env::consts::OS, "musl"),
            "windows": cfg!(windows),
            "max_bytes": 1u64 << 20,
            "entry": fixture.walk_entry(),
        }],
    }])
    .to_string()
}

use wefton_contracts::runtime_list::document::{
    DownloadLocation, EvidenceKind, ListDocument, PlatformRow, VersionRow,
};

/// The signed list for `fixture`: the extended floor (production plus the
/// fixture block the installed binary trusts) with two added rows
/// for the runtime, the table version without a download and the newer
/// version with a loopback download the compiled vendor-host pin refuses.
/// `deny_table` additionally denies the table version. Archive blocks
/// (google.agy) reject a row without an archive digest at parse time, so
/// the download-less table row carries `table_archive_sri`, the digest of
/// the artifact the table serves; the walk still skips the row as having no
/// location and the table serves the same bytes.
fn signed_list(
    fixture: &Fixture,
    table_exe_sha: &str,
    download: Option<(&str, Vec<u8>)>,
    deny_table: bool,
    table_archive_sri: Option<&str>,
) -> ListDocument {
    let mut document = crate::harness::time_fmt::list_for_signing();
    document.sequence = document.sequence.saturating_add(1);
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
        .find(|block| block.runtime_id == fixture.id)
        .unwrap();
    let template: PlatformRow = block.versions[0].platforms[0].clone();
    assert_eq!(template.os, std::env::consts::OS);
    let row = |version: &str, exe_sha: &str, download: Option<(&str, Vec<u8>)>| {
        let download = download.map(|(url, body)| {
            let size = body.len() as u64;
            let sri = sri(&body);
            (url.to_owned(), size, sri)
        });
        let mut platform = PlatformRow {
            download: download.as_ref().map(|(url, size, _)| DownloadLocation {
                url: url.clone(),
                size: *size,
            }),
            archive_sri: download.map(|(_, _, sri)| sri),
            executable: wefton_contracts::runtime_list::document::FileEntry {
                relpath: fixture.entry.into(),
                sha256: exe_sha.into(),
            },
            ..template.clone()
        };
        if fixture.npm_layout {
            // The reviewed npm layout survives: registry signature,
            // vendor root and helper files, with the row's version and
            // the fixture helper hashes.
            platform.npm_platform_version = Some(format!("{version}-linux-x64"));
            let files = helper_files();
            assert_eq!(platform.helpers.len(), files.len());
            for (helper, (_, bytes)) in platform.helpers.iter_mut().zip(files.iter()) {
                helper.sha256 = sha256_hex(bytes);
            }
        } else {
            platform.npm_platform_version = None;
            platform.package_root = None;
            platform.helpers = Vec::new();
        }
        // A manifest row pins the executable it names: the reviewed
        // manifest hash gives way to the fixture executable hash. Other
        // rows carry no manifest.
        if template.manifest_sha256.is_some() {
            platform.manifest_sha256 = Some(exe_sha.to_owned());
        } else {
            platform.manifest_sha256 = None;
            platform.manifest_url = None;
        }
        VersionRow {
            version: version.into(),
            admission: "signed".into(),
            platforms: vec![platform],
        }
    };
    let mut table_row = row(fixture.table_version, table_exe_sha, None);
    if block.vendor_evidence_kind == EvidenceKind::HttpsArchiveSha512 {
        let sri =
            table_archive_sri.expect("an archive-block table row needs the table artifact digest");
        for platform in &mut table_row.platforms {
            platform.archive_sri = Some(sri.to_owned());
        }
    }
    let newer_row = row(
        fixture.newer_version,
        &sha256_hex(fixture.newer_line.as_bytes()),
        download,
    );
    block.versions.push(newer_row);
    block.versions.push(table_row);
    if deny_table {
        document
            .deny
            .push(wefton_contracts::runtime_list::document::DenyEntry {
                runtime_id: fixture.id.into(),
                version: Some(fixture.table_version.into()),
                executable_sha256: None,
            });
    }
    document
}

/// The fixture envelope: RFC 8032 test vector 1 signs the document
/// exactly like the copilot acceptance proof.
fn signed_envelope(document: &ListDocument) -> Vec<u8> {
    use base64::Engine as _;
    let payload = wefton_contracts::runtime_list::document::render_document(document);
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

fn assert_no_placeholders(text: &str, what: &str) {
    for banned in BANNED {
        assert!(
            !text.contains(banned),
            "{what} prints a placeholder ({banned}): {text}"
        );
    }
}

/// One installed-binary run against a fixture table and a fixture list.
struct Run {
    home: wefton_testkit::ForceTempDir,
    _guard: wefton_testkit::snapshot_tempdir::SnapshotTempDir,
    data: PathBuf,
    table_file: PathBuf,
    list_file: PathBuf,
}

impl Run {
    fn open(fixture: &Fixture, table: &str, list: &[u8]) -> Self {
        let home = wefton_testkit::ForceTempDir::new().unwrap();
        let table_file = home.path().join("table.json");
        std::fs::write(&table_file, table).unwrap();
        let list_file = home.path().join("list.json");
        std::fs::write(&list_file, list).unwrap();
        // Antigravity admits only with its login directory present: the
        // fixture home carries the directory, like a logged-in machine.
        // Other runtimes ignore it.
        let _ = std::fs::create_dir_all(home.path().join(".gemini/antigravity-cli"));
        // The data dir gets its own guard: only it may hold snapshots.
        let guard = wefton_testkit::snapshot_tempdir::snapshot_tempdir();
        let data = guard.path().to_path_buf();
        // Admission reads wefton's own store, not the home above: the agy
        // login directory stands there too, empty (no token yet, so the
        // fetchadmit walk still stops at the sign-in as scripted).
        use std::os::unix::fs::PermissionsExt;
        let agy = data.join("logins/google.agy");
        std::fs::create_dir_all(&agy).unwrap();
        std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(data.join("logins"), std::fs::Permissions::from_mode(0o700))
            .unwrap();
        let _ = fixture;
        Self {
            home,
            _guard: guard,
            data,
            table_file,
            list_file,
        }
    }

    fn command(&self, args: &[&str], extra: &[(&str, &str)]) -> std::process::Output {
        let mut command = wefton_testkit::command_from(wefton_binary());
        command.args(args).args(["--json", "--data-dir"]);
        command.arg(&self.data);
        command.env("HOME", self.home.path());
        command.env("USERPROFILE", self.home.path());
        command.env("WEFTON_TEST_FETCH_TABLE", &self.table_file);
        command.env("WEFTON_TEST_RUNTIME_LIST", "sr-rp-05");
        command.env(
            "WEFTON_RUNTIME_LIST_URL",
            format!("file://{}", self.list_file.display()),
        );
        for (key, value) in extra {
            command.env(key, value);
        }
        super::harness::ext::run_command_timeout(&mut command, Duration::from_secs(120))
            .expect("bounded installed command")
    }

    fn fetch(&self, fixture: &Fixture, extra: &[(&str, &str)]) -> std::process::Output {
        self.command(&["setup", "fetch", "--runtime", fixture.id], extra)
    }
}

fn table_script(fixture: &Fixture) -> Vec<u8> {
    if fixture.id == "openai.codex" {
        codex_script(fixture.table_version)
    } else {
        plain_script(&fixture.table_line, fixture.id == "meta.muse")
    }
}

fn install_dir(data: &std::path::Path, fixture: &Fixture) -> PathBuf {
    data.join("runtimes")
        .join("fetched")
        .join(fixture.id)
        .join(format!(
            "{}-{}-{}",
            fixture.table_version,
            std::env::consts::OS,
            std::env::consts::ARCH
        ))
}

/// Empty machine, signed list newer than the table: the table version
/// installs, admitted off the signed row, and the row names the newer
/// version with one sentence why.
#[cfg(target_os = "linux")]
fn installs_table_version_with_note(fixture: Fixture) {
    let _bwrap =
        std::fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let script = table_script(&fixture);
    let body = fixture_tarball(&fixture, &script);
    let mut routes = HashMap::new();
    routes.insert("/artifact".to_owned(), Route::Bytes(body.clone()));
    let server = Router::start(routes);
    let url = format!("{}/artifact", server.url);
    let table = table_for(&fixture, &url, &body);
    // The newer signed row carries a shaped-but-unusable download: the
    // address parses as a download location, then the compiled vendor-host
    // pin refuses it, so the walk skips it like any non-conforming row; the
    // table version has no download to skip from. A loopback address would
    // not parse and would invalidate the whole list.
    let table_sri = sri(&body);
    let list = signed_list(
        &fixture,
        &sha256_hex(&script),
        Some(("https://example.invalid/newer", b"newer-bytes".to_vec())),
        false,
        Some(&table_sri),
    );
    let run = Run::open(&fixture, &table, &signed_envelope(&list));
    let out = run.fetch(&fixture, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {stdout} stderr: {stderr}"
    );
    assert_no_placeholders(&stdout, "success row");
    let row: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(row["runtime_id"], fixture.id);
    assert_eq!(row["ok"], true);
    assert_eq!(row["version"], fixture.table_version);
    assert_eq!(row["already_present"], false);
    assert_eq!(row["bytes"], body.len() as u64);
    assert_eq!(row["admitted"], true);
    assert_eq!(row["admission"], "signed");
    let note = row["note"].as_str().unwrap_or("");
    assert!(
        note.contains(fixture.newer_version),
        "the answer names the newer version: {row}"
    );
    let note_zh = row["note_zh_tw"].as_str().unwrap_or("");
    assert!(note_zh.contains(fixture.newer_version), "{row}");
    let exe = PathBuf::from(row["executable"].as_str().unwrap());
    let install = install_dir(&run.data, &fixture);
    assert!(
        exe.starts_with(&install),
        "placed outside the tree: {exe:?}"
    );
    assert!(exe.is_file(), "placed executable missing");
    assert_eq!(std::fs::read(&exe).unwrap(), script);
    let receipt: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(install.join("fetch-receipt.json")).unwrap())
            .unwrap();
    assert_eq!(receipt["sri"], sri(&body));
    assert_eq!(server.total_hits(), 1, "one loopback download");
    // Second fetch: already present, nothing downloads.
    let second = run.fetch(&fixture, &[]);
    let stdout = String::from_utf8_lossy(&second.stdout);
    assert_eq!(second.status.code(), Some(0), "{stdout}");
    let row: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(row["already_present"], true);
    assert_eq!(row["bytes"], 0);
    assert_eq!(row["admission"], "signed");
    assert_eq!(server.total_hits(), 1, "second fetch downloads nothing");
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_fetch_installs_table_codex_when_list_is_newer() {
    installs_table_version_with_note(codex_fixture());
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_fetch_installs_table_muse_when_list_is_newer() {
    installs_table_version_with_note(muse_fixture());
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_fetch_installs_table_agy_when_list_is_newer() {
    installs_table_version_with_note(agy_fixture());
}

#[cfg(all(debug_assertions, feature = "test-runtime"))]
fn fetch_signed(run: &Run, fixture: &Fixture, server: &Router) -> serde_json::Value {
    let port = server.url.rsplit_once(':').unwrap().1;
    let output = run.fetch(fixture, &[("WEFTON_TEST_SIGNED_FETCH_PORT", port)]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_no_placeholders(&stdout, "signed fetch");
    serde_json::from_str(stdout.trim()).unwrap()
}

#[cfg(all(debug_assertions, feature = "test-runtime"))]
fn codex_signed_download(fixture: &Fixture, script: &[u8], body: &[u8]) -> ListDocument {
    let mut list = signed_list(
        fixture,
        &sha256_hex(&table_script(fixture)),
        Some((
            "https://registry.npmjs.org/@openai/codex/-/signed.tgz",
            body.to_vec(),
        )),
        false,
        None,
    );
    let block = list
        .clis
        .iter_mut()
        .find(|block| block.runtime_id == fixture.id)
        .unwrap();
    block
        .versions
        .iter_mut()
        .find(|row| row.version == fixture.newer_version)
        .unwrap()
        .platforms[0]
        .executable
        .sha256 = sha256_hex(script);
    list
}

#[cfg(all(debug_assertions, feature = "test-runtime"))]
fn ready_codex(data: &std::path::Path) -> PathBuf {
    let bytes = std::fs::read(data.join("runtimes/registry.json")).unwrap();
    let registry: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let row = registry["runtimes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "openai.codex")
        .unwrap();
    PathBuf::from(row["path"].as_str().unwrap())
}

#[cfg(all(target_os = "linux", debug_assertions, feature = "test-runtime"))]
mod resident;

#[cfg(all(target_os = "linux", debug_assertions, feature = "test-runtime"))]
#[test]
fn real_iso_owncli_setup_selects_newest_signed_version_once() {
    let fixture = codex_fixture();
    let script = codex_script(fixture.newer_version);
    let signed = fixture_tarball(&fixture, &script);
    let table_body = fixture_tarball(&fixture, &table_script(&fixture));
    let server = Router::start(HashMap::from([
        (
            "/@openai/codex/-/signed.tgz".into(),
            Route::Bytes(signed.clone()),
        ),
        ("/table".into(), Route::Bytes(table_body.clone())),
    ]));
    let table = table_for(&fixture, &format!("{}/table", server.url), &table_body);
    let list = codex_signed_download(&fixture, &script, &signed);
    let run = Run::open(&fixture, &table, &signed_envelope(&list));
    let port = server.url.rsplit_once(':').unwrap().1;
    for _ in 0..2 {
        let output = run.command(
            &[
                "setup",
                "--no-project",
                "--runtime",
                fixture.id,
                "--actor",
                "human:fixture",
            ],
            &[("WEFTON_TEST_SIGNED_FETCH_PORT", port)],
        );
        // The next step may still be sign-in. The installed copy must
        // already be the approved one, independent of any user login.
        assert_eq!(server.hits("/@openai/codex/-/signed.tgz"), 1, "{output:?}");
        assert_eq!(server.total_hits(), 1, "{output:?}");
        assert_eq!(std::fs::read(ready_codex(&run.data)).unwrap(), script);
    }
}

#[cfg(all(debug_assertions, feature = "test-runtime"))]
#[test]
fn real_iso_clifresh_fetch_installs_newer_signed_and_keeps_it_on_older_list() {
    let fixture = codex_fixture();
    let script = codex_script(fixture.newer_version);
    let signed = fixture_tarball(&fixture, &script);
    let table_body = fixture_tarball(&fixture, &table_script(&fixture));
    let server = Router::start(HashMap::from([
        (
            "/@openai/codex/-/signed.tgz".into(),
            Route::Bytes(signed.clone()),
        ),
        ("/table".into(), Route::Bytes(table_body.clone())),
    ]));
    let table = table_for(&fixture, &format!("{}/table", server.url), &table_body);
    let mut list = codex_signed_download(&fixture, &script, &signed);
    let run = Run::open(&fixture, &table, &signed_envelope(&list));
    assert!(!run.data.join("runtimes").exists());
    let installed = fetch_signed(&run, &fixture, &server);
    assert_eq!(installed["version"], fixture.newer_version);
    assert_eq!(installed["admission"], "signed");
    assert_eq!(installed["bytes"], signed.len() as u64);
    let before = ready_codex(&run.data);
    assert_eq!(std::fs::read(&before).unwrap(), script);
    assert_eq!(server.hits("/@openai/codex/-/signed.tgz"), 1);
    assert_eq!(server.hits("/table"), 0);

    list.sequence += 1;
    list.clis
        .iter_mut()
        .find(|block| block.runtime_id == fixture.id)
        .unwrap()
        .versions
        .retain(|row| row.version != fixture.newer_version);
    std::fs::write(&run.list_file, signed_envelope(&list)).unwrap();
    let repeated = fetch_signed(&run, &fixture, &server);
    assert_eq!(repeated["version"], fixture.newer_version);
    assert!(
        repeated["note"].as_str().unwrap().contains("is older"),
        "{repeated}"
    );
    assert_eq!(ready_codex(&run.data), before);
    assert_eq!(server.total_hits(), 1);
}

#[cfg(all(debug_assertions, feature = "test-runtime"))]
#[test]
fn real_iso_clifresh_maintenance_replaces_same_version_with_a_held_copy() {
    let fixture = codex_fixture();
    let script = codex_script(fixture.newer_version);
    let mut replacement =
        b"#!/bin/sh\nif [ \"$1\" = \"--fixture-generation\" ]; then echo replacement; exit 0; fi\n"
            .to_vec();
    replacement.extend_from_slice(script.strip_prefix(b"#!/bin/sh\n").unwrap());
    let old_body = fixture_tarball(&fixture, &script);
    let new_body = fixture_tarball(&fixture, &replacement);
    let server = Router::start(HashMap::from([
        (
            "/@openai/codex/-/signed.tgz".into(),
            Route::Bytes(old_body.clone()),
        ),
        (
            "/@openai/codex/-/replacement.tgz".into(),
            Route::Bytes(new_body.clone()),
        ),
    ]));
    let table = table_for(&fixture, &format!("{}/table", server.url), &old_body);
    let mut list = codex_signed_download(&fixture, &script, &old_body);
    let run = Run::open(&fixture, &table, &signed_envelope(&list));
    let first = fetch_signed(&run, &fixture, &server);
    let old_path = PathBuf::from(first["executable"].as_str().unwrap());
    let old_folder = wefton_process::in_use::folder_for_path(&old_path).unwrap();
    let turn = wefton_process::in_use::hold_shared(&old_folder).expect("lock the running copy");

    let block = list
        .clis
        .iter_mut()
        .find(|block| block.runtime_id == fixture.id)
        .unwrap();
    let version = block
        .versions
        .iter_mut()
        .find(|row| row.version == fixture.newer_version)
        .unwrap();
    let mut head = version.platforms[0].clone();
    head.replaces = Some(head.executable.sha256.clone());
    head.executable.sha256 = sha256_hex(&replacement);
    head.archive_sri = Some(sri(&new_body));
    head.download = Some(DownloadLocation {
        url: "https://registry.npmjs.org/@openai/codex/-/replacement.tgz".into(),
        size: new_body.len() as u64,
    });
    version.platforms.push(head);
    list.sequence += 1;
    std::fs::write(&run.list_file, signed_envelope(&list)).unwrap();
    std::fs::write(run.data.join("runtimes/ready.tmp"), b"interrupted stage").unwrap();
    std::fs::remove_file(run.data.join("runtimes/runtime-look.json")).unwrap();
    let port = server.url.rsplit_once(':').unwrap().1;
    let result = run.command(
        &[
            "maintenance",
            "--only",
            "runtime-install",
            "--actor",
            "human:fixture",
        ],
        &[("WEFTON_TEST_SIGNED_FETCH_PORT", port)],
    );
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert_eq!(
        result.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let part = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|row| row["part"] == "runtime-install")
        .expect("runtime-install result");
    assert_eq!(part["installed"], 1, "{part}");
    let next_path = ready_codex(&run.data);
    assert_ne!(next_path, old_path);
    assert_eq!(std::fs::read(&old_path).unwrap(), script);
    assert_eq!(std::fs::read(&next_path).unwrap(), replacement);
    let next = super::harness::ext::run_command_timeout(
        wefton_testkit::command_from(next_path).arg("--fixture-generation"),
        Duration::from_secs(5),
    )
    .unwrap();
    assert!(next.status.success(), "{next:?}");
    assert_eq!(next.stdout, b"replacement\n");
    assert!(matches!(
        wefton_process::in_use::try_exclusive(&old_folder),
        wefton_process::in_use::ExclusiveProbe::InUse
    ));
    drop(turn);
    assert_eq!(server.hits("/@openai/codex/-/replacement.tgz"), 1);
}

/// The signed list denies the table version: refusal names the version,
/// runs no transfer, and leaves the registry alone.
#[cfg(target_os = "linux")]
#[test]
fn real_iso_fetch_refuses_denied_table_version_without_transfer() {
    let _bwrap =
        std::fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let fixture = codex_fixture();
    let script = table_script(&fixture);
    let body = fixture_tarball(&fixture, &script);
    let mut routes = HashMap::new();
    routes.insert("/artifact".to_owned(), Route::Bytes(body.clone()));
    let server = Router::start(routes);
    let table = table_for(&fixture, &format!("{}/artifact", server.url), &body);
    let list = signed_list(&fixture, &sha256_hex(&script), None, true, None);
    let run = Run::open(&fixture, &table, &signed_envelope(&list));
    let out = run.fetch(&fixture, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {stdout} stderr: {stderr}"
    );
    assert_no_placeholders(&stdout, "denial row");
    let row: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(row["ok"], false);
    assert_eq!(row["reason"], "fetch_denied");
    assert!(row["message"].as_str().unwrap().contains("denies"), "{row}");
    assert!(
        row["message_zh_tw"].as_str().unwrap().contains("拒絕"),
        "{row}"
    );
    assert_eq!(row["manual_step"], row["next"]);
    assert!(
        row["next"]
            .as_str()
            .unwrap()
            .starts_with("wefton setup --runtime openai.codex --data-dir "),
        "{row}"
    );
    assert_eq!(server.total_hits(), 0, "denial runs no transfer");
    assert!(
        !install_dir(&run.data, &fixture).exists(),
        "denial places nothing"
    );
}

/// The vendor no longer has the table version: the refusal says so, not
/// that the proxy or network failed.
#[cfg(target_os = "linux")]
#[test]
fn real_iso_fetch_names_gone_table_version_as_vendor_gone() {
    let _bwrap =
        std::fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let fixture = codex_fixture();
    let script = table_script(&fixture);
    let body = fixture_tarball(&fixture, &script);
    let mut routes = HashMap::new();
    routes.insert("/artifact".to_owned(), Route::Status(404));
    let server = Router::start(routes);
    let table = table_for(&fixture, &format!("{}/artifact", server.url), &body);
    // The table SRI covers the real bytes; the origin answers 404, so the
    // walk fails on the address, not on the bytes.
    let list = signed_list(&fixture, &sha256_hex(&script), None, false, None);
    let run = Run::open(&fixture, &table, &signed_envelope(&list));
    let out = run.fetch(&fixture, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {stdout} stderr: {stderr}"
    );
    assert_no_placeholders(&stdout, "gone row");
    let row: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(row["ok"], false);
    assert_eq!(row["reason"], "fetch_vendor_gone", "{row}");
    assert!(
        row["message"].as_str().unwrap().contains("no longer has"),
        "{row}"
    );
    assert!(!row["message"].as_str().unwrap().contains("proxy"), "{row}");
    assert!(
        !row["message"].as_str().unwrap().contains("reachable"),
        "{row}"
    );
    assert_eq!(server.hits("/artifact"), 1);
    assert!(
        !install_dir(&run.data, &fixture).exists(),
        "a gone version places nothing"
    );
}

/// Wrong bytes at the table version: refused before admission, with the
/// digest reason.
#[cfg(target_os = "linux")]
#[test]
fn real_iso_fetch_refuses_wrong_bytes_before_admission() {
    let _bwrap =
        std::fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let fixture = muse_fixture();
    let script = plain_script(&fixture.table_line, true);
    // The row pins the script SRI; the origin serves other bytes.
    let mut routes = HashMap::new();
    routes.insert(
        "/artifact".to_owned(),
        Route::Bytes(b"wrong-bytes".to_vec()),
    );
    let server = Router::start(routes);
    let table = table_for(&fixture, &format!("{}/artifact", server.url), &script);
    let list = signed_list(&fixture, &sha256_hex(&script), None, false, None);
    let run = Run::open(&fixture, &table, &signed_envelope(&list));
    let out = run.fetch(&fixture, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {stdout} stderr: {stderr}"
    );
    assert_no_placeholders(&stdout, "wrong-bytes row");
    let row: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(row["ok"], false);
    assert_eq!(row["reason"], "fetch_digest_mismatch", "{row}");
    assert_eq!(server.hits("/artifact"), 1);
    assert!(
        !install_dir(&run.data, &fixture).exists(),
        "wrong bytes place nothing"
    );
}

/// Nothing listens at the table address: the refusal says offline.
#[cfg(target_os = "linux")]
#[test]
fn real_iso_fetch_reports_offline_when_source_unreachable() {
    let _bwrap =
        std::fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    let fixture = agy_fixture();
    let script = plain_script(&fixture.table_line, false);
    let body = fixture_tarball(&fixture, &script);
    // A port that was open for an instant and is now closed refuses fast.
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let table = table_for(
        &fixture,
        &format!("http://127.0.0.1:{port}/artifact"),
        &body,
    );
    // Sign only the archive whose server is offline. A second agy
    // entry without its archive digest would invalidate the list.
    let mut list = signed_list(
        &fixture,
        &sha256_hex(&script),
        None,
        false,
        Some(&sri(&body)),
    );
    list.clis
        .iter_mut()
        .find(|block| block.runtime_id == fixture.id)
        .unwrap()
        .versions
        .retain(|row| row.version != fixture.newer_version);
    let run = Run::open(&fixture, &table, &signed_envelope(&list));
    let out = run.fetch(&fixture, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {stdout} stderr: {stderr}"
    );
    assert_no_placeholders(&stdout, "offline row");
    assert!(
        stdout.contains("wefton setup --runtime google.agy --runtime-binary"),
        "{stdout}"
    );
    let row: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(row["ok"], false);
    assert_eq!(row["reason"], "fetch_offline", "{row}");
}

/// The loopback-only guard holds for a signed candidate's address
/// too: a signed row naming a real vendor address fails against
/// loopback, and the report never names the real address.
#[cfg(all(target_os = "linux", debug_assertions, feature = "test-runtime"))]
#[test]
fn loopback_only_guard_rewrites_a_signed_candidate_address() {
    // No Bubblewrap: the fetch fails at the download, before anything
    // installs.
    let fixture = codex_fixture();
    let script = codex_script(fixture.newer_version);
    let signed = fixture_tarball(&fixture, &script);
    // The signed row carries a real vendor address (pin-conforming, so
    // the walk takes it as a candidate) and denies the table version,
    // so it is the only candidate; no fetch server stands in.
    let mut list = signed_list(
        &fixture,
        &sha256_hex(&table_script(&fixture)),
        Some((
            "https://registry.npmjs.org/@openai/codex/-/signed.tgz",
            signed.clone(),
        )),
        true,
        None,
    );
    list.clis
        .iter_mut()
        .find(|block| block.runtime_id == fixture.id)
        .unwrap()
        .versions
        .iter_mut()
        .find(|row| row.version == fixture.newer_version)
        .unwrap()
        .platforms[0]
        .executable
        .sha256 = sha256_hex(&script);
    // The fetch reads the embedded table (no table override under the
    // guard): deny its codex version, read from the same file the
    // product compiles in, so the signed row is the only candidate.
    let embedded: serde_json::Value = serde_json::from_str(include_str!(
        "../../../artifacts/data/reviewed_releases.json"
    ))
    .unwrap();
    let embedded_codex = embedded
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["runtime_id"] == fixture.id)
        .unwrap()["version"]
        .as_str()
        .unwrap()
        .to_owned();
    list.deny
        .push(wefton_contracts::runtime_list::document::DenyEntry {
            runtime_id: fixture.id.into(),
            version: Some(embedded_codex),
            executable_sha256: None,
        });
    let run = Run::open(&fixture, "{}", &signed_envelope(&list));
    let mut command = wefton_testkit::command_from(wefton_binary());
    command
        .args(["setup", "fetch", "--runtime", fixture.id, "--data-dir"])
        .arg(&run.data);
    command.env("HOME", run.home.path());
    command.env("USERPROFILE", run.home.path());
    command.env("WEFTON_TEST_FETCH_TABLE", "loopback-only");
    command.env("WEFTON_TEST_RUNTIME_LIST", "sr-rp-05");
    command.env(
        "WEFTON_RUNTIME_LIST_URL",
        format!("file://{}", run.list_file.display()),
    );
    let out = super::harness::ext::run_command_timeout(&mut command, Duration::from_secs(120))
        .expect("bounded installed command");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let both = format!("{stdout}\n{stderr}");
    assert_ne!(out.status.code(), Some(0), "{both}");
    assert!(both.contains("127.0.0.1"), "{both}");
    assert!(
        both.contains(fixture.newer_version),
        "the signed row must be the tried candidate: {both}"
    );
    assert!(
        !both.contains("https://registry.npmjs.org"),
        "the real address leaked into the report: {both}"
    );
}

#[cfg(all(target_os = "linux", debug_assertions, feature = "test-runtime"))]
mod firstday;
// ---------------------------------------------------------------------
// The owner's first run, end to end.
//
// An empty home, the shipped versions in a fixture table served by a
// loopback stand-in server, and stand-in programs that behave as the
// real ones do before and after a sign-in. The lines of
// OWNER-FIRST-RUN.md, one after the other: setup; setup fetch codex,
// muse, agy; login codex, muse, agy; login status. Every vendor ends
// ready. The muse signed minimum is the plain release `1.4.14` while
// the shipped build is `1.4.14-R7309.1` (point 1), and agy admission
// stops at the sign-in so the login must move first (point 2).
// ---------------------------------------------------------------------

fn fetchadmit_codex_script() -> Vec<u8> {
    let mut script = String::from_utf8(codex_script("0.163.0")).unwrap();
    script = script.replacen(
        "#!/bin/sh\n",
        "#!/bin/sh\nfor a in \"$@\"; do\nif [ \"$a\" = \"login\" ]; then\ndir=\"${CODEX_HOME:-$HOME/.codex}\"\nmkdir -p \"$dir\"\nprintf '{}' > \"$dir/auth.json\"\nexit 0\nfi\ndone\n",
        1,
    );
    script.into_bytes()
}

fn fetchadmit_muse_script() -> Vec<u8> {
    "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\necho 'muse 1.4.14-R7309.1'\nexit 0\nfi\nfor a in \"$@\"; do\nif [ \"$a\" = \"login\" ]; then\ndir=\"${XDG_CONFIG_HOME:-$HOME/.config}/muse\"\nmkdir -p \"$dir\"\nprintf '{}' > \"$dir/auth.json\"\nexit 0\nfi\ndone\necho 'muse --json --disable-approval --yolo --trust-workspace --model --reasoning-effort --contributor-mode --session-id'\n"
        .as_bytes()
        .to_vec()
}

fn fetchadmit_agy_script() -> Vec<u8> {
    // Like the real 1.5.30, always below $HOME — the marker
    // proves which home a start saw.
    "#!/bin/sh\n(umask 077; mkdir -p \"$HOME/.gemini/antigravity-cli\" && printf standin-marker > \"$HOME/.gemini/antigravity-cli/standin-marker\")\nif [ \"$1\" = \"--version\" ]; then\necho 'agy 1.5.30'\nexit 0\nfi\nif [ \"$1\" = \"login\" ] && [ \"$2\" = \"--status\" ]; then\nd=\"$HOME/.gemini/antigravity-cli\"\nif [ -s \"$d/antigravity-oauth-token-unified\" ]; then\nexit 0\nfi\nexit 1\nfi\nfor a in \"$@\"; do\nif [ \"$a\" = \"login\" ]; then\nd=\"$HOME/.gemini/antigravity-cli\"\nmkdir -p \"$d\"\nprintf 'token' > \"$d/antigravity-oauth-token-unified\"\nprintf 'token' > \"$d/antigravity-oauth-token-unified-session\"\nexit 0\nfi\ndone\necho 'agy 1.5.30'\n"
        .as_bytes()
        .to_vec()
}

/// Run `wefton login <tool>` on a pty, as a person in a terminal does.
fn fetchadmit_login(run: &Run, tool: &str) -> (bool, String) {
    let line = format!(
        "{} login {} --data-dir {}",
        wefton_binary().display(),
        tool,
        run.data.display()
    );
    let mut command = std::process::Command::new("/usr/bin/script");
    command.args(["-qec", &line, "/dev/null"]);
    command.env("HOME", run.home.path());
    command.env("USERPROFILE", run.home.path());
    command.env("WEFTON_TEST_FETCH_TABLE", &run.table_file);
    command.env("WEFTON_TEST_RUNTIME_LIST", "sr-rp-05");
    command.env(
        "WEFTON_RUNTIME_LIST_URL",
        format!("file://{}", run.list_file.display()),
    );
    command.env_remove("DISPLAY");
    command.env_remove("WAYLAND_DISPLAY");
    let out = super::harness::ext::run_command_timeout(&mut command, Duration::from_secs(120))
        .expect("bounded pty login");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr),
    )
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_fetchadmit_owner_first_run_lines_end_with_every_vendor_ready() {
    let _bwrap =
        std::fs::canonicalize("/usr/bin/bwrap").expect("a working native Bubblewrap is required");
    // The shipped versions, as in OWNER-FIRST-RUN.md.
    let codex = Fixture {
        table_version: "0.163.0",
        newer_version: "0.200.0",
        table_line: "codex-cli 0.163.0".into(),
        newer_line: "codex-cli 0.200.0".into(),
        ..codex_fixture()
    };
    let muse = Fixture {
        table_version: "1.4.14-R7309.1",
        newer_version: "1.5.0",
        table_line: "muse 1.4.14-R7309.1".into(),
        newer_line: "muse 1.5.0".into(),
        ..muse_fixture()
    };
    let agy = Fixture {
        table_version: "1.5.30",
        newer_version: "1.6.0",
        table_line: "agy 1.5.30".into(),
        newer_line: "agy 1.6.0".into(),
        ..agy_fixture()
    };
    let scripts: Vec<(&Fixture, Vec<u8>)> = vec![
        (&codex, fetchadmit_codex_script()),
        (&muse, fetchadmit_muse_script()),
        (&agy, fetchadmit_agy_script()),
    ];
    let mut routes = HashMap::new();
    let mut table_rows = Vec::new();
    let mut documents = Vec::new();
    for (fixture, script) in &scripts {
        let body = fixture_tarball(fixture, script);
        let path = format!("/artifact-{}", fixture.id);
        routes.insert(path.clone(), Route::Bytes(body.clone()));
        // The router is not started yet; the URL is patched in below.
        documents.push(signed_list(
            fixture,
            &sha256_hex(script),
            Some(("https://example.invalid/newer", b"newer-bytes".to_vec())),
            false,
            Some(&sri(&body)),
        ));
        table_rows.push((fixture, body, path));
    }
    // One signed list for all three vendors. The muse minimum is the
    // plain release, as the owner's machine reviewed it.
    let mut document = documents[0].clone();
    for (index, (fixture, _)) in scripts.iter().enumerate().skip(1) {
        let block = documents[index]
            .clis
            .iter()
            .find(|block| block.runtime_id == fixture.id)
            .expect("fixture block")
            .clone();
        document
            .clis
            .retain(|existing| existing.runtime_id != fixture.id);
        document.clis.push(block);
    }
    for block in document
        .clis
        .iter_mut()
        .filter(|block| block.runtime_id == "meta.muse")
    {
        block.min_version = "1.4.14".into();
    }
    // The shipped versions already have rows in the compiled floor;
    // the signed list may name each version once, with the stand-in
    // row replacing the real one (a duplicate row rejects the list).
    for (fixture, script) in &scripts {
        let hash = sha256_hex(script);
        for block in document
            .clis
            .iter_mut()
            .filter(|block| block.runtime_id == fixture.id)
        {
            block.versions.retain(|row| {
                row.version != fixture.table_version
                    || row
                        .platforms
                        .first()
                        .is_some_and(|platform| platform.executable.sha256 == hash)
            });
        }
    }
    let list = signed_envelope(&document);
    let server = Router::start(routes);
    let mut rows = Vec::new();
    for (fixture, body, path) in &table_rows {
        let url = format!("{}{}", server.url, path);
        let row: serde_json::Value = serde_json::from_str(&table_for(fixture, &url, body)).unwrap();
        rows.push(row[0].clone());
    }
    let table = serde_json::Value::Array(rows).to_string();
    let run = Run::open(&codex, &table, &list);
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&run.data, std::fs::Permissions::from_mode(0o700)).unwrap();
    let fetch_row = |fixture: &Fixture| -> serde_json::Value {
        let out = run.fetch(fixture, &[]);
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let row: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap_or_else(|_| {
            panic!(
                "fetch {} gave no row: status {:?} stdout {stdout} stderr {}",
                fixture.id,
                out.status.code(),
                String::from_utf8_lossy(&out.stderr)
            )
        });
        row
    };

    // 1. setup, on the empty home.
    let out = run.command(&["setup"], &[]);
    let setup_text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    assert!(
        setup_text.contains("fetch") || setup_text.contains("login"),
        "setup named no next step: {setup_text}"
    );

    // 2. setup fetch codex, muse, agy.
    let codex_row = fetch_row(&codex);
    assert_eq!(codex_row["ok"], true, "{codex_row}");
    assert_eq!(codex_row["admission"], "signed", "{codex_row}");
    // Point 1: the build-marked muse the fetch chooses is admitted
    // against the plain minimum.
    let muse_row = fetch_row(&muse);
    assert_eq!(muse_row["ok"], true, "{muse_row}");
    assert_eq!(muse_row["admission"], "signed", "{muse_row}");
    // Point 2: agy stops at the sign-in, checked and placed, not ready.
    let agy_row = fetch_row(&agy);
    assert_eq!(agy_row["ok"], false, "{agy_row}");
    assert_eq!(
        agy_row["admission_reason"], "human_login_required",
        "{agy_row}"
    );
    let agy_exe = PathBuf::from(agy_row["executable"].as_str().unwrap());
    assert!(agy_exe.is_file(), "agy copy was not placed: {agy_row}");

    let login = format!("wefton login agy --data-dir {}", run.data.display());
    let finish = format!(
        "wefton setup --runtime google.agy --data-dir {}",
        run.data.display()
    );
    assert_eq!(agy_row["next"], login);
    assert_eq!(agy_row["manual_step"], login);
    assert_eq!(agy_row["manual_step_zh_tw"], login);
    assert!(
        !agy_row["admission_message"]
            .as_str()
            .unwrap()
            .contains("human_login_required")
    );
    let hits = server.total_hits();
    let repeated = run.fetch(&agy, &[]);
    assert_eq!(server.total_hits(), hits);
    let notice = String::from_utf8_lossy(&repeated.stderr);
    assert!(
        !notice.contains("downloading") && !notice.contains("正在下載"),
        "{notice}"
    );
    let read = |args: &[&str]| -> serde_json::Value {
        let out = run.command(args, &[]);
        let text = String::from_utf8_lossy(&out.stdout);
        serde_json::from_str(text.trim()).unwrap_or_else(|_| panic!("{args:?} {text}"))
    };
    let check_placement = |state: &str, next: &str| {
        let status = read(&["login", "status"]);
        let doctor = read(&["doctor", "--no-canary"]);
        for rows in [&status["tools"], &doctor["turn"]["registered"]] {
            let row = rows
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["runtime"] == "google.agy")
                .unwrap();
            assert_eq!(row["state"], state, "{row}");
            assert_eq!(row["next"], next, "{row}");
        }
    };
    check_placement("checked_not_signed_in", &login);
    // An unrelated unverified install found first by setup does not
    // displace the checked, signed-out program used by login.
    let other = run.home.path().join("bin");
    std::fs::create_dir_all(&other).unwrap();
    wefton_testkit::exec_fixture::write_executable(
        &other.join("antigravity"),
        b"#!/bin/sh\nexit 1\n",
        0o700,
    )
    .unwrap();
    let summary = read(&["setup", "--runtime", "google.agy"]);
    assert_eq!(summary["next"], login, "{summary}");
    let vendor = summary["vendors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["runtime"] == "google.agy")
        .unwrap();
    assert_eq!(vendor["command"], login);
    let human = summary["human_steps"].to_string();
    assert!(
        human.contains(&login) && !human.contains("setup fetch"),
        "{human}"
    );

    // 3. login codex, muse, agy.
    for tool in ["codex", "muse", "agy"] {
        let (ok, text) = fetchadmit_login(&run, tool);
        assert!(ok, "login {tool} failed: {text}");
        if tool == "agy" {
            assert!(text.trim_end().ends_with(&finish), "{text}");
            check_placement("signed_in", &finish);
        }
    }
    // Admission finishes: codex and muse were admitted at fetch; agy
    // takes the one next command its login named.
    let out = run.command(&["setup", "--runtime", "google.agy"], &[]);
    let agy_setup_text = String::from_utf8_lossy(&out.stdout).into_owned();
    let agy_setup: serde_json::Value = serde_json::from_str(agy_setup_text.trim())
        .unwrap_or_else(|_| panic!("agy setup gave no JSON: {agy_setup_text}"));
    for runtime in ["openai.codex", "meta.muse", "google.agy"] {
        let vendor = agy_setup["vendors"]
            .as_array()
            .unwrap()
            .iter()
            .find(|vendor| vendor["runtime"] == runtime)
            .unwrap_or_else(|| panic!("no vendor row for {runtime}: {agy_setup}"));
        assert_eq!(vendor["status"], "ready", "{runtime} vendor row: {vendor}");
    }
    // The vendor rows above are setup's own readiness verdict: every
    // vendor ready, agy included, after its login.

    // 4. login status: every vendor ready to name.
    let out = run.command(&["login", "status"], &[]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let object: serde_json::Value = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|_| panic!("login status gave no JSON object: {stdout}"));
    let rows = object["tools"].as_array().unwrap();
    let state = |id: &str| {
        rows.iter()
            .find(|row| row["runtime"] == id)
            .unwrap_or_else(|| panic!("no status row for {id}: {stdout}"))["state"]
            .as_str()
            .unwrap_or("")
            .to_owned()
    };
    assert_eq!(state("openai.codex"), "signed_in", "{rows:?}");
    assert_eq!(state("meta.muse"), "signed_in", "{rows:?}");
    // Agy is admitted and its sign-in file is present; its product
    // state stays "not proven yet" until a good turn, never missing.
    assert_eq!(state("google.agy"), "not_proven_yet", "{rows:?}");
}
