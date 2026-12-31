//! ACCEPTANCE:
#![cfg(target_os = "linux")]

//! Per-turn token capture through the production session turn path: stub
//! runtimes are canned CLI bytes (or real production-gateway responses)
//! consumed by the production OneShot structured-CLI transport, so every
//! assertion below fails when production propagation, recording or
//! reporting breaks.

use crate::harness;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};
use wefton::app_entry::gateway_host::{GatewayHost, LaunchedGateway};
use wefton_contracts::activity_event::ProcessActivitySample;
use wefton_contracts::platform_records::{PlatformDeadline, PlatformScope};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseRequest, TreeCloseResult,
    TreeCloseStatus, TreeLivenessRequest, TreeLivenessResult,
};
use wefton_contracts::steer::{SteerOutcome, SteerRequest};
use wefton_contracts::turn_contract::{
    CancellationRequest, CloseRequest, CloseResult, TurnEvent, TurnRequest, TurnResult,
};
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_execution_ports::transport::{RuntimeOpenRequest, TransportPort};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_transports::session_oneshot::{
    OneShotSessionOptions, OneShotTransport, open_one_shot_transport,
};

const PROJECT: &str = "project_7123456789abcdef0123456789abcdef";
const WORKER: &str = "agent_8123456789abcdef0123456789abcdef";
const LEADER: &str = "agent_9123456789abcdef0123456789abcdef";
const ACTOR: &str = "human:operator";

const RUNTIME_COUNTERS: &str = "xai.grok";
const RUNTIME_MUSE: &str = "meta.muse";
const RUNTIME_GATEWAY: &str = "pi.pi";

/// Gateway criterion turns: one response with usage, one without, one
/// with usage past the bounded parser's cap.
const GATEWAY_TURNS: usize = 3;

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn unused_port_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "the fake process port does not run children".to_string(),
        details: Default::default(),
    }
}

fn tree_identity() -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: String::new(),
        schema_version: 0,
        request_id: String::new(),
        scope: PlatformScope {
            os: String::new(),
            user_identity: String::new(),
            data_dir_identity: String::new(),
            project_id: None,
        },
        reason_code: String::new(),
        tree_id: String::new(),
        work_identity_ref: String::new(),
        owner_epoch: 0,
        boot_identity: String::new(),
        root_pid: 0,
        root_start_identity: String::new(),
        supervision_ref: String::new(),
        supervision_mechanism: SupervisionMechanism::Job,
        assignment_status: AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: String::new(),
        lifecycle_claim_ref: String::new(),
        backend_invocation_id: String::new(),
        launch_version_ref: String::new(),
        created_at: std::time::SystemTime::UNIX_EPOCH,
        last_verified_at: std::time::SystemTime::UNIX_EPOCH,
    }
}

fn closed(r: &TreeCloseRequest, exit_code: Option<i32>) -> TreeCloseResult {
    TreeCloseResult {
        interface_revision: r.interface_revision.clone(),
        schema_version: r.schema_version,
        request_id: r.request_id.clone(),
        scope: r.scope.clone(),
        reason_code: r.reason_code.clone(),
        status: TreeCloseStatus::VerifiedDead,
        tree_id: r.tree.tree_id.clone(),
        verified_scopes: vec![],
        unconfirmed_scopes: vec![],
        exit_code,
        signal: None,
        pending_operation_id: None,
    }
}

/// Fake process port: the stub runtime. Each spawn consumes the next canned
/// (stdout, exit code) pair; the production OneShot transport maps the
/// launch, runs the capture protocol and parses the bytes, so severing any
/// production usage step fails the turn. Spawning past the canned responses
/// panics loudly instead of silently repeating output.
struct ScriptPort {
    responses: Mutex<Vec<(String, i32)>>,
    last_exit: Mutex<i32>,
    count: AtomicUsize,
}

impl ScriptPort {
    fn canned(responses: Vec<(String, i32)>) -> Self {
        Self {
            responses: Mutex::new(responses),
            last_exit: Mutex::new(0),
            count: AtomicUsize::new(0),
        }
    }
}

impl ProcessPort for ScriptPort {
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        let index = self.count.fetch_add(1, Ordering::SeqCst);
        let responses = self.responses.lock().unwrap();
        let (stdout, exit) = responses.get(index).cloned().unwrap_or_else(|| {
            panic!("stub runtime spawned child {index} with no canned response")
        });
        *self.last_exit.lock().unwrap() = exit;
        Ok(ChildHandle {
            tree: tree_identity(),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(std::io::Cursor::new(stdout.into_bytes())),
            stderr: Box::new(std::io::Cursor::new(Vec::new())),
        })
    }

    fn wait_exit(
        &self,
        _: &ProcessTreeIdentity,
        _: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        Ok(Some(ChildExit {
            exit_code: Some(*self.last_exit.lock().unwrap()),
            signal: None,
        }))
    }

    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(unused_port_error())
    }

    fn check_fresh_identity(
        &self,
        _: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(unused_port_error())
    }

    fn sample_activity(
        &self,
        _: &ProcessTreeIdentity,
    ) -> Result<ProcessActivitySample, WeftonError> {
        Err(unused_port_error())
    }

    fn close_tree(&self, r: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Ok(closed(r, Some(*self.last_exit.lock().unwrap())))
    }
}

/// Production OneShot transport under a test runtime id. Every method
/// delegates to the inner production transport; the wrapper names the
/// runtime only and performs no usage work itself.
struct NamedOneShot {
    runtime: &'static str,
    inner: OneShotTransport,
}

impl TransportPort for NamedOneShot {
    fn runtime_id(&self) -> Option<&str> {
        Some(self.runtime)
    }

    fn open_runtime(&self, request: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        self.inner.open_runtime(request)
    }

    fn resume_runtime(
        &self,
        id: &str,
        request: &RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        self.inner.resume_runtime(id, request)
    }

    fn send_turn(
        &self,
        request: &TurnRequest,
        on_event: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult, WeftonError> {
        self.inner.send_turn(request, on_event)
    }

    fn send_turn_with_acceptance(
        &self,
        request: &TurnRequest,
        on_accept: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
        on_event: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult, WeftonError> {
        on_accept("stub-turn")?;
        self.inner.send_turn(request, on_event)
    }

    fn steer(&self, request: &SteerRequest) -> Result<SteerOutcome, WeftonError> {
        self.inner.steer(request)
    }

    fn interrupt(&self, request: &CancellationRequest) -> Result<TurnResult, WeftonError> {
        self.inner.interrupt(request)
    }

    fn drain(&self, request: &CloseRequest) -> CloseResult {
        self.inner.drain(request)
    }
}

/// Structured-CLI manifest with a declared JSON usage field: the production
/// JSON map every usage-carrying CLI response goes through.
fn json_cli_manifest(executable: &str) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("driver".into(), text("structured-cli")),
        ("executable".into(), text(executable)),
        ("args".into(), JsonValue::Array(vec![text("{prompt}")])),
        (
            "output".into(),
            JsonValue::Object(BTreeMap::from([
                ("format".into(), text("json")),
                (
                    "json_map".into(),
                    JsonValue::Object(BTreeMap::from([
                        ("reply_field".into(), text("reply")),
                        ("usage_field".into(), text("usage")),
                    ])),
                ),
            ])),
        ),
    ]))
}

/// The real Muse manifest with a stub argv template: production Muse stream
/// detection and remapping apply to the canned bytes unchanged.
fn muse_manifest() -> JsonValue {
    wefton_transports::session_oneshot::manifest_transport("meta.muse")
        .expect("muse manifest builds")
}

fn oneshot_options(cwd: std::path::PathBuf) -> OneShotSessionOptions {
    OneShotSessionOptions {
        cwd,
        model: None,
        effort: None,
        options: BTreeMap::new(),
        placeholders: BTreeMap::new(),
        instructions: None,
        recap: None,
        write: false,
        conversation: false,
        resume: None,
    }
}

fn oneshot_transport(
    context: &GlobalContext,
    runtime: &'static str,
    manifest: JsonValue,
    responses: Vec<(String, i32)>,
) -> Arc<dyn TransportPort> {
    let port = Arc::new(ScriptPort::canned(responses));
    let transport = open_one_shot_transport(
        port,
        Default::default(),
        manifest,
        oneshot_options(context.data_dir.clone()),
    )
    .expect("oneshot transport builds");
    Arc::new(NamedOneShot {
        runtime,
        inner: transport,
    })
}

/// A CLI response carrying every documented counter alias.
fn counters_stdout() -> String {
    serde_json::json!({
        "reply": "stub reply",
        "usage": {
            "input_tokens": 120,
            "output_tokens": 45,
            "cache_read_input_tokens": 10,
            "cache_creation_input_tokens": 5,
            "total_tokens": 180,
        },
    })
    .to_string()
}

/// A smaller counters response with no reported total and no cache sides.
fn small_counters_stdout() -> String {
    serde_json::json!({
        "reply": "stub reply",
        "usage": {"input_tokens": 20, "output_tokens": 10},
    })
    .to_string()
}

/// A CLI response with no usage at all: documented as not reported, not 0.
fn no_usage_stdout() -> String {
    serde_json::json!({"reply": "stub reply without usage"}).to_string()
}

/// The documented Muse stream shape: allowance percentages only, no token
/// counters (mirrors the rt24 fixture plus the terminal record).
fn muse_allowance_stdout() -> String {
    [
        r#"{"payload":{"kind":"run_output_delta","text":"Fixed the "}}"#,
        r#"{"payload":{"kind":"run_output_delta","text":"bug."}}"#,
        r#"{"payload":{"kind":"run_usage","allowance":{"window":{"resetsAtMs":1795322249000,"usedPercent":8},"weekly":{"resetsAtMs":1795392000000,"usedPercent":27}}}}"#,
        r#"{"payload":{"kind":"run_terminal","model_id":"muse-spark-1.3","terminal":"completed","text":"Done."}}"#,
    ]
    .join("\n")
}

fn counters_transports(context: &GlobalContext) -> Vec<Arc<dyn TransportPort>> {
    vec![oneshot_transport(
        context,
        RUNTIME_COUNTERS,
        json_cli_manifest("stub-counters"),
        vec![(counters_stdout(), 0)],
    )]
}

fn pi_fixture_transports(context: &GlobalContext) -> Vec<Arc<dyn TransportPort>> {
    let manifest = wefton_transports::session_oneshot::manifest_transport("pi.pi")
        .expect("pi manifest builds");
    vec![oneshot_transport(
        context,
        RUNTIME_COUNTERS,
        manifest,
        vec![(
            include_str!("../../../transports/tests/it/fixtures/pi/pi-ok.jsonl").to_owned(),
            0,
        )],
    )]
}

fn allowance_transports(context: &GlobalContext) -> Vec<Arc<dyn TransportPort>> {
    vec![oneshot_transport(
        context,
        RUNTIME_MUSE,
        muse_manifest(),
        vec![(muse_allowance_stdout(), 0)],
    )]
}

fn unmatched_transports(context: &GlobalContext) -> Vec<Arc<dyn TransportPort>> {
    vec![oneshot_transport(
        context,
        RUNTIME_COUNTERS,
        json_cli_manifest("stub-counters"),
        vec![(counters_stdout(), 0), (no_usage_stdout(), 0)],
    )]
}

fn multi_transports(context: &GlobalContext) -> Vec<Arc<dyn TransportPort>> {
    vec![oneshot_transport(
        context,
        RUNTIME_COUNTERS,
        json_cli_manifest("stub-counters"),
        vec![(counters_stdout(), 0), (small_counters_stdout(), 0)],
    )]
}

// --- Production gateway with a canned upstream (criterion C) ---
//
// Each session turn drives one live request through the production
// gateway server (canned upstream) during the turn, tagged with the
// turn id. The stub runtime returns the raw response body as its CLI
// reply with no usage field; the turn's counters come back only
// through the production request log, attributed exactly by tag.

const IO_TIMEOUT: Duration = Duration::from_secs(10);
const STUB_DEADLINE: Duration = Duration::from_secs(60);

type HttpResponse = (u16, Vec<(String, String)>, Vec<u8>);

struct CannedUpstream {
    addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

type Responder = Arc<dyn Fn(&str, &[u8]) -> (u16, Vec<u8>, &'static str) + Send + Sync>;

fn status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        _ => "Error",
    }
}

fn read_head(stream: &mut TcpStream) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        let count = stream.read(&mut chunk).expect("read head");
        assert_ne!(count, 0, "connection ended before the head completed");
        bytes.extend_from_slice(&chunk[..count]);
        if bytes.windows(4).any(|w| w == b"\r\n\r\n") {
            return bytes;
        }
        assert!(bytes.len() < 1 << 20, "head exceeds 1 MiB");
    }
}

fn split_head(raw: &[u8]) -> (String, Vec<(String, String)>, usize) {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("head terminator");
    let head = std::str::from_utf8(&raw[..end]).expect("head is UTF-8");
    let mut lines = head.lines();
    let first = lines.next().expect("request/status line").to_string();
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_string(), value.trim().to_string()))
        .collect();
    (first, headers, end + 4)
}

fn read_http_request(stream: &mut TcpStream) -> (String, Vec<(String, String)>, Vec<u8>) {
    let raw = read_head(stream);
    let (first, headers, body_start) = split_head(&raw);
    let length: usize = headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
        .map(|(_, value)| value.as_str())
        .unwrap_or("0")
        .parse()
        .expect("content-length parses");
    assert!(length < 8 << 20, "test request exceeds 8 MiB");
    let mut body = raw[body_start..].to_vec();
    while body.len() < length {
        let mut chunk = [0_u8; 4096];
        let count = stream.read(&mut chunk).expect("read body");
        assert_ne!(count, 0, "connection ended before the body completed");
        body.extend_from_slice(&chunk[..count]);
    }
    (first, headers, body)
}

fn read_http_response(stream: &mut TcpStream) -> HttpResponse {
    let raw = read_head(stream);
    let (first, headers, body_start) = split_head(&raw);
    let status: u16 = first
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("status parses");
    let length: usize = headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
        .map(|(_, value)| value.as_str())
        .expect("responses carry content-length")
        .parse()
        .expect("content-length parses");
    let mut body = raw[body_start..].to_vec();
    while body.len() < length {
        let mut chunk = [0_u8; 65536];
        let count = stream.read(&mut chunk).expect("read body");
        assert_ne!(count, 0, "connection ended before the body completed");
        body.extend_from_slice(&chunk[..count]);
    }
    (status, headers, body)
}

impl CannedUpstream {
    fn start(responder: Responder) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_handler = shutdown.clone();
        let thread = std::thread::spawn(move || {
            let started = Instant::now();
            loop {
                if shutdown_handler.load(Ordering::Relaxed) {
                    return;
                }
                assert!(
                    Instant::now() - started < STUB_DEADLINE,
                    "canned upstream deadline exceeded"
                );
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
                        stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
                        let (first, _, body) = read_http_request(&mut stream);
                        let (status, reply, content_type) = responder(&first, &body);
                        let _ = write!(
                            stream,
                            "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            status_text(status),
                            reply.len(),
                        );
                        let _ = stream.write_all(&reply);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("canned upstream accept failed: {error}"),
                }
            }
        });
        Self {
            addr,
            shutdown,
            thread: Some(thread),
        }
    }

    fn stop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

impl Drop for CannedUpstream {
    fn drop(&mut self) {
        self.stop();
    }
}

fn post_gateway(
    addr: SocketAddr,
    path: &str,
    token: &str,
    turn_tag: Option<&str>,
    body: &[u8],
) -> HttpResponse {
    let mut stream = TcpStream::connect_timeout(&addr, IO_TIMEOUT).expect("connect gateway");
    stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
    let tag_header = turn_tag
        .map(|tag| format!("{}: {tag}\r\n", wefton_gateway::routes::TURN_TAG_HEADER))
        .unwrap_or_default();
    write!(
        stream,
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nAuthorization: Bearer {token}\r\n{tag_header}\r\n",
        body.len(),
    )
    .unwrap();
    stream.write_all(body).unwrap();
    read_http_response(&mut stream)
}

struct ProviderSpec {
    name: String,
    addr: SocketAddr,
    api: String,
    model: String,
}

fn provider(name: &str, addr: SocketAddr, api: &str, model: &str) -> ProviderSpec {
    ProviderSpec {
        name: name.to_string(),
        addr,
        api: api.to_string(),
        model: model.to_string(),
    }
}

fn gateway_config(
    providers: &[ProviderSpec],
    targets: &[(&str, &str)],
) -> wefton_gateway::config::Config {
    let mut text = String::from(
        "[server]\nhost='127.0.0.1'\nport=0\napi_keys=['placeholder-replaced-by-host']\n",
    );
    for provider in providers {
        text.push_str(&format!(
            "[[providers]]\nname='{}'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='canned-key'\nmodels=['{}']\napi='{}'\n",
            provider.name, provider.addr, provider.model, provider.api,
        ));
    }
    text.push_str("[virtual_models]\nroute=[");
    for (provider, model) in targets {
        text.push_str(&format!("{{provider='{provider}',model='{model}'}},"));
    }
    text.push_str("]\n");
    toml::from_str(&text).unwrap()
}

fn anthropic_text_reply(model: &str, text: &str) -> serde_json::Value {
    serde_json::json!({
        "id": "msg_canned",
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": [{"type": "text", "text": text}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 11, "output_tokens": 3},
    })
}

fn anthropic_text_reply_without_usage(model: &str, text: &str) -> serde_json::Value {
    serde_json::json!({
        "id": "msg_canned",
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": [{"type": "text", "text": text}],
        "stop_reason": "end_turn",
    })
}

fn anthropic_oversized_reply_with_usage(model: &str) -> serde_json::Value {
    // Past the gateway usage cap (64 KiB): the bounded production parser
    // declines the body, so the turn records unknown even though usage
    // is present. Long reply text keeps the shape realistic.
    serde_json::json!({
        "id": "msg_canned",
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": [{"type": "text", "text": "x".repeat(70_000)}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 500, "output_tokens": 50},
    })
}

/// The live production-gateway leg the session turns drive: a canned
/// upstream plus the real gateway server. Owned by the turn transport,
/// so both stop when the harness drops. `tag` carries the current
/// turn's id from the transport to the stub runtime's gateway request.
struct GatewayLeg {
    // Held for its Drop (stops the upstream thread); never read.
    #[allow(dead_code)]
    upstream: CannedUpstream,
    gateway: LaunchedGateway,
    addr: SocketAddr,
    token: String,
    tag: Mutex<Option<String>>,
}

/// Stub pi runtime: each spawn POSTs the turn's request to the live
/// production gateway (like the real pi CLI calls its provider) and
/// returns a fixed CLI reply. It reads the response only to complete
/// the round trip and performs no usage work at all: the CLI JSON
/// carries no usage field, so production CLI parsing yields no usage
/// and the turn's counters come only from the production gateway log
/// query.
struct GatewayScriptPort {
    leg: Arc<GatewayLeg>,
    count: AtomicUsize,
}

impl ProcessPort for GatewayScriptPort {
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        let index = self.count.fetch_add(1, Ordering::SeqCst);
        assert!(
            index < GATEWAY_TURNS,
            "stub runtime spawned child {index} with no canned upstream response"
        );
        let tag = self.leg.tag.lock().unwrap().clone();
        assert!(
            tag.is_some(),
            "gateway request outside a tagged session turn"
        );
        // The request shape (not its content) is what matters: a
        // well-formed messages call the gateway routes to the canned
        // upstream, tagged with the turn id for exact attribution.
        let request = serde_json::json!({
            "model": "route",
            "system": "be brief",
            "messages": [{"role": "user", "content": "hi"}],
            "max_tokens": 32,
        });
        let (status, _, _) = post_gateway(
            self.leg.addr,
            "/v1/messages",
            &self.leg.token,
            tag.as_deref(),
            &request.to_string().into_bytes(),
        );
        assert_eq!(status, 200, "production gateway serves the stub upstream");
        let cli = serde_json::json!({"reply": "stub reply"}).to_string();
        Ok(ChildHandle {
            tree: tree_identity(),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(std::io::Cursor::new(cli.into_bytes())),
            stderr: Box::new(std::io::Cursor::new(Vec::new())),
        })
    }

    fn wait_exit(
        &self,
        _: &ProcessTreeIdentity,
        _: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        Ok(Some(ChildExit {
            exit_code: Some(0),
            signal: None,
        }))
    }

    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(unused_port_error())
    }

    fn check_fresh_identity(
        &self,
        _: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(unused_port_error())
    }

    fn sample_activity(
        &self,
        _: &ProcessTreeIdentity,
    ) -> Result<ProcessActivitySample, WeftonError> {
        Err(unused_port_error())
    }

    fn close_tree(&self, r: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Ok(closed(r, Some(0)))
    }
}

/// Production OneShot transport under the pi runtime id, with the live
/// production gateway leg. Mirrors what a production pi transport does:
/// the CLI bytes carry the reply while per-turn usage comes from the
/// production gateway log for this turn's tag. The wrapper performs no
/// usage work itself: it tags the turn, delegates to the production
/// transport, and moves the production-built usage into the result.
struct GatewayTurnTransport {
    runtime: &'static str,
    inner: OneShotTransport,
    leg: Arc<GatewayLeg>,
}

impl TransportPort for GatewayTurnTransport {
    fn runtime_id(&self) -> Option<&str> {
        Some(self.runtime)
    }

    fn open_runtime(&self, request: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        self.inner.open_runtime(request)
    }

    fn resume_runtime(
        &self,
        id: &str,
        request: &RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        self.inner.resume_runtime(id, request)
    }

    fn send_turn(
        &self,
        request: &TurnRequest,
        on_event: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult, WeftonError> {
        *self.leg.tag.lock().unwrap() = Some(request.turn_id.clone());
        let mut result = self.inner.send_turn(request, on_event)?;
        result.usage = self.leg.gateway.turn_usage(&request.turn_id, self.runtime);
        Ok(result)
    }

    fn send_turn_with_acceptance(
        &self,
        request: &TurnRequest,
        on_accept: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
        on_event: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult, WeftonError> {
        on_accept("stub-turn")?;
        self.send_turn(request, on_event)
    }

    fn steer(&self, request: &SteerRequest) -> Result<SteerOutcome, WeftonError> {
        self.inner.steer(request)
    }

    fn interrupt(&self, request: &CancellationRequest) -> Result<TurnResult, WeftonError> {
        self.inner.interrupt(request)
    }

    fn drain(&self, request: &CloseRequest) -> CloseResult {
        self.inner.drain(request)
    }
}

fn gateway_transports(context: &GlobalContext) -> Vec<Arc<dyn TransportPort>> {
    // The production gateway serves a canned upstream for the whole test:
    // the first response carries usage, the second carries none, the
    // third carries usage past the bounded parser's cap. Every turn's
    // request goes through during that turn; nothing is precomputed.
    let calls = Arc::new(AtomicUsize::new(0));
    let responder_calls = calls.clone();
    let upstream = CannedUpstream::start(Arc::new(move |_, _| {
        let call = responder_calls.fetch_add(1, Ordering::SeqCst);
        let body = match call {
            0 => anthropic_text_reply("up-a", "hello turn one"),
            1 => anthropic_text_reply_without_usage("up-a", "hello turn two"),
            2 => anthropic_oversized_reply_with_usage("up-a"),
            _ => panic!("stub upstream called {call} times, want {GATEWAY_TURNS}"),
        };
        (200, body.to_string().into_bytes(), "application/json")
    }));
    let config = gateway_config(
        &[provider("canned", upstream.addr, "anthropic", "up-a")],
        &[("canned", "up-a")],
    );
    let host = GatewayHost::new().unwrap();
    let gateway: LaunchedGateway = host.start(config).unwrap();
    assert!(!gateway.token().is_empty());
    let addr: SocketAddr = format!("127.0.0.1:{}", gateway.port()).parse().unwrap();
    let leg = Arc::new(GatewayLeg {
        upstream,
        token: gateway.token().to_string(),
        addr,
        gateway,
        tag: Mutex::new(None),
    });
    let port = Arc::new(GatewayScriptPort {
        leg: leg.clone(),
        count: AtomicUsize::new(0),
    });
    let transport = open_one_shot_transport(
        port,
        Default::default(),
        json_cli_manifest("stub-pi-gateway"),
        oneshot_options(context.data_dir.clone()),
    )
    .expect("oneshot transport builds");
    vec![Arc::new(GatewayTurnTransport {
        runtime: RUNTIME_GATEWAY,
        inner: transport,
        leg,
    })]
}

fn seed_for_runtime(h: &harness::Prod, runtime: &str) {
    h.seed_session_host(PROJECT, LEADER, WORKER);
    h.seed_runtime(runtime);
    let state = h.state_inputs().state.clone();
    let store = state.project_store(PROJECT).expect("session store");
    store
        .update("agents", WORKER, None, &mut |row| {
            row.fields
                .insert("runtimePluginId".into(), JsonValue::String(runtime.into()));
            Ok(Some(row.clone()))
        })
        .expect("agent runtime");
}

fn trigger(h: &harness::Prod, key: &str) {
    h.send(&wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: PROJECT.into(),
        from: LEADER.into(),
        to: WORKER.into(),
        message_type: wefton_contracts::proto_vocab::MessageType::Info,
        body: [("text".into(), text("go"))].into(),
        idempotency_key: key.into(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    })
    .expect("trigger queues");
}

fn turn_rows(h: &harness::Prod) -> Vec<wefton_state_ports::store::StoredRecord> {
    let state = h.state_inputs().state.clone();
    let store = state.project_store(PROJECT).expect("project store");
    store
        .list("host-run-records", &|_| true)
        .expect("list run records")
        .into_iter()
        .filter(|row| {
            row.fields.get("kind") == Some(&text("native-rpc"))
                && row.fields.get("action") == Some(&text("send_turn"))
        })
        .collect()
}

fn version_handler(
    _argv: &[String],
    _context: &GlobalContext,
    _out: &mut dyn std::io::Write,
) -> Result<wefton_cli::cli_output::ExitCode, WeftonError> {
    Ok(wefton_cli::cli_output::ExitCode::Success)
}

fn report_json(h: &harness::Prod, group_by: &str) -> serde_json::Value {
    let context = GlobalContext {
        data_dir: h.data_dir().to_path_buf(),
        data_source: "token-capture-01".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let argv = [
        "usage".to_string(),
        "report".to_string(),
        "--project".to_string(),
        PROJECT.to_string(),
        "--actor".to_string(),
        ACTOR.to_string(),
        "--json".to_string(),
        "--group-by".to_string(),
        group_by.to_string(),
    ];
    let handlers = wefton::n01_commands::handlers();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = wefton_cli::compose::run_installed_command_with_handlers(
        &argv,
        context,
        version_handler,
        &handlers,
        &mut stdout,
        &mut stderr,
    );
    match outcome {
        Ok(_) => serde_json::from_slice(&stdout).expect("report json parses"),
        Err(failure) => panic!(
            "usage report must succeed: {} ({:?}) stderr={}",
            failure.cause.message,
            failure.cause.code,
            String::from_utf8_lossy(&stderr)
        ),
    }
}

fn record_number(fields: &BTreeMap<String, JsonValue>, name: &str) -> Option<u64> {
    use wefton_foundation::core_error::JsonNumber;
    match fields.get(name) {
        Some(JsonValue::Number(JsonNumber::Unsigned(seen))) => Some(*seen),
        Some(JsonValue::Null) | None => None,
        other => panic!("{name} must be a number or null, got {other:?}"),
    }
}

fn assert_record_counters(
    fields: &BTreeMap<String, JsonValue>,
    input: Option<u64>,
    output: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    total: Option<u64>,
) {
    assert_eq!(record_number(fields, "tokensIn"), input, "tokensIn");
    assert_eq!(record_number(fields, "tokensOut"), output, "tokensOut");
    assert_eq!(
        record_number(fields, "tokensCacheRead"),
        cache_read,
        "tokensCacheRead"
    );
    assert_eq!(
        record_number(fields, "tokensCacheWrite"),
        cache_write,
        "tokensCacheWrite"
    );
    assert_eq!(record_number(fields, "tokensTotal"), total, "tokensTotal");
}

fn assert_explicit_unknown_reason(reason: &serde_json::Value) {
    let reason = reason.as_str().expect("reason is a string");
    assert!(
        reason == "runtime_did_not_report_tokens" || reason == "wefton_does_not_capture_tokens_yet",
        "explicit unknown reason, never 0: {reason}"
    );
}

#[test]
fn token_capture_pi_fixture_reaches_turn_store_and_report() {
    let h = harness::Prod::build(Some(pi_fixture_transports));
    seed_for_runtime(&h, RUNTIME_COUNTERS);
    trigger(&h, "token-capture-pi-fixture");
    let result = h.run_host(&harness::sessions::host_request(WORKER, PROJECT, ACTOR));
    assert!(result.is_ok(), "session run succeeds: {result:?}");
    let rows = turn_rows(&h);
    assert_eq!(rows.len(), 1);
    assert_record_counters(&rows[0].fields, Some(7), Some(1), Some(0), Some(0), Some(8));
    let report = report_json(&h, "runtime");
    assert_eq!(report["rows"][0]["cache_read_tokens"], serde_json::json!(0));
}

#[test]
fn token_capture_01_counters_recorded() {
    // A: a CLI response that carries counters records them with its source,
    // through the production OneShot transport and session turn path.
    let h = harness::Prod::build(Some(counters_transports));
    seed_for_runtime(&h, RUNTIME_COUNTERS);
    trigger(&h, "token-capture-01-counters");
    let result = h.run_host(&harness::sessions::host_request(WORKER, PROJECT, ACTOR));
    assert!(result.is_ok(), "session run --once succeeds: {result:?}");
    let rows = turn_rows(&h);
    assert_eq!(rows.len(), 1, "one turn recorded: {}", rows.len());
    let fields = &rows[0].fields;
    assert_record_counters(fields, Some(120), Some(45), Some(10), Some(5), Some(180));
    assert_eq!(
        fields.get("tokensSource"),
        Some(&text(RUNTIME_COUNTERS)),
        "turn row names the source"
    );
    assert_eq!(fields.get("tokensReason"), Some(&text("none")));
    let report = report_json(&h, "runtime");
    let rows = report["rows"].as_array().expect("rows array");
    assert_eq!(rows.len(), 1, "one runtime group: {rows:?}");
    assert_eq!(rows[0]["group"], serde_json::json!(RUNTIME_COUNTERS));
    assert_eq!(rows[0]["input_tokens"], serde_json::json!(120));
    assert_eq!(rows[0]["output_tokens"], serde_json::json!(45));
    assert_eq!(rows[0]["total_tokens"], serde_json::json!(180));
    assert_eq!(rows[0]["cache_read_tokens"], serde_json::json!(10));
    assert_eq!(rows[0]["cache_write_tokens"], serde_json::json!(5));
    assert_eq!(rows[0]["input_tokens_reason"], serde_json::json!("none"));

    // B: the Muse documented shape (allowance-only run_usage) stays
    // unknown through production Muse stream parsing, never 0.
    let h = harness::Prod::build(Some(allowance_transports));
    seed_for_runtime(&h, RUNTIME_MUSE);
    trigger(&h, "token-capture-01-allowance");
    let result = h.run_host(&harness::sessions::host_request(WORKER, PROJECT, ACTOR));
    assert!(result.is_ok(), "allowance run succeeds: {result:?}");
    let rows = turn_rows(&h);
    assert_eq!(rows.len(), 1);
    let fields = &rows[0].fields;
    assert_record_counters(fields, None, None, None, None, None);
    assert_eq!(
        fields.get("tokensReason"),
        Some(&text("runtime_did_not_report_tokens")),
    );
    let report = report_json(&h, "runtime");
    let rows = report["rows"].as_array().expect("rows array");
    assert_eq!(rows.len(), 1);
    assert!(rows[0]["input_tokens"].is_null(), "report stays null");
    assert_explicit_unknown_reason(&rows[0]["input_tokens_reason"]);
}

#[test]
fn token_capture_01_gateway_missing_not_zero() {
    // C: each session turn drives one live request through the production
    // gateway during the turn. Turn 1 records exactly its own counters;
    // turn 2's response carries no usage (unknown, never 0); turn 3's
    // response carries usage past the bounded parser's cap (unknown).
    let h = harness::Prod::build(Some(gateway_transports));
    seed_for_runtime(&h, RUNTIME_GATEWAY);
    h.state_inputs()
        .state
        .store()
        .insert(
            wefton_usage::api_route::PROVIDERS,
            &wefton_state_ports::store::InsertRecord {
                id: "gateway-fixture".into(),
                fields: [("model".into(), text("gateway-fixture-model"))].into(),
            },
        )
        .expect("Pi sees the fixture's local gateway route");
    for turn in 1..=GATEWAY_TURNS {
        trigger(&h, &format!("token-capture-01-gateway-{turn}"));
        let outcome = h.run_host(&harness::sessions::host_request(WORKER, PROJECT, ACTOR));
        assert!(outcome.is_ok(), "gateway turn {turn} succeeds: {outcome:?}");
    }
    let rows = turn_rows(&h);
    assert_eq!(rows.len(), GATEWAY_TURNS, "three turns recorded");
    let mut exact = 0;
    let mut unknown = 0;
    for row in &rows {
        let fields = &row.fields;
        match record_number(fields, "tokensIn") {
            Some(11) => {
                exact += 1;
                assert_record_counters(fields, Some(11), Some(3), None, None, Some(14));
                assert_eq!(
                    fields.get("tokensSource"),
                    Some(&text(RUNTIME_GATEWAY)),
                    "turn row names the source"
                );
                assert_eq!(fields.get("tokensReason"), Some(&text("none")));
            }
            None => {
                unknown += 1;
                assert_record_counters(fields, None, None, None, None, None);
                assert_eq!(
                    fields.get("tokensReason"),
                    Some(&text("runtime_did_not_report_tokens")),
                );
            }
            other => panic!("unexpected gateway turn counters: {other:?}"),
        }
    }
    assert_eq!(
        (exact, unknown),
        (1, 2),
        "one exact turn, two unknown turns"
    );
    let report = report_json(&h, "turn");
    let rows = report["rows"].as_array().expect("rows array");
    assert_eq!(rows.len(), 3, "one group per turn: {rows:?}");
    let mut exact = 0;
    let mut unknown = 0;
    for row in rows {
        if row["input_tokens"] == serde_json::json!(11) {
            exact += 1;
            assert_eq!(row["output_tokens"], serde_json::json!(3));
            assert_eq!(row["total_tokens"], serde_json::json!(14));
            assert_eq!(row["input_tokens_reason"], serde_json::json!("none"));
        } else if row["input_tokens"].is_null() {
            unknown += 1;
            assert!(row["output_tokens"].is_null());
            assert!(row["total_tokens"].is_null());
            assert_explicit_unknown_reason(&row["input_tokens_reason"]);
        } else {
            panic!("unexpected turn group: {row}");
        }
    }
    assert_eq!((exact, unknown), (1, 2), "report keeps each turn apart");
}

#[test]
fn token_capture_01_report_attribution() {
    // Unmatched: one reported turn plus one turn whose response carried no
    // usage. The unreported turn stays unknown through the report entry;
    // attributing the reported turn's counters to it (the old count-based
    // fallback) fails this test.
    let h = harness::Prod::build(Some(unmatched_transports));
    seed_for_runtime(&h, RUNTIME_COUNTERS);
    trigger(&h, "token-capture-01-unmatched-1");
    let first = h.run_host(&harness::sessions::host_request(WORKER, PROJECT, ACTOR));
    assert!(first.is_ok(), "first turn succeeds: {first:?}");
    trigger(&h, "token-capture-01-unmatched-2");
    let second = h.run_host(&harness::sessions::host_request(WORKER, PROJECT, ACTOR));
    assert!(second.is_ok(), "second turn succeeds: {second:?}");
    let report = report_json(&h, "turn");
    let rows = report["rows"].as_array().expect("rows array");
    assert_eq!(rows.len(), 2, "one group per turn: {rows:?}");
    let mut exact = 0;
    let mut unknown = 0;
    for row in rows {
        if row["input_tokens"] == serde_json::json!(120) {
            exact += 1;
            assert_eq!(row["output_tokens"], serde_json::json!(45));
            assert_eq!(row["total_tokens"], serde_json::json!(180));
        } else if row["input_tokens"].is_null() {
            unknown += 1;
            assert!(row["output_tokens"].is_null());
            assert!(row["total_tokens"].is_null());
            assert_explicit_unknown_reason(&row["input_tokens_reason"]);
        } else {
            panic!("unexpected turn group: {row}");
        }
    }
    assert_eq!((exact, unknown), (1, 1), "unmatched turn stays unknown");

    // Multiple: two reported turns keep their own counters and the sums
    // add up without doubling or cross-attribution.
    let h = harness::Prod::build(Some(multi_transports));
    seed_for_runtime(&h, RUNTIME_COUNTERS);
    trigger(&h, "token-capture-01-multi-1");
    let first = h.run_host(&harness::sessions::host_request(WORKER, PROJECT, ACTOR));
    assert!(first.is_ok(), "first turn succeeds: {first:?}");
    trigger(&h, "token-capture-01-multi-2");
    let second = h.run_host(&harness::sessions::host_request(WORKER, PROJECT, ACTOR));
    assert!(second.is_ok(), "second turn succeeds: {second:?}");
    let report = report_json(&h, "turn");
    let rows = report["rows"].as_array().expect("rows array");
    assert_eq!(rows.len(), 2, "one group per turn: {rows:?}");
    let mut big = 0;
    let mut small = 0;
    for row in rows {
        if row["input_tokens"] == serde_json::json!(120) {
            big += 1;
            assert_eq!(row["output_tokens"], serde_json::json!(45));
            assert_eq!(row["total_tokens"], serde_json::json!(180));
        } else if row["input_tokens"] == serde_json::json!(20) {
            small += 1;
            assert_eq!(row["output_tokens"], serde_json::json!(10));
            assert_eq!(row["total_tokens"], serde_json::json!(30));
        } else {
            panic!("unexpected turn group: {row}");
        }
    }
    assert_eq!((big, small), (1, 1), "each turn keeps its own counters");
    let report = report_json(&h, "runtime");
    let rows = report["rows"].as_array().expect("rows array");
    assert_eq!(rows.len(), 1, "one runtime group: {rows:?}");
    assert_eq!(rows[0]["turns"], serde_json::json!(2));
    assert_eq!(rows[0]["input_tokens"], serde_json::json!(140));
    assert_eq!(rows[0]["output_tokens"], serde_json::json!(55));
    assert_eq!(rows[0]["total_tokens"], serde_json::json!(210));
    assert!(rows[0]["cache_read_tokens"].is_null());
    assert!(rows[0]["cache_write_tokens"].is_null());
}
