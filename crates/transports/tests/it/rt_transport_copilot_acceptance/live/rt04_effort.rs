//! ACCEPTANCE:
use super::{reason_of, subprocess_lock, transport_fixture, turn};
use serde_json::{Value, json};
use wefton_execution_ports::transport::TransportPort;
use wefton_foundation::core_error::ErrorCode;

#[test]
fn cancelled_before_prompt_does_not_configure_or_send() {
    let _lock = subprocess_lock();
    let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (_graph, transport, mut open) = super::super::harness::unopened_adapter_with_cancel(
        "effort",
        "openai.codex",
        vec![],
        [],
        cancelled.clone(),
    );
    open.effort = Some("medium".into());
    let id = transport.open_runtime(&open).unwrap();
    cancelled.store(true, std::sync::atomic::Ordering::Release);
    let mut request = turn(&id);
    request.effort = Some("high".into());
    let mut accepted = false;
    let result = transport
        .send_turn_with_acceptance(
            &request,
            &mut |_| {
                accepted = true;
                Ok(())
            },
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(
        result.status,
        wefton_contracts::turn_contract::TurnStatus::Cancelled
    );
    assert!(!accepted);
    assert!(result.addressed_message_ids.is_empty());
}

#[test]
fn unbound_cancellation_ref_does_not_fail_turn() {
    let _lock = subprocess_lock();
    let (_graph, transport, request) = transport_fixture("normal");
    let id = transport.open_runtime(&request).unwrap();
    let mut request = turn(&id);
    request.cancellation_ref = "never-bound".into();
    let result = transport.send_turn(&request, &mut |_| {}).unwrap();
    assert!(result.ok, "turn with unbound ref must succeed: {result:?}");
    assert_eq!(result.reply.as_deref(), Some("fixture reply"));
}

fn config(id: &str, key: &str, value: &str) -> Value {
    json!([
        "session/set_config_option",
        {"sessionId": id, "configId": key, "value": value}
    ])
}

fn mode(id: &str, value: &str) -> Value {
    json!(["session/set_mode", {"sessionId": id, "modeId": value}])
}

fn prompt(transport: &dyn TransportPort, id: &str, effort: Option<&str>) -> Value {
    let mut request = turn(id);
    request.effort = effort.map(str::to_owned);
    let reply = transport.send_turn(&request, &mut |_| {}).unwrap();
    assert!(reply.ok);
    assert_eq!(reply.runtime_session_id, id);
    serde_json::from_str(&reply.reply.unwrap()).unwrap()
}

#[test]
fn rt04_effort_config_options() {
    let _lock = subprocess_lock();
    for (runtime, key) in [
        ("openai.codex", "reasoning_effort"),
        ("github.copilot", "reasoning_effort"),
        ("community.agy", "thinking_level"),
    ] {
        let (_graph, transport, mut request) = transport_fixture("effort");
        request.runtime_id = runtime.into();
        request.effort = Some("medium".into());
        let id = transport.open_runtime(&request).unwrap();
        let opened = prompt(&transport, &id, Some("medium"));
        assert_eq!(
            opened["config"],
            json!([config(&id, key, "medium")]),
            "{runtime}"
        );
        let updated = prompt(&transport, &id, Some("high"));
        assert_eq!(
            updated["config"],
            json!([config(&id, key, "medium"), config(&id, key, "high")]),
            "{runtime}"
        );
        assert_eq!(prompt(&transport, &id, None), updated);
    }
}

#[test]
fn rt04_effort_model_switch() {
    let _lock = subprocess_lock();
    let (_graph, transport, mut request) = transport_fixture("effort");
    request.runtime_id = "codex".into();
    request.model = wefton_contracts::wire_model::WireModelId::resolve(
        request.runtime_id.as_str(),
        &[],
        Some("fixture-model"),
    );
    let id = transport.open_runtime(&request).unwrap();
    assert_eq!(
        prompt(&transport, &id, None)["config"],
        json!([config(&id, "model", "fixture-model")])
    );
}

#[test]
fn rt04_effort_pi_mode() {
    let _lock = subprocess_lock();
    let (_graph, transport, mut request) = transport_fixture("effort");
    request.runtime_id = "pi.pi".into();
    request.effort = Some("low".into());
    let id = transport.open_runtime(&request).unwrap();
    assert_eq!(
        prompt(&transport, &id, None)["config"],
        json!([mode(&id, "low")])
    );
    assert_eq!(
        prompt(&transport, &id, Some("high"))["config"],
        json!([mode(&id, "low"), mode(&id, "high")])
    );
}

#[test]
fn rt04_effort_muse_restart() {
    let _lock = subprocess_lock();
    let (_graph, transport, mut request) = transport_fixture("effort");
    request.runtime_id = "meta.muse".into();
    request.model = wefton_contracts::wire_model::WireModelId::resolve(
        request.runtime_id.as_str(),
        &[],
        Some("fixture-model"),
    );
    request.effort = Some("medium".into());
    let id = transport.open_runtime(&request).unwrap();
    let opened = prompt(&transport, &id, Some("medium"));
    assert_eq!(opened["args"], json!(["-c", "reasoning_effort=medium"]));
    assert_eq!(opened["loaded"]["sessionId"], id);
    assert_ne!(opened["pid"], id);
    assert!(!std::path::Path::new("/proc").join(&id).exists());

    let updated = prompt(&transport, &id, Some("high"));
    assert_eq!(updated["args"], json!(["-c", "reasoning_effort=high"]));
    assert_eq!(updated["loaded"], opened["loaded"]);
    assert_ne!(updated["pid"], opened["pid"]);
    assert!(
        !std::path::Path::new("/proc")
            .join(opened["pid"].as_str().unwrap())
            .exists()
    );
    assert_eq!(
        updated["config"],
        json!([config(&id, "model", "fixture-model")])
    );
    assert_eq!(prompt(&transport, &id, Some("high")), updated);

    let mut failing = turn(&id);
    failing.effort = Some("max".into());
    let error = transport
        .send_turn(&failing, &mut |_| panic!("turn emitted an event"))
        .unwrap_err();
    assert_eq!(error.message, "fixture load failure");

    let recovered = prompt(&transport, &id, None);
    assert_ne!(recovered["pid"], updated["pid"]);
    assert_eq!(recovered["loaded"], updated["loaded"]);
    assert_eq!(recovered["config"], updated["config"]);
    assert_eq!(recovered["args"], updated["args"]);
}

#[test]
fn rt04_effort_grok_refusal() {
    let _lock = subprocess_lock();
    let (_graph, transport, mut request) = transport_fixture("effort");
    request.runtime_id = "xai.grok".into();
    request.effort = Some("low".into());
    let error = transport.open_runtime(&request).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(reason_of(&error), "effort_not_supported");
    assert!(error.message.contains("xai.grok"));

    request.effort = None;
    let id = transport.open_runtime(&request).unwrap();
    let mut turn = turn(&id);
    turn.effort = Some("low".into());
    let error = transport
        .send_turn(&turn, &mut |_| panic!("turn emitted an event"))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(reason_of(&error), "effort_not_supported");
    assert!(error.message.contains("xai.grok"));
}

#[test]
fn rt04_effort_unknown_refusal() {
    let _lock = subprocess_lock();
    let (_graph, transport, mut request) = transport_fixture("effort");
    request.runtime_id = "openai.codex".into();
    request.effort = Some("invalid-tier".into());
    let error = transport.open_runtime(&request).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&error), "invalid_effort");

    request.effort = Some("low".into());
    let id = transport.open_runtime(&request).unwrap();
    let mut invalid = turn(&id);
    invalid.effort = Some("invalid-tier".into());
    let error = transport
        .send_turn(&invalid, &mut |_| panic!("turn emitted an event"))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(reason_of(&error), "invalid_effort");
    assert_eq!(
        prompt(&transport, &id, None)["config"],
        json!([config(&id, "reasoning_effort", "low")])
    );
}

#[test]
fn session_model_uses_the_spelling_from_the_live_answer() {
    use wefton_transports::acp_manifest::{ManifestSource, parse_manifest};
    let _lock = subprocess_lock();
    let (_graph, transport, mut request) = transport_fixture("listed-model");
    let mut doc: Value = serde_json::from_str(include_str!(
        "../../../../../wefton/tests/it/fixtures/acp_demo.json"
    ))
    .unwrap();
    doc["launch"]["args"] = json!([
        "-u",
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/it/fixtures/acp/agent.py"
        ),
        "listed-model"
    ]);
    let manifest = parse_manifest(&doc.to_string(), ManifestSource::DataDir).unwrap();
    let transport = transport.with_manifest(manifest, None);
    request.runtime_id = "unverified.demo".into();
    request.model = wefton_contracts::wire_model::WireModelId::resolve(
        request.runtime_id.as_str(),
        &[],
        Some("MODEL-A"),
    );
    let id = transport.open_runtime(&request).unwrap();
    assert_eq!(
        prompt(&transport, &id, None)["config"],
        json!([config(&id, "model", "Model-A")])
    );
}

#[test]
fn mapped_restart_with_model_and_recovery() {
    use wefton_transports::acp_manifest::{ManifestSource, parse_manifest};
    let _lock = subprocess_lock();
    let (_graph, transport, mut request) = transport_fixture("effort");
    let mut doc: Value = serde_json::from_str(include_str!(
        "../../../../../wefton/tests/it/fixtures/acp_demo.json"
    ))
    .unwrap();
    doc["effort"] = json!({"levels":{"low":"l","high":"h","max":"max"},"apply":{"kind":"restart_arg","key":null}});
    doc["models"] = json!({"kind":"set_model","key":null});
    doc["models"]["discover"] =
        json!({"kind":"static","ids":["fixture-model"],"default":"fixture-model"});
    doc["launch"]["args"] = json!([
        "-u",
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/it/fixtures/acp/agent.py"
        ),
        "effort",
        "--effort={effort}",
        "--chosen={model}",
        "reasoning_effort={effort}"
    ]);
    let manifest = parse_manifest(&doc.to_string(), ManifestSource::DataDir).unwrap();
    let transport = transport.with_manifest(manifest, None);
    request.runtime_id = "unverified.demo".into();
    request.model = wefton_contracts::wire_model::WireModelId::resolve(
        request.runtime_id.as_str(),
        &[],
        Some("FIXTURE-MODEL"),
    );
    request.effort = Some("low".into());
    let id = transport.open_runtime(&request).unwrap();
    let initial = prompt(&transport, &id, Some("low"));
    assert_eq!(
        initial["config"],
        json!([["session/set_model",{"sessionId":id,"modelId":"fixture-model"}]])
    );
    assert_eq!(
        initial["args"],
        json!(["--effort=l", "--chosen=fixture-model", "reasoning_effort=l"])
    );
    let updated = prompt(&transport, &id, Some("high"));
    assert_eq!(
        updated["args"],
        json!(["--effort=h", "--chosen=fixture-model", "reasoning_effort=h"])
    );
    assert_eq!(updated["loaded"]["sessionId"], id);
    assert_eq!(
        updated["config"],
        json!([["session/set_model",{"sessionId":id,"modelId":"fixture-model"}]])
    );
    let mut failed = turn(&id);
    failed.effort = Some("max".into());
    assert_eq!(
        transport
            .send_turn(&failed, &mut |_| {})
            .unwrap_err()
            .message,
        "fixture load failure"
    );
    let recovered = prompt(&transport, &id, None);
    assert_eq!(recovered["args"], updated["args"]);
    assert_eq!(recovered["config"], updated["config"]);
}

#[test]
fn configured_effort_maps_to_wire_value() {
    use wefton_transports::acp_manifest::{ManifestSource, parse_manifest};
    let _lock = subprocess_lock();
    for kind in ["set_config_option", "mode"] {
        let (_graph, transport, mut request) = transport_fixture("effort");
        let mut doc: Value = serde_json::from_str(include_str!(
            "../../../../../wefton/tests/it/fixtures/acp_demo.json"
        ))
        .unwrap();
        doc["effort"]["levels"] = json!({"low":"l","high":"h"});
        if kind == "mode" {
            doc["effort"]["apply"] = json!({"kind":"mode","key":null});
        }
        doc["launch"]["args"] = json!([
            "-u",
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/it/fixtures/acp/agent.py"
            ),
            "effort"
        ]);
        let transport = transport.with_manifest(
            parse_manifest(&doc.to_string(), ManifestSource::DataDir).unwrap(),
            None,
        );
        request.runtime_id = "unverified.demo".into();
        request.effort = Some("low".into());
        let id = transport.open_runtime(&request).unwrap();
        let call = |v| {
            if kind == "mode" {
                mode(&id, v)
            } else {
                config(&id, "reasoning_effort", v)
            }
        };
        assert_eq!(prompt(&transport, &id, None)["config"], json!([call("l")]));
        assert_eq!(
            prompt(&transport, &id, Some("high"))["config"],
            json!([call("l"), call("h")])
        );
        let mut invalid = turn(&id);
        invalid.effort = Some("medium".into());
        assert_eq!(
            reason_of(&transport.send_turn(&invalid, &mut |_| {}).unwrap_err()),
            "invalid_effort"
        );
    }
}

struct FailingReplacementClose {
    inner: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    trees: std::sync::Mutex<Vec<String>>,
    fail: std::sync::atomic::AtomicBool,
    failed_close:
        std::sync::Mutex<Option<wefton_contracts::platform_tree_records::TreeCloseRequest>>,
}

impl wefton_execution_ports::process::ProcessPort for FailingReplacementClose {
    fn wait_exit(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<
        Option<wefton_execution_ports::process::ChildExit>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.wait_exit(tree, deadline)
    }
    fn spawn_detached(
        &self,
        request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.spawn_detached(request)
    }
    fn spawn(
        &self,
        request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<
        wefton_execution_ports::process::ChildHandle,
        wefton_foundation::core_error::WeftonError,
    > {
        let child = self.inner.spawn(request)?;
        self.trees.lock().unwrap().push(child.tree.tree_id.clone());
        Ok(child)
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
        if self.fail.load(std::sync::atomic::Ordering::Acquire)
            && self.trees.lock().unwrap().get(1) == Some(&request.tree.tree_id)
        {
            *self.failed_close.lock().unwrap() = Some(request.clone());
            return Err(wefton_foundation::core_error::WeftonError {
                code: ErrorCode::IoError,
                message: "close failed".into(),
                details: Default::default(),
            });
        }
        self.inner.close_tree(request)
    }
    fn cancellation_requested(
        &self,
        cancel_ref: &str,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        self.inner.cancellation_requested(cancel_ref)
    }
}

#[test]
fn failed_restart_retains_replacement_until_verified_closed() {
    use wefton_contracts::platform_tree_records::TreeCloseMode;
    use wefton_contracts::turn_contract::{CleanupStatus, CloseRequest};
    let _lock = subprocess_lock();
    let process = std::sync::Arc::new(FailingReplacementClose {
        inner: super::super::production_process()
            .with_launch_cancellation(
                "cancel-test",
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            )
            .unwrap(),
        trees: Default::default(),
        fail: std::sync::atomic::AtomicBool::new(true),
        failed_close: Default::default(),
    });
    let (graph, policy) = super::super::production_policy();
    let mut config = super::super::session_config(vec![], Default::default());
    config.command = "/usr/bin/python3".into();
    config.argv = super::super::harness::agent_args("effort");
    config.cwd = std::env::temp_dir();
    let transport = wefton_transports::acp_driver::open_acp_transport(
        process.clone(),
        Default::default(),
        policy,
        std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
        config,
        Box::new(|_| {}),
    )
    .unwrap();
    let (_, _, mut open) =
        super::super::harness::unopened_adapter("effort", "meta.muse", vec![], []);
    open.effort = None;
    let id = transport.open_runtime(&open).unwrap();
    let mut request = turn(&id);
    request.effort = Some("max".into());
    let error = transport.send_turn(&request, &mut |_| {}).unwrap_err();
    assert_eq!(error.message, "fixture load failure");
    assert_eq!(process.trees.lock().unwrap().len(), 2);
    let retry_failed = transport.send_turn(&request, &mut |_| {}).is_err();
    let spawn_count = process.trees.lock().unwrap().len();
    let close = CloseRequest {
        runtime_session_id: id,
        mode: TreeCloseMode::Cancel,
        deadline: super::super::harness::bound(5000),
    };
    let first = transport.drain(&close).cleanup;
    process
        .fail
        .store(false, std::sync::atomic::Ordering::Release);
    let second = transport.drain(&close).cleanup;
    if let Some(request) = process.failed_close.lock().unwrap().take() {
        let _ = wefton_execution_ports::process::ProcessPort::close_tree(
            process.inner.as_ref(),
            &request,
        );
    }
    assert!(first == CleanupStatus::CleanupUnconfirmed);
    assert!(second == CleanupStatus::VerifiedStopped);
    assert!(retry_failed);
    assert_eq!(spawn_count, 2);
    drop(graph);
}

#[test]
fn open_refusal_acp_model_errors_preserve_their_class() {
    use wefton_foundation::core_error::JsonValue;
    let _lock = subprocess_lock();
    for runtime in ["xai.grok", "github.copilot"] {
        for (mode, expected) in [
            ("open_refusal_model", Some("model_not_found")),
            ("open_refusal_auth", Some("auth_failed")),
            ("open_refusal_effort", None),
            ("open_refusal_session", None),
            ("open_refusal_empty", None),
        ] {
            let (_graph, transport, mut request) =
                super::super::harness::unopened_adapter(mode, runtime, vec![], []);
            request.model = wefton_contracts::wire_model::WireModelId::resolve(
                runtime,
                &[],
                Some("fixture-model"),
            );
            let error = transport.open_runtime(&request).unwrap_err();
            let expected = expected.map(|name| JsonValue::String(name.into()));
            assert_eq!(
                error.details.get("failure_class"),
                expected.as_ref(),
                "{runtime}: {mode}: {error:?}"
            );
        }
    }
}

#[test]
fn open_refusal_acp_effort_404_is_not_missing_model() {
    let _lock = subprocess_lock();
    let (_graph, transport, mut request) = super::super::harness::unopened_adapter(
        "open_refusal_effort_option",
        "github.copilot",
        vec![],
        [],
    );
    request.effort = Some("high".into());
    let error = transport.open_runtime(&request).unwrap_err();
    assert_eq!(error.details.get("failure_class"), None, "{error:?}");
}
