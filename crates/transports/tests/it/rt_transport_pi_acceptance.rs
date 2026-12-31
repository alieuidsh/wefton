//! ACCEPTANCE:
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_contracts::turn_contract::TurnDeadline;
use wefton_execution_ports::process::{ProcessPort, ProcessSpawnRequest, SpawnControls};
use wefton_feature_ports::compose::{ServiceGraph, service_graph, service_handles};
use wefton_feature_ports::policy::PolicyService;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_foundation::redact::held_value_registry;
use wefton_process::tree_supervision::native_tree_supervisor;
use wefton_transports::acp_driver::{
    AcpDriverOptions, AcpSessionConfig, ModelVia, acp_protocol_version, cancellation_ack_bound_ms,
    max_buffered_updates, open_acp_driver, open_acp_transport, probe_report_ttl_ms,
    steer_acceptance_window_ms,
};
use wefton_transports::acp_permission::{
    PermissionGate, answer_permission, approval_decision_bound_ms,
};
use wefton_transports::pi_pi;
use wefton_transports::rpc_client::{RpcChannel, RpcClientOptions, spawn_rpc_client};

use crate::rt_transport_acp_common::*;

#[test]
fn rt_pi_protocol_constant() {
    assert_eq!(acp_protocol_version(), 1);
}

#[test]
fn rt_pi_buffer_constant() {
    assert_eq!(max_buffered_updates(), 1000);
}

#[test]
fn rt_pi_steer_window_constant() {
    assert_eq!(steer_acceptance_window_ms(), 250);
}

#[test]
fn rt_pi_cancel_bound_constant() {
    assert_eq!(cancellation_ack_bound_ms(), 10000);
}

#[test]
fn rt_pi_probe_ttl_constant() {
    assert_eq!(probe_report_ttl_ms(), 604800000);
}

#[test]
fn rt_pi_approval_bound_constant() {
    assert_eq!(approval_decision_bound_ms(), 300000);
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
            operation_id: "rt-pi-channel".to_string(),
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
        cwd: std::path::PathBuf::from("/tmp/rt-pi-fixture"),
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
fn rt_pi_open_driver_constructs_without_rpc() {
    let process = production_process();
    let channel = production_channel(&process);
    let _driver = open_acp_driver(channel, &driver_options()).expect("ACP construction succeeds");
}

#[test]
fn rt_pi_open_transport_constructs_without_rpc() {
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
fn rt_pi_config_invalid_root() {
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
fn rt_pi_config_invalid_credential() {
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

#[test]
fn rt_pi_answer_permission_deferred() {
    let (_graph, policy) = production_policy();
    let held = held_value_registry();
    let deadline = TurnDeadline {
        expires_at: Instant::now() + Duration::from_secs(60),
        cleanup_budget: Duration::from_secs(1),
    };
    let gate = PermissionGate {
        allow_all_permissions: false,
        write: false,
        permission_mode: None,
    };
    let error = match answer_permission(
        policy.as_ref(),
        &JsonValue::Object(BTreeMap::new()),
        &gate,
        &[],
        &held,
        &deadline,
    ) {
        Err(error) => error,
        Ok(_) => panic!("ACP approval integration is deferred in the first release"),
    };
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(reason_of(&error), "acp_approval_not_in_first_release");
}

#[test]
fn rt_pi_pi_one_shot_preserved() {
    let manifest = wefton_transports::session_oneshot::manifest_transport("pi.pi").unwrap();
    let driver = match manifest {
        JsonValue::Object(ref map) => match map.get("driver") {
            Some(JsonValue::String(driver)) => driver.clone(),
            other => panic!("pi manifest keeps a string driver, got {other:?}"),
        },
        other => panic!("pi manifest keeps an object transport, got {other:?}"),
    };
    assert_eq!(driver, "structured-cli");
    let error = pi_pi::not_logged_in_error();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "pi.pi API key is not configured");
}

struct CountingProcess {
    inner: Arc<dyn ProcessPort>,
    spawns: AtomicUsize,
}

impl ProcessPort for CountingProcess {
    fn wait_exit(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        deadline: &PlatformDeadline,
    ) -> Result<
        Option<wefton_execution_ports::process::ChildExit>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.wait_exit(tree, deadline)
    }
    fn spawn_detached(
        &self,
        request: &ProcessSpawnRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    > {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        self.inner.spawn_detached(request)
    }
    fn spawn(
        &self,
        request: &ProcessSpawnRequest,
    ) -> Result<
        wefton_execution_ports::process::ChildHandle,
        wefton_foundation::core_error::WeftonError,
    > {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        self.inner.spawn(request)
    }
    fn check_fresh_identity(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeLivenessResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.check_fresh_identity(request)
    }
    fn sample_activity(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<
        wefton_contracts::activity_event::ProcessActivitySample,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.sample_activity(tree)
    }
    fn close_tree(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.close_tree(request)
    }
}

#[test]
fn installed_pi_oxllm_not_in_first_release() {
    let process = Arc::new(CountingProcess {
        inner: production_process(),
        spawns: AtomicUsize::new(0),
    });
    let error = match wefton_transports::pi_pi::installed_pi_oxllm_dispatch(
        Arc::clone(&process) as Arc<dyn ProcessPort>
    ) {
        Err(error) => error,
        Ok(_) => panic!("installed pi/oxllm dispatch is deferred in the first release"),
    };
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(reason_of(&error), "pi_oxllm_not_in_first_release");
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
}

#[test]
fn rt_pi_no_test_doubles() {
    let process = production_process();
    let (_graph, policy) = production_policy();
    let policy_error = policy.guard("rt-pi-capability-check").unwrap_err();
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

#[test]
fn acp_profiles_are_available() {
    use wefton_transports::acp_profiles::{
        Effort, LoginMode, Mcp, ModelSwitch, SecondPrompt, profile_for,
    };
    let cases = [
        (
            "codex",
            SecondPrompt::Queue,
            Effort::SetConfigOption("reasoning_effort".into()),
            Mcp::Stdio,
            LoginMode::InPlace,
            LoginMode::InPlace,
        ),
        (
            "muse",
            SecondPrompt::Queue,
            Effort::RestartArg,
            Mcp::Http,
            LoginMode::InPlace,
            LoginMode::EnvKey,
        ),
        (
            "copilot",
            SecondPrompt::Replace,
            Effort::SetConfigOption("reasoning_effort".into()),
            Mcp::Stdio,
            LoginMode::InPlace,
            LoginMode::HandsOnHost,
        ),
        (
            "agy",
            SecondPrompt::Merge,
            Effort::SetConfigOption("thinking_level".into()),
            Mcp::Stdio,
            LoginMode::InPlace,
            LoginMode::HandsOnHost,
        ),
        (
            "grok",
            SecondPrompt::Queue,
            Effort::ModelSetting("reasoning_effort".into()),
            Mcp::Stdio,
            LoginMode::InPlace,
            LoginMode::HandsOnHost,
        ),
        (
            "pi",
            SecondPrompt::Queue,
            Effort::Mode,
            Mcp::None,
            LoginMode::EnvKey,
            LoginMode::EnvKey,
        ),
    ];
    for (id, second, effort, mcp, linux, windows) in cases {
        let p = profile_for(id).unwrap();
        assert_eq!(
            (
                p.second_prompt,
                p.effort,
                p.mcp,
                p.login_linux,
                p.login_windows,
                p.model_switch
            ),
            (
                second,
                effort,
                mcp,
                linux,
                windows,
                ModelSwitch::SetConfigOption("model".into())
            ),
            "{id}"
        );
    }
    assert!(profile_for("unknown").is_none());
}

fn acp_data() -> serde_json::Value {
    serde_json::Value::from(wefton_contracts::runtime_start::acp_profiles())
}

#[test]
fn rejects_unknown_key() {
    let mut data = acp_data();
    data[0]["extra"] = true.into();
    assert!(wefton_transports::acp_profiles::load_profiles(&data.to_string()).is_err());
}

#[test]
fn rejects_missing_field() {
    let mut data = acp_data();
    data[0].as_object_mut().unwrap().remove("id");
    assert!(wefton_transports::acp_profiles::load_profiles(&data.to_string()).is_err());
}

#[test]
fn rejects_bad_enum() {
    let mut data = acp_data();
    data[0]["mcp"] = "bad".into();
    assert!(wefton_transports::acp_profiles::load_profiles(&data.to_string()).is_err());
}

#[test]
fn rejects_empty_placeholder() {
    let mut data = acp_data();
    data[0]["launch"]["env"]["CODEX_PATH"] = "".into();
    assert!(wefton_transports::acp_profiles::load_profiles(&data.to_string()).is_err());
}
