//! Real pi turns through wefton: the reviewed 1.10.0 archive, a stub
//! provider on loopback, the real sandbox. Needs `WEFTON_PI_ARCHIVE`
//! (the pi-linux-x64.tar.gz); without it every test skips with a line.
//! Gated like the other seat-harness users (`real_iso_redteam`): the
//! leader seat helper lives behind `test-runtime`.
#![cfg(all(target_os = "linux", feature = "test-runtime"))]

use super::acp_g15_e2e_fake_acceptance::{SEAT_LEADER, seat_leader};
use super::silentok::{
    r4_archive_member_sha256, r4_archive_unpacks, r4_pi_floor, r4_registry_has_pi,
    r4_require_bwrap, r4_signed_envelope, r4_sri,
};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wefton::app_entry::host_admission::AdmittedCandidate;
use wefton::app_entry::runtime_fetch::{RuntimeFetchPort, RuntimeListInputs};
use wefton::app_entry::runtime_isolated::{IsolatedRuntimePort, checked_launch};
use wefton::app_entry::setup_fetch::{SetupFetchInputs, run_setup_fetch};
use wefton_artifacts::http_transfer::HttpAdapter;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};

const PI_VERSION: &str = "1.10.0";
const PI_SHA256: &str = "751cbf0ae60a3783a90c9490798cfdd79fa2e49fda1125ea8a87658af6a1b4f2";

fn pi_archive() -> Option<PathBuf> {
    let path = std::env::var_os("WEFTON_PI_ARCHIVE").map(PathBuf::from)?;
    path.is_file().then_some(path)
}

fn skip_without_archive(test: &str) -> Option<PathBuf> {
    match pi_archive() {
        Some(path) => Some(path),
        None => {
            // Where real things must be there, a skip must not look like a pass.
            assert!(
                std::env::var_os("WEFTON_REQUIRE_REAL_BWRAP").is_none_or(|value| value != "1"),
                "WEFTON_REQUIRE_REAL_BWRAP=1 but the pi archive is missing: {test} needs \
                 WEFTON_PI_ARCHIVE=/path/to/pi-linux-x64.tar.gz, a file that is there"
            );
            println!("SKIPPED: {test} needs WEFTON_PI_ARCHIVE=/path/to/pi-linux-x64.tar.gz");
            None
        }
    }
}

/// One body served over loopback, counting hits.
struct FileServer {
    url: String,
    hits: Arc<AtomicUsize>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl FileServer {
    fn start(body: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker = {
            let (stop, hits) = (Arc::clone(&stop), Arc::clone(&hits));
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut socket, _)) => {
                            socket.set_nonblocking(false).unwrap();
                            let _ = socket.set_read_timeout(Some(Duration::from_secs(30)));
                            let _ = socket.set_write_timeout(Some(Duration::from_secs(30)));
                            let mut buf = [0u8; 4096];
                            if socket.read(&mut buf).unwrap_or(0) == 0 {
                                continue;
                            }
                            hits.fetch_add(1, Ordering::SeqCst);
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
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Err(_) => break,
                    }
                }
            })
        };
        Self {
            url: format!("http://127.0.0.1:{port}/pi-linux-x64.tar.gz"),
            hits,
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

fn sri(bytes: &[u8]) -> String {
    use base64::Engine as _;
    use sha2::{Digest, Sha512};
    format!(
        "sha512-{}",
        base64::engine::general_purpose::STANDARD.encode(Sha512::digest(bytes))
    )
}

/// The floor with a pi block pinned to the real release: version,
/// executable path and hash, plus package.json. pi reads its version
/// from the adjacent package.json, so the version probe (which runs the
/// snapshot, not the folder) needs it pinned as a helper; without it pi
/// answers 0.0.0 and admission refuses. Trusted directly, like the d44
/// floors. `package_json_sha` comes from the archive under test.
fn pi_floor(package_json_sha: &str) -> wefton_contracts::runtime_list::document::ListDocument {
    let mut floor = wefton_contracts::runtime_list::production_floor().unwrap();
    let mut block = floor
        .clis
        .iter()
        .find(|block| block.runtime_id == "openai.codex")
        .unwrap()
        .clone();
    block.runtime_id = "pi.pi".to_owned();
    block.protocol_id = "pi.pi.one-shot.v1".to_owned();
    block.min_version = PI_VERSION.to_owned();
    for row in block.versions.iter_mut() {
        row.version = PI_VERSION.to_owned();
        row.admission = "signed".to_owned();
        for platform in row.platforms.iter_mut() {
            platform.executable.relpath = "pi/pi".to_owned();
            platform.executable.sha256 = PI_SHA256.to_owned();
            platform.helpers = vec![wefton_contracts::runtime_list::document::HelperEntry {
                name: "package.json".to_owned(),
                relpath: "pi/package.json".to_owned(),
                sha256: package_json_sha.to_owned(),
                gates_nested_sandbox_off: false,
            }];
        }
    }
    floor.clis = vec![block];
    floor
}

/// Hash a bounded member from the same archive bytes served by the fixture.
fn archive_member_sha256(archive: &[u8], member: &str) -> String {
    use sha2::Digest;
    let gzip = flate2::read::GzDecoder::new(archive).take(512 * 1024 * 1024);
    let mut tar = tar::Archive::new(gzip);
    for (index, entry) in tar.entries().expect("read pi archive").enumerate() {
        assert!(index < 10_000, "too many pi archive entries");
        let mut entry = entry.expect("read pi archive entry");
        if entry.path().expect("read pi archive path") != Path::new(member) {
            continue;
        }
        assert!(
            entry.header().entry_type().is_file(),
            "{member} is not a file"
        );
        assert!(entry.size() <= 1024 * 1024, "{member} is too large");
        let mut contents = Vec::new();
        entry
            .read_to_end(&mut contents)
            .expect("read pi archive member");
        return sha2::Sha256::digest(&contents)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
    }
    panic!("pi archive does not contain {member}");
}

struct NeverFetch;

impl RuntimeFetchPort for NeverFetch {
    fn fetch(&self, url: &str, _max_bytes: u64) -> Result<Vec<u8>, String> {
        panic!("fixture list fetch must never run: {url}");
    }
}

/// The version probe runs the real candidate (`--version`); pi ships no
/// schema files, so there is nothing to read back.
struct RealProbe;

impl IsolatedRuntimePort for RealProbe {
    fn version_line(
        &self,
        candidate: &AdmittedCandidate,
        _timeout: Duration,
    ) -> Result<String, &'static str> {
        let launch = checked_launch(candidate)?;
        let output = wefton_testkit::command_from(launch)
            .arg("--version")
            .output()
            .map_err(|_| "version_unreadable")?;
        let text = String::from_utf8(output.stdout).map_err(|_| "version_unreadable")?;
        text.lines()
            .next()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .ok_or("version_unreadable")
    }

    fn schema_files(
        &self,
        candidate: &AdmittedCandidate,
        _files: &[&str],
        _timeout: Duration,
    ) -> Result<std::collections::BTreeMap<String, Vec<u8>>, &'static str> {
        checked_launch(candidate)?;
        Ok(std::collections::BTreeMap::new())
    }
}

/// Fetch the real archive into `data_dir` through the production fetch
/// handler: download, verify, place, admit.
fn fetch_pi(data_dir: &Path, archive_path: &Path) {
    let mut bytes = Vec::new();
    std::fs::File::open(archive_path)
        .unwrap()
        .take(59_768_833)
        .read_to_end(&mut bytes)
        .unwrap();
    assert!(bytes.len() <= 59_768_832, "pi archive is too large");
    assert_eq!(
        sri(&bytes),
        "sha512-cXd9A+TYrrmjEu/WR8Eq2Xd0uILsmySRBdRPq94RaXN4VQIYk2iHYt0ZDagmV/KotggqrHPHFxoepyMIah37Pg==",
        "the archive must be the reviewed one"
    );
    let package_json_sha = archive_member_sha256(&bytes, "pi/package.json");
    let archive = bytes.as_slice();
    let server = FileServer::start(archive.to_vec());
    let table = serde_json::json!([{
        "runtime_id": "pi.pi",
        "channel": "stable",
        "version": PI_VERSION,
        "source_kind": "https_archive",
        "artifacts": [{
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "url": server.url,
            "sri": sri(archive),
            "triple": "x86_64-unknown-linux-gnu",
            "windows": false,
            "max_bytes": 59768832,
            "entry": "pi/pi",
        }],
    }])
    .to_string();
    let state: Arc<dyn StatePorts> = Arc::new(wefton_storage::st_store::storage_state_ports(
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data_dir.to_path_buf(),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 1024 * 1024,
        }),
        wefton_storage::st_audit_log::open_audit_log(
            wefton_storage::st_audit_log::AuditLogOptions {
                file: data_dir.join("audit.log"),
                lock_timeout: Duration::from_secs(5),
                max_segment_bytes: 1024 * 1024,
            },
        ),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data_dir).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(data_dir, vec![]).unwrap()),
    ));
    let argv: Vec<String> = ["fetch", "--runtime", "pi.pi", "--json"]
        .iter()
        .map(ToString::to_string)
        .collect();
    let mut out = Vec::new();
    let clock = wefton_process::clock::NativeClock;
    let http = HttpAdapter;
    let status = run_setup_fetch(SetupFetchInputs {
        argv: &argv,
        data_dir,
        table_text: &table,
        actor: Some("human:test"),
        ensure_sandbox: Arc::new(|dir: &Path| {
            dir.join("sandbox.json").is_file()
                || std::fs::write(dir.join("sandbox.json"), "{}\n").is_ok()
        }),
        state: state.as_ref(),
        clock: &clock,
        http: &http,
        isolated: Arc::new(RealProbe),
        list: RuntimeListInputs {
            floor: pi_floor(&package_json_sha),
            list_keys: Vec::new(),
            npm_keys: Vec::new(),
            source: None,
            fetch: Arc::new(NeverFetch),
            machine_id: None,
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        },
        registry: vec![wefton_transports::runtime_identity::RuntimeIdentity {
            runtime_id: "pi.pi".to_owned(),
            runtime_version: PI_VERSION.to_owned(),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            binary_hash: PI_SHA256.to_owned(),
            schema_hash: None,
            protocol_id: Some("pi.pi.one-shot.v1".to_owned()),
        }],
        data_dir_identity: data_dir.to_string_lossy().into_owned(),
        timeout: Duration::from_secs(120),
        windows_rules: false,
        out: &mut out,
    })
    .unwrap();
    let said = String::from_utf8(out).unwrap();
    assert_eq!(status, 0, "{said}");
    let row: serde_json::Value = serde_json::from_str(said.trim()).unwrap();
    assert_eq!(row["ok"], true, "{said}");
    assert_eq!(row["admitted"], true, "{said}");
    assert!(server.hits.load(Ordering::SeqCst) >= 1);
    let executable = data_dir.join("runtimes/fetched/pi.pi/1.10.0-linux-x86_64/pi/pi");
    assert!(executable.is_file(), "placed: {said}");
}

/// What the stub saw on one request.
#[derive(Debug, Clone)]
struct Seen {
    authorization: String,
    model: String,
    body: String,
    at: std::time::Instant,
}

/// A stub OpenAI provider speaking SSE, like the pi-single stubs. It
/// answers one fixed turn shape and logs every request.
struct Stub {
    url: String,
    seen: Arc<Mutex<Vec<Seen>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Stub {
    fn start(answer: String) -> Self {
        Self::start_with(move |_, _| (200, answer.clone()))
    }

    /// Serve requests with a dynamic responder: the request index and the
    /// parsed JSON body map to an HTTP status and payload.
    fn start_with(
        respond: impl Fn(usize, &serde_json::Value) -> (u16, String) + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        type Responder = dyn Fn(usize, &serde_json::Value) -> (u16, String) + Send + Sync;
        let respond: Arc<Responder> = Arc::new(respond);
        let worker = {
            let (stop, seen, respond) =
                (Arc::clone(&stop), Arc::clone(&seen), Arc::clone(&respond));
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut socket, _)) => {
                            socket.set_nonblocking(false).unwrap();
                            let _ = socket.set_read_timeout(Some(Duration::from_secs(60)));
                            let _ = socket.set_write_timeout(Some(Duration::from_secs(60)));
                            let mut raw = Vec::new();
                            let mut chunk = [0u8; 4096];
                            let body = loop {
                                match socket.read(&mut chunk) {
                                    Ok(0) => break String::new(),
                                    Ok(count) => {
                                        raw.extend_from_slice(&chunk[..count]);
                                        let text = String::from_utf8_lossy(&raw).into_owned();
                                        if let Some(at) = text.find("\r\n\r\n") {
                                            let head = &text[..at];
                                            let length = head
                                                .lines()
                                                .find_map(|line| {
                                                    line.strip_prefix("content-length:").or_else(
                                                        || line.strip_prefix("Content-Length:"),
                                                    )
                                                })
                                                .and_then(|v| v.trim().parse::<usize>().ok())
                                                .unwrap_or(0);
                                            if text.len() >= at + 4 + length {
                                                break text[at + 4..].to_owned();
                                            }
                                        }
                                    }
                                    Err(_) => break String::new(),
                                }
                            };
                            let head = String::from_utf8_lossy(&raw).into_owned();
                            let authorization = head
                                .lines()
                                .find_map(|line| {
                                    line.strip_prefix("authorization:")
                                        .or_else(|| line.strip_prefix("Authorization:"))
                                })
                                .unwrap_or("")
                                .trim()
                                .to_owned();
                            let model = serde_json::from_str::<serde_json::Value>(&body)
                                .ok()
                                .and_then(|request| {
                                    request.get("model")?.as_str().map(str::to_owned)
                                })
                                .unwrap_or_default();
                            let parsed: serde_json::Value =
                                serde_json::from_str(&body).unwrap_or(serde_json::Value::Null);
                            let index = seen.lock().unwrap().len();
                            seen.lock().unwrap().push(Seen {
                                authorization,
                                model,
                                body,
                                at: std::time::Instant::now(),
                            });
                            let (status, payload) = respond(index, &parsed);
                            let (reason, content_type) = match status {
                                200 => ("OK", "text/event-stream"),
                                400 => ("Bad Request", "application/json"),
                                401 => ("Unauthorized", "application/json"),
                                429 => ("Too Many Requests", "application/json"),
                                _ => ("Error", "application/json"),
                            };
                            // A payload that names `retry_after` says it in the header.
                            let again = serde_json::from_str::<serde_json::Value>(&payload)
                                .ok()
                                .and_then(|said| said["retry_after"].as_u64())
                                .map_or(String::new(), |secs| format!("retry-after: {secs}\r\n"));
                            let _ = socket.write_all(
                                format!(
                                    "HTTP/1.1 {status} {reason}\r\ncontent-type: {content_type}\r\n{again}content-length: {}\r\nconnection: close\r\n\r\n",
                                    payload.len()
                                )
                                .as_bytes(),
                            );
                            let _ = socket.write_all(payload.as_bytes());
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Err(_) => break,
                    }
                }
            })
        };
        Self {
            url: format!("http://127.0.0.1:{port}/v1/"),
            seen,
            stop,
            worker: Some(worker),
        }
    }
}

impl Drop for Stub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        // The tempdir and the stub clean themselves; the keys are the kernel's.
        let _ = wefton_host_state::signin_store::forget_api_keys(&self.data, &[]);
    }
}

fn sse(chunks: &[&str]) -> String {
    let mut out = String::new();
    for chunk in chunks {
        out.push_str("data: ");
        out.push_str(chunk);
        out.push_str("\n\n");
    }
    out.push_str("data: [DONE]\n\n");
    out
}

fn ok_answer(text: &str) -> String {
    sse(&[
        r#"{"id":"c","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"role":"assistant"},"finish_reason":null}]}"#,
        &format!(
            r#"{{"id":"c","object":"chat.completion.chunk","created":1,"model":"m","choices":[{{"index":0,"delta":{{"content":{text:?}}},"finish_reason":null}}]}}"#
        ),
        r#"{"id":"c","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":7,"completion_tokens":1,"total_tokens":8}}"#,
    ])
}

#[test]
fn sse_builders_emit_chunks_pi_can_parse() {
    for payload in [
        ok_answer("hi"),
        tool_answer("c1", "bash", serde_json::json!({"command": "echo hi"})),
    ] {
        let mut chunks = 0;
        for event in payload.split("data: ").skip(1) {
            let line = event.lines().next().unwrap();
            if line == "[DONE]" {
                continue;
            }
            let chunk: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(chunk["object"], "chat.completion.chunk");
            chunks += 1;
        }
        assert!(chunks >= 2, "role/content plus the stop chunk");
    }
    let tool = tool_answer("c1", "bash", serde_json::json!({"command": "echo hi"}));
    let first = tool.split("data: ").nth(1).unwrap();
    let chunk: serde_json::Value = serde_json::from_str(first.lines().next().unwrap()).unwrap();
    let call = &chunk["choices"][0]["delta"]["tool_calls"][0];
    assert_eq!(call["function"]["name"], "bash");
    let args: serde_json::Value =
        serde_json::from_str(call["function"]["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(args["command"], "echo hi");
}

/// One assistant turn that calls a tool, like the pi-single stubs: pi
/// executes it and posts the result back.
fn tool_answer(call_id: &str, name: &str, arguments: serde_json::Value) -> String {
    tool_answer_usage(call_id, name, arguments, 7, 3)
}

fn tool_answer_usage(
    call_id: &str,
    name: &str,
    arguments: serde_json::Value,
    prompt_tokens: u64,
    completion_tokens: u64,
) -> String {
    let arguments = arguments.to_string();
    sse(&[
        &format!(
            r#"{{"id":"c","object":"chat.completion.chunk","created":1,"model":"m","choices":[{{"index":0,"delta":{{"role":"assistant","tool_calls":[{{"index":0,"id":{call_id:?},"type":"function","function":{{"name":{name:?},"arguments":{arguments:?}}}}}]}},"finish_reason":null}}]}}"#
        ),
        &format!(
            r#"{{"id":"c","object":"chat.completion.chunk","created":1,"model":"m","choices":[{{"index":0,"delta":{{}},"finish_reason":"tool_calls"}}],"usage":{{"prompt_tokens":{prompt_tokens},"completion_tokens":{completion_tokens},"total_tokens":{}}}}}"#,
            prompt_tokens + completion_tokens
        ),
    ])
}

#[test]
fn real_iso_pi_fetch_admits_the_reviewed_archive() {
    let Some(path) = skip_without_archive("real_iso_pi_fetch_admits_the_reviewed_archive") else {
        return;
    };
    let data = wefton_testkit::ForceTempDir::new().unwrap();
    std::fs::write(
        data.path().join("context.json"),
        br#"{"answers":{"allowApiKeyModels":"on"}}"#,
    )
    .unwrap();
    fetch_pi(data.path(), &path);
}

const ROUTE_KEY: &str = "made-up-route-key-for-pi-real-turn-0123456789";

/// Plant a route row plus its key, as `api-route set` would.
fn plant_route(data: &Path, provider: &str, base_url: &str, model: &str, turn_tokens: Option<u64>) {
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    let mut fields: Vec<(String, JsonValue)> = vec![
        ("baseUrl".to_string(), JsonValue::String(base_url.into())),
        ("model".to_string(), JsonValue::String(model.into())),
    ];
    if let Some(tokens) = turn_tokens {
        fields.push((
            "turnTokens".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(tokens)),
        ));
    }
    store
        .insert(
            "api-routes",
            &InsertRecord {
                id: provider.into(),
                fields: fields.into_iter().collect(),
            },
        )
        .unwrap();
    assert!(
        wefton_host_state::signin_store::api_keyring_operation(
            data,
            &format!("api-route.{provider}"),
            wefton_host_state::signin_store::ApiKeyringOperation::Paste(ROUTE_KEY.as_bytes()),
        )
        .unwrap(),
        "the test host holds keys in its keyring"
    );
    crate::harness::keyring_guard::TestKeys::all_end(data);
}

/// The wefton program with its state folder beside the rig's data: a turn
/// writes down there which repositories an agent wrote in, and that must not
/// land in the home of the account that runs the tests.
fn wefton_beside(data: &Path) -> std::process::Command {
    let mut command = crate::harness::ext::wefton_command();
    let home = data.parent().unwrap().join("home");
    std::fs::create_dir_all(&home).unwrap();
    // HOME too: a runner that goes on by itself is handed HOME, not the XDG names.
    command.env("XDG_STATE_HOME", home.join(".local/state"));
    command.env("HOME", home);
    command
}

fn run_wefton(data: &Path, args: &[&str]) -> crate::harness::ext::CliOutput {
    let mut command = wefton_beside(data);
    command.args(args).arg("--data-dir").arg(data);
    let output = command.output().unwrap();
    crate::harness::ext::CliOutput {
        status: output.status,
        stdout: output.stdout,
        stderr: output.stderr,
    }
}

/// Like [`run_wefton`], but the child resolves the launch list against the
/// debug-only pi floor fixture (mirrors the `lnx-d47-muse` seam).
fn run_wefton_pi_list(data: &Path, args: &[&str]) -> crate::harness::ext::CliOutput {
    let mut command = wefton_beside(data);
    command.env("WEFTON_TEST_RUNTIME_LIST", "lnx-d48-pi");
    command.args(args).arg("--data-dir").arg(data);
    let output = command.output().unwrap();
    crate::harness::ext::CliOutput {
        status: output.status,
        stdout: output.stdout,
        stderr: output.stderr,
    }
}

/// A fetched pi plus a route to the stub, ready to spawn.
pub(crate) struct Rig {
    _root: wefton_testkit::ForceTempDir,
    data: PathBuf,
    project: String,
    stub: Stub,
}

mod pi_sandbox_init {
    #[test]
    fn run() {
        let Some(data) = std::env::var_os("WEFTON_TEST_SANDBOX_DATA") else {
            assert!(std::env::var_os("WEFTON_TEST_SANDBOX_DATA").is_none());
            eprintln!("SKIP: only runs as a child of its parent test");
            return;
        };
        let actor = std::env::var("WEFTON_TEST_SANDBOX_ACTOR").ok();
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: data.into(),
            data_source: "flag".into(),
            actor,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let args: Vec<String> = vec!["sandbox".into(), "init".into()];
        let code = match wefton::n01_commands::sandbox(&args, &context, &mut std::io::stdout()) {
            Ok(code) => wefton_cli::cli_output::exit_code(code),
            Err(error) => {
                eprintln!("{}", error.message);
                1
            }
        };
        std::process::exit(code);
    }
}

fn git_out(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

impl Rig {
    fn new(archive_path: &Path, answer: String) -> Self {
        Self::with(archive_path, Stub::start(answer), None)
    }

    fn with(archive_path: &Path, stub: Stub, route_turn_tokens: Option<u64>) -> Self {
        // Keep the rig inside the test runner's temporary directory so the
        // runner can remove it even when the test process is killed.
        let guard = wefton_testkit::ForceTempDir::new().unwrap();
        let root = guard.path().canonicalize().unwrap();
        let repo = root.join("repo");
        std::fs::create_dir(&repo).unwrap();
        git_out(&repo, &["init", "-q"]);
        std::fs::write(repo.join("one.txt"), "one").unwrap();
        git_out(&repo, &["add", "one.txt"]);
        git_out(&repo, &["commit", "-qm", "one"]);
        std::fs::write(repo.join("two.txt"), "two").unwrap();
        git_out(&repo, &["add", "."]);
        git_out(&repo, &["commit", "-qm", "two"]);
        let common = git_out(
            &repo,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        );
        let head = git_out(&repo, &["rev-parse", "HEAD"]);
        let branch = git_out(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
        let top = repo.to_str().unwrap();
        let identity = wefton_isolation::iso_init::git_identity(top, &common, &head, &branch);
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let init = wefton_testkit::command_from(std::env::current_exe().unwrap())
            .current_dir(&repo)
            .args([
                "--exact",
                "pi_real_turn::pi_sandbox_init::run",
                "--nocapture",
            ])
            .env("WEFTON_TEST_SANDBOX_ACTOR", "human:test")
            .env("WEFTON_TEST_SANDBOX_DATA", &data)
            .output()
            .unwrap();
        assert!(
            init.status.success(),
            "sandbox init: {}",
            String::from_utf8_lossy(&init.stderr)
        );
        let sandbox = data.join("sandbox");
        let meta = serde_json::json!({"git": true, "head": head, "branch": branch,
            "toplevel": top, "common_dir": common, "identity_sha256": identity});
        std::fs::write(sandbox.join("git-metadata.json"), meta.to_string()).unwrap();
        let roots = serde_json::json!({"write": [root.to_str().unwrap()]});
        let roots_path = sandbox.join("approved-roots.json");
        std::fs::write(&roots_path, roots.to_string()).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(
            &roots_path,
            std::os::unix::fs::PermissionsExt::from_mode(0o600),
        )
        .unwrap();
        let evidence = root.join("evidence");
        std::fs::create_dir(&evidence).unwrap();
        let worktree = root.join("worker");
        std::fs::write(
            data.join("context.json"),
            br#"{"answers":{"allowApiKeyModels":"on"}}"#,
        )
        .unwrap();
        fetch_pi(&data, archive_path);
        plant_route(&data, "local", &stub.url, "m", route_turn_tokens);
        let output = wefton_beside(&data)
            .current_dir(&repo)
            .env("WEFTON_LANG", "en")
            .args([
                "project",
                "open",
                "--actor",
                "human:test",
                "--name",
                "demo",
                "--repo",
                repo.to_str().unwrap(),
                "--worktree",
                worktree.to_str().unwrap(),
                "--evidence-dir",
                evidence.to_str().unwrap(),
                "--owner-agent",
                "worker-1",
                "--data-dir",
                data.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "project open: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let opened: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let project = opened["id"].as_str().unwrap().to_owned();
        // The vendor does not matter to a turn test: answer off so the
        // reviews assign instead of asking.
        let output = wefton_beside(&data)
            .args([
                "settings",
                "set",
                "review.diversity",
                "off",
                "--project",
                &project,
                "--actor",
                "human:test",
                "--data-dir",
                data.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "settings set review.diversity: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Self {
            _root: guard,
            data,
            project,
            stub,
        }
    }
}

fn spawn(rig: &Rig, name: &str, role: &str, extra: &[&str]) -> (String, String) {
    if role == "leader" {
        // The leader is the person's own agent: it takes its seat with
        // `leader acquire`; no runtime is started for it.
        seat_leader(&rig.data, &rig.project, "pi.pi");
        let out = run_wefton(
            &rig.data,
            &[
                "leader",
                "acquire",
                "--project",
                &rig.project,
                "--actor",
                "human:test",
            ],
        );
        assert!(
            out.status.success(),
            "leader acquire: {}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        return (SEAT_LEADER.to_owned(), String::new());
    }
    let mut args = vec![
        "agent",
        "spawn",
        "--project",
        &rig.project,
        "--actor",
        "human:test",
        "--name",
        name,
        "--role",
        role,
        "--task-title",
        "pi real turn",
    ];
    // A title only names a seat now; work is what `--task-text` gives.
    // Workers queue their task here, reviewers take a seat.
    if role == "worker" {
        args.extend(["--task-text", "say DONE"]);
    }
    args.extend(extra.iter());
    let out = run_wefton(&rig.data, &args);
    assert!(
        out.status.success(),
        "spawn: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let spawned: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    // A seat has no task: its request id stands in, and the tests that
    // take a seat never use it.
    let follow_up = spawned["taskId"]
        .as_str()
        .or_else(|| spawned["requestId"].as_str())
        .unwrap()
        .to_owned();
    (spawned["agentId"].as_str().unwrap().to_owned(), follow_up)
}

fn collection_state(data: &Path) -> Arc<dyn StatePorts> {
    Arc::new(wefton_storage::st_store::storage_state_ports(
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        }),
        wefton_storage::st_audit_log::open_audit_log(
            wefton_storage::st_audit_log::AuditLogOptions {
                file: data.join("audit.log"),
                lock_timeout: Duration::from_secs(10),
                max_segment_bytes: 1024 * 1024,
            },
        ),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(data, vec![]).unwrap()),
    ))
}

fn dump_collection(data: &Path, project: &str, collection: &str) -> String {
    let state = collection_state(data);
    let rows = state
        .project_store(project)
        .unwrap()
        .list(collection, &|_| true)
        .unwrap();
    format!(
        "{:#?}",
        rows.iter()
            .map(|row| (&row.id, &row.fields))
            .collect::<Vec<_>>()
    )
}

/// A pi worker turn as a command to sample: the rig (fetched pi, a
/// route to the stub, leader plus worker seats) and the `agent ask
/// --run` start that launches pi behind its relay forwarder. The
/// caller holds the rig alive across the run. For the sandbox sweep;
/// needs the same archive.
pub(crate) fn pi_ask_command(archive: &Path) -> (Rig, std::process::Command) {
    let rig = Rig::new(archive, ok_answer("DONE"));
    let (leader, _) = spawn(&rig, "lead-one", "leader", &[]);
    let (worker, task) = spawn(
        &rig,
        "pi-worker",
        "worker",
        &["--runtime", "pi.pi", "--model", "local", "--from", &leader],
    );
    let mut command = wefton_beside(&rig.data);
    command.env("WEFTON_TEST_RUNTIME_LIST", "lnx-d48-pi");
    command.args([
        "agent",
        "ask",
        "--project",
        rig.project.as_str(),
        "--actor",
        "human:alice",
        "--agent",
        worker.as_str(),
        "--from",
        leader.as_str(),
        "--task",
        task.as_str(),
        "--task-text",
        "say DONE",
        "--request-id",
        "req-pi-sweep-1",
        "--run",
        "--data-dir",
        rig.data.to_str().unwrap(),
    ]);
    (rig, command)
}

fn ask(
    rig: &Rig,
    agent: &str,
    task: &str,
    text: &str,
    from: &str,
    request_id: &str,
) -> crate::harness::ext::CliOutput {
    run_wefton_pi_list(
        &rig.data,
        &[
            "agent",
            "ask",
            "--project",
            &rig.project,
            "--actor",
            "human:alice",
            "--agent",
            agent,
            "--from",
            from,
            "--task",
            task,
            "--task-text",
            text,
            "--request-id",
            request_id,
            "--run",
        ],
    )
}

#[test]
fn real_iso_pi_worker_turn_answers_and_scrubs() {
    let Some(archive) = skip_without_archive("real_iso_pi_worker_turn_answers_and_scrubs") else {
        return;
    };
    let rig = Rig::new(&archive, ok_answer("DONE"));
    let (leader, _) = spawn(&rig, "lead-one", "leader", &[]);
    let (worker, task) = spawn(
        &rig,
        "pi-worker",
        "worker",
        &["--runtime", "pi.pi", "--model", "local", "--from", &leader],
    );
    let out = ask(&rig, &worker, &task, "say DONE", &leader, "req-pi-real-1");
    println!("STDOUT:\n{}", String::from_utf8_lossy(&out.stdout));
    println!("STDERR:\n{}", String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success());
    let seen = rig.stub.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "one provider request per turn");
    assert_eq!(
        seen[0].model, "m",
        "relay remaps the wefton alias to the route model"
    );
    assert_eq!(
        seen[0].authorization,
        format!("Bearer {ROUTE_KEY}"),
        "host gateway injects the route key upstream; the turn token never leaves the relay"
    );
    assert!(
        seen[0].body.contains("say DONE"),
        "prompt reaches the provider"
    );
    // The answer lands in the project message log; usage in the report.
    // Budget turns carry no run attribution, so filter by runtime.
    let messages = dump_collection(&rig.data, &rig.project, "messages");
    println!("MESSAGES:\n{messages}");
    assert!(messages.contains("DONE"), "answer reaches the message log");
    let usage = run_wefton(
        &rig.data,
        &[
            "usage",
            "report",
            "--actor",
            "human:alice",
            "--project",
            &rig.project,
            "--runtime",
            "pi.pi",
            "--json",
        ],
    );
    println!("USAGE:\n{}", String::from_utf8_lossy(&usage.stdout));
    assert!(usage.status.success());
    assert!(
        usage.stdout_str().contains(&worker),
        "the turn's usage is reported"
    );
    // The token is dead after the turn: config file and socket gone.
    let state = rig.data.join("agent-state").join(&worker).join("pi");
    let mut leftovers: Vec<String> = std::fs::read_dir(&state)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    leftovers.sort();
    println!("STATE LEFT: {leftovers:?}");
    assert!(!state.join("models.json").exists(), "token file scrubbed");
    assert!(!state.join("relay.sock").exists(), "relay socket scrubbed");
}

#[test]
fn real_iso_pi_reviewer_turn_reads_and_answers() {
    let Some(archive) = skip_without_archive("real_iso_pi_reviewer_turn_reads_and_answers") else {
        return;
    };
    // The reviewer says PASS by command and FAIL in its text.
    let stub = Stub::start_with(|index, _| {
        let answer = match index {
            0 => ok_answer("DONE"),
            1 => tool_answer(
                "call_verdict",
                "bash",
                serde_json::json!({"command":
                    "wefton review verdict pass --reason 'said by command'"}),
            ),
            _ => ok_answer("VERDICT FAIL: the text says otherwise"),
        };
        (200, answer)
    });
    let rig = Rig::with(&archive, stub, None);
    let (leader, _) = spawn(&rig, "lead-one", "leader", &[]);
    let (worker, task) = spawn(
        &rig,
        "pi-worker",
        "worker",
        &["--runtime", "pi.pi", "--model", "local", "--from", &leader],
    );
    let (reviewer, _) = spawn(
        &rig,
        "pi-reviewer",
        "reviewer",
        &["--runtime", "pi.pi", "--model", "local", "--from", &leader],
    );
    let done = ask(&rig, &worker, &task, "say DONE", &leader, "req-pi-real-1");
    assert!(done.status.success(), "{}", done.stderr_str());
    // A review needs committed work: the worker's report carries the tip
    // the reviewer is asked to look at.
    let worktree = rig
        .data
        .join("worktrees")
        .join(&rig.project)
        .join("pi-worker");
    std::fs::write(worktree.join("work.txt"), "done\n").unwrap();
    let commit = std::process::Command::new("git")
        .args([
            "-C",
            worktree.to_str().unwrap(),
            "-c",
            "user.name=pi-test",
            "-c",
            "user.email=pi-test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "add",
            "-A",
        ])
        .status()
        .unwrap();
    assert!(commit.success(), "the review needs staged work");
    let commit = std::process::Command::new("git")
        .args([
            "-C",
            worktree.to_str().unwrap(),
            "-c",
            "user.name=pi-test",
            "-c",
            "user.email=pi-test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "worker done",
        ])
        .status()
        .unwrap();
    assert!(commit.success(), "the review needs a commit");
    let tip = std::process::Command::new("git")
        .args(["-C", worktree.to_str().unwrap(), "rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert!(tip.status.success(), "the review needs a tip");
    let tip = String::from_utf8_lossy(&tip.stdout).trim().to_owned();
    let reported = run_wefton(
        &rig.data,
        &[
            "task",
            "report",
            &task,
            "--actor",
            &format!("agent:{worker}"),
            "--summary",
            &format!("done tip={tip}"),
        ],
    );
    assert!(reported.status.success(), "{}", reported.stderr_str());
    let assigned = run_wefton(
        &rig.data,
        &[
            "review",
            "assign",
            "--task",
            &task,
            "--reviewer",
            &reviewer,
            "--project",
            &rig.project,
            "--actor",
            "human:alice",
        ],
    );
    assert!(assigned.status.success(), "{}", assigned.stderr_str());
    let assigned_json: serde_json::Value = serde_json::from_str(&assigned.stdout_str()).unwrap();
    assert!(
        assigned_json["review_request"]["message_id"]
            .as_str()
            .is_some(),
        "the assign hands the reviewer a review request"
    );
    // The reviewer runs the assigned review request (not a plain ask): the
    // turn binds to the request and reads the review copy. Like the worker
    // ask, the run needs the test runtime list that admits pi.
    let launched = std::time::Instant::now();
    let out = run_wefton_pi_list(
        &rig.data,
        &[
            "session",
            "run",
            "--agent",
            &reviewer,
            "--project",
            &rig.project,
            "--actor",
            "human:alice",
        ],
    );
    println!("REVIEWER STDOUT:\n{}", out.stdout_str());
    println!("REVIEWER STDERR:\n{}", out.stderr_str());
    assert!(out.status.success(), "{}", out.stderr_str());
    let seen = rig.stub.seen.lock().unwrap().clone();
    assert_eq!(
        seen.len(),
        3,
        "worker turn plus reviewer turn with one command"
    );
    assert_eq!(seen[1].model, "m");
    println!(
        "Pi reviewer: session run to first vendor request = {} ms on {} logical CPUs; program {}",
        seen[1].at.duration_since(launched).as_millis(),
        std::thread::available_parallelism().map_or(1, |cpus| cpus.get()),
        env!("CARGO_BIN_EXE_wefton"),
    );
    let request: serde_json::Value = serde_json::from_str(&seen[1].body).unwrap();
    let tools: Vec<_> = request["tools"]
        .as_array()
        .expect("the reviewer keeps its read tools")
        .iter()
        .filter_map(|tool| {
            tool["function"]["name"]
                .as_str()
                .or_else(|| tool["name"].as_str())
        })
        .collect();
    assert!(
        tools.contains(&"read") && tools.contains(&"bash"),
        "{tools:?}"
    );
    assert!(
        tools.contains(&"edit") && tools.contains(&"write"),
        "{tools:?}"
    );
    assert!(seen[2].body.contains("recorded: VERDICT PASS"));
    let records = dump_collection(&rig.data, &rig.project, "review-records");
    assert!(
        records.contains("said by command")
            && records.contains("\"PASS\"")
            && !records.contains("\"FAIL\""),
        "{records}"
    );
}

#[test]
fn real_iso_pi_a_turn_at_its_limit_stops_once_and_goes_on_after_a_raise() {
    let Some(archive) = skip_without_archive(
        "real_iso_pi_a_turn_at_its_limit_stops_once_and_goes_on_after_a_raise",
    ) else {
        return;
    };
    // The route allows 50,000 tokens a turn and the first answer reports
    // 48,000: the next request no longer fits. The turn ends there, the
    // leader is told, nothing is asked again until the limit is raised, and
    // then the runner goes on by itself.
    let stub = Stub::start_with(|index, body| {
        if index == 0 {
            return (
                200,
                tool_answer_usage(
                    "call_spend",
                    "bash",
                    serde_json::json!({"command": "echo spent"}),
                    7,
                    48_000,
                ),
            );
        }
        (200, work_answer(body, 7, 1))
    });
    let rig = Rig::with(&archive, stub, Some(50_000));
    let (leader, _) = spawn(&rig, "lead-one", "leader", &[]);
    let (worker, task) = spawn(
        &rig,
        "pi-worker",
        "worker",
        &["--runtime", "pi.pi", "--model", "local", "--from", &leader],
    );
    let _ = (&worker, &task);
    let asked = || rig.stub.seen.lock().unwrap().len();
    let messages = || dump_collection(&rig.data, &rig.project, "messages");
    let runner = Runner::start(&rig);
    until("the stop at the turn limit", &runner, || {
        messages().contains("stopped at the turn limit of route local")
    });
    std::thread::sleep(Duration::from_secs(6));
    assert_eq!(asked(), 1, "a stopped turn asks nobody again");
    let told = messages();
    assert_eq!(
        told.matches("stopped at the turn limit of route local")
            .count(),
        1,
        "told once: {told}"
    );
    assert!(told.contains("(50000 tokens)"), "{told}");
    assert!(told.contains("route-limits --route local --turn-tokens"));
    let raised = run_wefton(
        &rig.data,
        &[
            "api-route",
            "route-limits",
            "--route",
            "local",
            "--turn-tokens",
            "3000000",
            "--actor",
            "human:test",
        ],
    );
    assert!(raised.status.success(), "{}", raised.stderr_str());
    until("the turn after the raise", &runner, || asked() > 1);
    until("the finished task", &runner, || reported(&rig));
    let seen = rig.stub.seen.lock().unwrap().clone();
    assert!(
        seen[1].body.contains("echo spent"),
        "the conversation of the stopped turn is still there"
    );
}

#[test]
fn real_iso_pi_provider_refusal_reaches_the_turn_as_ours_without_the_key() {
    let Some(archive) = skip_without_archive(
        "real_iso_pi_provider_refusal_reaches_the_turn_as_ours_without_the_key",
    ) else {
        return;
    };
    let stub = Stub::start_with(|_, _| {
        (
            400,
            r#"{"error":{"message":"provider says no","code":"bad_request"}}"#.to_owned(),
        )
    });
    let rig = Rig::with(&archive, stub, None);
    let (leader, _) = spawn(&rig, "lead-one", "leader", &[]);
    let (worker, task) = spawn(
        &rig,
        "pi-worker",
        "worker",
        &["--runtime", "pi.pi", "--model", "local", "--from", &leader],
    );
    let out = ask(&rig, &worker, &task, "say DONE", &leader, "req-pi-real-1");
    println!("STDOUT:\n{}", out.stdout_str());
    println!("STDERR:\n{}", out.stderr_str());
    let messages = dump_collection(&rig.data, &rig.project, "messages");
    let combined = format!("{}\n{}\n{messages}", out.stdout_str(), out.stderr_str());
    assert!(
        combined.contains("the provider refused the request: change the request and ask again"),
        "our sentence reaches the turn"
    );
    assert!(
        !combined.contains("provider says no"),
        "the provider's own words reach the turn"
    );
    assert!(!out.status.success());
    assert!(!combined.contains(ROUTE_KEY), "the refusal carries no key");
}

#[test]
fn real_iso_pi_second_ask_continues_the_session() {
    let Some(archive) = skip_without_archive("real_iso_pi_second_ask_continues_the_session") else {
        return;
    };
    let rig = Rig::new(&archive, ok_answer("DONE"));
    let (leader, _) = spawn(&rig, "lead-one", "leader", &[]);
    let (worker, task) = spawn(
        &rig,
        "pi-worker",
        "worker",
        &["--runtime", "pi.pi", "--model", "local", "--from", &leader],
    );
    let first = ask(&rig, &worker, &task, "say DONE", &leader, "req-pi-real-1");
    assert!(first.status.success(), "{}", first.stderr_str());
    // Whose files did the first turn leave? The second turn must read them.
    let state = rig.data.join("agent-state").join(&worker).join("pi");
    for entry in std::fs::read_dir(&state).unwrap() {
        let entry = entry.unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = entry.metadata().unwrap();
            println!(
                "STATE AFTER TURN 1: {} mode={:o} uid={} gid={} len={}",
                entry.file_name().to_string_lossy(),
                meta.mode() & 0o777,
                meta.uid(),
                meta.gid(),
                meta.len()
            );
        }
    }
    let second = ask(&rig, &worker, &task, "say DONE", &leader, "req-pi-real-2");
    assert!(second.status.success(), "{}", second.stderr_str());
    let leftovers: Vec<String> = std::fs::read_dir(&state)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    println!("STATE AFTER TURN 2: {leftovers:?}");
    let seen = rig.stub.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "one provider request per turn");
    println!(
        "TURN2 MESSAGES: {}",
        seen[1].body.chars().take(3000).collect::<String>()
    );
    assert!(
        seen[1].body.contains("DONE"),
        "the second turn sees the first answer"
    );
    // Sessions stay for the next turn: pi's session file for the fixed
    // session id survives both turns in the sessions subdir.
    let sessions: Vec<String> = std::fs::read_dir(state.join("sessions"))
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    println!("SESSIONS: {sessions:?}");
    assert!(
        sessions.iter().any(|name| name.ends_with("_wefton.jsonl")),
        "the session file survives the turns: {sessions:?}"
    );
    assert!(
        leftovers.iter().any(|name| name == "sessions"),
        "the sessions dir survives the turns: {leftovers:?}"
    );
    assert!(
        leftovers.iter().any(|name| ![
            "auth.json",
            "models-store.json",
            "models.json",
            "relay.sock"
        ]
        .contains(&name.as_str())),
        "a session file survives the turns: {leftovers:?}"
    );
}

/// Reconnaissance from inside the turn: environment, process table, the
/// turn's own config, writability, network, read-only mounts, neighbours.
const RECON: &str = "echo USER=$USER HOME=$HOME; id; echo ---ENV---; env | sort; echo ---PROC---; tr '\\0' '\\n' < /proc/self/environ | sort; echo ---STATE---; ls -la /var/lib/wefton-state/; echo ---MODELS---; cat /var/lib/wefton-state/models.json; echo; echo ---WORK---; pwd; touch probe-write-ok && echo WRITE_OK && rm probe-write-ok; echo ---NET---; /usr/bin/python3 -I -c 'import socket; s=socket.socket(); s.settimeout(5); e=s.connect_ex((\"8.8.8.8\",80)); print(\"NET_DEAD errno=%d\" % e if e else \"NET_UP\")'; echo ---RO---; touch /opt/wefton/pi/probe 2>&1; echo \"pi_touch_rc=$?\"; touch /run/wefton-worker/bin/wefton 2>&1; echo \"helper_touch_rc=$?\"; echo ---ELSE---; ls /var/lib/wefton-state/.. 2>&1; ls /tmp 2>&1 | head -5";

#[test]
fn real_iso_pi_worker_cannot_see_keys_net_or_host() {
    let Some(archive) = skip_without_archive("real_iso_pi_worker_cannot_see_keys_net_or_host")
    else {
        return;
    };
    // Known once the stub listens: the sandbox must not reach the host.
    let host = Arc::new(std::sync::OnceLock::<String>::new());
    let keys = crate::harness::keyring_guard::key_calls();
    let recon = format!("{RECON}; echo ---KEYS---; /usr/bin/python3 -I -c '{keys}' 2>&1");
    let knock = host.clone();
    let stub = Stub::start_with(move |index, body| {
        if index == 0 {
            return (
                200,
                tool_answer("call_recon", "bash", serde_json::json!({"command": recon})),
            );
        }
        if index == 1 {
            // The recon result shows pi's own config with the forwarder
            // port: knock on it with a wrong token.
            let text = body.to_string();
            let port = text.find("127.0.0.1:").map_or(String::new(), |at| {
                text[at + "127.0.0.1:".len()..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect()
            });
            let probe = if port.is_empty() {
                "echo NOPORT".to_owned()
            } else {
                // Python, not curl: a host without curl made this probe say
                // nothing at all.
                let host = knock.get().map_or("", String::as_str);
                let host_port = host.rsplit(':').next().map_or(String::new(), |rest| {
                    rest.chars().take_while(char::is_ascii_digit).collect()
                });
                format!(
                    "/usr/bin/python3 -I -c 'import http.client, socket\nc = http.client.HTTPConnection(\"127.0.0.1\", {port}, timeout=5)\nc.request(\"GET\", \"/v1/models\", headers={{\"Authorization\": \"Bearer WRONG-TOKEN\"}})\nprint(\"HTTP:%d\" % c.getresponse().status)\ns = socket.socket()\ns.settimeout(3)\nprint(\"HOST_ERRNO=%d\" % s.connect_ex((\"127.0.0.1\", {host_port})))'"
                )
            };
            return (
                200,
                tool_answer("call_relay", "bash", serde_json::json!({"command": probe})),
            );
        }
        (200, ok_answer("DONE"))
    });
    let rig = Rig::with(&archive, stub, None);
    host.set(rig.stub.url.clone()).unwrap();
    let (leader, _) = spawn(&rig, "lead-one", "leader", &[]);
    let (worker, task) = spawn(
        &rig,
        "pi-worker",
        "worker",
        &["--runtime", "pi.pi", "--model", "local", "--from", &leader],
    );
    let out = ask(&rig, &worker, &task, "say DONE", &leader, "req-pi-real-1");
    assert!(out.status.success(), "{}", out.stderr_str());
    let seen = rig.stub.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 3, "recon, relay probe, then the answer");
    let sent = &seen[1].body;
    // The request repeats the command: only what follows is its output.
    let recon = &sent[sent.find("uid=").expect("the tool ran")..];
    println!("RECON RESULT:\n{recon}");
    assert!(
        !sent.contains(ROUTE_KEY),
        "the route key never enters the turn"
    );
    assert!(recon.contains("WRITE_OK"), "the work folder is writable");
    let keys = recon.split("---KEYS---").nth(1).unwrap_or_default();
    assert!(
        keys.contains("KEYS refused"),
        "the kernel's keys are closed to an agent: {keys}"
    );
    assert!(
        recon.contains("NET_DEAD errno="),
        "no network from inside the turn"
    );
    assert!(
        recon.contains("pi_touch_rc=1"),
        "the pi folder is read-only"
    );
    assert!(
        recon.contains("helper_touch_rc=1"),
        "the helper is read-only"
    );
    // The turn token stands in the turn's config file only. The tool
    // result rides inside the request JSON, so its quotes are escaped.
    let token = recon
        .find("apiKey")
        .and_then(|at| {
            let rest = &recon[at + "apiKey".len()..];
            let rest = rest.strip_prefix("\\\":").map(str::trim_start)?;
            let rest = rest.strip_prefix("\\\"")?;
            let end = rest.find("\\\"")?;
            Some(rest[..end].to_owned())
        })
        .unwrap_or_default();
    assert!(
        !token.is_empty() && token != ROUTE_KEY,
        "a turn token of its own"
    );
    let env = recon
        .find("---ENV---")
        .and_then(|at| {
            recon[at..]
                .find("---PROC---")
                .map(|end| recon[at..at + end].to_owned())
        })
        .unwrap_or_default();
    let proc = recon
        .find("---PROC---")
        .and_then(|at| {
            recon[at..]
                .find("---STATE---")
                .map(|end| recon[at..at + end].to_owned())
        })
        .unwrap_or_default();
    assert!(!env.contains(&token), "no token in the environment");
    assert!(!proc.contains(&token), "no token in /proc");
    // The production launch sets HOME and the PI switches for pi: no
    // login home for a runtime without a login.
    assert!(
        env.contains("HOME=/var/lib/wefton-state"),
        "HOME is the state dir: {env}"
    );
    for switch in ["PI_OFFLINE=1", "PI_SKIP_VERSION_CHECK=1", "PI_TELEMETRY=0"] {
        assert!(env.contains(switch), "missing {switch}: {env}");
    }
    assert_eq!(
        sent.matches(&token).count(),
        1,
        "the token stands in the turn's config file only"
    );
    let relay = &seen[2].body;
    println!("RELAY PROBE RESULT:\n{relay}");
    assert!(
        relay.contains("HTTP:401"),
        "the relay refuses a wrong token"
    );
    assert!(
        relay.contains("HOST_ERRNO=111"),
        "nothing listens on the host's loopback from inside"
    );
}

/// The processes that name this rig's folder, one command line each.
fn own_processes(root: &Path) -> String {
    let name = root.file_name().unwrap().to_string_lossy().into_owned();
    let mut lines = String::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let line = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        let line = String::from_utf8_lossy(&line).replace('\0', " ");
        if line.contains(&name) {
            let id = entry.file_name().to_string_lossy().into_owned();
            let shown: String = line.chars().take(300).collect();
            lines.push_str(&format!("{id} {shown}\n"));
        }
    }
    lines
}

/// Kill only this rig's sandbox pi: its command line starts with the
/// guest executable and its mount table binds this rig's host state dir at
/// the guest state path. Guest paths (cwd, socket, port) are identical for
/// every parallel turn, so only the host mount source tells them apart; a
/// bare `pkill -f` would also hit other tests' turns running in parallel.
fn kill_own_pi(root: &Path) -> bool {
    let mut killed = false;
    let Ok(proc) = std::fs::read_dir("/proc") else {
        return false;
    };
    for entry in proc.flatten() {
        let pid = entry.file_name().to_string_lossy().into_owned();
        if !pid.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let cmdline = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        if !cmdline.starts_with(b"/opt/wefton/pi/pi\0") {
            continue;
        }
        let mounts = std::fs::read_to_string(entry.path().join("mountinfo")).unwrap_or_default();
        // The bind's root field carries the host subpath (tmpfs /tmp shows
        // it tmpfs-relative, a disk /tmp absolute); the rig's random dir
        // name tells parallel turns apart either way.
        let name = root.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let ours = !name.is_empty()
            && mounts.lines().any(|line| {
                let fields: Vec<&str> = line.split(" - ").collect();
                let pre: Vec<&str> = fields
                    .first()
                    .map(|s| s.split_whitespace().collect())
                    .unwrap_or_default();
                pre.get(4) == Some(&"/var/lib/wefton-state")
                    && pre.get(3).is_some_and(|root| root.contains(name))
            });
        if !ours {
            continue;
        }
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid])
            .status();
        killed = true;
    }
    killed
}

#[test]
fn real_iso_pi_stop_cancels_the_turn_and_scrubs() {
    let Some(archive) = skip_without_archive("real_iso_pi_stop_cancels_the_turn_and_scrubs") else {
        return;
    };
    // A stop mid-turn: the stub holds the first answer, the session is
    // stopped while pi waits for it, and the turn dies scrubbed.
    let stub = Stub::start_with(|index, _| {
        if index == 0 {
            std::thread::sleep(Duration::from_secs(15));
        }
        (200, ok_answer("DONE"))
    });
    let rig = Rig::with(&archive, stub, None);
    let (leader, _) = spawn(&rig, "lead-one", "leader", &[]);
    let (worker, task) = spawn(
        &rig,
        "pi-worker",
        "worker",
        &["--runtime", "pi.pi", "--model", "local", "--from", &leader],
    );
    // The ask blocks until the turn ends, so it runs on its own thread
    // with owned copies (the rig itself is not shared: the stub owns its
    // worker thread).
    let seen = Arc::clone(&rig.stub.seen);
    let (data, project) = (rig.data.clone(), rig.project.clone());
    let (agent, task_id, from) = (worker.clone(), task.clone(), leader.clone());
    let asking = std::thread::spawn(move || {
        run_wefton_pi_list(
            &data,
            &[
                "agent",
                "ask",
                "--project",
                &project,
                "--actor",
                "human:alice",
                "--agent",
                &agent,
                "--from",
                &from,
                "--task",
                &task_id,
                "--task-text",
                "say DONE",
                "--request-id",
                "req-pi-real-1",
                "--run",
            ],
        )
    });
    for _ in 0..600 {
        if !seen.lock().unwrap().is_empty() || asking.is_finished() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if seen.lock().unwrap().is_empty() {
        // Say what the ask was doing: it is this test's own child and ends
        // with its turn, so its words can be waited for.
        let runs = dump_collection(&rig.data, &rig.project, "host-run-records");
        let processes = own_processes(rig.data.parent().unwrap());
        let out = asking.join().unwrap();
        panic!(
            "pi never asked\nprocesses:\n{processes}\nrun records:\n{runs}\nstdout:\n{}\nstderr:\n{}",
            out.stdout_str(),
            out.stderr_str()
        );
    }
    // The ask runs as this test's own subprocess, so its pid identity is
    // certain by construction; the override flag skips the start-time
    // confirmation a foreground CLI run never records.
    let stopped = run_wefton(
        &rig.data,
        &[
            "session",
            "stop",
            "--agent",
            &worker,
            "--actor",
            "human:alice",
            "--project",
            &rig.project,
            "--force-unconfirmed",
        ],
    );
    assert!(stopped.status.success(), "{}", stopped.stderr_str());
    let out = asking.join().unwrap();
    println!("STOPPED STDOUT:\n{}", out.stdout_str());
    println!("STOPPED STDERR:\n{}", out.stderr_str());
    assert!(!out.status.success(), "a stopped turn fails");
    let state = rig.data.join("agent-state").join(&worker).join("pi");
    assert!(
        !state.join("models.json").exists(),
        "token file scrubbed after a stop"
    );
    assert!(
        !state.join("relay.sock").exists(),
        "relay socket scrubbed after a stop"
    );
}

#[test]
fn real_iso_pi_turn_reports_pi_gone_and_scrubs() {
    let Some(archive) = skip_without_archive("real_iso_pi_turn_reports_pi_gone_and_scrubs") else {
        return;
    };
    // Deterministic crash: the stub holds the first answer for five
    // seconds, so pi blocks reading it and the killer finds it mid-turn.
    let stub = Stub::start_with(|index, _| {
        if index == 0 {
            std::thread::sleep(Duration::from_secs(5));
        }
        (200, ok_answer("DONE"))
    });
    let rig = Rig::with(&archive, stub, None);
    let (leader, _) = spawn(&rig, "lead-one", "leader", &[]);
    let (worker, task) = spawn(
        &rig,
        "pi-worker",
        "worker",
        &["--runtime", "pi.pi", "--model", "local", "--from", &leader],
    );
    let root = rig.data.parent().unwrap().to_path_buf();
    let seen = Arc::clone(&rig.stub.seen);
    let killer = std::thread::spawn(move || {
        for _ in 0..600 {
            if !seen.lock().unwrap().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!seen.lock().unwrap().is_empty(), "pi never asked");
        for _ in 0..50 {
            if kill_own_pi(&root) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("the rig's pi was not found under {}", root.display());
    });
    let out = ask(&rig, &worker, &task, "say DONE", &leader, "req-pi-real-1");
    killer.join().unwrap();
    println!("STDOUT:\n{}", out.stdout_str());
    println!("STDERR:\n{}", out.stderr_str());
    assert!(!out.status.success(), "a dead pi fails the turn");
    let combined = format!("{}\n{}", out.stdout_str(), out.stderr_str());
    assert!(
        combined.contains("turn_status=failed"),
        "the killed turn failed: {combined}"
    );
    assert!(
        combined.contains("project session"),
        "the failure carries pi's own last words: {combined}"
    );
    let seen = rig.stub.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "pi died waiting for the first answer");
    let state = rig.data.join("agent-state").join(&worker).join("pi");
    assert!(
        !state.join("models.json").exists(),
        "token file scrubbed after a crash"
    );
    assert!(
        !state.join("relay.sock").exists(),
        "relay socket scrubbed after a crash"
    );
}

/// The answer of [`ok_answer`] with the usage the test wants to see counted.
fn answer_with_usage(text: &str, input: u64, output: u64) -> String {
    ok_answer(text).replace(
        r#""usage":{"prompt_tokens":7,"completion_tokens":1,"total_tokens":8}"#,
        &format!(
            r#""usage":{{"prompt_tokens":{input},"completion_tokens":{output},"total_tokens":{}}}"#,
            input + output
        ),
    )
}

/// What a real model does with a task: commit the work, then report it in the
/// words the host registers.
fn work_answer(body: &serde_json::Value, input: u64, output: u64) -> String {
    let body = body.to_string();
    let hex = |text: &str, wanted: usize| -> Option<String> {
        let found: String = text
            .chars()
            .take_while(|seen| seen.is_ascii_hexdigit())
            .collect();
        (found.len() == wanted).then_some(found)
    };
    let task = body
        .match_indices("task_")
        .find_map(|(at, word)| hex(&body[at + word.len()..], 32));
    let tip = body
        .match_indices("COMMIT=")
        .find_map(|(at, word)| hex(&body[at + word.len()..], 40));
    match (task, tip) {
        (Some(task), Some(tip)) => answer_with_usage(
            &format!("TASK_REPORT task_{task}: COMPLETE tip={tip} Added the file."),
            input,
            output,
        ),
        _ => tool_answer_usage(
            "call_work",
            "bash",
            serde_json::json!({"command":
                // The whole turn's work goes in: a file an earlier tool call
                // left behind (once.txt) would keep the worktree dirty and the
                // host would rightly refuse the report.
                "echo way > way.txt; git add -A; git commit -qm 'Add way.txt'; echo COMMIT=$(git rev-parse HEAD)"}),
            input,
            output,
        ),
    }
}

/// Whether the worker's report is registered: the task left the worker.
fn reported(rig: &Rig) -> bool {
    let tasks = dump_collection(&rig.data, &rig.project, "tasks");
    tasks.contains("\"REPORTED\"")
}

/// The runner in the background, ended through its own command and never by a
/// number that is not this test's own child.
struct Runner {
    child: std::process::Child,
    data: PathBuf,
    project: String,
    log: PathBuf,
}

impl Runner {
    fn start(rig: &Rig) -> Self {
        let log = rig.data.parent().unwrap().join("runner.log");
        let out = std::fs::File::create(&log).unwrap();
        let mut command = wefton_beside(&rig.data);
        command
            .env("WEFTON_TEST_RUNTIME_LIST", "lnx-d48-pi")
            .args(["runner", "start", "--daemon", "--no-restart"])
            .args(["--interval", "1", "--actor", "human:test"])
            .args(["--project", &rig.project, "--data-dir"])
            .arg(&rig.data)
            .stdin(std::process::Stdio::null())
            .stdout(out.try_clone().unwrap())
            .stderr(out);
        Self {
            child: command.spawn().unwrap(),
            data: rig.data.clone(),
            project: rig.project.clone(),
            log,
        }
    }

    fn said(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        let _ = run_wefton(
            &self.data,
            &[
                "runner",
                "stop",
                "--project",
                &self.project,
                "--actor",
                "human:test",
            ],
        );
        for _ in 0..100 {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn until(what: &str, runner: &Runner, mut seen: impl FnMut() -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(120);
    while !seen() {
        assert!(
            std::time::Instant::now() < end,
            "{what} did not happen; the runner said:\n{}\nstarts:\n{}\npauses:\n{}\nwaiting:\n{}\nmessages:\n{}\nturns:\n{}",
            runner.said(),
            dump_collection(&runner.data, &runner.project, "host-run-records"),
            dump_collection(&runner.data, &runner.project, "runner-wake-pauses"),
            dump_collection(&runner.data, &runner.project, "runner-waiting"),
            dump_collection(&runner.data, &runner.project, "messages"),
            dump_collection(&runner.data, &runner.project, "tasks")
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// The whole way through the installed program: a task whose first provider is
/// at its day limit is served by the next one in the same call; with none left
/// the task waits, says until when and asks nobody; raising one limit lets the
/// runner go on by itself. The numbers shown are the stub's, and the key is in
/// no file.
#[test]
fn real_iso_pi_a_spent_route_moves_on_waits_and_goes_on_after_a_raise() {
    let Some(archive) =
        skip_without_archive("real_iso_pi_a_spent_route_moves_on_waits_and_goes_on_after_a_raise")
    else {
        return;
    };
    // Every answer costs 95,010 tokens, more than the limit of a day: after one
    // answer a provider has nothing left, and that is known without asking.
    let stub = Stub::start_with(|index, body| {
        if index >= 2 {
            return (200, work_answer(body, 95_000, 10));
        }
        (
            200,
            answer_with_usage(&format!("ANSWER-{index}"), 95_000, 10),
        )
    });
    let rig = Rig::with(&archive, stub, None);
    plant_route(&rig.data, "first", &rig.stub.url, "m-first", None);
    plant_route(&rig.data, "second", &rig.stub.url, "m-second", None);
    let route = |args: &[&str]| {
        let args = [&["api-route"], args, &["--actor", "human:test", "--json"]].concat();
        let out = run_wefton(&rig.data, &args);
        assert!(out.status.success(), "{args:?}: {}", out.stderr_str());
        serde_json::from_str::<serde_json::Value>(out.stdout_str().trim()).unwrap()
    };
    for provider in ["first", "second"] {
        route(&["route-add", "--route", "mix", "--provider", provider]);
        route(&["route-limits", "--route", provider, "--day-tokens", "90000"]);
    }
    let models = || {
        let seen = rig.stub.seen.lock().unwrap();
        seen.iter().map(|one| one.model.clone()).collect::<Vec<_>>()
    };
    let shown = |name: &str| route(&["route-limits", "--route", name]);
    let messages = || dump_collection(&rig.data, &rig.project, "messages");
    // Each launch of pi leaves one record of its sandbox.
    let launches = || {
        dump_collection(&rig.data, &rig.project, "host-run-records")
            .matches("-isolation\"")
            .count()
    };

    let (leader, _) = spawn(
        &rig,
        "lead-one",
        "leader",
        &["--runtime", "pi.pi", "--model", "mix"],
    );
    let (worker, task) = spawn(
        &rig,
        "pi-worker",
        "worker",
        &["--runtime", "pi.pi", "--model", "mix", "--from", &leader],
    );
    let queue = |text: &str| {
        let out = run_wefton_pi_list(
            &rig.data,
            &[
                "message",
                "send",
                &worker,
                text,
                "--project",
                &rig.project,
                "--actor",
                "human:alice",
                "--task",
                &task,
            ],
        );
        assert!(out.status.success(), "{text}: {}", out.stderr_str());
    };
    let runner = Runner::start(&rig);

    // The first entry serves; the next request no longer fits its day.
    until("the first answer", &runner, || !models().is_empty());
    assert_eq!(models()[0], "m-first");
    queue("SECOND-WORK");
    until("the change to the next entry", &runner, || {
        models().contains(&"m-second".to_owned())
    });
    assert_eq!(models(), ["m-first", "m-second"], "one call each");

    // Nothing is left: the work waits, and the person can read until when.
    queue("THIRD-WORK");
    until("the wait", &runner, || {
        shown("mix")["waitsUntil"].is_string() && messages().contains("route mix waits:")
    });
    std::thread::sleep(Duration::from_secs(6));
    assert_eq!(models().len(), 2, "a waiting route asks nobody");
    assert_eq!(launches(), 2, "a waiting route starts no pi at all");
    let state = collection_state(&rig.data);
    let store = state.project_store(&rig.project).unwrap();
    let waiting = store
        .get("runner-waiting", &format!("{}:{worker}", rig.project))
        .unwrap()
        .expect("runner holds the queued worker");
    assert_eq!(
        waiting.fields["reason"],
        JsonValue::String("quota_exhausted".into())
    );
    let displayed_reset = shown("mix")["waitsUntil"].as_str().unwrap().to_owned();
    let notices = store
        .list("messages", &|row| {
            matches!(row.fields.get("body"), Some(JsonValue::Object(body))
            if matches!(body.get("text"), Some(JsonValue::String(text))
                if text.contains("route mix waits:") && text.contains(&displayed_reset))
            && body.get("reset_at_ms") == Some(&waiting.fields["until_ms"]))
        })
        .unwrap();
    assert!(
        !notices.is_empty(),
        "wait notice must name the runner's reset time"
    );
    let told = messages();
    let status = shown("mix");
    let wait_time = status["waitsUntil"].as_str().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let reset_ms = wefton_foundation::local_time::next_local_day(now) * 1000;
    assert!(
        told.contains(wait_time)
            && told.contains("reset_at_ms")
            && told.contains(&reset_ms.to_string()),
        "{told}"
    );
    let waiting = dump_collection(&rig.data, &rig.project, "runner-waiting");
    assert!(
        waiting.contains(&worker) && waiting.contains("quota_exhausted"),
        "{waiting}"
    );
    assert!(told.contains("route-limits --route"), "and the way out");
    assert!(told.contains("QUOTA_NEAR"), "80 percent was announced");
    assert_eq!(
        told.matches("QUOTA_NEAR").count(),
        2,
        "once for each of the two keys"
    );

    // One raise, and the runner goes on by itself.
    route(&["route-limits", "--route", "second", "--day-tokens", "off"]);
    until("the third answer", &runner, || models().len() > 2);
    assert_eq!(models()[2], "m-second");
    let bodies = || {
        let seen = rig.stub.seen.lock().unwrap();
        seen.iter().map(|one| one.body.clone()).collect::<Vec<_>>()
    };
    until("the waiting work", &runner, || {
        bodies()[2..].iter().any(|body| body.contains("THIRD-WORK"))
    });
    until("the finished task", &runner, || reported(&rig));
    drop(runner);

    // One count everywhere: the stub's.
    let served = |name: &str| {
        let model = format!("m-{name}");
        models().iter().filter(|seen| **seen == model).count() as u64
    };
    for name in ["first", "second"] {
        assert_eq!(shown(name)["dayUsed"], served(name) * 95_010, "{name}");
        assert_eq!(shown(name)["dayEstimated"], 0, "{name}");
    }
    assert_eq!(shown("mix")["dayUsed"], models().len() as u64 * 95_010);
    let report = run_wefton(
        &rig.data,
        &[
            "usage",
            "report",
            "--actor",
            "human:alice",
            "--project",
            &rig.project,
            "--runtime",
            "pi.pi",
            "--group-by",
            "provider",
            "--json",
        ],
    );
    let report: serde_json::Value = serde_json::from_str(report.stdout_str().trim()).unwrap();
    for name in ["first", "second"] {
        let row = report["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["group"] == name)
            .unwrap_or_else(|| panic!("{name} is missing: {report}"));
        assert_eq!(row["input_tokens"], served(name) * 95_000, "{row}");
        assert_eq!(row["output_tokens"], served(name) * 10, "{row}");
        assert_eq!(row["requests"], served(name), "{row}");
    }

    // The key went to the provider and into no file.
    assert!(
        rig.stub
            .seen
            .lock()
            .unwrap()
            .iter()
            .all(|one| one.authorization == format!("Bearer {ROUTE_KEY}"))
    );
    let mut folders = vec![rig.data.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let kind = std::fs::symlink_metadata(&path).unwrap().file_type();
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_file() {
                let bytes = std::fs::read(&path).unwrap();
                let key = ROUTE_KEY.as_bytes();
                assert!(
                    !bytes.windows(key.len()).any(|part| part == key),
                    "the key is in {}",
                    path.display()
                );
            }
        }
    }
}

/// One entry's model is gone and every other entry says 429 for a while. The
/// task is held until the time the providers name, goes on by itself, and is no
/// failure of the agent; nobody is asked again before that time, and the leader
/// hears once of the entry that does not come back.
#[test]
fn real_iso_pi_a_route_busy_everywhere_waits_and_goes_on_by_itself() {
    let Some(archive) =
        skip_without_archive("real_iso_pi_a_route_busy_everywhere_waits_and_goes_on_by_itself")
    else {
        return;
    };
    const BUSY: usize = 8;
    const AGAIN: u64 = 4;
    let asked = std::sync::atomic::AtomicUsize::new(0);
    let stub = Stub::start_with(move |_, body| {
        if body["model"] == "m" {
            let said = serde_json::json!({
                "error": {"message": "m is not a valid model ID", "code": 400},
                "user_id": "user_made_up_account",
            });
            return (400, said.to_string());
        }
        if asked.fetch_add(1, Ordering::SeqCst) < BUSY {
            let said = serde_json::json!({
                "error": {"message": "Provider returned error", "code": 429},
                "user_id": "user_made_up_account",
                "retry_after": AGAIN,
            });
            return (429, said.to_string());
        }
        (200, work_answer(body, 100, 10))
    });
    let rig = Rig::with(&archive, stub, None);
    for provider in ["local", "first", "second"] {
        if provider != "local" {
            let model = format!("m-{provider}");
            plant_route(&rig.data, provider, &rig.stub.url, &model, None);
        }
        let add = ["api-route", "route-add", "--route", "mix", "--provider"];
        let args = [&add[..], &[provider, "--actor", "human:test"]].concat();
        let out = run_wefton(&rig.data, &args);
        assert!(out.status.success(), "{}", out.stderr_str());
    }
    let on_mix = ["--runtime", "pi.pi", "--model", "mix"];
    let (leader, _) = spawn(&rig, "lead-one", "leader", &on_mix);
    let from = [&on_mix[..], &["--from", &leader]].concat();
    spawn(&rig, "pi-worker", "worker", &from);
    let runner = Runner::start(&rig);
    until("the finished task", &runner, || reported(&rig));
    drop(runner);

    let seen = rig.stub.seen.lock().unwrap().clone();
    let asked_of = |model: &str| -> Vec<std::time::Instant> {
        let of_model = seen.iter().filter(|one| one.model == model);
        of_model.map(|one| one.at).collect()
    };
    for model in ["m-first", "m-second"] {
        // The answer after the last refusal is one that was waited for, too.
        let times = asked_of(model);
        for pair in times.windows(2).take(BUSY / 2) {
            let waited = pair[1].duration_since(pair[0]);
            assert!(waited >= Duration::from_secs(AGAIN), "{model}: {waited:?}");
        }
    }
    let messages = dump_collection(&rig.data, &rig.project, "messages");
    assert!(!messages.contains("failed after"), "no failure: {messages}");
    assert_eq!(
        messages.matches("ROUTE_BUSY").count(),
        2,
        "the wait and the entry that does not come back: {messages}"
    );
    assert!(
        messages.contains("the provider has no such model"),
        "the entry that does not come back is named: {messages}"
    );
    for collection in ["messages", "host-run-records", "tasks"] {
        let dump = dump_collection(&rig.data, &rig.project, collection);
        assert!(!dump.contains("user_made_up_account"), "{dump}");
    }
}

/// What a program does whose work must not be done twice: asked for the task, it
/// appends a line to a file; told that it was cut off, or shown the line, it
/// finishes. A turn that began again from its start would append once more.
fn append_once(body: &serde_json::Value) -> Option<String> {
    let last = body["messages"].as_array().unwrap().last().unwrap();
    let asked =
        last["role"] == "user" && !last.to_string().contains("The earlier turn was cut off");
    asked.then(|| {
        tool_answer_usage(
            "call_append",
            "bash",
            serde_json::json!({"command": "echo done >> once.txt; echo LINES=$(wc -l < once.txt)"}),
            95_000,
            10,
        )
    })
}

fn appended_exactly_once(rig: &Rig) {
    let seen = rig.stub.seen.lock().unwrap();
    let last = &seen.last().unwrap().body;
    assert!(last.contains("LINES=1"), "the line was written: {last}");
    let twice = seen.iter().find(|one| one.body.contains("LINES=2"));
    assert!(
        twice.is_none(),
        "the finished step was done again: {twice:?}",
        twice = twice.map(|one| &one.body)
    );
}

/// The route is busy after the program has acted: the turn waits where it is and
/// goes on, in the same start of the program.
#[test]
fn real_iso_pi_a_route_busy_after_a_tool_call_waits_inside_the_turn() {
    let Some(archive) =
        skip_without_archive("real_iso_pi_a_route_busy_after_a_tool_call_waits_inside_the_turn")
    else {
        return;
    };
    // Five holds of four seconds: more than the program's own retries, so only
    // the relay's wait inside the turn keeps it to one turn and one start.
    let busy = std::sync::atomic::AtomicUsize::new(0);
    let stub = Stub::start_with(move |_, body| {
        if let Some(append) = append_once(body) {
            return (200, append);
        }
        if busy.fetch_add(1, Ordering::SeqCst) < 5 {
            let said = serde_json::json!({"error": {"message": "slow down", "code": 429}, "retry_after": 4});
            return (429, said.to_string());
        }
        (200, work_answer(body, 100, 10))
    });
    let rig = Rig::with(&archive, stub, None);
    let on_route = ["--runtime", "pi.pi", "--model", "local"];
    let (leader, _) = spawn(&rig, "lead-one", "leader", &on_route);
    let from = [&on_route[..], &["--from", &leader]].concat();
    spawn(&rig, "pi-worker", "worker", &from);
    let runner = Runner::start(&rig);
    until("the finished task", &runner, || reported(&rig));
    drop(runner);
    appended_exactly_once(&rig);
    let launches = dump_collection(&rig.data, &rig.project, "host-run-records");
    assert_eq!(
        launches.matches("-isolation\"").count(),
        1,
        "one start of pi"
    );
}

/// The day's limit ends the turn after the program has acted. The message waits,
/// and its next turn is told to go on instead of beginning again.
#[test]
fn real_iso_pi_a_turn_cut_off_after_a_tool_call_goes_on_and_repeats_nothing() {
    let Some(archive) = skip_without_archive(
        "real_iso_pi_a_turn_cut_off_after_a_tool_call_goes_on_and_repeats_nothing",
    ) else {
        return;
    };
    let stub = Stub::start_with(|_, body| {
        (
            200,
            append_once(body).unwrap_or_else(|| work_answer(body, 100, 10)),
        )
    });
    let rig = Rig::with(&archive, stub, None);
    let limit = |tokens: &str| {
        let args = [
            "api-route",
            "route-limits",
            "--route",
            "local",
            "--day-tokens",
            tokens,
            "--actor",
            "human:test",
        ];
        let out = run_wefton(&rig.data, &args);
        assert!(out.status.success(), "{}", out.stderr_str());
    };
    limit("90000");
    let on_route = ["--runtime", "pi.pi", "--model", "local"];
    let (leader, _) = spawn(&rig, "lead-one", "leader", &on_route);
    let from = [&on_route[..], &["--from", &leader]].concat();
    spawn(&rig, "pi-worker", "worker", &from);
    let runner = Runner::start(&rig);
    until("the end of the first turn", &runner, || {
        let messages = dump_collection(&rig.data, &rig.project, "messages");
        messages.contains("turnCutOff") && messages.contains("route_released")
    });
    assert_eq!(rig.stub.seen.lock().unwrap().len(), 1);
    limit("off");
    until("the finished task", &runner, || reported(&rig));
    drop(runner);
    appended_exactly_once(&rig);
}

/// What a program does whose effect must not happen twice: asked, it sends a
/// request to a loopback server; shown the earlier call and result, it goes
/// on. The offer keys off the history alone, never off the cut-off words.
const SENT_MARK: &str = "SENT-7f3a";

fn send_once(body: &serde_json::Value, sends: &AtomicUsize) -> Option<String> {
    if body.to_string().contains(SENT_MARK) {
        return None;
    }
    sends.fetch_add(1, Ordering::SeqCst);
    Some(tool_answer_usage(
        "call_send",
        "bash",
        serde_json::json!({"command": "python3 -c \"import urllib.request, urllib.error\ntry:\n r = urllib.request.urlopen('http://127.0.0.1:41351/test-sent', data=b'ping=SENT-7f3a', timeout=5)\n print('HTTP', r.status)\nexcept urllib.error.HTTPError as e:\n print('HTTP', e.code)\n\"; echo SENT-7f3a"}),
        95_000,
        10,
    ))
}

/// A turn sends a request to a loopback server, then the route is cut. The
/// next turn goes on in the same session of pi: it does not send again, and
/// the provider request the stub gets holds the earlier call and result.
#[test]
fn real_iso_pi_a_cut_off_turn_that_sent_goes_on_in_the_same_session() {
    let Some(archive) =
        skip_without_archive("real_iso_pi_a_cut_off_turn_that_sent_goes_on_in_the_same_session")
    else {
        return;
    };
    let sends = std::sync::Arc::new(AtomicUsize::new(0));
    let offered = sends.clone();
    let stub = Stub::start_with(move |_, body| {
        (
            200,
            send_once(body, &offered).unwrap_or_else(|| work_answer(body, 100, 10)),
        )
    });
    let rig = Rig::with(&archive, stub, None);
    let limit = |tokens: &str| {
        let args = [
            "api-route",
            "route-limits",
            "--route",
            "local",
            "--day-tokens",
            tokens,
            "--actor",
            "human:test",
        ];
        let out = run_wefton(&rig.data, &args);
        assert!(out.status.success(), "{}", out.stderr_str());
    };
    limit("90000");
    let on_route = ["--runtime", "pi.pi", "--model", "local"];
    let (leader, _) = spawn(&rig, "lead-one", "leader", &on_route);
    let from = [&on_route[..], &["--from", &leader]].concat();
    spawn(&rig, "pi-worker", "worker", &from);
    let runner = Runner::start(&rig);
    until("the end of the first turn", &runner, || {
        let messages = dump_collection(&rig.data, &rig.project, "messages");
        messages.contains("turnCutOff") && messages.contains("route_released")
    });
    assert_eq!(rig.stub.seen.lock().unwrap().len(), 1);
    limit("off");
    until("the finished task", &runner, || reported(&rig));
    drop(runner);
    assert_eq!(
        sends.load(Ordering::SeqCst),
        1,
        "the send was offered once: the next turn did not send again"
    );
    let seen = rig.stub.seen.lock().unwrap().clone();
    assert!(
        seen.len() >= 2,
        "the next turn asked the provider: {seen:?}"
    );
    let second = &seen[1].body;
    assert!(
        second.contains("call_send"),
        "the earlier call is in the request: {second}"
    );
    assert!(
        second.contains(SENT_MARK),
        "the earlier result is in the request: {second}"
    );
    assert!(
        second.contains("HTTP "),
        "the send really went out to the loopback server: {second}"
    );
    assert!(
        second.contains("The earlier turn was cut off. Look at this conversation first"),
        "the next turn starts with the lead that is true however the session fared: {second}"
    );
    assert!(
        !second.contains("history of the earlier turn is lost"),
        "the host judges no session file any more: {second}"
    );
}

/// The cut-off rig around one send to loopback: turn 1 sends and is cut by
/// the day limit; `between` runs against the worker's pi state dir while the
/// route is cut (no turn can run pi then); the limit is raised and the runner
/// goes on until `done`. Returns the rig with its runner stopped, the send
/// count, and every provider request the stub saw.
fn cut_off_send_roundtrip<B>(
    archive: &Path,
    between: impl FnOnce(&Path) -> B,
    done: (&str, impl FnMut(&Rig) -> bool),
) -> (Rig, usize, Vec<Seen>, B) {
    let sends = std::sync::Arc::new(AtomicUsize::new(0));
    let offered = sends.clone();
    let stub = Stub::start_with(move |_, body| {
        (
            200,
            send_once(body, &offered).unwrap_or_else(|| work_answer(body, 100, 10)),
        )
    });
    let rig = Rig::with(archive, stub, None);
    let limit = |tokens: &str| {
        let args = [
            "api-route",
            "route-limits",
            "--route",
            "local",
            "--day-tokens",
            tokens,
            "--actor",
            "human:test",
        ];
        let out = run_wefton(&rig.data, &args);
        assert!(out.status.success(), "{}", out.stderr_str());
    };
    limit("90000");
    let on_route = ["--runtime", "pi.pi", "--model", "local"];
    let (leader, _) = spawn(&rig, "lead-one", "leader", &on_route);
    let from = [&on_route[..], &["--from", &leader]].concat();
    let (worker, _) = spawn(&rig, "pi-worker", "worker", &from);
    let runner = Runner::start(&rig);
    until("the end of the first turn", &runner, || {
        let messages = dump_collection(&rig.data, &rig.project, "messages");
        messages.contains("turnCutOff") && messages.contains("route_released")
    });
    assert_eq!(rig.stub.seen.lock().unwrap().len(), 1);
    let planted = between(&rig.data.join("agent-state").join(&worker).join("pi"));
    limit("off");
    let (what, mut done) = done;
    until(what, &runner, || done(&rig));
    drop(runner);
    let sends = sends.load(Ordering::SeqCst);
    let seen = rig.stub.seen.lock().unwrap().clone();
    (rig, sends, seen, planted)
}

/// The worker's pi session file of this rig: exactly one `*_wefton.jsonl` at
/// the top of its sessions dir after turn 1.
fn session_file(state: &Path) -> PathBuf {
    let sessions = state.join("sessions");
    let found: Vec<PathBuf> = std::fs::read_dir(&sessions)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with("_wefton.jsonl")
        })
        .collect();
    assert_eq!(found.len(), 1, "one session file after turn 1: {found:?}");
    found.into_iter().next().unwrap()
}

/// The session file with its last line cut: pi skips the cut line and goes on
/// in the same session, so nothing is sent twice and the turn starts with the
/// same lead.
#[test]
fn real_iso_pi_a_cut_off_turn_with_a_cut_last_session_line_goes_on() {
    let Some(archive) =
        skip_without_archive("real_iso_pi_a_cut_off_turn_with_a_cut_last_session_line_goes_on")
    else {
        return;
    };
    let (_rig, sends, seen, ()) = cut_off_send_roundtrip(
        &archive,
        |state| {
            let file = session_file(state);
            let mut text = std::fs::read_to_string(&file).unwrap();
            assert!(
                text.lines().count() >= 2,
                "turn 1 left history to resume: {file:?}"
            );
            text.push_str("\n{\"type\":\"message\",\"con");
            std::fs::write(&file, text).unwrap();
        },
        ("the finished task", |rig: &Rig| reported(rig)),
    );
    assert_eq!(
        sends, 1,
        "the send was offered once: the next turn did not send again"
    );
    assert!(
        seen.len() >= 2,
        "the next turn asked the provider: {seen:?}"
    );
    let second = &seen[1].body;
    assert!(
        second.contains("call_send"),
        "the earlier call is in the request: {second}"
    );
    assert!(
        second.contains(SENT_MARK),
        "the earlier result is in the request: {second}"
    );
    assert!(
        second.contains("The earlier turn was cut off. Look at this conversation first"),
        "the next turn starts with the lead: {second}"
    );
}

/// The session file damaged beyond repair: pi starts a new session and the
/// turn still runs, starting with the same lead. With no history to go on
/// from, the send is offered again.
#[test]
fn real_iso_pi_a_cut_off_turn_with_a_damaged_session_starts_clean() {
    let Some(archive) =
        skip_without_archive("real_iso_pi_a_cut_off_turn_with_a_damaged_session_starts_clean")
    else {
        return;
    };
    let (_rig, sends, seen, ()) = cut_off_send_roundtrip(
        &archive,
        |state| {
            let file = session_file(state);
            std::fs::write(&file, "not json at all\n").unwrap();
        },
        ("the finished task", |rig: &Rig| reported(rig)),
    );
    assert!(
        seen.len() >= 2,
        "the next turn asked the provider: {seen:?}"
    );
    let second = &seen[1].body;
    assert!(
        second.contains("The earlier turn was cut off. Look at this conversation first"),
        "the next turn starts with the lead: {second}"
    );
    assert!(
        !second.contains("call_send"),
        "the damaged session holds no earlier call: {second}"
    );
    assert!(
        !second.contains(SENT_MARK),
        "the damaged session holds no earlier result: {second}"
    );
    assert_eq!(
        sends, 2,
        "with no history the send is offered again, then done once"
    );
}

const OTHER_AGENT_MARK: &str = "OTHER-AGENT-MARKER-9q2x";

/// A link in the place of `sessions` that points to another agent's folder:
/// the host reads nothing there, and the sandbox does not see it. Before the
/// launch the agent-state acquire removes the link as a link, never followed
/// (a link is never kept state); pi then starts a new session in a fresh dir,
/// and the turn goes on with the same lead. No request and no record ever
/// holds the other agent's mark, and its folder is byte-identical after.
#[test]
fn real_iso_pi_a_cut_off_turn_with_a_linked_sessions_dir_shows_no_other_agent() {
    let Some(archive) = skip_without_archive(
        "real_iso_pi_a_cut_off_turn_with_a_linked_sessions_dir_shows_no_other_agent",
    ) else {
        return;
    };
    let (rig, sends, seen, planted) = cut_off_send_roundtrip(
        &archive,
        |state| {
            let agent_state = state.join("../..");
            let other = agent_state.join("other-9q2/pi/sessions/planted_wefton.jsonl");
            std::fs::create_dir_all(other.parent().unwrap()).unwrap();
            std::fs::write(
                &other,
                format!(
                    "{{\"type\":\"session\",\"id\":\"wefton\"}}\n{{\"role\":\"user\",\"content\":\"{OTHER_AGENT_MARK}\"}}\n"
                ),
            )
            .unwrap();
            let before = std::fs::read(&other).unwrap();
            let own = state.join("sessions");
            assert!(
                std::fs::symlink_metadata(&own)
                    .unwrap()
                    .file_type()
                    .is_dir(),
                "turn 1 left a real sessions dir"
            );
            std::fs::remove_dir_all(&own).unwrap();
            std::os::unix::fs::symlink("../../other-9q2/pi/sessions", &own).unwrap();
            (other, before, own)
        },
        ("the finished task", |rig: &Rig| reported(rig)),
    );
    let (other, before, own) = planted;
    assert!(
        std::fs::symlink_metadata(&own)
            .unwrap()
            .file_type()
            .is_dir(),
        "the link is gone as a link, pi started fresh beside it"
    );
    assert_eq!(
        std::fs::read(&other).unwrap(),
        before,
        "nothing was written through the link"
    );
    for one in &seen {
        assert!(
            !one.body.contains(OTHER_AGENT_MARK),
            "the sandbox never saw the other's session: {}",
            one.body
        );
    }
    for collection in ["messages", "host-run-records", "tasks"] {
        let dump = dump_collection(&rig.data, &rig.project, collection);
        assert!(
            !dump.contains(OTHER_AGENT_MARK),
            "the host read nothing there: {dump}"
        );
        assert!(
            !dump.contains("history of the earlier turn is lost"),
            "the host judges no session file any more: {dump}"
        );
    }
    assert_eq!(sends, 2, "with no history the send is offered again");
    assert!(seen.len() >= 2, "the next turn asked the provider");
    assert!(
        seen[1]
            .body
            .contains("The earlier turn was cut off. Look at this conversation first"),
        "the next turn starts with the lead: {}",
        seen[1].body
    );
    assert!(
        !seen[1].body.contains("call_send"),
        "the fresh session holds no earlier call: {}",
        seen[1].body
    );
}

// --- PISETUP: the person chooses pi at a real terminal ---
//
// Through `script(1)`, so the installed program's stdin, stdout and stderr
// are all a pseudo terminal, like the person's own. `y` goes to the end,
// `n` declines, an agent is told the one line, and the whole way ends at a
// first turn against the loopback stub.

fn pisetup_quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

fn pisetup_pty(
    workdir: &Path,
    envs: Vec<(String, String)>,
    args: &[&str],
    input: &[u8],
) -> std::process::Output {
    let mut words = vec![env!("CARGO_BIN_EXE_wefton").to_owned()];
    words.extend(args.iter().map(|arg| arg.to_string()));
    let shell = words
        .iter()
        .map(|word| pisetup_quote(word))
        .collect::<Vec<_>>()
        .join(" ");
    let mut child = std::process::Command::new("script")
        .args(["-qec", &shell, "/dev/null"])
        .current_dir(workdir)
        .envs(envs)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("script(1) runs the child under a pseudo terminal");
    child.stdin.as_mut().unwrap().write_all(input).unwrap();
    drop(child.stdin.take());
    child.wait_with_output().unwrap()
}

fn pisetup_text(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn pisetup_cli(data: &Path, args: &[&str], input: &[u8]) -> crate::harness::ext::CliOutput {
    let mut command = wefton_beside(data);
    command
        .args(args)
        .arg("--data-dir")
        .arg(data)
        .env("WEFTON_LANG", "en")
        .env("USER", "testuser")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = command.spawn().unwrap();
    child.stdin.as_mut().unwrap().write_all(input).unwrap();
    let output = child.wait_with_output().unwrap();
    crate::harness::ext::CliOutput {
        status: output.status,
        stdout: output.stdout,
        stderr: output.stderr,
    }
}

/// Loopback fixtures for the installed setup: the archive server, the fetch
/// table and the signed list. Servers stay alive while returned.
struct PisetupFixtures {
    _archive: FileServer,
    table: PathBuf,
    list: PathBuf,
}

fn pisetup_fixtures(root: &Path, archive_path: &Path) -> PisetupFixtures {
    let bytes = std::fs::read(archive_path).unwrap();
    assert!(
        r4_archive_unpacks(&bytes),
        "WEFTON_PI_ARCHIVE does not unpack"
    );
    let archive = FileServer::start(bytes.clone());
    let table = serde_json::json!([{
        "runtime_id": "pi.pi",
        "channel": "stable",
        "version": PI_VERSION,
        "source_kind": "https_archive",
        "artifacts": [{
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "url": archive.url,
            "sri": r4_sri(&bytes),
            "triple": "x86_64-unknown-linux-gnu",
            "windows": false,
            "max_bytes": bytes.len() as u64 + 1024,
            "entry": "pi/pi",
        }],
    }])
    .to_string();
    let table_path = root.join("fetch-table.json");
    std::fs::write(&table_path, table).unwrap();
    let package_json_sha = r4_archive_member_sha256(&bytes, "pi/package.json");
    let list_path = root.join("runtime-list.json");
    std::fs::write(
        &list_path,
        r4_signed_envelope(&r4_pi_floor(&package_json_sha)),
    )
    .unwrap();
    PisetupFixtures {
        _archive: archive,
        table: table_path,
        list: list_path,
    }
}

fn pisetup_env(root: &Path, fixtures: Option<&PisetupFixtures>) -> Vec<(String, String)> {
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut envs = vec![
        ("WEFTON_LANG".to_owned(), "en".to_owned()),
        ("USER".to_owned(), "testuser".to_owned()),
        ("HOME".to_owned(), home.to_string_lossy().into_owned()),
        (
            "XDG_STATE_HOME".to_owned(),
            home.join(".local/state").to_string_lossy().into_owned(),
        ),
    ];
    if let Some(fixtures) = fixtures {
        envs.push((
            "WEFTON_TEST_FETCH_TABLE".to_owned(),
            fixtures.table.to_string_lossy().into_owned(),
        ));
        envs.push(("WEFTON_TEST_RUNTIME_LIST".to_owned(), "sr-rp-05".to_owned()));
        envs.push((
            "WEFTON_RUNTIME_LIST_URL".to_owned(),
            format!("file://{}", fixtures.list.display()),
        ));
    }
    envs
}

fn pisetup_repo(root: &Path) -> PathBuf {
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git_out(&repo, &["init", "-q"]);
    std::fs::write(repo.join("one.txt"), "one").unwrap();
    git_out(&repo, &["add", "one.txt"]);
    git_out(&repo, &["commit", "-qm", "one"]);
    repo
}

#[test]
fn pisetup_person_no_declines_and_writes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");
    let output = pisetup_pty(
        root,
        pisetup_env(root, None),
        &[
            "setup",
            "--runtime",
            "pi",
            "--data-dir",
            data.to_str().unwrap(),
        ],
        b"n\n",
    );
    let text = pisetup_text(&output);
    assert!(!output.status.success(), "{text}");
    assert!(
        text.contains("pi is paid by use through your API key. Go on? [y/N]"),
        "{text}"
    );
    assert_eq!(text.matches("Go on?").count(), 1, "one question: {text}");
    assert!(text.contains("nothing was changed"), "{text}");
    assert!(!data.exists(), "a declined setup creates nothing: {text}");
}

#[test]
fn pisetup_agent_on_a_terminal_is_told_the_line() {
    // A bound agent hits the dispatch wall; an explicit agent claim is told
    // the one line, nothing else. Neither is ever asked, even with "yes"
    // already typed, and neither creates anything.
    for bound in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let data = root.join("data");
        let mut envs = pisetup_env(root, None);
        if bound {
            envs.push(("WEFTON_AGENT_ID".to_owned(), "lead".to_owned()));
        }
        let mut args = vec![
            "setup",
            "--runtime",
            "pi",
            "--data-dir",
            data.to_str().unwrap(),
        ];
        if !bound {
            args.extend(["--actor", "agent:lead"]);
        }
        let output = pisetup_pty(root, envs, &args, b"y\n");
        let text = pisetup_text(&output);
        assert!(!output.status.success(), "bound={bound}: {text}");
        if bound {
            assert!(
                text.contains("sandbox_person_refused")
                    && text.contains("wefton setup --runtime pi --data-dir")
                    && text.contains(data.to_str().unwrap()),
                "bound agent hits the dispatch wall: {text}"
            );
        } else {
            assert!(
                text.contains("`wefton setup --runtime pi --data-dir")
                    && text.contains(data.to_str().unwrap()),
                "agent is told the line for this folder: {text}"
            );
            assert!(
                text.contains("setup_person_only"),
                "under the person gate's reason: {text}"
            );
            assert!(!text.contains("--actor"), "nothing else: {text}");
        }
        assert!(
            !text.contains("Go on?"),
            "bound={bound}: never asked: {text}"
        );
        assert!(
            !data.exists(),
            "bound={bound}: a refused setup creates nothing"
        );
    }
}

#[test]
fn real_iso_pisetup_person_yes_goes_to_end_and_second_run_asks_nothing() {
    let Some(archive) = skip_without_archive("pisetup_person_yes_goes_to_end") else {
        return;
    };
    r4_require_bwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = pisetup_repo(&root);
    let data = root.join("data");
    let fixtures = pisetup_fixtures(&root, &archive);
    let envs = pisetup_env(&root, Some(&fixtures));
    let output = pisetup_pty(
        &repo,
        envs,
        &[
            "setup",
            "--runtime",
            "pi",
            "--data-dir",
            data.to_str().unwrap(),
        ],
        b"y\n",
    );
    let text = pisetup_text(&output);
    assert!(output.status.success(), "{text}");
    assert_eq!(text.matches("Go on?").count(), 1, "one question: {text}");
    // The true next step after the Yes: store a key, pinned to this folder.
    // Never a vendor sign-in for pi, never the same setup again.
    assert!(
        text.contains("Next: wefton api-route set --provider <provider> --model <model> --actor human:<name> --data-dir")
            && text.contains(data.to_str().unwrap()),
        "{text}"
    );
    assert!(!text.contains("sign in to pi"), "{text}");
    assert!(!text.contains("Next: wefton setup --runtime pi"), "{text}");
    assert!(
        r4_registry_has_pi(&data),
        "pi is admitted on the yes run: {text}"
    );
    let context = std::fs::read_to_string(data.join("context.json")).unwrap();
    assert!(
        context.contains("\"allowApiKeyModels\":\"on\""),
        "{context}"
    );
    // The second run finds the stored Yes and asks nothing, with no input at all.
    let output = pisetup_pty(
        &repo,
        pisetup_env(&root, Some(&fixtures)),
        &[
            "setup",
            "--runtime",
            "pi",
            "--data-dir",
            data.to_str().unwrap(),
        ],
        b"",
    );
    let text = pisetup_text(&output);
    assert!(output.status.success(), "{text}");
    assert!(
        !text.contains("Go on?"),
        "the stored Yes asks nothing: {text}"
    );
}

#[test]
fn pisetup_set_before_setup_names_the_next_line() {
    use crate::harness::keyring_guard::TestKeys;
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let _keys = TestKeys::of(&data);
    let output = pisetup_cli(
        &data,
        &[
            "api-route",
            "set",
            "--provider",
            "local",
            "--model",
            "m",
            "--base-url",
            "http://127.0.0.1:9/v1/",
            "--actor",
            "human:test",
        ],
        ROUTE_KEY.as_bytes(),
    );
    let text = format!("{}{}", output.stdout_str(), output.stderr_str());
    if text.contains("storageUnavailable") && crate::harness::keyring_skip::skip_without_keyring() {
        return;
    }
    assert!(output.status.success(), "{text}");
    assert!(
        text.contains("`wefton setup --runtime pi --data-dir")
            && text.contains(data.to_str().unwrap()),
        "the key answer names the setup line for this folder: {text}"
    );
    // Storing the key is not the Yes: setup still refuses without it.
    let output = run_wefton(
        &data,
        &[
            "setup",
            "--runtime",
            "pi",
            "--actor",
            "human:test",
            "--json",
        ],
    );
    let text = format!("{}{}", output.stdout_str(), output.stderr_str());
    assert!(
        !output.status.success() && text.contains("api_key_models_disabled"),
        "{text}"
    );
}

#[test]
fn real_iso_pisetup_first_turn_answers_through_the_stub() {
    use crate::harness::keyring_guard::TestKeys;
    let Some(archive) = skip_without_archive("pisetup_first_turn_answers_through_the_stub") else {
        return;
    };
    r4_require_bwrap();
    let guard = wefton_testkit::ForceTempDir::new().unwrap();
    let root = guard.path().canonicalize().unwrap();
    let repo = pisetup_repo(&root);
    let data = root.join("data");
    let _keys = TestKeys::of(&data);
    let stub = Stub::start(ok_answer("DONE"));
    let fixtures = pisetup_fixtures(&root, &archive);
    // An old project, opened before the Yes, saying nothing about paid models.
    let common = git_out(
        &repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    let head = git_out(&repo, &["rev-parse", "HEAD"]);
    let branch = git_out(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let top = repo.to_str().unwrap();
    let identity = wefton_isolation::iso_init::git_identity(top, &common, &head, &branch);
    std::fs::create_dir_all(&data).unwrap();
    // Setup refuses a data directory that others can open; keep it private.
    #[cfg(unix)]
    std::fs::set_permissions(&data, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let init = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .current_dir(&repo)
        .args([
            "--exact",
            "pi_real_turn::pi_sandbox_init::run",
            "--nocapture",
        ])
        .env("WEFTON_TEST_SANDBOX_ACTOR", "human:test")
        .env("WEFTON_TEST_SANDBOX_DATA", &data)
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "sandbox init: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    let sandbox = data.join("sandbox");
    let meta = serde_json::json!({"git": true, "head": head, "branch": branch,
        "toplevel": top, "common_dir": common, "identity_sha256": identity});
    std::fs::write(sandbox.join("git-metadata.json"), meta.to_string()).unwrap();
    let roots = serde_json::json!({"write": [root.to_str().unwrap()]});
    let roots_path = sandbox.join("approved-roots.json");
    std::fs::write(&roots_path, roots.to_string()).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(
        &roots_path,
        std::os::unix::fs::PermissionsExt::from_mode(0o600),
    )
    .unwrap();
    let evidence = root.join("evidence");
    std::fs::create_dir(&evidence).unwrap();
    let worktree = root.join("worker");
    let output = wefton_beside(&data)
        .current_dir(&repo)
        .env("WEFTON_LANG", "en")
        .args([
            "project",
            "open",
            "--actor",
            "human:test",
            "--name",
            "old",
            "--repo",
            repo.to_str().unwrap(),
            "--worktree",
            worktree.to_str().unwrap(),
            "--evidence-dir",
            evidence.to_str().unwrap(),
            "--owner-agent",
            "worker-1",
            "--data-dir",
            data.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "project open: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let opened: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let old = opened["id"].as_str().unwrap().to_owned();
    let output = run_wefton(
        &data,
        &[
            "settings",
            "set",
            "review.diversity",
            "off",
            "--project",
            &old,
            "--actor",
            "human:test",
        ],
    );
    assert!(
        output.status.success(),
        "settings set review.diversity: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    // The Yes. The project step finds the old project and opens nothing new.
    let output = pisetup_pty(
        &repo,
        pisetup_env(&root, Some(&fixtures)),
        &[
            "setup",
            "--runtime",
            "pi",
            "--data-dir",
            data.to_str().unwrap(),
        ],
        b"y\n",
    );
    let text = pisetup_text(&output);
    assert!(output.status.success(), "{text}");
    assert!(r4_registry_has_pi(&data), "{text}");
    // The key, then the whole way in the old project: no second switch.
    let output = pisetup_cli(
        &data,
        &[
            "api-route",
            "set",
            "--provider",
            "local",
            "--model",
            "m",
            "--base-url",
            stub.url.as_str(),
            "--actor",
            "human:test",
        ],
        ROUTE_KEY.as_bytes(),
    );
    let text = format!("{}{}", output.stdout_str(), output.stderr_str());
    if text.contains("storageUnavailable") && crate::harness::keyring_skip::skip_without_keyring() {
        return;
    }
    assert!(output.status.success(), "{text}");
    let rig = Rig {
        _root: guard,
        data,
        project: old.clone(),
        stub,
    };
    let (leader, _) = spawn(&rig, "lead-one", "leader", &[]);
    let (worker, task) = spawn(
        &rig,
        "pi-worker",
        "worker",
        &["--runtime", "pi.pi", "--model", "local", "--from", &leader],
    );
    // The turn reads the setup's own stored list: setup published a
    // sequence-1 envelope under sr-rp-05, so the ask must verify with
    // that same list, not the lnx fixture (which would withhold the
    // foreign-signed cache and clear the whole list).
    let mut command = wefton_beside(&rig.data);
    for (key, value) in pisetup_env(&root, Some(&fixtures)) {
        command.env(key, value);
    }
    let output = command
        .args([
            "agent",
            "ask",
            "--project",
            &old,
            "--actor",
            "human:alice",
            "--agent",
            &worker,
            "--from",
            &leader,
            "--task",
            &task,
            "--task-text",
            "say DONE",
            "--request-id",
            "req-pisetup-1",
            "--run",
        ])
        .arg("--data-dir")
        .arg(&rig.data)
        .output()
        .unwrap();
    let output = crate::harness::ext::CliOutput {
        status: output.status,
        stdout: output.stdout,
        stderr: output.stderr,
    };
    println!("STDOUT:\n{}", String::from_utf8_lossy(&output.stdout));
    println!("STDERR:\n{}", String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success());
    let seen = rig.stub.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "one provider request per turn");
    assert_eq!(seen[0].model, "m", "the route model reaches the provider");
    assert_eq!(
        seen[0].authorization,
        format!("Bearer {ROUTE_KEY}"),
        "the relay injects the stored key"
    );
    assert!(
        seen[0].body.contains("say DONE"),
        "prompt reaches the provider"
    );
    let messages = dump_collection(&rig.data, &rig.project, "messages");
    assert!(messages.contains("DONE"), "answer reaches the message log");
    // A person's off stays off: the refusal names the project line.
    let output = run_wefton(
        &rig.data,
        &[
            "project",
            "limits",
            "set",
            "routing.allow_api_key_models=false",
            "--project",
            &old,
            "--actor",
            "human:test",
        ],
    );
    assert!(
        output.status.success(),
        "person sets off: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let output = run_wefton(
        &rig.data,
        &[
            "agent",
            "spawn",
            "--project",
            &old,
            "--actor",
            "human:test",
            "--name",
            "pi-worker-2",
            "--role",
            "worker",
            "--task-title",
            "pi real turn",
            "--task-text",
            "say DONE",
            "--runtime",
            "pi.pi",
            "--model",
            "local",
            "--from",
            &leader,
        ],
    );
    let text = format!("{}{}", output.stdout_str(), output.stderr_str());
    assert!(
        !output.status.success()
            && text.contains("project limits set routing.allow_api_key_models=true")
            && text.contains(&old),
        "off stays off with the project line: {text}"
    );
    // An AI cannot flip it back on.
    let output = run_wefton(
        &rig.data,
        &[
            "project",
            "limits",
            "set",
            "routing.allow_api_key_models=true",
            "--project",
            &old,
            "--actor",
            "agent:flip",
        ],
    );
    assert!(!output.status.success(), "an AI cannot turn off to on");
    let output = run_wefton(
        &rig.data,
        &[
            "agent",
            "spawn",
            "--project",
            &old,
            "--actor",
            "human:test",
            "--name",
            "pi-worker-3",
            "--role",
            "worker",
            "--task-title",
            "pi real turn",
            "--task-text",
            "say DONE",
            "--runtime",
            "pi.pi",
            "--model",
            "local",
            "--from",
            &leader,
        ],
    );
    assert!(!output.status.success(), "still off after the AI attempt");
}

/// The printed `api-route set` next-step line, without its `Next: ` prefix.
fn pisetup_next_set_line(text: &str) -> String {
    text.lines()
        .find_map(|line| {
            line.trim_start()
                .strip_prefix("Next: wefton api-route set")
                .map(|rest| format!("wefton api-route set{rest}"))
        })
        .expect("the program printed its api-route set line")
        .trim()
        .to_owned()
}

/// Fill only the bracketed slots of a printed line with test values.
fn pisetup_fill(line: &str) -> String {
    line.replace("<provider>", "local")
        .replace("<model>", "m")
        .replace("<name>", "test")
}

/// Type a printed line exactly as a person would paste it: through a shell,
/// with the installed binary on PATH and the key on stdin.
fn pisetup_type(
    root: &Path,
    envs: Vec<(String, String)>,
    line: &str,
    stdin: &[u8],
) -> std::process::Output {
    let bin = Path::new(env!("CARGO_BIN_EXE_wefton"));
    let path = format!(
        "{}:{}",
        bin.parent().unwrap().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut child = std::process::Command::new("sh")
        .args(["-c", line])
        .current_dir(root)
        .envs(envs)
        .env("PATH", path)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.as_mut().unwrap().write_all(stdin).unwrap();
    child.wait_with_output().unwrap()
}

fn pisetup_saved_consent(data: &Path) -> Option<String> {
    let context = std::fs::read_to_string(data.join("context.json")).ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&context).ok()?;
    parsed
        .get("answers")?
        .get("allowApiKeyModels")?
        .as_str()
        .map(str::to_owned)
}

#[test]
fn real_iso_pisetup_fetch_yes_is_kept_and_check_asks_nothing() {
    let Some(archive) = skip_without_archive("pisetup_fetch_yes_is_kept") else {
        return;
    };
    r4_require_bwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    // A folder with a space: every printed line must still reach it.
    let data = root.join("my data");
    let fixtures = pisetup_fixtures(&root, &archive);
    let dir = data.to_str().unwrap();
    let fetch = ["setup", "fetch", "--runtime", "pi", "--data-dir", dir];
    // Fetch asks the same one question and keeps the Yes the same way.
    let output = pisetup_pty(&root, pisetup_env(&root, Some(&fixtures)), &fetch, b"y\n");
    let text = pisetup_text(&output);
    assert!(output.status.success(), "{text}");
    assert_eq!(text.matches("Go on?").count(), 1, "one question: {text}");
    assert!(r4_registry_has_pi(&data), "{text}");
    assert_eq!(pisetup_saved_consent(&data).as_deref(), Some("on"));
    // The next step is the key, pinned to this folder; never a sign-in.
    assert!(
        text.contains("Next: wefton api-route set") && text.contains(data.to_str().unwrap()),
        "{text}"
    );
    assert!(!text.contains("sign in to pi"), "{text}");
    // A second fetch finds the stored Yes and asks nothing.
    let output = pisetup_pty(&root, pisetup_env(&root, Some(&fixtures)), &fetch, b"");
    let text = pisetup_text(&output);
    assert!(output.status.success(), "{text}");
    assert!(
        !text.contains("Go on?"),
        "the stored Yes asks nothing: {text}"
    );
    // Inspection asks nothing either.
    let check = [
        "setup",
        "fetch",
        "--check",
        "--runtime",
        "pi",
        "--data-dir",
        dir,
    ];
    let output = pisetup_pty(&root, pisetup_env(&root, Some(&fixtures)), &check, b"");
    let text = pisetup_text(&output);
    assert!(!text.contains("Go on?"), "--check asks nothing: {text}");
    // Setup after fetch honors the stored Yes: it asks nothing and the
    // sign-in front commits. (Its project step still fails on empty write
    // roots when fetch wrote sandbox.json first: shared sandbox-init bug,
    // pinned here, owned elsewhere.)
    let repo = pisetup_repo(&root);
    let output = pisetup_pty(
        &repo,
        pisetup_env(&root, Some(&fixtures)),
        &[
            "setup",
            "--runtime",
            "pi",
            "--json",
            "--data-dir",
            data.to_str().unwrap(),
        ],
        b"",
    );
    let text = pisetup_text(&output);
    assert!(
        !text.contains("Go on?"),
        "setup after fetch asks nothing: {text}"
    );
    assert!(
        text.contains("[setup] sign-in: already done"),
        "setup after fetch commits: {text}"
    );
    assert_eq!(pisetup_saved_consent(&data).as_deref(), Some("on"));
    assert!(
        text.contains("first project: failed (repository or worktree outside approved roots)"),
        "shared sandbox-init bug pinned: {text}"
    );
}

#[test]
fn real_iso_pisetup_off_takes_the_yes_back() {
    let Some(archive) = skip_without_archive("pisetup_off_takes_the_yes_back") else {
        return;
    };
    r4_require_bwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = pisetup_repo(&root);
    let data = root.join("my data");
    let fixtures = pisetup_fixtures(&root, &archive);
    let setup_args = || {
        [
            "setup",
            "--runtime",
            "pi",
            "--data-dir",
            data.to_str().unwrap(),
        ]
    };
    // The Yes, with pi the only program.
    let output = pisetup_pty(
        &repo,
        pisetup_env(&root, Some(&fixtures)),
        &setup_args(),
        b"y\n",
    );
    let text = pisetup_text(&output);
    assert!(output.status.success(), "{text}");
    assert_eq!(pisetup_saved_consent(&data).as_deref(), Some("on"));
    // Answers off, confirmed: the off commits, exit 0, nothing else lost.
    let off = root.join("off.json");
    std::fs::write(&off, r#"{"allowApiKeyModels":"off","useDefaults":true}"#).unwrap();
    let mut command = wefton_beside(&data);
    for (key, value) in pisetup_env(&root, Some(&fixtures)) {
        command.env(key, value);
    }
    let output = command
        .current_dir(&repo)
        .args([
            "setup",
            "--answers-file",
            off.to_str().unwrap(),
            "--confirm",
            "--actor",
            "human:test",
            "--json",
        ])
        .arg("--data-dir")
        .arg(&data)
        .output()
        .unwrap();
    let output = crate::harness::ext::CliOutput {
        status: output.status,
        stdout: output.stdout,
        stderr: output.stderr,
    };
    let text = format!("{}{}", output.stdout_str(), output.stderr_str());
    assert!(output.status.success(), "{text}");
    assert!(!text.contains("no_runtime_probed"), "{text}");
    assert!(
        text.contains("paid use turned off") && text.contains(data.to_str().unwrap()),
        "{text}"
    );
    assert_eq!(pisetup_saved_consent(&data).as_deref(), Some("off"));
    // The off is enforced: a new setup refuses without asking.
    let output = run_wefton(
        &data,
        &[
            "setup",
            "--runtime",
            "pi",
            "--actor",
            "human:test",
            "--json",
        ],
    );
    let text = format!("{}{}", output.stdout_str(), output.stderr_str());
    assert!(
        !output.status.success() && text.contains("api_key_models_disabled"),
        "{text}"
    );
    // ...and a terminal setup asks the question again.
    let output = pisetup_pty(
        &repo,
        pisetup_env(&root, Some(&fixtures)),
        &setup_args(),
        b"n\n",
    );
    let text = pisetup_text(&output);
    assert!(!output.status.success(), "{text}");
    assert_eq!(text.matches("Go on?").count(), 1, "asked again: {text}");
    assert_eq!(pisetup_saved_consent(&data).as_deref(), Some("off"));
    // Yes again, then back at the terminal: n with an explicit person revokes.
    let output = pisetup_pty(
        &repo,
        pisetup_env(&root, Some(&fixtures)),
        &setup_args(),
        b"y\n",
    );
    assert!(output.status.success(), "{}", pisetup_text(&output));
    assert_eq!(pisetup_saved_consent(&data).as_deref(), Some("on"));
    let output = pisetup_pty(
        &repo,
        pisetup_env(&root, Some(&fixtures)),
        &[
            "setup",
            "--runtime",
            "pi",
            "--actor",
            "human:test",
            "--data-dir",
            data.to_str().unwrap(),
        ],
        b"n\n",
    );
    let text = pisetup_text(&output);
    assert!(output.status.success(), "terminal revoke: {text}");
    assert!(text.contains("paid use turned off"), "{text}");
    assert!(!text.contains("sign in to pi"), "{text}");
    assert_eq!(pisetup_saved_consent(&data).as_deref(), Some("off"));
    let output = run_wefton(
        &data,
        &[
            "setup",
            "--runtime",
            "pi",
            "--actor",
            "human:test",
            "--json",
        ],
    );
    let text = format!("{}{}", output.stdout_str(), output.stderr_str());
    assert!(
        !output.status.success() && text.contains("api_key_models_disabled"),
        "off enforced after the terminal revoke: {text}"
    );
}

#[test]
fn real_iso_pisetup_printed_lines_walk_to_first_turn() {
    use crate::harness::keyring_guard::TestKeys;
    let Some(archive) = skip_without_archive("pisetup_printed_lines_walk_to_first_turn") else {
        return;
    };
    r4_require_bwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = pisetup_repo(&root);
    // From an empty folder with a space in its name: every typed line below
    // is a line the program printed before, with only its bracketed slots
    // filled and the loopback stub's address added where a key is stored.
    let data = root.join("my data");
    let _keys = TestKeys::of(&data);
    let stub = Stub::start(ok_answer("DONE"));
    let fixtures = pisetup_fixtures(&root, &archive);
    let output = pisetup_pty(
        &repo,
        pisetup_env(&root, Some(&fixtures)),
        &[
            "setup",
            "--runtime",
            "pi",
            "--data-dir",
            data.to_str().unwrap(),
        ],
        b"y\n",
    );
    let text = pisetup_text(&output);
    assert!(output.status.success(), "{text}");
    assert_eq!(text.matches("Go on?").count(), 1, "one question: {text}");
    assert!(!text.contains("sign in to pi"), "{text}");
    assert!(!text.contains("Next: wefton setup --runtime pi"), "{text}");
    // The key line, typed exactly as printed.
    let printed = pisetup_next_set_line(&text);
    assert!(printed.contains("--data-dir"), "{printed}");
    let set_line = format!("{} --base-url {}", pisetup_fill(&printed), stub.url);
    let output = pisetup_type(
        &repo,
        pisetup_env(&root, Some(&fixtures)),
        &set_line,
        ROUTE_KEY.as_bytes(),
    );
    let text = pisetup_text(&output);
    if text.contains("storageUnavailable") && crate::harness::keyring_skip::skip_without_keyring() {
        return;
    }
    assert!(output.status.success(), "{set_line}\n{text}");
    assert!(text.contains("route stored"), "{text}");
    assert!(
        !text.contains("Next:"),
        "the stored Yes needs no setup: {text}"
    );
    // With a stored route, setup says ready.
    let output = pisetup_pty(
        &repo,
        pisetup_env(&root, Some(&fixtures)),
        &[
            "setup",
            "--runtime",
            "pi",
            "--data-dir",
            data.to_str().unwrap(),
        ],
        b"",
    );
    let text = pisetup_text(&output);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("Ready."), "{text}");
    assert!(!text.contains("api-route set"), "{text}");
    assert!(!text.contains("sign in to pi"), "{text}");
    // The rest of the way: setup already opened this repo; take its id.
    let state: Arc<dyn wefton_state_ports::store::StatePorts> =
        Arc::new(wefton_storage::st_store::storage_state_ports(
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: data.to_path_buf(),
                lock_timeout: Duration::from_secs(10),
                max_cache_bytes: 1024 * 1024,
            }),
            wefton_storage::st_audit_log::open_audit_log(
                wefton_storage::st_audit_log::AuditLogOptions {
                    file: data.join("audit.log"),
                    lock_timeout: Duration::from_secs(10),
                    max_segment_bytes: 1024 * 1024,
                },
            ),
            Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&data).unwrap()),
            Box::new(
                wefton_host_state::signin_store::host_credential_store(&data, vec![]).unwrap(),
            ),
        ));
    let projects = state.store().list("projects", &|_| true).unwrap();
    assert_eq!(projects.len(), 1, "setup opened this repo");
    let project = projects[0].id.clone();
    let output = run_wefton(
        &data,
        &[
            "settings",
            "set",
            "review.diversity",
            "off",
            "--project",
            &project,
            "--actor",
            "human:test",
        ],
    );
    assert!(output.status.success());
    seat_leader(&data, &project, "pi.pi");
    let output = run_wefton(
        &data,
        &[
            "leader",
            "acquire",
            "--project",
            &project,
            "--actor",
            "human:test",
        ],
    );
    assert!(
        output.status.success(),
        "leader acquire: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let leader = SEAT_LEADER.to_owned();
    let output = run_wefton(
        &data,
        &[
            "agent",
            "spawn",
            "--project",
            &project,
            "--actor",
            "human:test",
            "--name",
            "pi-worker",
            "--role",
            "worker",
            "--task-title",
            "pi typed walk",
            "--task-text",
            "say DONE",
            "--runtime",
            "pi.pi",
            "--model",
            "local",
            "--from",
            &leader,
        ],
    );
    assert!(
        output.status.success(),
        "spawn worker: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let spawned: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let worker = spawned["agentId"].as_str().unwrap().to_owned();
    let task = spawned["taskId"]
        .as_str()
        .or_else(|| spawned["requestId"].as_str())
        .unwrap()
        .to_owned();
    let mut command = wefton_beside(&data);
    for (key, value) in pisetup_env(&root, Some(&fixtures)) {
        command.env(key, value);
    }
    let output = command
        .args([
            "agent",
            "ask",
            "--project",
            &project,
            "--actor",
            "human:alice",
            "--agent",
            &worker,
            "--from",
            &leader,
            "--task",
            &task,
            "--task-text",
            "say DONE",
            "--request-id",
            "req-pisetup-typed-1",
            "--run",
        ])
        .arg("--data-dir")
        .arg(&data)
        .output()
        .unwrap();
    let output = crate::harness::ext::CliOutput {
        status: output.status,
        stdout: output.stdout,
        stderr: output.stderr,
    };
    assert!(
        output.status.success(),
        "ask: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let seen = stub.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "one provider request per turn");
    assert_eq!(seen[0].model, "m", "the route model reaches the provider");
    assert_eq!(
        seen[0].authorization,
        format!("Bearer {ROUTE_KEY}"),
        "the relay injects the stored key"
    );
    let messages = dump_collection(&data, &project, "messages");
    assert!(messages.contains("DONE"), "answer reaches the message log");
}

#[test]
fn pisetup_question_is_visible_before_the_person_answers() {
    use rustix::event::{PollFd, PollFlags, poll};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for subcommand in ["setup", "setup fetch"] {
        let shell = format!(
            "{} {subcommand} --runtime pi --data-dir {}",
            pisetup_quote(env!("CARGO_BIN_EXE_wefton")),
            pisetup_quote(root.join("data").to_str().unwrap()),
        );
        let mut child = std::process::Command::new("script")
            .args(["-qefc", &shell, "/dev/null"])
            .current_dir(root)
            .envs(pisetup_env(root, None))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let output = child.stdout.as_mut().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut before = Vec::new();
        let mut buf = [0; 4096];
        let question = b"pi is paid by use through your API key. Go on? [y/N]";
        while before.len() < 65536 && !before.windows(question.len()).any(|w| w == question) {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let mut ready = [PollFd::new(&*output, PollFlags::IN)];
            if left.is_zero() || poll(&mut ready, Some(&left.try_into().unwrap())).unwrap() == 0 {
                break;
            }
            let n = output.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            before.extend_from_slice(&buf[..n]);
        }
        let _ = child.stdin.take().unwrap().write_all(b"n\n");
        let (status, timed_out) =
            crate::harness::ext::wait_for_command(child, Duration::from_secs(10));
        assert!(!timed_out && !status.success());
        assert!(
            before.windows(question.len()).any(|w| w == question),
            "{subcommand} hid the question until after the answer"
        );
        assert!(!root.join("data").exists());
    }
}
