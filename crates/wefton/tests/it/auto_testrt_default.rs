#![cfg(not(feature = "test-runtime"))]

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

struct UnreachedTransport(Option<&'static str>);

fn refused() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "unused fixture transport".into(),
        details: Default::default(),
    }
}

impl wefton_execution_ports::transport::TransportPort for UnreachedTransport {
    fn runtime_id(&self) -> Option<&str> {
        self.0
    }

    fn preflight_runtime(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        panic!("the default build never preflights test.stub")
    }

    fn open_runtime(
        &self,
        _: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        Err(refused())
    }

    fn send_turn(
        &self,
        _: &wefton_contracts::turn_contract::TurnRequest,
        _: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(refused())
    }

    fn steer(
        &self,
        _: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, wefton_foundation::core_error::WeftonError>
    {
        Err(refused())
    }

    fn interrupt(
        &self,
        _: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(refused())
    }

    fn resume_runtime(
        &self,
        _: &str,
        _: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        Err(refused())
    }

    fn drain(
        &self,
        _: &wefton_contracts::turn_contract::CloseRequest,
    ) -> wefton_contracts::turn_contract::CloseResult {
        panic!("the default build never opens test.stub")
    }
}

#[test]
fn auto_testrt_default_refuses_unknown_stub() {
    assert_unknown_stub_refused(None);
}

pub(crate) fn assert_unknown_stub_refused(runtime_id: Option<&'static str>) {
    use std::sync::Arc;
    use wefton_feature_ports::compose::{
        BoundService, bind_service, bound_service, open_service_graph, service_graph,
        service_handles,
    };
    use wefton_state_ports::store::{InsertRecord, StorePort};

    assert!(
        wefton_transports::runtime_identity::production_table()
            .lookup("test.stub")
            .is_none()
    );

    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("auto testrt 預設測試 default");
    std::fs::create_dir(&dir).unwrap();
    println!("AUTO-TESTRT case dir: {}", dir.display());

    let clock = Arc::new(FixedClock::default());
    let transport: Arc<dyn wefton_execution_ports::transport::TransportPort> =
        Arc::new(UnreachedTransport(runtime_id));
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
    let error = session
        .run_host(&wefton_feature_ports::sessions::SessionHostRequest {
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
        })
        .expect_err("the default build must refuse test.stub");
    assert_eq!(
        error.code,
        wefton_foundation::core_error::ErrorCode::Unsupported
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "runtime_mode_missing".into()
        ))
    );
}
