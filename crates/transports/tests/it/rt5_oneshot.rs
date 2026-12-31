use std::collections::BTreeMap;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
use wefton_foundation::core_error::JsonValue as J;
use wefton_transports::session_oneshot::{OneShotSessionOptions, map_one_shot_launch};

fn strings(values: &[&str]) -> J {
    J::Array(values.iter().map(|s| J::String((*s).into())).collect())
}
fn manifest() -> J {
    let args = [
        "-p",
        "--mode",
        "json",
        "--provider",
        "__API_PROVIDER__",
        "--tools",
        "tools",
        "--no-session",
        "--no-context-files",
        "--extension",
        "/opt/mesh-core/mesh-extension/index.ts",
        "--skill",
        "/opt/mesh-core/mesh-skills/mesh-reviewer",
        "--skill",
        "/opt/mesh-core/mesh-skills/mesh-teammate",
        "{prompt}",
    ];
    let mut continuity = args.to_vec();
    continuity.retain(|arg| *arg != "--no-session" && *arg != "{prompt}");
    continuity.extend([
        "--session-dir",
        "{state_dir}",
        "--session-id",
        "{session_id}",
        "{prompt}",
    ]);
    J::Object(BTreeMap::from([
        ("driver".into(), J::String("structured-cli".into())),
        ("executable".into(), J::String("pi".into())),
        ("args".into(), strings(&args)),
        (
            "continuity".into(),
            J::Object(BTreeMap::from([("args".into(), strings(&continuity))])),
        ),
        ("model_flag".into(), J::String("--model".into())),
        ("effort_flag".into(), J::String("--thinking".into())),
    ]))
}
fn options() -> OneShotSessionOptions {
    OneShotSessionOptions {
        cwd: "/tmp".into(),
        model: Some("m1".into()),
        effort: Some("high".into()),
        options: BTreeMap::new(),
        placeholders: BTreeMap::from([
            ("__API_PROVIDER__".into(), "openrouter".into()),
            ("{state_dir}".into(), "/state".into()),
            ("{session_id}".into(), "session-1".into()),
        ]),
        instructions: None,
        recap: None,
        write: false,
        conversation: false,
        resume: None,
    }
}
fn request() -> ProcessSpawnRequest {
    ProcessSpawnRequest {
        command: String::new(),
        argv: vec![],
        cwd: "/".into(),
        environment: BTreeMap::new(),
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: "test".into(),
            phase: "test".into(),
            remaining_ms: 1000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    }
}

use crate::u_c5_transports_g_structured_cli_common::*;
use wefton_contracts::turn_contract::{TurnDeadline, TurnRequest, default_turn_timeouts};
use wefton_execution_ports::transport::TransportPort;
use wefton_transports::session_oneshot::open_one_shot_transport;

struct Script {
    stdout: String,
    stderr: String,
    exit: i32,
    count: AtomicUsize,
    limit: Option<wefton_execution_ports::process::LimitStop>,
}
macro_rules! unused_process_methods {
    () => {
        fn spawn_detached(
            &self,
            _: &ProcessSpawnRequest,
        ) -> Result<ProcessTreeIdentity, WeftonError> {
            Err(unused())
        }
        fn check_fresh_identity(
            &self,
            _: &TreeLivenessRequest,
        ) -> Result<TreeLivenessResult, WeftonError> {
            Err(unused())
        }
        fn sample_activity(
            &self,
            _: &ProcessTreeIdentity,
        ) -> Result<ProcessActivitySample, WeftonError> {
            Err(unused())
        }
    };
}
fn closed(
    r: &TreeCloseRequest,
    status: TreeCloseStatus,
    exit_code: Option<i32>,
) -> TreeCloseResult {
    TreeCloseResult {
        interface_revision: r.interface_revision.clone(),
        schema_version: r.schema_version,
        request_id: r.request_id.clone(),
        scope: r.scope.clone(),
        reason_code: r.reason_code.clone(),
        status,
        tree_id: r.tree.tree_id.clone(),
        verified_scopes: vec![],
        unconfirmed_scopes: vec![],
        exit_code,
        signal: None,
        pending_operation_id: None,
    }
}
impl ProcessPort for Script {
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.count.fetch_add(1, Ordering::SeqCst);
        Ok(ChildHandle {
            tree: tree_identity(),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(std::io::Cursor::new(self.stdout.clone())),
            stderr: Box::new(std::io::Cursor::new(self.stderr.clone())),
        })
    }
    fn wait_exit(
        &self,
        _: &ProcessTreeIdentity,
        _: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        Ok(Some(ChildExit {
            exit_code: Some(self.exit),
            signal: None,
        }))
    }
    fn limit_stop_reason(
        &self,
        _: &ProcessTreeIdentity,
    ) -> Option<wefton_execution_ports::process::LimitStop> {
        self.limit.clone()
    }
    unused_process_methods!();
    fn close_tree(&self, r: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Ok(closed(r, TreeCloseStatus::VerifiedDead, Some(self.exit)))
    }
}
fn turn() -> TurnRequest {
    TurnRequest {
        effort: None,
        project_id: "p".into(),
        agent_id: "a".into(),
        message_id: "m".into(),
        turn_id: "t".into(),
        runtime_session_id: "s".into(),
        context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue,
        text: "hello".into(),
        prompt_member_ids: vec!["m".into()],
        timeouts: default_turn_timeouts(),
        deadline: TurnDeadline {
            expires_at: std::time::Instant::now() + Duration::from_secs(60),
            cleanup_budget: Duration::from_secs(1),
        },
        cancellation_ref: "c".into(),
    }
}
fn event_manifest() -> J {
    let mut m = manifest();
    if let J::Object(fields) = &mut m {
        fields.insert(
            "output".into(),
            J::Object(BTreeMap::from([(
                "format".into(),
                J::String("events".into()),
            )])),
        );
    }
    m
}
fn run_script(
    stdout: &str,
    stderr: &str,
    exit: i32,
) -> (
    wefton_contracts::turn_contract::TurnResult,
    Vec<TurnEventKind>,
    usize,
) {
    let port = Arc::new(Script {
        stdout: stdout.into(),
        stderr: stderr.into(),
        exit,
        count: AtomicUsize::new(0),
        limit: None,
    });
    let transport = open_one_shot_transport(
        port.clone(),
        Default::default(),
        event_manifest(),
        options(),
    )
    .unwrap();
    let mut events = vec![];
    let result = transport
        .send_turn(&turn(), &mut |event| events.push(event.event))
        .unwrap();
    (result, events, port.count.load(Ordering::SeqCst))
}
#[test]
fn oneshot_turn_reports_each_limit_stop_before_cleanup() {
    for stop in crate::u_n01_native_open::limit_stop_cases() {
        let process = Arc::new(Script {
            stdout: String::new(),
            stderr: String::new(),
            exit: 1,
            count: AtomicUsize::new(0),
            limit: Some(stop.clone()),
        });
        let transport =
            open_one_shot_transport(process, Default::default(), event_manifest(), options())
                .unwrap();
        let error = transport.send_turn(&turn(), &mut |_| {}).unwrap_err();
        assert_eq!(error.message, stop.failure().message);
        assert_eq!(
            error.details.get("limitResource"),
            stop.failure().details.get("limitResource")
        );
    }
}

#[test]
fn oneshot_turn_with_exit_zero_notes_a_memory_kill_and_completes() {
    use wefton_contracts::turn_contract::TurnEventKind;
    use wefton_foundation::core_error::JsonValue;
    // The kernel killed a child for memory, but the root exited zero:
    // the finished turn stands, and the leader reads the kill once.
    let process = Arc::new(Script {
        stdout: "{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"ok\"}]}}\n{\"type\":\"agent_settled\"}\n".to_string(),
        stderr: String::new(),
        exit: 0,
        count: AtomicUsize::new(0),
        limit: Some(wefton_execution_ports::process::LimitStop::new(
            wefton_execution_ports::process::LimitResource::Memory,
            Some(123),
            Some(456),
        )),
    });
    let transport =
        open_one_shot_transport(process, Default::default(), event_manifest(), options()).unwrap();
    let mut events = Vec::new();
    let result = transport
        .send_turn(&turn(), &mut |event| events.push(event.event))
        .unwrap();
    assert_eq!(
        result.status,
        wefton_contracts::turn_contract::TurnStatus::Completed
    );
    let noted = events
        .iter()
        .filter(|event| {
            matches!(event, TurnEventKind::Progress { detail: JsonValue::Object(detail) } if detail.get("kind") == Some(&JsonValue::String("scope_memory_kill".to_string())))
        })
        .count();
    assert_eq!(noted, 1, "the kill is noted once: {events:?}");
}

use wefton_contracts::turn_contract::TurnEventKind;

struct Latch {
    shut: Mutex<bool>,
    wake: std::sync::Condvar,
}
impl Latch {
    fn set(&self) {
        *self.shut.lock().unwrap() = true;
        self.wake.notify_all();
    }
    fn is_set(&self) -> bool {
        *self.shut.lock().unwrap()
    }
    fn wait(&self) {
        let mut shut = self.shut.lock().unwrap();
        while !*shut {
            shut = self.wake.wait(shut).unwrap();
        }
    }
    fn wait_ms(&self, ms: u64) {
        let mut shut = self.shut.lock().unwrap();
        while !*shut {
            let timed = self
                .wake
                .wait_timeout(shut, Duration::from_millis(ms))
                .unwrap();
            shut = timed.0;
            if timed.1.timed_out() {
                break;
            }
        }
    }
}
struct HoldingReader {
    closed: Arc<Latch>,
    reads: Arc<AtomicUsize>,
    bytes: std::io::Cursor<Vec<u8>>,
}
impl std::io::Read for HoldingReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let n = self.bytes.read(buf)?;
        if n != 0 {
            return Ok(n);
        }
        self.closed.wait();
        Ok(0)
    }
}
struct BlockingPort {
    requests: Mutex<Vec<ProcessSpawnRequest>>,
    spawned: std::sync::Condvar,
    closed: Arc<Latch>,
    closes: AtomicUsize,
    close_delay_ms: AtomicUsize,
    cancelled: AtomicBool,
    cancel_on_close: AtomicBool,
    unconfirmed: AtomicBool,
    after_output: AtomicBool,
    warn_again: AtomicBool,
    missing: bool,
}
impl BlockingPort {
    fn new(missing: bool) -> Self {
        Self {
            requests: Mutex::new(vec![]),
            spawned: std::sync::Condvar::new(),
            closed: Arc::new(Latch {
                shut: Mutex::new(false),
                wake: std::sync::Condvar::new(),
            }),
            closes: AtomicUsize::new(0),
            close_delay_ms: AtomicUsize::new(0),
            cancelled: AtomicBool::new(false),
            cancel_on_close: AtomicBool::new(false),
            unconfirmed: AtomicBool::new(false),
            after_output: AtomicBool::new(false),
            warn_again: AtomicBool::new(false),
            missing,
        }
    }
    fn wait_for_spawn(&self) {
        let end = std::time::Instant::now() + Duration::from_secs(60);
        let mut requests = self.requests.lock().unwrap();
        while requests.is_empty() {
            let left = end.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                break;
            }
            requests = self.spawned.wait_timeout(requests, left).unwrap().0;
        }
        if requests.is_empty() {
            panic!("spawn did not occur")
        }
    }
}
impl ProcessPort for BlockingPort {
    fn spawn(&self, r: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        let mut requests = self.requests.lock().unwrap();
        requests.push(r.clone());
        self.spawned.notify_all();
        if requests.len() > 2 && self.warn_again.load(Ordering::SeqCst) {
            let i = r.argv.iter().position(|arg| arg == "--session-id").unwrap();
            return Ok(ChildHandle {
                tree: tree_identity(),
                stdin: Box::new(std::io::sink()),
                stdout: Box::new(std::io::empty()),
                stderr: Box::new(std::io::Cursor::new(format!(
                    "session {} not found\n",
                    r.argv[i + 1]
                ))),
            });
        }
        if requests.len() > 1 {
            return Ok(ChildHandle { tree: tree_identity(), stdin: Box::new(std::io::sink()), stdout: Box::new(std::io::Cursor::new(b"{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"ok\"}]}}\n{\"type\":\"agent_settled\"}\n".to_vec())), stderr: Box::new(std::io::empty()) });
        }
        let after = self.after_output.load(Ordering::SeqCst);
        let reads = Arc::new(AtomicUsize::new(0));
        let stderr: Box<dyn std::io::Read + Send> = if self.missing && after {
            Box::new(DelayedWarning {
                emitted: false,
                reads: reads.clone(),
                closed: self.closed.clone(),
            })
        } else if self.missing {
            Box::new(std::io::Cursor::new(
                b"session session-1 not found\n".to_vec(),
            ))
        } else {
            Box::new(std::io::empty())
        };
        let output = if after {
            b"{\"type\":\"text\",\"text\":\"started\"}\n".to_vec()
        } else {
            vec![]
        };
        Ok(ChildHandle {
            tree: tree_identity(),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(HoldingReader {
                closed: self.closed.clone(),
                reads,
                bytes: std::io::Cursor::new(output),
            }),
            stderr,
        })
    }
    fn wait_exit(
        &self,
        _: &ProcessTreeIdentity,
        _: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        let count = self.requests.lock().unwrap().len();
        if count > 1 {
            Ok(Some(ChildExit {
                exit_code: Some(if count > 2 && self.warn_again.load(Ordering::SeqCst) {
                    3
                } else {
                    0
                }),
                signal: None,
            }))
        } else {
            Ok(None)
        }
    }
    unused_process_methods!();
    fn cancellation_requested(&self, _: &str) -> Result<bool, WeftonError> {
        Ok(self.cancelled.load(Ordering::SeqCst))
    }
    fn close_tree(&self, r: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(
            self.close_delay_ms.load(Ordering::SeqCst) as u64,
        ));
        self.closed.set();
        if self.cancel_on_close.load(Ordering::SeqCst) {
            self.cancelled.store(true, Ordering::SeqCst);
        }
        let status = if self.unconfirmed.load(Ordering::SeqCst) {
            TreeCloseStatus::CleanupUnconfirmed
        } else {
            TreeCloseStatus::VerifiedDead
        };
        Ok(closed(r, status, None))
    }
}
fn resume_options() -> OneShotSessionOptions {
    let mut opts = options();
    opts.conversation = true;
    opts.resume = Some(wefton_transports::session_oneshot::OneShotResume {
        runtime_session_id: "session-1".into(),
        send_instructions: false,
    });
    opts
}
fn blocking_transport(
    port: Arc<BlockingPort>,
    opts: OneShotSessionOptions,
) -> wefton_transports::session_oneshot::OneShotTransport {
    open_one_shot_transport(port, Default::default(), event_manifest(), opts).unwrap()
}

struct DelayedWarning {
    emitted: bool,
    reads: Arc<AtomicUsize>,
    closed: Arc<Latch>,
}
impl std::io::Read for DelayedWarning {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.emitted {
            return Ok(0);
        }
        while self.reads.load(Ordering::SeqCst) < 2 && !self.closed.is_set() {
            self.closed.wait_ms(2);
        }
        if self.closed.is_set() {
            return Ok(0);
        }
        self.emitted = true;
        let message = b"session session-1 not found\n";
        buf[..message.len()].copy_from_slice(message);
        Ok(message.len())
    }
}

fn open_request() -> wefton_execution_ports::transport::RuntimeOpenRequest {
    use wefton_execution_ports::transport::{LaunchScope, RuntimeOpenRequest, RuntimeWriteAccess};
    RuntimeOpenRequest {
        account_login_ref: None,
        retained_backend: None,
        prepared_windows_muse: None,
        scope: LaunchScope {
            project_id: "p".into(),
            agent_id: "a".into(),
            session_id: "s".into(),
            mode: RuntimeWriteAccess::Read,
        },
        runtime_id: "fixture".into(),
        mode: "read".into(),
        plugin_version: "1".into(),
        model: None,
        effort: None,
        write_access: RuntimeWriteAccess::Read,
        cwd: "/tmp".into(),
        deadline: turn().deadline,
        cancellation_ref: "c".into(),
        session_id: None,
        compact: false,
    }
}

#[path = "rt5_oneshot_parts/part1.rs"]
mod part1;
#[path = "rt5_oneshot_parts/part2.rs"]
mod part2;
#[path = "rt5_oneshot_parts/part3.rs"]
mod part3;
