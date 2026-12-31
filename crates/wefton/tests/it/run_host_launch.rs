#[path = "../../../transports/tests/it/u_n01_native_open.rs"]
mod native_fixture;
#[path = "../../../sessions/tests/it/run_host_launch_support/mod.rs"]
mod run_host_launch_support;
use run_host_launch_support::{AllowAll, FixedClock};

#[derive(Default)]
struct RuntimeProcess {
    requests: std::sync::Mutex<Vec<wefton_execution_ports::transport::RuntimeOpenRequest>>,
}
impl wefton_execution_ports::transport::TransportPort for RuntimeProcess {
    fn runtime_id(&self) -> Option<&str> {
        Some("openai.codex")
    }
    fn open_runtime(
        &self,
        request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        self.requests.lock().unwrap().push(request.clone());
        Ok("fixture-runtime-session".into())
    }
    fn resume_runtime(
        &self,
        id: &str,
        request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        self.requests.lock().unwrap().push(request.clone());
        Ok(id.into())
    }
    fn send_turn(
        &self,
        _: &wefton_contracts::turn_contract::TurnRequest,
        _: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unused_transport())
    }
    fn steer(
        &self,
        _: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, wefton_foundation::core_error::WeftonError>
    {
        Err(unused_transport())
    }
    fn interrupt(
        &self,
        _: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unused_transport())
    }
    fn drain(
        &self,
        request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> wefton_contracts::turn_contract::CloseResult {
        wefton_contracts::turn_contract::CloseResult {
            runtime_session_id: request.runtime_session_id.clone(),
            cleanup: wefton_contracts::turn_contract::CleanupStatus::CleanupUnconfirmed,
            reason: Some("fixture_unused".into()),
        }
    }
}
fn unused_transport() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "fixture transport operation unused".into(),
        details: Default::default(),
    }
}

#[path = "../../../sessions/tests/it/run_host_launch_support/owners.rs"]
mod host_owners;

#[path = "../../../sessions/tests/it/run_host_launch_support/adapters.rs"]
mod adapters;

#[allow(dead_code, unused_imports)]
#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;

#[test]
fn host_launch_pins_and_missing_mode() {
    run_host_launch_scenarios(&["openai.codex", "write", "fixture.unknown"]);
}

#[test]
fn admitted_host_persists_scripted_runtime_acceptance() {
    run_host_launch_scenarios(&["scripted"]);
}

pub(super) fn run_host_launch_scenarios(scenarios: &[&str]) {
    use sha2::{Digest, Sha256};
    use std::sync::Arc;
    use wefton_feature_ports::compose::{
        BoundService, ServiceSlot, bind_service, bound_service, open_service_graph, service_graph,
        service_handles,
    };
    use wefton_feature_ports::sessions::SessionHostRequest;
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    use wefton_state_ports::store::{InsertRecord, StorePort};

    for &scenario in scenarios {
        let runtime = if scenario == "scripted" || scenario == "write" {
            "openai.codex"
        } else {
            scenario
        };
        let process = Arc::new(RuntimeProcess::default());
        let clock = Arc::new(FixedClock::default());
        let transport: Arc<dyn wefton_execution_ports::transport::TransportPort> =
            if scenario == "scripted" {
                native_fixture::host_transport()
            } else {
                process.clone()
            };
        let (state_inputs, execution, state, _, _fixture_cleanup) =
            adapters::inputs(clock.clone(), transport);
        state
            .project
            .insert(
                "messages",
                &InsertRecord {
                    id: "m1".into(),
                    fields: [
                        ("project_id".into(), JsonValue::String("p1".into())),
                        (
                            "body".into(),
                            JsonValue::Object(
                                [("text".into(), JsonValue::String("assembled prompt".into()))]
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
            runtime: runtime.into(),
            limits: Arc::new(std::sync::Mutex::new(JsonValue::Object(Default::default()))),
            routed: None,
            worktree: std::sync::Mutex::new("/fixture/work".into()),
            repo: std::sync::Mutex::new(Some("/repo".into())),
            sent: std::sync::Mutex::default(),
        });
        let recovery = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
            state.clone(),
            clock.clone(),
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
                ServiceSlot::Agents
                    | ServiceSlot::Projects
                    | ServiceSlot::Messages
                    | ServiceSlot::MessageRecovery
                    | ServiceSlot::Plugins
                    | ServiceSlot::Usage
                    | ServiceSlot::Lifecycle
                    | ServiceSlot::Effects
                    | ServiceSlot::Sessions
                    | ServiceSlot::Recovery
            ) {
                bind_service(&services, bound).unwrap();
            }
        }
        open_service_graph(&mut graph, &graph_support::deadline()).unwrap();
        let BoundService::Sessions(session) =
            bound_service(&services, ServiceSlot::Sessions).unwrap()
        else {
            panic!("missing session service")
        };
        let request = SessionHostRequest {
            agent: "a1".into(),
            project: Some("p1".into()),
            write: scenario == "write",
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
        let result = session.run_host(&request);
        if scenario == "scripted" {
            assert!(result.is_ok(), "host settlement failed: {result:?}");
            let settled = state.project.list("reply-settlements", &|_| true).unwrap();
            assert_eq!(settled.len(), 1);
            let Some(JsonValue::String(reply)) = settled[0].fields.get("reply") else {
                panic!("settled reply text missing");
            };
            assert_eq!(reply, "msg1\n\nVERDICT FAIL: msg2");
            assert!(wefton_review_rules::review_directives::has_verdict_line(
                reply
            ));
            assert_eq!(
                settled[0].fields.get("settled"),
                Some(&JsonValue::Bool(true))
            );
            assert_eq!(
                settled[0].fields.get("addressed_message_ids"),
                Some(&JsonValue::Array(vec![JsonValue::String("m1".into())]))
            );
        }
        let error = result.err();
        if runtime == "fixture.unknown" {
            let error = error.as_ref().unwrap();
            assert_eq!(error.code, ErrorCode::Unsupported);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("runtime_mode_missing".into()))
            );
            assert!(process.requests.lock().unwrap().is_empty());
        } else if scenario == "scripted" {
            let evidence = state
                .project
                .list("turn-dispatch-evidence", &|_| true)
                .unwrap();
            assert_eq!(evidence.len(), 1);
            assert_eq!(
                evidence[0].fields.get("state"),
                Some(&JsonValue::String("dispatched".into()))
            );
            assert_eq!(
                evidence[0].fields.get("runtime_turn_ref"),
                Some(&JsonValue::String("runtime-turn".into()))
            );
            let bindings = state
                .project
                .list("runtime-session-bindings", &|_| true)
                .unwrap();
            assert_eq!(bindings.len(), 1);
            assert_eq!(
                bindings[0].fields.get("runtime_session_id"),
                Some(&JsonValue::String("runtime-thread".into()))
            );
        } else {
            let error = error.as_ref().unwrap();
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("transport_accept_unconfirmed".into()))
            );
            let evidence = state
                .project
                .list("turn-dispatch-evidence", &|_| true)
                .unwrap();
            assert_eq!(evidence.len(), 1);
            assert_eq!(
                evidence[0].fields.get("state"),
                Some(&JsonValue::String("sending".into()))
            );
            let bindings = state
                .project
                .list("runtime-session-bindings", &|_| true)
                .unwrap();
            assert_eq!(bindings.len(), 1);
            assert_eq!(
                bindings[0].fields.get("runtime_session_id"),
                Some(&JsonValue::String("fixture-runtime-session".into()))
            );
            let Some(JsonValue::String(work_session)) = bindings[0].fields.get("work_session_id")
            else {
                panic!("missing canonical work session")
            };
            assert_ne!(work_session, "fixture-runtime-session");
            let calls = process.requests.lock().unwrap();
            assert_eq!(calls.len(), 1, "host failed before transport: {error:?}");
            let launch = &calls[0];
            assert_eq!(launch.cwd, std::path::PathBuf::from("/fixture/work"));
            assert_eq!(launch.cancellation_ref, "session.run/run1");
            assert_eq!(launch.mode, "app-server");
            assert_eq!(launch.scope.mode, launch.write_access);
            assert_eq!(
                launch.write_access,
                if scenario == "write" {
                    wefton_execution_ports::transport::RuntimeWriteAccess::Write
                } else {
                    wefton_execution_ports::transport::RuntimeWriteAccess::Read
                }
            );
            let (saved, _) = wefton_sessions::continuity::get(&state.project, "a1")
                .unwrap()
                .unwrap();
            let digest = Sha256::digest("assembled prompt".as_bytes())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            assert_eq!(saved.instructions_digest, digest);
            assert_eq!(saved.runtime_session_id, "fixture-runtime-session");
        }
    }
}
