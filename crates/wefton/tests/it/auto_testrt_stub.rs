#![cfg(feature = "test-runtime")]

#[path = "../../../sessions/tests/it/run_host_launch_support/mod.rs"]
mod run_host_launch_support;
use run_host_launch_support::{AllowAll, FixedClock};
#[path = "../../../sessions/tests/it/run_host_launch_support/adapters.rs"]
mod adapters;
#[path = "../../../sessions/tests/it/run_host_launch_support/owners.rs"]
mod host_owners;

#[allow(dead_code, unused_imports)]
#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;

const SCRIPT_TEXT: &str = "stub reply reaches settlement";

fn case_dir(case: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join(format!("auto testrt 測試 {case}"));
    std::fs::create_dir(&dir).unwrap();
    println!("AUTO-TESTRT case dir: {}", dir.display());
    (root, dir)
}

fn stub_script(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("reply.json");
    std::fs::write(
        &path,
        serde_json::json!({"text": SCRIPT_TEXT, "exit_code": 0, "delay_ms": 0}).to_string(),
    )
    .unwrap();
    path
}

fn run_with_stub(
    binary: std::path::PathBuf,
    script: std::path::PathBuf,
) -> (
    std::sync::Arc<run_host_launch_support::State>,
    Result<
        wefton_feature_ports::sessions::SessionHostOutcome,
        wefton_foundation::core_error::WeftonError,
    >,
) {
    use std::sync::Arc;
    use wefton_feature_ports::compose::{
        BoundService, bind_service, bound_service, open_service_graph, service_graph,
        service_handles,
    };
    use wefton_state_ports::store::{InsertRecord, StorePort};

    let clock = Arc::new(FixedClock::default());
    let transport: Arc<dyn wefton_execution_ports::transport::TransportPort> = Arc::new(
        wefton_transports::test_stub::TestStubTransport::new(binary, script),
    );
    let (state_inputs, execution, state, _inputs, _fixture_cleanup) =
        adapters::inputs(clock.clone(), transport);
    state
        .project
        .insert(
            "messages",
            &InsertRecord {
                id: "m1".into(),
                fields: [
                    (
                        "project_id".into(),
                        wefton_foundation::core_error::JsonValue::String("p1".into()),
                    ),
                    (
                        "body".into(),
                        wefton_foundation::core_error::JsonValue::Object(
                            [(
                                "text".into(),
                                wefton_foundation::core_error::JsonValue::String(
                                    "assembled prompt".into(),
                                ),
                            )]
                            .into(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    let mut graph = service_graph(1).unwrap();
    let services = Arc::new(service_handles(&graph));
    let owner = Arc::new(host_owners::Owners {
        runtime: "test.stub".into(),
        limits: Arc::new(std::sync::Mutex::new(
            wefton_foundation::core_error::JsonValue::Object(Default::default()),
        )),
        routed: None,
        worktree: std::sync::Mutex::new("/fixture/work".into()),
        repo: std::sync::Mutex::new(Some("/repo".into())),
        sent: std::sync::Mutex::new(Vec::new()),
    });
    let recovery = wefton_messages::tasks_messages::recovery_settlement::recovery_settlement(
        state.clone(),
        wefton_messages::tasks_messages::recovery_journal::recovery_journal(state.clone()),
        wefton_messages::msg_failures::message_failures_store(state.clone(), clock.clone()),
    );
    for service in [
        BoundService::MessageRecovery(Arc::new(recovery)),
        BoundService::Agents(owner.clone()),
        BoundService::Projects(owner.clone()),
        BoundService::Messages(owner.clone()),
        BoundService::Plugins(owner),
        BoundService::Usage(Arc::new(run_host_launch_support::Usage)),
        BoundService::Lifecycle(Arc::new(run_host_launch_support::Lifecycle)),
        BoundService::LifecycleClocks(clock),
        BoundService::Effects(Arc::new(AllowAll)),
    ] {
        bind_service(&services, service).unwrap();
    }
    wefton_sessions::session_command::construct(&state_inputs, &execution, &services).unwrap();
    let unused = graph_support::owner();
    for (slot, bound) in graph_support::bindings(&unused) {
        if !matches!(
            slot,
            wefton_feature_ports::compose::ServiceSlot::Agents
                | wefton_feature_ports::compose::ServiceSlot::Projects
                | wefton_feature_ports::compose::ServiceSlot::Messages
                | wefton_feature_ports::compose::ServiceSlot::MessageRecovery
                | wefton_feature_ports::compose::ServiceSlot::Plugins
                | wefton_feature_ports::compose::ServiceSlot::Usage
                | wefton_feature_ports::compose::ServiceSlot::Lifecycle
                | wefton_feature_ports::compose::ServiceSlot::Effects
                | wefton_feature_ports::compose::ServiceSlot::Sessions
                | wefton_feature_ports::compose::ServiceSlot::Recovery
        ) {
            bind_service(&services, bound).unwrap();
        }
    }
    open_service_graph(&mut graph, &graph_support::deadline()).unwrap();
    let BoundService::Sessions(session) = bound_service(
        &services,
        wefton_feature_ports::compose::ServiceSlot::Sessions,
    )
    .unwrap() else {
        panic!("missing session service")
    };
    let request = wefton_feature_ports::sessions::SessionHostRequest {
        agent: "a1".into(),
        project: Some("p1".into()),
        write: false,
        actor: Some("human:test".into()),
        model: None,
        effort: None,
        poll_ms: None,
        max_hops: None,
        idle_exit_ms: None,
        instructions: None,
        no_instructions: false,
        once: true,
        fresh: false,
        context: None,
        ignore_quota: false,
        operation_budget_ms: Some(1_234),
        run_id: Some("run1".into()),
        data_dir: None,
    };
    let outcome = session.run_host(&request);
    (state, outcome)
}

#[test]
fn auto_testrt_stub_settles_scripted_reply() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::StorePort;

    let (_root, dir) = case_dir("t1 中文");
    let stub = std::path::PathBuf::from(env!("CARGO_BIN_EXE_wefton-test-stub"));
    let (state, outcome) = run_with_stub(stub, stub_script(&dir));
    outcome.expect("the stub turn must settle");
    let settled = state.project.list("reply-settlements", &|_| true).unwrap();
    assert_eq!(settled.len(), 1);
    let Some(JsonValue::String(reply)) = settled[0].fields.get("reply") else {
        panic!("settled reply text missing");
    };
    assert_eq!(reply, SCRIPT_TEXT);
    assert_eq!(
        settled[0].fields.get("settled"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(
        settled[0].fields.get("addressed_message_ids"),
        Some(&JsonValue::Array(vec![JsonValue::String("m1".into())]))
    );
}

#[test]
fn auto_testrt_non_stub_binary_is_refused() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};

    let (_root, dir) = case_dir("t2 中文");

    let impostor = dir.join("impostor");
    wefton_testkit::exec_fixture::write_executable(
        &impostor,
        b"#!/bin/sh\necho impostor reply\n",
        0o755,
    )
    .unwrap();
    let (_, outcome) = run_with_stub(impostor, stub_script(&dir));
    let error = outcome.expect_err("a non-stub executable must be refused");
    assert_eq!(error.code, ErrorCode::PluginNotReady);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("test_stub_unverified".into()))
    );
}

#[test]
fn a_secret_in_a_tools_reply_is_not_saved() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::StorePort;

    let (_root, dir) = case_dir("t3 中文");
    let key = ["sk-", "ant-api03-2222222222222222222222222222"].concat();
    let script = dir.join("reply.json");
    std::fs::write(
        &script,
        serde_json::json!({"text": format!("the key is {key} now"), "exit_code": 0, "delay_ms": 0})
            .to_string(),
    )
    .unwrap();
    let stub = std::path::PathBuf::from(env!("CARGO_BIN_EXE_wefton-test-stub"));
    let (state, outcome) = run_with_stub(stub, script);
    outcome.expect("the stub turn must settle");
    for table in ["reply-settlements", "messages"] {
        for row in state.project.list(table, &|_| true).unwrap() {
            let saved = format!("{:?}", row.fields);
            assert!(!saved.contains(&key), "{table}: {saved}");
        }
    }
    let settled = state.project.list("reply-settlements", &|_| true).unwrap();
    let Some(JsonValue::String(reply)) = settled[0].fields.get("reply") else {
        panic!("settled reply text missing");
    };
    assert_eq!(reply, "the key is *** now");
}
