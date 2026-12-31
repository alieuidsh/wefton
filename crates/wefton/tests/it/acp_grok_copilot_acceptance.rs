//! ACCEPTANCE:
//!
//! Sign-in, recovery and steering against the fake ACP program speaking
//! the real answers of Grok Build 2.0.21 and Copilot CLI 1.0.127,
//! including authMethods, the -32000 errors, the two cached_token
//! steps, session options, and steering.
#![cfg(all(target_os = "linux", feature = "test-runtime"))]
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use wefton_contracts::platform_tree_records::TreeCloseMode;
use wefton_contracts::proto_vocab::ContextPolicy;
use wefton_contracts::steer::{SteerRequest, SteerStatus};
use wefton_contracts::turn_contract::{
    CancellationReason, CancellationRequest, CloseRequest, TurnDeadline, TurnRequest, TurnStatus,
    default_turn_timeouts,
};
use wefton_execution_ports::process::ProcessPort;
use wefton_execution_ports::transport::{
    LaunchScope, RuntimeOpenRequest, RuntimeWriteAccess, TransportPort,
};
use wefton_feature_ports::compose::{ServiceGraph, service_graph, service_handles};
use wefton_feature_ports::policy::PolicyService;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_process::tree_supervision::native_tree_supervisor;
use wefton_transports::acp_driver::{
    AcpSessionConfig, AcpTransport, ModelVia, open_acp_transport, open_manifest_transport,
    steer_acceptance_window_ms,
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

fn reason_of(error: &WeftonError) -> &str {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason,
        _ => "",
    }
}

fn trace_lines(path: &PathBuf) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn wait_for_trace(path: &PathBuf, method: &str) {
    let end = Instant::now() + Duration::from_secs(60);
    while Instant::now() < end {
        if trace_lines(path).iter().any(|line| line == method) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("trace never saw {method}: {:?}", trace_lines(path));
}

struct Fixture {
    _graph: Option<ServiceGraph>,
    adapter: AcpTransport,
    trace: PathBuf,
    cancel_ref: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.trace);
    }
}

fn open_request(cancel_ref: &str, name: &str) -> RuntimeOpenRequest {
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
        cancellation_ref: cancel_ref.into(),
        session_id: None,
        compact: false,
    }
}

/// Plain transport (no manifest): the auth flows are advertisement-driven.
fn fixture(name: &str, scenario: &str) -> Fixture {
    let graph = service_graph(1).expect("service graph builds");
    let policy: Arc<dyn PolicyService> = Arc::new(service_handles(&graph));
    let trace = std::env::temp_dir().join(format!(
        "wefton-fake-acp-{name}-{}.trace",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&trace);
    // The child env allowlist rejects WEFTON_* keys, so the trace path
    // rides along as an argument (the fake also reads trace=<path>).
    let parent: BTreeMap<String, String> = BTreeMap::new();
    let env_from: BTreeMap<String, String> = BTreeMap::new();
    let cancel_ref = format!("acp-vendor-{name}");
    let process: Arc<dyn wefton_execution_ports::process::ProcessPort> =
        native_tree_supervisor(false)
            .with_launch_cancellation(
                &cancel_ref,
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
            )
            .expect("production process accepts a cancellation binding");
    let config = AcpSessionConfig {
        command: fake_bin().to_string_lossy().into_owned(),
        argv: vec![scenario.into(), format!("trace={}", trace.display())],
        cwd: std::env::temp_dir(),
        env_from,
        env_literals: BTreeMap::new(),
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
        usage_sources: Vec::new(),
        resume_supported: None,
    };
    let adapter = open_acp_transport(
        process,
        parent,
        policy,
        Arc::new(wefton_foundation::redact::held_value_registry()),
        config,
        Box::new(|_| {}),
    )
    .expect("ACP transport constructs");
    Fixture {
        _graph: Some(graph),
        adapter,
        trace,
        cancel_ref,
    }
}

/// Manifest transport over a real embedded manifest whose command points
/// at the fake: session options and the steer gate run for real.
fn manifest_fixture(name: &str, runtime_id: &str, scenario: &str, extra: &[&str]) -> Fixture {
    let trace = std::env::temp_dir().join(format!(
        "wefton-fake-acp-{name}-{}.trace",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&trace);
    let mut manifest = wefton_transports::acp_manifest::manifest_for(runtime_id).unwrap();
    let mut argv = vec![scenario.into(), format!("trace={}", trace.display())];
    argv.extend(extra.iter().map(|arg| arg.to_string()));
    manifest.launch.command = fake_bin().to_string_lossy().into_owned();
    manifest.launch.args = argv;
    let cancel_ref = format!("acp-vendor-{name}");
    let process: Arc<dyn wefton_execution_ports::process::ProcessPort> =
        native_tree_supervisor(false)
            .with_launch_cancellation(
                &cancel_ref,
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
            )
            .expect("production process accepts a cancellation binding");
    let mut request = open_request(&cancel_ref, name);
    request.runtime_id = runtime_id.into();
    request.mode = "acp".into();
    let adapter = open_manifest_transport(process, &request, manifest, None, Box::new(|_| {}))
        .expect("manifest transport constructs");
    Fixture {
        _graph: None,
        adapter,
        trace,
        cancel_ref,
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
        cancellation_ref: "acp-vendor-cancel".into(),
    }
}

#[test]
fn grok_cached_token_two_steps_open_the_session() {
    let fx = fixture("grok-auth", "grok_auth");
    let mut open = open_request(&fx.cancel_ref, "grok-auth");
    open.runtime_id = "xai.grok".into();
    let id = fx.adapter.open_runtime(&open).expect("cached_token opens");
    // The two steps, in order: session/new asks (-32000), authenticate
    // spends cached_token, session/new runs again.
    assert_eq!(
        trace_lines(&fx.trace),
        vec!["initialize", "session/new", "authenticate", "session/new"]
    );
    assert_eq!(
        fx.adapter.session_models(&id),
        vec!["grok-4.7", "grok-4.6", "composer-2.5", "grok-4.5"]
    );
    let result = fx
        .adapter
        .send_turn(&turn_request(&id), &mut |_| {})
        .expect("turn completes");
    assert!(result.ok, "{result:?}");
    assert_eq!(result.status, TurnStatus::Completed);
}

#[test]
fn copilot_signed_out_surfaces_auth_required_without_authenticating() {
    let fx = fixture("copilot-signed-out", "copilot_signed_out");
    let mut open = open_request(&fx.cancel_ref, "copilot-signed-out");
    open.runtime_id = "github.copilot".into();
    let error = fx
        .adapter
        .open_runtime(&open)
        .expect_err("signed-out copilot refuses to open");
    assert_eq!(reason_of(&error), "acp_auth_required");
    // No self-completing method is advertised, so the driver never sends
    // `authenticate`: no terminal login starts from a turn.
    assert_eq!(trace_lines(&fx.trace), vec!["initialize", "session/new"]);
}

#[test]
fn copilot_session_lists_come_from_session_new() {
    let fx = fixture("copilot-auth", "copilot_auth");
    let mut open = open_request(&fx.cancel_ref, "copilot-auth");
    open.runtime_id = "github.copilot".into();
    let id = fx.adapter.open_runtime(&open).expect("copilot opens");
    let models = fx.adapter.session_models(&id);
    // The real list carries `auto` twice; the catalog keeps it once.
    assert_eq!(models.len(), 17);
    assert_eq!(models[0], "claude-sonnet-5.5");
    assert_eq!(models.iter().filter(|m| m.as_str() == "auto").count(), 1);
    for id in ["gpt-6.1-terra", "grok-4.7", "kimi-k3.1-pro", "auto"] {
        assert!(models.contains(&id.to_owned()), "{id} in {models:?}");
    }
    let result = fx
        .adapter
        .send_turn(&turn_request(&id), &mut |_| {})
        .expect("turn completes");
    assert!(result.ok, "{result:?}");
}

#[test]
fn copilot_live_effort_levels_rule_after_the_first_answer() {
    let fx = manifest_fixture("copilot-levels", "github.copilot", "copilot_levels", &[]);
    let mut open = open_request(&fx.cancel_ref, "copilot-levels");
    open.runtime_id = "github.copilot".into();
    open.mode = "acp".into();
    // Before the first answer the profile numbers rule: a live-only
    // level refuses at open.
    open.effort = Some("ultra".into());
    let error = fx
        .adapter
        .open_runtime(&open)
        .expect_err("live-only level refuses before the first answer");
    assert_eq!(reason_of(&error), "invalid_effort");
    open.effort = None;
    let id = fx.adapter.open_runtime(&open).expect("copilot opens");
    assert_eq!(
        fx.adapter.session_efforts(&id),
        ["minimal", "low", "medium", "high", "xhigh", "ultra"]
    );
    // After the first answer the live list rules, profile or not.
    let mut turn = turn_request(&id);
    turn.effort = Some("ultra".into());
    let result = fx
        .adapter
        .send_turn(&turn, &mut |_| {})
        .expect("live-only level turns");
    assert!(result.ok, "{result:?}");
    let mut turn = turn_request(&id);
    turn.effort = Some("bogus".into());
    let error = fx
        .adapter
        .send_turn(&turn, &mut |_| {})
        .expect_err("unknown level refuses");
    assert_eq!(reason_of(&error), "invalid_effort");
}

#[test]
fn grok_session_model_uses_the_real_option() {
    let fx = manifest_fixture("grok-model", "xai.grok", "grok_auth", &[]);
    let mut open = open_request(&fx.cancel_ref, "grok-model");
    open.runtime_id = "xai.grok".into();
    open.mode = "acp".into();
    open.model = wefton_contracts::wire_model::WireModelId::resolve(
        open.runtime_id.as_str(),
        &[],
        Some("grok-4.6"),
    );
    let id = fx.adapter.open_runtime(&open).expect("grok opens");
    let result = fx
        .adapter
        .send_turn(&turn_request(&id), &mut |_| {})
        .expect("turn completes");
    let reply = result.reply.as_deref().unwrap_or_default();
    let echoed: serde_json::Value = serde_json::from_str(reply).expect("config echo");
    assert!(
        echoed["config"]
            .as_array()
            .is_some_and(|calls| calls.iter().any(|call| {
                call["method"] == "session/set_config_option"
                    && call["params"]["configId"] == "model"
                    && call["params"]["value"] == "grok-4.6"
            })),
        "{reply}"
    );
}

#[test]
fn copilot_session_model_and_effort_use_the_real_options() {
    let fx = manifest_fixture("copilot-options", "github.copilot", "copilot_auth", &[]);
    let mut open = open_request(&fx.cancel_ref, "copilot-options");
    open.runtime_id = "github.copilot".into();
    open.mode = "acp".into();
    open.model = wefton_contracts::wire_model::WireModelId::resolve(
        open.runtime_id.as_str(),
        &[],
        Some("claude-sonnet-5.5"),
    );
    open.effort = Some("medium".into());
    let id = fx.adapter.open_runtime(&open).expect("copilot opens");
    let result = fx
        .adapter
        .send_turn(&turn_request(&id), &mut |_| {})
        .expect("turn completes");
    let reply = result.reply.as_deref().unwrap_or_default();
    let echoed: serde_json::Value = serde_json::from_str(reply).expect("config echo");
    let calls = echoed["config"].as_array().cloned().unwrap_or_default();
    for (key, value) in [
        ("model", "claude-sonnet-5.5"),
        ("reasoning_effort", "medium"),
    ] {
        assert!(
            calls.iter().any(|call| {
                call["method"] == "session/set_config_option"
                    && call["params"]["configId"] == key
                    && call["params"]["value"] == value
            }),
            "{key} in {reply}"
        );
    }
}

#[test]
fn copilot_steer_injects_into_the_running_turn() {
    let fx = manifest_fixture(
        "copilot-steer",
        "github.copilot",
        "copilot_auth",
        &["leave-pending"],
    );
    let mut open = open_request(&fx.cancel_ref, "copilot-steer");
    open.runtime_id = "github.copilot".into();
    open.mode = "acp".into();
    let id = fx.adapter.open_runtime(&open).expect("copilot opens");
    let request = turn_request(&id);
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| fx.adapter.send_turn(&request, &mut |_| {}));
        wait_for_trace(&fx.trace, "session/prompt");
        let outcome = fx
            .adapter
            .steer(&SteerRequest {
                runtime_session_id: id.clone(),
                text: "steer sentence".into(),
                expected_turn_id: Some("fixture-turn".into()),
            })
            .expect("steer answers");
        assert_eq!(outcome.status, SteerStatus::Accepted);
        assert_eq!(outcome.turn_id.as_deref(), Some("fixture-turn"));
        // The steered turn still ends through the normal cancel path.
        let interrupted = fx
            .adapter
            .interrupt(&CancellationRequest {
                caller: None,
                turn_id: "fixture-turn".into(),
                revision: 1,
                reason: CancellationReason {
                    reason: "acp-vendor".into(),
                },
                deadline: bound(5_000),
            })
            .expect("interrupt of the steered turn succeeds");
        assert_eq!(interrupted.status, TurnStatus::Cancelled);
        let result = worker.join().expect("worker joins").expect("turn result");
        assert_eq!(result.status, TurnStatus::Cancelled);
    });
    assert!(
        trace_lines(&fx.trace).contains(&"_session/steering".to_owned()),
        "{:?}",
        trace_lines(&fx.trace)
    );
}

#[test]
fn copilot_steer_without_a_running_turn_stays_queued() {
    let fx = manifest_fixture("copilot-steer-idle", "github.copilot", "copilot_auth", &[]);
    let mut open = open_request(&fx.cancel_ref, "copilot-steer-idle");
    open.runtime_id = "github.copilot".into();
    open.mode = "acp".into();
    let id = fx.adapter.open_runtime(&open).expect("copilot opens");
    let outcome = fx
        .adapter
        .steer(&SteerRequest {
            runtime_session_id: id.clone(),
            text: "steer sentence".into(),
            expected_turn_id: None,
        })
        .expect("steer answers");
    assert_eq!(outcome.status, SteerStatus::NotActive);
    // The driver attempted the extension call; the agent answered
    // promptRequired, so the sentence stays queued for the next turn.
    assert!(
        trace_lines(&fx.trace).contains(&"_session/steering".to_owned()),
        "{:?}",
        trace_lines(&fx.trace)
    );
}

#[test]
fn steer_never_blocks_drain_on_the_session_slot() {
    // The agent holds the steering call until the release file
    // appears; the file never appears. Drain must still go through
    // at once instead of waiting out the 30 s steering call.
    let release = std::env::temp_dir().join(format!(
        "wefton-steer-release-{}-{}.flag",
        std::process::id(),
        "drain"
    ));
    let _ = std::fs::remove_file(&release);
    let hang = format!("hang-steering={}", release.display());
    let fx = manifest_fixture(
        "copilot-steer-drain",
        "github.copilot",
        "copilot_auth",
        &["leave-pending", hang.as_str()],
    );
    let mut open = open_request(&fx.cancel_ref, "copilot-steer-drain");
    open.runtime_id = "github.copilot".into();
    open.mode = "acp".into();
    let id = fx.adapter.open_runtime(&open).expect("copilot opens");
    let request = turn_request(&id);
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| fx.adapter.send_turn(&request, &mut |_| {}));
        wait_for_trace(&fx.trace, "session/prompt");
        let steer = scope.spawn(|| {
            fx.adapter.steer(&SteerRequest {
                runtime_session_id: id.clone(),
                text: "steer sentence".into(),
                expected_turn_id: Some("fixture-turn".into()),
            })
        });
        wait_for_trace(&fx.trace, "_session/steering");
        let started = Instant::now();
        let drained = fx.adapter.drain(&CloseRequest {
            runtime_session_id: id.clone(),
            mode: TreeCloseMode::Cancel,
            deadline: bound(10_000),
        });
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "drain waited out the steering call: {:?}",
            started.elapsed()
        );
        assert!(!release.exists(), "steering never answered");
        let _ = drained;
        // The orphaned steering call refuses on the dead process.
        let outcome = steer.join().expect("steer joins").expect("steer answers");
        assert_eq!(outcome.status, SteerStatus::Refused);
        let _ = worker.join().expect("worker joins");
    });
    let _ = std::fs::remove_file(&release);
}

#[test]
fn grok_steer_is_refused_without_advertisement() {
    let fx = manifest_fixture("grok-steer", "xai.grok", "grok_auth", &[]);
    let mut open = open_request(&fx.cancel_ref, "grok-steer");
    open.runtime_id = "xai.grok".into();
    open.mode = "acp".into();
    let id = fx.adapter.open_runtime(&open).expect("grok opens");
    let result = fx
        .adapter
        .send_turn(&turn_request(&id), &mut |_| {})
        .expect("turn completes");
    assert!(result.ok, "{result:?}");
    let outcome = fx
        .adapter
        .steer(&SteerRequest {
            runtime_session_id: id.clone(),
            text: "steer sentence".into(),
            expected_turn_id: None,
        })
        .expect("steer answers");
    assert_eq!(outcome.status, SteerStatus::Refused);
    assert!(
        !trace_lines(&fx.trace).contains(&"_session/steering".to_owned()),
        "grok never sees a steering call: {:?}",
        trace_lines(&fx.trace)
    );
}

/// The discovery question, with the fake in place of the sandboxed program.
fn grok_probe(scenario: &str) -> Result<wefton_transports::acp_driver::ProbeCatalog, WeftonError> {
    let fx = manifest_fixture(&format!("probe-{scenario}"), "xai.grok", scenario, &[]);
    let manifest = wefton_transports::acp_manifest::manifest_for("xai.grok").unwrap();
    let mut request = open_request(&fx.cancel_ref, scenario);
    request.runtime_id = "xai.grok".into();
    request.mode = "acp".into();
    let process: Arc<dyn wefton_execution_ports::process::ProcessPort> =
        native_tree_supervisor(false)
            .with_launch_cancellation(
                &fx.cancel_ref,
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
            )
            .expect("cancellation binding");
    wefton_transports::acp_driver::open_catalog_probe(process, &request, &manifest, |env, _| {
        Ok((
            fake_bin().to_string_lossy().into_owned(),
            vec![scenario.into()],
            env.clone(),
            wefton_execution_ports::process::SpawnControls::default(),
        ))
    })
}

fn levels_of(scenario: &str, model: &str) -> Vec<String> {
    let answer = grok_probe(scenario).expect("probe answers");
    println!("probe answer: {answer:?}");
    let (.., per_model, _) = answer;
    per_model
        .into_iter()
        .find(|(name, _)| name == model)
        .map(|(_, levels)| levels)
        .expect("model asked")
}

#[test]
fn grok_levels_are_asked_per_model() {
    // One account is offered one level, another four; other models none.
    assert_eq!(levels_of("grok_levels_medium", "grok-4.7"), ["medium"]);
    assert_eq!(
        levels_of("grok_levels_many", "grok-4.7"),
        ["low", "medium", "high", "xhigh"]
    );
    assert!(levels_of("grok_levels_many", "grok-4.6").is_empty());
    // Any other refusal: unknown, and the question fails so the old list stays.
    let error = grok_probe("grok_levels_unknown").expect_err("unknown is no list");
    assert_eq!(reason_of(&error), "acp_effort_levels_unknown");
}

#[test]
fn grok_level_is_set_as_part_of_the_model_id() {
    let mut fx = manifest_fixture("grok-level-turn", "xai.grok", "grok_levels_many", &[]);
    // As the launch composes it: the manifest carries the stored list.
    let mut manifest = wefton_transports::acp_manifest::manifest_for("xai.grok").unwrap();
    manifest.effort.levels = vec!["low".into(), "high".into()];
    manifest.launch.command = fake_bin().to_string_lossy().into_owned();
    manifest.launch.args = vec!["grok_levels_many".into()];
    let mut open = open_request(&fx.cancel_ref, "grok-level-turn");
    open.runtime_id = "xai.grok".into();
    open.mode = "acp".into();
    open.model = wefton_contracts::wire_model::WireModelId::resolve(
        open.runtime_id.as_str(),
        &[],
        Some("grok-4.7"),
    );
    open.effort = Some("low".into());
    let process: Arc<dyn wefton_execution_ports::process::ProcessPort> =
        native_tree_supervisor(false)
            .with_launch_cancellation(
                &fx.cancel_ref,
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
            )
            .expect("cancellation binding");
    fx.adapter = open_manifest_transport(process, &open, manifest, None, Box::new(|_| {}))
        .expect("transport");
    let id = fx.adapter.open_runtime(&open).expect("opens with a level");
    let mut turn = turn_request(&id);
    turn.effort = Some("high".into());
    let reply = fx
        .adapter
        .send_turn(&turn, &mut |_| {})
        .expect("turn completes")
        .reply
        .unwrap_or_default();
    for value in ["grok-4.7-low", "grok-4.7-high"] {
        assert!(reply.contains(value), "{value} in {reply}");
    }
}
