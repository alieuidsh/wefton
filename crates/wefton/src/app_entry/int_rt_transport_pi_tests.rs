//! Maker and turn tests for the pi one-shot path (INT-RT-TRANSPORT-PI).
//!
//! The maker refuses deterministically without a retained sandbox, a
//! route, or a state folder. The happy path needs the host keyring, so it
//! runs in real_iso; the wrapper itself is exercised here against a
//! scripted `sh` child and an in-test relay.
use super::super::native_runtime_router::TransportMaker;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wefton_contracts::{
    launch_scope::LaunchScope,
    platform_policy_records::*,
    platform_records::*,
    platform_tree_records::*,
    proto_vocab::ContextPolicy,
    turn_contract::{
        CleanupStatus, TurnDeadline, TurnRequest, TurnResult, TurnStatus, TurnTimeouts, TurnUsage,
    },
    usage_records::TokenCounters,
};
use wefton_execution_ports::{
    isolation_backend::{BoundedExecResult, IsolationBackend, NetworkApplyResult, RetainedBackend},
    process::{ChildHandle, ProcessPort, ProcessSpawnRequest, SpawnOutcome},
    transport::{RetainedRuntimeBinding, RuntimeOpenRequest, RuntimeWriteAccess, TransportPort},
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[rustfmt::skip]
fn scope() -> PlatformScope { PlatformScope { os: "linux".to_string(), user_identity: "user-fixture".to_string(), data_dir_identity: "data-fixture".to_string(), project_id: Some("project-fixture".to_string()), } }

#[rustfmt::skip]
fn deadline(operation_id: &str) -> PlatformDeadline { PlatformDeadline { operation_id: operation_id.to_string(), phase: "fixture".to_string(), remaining_ms: 10_000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed, } }

#[rustfmt::skip]
fn work() -> WorkIdentity { WorkIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), project_id: "project-fixture".to_string(), agent_id: "agent-fixture".to_string(), run_id: "run-fixture".to_string(), session_id: "session-fixture".to_string(), turn_id: None, attempt_id: "attempt-spawn-1".to_string(), request_message_ids: Vec::new(), task_ids: Vec::new(), runtime_id: "pi.pi".to_string(), mode: "one-shot".to_string(), context_identity_ref: "context-fixture".to_string(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None, } }

#[rustfmt::skip]
fn version() -> LaunchVersionIdentity { LaunchVersionIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), runtime_id: "pi.pi".to_string(), mode: "one-shot".to_string(), install_id: "install-fixture".to_string(), selected_version: "0.0.0-fixture".to_string(), artifact_identity: "artifact-fixture".to_string(), canonical_executable_identity: "executable-fixture".to_string(), asset_identities: Vec::new(), verification_record_ref: "verification-fixture".to_string(), capability_record_ref: "capability-fixture".to_string(), active_generation: 1, known_good_ref: None, provenance_ref: "provenance-fixture".to_string(), integrity_evidence: IntegrityEvidence::NotPublished, } }

#[rustfmt::skip]
fn lease() -> InstallationLease { InstallationLease { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), lease_id: "lease-fixture".to_string(), runtime_id: "pi.pi".to_string(), install_id: "install-fixture".to_string(), version_identity_ref: "version-ref-fixture".to_string(), purpose: LeasePurpose::RunUse, owner_identity: "owner-fixture".to_string(), owner_epoch: 1, fencing_revision: 1, expires_at_utc: std::time::SystemTime::UNIX_EPOCH, operation_id: "op-lease-fixture".to_string(), } }

#[rustfmt::skip]
fn policy(state_identity: String) -> EffectivePolicy { EffectivePolicy { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), actor_ref: "actor-fixture".to_string(), authorization_revision: 1, policy_revision: 1, role: "worker".to_string(), work_access: "ro".to_string(), approved_root_identities: Vec::new(), reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity, version_evidence: None, sign_in_store_access_ref: "sign-in-fixture".to_string(), install_identity: "install-fixture".to_string(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode: NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None, }, effective_limits: std::collections::BTreeMap::new(), stop_intent_revision: 0, } }

fn spawn_request(state_identity: &std::path::Path) -> BackendSpawnRequest {
    BackendSpawnRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-spawn-1".to_string(),
        scope: scope(),
        reason_code: "reason-spawn-1".to_string(),
        work: work(),
        parent_tree: None,
        version: version(),
        lease: lease(),
        policy: policy(state_identity.to_string_lossy().into_owned()),
        profile_ref: "profile-fixture".to_string(),
        runtime_id: "pi.pi".to_string(),
        mode: "one-shot".to_string(),
        argv_template_ref: "argv-fixture".to_string(),
        transient_input_ref: "input-fixture".to_string(),
        deadline: deadline("op-spawn-1"),
        cancel_ref: "cancel-pi-fixture".to_string(),
        account_login_ref: None,
        model: None,
        effort: None,
        session_id: None,
        compact: false,
    }
}

#[rustfmt::skip]
fn owned_tree() -> ProcessTreeIdentity { ProcessTreeIdentity { interface_revision: "r".into(), schema_version: 1, request_id: "q".into(), scope: scope(), reason_code: "test".into(), tree_id: "tree".into(), work_identity_ref: "w".into(), owner_epoch: 1, boot_identity: "boot".into(), root_pid: 42, root_start_identity: "start".into(), supervision_ref: "scope".into(), supervision_mechanism: SupervisionMechanism::ProcessGroup, assignment_status: AssignmentStatus::NotApplicable, mechanism_evidence_ref: "proof".into(), lifecycle_claim_ref: "claim".into(), backend_invocation_id: "invocation".into(), launch_version_ref: "v".into(), created_at: std::time::UNIX_EPOCH, last_verified_at: std::time::UNIX_EPOCH } }

fn started_for(request: &BackendSpawnRequest, tree: ProcessTreeIdentity) -> StartedTree {
    StartedTree {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: "reason-spawn-1".into(),
        work: request.work.clone(),
        tree,
        selected_version: request.version.clone(),
        effective_policy_revision: request.policy.policy_revision,
        stdio_refs: vec!["a".into(), "b".into(), "c".into()],
        spawn_control_ref: None,
        spawn_control_availability: SpawnControlAvailability::Unavailable,
        started_at: std::time::UNIX_EPOCH,
    }
}

fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "fixture".into(),
        details: Default::default(),
    }
}

/// A retained backend that hands over one pre-spawned child, like the
/// sandbox does with its single-take stdio.
#[derive(Default)]
struct StubBackend(Mutex<Option<ChildHandle>>);

#[rustfmt::skip]
impl IsolationBackend for StubBackend {
    fn engine_command(&self, _: &[String], _: std::time::Duration) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> { Err(unavailable()) }
    fn probe(&self, _: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> { Err(unavailable()) }
    fn spawn(&self, _: &BackendSpawnRequest) -> BackendLaunchResult { unreachable!() }
    fn network_apply(&self, _: &NetworkApplyRequest) -> Result<NetworkApplyResult, WeftonError> { Err(unavailable()) }
    fn exec_bounded(&self, _: &BoundedExecRequest) -> Result<BoundedExecResult, WeftonError> { Err(unavailable()) }
}

#[rustfmt::skip]
impl RetainedBackend for StubBackend {
    fn stop(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity) -> Result<(), WeftonError> { Ok(()) }
    fn outer_bubblewrap_verified(&self, started: &StartedTree) -> bool {
        self.0.lock().unwrap().as_ref().is_some_and(|child| child.tree == started.tree)
    }
    fn take_stdio(&self, _: &BackendSpawnRequest, tree: &ProcessTreeIdentity, _: &[String]) -> Result<ChildHandle, WeftonError> {
        self.0.lock().unwrap().take().filter(|c| c.tree == *tree).ok_or_else(unavailable)
    }
    fn close(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity) -> Result<(), WeftonError> { Ok(()) }
}

struct RecordingDenyPort {
    spawns: AtomicUsize,
    owned: AtomicUsize,
    detached: AtomicUsize,
}

impl RecordingDenyPort {
    fn new() -> Self {
        Self {
            spawns: AtomicUsize::new(0),
            owned: AtomicUsize::new(0),
            detached: AtomicUsize::new(0),
        }
    }
    fn launches(&self) -> usize {
        self.spawns.load(Ordering::SeqCst)
            + self.owned.load(Ordering::SeqCst)
            + self.detached.load(Ordering::SeqCst)
    }
    fn denied(&self, entry: &str) -> WeftonError {
        WeftonError {
            code: ErrorCode::Unsupported,
            message: format!("{entry} must not launch for the pi refusal"),
            details: [(
                "reason".into(),
                JsonValue::String("pi_launch_denied".into()),
            )]
            .into_iter()
            .collect(),
        }
    }
}

impl ProcessPort for RecordingDenyPort {
    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        Err(unavailable())
    }
    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        self.detached.fetch_add(1, Ordering::SeqCst);
        Err(self.denied("spawn_detached"))
    }
    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        Err(self.denied("spawn"))
    }
    fn spawn_owned(&self, _request: &ProcessSpawnRequest) -> SpawnOutcome {
        self.owned.fetch_add(1, Ordering::SeqCst);
        SpawnOutcome::Refused(self.denied("spawn_owned"))
    }
    fn spawn_owned_scoped(
        &self,
        _request: &ProcessSpawnRequest,
        _work: &WorkIdentity,
        _work_ref: &str,
    ) -> SpawnOutcome {
        self.owned.fetch_add(1, Ordering::SeqCst);
        SpawnOutcome::Refused(self.denied("spawn_owned_scoped"))
    }
    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(unavailable())
    }
    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(unavailable())
    }
    fn close_tree(&self, _request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Err(unavailable())
    }
}

fn pi_data_dir() -> (tempfile::TempDir, std::path::PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("pi turn 會話 dir");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    println!("INT-RT-TRANSPORT-PI data dir: {}", dir.display());
    (root, dir)
}

fn pi_factory_deps(
    dir: &std::path::Path,
    process: Arc<dyn ProcessPort>,
) -> super::SharedFactoryDeps {
    use wefton_feature_ports::{
        commands::GlobalContext,
        compose::{ServiceGraphProfile, service_graph_with_profile, service_handles},
    };
    let context = GlobalContext {
        data_dir: dir.into(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
    let handles = Arc::new(service_handles(&graph));
    let (state, _) = super::super::state_inputs::state_inputs(&context, &handles).unwrap();
    let clock = Arc::new(wefton_process::clock::NativeClock);
    let admitted = super::super::n01_sessions::reviewed_identity(&state).unwrap();
    let probe = super::super::n01_compose::scoped_reader(
        state.state.clone(),
        clock.clone(),
        admitted.clone(),
    );
    let parent: wefton_contracts::child_env::ChildEnvironment = std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    let parent =
        wefton_contracts::child_env::allowlisted_env(&parent, &Default::default(), &[], &[])
            .unwrap();
    super::SharedFactoryDeps {
        levels: None,
        process,
        parent,
        clock,
        probe,
        admitted,
        data_dir: dir.to_path_buf(),
    }
}

fn pi_maker(dir: &std::path::Path, process: Arc<dyn ProcessPort>) -> Box<dyn TransportMaker> {
    let factories = super::production_factories(pi_factory_deps(dir, process)).unwrap();
    factories
        .into_iter()
        .find(|factory| factory.runtime_id() == "pi.pi")
        .map(|factory| factory.maker())
        .unwrap_or_else(|| panic!("pi factory is registered"))
}

fn pi_request(cwd: std::path::PathBuf, model: Option<String>) -> RuntimeOpenRequest {
    let model = wefton_contracts::wire_model::WireModelId::resolve("pi.pi", &[], model.as_deref());
    RuntimeOpenRequest {
        account_login_ref: None,
        retained_backend: None,
        prepared_windows_muse: None,
        scope: LaunchScope {
            project_id: "project-fixture".into(),
            agent_id: "agent-fixture".into(),
            session_id: "session-fixture".into(),
            mode: RuntimeWriteAccess::Read,
        },
        runtime_id: "pi.pi".into(),
        mode: "one-shot".into(),
        plugin_version: "0.0.0-fixture".into(),
        model,
        effort: None,
        write_access: RuntimeWriteAccess::Read,
        cwd,
        deadline: TurnDeadline {
            expires_at: Instant::now() + Duration::from_secs(60),
            cleanup_budget: Duration::from_secs(5),
        },
        cancellation_ref: "cancel-pi-fixture".into(),
        session_id: None,
        compact: false,
    }
}

/// Consent is checked before every fault below: plant the person's Yes
/// and a project row so the fault under test is reached.
fn plant_pi_consent(dir: &std::path::Path) {
    std::fs::write(
        dir.join("context.json"),
        br#"{"answers":{"allowApiKeyModels":"on"}}"#,
    )
    .unwrap();
    {
        use wefton_state_ports::store::{InsertRecord, StorePort};
        let store = super::super::n01_status::open_store(dir, dir.to_path_buf()).unwrap();
        store
            .insert(
                "projects",
                &InsertRecord {
                    id: "project-fixture".to_string(),
                    fields: Default::default(),
                },
            )
            .unwrap();
    }
}

/// A backend the sandbox check accepts: it holds a child on the same
/// tree the binding was started with. Nothing is ever spawned from it.
fn verified_backend() -> Arc<StubBackend> {
    Arc::new(StubBackend(Mutex::new(Some(ChildHandle {
        tree: owned_tree(),
        stdin: Box::new(std::io::sink()),
        stdout: Box::new(std::io::empty()),
        stderr: Box::new(std::io::empty()),
    }))))
}

fn with_binding(
    open: &mut RuntimeOpenRequest,
    backend: Arc<dyn RetainedBackend>,
    process: Arc<dyn ProcessPort>,
    state_dir: &std::path::Path,
    tree: ProcessTreeIdentity,
) {
    let mut request = spawn_request(state_dir);
    request.scope = tree.scope.clone();
    request.work.scope = tree.scope.clone();
    request.work.owner_epoch = tree.owner_epoch;
    open.retained_backend = Some(RetainedRuntimeBinding::new_scoped(
        backend,
        request.clone(),
        started_for(&request, tree),
        process,
    ));
}

fn turn_request(session: &str, turn: &str) -> TurnRequest {
    TurnRequest {
        effort: None,
        project_id: "project-fixture".into(),
        agent_id: "agent-fixture".into(),
        message_id: "m".into(),
        turn_id: turn.into(),
        runtime_session_id: session.into(),
        context_policy: ContextPolicy::Continue,
        text: "t".into(),
        prompt_member_ids: Vec::new(),
        timeouts: TurnTimeouts {
            idle_ms: 5_000,
            tool_ms: 5_000,
            total_ms: 30_000,
            first_event_ms: 5_000,
        },
        deadline: TurnDeadline {
            expires_at: Instant::now() + Duration::from_secs(60),
            cleanup_budget: Duration::from_secs(5),
        },
        cancellation_ref: "cancel".into(),
    }
}

fn completed(session: &str, turn: &str, usage: Option<TurnUsage>) -> TurnResult {
    TurnResult {
        failure_class: None,
        failure_detail: None,
        failure_retry_after_ms: None,
        quota_windows: Vec::new(),
        refusals: Vec::new(),
        ok: true,
        status: TurnStatus::Completed,
        reply: Some("the pi answer".to_owned()),
        reason: None,
        turn_id: turn.into(),
        runtime_session_id: session.into(),
        request_message_ids: Vec::new(),
        addressed_message_ids: Vec::new(),
        duration_ms: 7,
        exit_code: Some(0),
        os_error_code: None,
        cleanup: CleanupStatus::VerifiedStopped,
        usage,
    }
}

fn failed(session: &str, turn: &str, reason: &str, usage: Option<TurnUsage>) -> TurnResult {
    TurnResult {
        failure_class: None,
        failure_detail: None,
        failure_retry_after_ms: None,
        quota_windows: Vec::new(),
        refusals: Vec::new(),
        ok: false,
        status: TurnStatus::Failed,
        reply: None,
        reason: Some(reason.to_owned()),
        turn_id: turn.into(),
        runtime_session_id: session.into(),
        request_message_ids: Vec::new(),
        addressed_message_ids: Vec::new(),
        duration_ms: 7,
        exit_code: Some(1),
        os_error_code: None,
        cleanup: CleanupStatus::VerifiedStopped,
        usage,
    }
}

/// A pi-shaped child: it keeps the prompt it was given on stdin, prints
/// canned events, and exits with the given code.
fn write_pi_stub(dir: &std::path::Path, stdout: &str, exit: i32) -> std::path::PathBuf {
    std::fs::write(dir.join("out.jsonl"), stdout).unwrap();
    let script = format!(
        "#!/bin/sh\ncat >received-prompt || exit 9\ntest -s received-prompt || exit 10\ncat '{out}'\nexit {exit}\n",
        out = dir.join("out.jsonl").to_string_lossy(),
        exit = exit,
    );
    let path = dir.join("pi-stub");
    wefton_testkit::exec_fixture::write_executable(&path, script.as_bytes(), 0o700).unwrap();
    path
}

fn provider() -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let body = r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"relayed"},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":20,"total_tokens":120}}"#;
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0u8; 4096];
            while let Ok(count) = stream.read(&mut chunk) {
                request.extend_from_slice(&chunk[..count]);
                let text = String::from_utf8_lossy(&request).to_lowercase();
                let Some((head, sent)) = text.split_once("\r\n\r\n") else {
                    continue;
                };
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if count == 0 || sent.len() >= length {
                    break;
                }
            }
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    url
}

fn ask(relay: &super::super::turn_relay::TurnRelay, token: &str, model: &str) -> String {
    use std::io::{Read, Write};
    let body = format!(r#"{{"model":"{model}","messages":[{{"role":"user","content":"hi"}}]}}"#);
    let request = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nhost: 127.0.0.1\r\nauthorization: Bearer {token}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = std::os::unix::net::UnixStream::connect(relay.socket()).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    answer
}

fn relay_with(
    url: &str,
    data: &std::path::Path,
    turn_tokens: u64,
) -> super::super::turn_relay::TurnRelay {
    use super::super::turn_relay::{StoredDay, Upstream, open_relay};
    open_relay(&Upstream {
        provider: "local",
        base_url: url,
        key: "made-up-relay-key-0123456789",
        model: "m",
        turn_tokens,
        day: Arc::new(StoredDay::new(data, "local", 100_000)),
        session_dir: data,
    })
    .unwrap()
}

fn reason_of(error: &WeftonError) -> &str {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason,
        _ => panic!("the refusal names its reason: {error:?}"),
    }
}

fn refused(maker: &dyn TransportMaker, open: &RuntimeOpenRequest) -> WeftonError {
    match maker.make(open) {
        Err(error) => error,
        Ok(_) => panic!("the maker must refuse"),
    }
}

#[test]
fn int_pi_registered() {
    use wefton_feature_ports::{
        commands::GlobalContext,
        compose::{ServiceGraphProfile, service_graph_with_profile, service_handles},
    };
    let (_root, dir) = pi_data_dir();
    let context = GlobalContext {
        data_dir: dir.clone(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let graph = service_graph_with_profile(1, ServiceGraphProfile::N01).unwrap();
    let handles = Arc::new(service_handles(&graph));
    let (state, _) = super::super::state_inputs::state_inputs(&context, &handles).unwrap();
    let (inputs, receipts) =
        super::super::execution_inputs::create(&handles, &context, &state, None).unwrap();
    assert!(receipts.is_empty(), "composition returns no receipts");
    let selected =
        wefton_sessions::session_command::transport_map::select(&inputs.transports, "pi.pi");
    assert!(selected.is_ok(), "pi router is registered");
    let mut expected = vec!["openai.codex".to_string()];
    if super::muse_transport_admitted(&wefton_transports::session_rpc::reviewed_codex_identity()) {
        expected.push(wefton_transports::meta_muse::muse_runtime_id().to_string());
    }
    expected.push("xai.grok".to_string());
    expected.push("pi.pi".to_string());
    // The generic ACP factory is appended after existing routers.
    expected.push("github.copilot".to_string());
    // Under test-runtime the composed list also carries the test stub router.
    #[cfg(feature = "test-runtime")]
    expected.push(wefton_transports::test_stub::TEST_STUB_RUNTIME_ID.to_string());
    let ids = inputs
        .transports
        .iter()
        .map(|transport| transport.runtime_id().unwrap().to_string())
        .collect::<Vec<_>>();
    assert_eq!(ids, expected, "existing router order is preserved");
    assert_eq!(
        inputs
            .transports
            .iter()
            .filter(|transport| transport.runtime_id() == Some("pi.pi"))
            .count(),
        1,
        "exactly one selectable pi.pi router"
    );
}

#[test]
fn int_pi_make_without_retained_refuses() {
    let (_root, dir) = pi_data_dir();
    plant_pi_consent(&dir);
    let process = Arc::new(RecordingDenyPort::new());
    let maker = pi_maker(&dir, process.clone());
    let error = refused(maker.as_ref(), &pi_request(dir.clone(), None));
    assert_eq!(error.code, ErrorCode::InvalidInput, "{error:?}");
    assert_eq!(reason_of(&error), "pi_retained_binding_required");
    assert!(error.message.contains("retained"), "{error:?}");
    assert!(!error.message.is_ascii(), "bilingual: {error:?}");
    assert_eq!(process.launches(), 0, "the refusal launches nothing");
}

#[test]
fn int_pi_make_without_route_refuses_before_touching_the_fs() {
    let (_root, dir) = pi_data_dir();
    plant_pi_consent(&dir);
    let process = Arc::new(RecordingDenyPort::new());
    let maker = pi_maker(&dir, process.clone());
    let mut open = pi_request(dir.clone(), None);
    // The state folder is missing on purpose: the missing route refuses
    // first, before any file is touched.
    with_binding(
        &mut open,
        Arc::new(StubBackend::default()),
        process.clone(),
        &dir.join("missing-不存在"),
        owned_tree(),
    );
    let error = refused(maker.as_ref(), &open);
    assert_eq!(error.code, ErrorCode::InvalidInput, "{error:?}");
    assert_eq!(reason_of(&error), "pi_route_required");
    assert!(!error.message.is_ascii(), "bilingual: {error:?}");
    assert_eq!(process.launches(), 0, "the refusal launches nothing");
}

#[test]
fn int_pi_make_with_bad_route_name_refuses() {
    let (_root, dir) = pi_data_dir();
    plant_pi_consent(&dir);
    let state = dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let process = Arc::new(RecordingDenyPort::new());
    let maker = pi_maker(&dir, process.clone());
    let mut bad = vec![
        String::new(),
        "../escape".to_owned(),
        "UPPER".to_owned(),
        "has space".to_owned(),
        "a/b".to_owned(),
        "with\0nul".to_owned(),
    ];
    bad.push("x".repeat(65));
    for name in &bad {
        let mut open = pi_request(dir.clone(), Some(name.clone()));
        with_binding(
            &mut open,
            Arc::new(StubBackend::default()),
            process.clone(),
            &state,
            owned_tree(),
        );
        let error = refused(maker.as_ref(), &open);
        assert_eq!(error.code, ErrorCode::InvalidInput, "{name}: {error:?}");
        assert_eq!(reason_of(&error), "pi_route_invalid", "{name}: {error:?}");
        assert!(!error.message.is_ascii(), "bilingual: {error:?}");
    }
    assert_eq!(process.launches(), 0, "the refusal launches nothing");
}

#[test]
fn int_pi_make_with_unknown_route_names_the_setup_command() {
    let (_root, dir) = pi_data_dir();
    let state = dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    // Consent is checked before the route: plant the person's Yes
    // and a project row so the unknown-route error is reached.
    plant_pi_consent(&dir);
    let process = Arc::new(RecordingDenyPort::new());
    let maker = pi_maker(&dir, process.clone());
    let mut open = pi_request(dir.clone(), Some("acme-2_route".to_owned()));
    with_binding(
        &mut open,
        verified_backend(),
        process.clone(),
        &state,
        owned_tree(),
    );
    // No route row in this data folder: the store's own words pass
    // through, with the command that fixes it.
    let error = refused(maker.as_ref(), &open);
    assert_eq!(error.code, ErrorCode::NotFound, "{error:?}");
    assert_eq!(reason_of(&error), "api_route_not_configured");
    assert!(
        error
            .message
            .contains("wefton api-route set --provider acme-2_route"),
        "{error:?}"
    );
    assert!(!error.message.is_ascii(), "bilingual: {error:?}");
    assert_eq!(process.launches(), 0, "the refusal launches nothing");
}

#[test]
fn int_pi_make_with_missing_state_dir_refuses() {
    let (_root, dir) = pi_data_dir();
    plant_pi_consent(&dir);
    let process = Arc::new(RecordingDenyPort::new());
    let maker = pi_maker(&dir, process.clone());
    for state in [dir.join("missing-不存在"), dir.join("sandbox.json")] {
        let mut open = pi_request(dir.clone(), Some("acme".to_owned()));
        with_binding(
            &mut open,
            Arc::new(StubBackend::default()),
            process.clone(),
            &state,
            owned_tree(),
        );
        let error = refused(maker.as_ref(), &open);
        assert_eq!(
            error.code,
            ErrorCode::InvalidInput,
            "{}: {error:?}",
            state.display()
        );
        assert_eq!(reason_of(&error), "pi_state_unavailable", "{error:?}");
        assert!(!error.message.is_ascii(), "bilingual: {error:?}");
    }
    assert_eq!(process.launches(), 0, "the refusal launches nothing");
}

#[test]
fn int_pi_make_with_unverified_sandbox_refuses_and_scrubs_stale_files() {
    let (_root, dir) = pi_data_dir();
    plant_pi_consent(&dir);
    let state = dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    // Stale files of a crashed turn: the next start cleans them up even
    // when the sandbox itself is refused afterwards.
    std::fs::write(state.join("models.json"), r#"{"key":"stale-secret"}"#).unwrap();
    std::fs::write(state.join("relay.sock"), b"stale").unwrap();
    std::fs::create_dir_all(state.join("sessions")).unwrap();
    std::fs::write(state.join("sessions").join("keep.json"), "{}").unwrap();
    let process = Arc::new(RecordingDenyPort::new());
    let maker = pi_maker(&dir, process.clone());
    let mut open = pi_request(dir.clone(), Some("acme".to_owned()));
    // The backend holds no child: the sandbox is unverified.
    with_binding(
        &mut open,
        Arc::new(StubBackend::default()),
        process.clone(),
        &state,
        owned_tree(),
    );
    let error = refused(maker.as_ref(), &open);
    assert_eq!(error.code, ErrorCode::InvalidInput, "{error:?}");
    assert!(error.message.contains("mismatch"), "{error:?}");
    assert!(!state.join("models.json").exists(), "stale token is gone");
    assert!(!state.join("relay.sock").exists(), "stale socket is gone");
    assert!(
        state.join("sessions").join("keep.json").exists(),
        "sessions stay for the next turn"
    );
    assert_eq!(process.launches(), 0, "the refusal launches nothing");
}

#[test]
fn pi_turn_result_uses_relay_usage() {
    use super::pi_factory::map_pi_turn_result;
    let url = provider();
    let data = tempfile::tempdir().unwrap();
    let relay = relay_with(&url, data.path(), 100_000);
    let answer = ask(&relay, relay.token(), "local");
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let stale = TurnUsage {
        counters: TokenCounters {
            input_count: Some(1),
            output_count: Some(2),
            cache_read_count: None,
            cache_write_count: None,
            total_count: None,
        },
        source: "pi-events".to_owned(),
        model: Some("whatever pi said".to_owned()),
        providers: Vec::new(),
        reasoning_count: None,
        requests: None,
    };
    let mapped = map_pi_turn_result(completed("s", "t", Some(stale)), &relay);
    assert_eq!(mapped.status, TurnStatus::Completed);
    assert_eq!(mapped.reply.as_deref(), Some("the pi answer"));
    let usage = mapped.usage.expect("the relay counted the turn");
    assert_eq!(usage.counters.input_count, Some(100));
    assert_eq!(usage.counters.output_count, Some(20));
    assert_eq!(usage.source, "pi.pi");
    assert_eq!(usage.model.as_deref(), Some("local"));
}

/// Which limit ended the turn is the relay's own fact. What pi quotes, or
/// that it quotes nothing, changes neither the ending nor its limit.
#[test]
fn pi_turn_limit_and_day_limit_are_endings_of_their_own() {
    use super::super::turn_relay::{StoredDay, Upstream, open_relay};
    use super::pi_factory::map_pi_turn_result;
    use wefton_contracts::turn_contract::API_ROUTE_DAY_LIMIT;
    let url = provider();
    for (turn_tokens, day_tokens, wanted) in [
        (10, 100_000, "api_route_turn_limit:10"),
        (100_000, 1, API_ROUTE_DAY_LIMIT),
    ] {
        let data = tempfile::tempdir().unwrap();
        let relay = open_relay(&Upstream {
            provider: "local",
            base_url: &url,
            key: "made-up-relay-key-0123456789",
            model: "m",
            turn_tokens,
            day: Arc::new(StoredDay::new(data.path(), "local", day_tokens)),
            session_dir: data.path(),
        })
        .unwrap();
        let answer = ask(&relay, relay.token(), "local");
        assert!(answer.contains("token_limit_reached"), "{answer}");
        assert!(relay.limit_reached().is_some());
        for quoted in [
            format!("403: {answer}"),
            "all providers failed".to_owned(),
            "usage limit reached, day limit of route local".to_owned(),
            String::new(),
        ] {
            let mapped = map_pi_turn_result(failed("s", "t", &quoted, None), &relay);
            assert_eq!(mapped.status, TurnStatus::Failed);
            assert_eq!(mapped.reply, None, "a spent limit is not an answer");
            assert_eq!(mapped.reason.as_deref(), Some(wanted), "{quoted}");
            assert_eq!(mapped.usage, relay.usage());
        }
    }
}

#[test]
fn pi_turn_result_keeps_provider_words() {
    use super::pi_factory::map_pi_turn_result;
    let url = provider();
    let data = tempfile::tempdir().unwrap();
    let relay = relay_with(&url, data.path(), 100_000);
    assert!(relay.limit_reached().is_none());
    let mapped = map_pi_turn_result(
        failed("s", "t", "model overloaded, try again later", None),
        &relay,
    );
    assert_eq!(mapped.status, TurnStatus::Failed);
    assert_eq!(
        mapped.reason.as_deref(),
        Some("model overloaded, try again later")
    );
    assert_eq!(mapped.usage, relay.usage());
}

#[test]
fn pi_scrub_turn_files_removes_token_and_socket() {
    use super::pi_factory::scrub_turn_files;
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    std::fs::create_dir_all(state.join("sessions")).unwrap();
    std::fs::write(state.join("models.json"), r#"{"key":"turn-secret"}"#).unwrap();
    std::fs::write(state.join("relay.sock"), b"socket").unwrap();
    std::fs::write(state.join("sessions").join("keep.json"), "{}").unwrap();
    scrub_turn_files(&state).unwrap();
    assert!(!state.join("models.json").exists(), "the token is gone");
    assert!(!state.join("relay.sock").exists(), "the socket is gone");
    assert!(
        state.join("sessions").join("keep.json").exists(),
        "sessions stay for the next turn"
    );
    scrub_turn_files(&state).unwrap();
}

fn pi_options(
    cwd: std::path::PathBuf,
) -> wefton_transports::session_oneshot::OneShotSessionOptions {
    // The route rides the relay on the host; the guest argument list is
    // fixed and carries no model, so the run must not add one either.
    wefton_transports::session_oneshot::OneShotSessionOptions {
        cwd,
        model: None,
        effort: None,
        options: Default::default(),
        placeholders: Default::default(),
        instructions: None,
        recap: None,
        write: false,
        conversation: false,
        resume: None,
    }
}

/// A full pi turn against a scripted child: the prompt reaches stdin,
/// the canned events come back as the reply, the usage is the relay's,
/// and the token and socket are gone afterwards.
#[test]
fn pi_send_turn_returns_relay_usage_and_scrubs() {
    use super::super::turn_relay::{StoredDay, Upstream, open_relay_at};
    use super::pi_factory::PiTurnTransport;
    use wefton_transports::pi_pi::RELAY_SOCKET_NAME;
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let events = include_str!("../../../transports/tests/it/fixtures/pi/pi-ok.jsonl");
    let stub = write_pi_stub(root, events, 0);
    let native = Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
        false,
    ));
    let child = native
        .spawn_owned(&ProcessSpawnRequest {
            command: stub.to_str().unwrap().into(),
            argv: wefton_transports::pi_pi::linux_args(),
            cwd: root.to_owned(),
            environment: Default::default(),
            controls: Default::default(),
            deadline: deadline("pi-stub"),
        })
        .into_result()
        .unwrap();
    let state = root.join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("models.json"), r#"{"key":"turn-secret"}"#).unwrap();
    let mut open = pi_request(root.to_path_buf(), Some("local".to_owned()));
    let tree = child.tree.clone();
    with_binding(
        &mut open,
        Arc::new(StubBackend(Mutex::new(Some(child)))),
        native.clone(),
        &state,
        tree,
    );
    let process = wefton_transports::retained_pi_process(&open).unwrap();
    let inner = wefton_transports::session_oneshot::open_one_shot_transport(
        process,
        Default::default(),
        wefton_transports::session_oneshot::manifest_transport("pi.pi").unwrap(),
        pi_options(root.to_path_buf()),
    )
    .unwrap()
    .with_verified_linux_stdin(open.retained_backend.as_ref().unwrap())
    .unwrap();
    let data = tempfile::tempdir().unwrap();
    let relay = open_relay_at(
        &Upstream {
            provider: "local",
            base_url: &provider(),
            key: "made-up-relay-key-0123456789",
            model: "m",
            turn_tokens: 100_000,
            day: Arc::new(StoredDay::new(data.path(), "local", 100_000)),
            session_dir: data.path(),
        },
        &state.join(RELAY_SOCKET_NAME),
    )
    .unwrap();
    let answer = ask(&relay, relay.token(), "local");
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let transport = PiTurnTransport::wrap(inner, relay, state.clone());
    let session = transport.open_runtime(&open).unwrap();
    let result = transport
        .send_turn(&turn_request(&session, "turn-pi-1"), &mut |_| {})
        .unwrap();
    assert_eq!(result.status, TurnStatus::Completed, "{:?}", result.reason);
    assert_eq!(result.reply.as_deref(), Some("DONE"));
    let usage = result.usage.expect("the relay counted the turn");
    assert_eq!(usage.counters.input_count, Some(100));
    assert_eq!(usage.source, "pi.pi");
    assert_eq!(
        std::fs::read_to_string(root.join("received-prompt")).unwrap(),
        "t"
    );
    assert!(!state.join("models.json").exists(), "the token is gone");
    assert!(
        !state.join(RELAY_SOCKET_NAME).exists(),
        "the socket is gone"
    );
}

#[test]
fn pi_send_turn_limit_ending_after_provider_failure() {
    use super::super::turn_relay::{StoredDay, Upstream, open_relay};
    use super::pi_factory::PiTurnTransport;
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let stub = write_pi_stub(root, "", 1);
    let native = Arc::new(wefton_process::tree_supervision::native_tree_supervisor(
        false,
    ));
    let child = native
        .spawn_owned(&ProcessSpawnRequest {
            command: stub.to_str().unwrap().into(),
            argv: wefton_transports::pi_pi::linux_args(),
            cwd: root.to_owned(),
            environment: Default::default(),
            controls: Default::default(),
            deadline: deadline("pi-stub"),
        })
        .into_result()
        .unwrap();
    let state = root.join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("models.json"), r#"{"key":"turn-secret"}"#).unwrap();
    let mut open = pi_request(root.to_path_buf(), Some("local".to_owned()));
    let tree = child.tree.clone();
    with_binding(
        &mut open,
        Arc::new(StubBackend(Mutex::new(Some(child)))),
        native.clone(),
        &state,
        tree,
    );
    let process = wefton_transports::retained_pi_process(&open).unwrap();
    let inner = wefton_transports::session_oneshot::open_one_shot_transport(
        process,
        Default::default(),
        wefton_transports::session_oneshot::manifest_transport("pi.pi").unwrap(),
        pi_options(root.to_path_buf()),
    )
    .unwrap()
    .with_verified_linux_stdin(open.retained_backend.as_ref().unwrap())
    .unwrap();
    let data = tempfile::tempdir().unwrap();
    let relay = open_relay(&Upstream {
        provider: "local",
        base_url: &provider(),
        key: "made-up-relay-key-0123456789",
        model: "m",
        turn_tokens: 10,
        day: Arc::new(StoredDay::new(data.path(), "local", 100_000)),
        session_dir: data.path(),
    })
    .unwrap();
    let answer = ask(&relay, relay.token(), "local");
    assert!(answer.contains("token_limit_reached"), "{answer}");
    let socket = relay.socket().to_path_buf();
    let transport = PiTurnTransport::wrap(inner, relay, state.clone());
    let session = transport.open_runtime(&open).unwrap();
    let result = transport
        .send_turn(&turn_request(&session, "turn-pi-2"), &mut |_| {})
        .unwrap();
    assert_eq!(result.status, TurnStatus::Failed);
    assert_eq!(result.reply, None);
    assert_eq!(result.reason.as_deref(), Some("api_route_turn_limit:10"));
    assert!(!state.join("models.json").exists(), "the token is gone");
    assert!(!socket.exists(), "the socket is gone");
}

#[test]
fn pi_dropped_turn_scrubs_without_send() {
    use super::pi_factory::PiTurnTransport;
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("models.json"), r#"{"key":"turn-secret"}"#).unwrap();
    let url = provider();
    let data = tempfile::tempdir().unwrap();
    let relay = relay_with(&url, data.path(), 100_000);
    let socket = relay.socket().to_path_buf();
    let inner = wefton_transports::session_oneshot::open_one_shot_transport(
        Arc::new(RecordingDenyPort::new()),
        Default::default(),
        wefton_transports::session_oneshot::manifest_transport("pi.pi").unwrap(),
        pi_options(root.path().to_path_buf()),
    )
    .unwrap();
    drop(PiTurnTransport::wrap(inner, relay, state.clone()));
    assert!(!state.join("models.json").exists(), "the token is gone");
    assert!(!socket.exists(), "the socket is gone");
}
