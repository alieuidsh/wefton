//! ACCEPTANCE:
#![cfg(feature = "test-runtime")]
#![allow(dead_code)]
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use wefton_contracts::proto_vocab::ContextPolicy;
use wefton_contracts::turn_contract::{
    CancellationReason, CancellationRequest, TurnDeadline, TurnEventKind, TurnRequest, TurnStatus,
    default_turn_timeouts,
};
use wefton_execution_ports::process::ProcessPort;
use wefton_execution_ports::transport::{
    LaunchScope, RuntimeOpenRequest, RuntimeWriteAccess, TransportPort,
};
use wefton_feature_ports::compose::{ServiceGraph, service_graph, service_handles};
use wefton_feature_ports::policy::PolicyService;
use wefton_foundation::redact::held_value_registry;
use wefton_process::tree_supervision::native_tree_supervisor;
use wefton_transports::acp_driver::{
    AcpSessionConfig, AcpTransport, ModelVia, open_acp_transport, steer_acceptance_window_ms,
};

fn fake_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wefton-fake-acp"))
}

fn bound(millis: u64) -> TurnDeadline {
    TurnDeadline {
        expires_at: Instant::now() + Duration::from_millis(millis),
        cleanup_budget: Duration::from_secs(3),
    }
}

struct Fixture {
    _graph: ServiceGraph,
    adapter: AcpTransport,
    pid_file: PathBuf,
    cancel_ref: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.pid_file);
    }
}

fn fixture(name: &str, argv: Vec<String>, scenario_env: Option<&str>) -> Fixture {
    fixture_sources(
        name,
        argv,
        scenario_env,
        vec!["usage_update".into(), "result.usage".into()],
    )
}

fn fixture_sources(
    name: &str,
    argv: Vec<String>,
    scenario_env: Option<&str>,
    usage_sources: Vec<String>,
) -> Fixture {
    fixture_sources_lit(name, argv, scenario_env, usage_sources, BTreeMap::new())
}

fn fixture_sources_lit(
    name: &str,
    argv: Vec<String>,
    scenario_env: Option<&str>,
    usage_sources: Vec<String>,
    env_literals: BTreeMap<String, String>,
) -> Fixture {
    assert!(
        fake_bin().is_file(),
        "fake ACP bin missing at {:?}",
        fake_bin()
    );
    let graph = service_graph(1).expect("service graph builds");
    let policy: Arc<dyn PolicyService> = Arc::new(service_handles(&graph));
    let pid_file =
        std::env::temp_dir().join(format!("wefton-fake-acp-{name}-{}.pid", std::process::id()));
    let _ = std::fs::remove_file(&pid_file);
    let mut parent: BTreeMap<String, String> = BTreeMap::new();
    let mut env_from: BTreeMap<String, String> = BTreeMap::new();
    parent.insert(
        "FAKE_ACP_PID_FILE".into(),
        pid_file.to_string_lossy().into_owned(),
    );
    env_from.insert("FAKE_ACP_PID_FILE".into(), "FAKE_ACP_PID_FILE".into());
    if let Some(scenario) = scenario_env {
        parent.insert("WEFTON_FAKE_ACP_SCENARIO".into(), scenario.into());
        env_from.insert(
            "FAKE_ACP_SCENARIO".into(),
            "WEFTON_FAKE_ACP_SCENARIO".into(),
        );
    }
    let cancel_ref = format!("acp-session-{name}");
    let process: Arc<dyn ProcessPort> = native_tree_supervisor(false)
        .with_launch_cancellation(
            &cancel_ref,
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        )
        .expect("production process accepts a cancellation binding");
    let config = AcpSessionConfig {
        command: fake_bin().to_string_lossy().into_owned(),
        argv,
        cwd: std::env::temp_dir(),
        env_from,
        env_literals,
        model: None,
        model_via: ModelVia::SetModel,
        write: false,
        permission_mode: None,
        resume_session_id: None,
        steer_via: None,
        steer_acceptance_ms: steer_acceptance_window_ms(),
        read_roots: Vec::new(),
        allow_all_permissions: false,
        mcp_servers: Vec::new(),
        usage_sources,
        resume_supported: None,
    };
    let adapter = open_acp_transport(
        process,
        parent,
        policy,
        Arc::new(held_value_registry()),
        config,
        Box::new(|_| {}),
    )
    .expect("ACP transport constructs");
    Fixture {
        _graph: graph,
        adapter,
        pid_file,
        cancel_ref,
    }
}

impl Fixture {
    fn open_request(&self, name: &str) -> RuntimeOpenRequest {
        RuntimeOpenRequest {
            account_login_ref: None,
            retained_backend: None,
            prepared_windows_muse: None,
            scope: LaunchScope {
                project_id: "project".into(),
                agent_id: "agent".into(),
                session_id: format!("session-{name}"),
                mode: RuntimeWriteAccess::Read,
            },
            runtime_id: "acp".into(),
            mode: "default".into(),
            plugin_version: "1".into(),
            model: None,
            effort: None,
            write_access: RuntimeWriteAccess::Read,
            cwd: std::env::temp_dir(),
            deadline: bound(15_000),
            cancellation_ref: self.cancel_ref.clone(),
            session_id: None,
            compact: false,
        }
    }
    fn pid(&self) -> u32 {
        let text = std::fs::read_to_string(&self.pid_file).expect("fake CLI wrote its pid file");
        text.trim().parse().expect("pid file holds a pid")
    }
}

fn turn_request(id: &str) -> TurnRequest {
    TurnRequest {
        effort: None,
        project_id: "project".into(),
        agent_id: "agent".into(),
        message_id: "fixture-message".into(),
        turn_id: "fixture-turn".into(),
        runtime_session_id: id.into(),
        context_policy: ContextPolicy::Fresh,
        text: "fixture".into(),
        prompt_member_ids: vec!["fixture-message".into()],
        timeouts: default_turn_timeouts(),
        deadline: bound(15_000),
        cancellation_ref: "acp-session-cancel".into(),
    }
}

#[cfg(target_os = "linux")]
fn pid_alive(pid: u32) -> bool {
    std::path::Path::new("/proc").join(pid.to_string()).exists()
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn pid_alive(pid: u32) -> bool {
    use std::ffi::c_void;
    type Handle = *mut c_void;
    type Dword = u32;
    type Bool = i32;
    unsafe extern "system" {
        fn OpenProcess(access: Dword, inherit: Bool, pid_: Dword) -> Handle;
        fn GetExitCodeProcess(process: Handle, code: *mut Dword) -> Bool;
        fn CloseHandle(handle: Handle) -> Bool;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: Dword = 0x1000;
    const STILL_ACTIVE: Dword = 259;
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code: Dword = 0;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn pid_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn wait_pid_gone(pid: u32) {
    let end = Instant::now() + Duration::from_secs(60);
    while Instant::now() < end {
        if !pid_alive(pid) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("fake ACP pid {pid} still alive");
}

fn cancel_turn(fx: &Fixture, id: &str) {
    let request = turn_request(id);
    let (seen, receive) = std::sync::mpsc::channel::<()>();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let adapter = &fx.adapter;
        let worker = scope.spawn(move || {
            let result = adapter.send_turn(&request, &mut |event| {
                if matches!(
                    event.event,
                    TurnEventKind::Progress { .. } | TurnEventKind::ToolStart { .. }
                ) {
                    let _ = seen.send(());
                }
            });
            let _ = tx.send(result.map(|r| r.status));
        });
        receive
            .recv_timeout(Duration::from_secs(60))
            .expect("fake CLI turn becomes active");
        let interrupted = fx.adapter.interrupt(&CancellationRequest {
            caller: None,
            turn_id: "fixture-turn".into(),
            revision: 1,
            reason: CancellationReason {
                reason: "acp-session".into(),
            },
            deadline: bound(5_000),
        });
        let interrupted = interrupted.expect("interrupt of an active fake turn succeeds");
        assert_eq!(interrupted.status, TurnStatus::Cancelled);
        let worker_status = rx
            .recv_timeout(Duration::from_secs(60))
            .expect("send_turn worker finishes")
            .expect("send_turn returns a result");
        assert_eq!(worker_status, TurnStatus::Cancelled);
        worker.join().expect("send_turn thread joins");
    });
}

#[test]
fn both_result_sources_and_literal_not_secret() {
    // Both result sources declared: absent direct field must not mask meta.
    for sources in [
        vec!["result.usage".to_string(), "result._meta.usage".to_string()],
        vec!["result._meta.usage".to_string(), "result.usage".to_string()],
    ] {
        let fx = fixture_sources("usage-both", vec!["usage_meta".into()], None, sources);
        let id = fx
            .adapter
            .open_runtime(&fx.open_request("usage-both"))
            .unwrap();
        let result = fx
            .adapter
            .send_turn(&turn_request(&id), &mut |_| {})
            .unwrap();
        let usage = result
            .usage
            .expect("meta usage reported with both declared");
        assert_eq!(usage.counters.input_count, Some(23));
        assert_eq!(usage.counters.output_count, Some(5));
    }
    // A manifest literal must not be registered as a secret: reply text
    // containing the literal word survives unmasked.
    let mut literals = BTreeMap::new();
    literals.insert("FIXTURE_LITERAL".to_string(), "fixture".to_string());
    let fx = fixture_sources_lit("literal", vec!["effort".into()], None, vec![], literals);
    let id = fx
        .adapter
        .open_runtime(&fx.open_request("literal"))
        .unwrap();
    let result = fx
        .adapter
        .send_turn(&turn_request(&id), &mut |_| {})
        .unwrap();
    let reply = result.reply.unwrap_or_default();
    assert!(reply.contains("fixture"), "reply was masked: {reply}");
}

#[test]
fn session_models_captured_from_session_new() {
    let fx = fixture("models", vec!["ok".into()], None);
    let id = fx.adapter.open_runtime(&fx.open_request("models")).unwrap();
    assert_eq!(
        fx.adapter.session_models(&id),
        vec!["m-a".to_string(), "m-b".to_string()]
    );
}

#[test]
fn usage_reported_from_fake_cli() {
    let fx = fixture("usage", vec!["usage".into()], None);
    let id = fx.adapter.open_runtime(&fx.open_request("usage")).unwrap();
    let mut events = Vec::new();
    let result = fx
        .adapter
        .send_turn(&turn_request(&id), &mut |e| events.push(e.event.clone()))
        .unwrap();
    let usage = result.usage.expect("usage reported");
    assert_eq!(usage.counters.input_count, Some(11));
    assert_eq!(usage.counters.output_count, Some(7));
}

#[test]
fn usage_sources_are_isolated() {
    // Only result._meta.usage declared: the _meta counters (23/5) win,
    // the usage_update counters (11/7) must not leak in.
    let fx = fixture_sources(
        "usage-meta",
        vec!["usage_meta".into()],
        None,
        vec!["result._meta.usage".into()],
    );
    let id = fx
        .adapter
        .open_runtime(&fx.open_request("usage-meta"))
        .unwrap();
    let result = fx
        .adapter
        .send_turn(&turn_request(&id), &mut |_| {})
        .unwrap();
    let usage = result.usage.expect("meta usage reported");
    assert_eq!(usage.counters.input_count, Some(23));
    assert_eq!(usage.counters.output_count, Some(5));
    // Only usage_update declared: 11/7 from the update, _meta ignored.
    let fx = fixture_sources(
        "usage-upd",
        vec!["usage_meta".into()],
        None,
        vec!["usage_update".into()],
    );
    let id = fx
        .adapter
        .open_runtime(&fx.open_request("usage-upd"))
        .unwrap();
    let result = fx
        .adapter
        .send_turn(&turn_request(&id), &mut |_| {})
        .unwrap();
    let usage = result.usage.expect("update usage reported");
    assert_eq!(usage.counters.input_count, Some(11));
    assert_eq!(usage.counters.output_count, Some(7));
    // Only result.usage declared, but the result carries only _meta.
    let fx = fixture_sources(
        "usage-res",
        vec!["usage_meta".into()],
        None,
        vec!["result.usage".into()],
    );
    let id = fx
        .adapter
        .open_runtime(&fx.open_request("usage-res"))
        .unwrap();
    let result = fx
        .adapter
        .send_turn(&turn_request(&id), &mut |_| {})
        .unwrap();
    assert!(
        result.usage.is_none(),
        "undeclared _meta source must not report"
    );
    // No sources declared: unavailable, never zero.
    let fx = fixture_sources("usage-none", vec!["usage_meta".into()], None, vec![]);
    let id = fx
        .adapter
        .open_runtime(&fx.open_request("usage-none"))
        .unwrap();
    let result = fx
        .adapter
        .send_turn(&turn_request(&id), &mut |_| {})
        .unwrap();
    assert!(result.usage.is_none());
}
