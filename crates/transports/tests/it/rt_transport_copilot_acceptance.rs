//! ACCEPTANCE:
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_contracts::turn_contract::TurnDeadline;
use wefton_execution_ports::process::{ProcessPort, ProcessSpawnRequest, SpawnControls};
use wefton_execution_ports::transport::{
    LaunchScope, RuntimeOpenRequest, RuntimeWriteAccess, TransportPort,
};
use wefton_feature_ports::compose::{ServiceGraph, service_graph, service_handles};
use wefton_feature_ports::policy::PolicyService;
use wefton_foundation::core_error::ErrorCode;
use wefton_foundation::redact::held_value_registry;
use wefton_process::tree_supervision::native_tree_supervisor;
use wefton_transports::acp_driver::{
    AcpDriverOptions, AcpSessionConfig, ModelVia, acp_protocol_version, cancellation_ack_bound_ms,
    max_buffered_updates, open_acp_driver, open_acp_transport, steer_acceptance_window_ms,
};
use wefton_transports::rpc_client::{RpcChannel, RpcClientOptions, spawn_rpc_client};

use crate::rt_transport_acp_common::*;

#[test]
fn rt_transport_copilot_protocol_version() {
    assert_eq!(acp_protocol_version(), 1);
}

#[test]
fn rt_transport_copilot_update_limit() {
    assert_eq!(max_buffered_updates(), 1000);
}

#[test]
fn rt_transport_copilot_steer_window() {
    assert_eq!(steer_acceptance_window_ms(), 250);
}

#[test]
fn rt_transport_copilot_cancel_bound() {
    assert_eq!(cancellation_ack_bound_ms(), 10000);
}

fn production_process() -> Arc<dyn ProcessPort> {
    Arc::new(native_tree_supervisor(false))
}

fn production_policy() -> (ServiceGraph, Arc<dyn PolicyService>) {
    let graph = service_graph(1).expect("service graph builds");
    let policy: Arc<dyn PolicyService> = Arc::new(service_handles(&graph));
    (graph, policy)
}

fn production_channel(process: &Arc<dyn ProcessPort>) -> Box<dyn RpcChannel> {
    let request = ProcessSpawnRequest {
        command: std::env::current_exe()
            .expect("current test binary exists")
            .to_string_lossy()
            .into_owned(),
        argv: vec!["--list".to_string()],
        cwd: std::env::temp_dir(),
        environment: BTreeMap::new(),
        controls: SpawnControls::default(),
        deadline: PlatformDeadline {
            operation_id: "rt-copilot-channel".to_string(),
            phase: "spawn".to_string(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Verified,
        },
    };
    let options = RpcClientOptions {
        request_timeout_ms: 30_000,
        drain_timeout_ms: 5_000,
    };
    spawn_rpc_client(
        Arc::clone(process),
        &request,
        &options,
        Box::new(|_| {}),
        Box::new(|_| {}),
    )
    .expect("production channel spawns")
}

fn driver_options() -> AcpDriverOptions {
    AcpDriverOptions {
        client_info: None,
        steer_via: None,
        steer_acceptance_ms: steer_acceptance_window_ms(),
        usage_sources: Vec::new(),
    }
}

fn session_config(read_roots: Vec<String>, env_from: BTreeMap<String, String>) -> AcpSessionConfig {
    AcpSessionConfig {
        command: "does-not-run".to_string(),
        argv: Vec::new(),
        cwd: std::path::PathBuf::from("/tmp/rt-copilot-fixture"),
        env_from,
        env_literals: std::collections::BTreeMap::new(),
        model: None,
        model_via: ModelVia::SetModel,
        write: false,
        permission_mode: None,
        resume_session_id: None,
        steer_via: None,
        steer_acceptance_ms: steer_acceptance_window_ms(),
        read_roots,
        allow_all_permissions: false,
        mcp_servers: Vec::new(),
        usage_sources: Vec::new(),
        resume_supported: None,
    }
}

#[test]
fn rt_transport_copilot_open_driver_constructs_without_rpc() {
    let process = production_process();
    let channel = production_channel(&process);
    let _driver = open_acp_driver(channel, &driver_options()).expect("ACP construction succeeds");
}

#[test]
fn rt_transport_copilot_open_transport_constructs_without_rpc() {
    let process = production_process();
    let (_graph, policy) = production_policy();
    let _transport = open_acp_transport(
        process,
        BTreeMap::new(),
        policy,
        Arc::new(held_value_registry()),
        session_config(vec!["/ref/game".to_string()], BTreeMap::new()),
        Box::new(|_| {}),
    )
    .expect("ACP construction succeeds");
}

#[test]
fn rt_transport_copilot_transport_invalid_root() {
    let process = production_process();
    let (_graph, policy) = production_policy();
    let error = match open_acp_transport(
        process,
        BTreeMap::new(),
        policy,
        Arc::new(held_value_registry()),
        session_config(vec!["relative/root".to_string()], BTreeMap::new()),
        Box::new(|_| {}),
    ) {
        Err(error) => error,
        Ok(_) => panic!("invalid root must fail before spawn"),
    };
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&error), "invalid_read_root");
}

#[test]
fn rt_transport_copilot_transport_invalid_credential() {
    let process = production_process();
    let (_graph, policy) = production_policy();
    let config = session_config(
        vec!["/ref/game".to_string()],
        BTreeMap::from([(
            "RT_ACP_TEST_CREDENTIAL".to_string(),
            "RT_ACP_TEST_CREDENTIAL_SOURCE".to_string(),
        )]),
    );
    let error = match open_acp_transport(
        process,
        BTreeMap::new(),
        policy,
        Arc::new(held_value_registry()),
        config,
        Box::new(|_| {}),
    ) {
        Err(error) => error,
        Ok(_) => panic!("missing credential source must fail before spawn"),
    };
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&error), "credential_env_missing");
}

/// An unknown selected-account login refuses the ACP open with a stable
/// reason instead of silently using the ambient login. Fails before any
/// spawn, so no agent process is needed.
#[test]
fn sr_wf_failover_acp_unknown_account_login_refused() {
    let cancel_ref = "cancel-test";
    let process = production_process()
        .with_launch_cancellation(
            cancel_ref,
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        )
        .expect("production process accepts a cancellation binding");
    let (_graph, policy) = production_policy();
    let adapter = open_acp_transport(
        process,
        BTreeMap::new(),
        policy,
        Arc::new(held_value_registry()),
        session_config(vec!["/ref/game".to_string()], BTreeMap::new()),
        Box::new(|_| {}),
    )
    .expect("ACP construction succeeds");
    let missing = std::env::temp_dir().join(format!(
        "wefton-failover-login-{}-missing",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&missing);
    let request = RuntimeOpenRequest {
        account_login_ref: Some(missing.to_string_lossy().into_owned()),
        retained_backend: None,
        prepared_windows_muse: None,
        scope: LaunchScope {
            project_id: "project".into(),
            agent_id: "agent".into(),
            session_id: "session".into(),
            mode: RuntimeWriteAccess::Read,
        },
        runtime_id: "github.copilot".into(),
        mode: "default".into(),
        plugin_version: "1".into(),
        model: None,
        effort: None,
        write_access: RuntimeWriteAccess::Read,
        cwd: std::env::temp_dir(),
        deadline: TurnDeadline {
            expires_at: Instant::now() + Duration::from_secs(60),
            cleanup_budget: Duration::from_secs(3),
        },
        cancellation_ref: cancel_ref.into(),
        session_id: None,
        compact: false,
    };
    let error = adapter.open_runtime(&request).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(
        reason_of(&error),
        "runtime_account_login_unknown",
        "stable refusal reason"
    );
}

#[test]
fn rt_transport_copilot_no_test_doubles() {
    let process = production_process();
    let (_graph, policy) = production_policy();
    let policy_error = policy.guard("rt-copilot-capability-check").unwrap_err();
    assert_eq!(policy_error.code, ErrorCode::NotFound);
    assert_eq!(policy_error.message, "service slot Policy is not bound");

    let channel = production_channel(&process);
    let deadline = TurnDeadline {
        expires_at: Instant::now() + Duration::from_secs(60),
        cleanup_budget: Duration::from_secs(5),
    };
    let exit = channel.wait_exit(&deadline);
    let exit = exit.expect("production channel observes the list-only child's exit");
    assert_eq!(exit.exit_code, Some(0));
    assert_eq!(exit.signal, None);

    let driver = open_acp_driver(channel, &driver_options()).expect("ACP construction succeeds");
    let failure = driver
        .start_session(std::path::Path::new("/tmp"), &[])
        .unwrap_err();
    assert_eq!(reason_of(&failure), "process_exited");
    let _transport = open_acp_transport(
        process,
        BTreeMap::new(),
        policy,
        Arc::new(held_value_registry()),
        session_config(vec!["/ref/game".to_string()], BTreeMap::new()),
        Box::new(|_| {}),
    )
    .expect("ACP transport construction succeeds");
}

#[cfg(target_os = "linux")]
mod harness;

#[cfg(target_os = "linux")]
mod rt05_mcp;

#[cfg(target_os = "linux")]
mod sr_wf_failover_login;

#[cfg(target_os = "linux")]
mod live {
    use super::harness::{agent_args, bound, turn};
    use super::*;
    use std::path::Path;
    use wefton_foundation::core_error::JsonValue;
    use wefton_transports::acp_driver::AcpDriver;
    use wefton_transports::event_queue::{DriverEvent, DriverEventKind, EventQueue, next_event};

    fn subprocess_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    fn agent(mode: &str) -> Box<dyn AcpDriver> {
        let channel = spawn_rpc_client(
            production_process(),
            &ProcessSpawnRequest {
                command: "/usr/bin/python3".into(),
                argv: agent_args(mode),
                cwd: std::env::temp_dir(),
                environment: BTreeMap::new(),
                controls: SpawnControls::none(),
                deadline: PlatformDeadline {
                    operation_id: format!("acp-fixture-{mode}"),
                    phase: "spawn".into(),
                    remaining_ms: 5_000,
                    absolute_not_after_utc: None,
                    clock_evidence: ClockEvidence::Unconfirmed,
                },
            },
            &RpcClientOptions {
                request_timeout_ms: 5_000,
                drain_timeout_ms: 1_000,
            },
            Box::new(|_| {}),
            Box::new(|_| {}),
        )
        .unwrap();
        open_acp_driver(channel, &driver_options()).unwrap()
    }

    fn start(driver: &dyn AcpDriver) -> String {
        driver.start_session(Path::new("/tmp"), &[]).unwrap()
    }

    fn event(queue: &EventQueue<DriverEvent>) -> DriverEvent {
        next_event(queue, Instant::now() + Duration::from_secs(60)).unwrap()
    }

    fn field<'a>(value: &'a JsonValue, key: &str) -> &'a JsonValue {
        let JsonValue::Object(fields) = value else {
            panic!("object expected")
        };
        &fields[key]
    }

    fn string(value: &str) -> JsonValue {
        JsonValue::String(value.into())
    }

    #[test]
    fn acp_unsolicited_response_and_unknown_updates_are_ignored() {
        let _lock = subprocess_lock();
        let driver = agent("unsolicited");
        let id = start(driver.as_ref());
        let queue = driver.subscribe(&id).unwrap();
        let accepted = driver.send_turn(&id, "fixture").unwrap();
        let update = event(&queue);
        assert_eq!(update.turn_id.as_deref(), Some(accepted.turn_id.as_str()));
        assert_eq!(
            field(field(&update.data.unwrap(), "update"), "sessionUpdate"),
            &string("agent_message_chunk")
        );
        let completed = event(&queue);
        assert_eq!(completed.kind, DriverEventKind::TurnCompleted);
        assert_eq!(
            field(&completed.data.unwrap(), "stopReason"),
            &string("end_turn")
        );
        assert_eq!(
            driver.ignored_responses(),
            (1, Some(string("skills-reload")))
        );
    }

    #[test]
    fn acp_cancel_finalizes_pending_and_running_tools() {
        let _lock = subprocess_lock();
        let driver = agent("cancel");
        let id = start(driver.as_ref());
        let queue = driver.subscribe(&id).unwrap();
        let accepted = driver.send_turn(&id, "fixture").unwrap();
        assert_eq!(event(&queue).kind, DriverEventKind::SessionUpdate);
        assert_eq!(event(&queue).kind, DriverEventKind::SessionUpdate);
        driver.cancel(&accepted.turn_id).unwrap();
        for tool in ["first", "second"] {
            let closed = event(&queue);
            assert_eq!(closed.kind, DriverEventKind::SessionUpdate);
            let data = closed.data.unwrap();
            let update = field(&data, "update");
            assert_eq!(field(update, "toolCallId"), &string(tool));
            assert_eq!(field(update, "status"), &string("cancelled"));
        }
        let terminal = event(&queue);
        assert_eq!(terminal.kind, DriverEventKind::TurnCompleted);
        assert_eq!(
            field(&terminal.data.unwrap(), "stopReason"),
            &string("cancelled")
        );
    }

    #[test]
    fn acp_authentication_error_preserves_rpc_evidence() {
        let _lock = subprocess_lock();
        let driver = agent("auth");
        let error = driver.start_session(Path::new("/tmp"), &[]).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert!(error.message.contains("authentication error"));
        assert_eq!(
            error.details.get("message"),
            Some(&string("Login required"))
        );
    }

    #[test]
    fn acp_unknown_model_error_keeps_classifiable_message() {
        let _lock = subprocess_lock();
        for (mode, message) in [
            ("model", "Unknown model: fixture"),
            ("params", "thinking level not offered"),
        ] {
            let driver = agent(mode);
            let error = driver.start_session(Path::new("/tmp"), &[]).unwrap_err();
            assert_eq!(error.message, message);
            assert_eq!(reason_of(&error), "json_rpc_error");
        }
    }

    #[test]
    fn acp_exit_surfaces_prompt_error_and_reaps() {
        let _lock = subprocess_lock();
        let driver = agent("crash");
        let id = start(driver.as_ref());
        let queue = driver.subscribe(&id).unwrap();
        driver.send_turn(&id, "fixture").unwrap();
        let failed = event(&queue);
        assert_eq!(failed.kind, DriverEventKind::TurnFailed);
        let payload = failed.data.unwrap();
        assert_eq!(
            field(&payload, "message"),
            &string("ACP agent process exited before answering session/prompt (exit 23)")
        );
        assert_eq!(
            field(field(&payload, "details"), "reason"),
            &string("process_exited")
        );
        assert!(!Path::new("/proc").join(&id).exists());
    }

    #[test]
    fn acp_permission_request_is_rejected_over_stdio() {
        let _lock = subprocess_lock();
        let driver = agent("permission");
        let id = start(driver.as_ref());
        let queue = driver.subscribe(&id).unwrap();
        driver.send_turn(&id, "fixture").unwrap();
        let terminal = event(&queue);
        assert_eq!(terminal.kind, DriverEventKind::TurnCompleted);
        assert_eq!(
            field(&terminal.data.unwrap(), "stopReason"),
            &string("end_turn")
        );
    }

    #[test]
    fn acp_load_and_prompt_share_the_initialized_child() {
        let _lock = subprocess_lock();
        let driver = agent("normal");
        let _original = start(driver.as_ref());
        let id = driver
            .resume_session("existing", Path::new("/tmp"), &[])
            .unwrap();
        assert_eq!(id, "existing");
        let queue = driver.subscribe(&id).unwrap();
        driver.send_turn(&id, "fixture").unwrap();
        assert_eq!(event(&queue).kind, DriverEventKind::SessionUpdate);
        assert_eq!(event(&queue).kind, DriverEventKind::TurnCompleted);
    }

    #[test]
    fn acp_drop_reaps_a_child_with_an_inflight_prompt() {
        let _lock = subprocess_lock();
        let driver = agent("hang");
        let id = start(driver.as_ref());
        let queue = driver.subscribe(&id).unwrap();
        driver.send_turn(&id, "fixture").unwrap();
        assert_eq!(event(&queue).kind, DriverEventKind::SessionUpdate);
        drop(driver);
        assert!(!Path::new("/proc").join(id).exists());
    }

    #[test]
    fn quotahold2_grok_rpc_data_and_notification_keep_the_draft() {
        use wefton_contracts::turn_contract::{FailureClass, TurnStatus};
        let _lock = subprocess_lock();
        for fixture in ["quotahold2_grok_frames", "quotahold2_grok_rpc"] {
            let (_graph, transport, request) =
                super::harness::unopened_adapter(fixture, "xai.grok", vec![], []);
            let session = transport.open_runtime(&request).unwrap();
            let result = transport.send_turn(&turn(&session), &mut |_| {}).unwrap();
            assert_eq!(result.status, TurnStatus::Failed);
            assert_eq!(result.failure_class, Some(FailureClass::QuotaExhausted));
            assert_eq!(result.reply.as_deref(), Some("Draft kept"));
            assert!(result.failure_detail.as_deref().unwrap().contains("Weekly usage limit reached."));
            assert!(result.quota_windows.is_empty(), "rounded prose is not an exact reset");
        }
    }

    #[test]
    fn quotahold2_copilot_acp_text_alone_is_an_answer() {
        use wefton_contracts::turn_contract::TurnStatus;
        let _lock = subprocess_lock();
        let (_graph, transport, request) =
            super::harness::unopened_adapter("quotahold2_copilot_answer", "github.copilot", vec![], []);
        let session = transport.open_runtime(&request).unwrap();
        let result = transport.send_turn(&turn(&session), &mut |_| {}).unwrap();
        assert_eq!(result.status, TurnStatus::Completed);
        assert!(result.reply.as_deref().unwrap().contains("You have exceeded your monthly quota"));
        assert_eq!(result.failure_class, None);
    }

    fn adapter(
        mode: &str,
    ) -> (
        ServiceGraph,
        wefton_transports::acp_driver::AcpTransport,
        String,
    ) {
        use wefton_execution_ports::transport::TransportPort;
        let (graph, adapter, request) = transport_fixture(mode);
        let id = adapter.open_runtime(&request).unwrap();
        (graph, adapter, id)
    }

    fn transport_fixture(
        mode: &str,
    ) -> (
        ServiceGraph,
        wefton_transports::acp_driver::AcpTransport,
        wefton_execution_ports::transport::RuntimeOpenRequest,
    ) {
        super::harness::unopened_adapter(mode, "acp", vec![], [])
    }

    mod rt04_effort;

    #[test]
    fn acp_transport_reports_tool_label_output_and_cancellation_in_order() {
        use wefton_contracts::turn_contract::TurnEventKind;
        use wefton_execution_ports::transport::TransportPort;
        let _lock = subprocess_lock();
        let (_graph, adapter, id) = adapter("tool_progress");
        let mut facts = Vec::new();
        adapter
            .send_turn(&turn(&id), &mut |event| match event.event {
                TurnEventKind::Progress {
                    detail: JsonValue::Object(fields),
                } if fields.get("activity_id") == Some(&string("build")) => {
                    if fields.get("kind") == Some(&string("tool_label")) {
                        assert_eq!(fields.get("label"), Some(&string("execute")));
                    }
                    facts.push(fields["kind"].clone());
                }
                TurnEventKind::ToolStart { activity_id } if activity_id == "build" => {
                    facts.push(string("start"))
                }
                TurnEventKind::ToolEnd { activity_id } if activity_id == "build" => {
                    facts.push(string("end"))
                }
                _ => {}
            })
            .unwrap();
        assert_eq!(
            facts,
            ["tool_label", "start", "tool_output", "end"].map(string)
        );
    }

    #[test]
    fn acp_transport_streams_text_and_completes() {
        let _lock = subprocess_lock();
        use wefton_execution_ports::transport::TransportPort;
        let (_graph, adapter, id) = adapter("normal");
        let mut events = Vec::new();
        let result = adapter
            .send_turn(&turn(&id), &mut |event| events.push(event.event))
            .unwrap();
        assert!(result.ok);
        assert_eq!(result.reply.as_deref(), Some("fixture reply"));
        assert_eq!(events.len(), 3);
        drop(adapter);
        assert!(!Path::new("/proc").join(id).exists());
    }

    #[test]
    fn acp_cancel_timeout_reaps_unresponsive_child() {
        let _lock = subprocess_lock();
        use wefton_contracts::turn_contract::{
            CancellationReason, CancellationRequest, TurnEventKind,
        };
        use wefton_execution_ports::transport::TransportPort;
        let (_graph, adapter, id) = adapter("hang");
        std::thread::scope(|scope| {
            let request = turn(&id);
            let (seen, receive) = std::sync::mpsc::channel();
            let driver = &adapter;
            let worker = scope.spawn(move || {
                driver.send_turn(&request, &mut |event| {
                    if matches!(event.event, TurnEventKind::Progress { .. }) {
                        let _ = seen.send(());
                    }
                })
            });
            receive.recv_timeout(Duration::from_secs(60)).unwrap();
            let error = adapter
                .interrupt(&CancellationRequest {
                    caller: None,
                    turn_id: "fixture-turn".into(),
                    revision: 1,
                    reason: CancellationReason {
                        reason: "fixture".into(),
                    },
                    deadline: bound(100),
                })
                .unwrap_err();
            assert_eq!(reason_of(&error), "cancel_timeout");
            assert!(worker.join().unwrap().is_err());
        });
        assert!(!Path::new("/proc").join(id).exists());
    }

    #[test]
    fn acp_panic_in_event_consumer_reaps_child() {
        let _lock = subprocess_lock();
        use wefton_contracts::turn_contract::TurnEventKind;
        use wefton_execution_ports::transport::TransportPort;
        let (_graph, adapter, id) = adapter("hang");
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = adapter.send_turn(&turn(&id), &mut |event| {
                    if matches!(event.event, TurnEventKind::Progress { .. }) {
                        panic!("fixture consumer");
                    }
                });
            }))
            .is_err()
        );
        assert!(!Path::new("/proc").join(id).exists());
    }
}
