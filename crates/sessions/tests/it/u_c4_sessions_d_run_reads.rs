#[path = "run_host_launch_support/mod.rs"]
mod run_host_launch_support;
use run_host_launch_support::{AllowAll, FixedClock};
#[path = "run_host_launch_support/adapters.rs"]
mod adapters;
#[allow(dead_code, unused_imports)]
#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;
#[path = "run_host_launch_support/lockpath_regression.rs"]
mod lockpath_regression;
#[path = "run_host_launch_support/owners.rs"]
mod owners;

mod damaged_time;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wefton_contracts::turn_contract as tc;
use wefton_execution_ports::transport::{RuntimeOpenRequest, TransportPort};
use wefton_feature_ports::compose::{
    BoundService, ServiceHandles, ServiceSlot, bind_service, bound_service, open_service_graph,
    service_graph, service_handles,
};
use wefton_feature_ports::sessions::{RunStatus, SessionService};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_sessions::session_command::host_run_record::{
    ClosePhase, EventCounts, OpenAction, RunIds, record_close, record_open, record_turn,
};
use wefton_state_ports::store::StorePort;

fn failure(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("fixture: {reason}"),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

struct Transport;
impl TransportPort for Transport {
    fn runtime_id(&self) -> Option<&str> {
        Some("openai.codex")
    }
    fn open_runtime(&self, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        Ok("runtime-1".into())
    }
    fn resume_runtime(&self, id: &str, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        Ok(id.into())
    }
    fn send_turn(
        &self,
        _: &tc::TurnRequest,
        _: &mut dyn FnMut(tc::TurnEvent),
    ) -> Result<tc::TurnResult, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused"))
    }
    fn steer(
        &self,
        _: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused"))
    }
    fn interrupt(&self, _: &tc::CancellationRequest) -> Result<tc::TurnResult, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused"))
    }
    fn drain(&self, request: &tc::CloseRequest) -> tc::CloseResult {
        tc::CloseResult {
            runtime_session_id: request.runtime_session_id.clone(),
            cleanup: tc::CleanupStatus::VerifiedStopped,
            reason: None,
        }
    }
}

struct TestModels;
impl wefton_feature_ports::models::ModelService for TestModels {
    fn catalog(&self) -> Result<Vec<wefton_feature_ports::models::CatalogEntry>, WeftonError> {
        Ok(vec![wefton_feature_ports::models::CatalogEntry {
            id: "m-a".into(),
            runtime: "openai.codex".into(),
            efforts: vec!["medium".into()],
            cost_tier: wefton_feature_ports::models::CostTier::Unknown,
        }])
    }
    fn provider_identity(
        &self,
        _: &str,
    ) -> Result<wefton_feature_ports::models::CatalogEntry, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused"))
    }
    fn route(&self, _: &str) -> Result<wefton_feature_ports::models::RoutePolicy, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused"))
    }
    fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused"))
    }
    fn sync(
        &self,
        _: &wefton_feature_ports::models::SyncRequest,
    ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused"))
    }
    fn model_policy(&self, _: Option<&str>) -> Result<JsonValue, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "unused"))
    }
}

struct Rig {
    _fixture: run_host_launch_support::fixture_data_dir::FixtureCleanup,
    handles: Arc<ServiceHandles>,
    state: Arc<run_host_launch_support::State>,
}

fn rig() -> Rig {
    let clock = Arc::new(FixedClock::default());
    let transport: Arc<dyn TransportPort> = Arc::new(Transport);
    let (state_inputs, execution, state, _fs, fixture_cleanup) =
        adapters::inputs(clock.clone(), transport);
    let mut graph = service_graph(1).unwrap();
    let services = Arc::new(service_handles(&graph));
    let owner = Arc::new(owners::Owners {
        runtime: "openai.codex".into(),
        limits: Arc::new(Mutex::new(JsonValue::Object(Default::default()))),
        routed: None,
        worktree: Mutex::new("/fixture/work".into()),
        repo: Mutex::new(Some("/repo".into())),
        sent: Mutex::default(),
    });
    for service in [
        BoundService::Agents(owner.clone()),
        BoundService::Projects(owner.clone()),
        BoundService::Messages(owner.clone()),
        BoundService::Plugins(owner.clone()),
        BoundService::Usage(Arc::new(run_host_launch_support::Usage)),
        BoundService::Lifecycle(Arc::new(run_host_launch_support::Lifecycle)),
        BoundService::LifecycleClocks(clock),
        BoundService::Effects(Arc::new(AllowAll)),
        BoundService::Models(Arc::new(TestModels)),
    ] {
        bind_service(&services, service).unwrap();
    }
    wefton_sessions::session_command::construct(&state_inputs, &execution, &services).unwrap();
    let unused = graph_support::owner();
    for (slot, bound) in graph_support::bindings(&unused) {
        if !matches!(
            slot,
            ServiceSlot::Models
                | ServiceSlot::Agents
                | ServiceSlot::Projects
                | ServiceSlot::Messages
                | ServiceSlot::Plugins
                | ServiceSlot::Usage
                | ServiceSlot::Lifecycle
                | ServiceSlot::LifecycleClocks
                | ServiceSlot::Effects
                | ServiceSlot::Sessions
                | ServiceSlot::Recovery
        ) {
            bind_service(&services, bound).unwrap();
        }
    }
    open_service_graph(&mut graph, &graph_support::deadline()).unwrap();
    assert!(bound_service(&services, ServiceSlot::Sessions).is_ok());
    std::mem::forget(graph);
    Rig {
        _fixture: fixture_cleanup,
        handles: services,
        state,
    }
}

fn ids(run_id: &str, session_id: &str, attempt_id: &str) -> RunIds {
    RunIds {
        account_label: None,
        runtime_labels: Default::default(),
        project_id: "p1".into(),
        agent_id: "a1".into(),
        run_id: run_id.into(),
        session_id: session_id.into(),
        attempt_id: attempt_id.into(),
        runtime_id: "openai.codex".into(),
        model: Some("m-a".into()),
        effort: Some("medium".into()),
        task_ids: vec![],
    }
}

fn seed(rig: &Rig) {
    let store = &rig.state.project;
    let done = ids("run_1", "s1", "att1");
    record_open(
        store,
        &done,
        "2026-01-01T00:00:00.000Z",
        OpenAction::Open,
        None,
        Ok("runtime-1"),
    )
    .unwrap();
    let turn = tc::TurnResult {
        failure_class: None,
        failure_detail: None,
        failure_retry_after_ms: None,
        quota_windows: Vec::new(),
        refusals: Vec::new(),
        ok: true,
        status: tc::TurnStatus::Completed,
        reply: Some("fixture reply".into()),
        reason: None,
        turn_id: "turn-1".into(),
        runtime_session_id: "runtime-1".into(),
        request_message_ids: vec!["m1".into()],
        addressed_message_ids: vec!["m1".into()],
        duration_ms: 42,
        exit_code: Some(0),
        os_error_code: None,
        cleanup: tc::CleanupStatus::VerifiedStopped,
        usage: None,
    };
    record_turn(
        store,
        &done,
        "2026-01-01T00:01:00.000Z",
        "turn-1",
        Ok(&turn),
        &EventCounts::default(),
        None,
    )
    .unwrap();
    let closed = tc::CloseResult {
        runtime_session_id: "runtime-1".into(),
        cleanup: tc::CleanupStatus::VerifiedStopped,
        reason: None,
    };
    record_close(
        store,
        &done,
        "2026-01-01T00:02:00.000Z",
        ClosePhase::EndOfRun,
        Some(wefton_contracts::platform_tree_records::TreeCloseMode::Drain),
        Some(&closed),
    )
    .unwrap();
    let running = ids("run_2", "s2", "att2");
    record_open(
        store,
        &running,
        "2026-01-01T00:03:00.000Z",
        OpenAction::Open,
        None,
        Ok("runtime-2"),
    )
    .unwrap();
}

struct OwnerMsg<'a> {
    project: &'a str,
    id: &'a str,
    from: &'a str,
    to: &'a str,
    kind: &'a str,
    in_reply_to: Option<&'a str>,
    extra: &'a [(&'a str, &'a str)],
    seq: u64,
}

fn owner_message(msg: OwnerMsg<'_>) -> wefton_state_ports::store::InsertRecord {
    let mut body = BTreeMap::new();
    if let Some(target) = msg.in_reply_to {
        body.insert("inReplyTo".into(), JsonValue::String(target.into()));
    }
    let mut fields: BTreeMap<String, JsonValue> = [
        ("project_id".into(), JsonValue::String(msg.project.into())),
        ("message_id".into(), JsonValue::String(msg.id.into())),
        ("from".into(), JsonValue::String(msg.from.into())),
        ("to".into(), JsonValue::String(msg.to.into())),
        ("type".into(), JsonValue::String(msg.kind.into())),
        ("body".into(), JsonValue::Object(body)),
        (
            "idempotency_key".into(),
            JsonValue::String("key-fixed".into()),
        ),
        (
            "queued_at".into(),
            JsonValue::String("2026-01-01T00:04:00.000Z".into()),
        ),
        ("seq".into(), JsonValue::String(msg.seq.to_string())),
    ]
    .into();
    for (key, value) in msg.extra {
        fields.insert((*key).into(), JsonValue::String((*value).into()));
    }
    wefton_state_ports::store::InsertRecord {
        id: msg.id.into(),
        fields,
    }
}

#[test]
fn reads_run_status_done_with_model_and_effort() {
    let rig = rig();
    seed(&rig);
    let run = rig.handles.run_status("run_1").unwrap();
    assert_eq!(run.status, RunStatus::Done);
    assert_eq!(run.model.as_deref(), Some("m-a"));
    assert_eq!(run.effort.as_deref(), Some("medium"));
    assert_eq!(run.agent_id, "a1");
    assert_eq!(run.project_id.as_deref(), Some("p1"));
    assert_eq!(run.exit_code, Some(0));
    assert_eq!(run.request_message_id.as_deref(), Some("m1"));
    assert!(run.started_at.is_some() && run.ended_at >= run.started_at);
    let missing = rig.handles.run_status("no-such-run").unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
    assert!(
        missing.message.contains("找不到執行記錄"),
        "bilingual: {}",
        missing.message
    );
    assert_eq!(
        rig.handles.run_status("").unwrap_err().code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn reads_wait_run_found_and_timeout() {
    let rig = rig();
    seed(&rig);
    let done = rig
        .handles
        .wait_run("run_1", std::time::Duration::from_millis(50))
        .unwrap();
    assert_eq!(done.status, RunStatus::Done);
    let started = std::time::Instant::now();
    let running = rig
        .handles
        .wait_run("run_2", std::time::Duration::from_millis(50))
        .unwrap();
    assert_eq!(running.status, RunStatus::Running);
    assert!(started.elapsed() < std::time::Duration::from_secs(60));
    assert_eq!(
        rig.handles
            .wait_run("no-such-run", std::time::Duration::from_millis(50))
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
}

#[test]
fn reads_agent_runs_filters_and_run_durations() {
    let rig = rig();
    seed(&rig);
    let all = rig
        .handles
        .agent_runs(None, Some("p1"), None, Some("human:test"), false, None)
        .unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|row| matches!(
        row.finalize,
        wefton_feature_ports::sessions::FinalizeOutcome::NotRequested
    )));
    assert_eq!(
        rig.handles
            .agent_runs(Some("a1"), Some("p1"), None, None, false, None)
            .unwrap()
            .len(),
        2
    );
    assert!(
        rig.handles
            .agent_runs(Some("ghost"), Some("p1"), None, None, false, None)
            .unwrap()
            .is_empty()
    );
    let finalized = rig
        .handles
        .agent_runs(
            None,
            Some("p1"),
            Some("run_1"),
            Some("human:test"),
            false,
            None,
        )
        .unwrap();
    assert_eq!(finalized.len(), 1);
    assert_eq!(finalized[0].run.run_id, "run_1");
    assert!(matches!(
        finalized[0].finalize,
        wefton_feature_ports::sessions::FinalizeOutcome::AlreadyFinal
    ));
    assert_eq!(
        rig.handles
            .agent_runs(None, Some("p1"), None, None, true, None)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    let durations = rig
        .handles
        .run_durations("p1", &["run_1".to_string(), "missing".to_string()])
        .unwrap();
    assert_eq!(durations[0].turn_ids, vec!["turn-1".to_string()]);
    assert_eq!(durations[0].duration_ms, Some(42));
    assert!(durations[0].started_at.is_some());
    assert_eq!(durations[1].duration_ms, None);
    assert_eq!(durations[1].reason.as_deref(), Some("run_record_missing"));
}

#[test]
fn reads_retry_attempt_running() {
    let rig = rig();
    seed(&rig);
    let retry = ids("run_1", "s1", "att2");
    record_open(
        &rig.state.project,
        &retry,
        "2026-01-01T01:00:00.000Z",
        OpenAction::Open,
        None,
        Ok("runtime-3"),
    )
    .unwrap();
    let run = rig.handles.run_status("run_1").unwrap();
    assert_eq!(run.status, RunStatus::Running);
    let waited = rig
        .handles
        .wait_run("run_1", std::time::Duration::from_millis(50))
        .unwrap();
    assert_eq!(waited.status, RunStatus::Running);
}

#[test]
fn reads_status_projections() {
    let rig = rig();
    seed(&rig);
    assert_eq!(
        rig.handles.latest_event("p1").unwrap_err().code,
        ErrorCode::NotFound
    );
    rig.state
        .project
        .insert(
            "usage-lifecycle-events",
            &wefton_state_ports::store::InsertRecord {
                id: "evt-1".into(),
                fields: [
                    ("eventId".into(), JsonValue::String("evt-1".into())),
                    ("projectId".into(), JsonValue::String("p1".into())),
                    ("kind".into(), JsonValue::String("leader_turn_start".into())),
                    ("currentLeaderId".into(), JsonValue::String("a1".into())),
                    ("activeWork".into(), JsonValue::Bool(true)),
                    ("evaluationId".into(), JsonValue::String("eval-1".into())),
                    (
                        "observedAt".into(),
                        JsonValue::String("2026-01-01T02:00:00.000Z".into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    let event = rig.handles.latest_event("p1").unwrap();
    assert_eq!(event.event_id, "evt-1");
    assert_eq!(event.project_id, "p1");
    assert_eq!(event.evaluation_id, "eval-1");
    assert_eq!(event.current_leader_id.as_deref(), Some("a1"));
    assert_eq!(event.active_work, Some(true));
    assert_eq!(
        event.event,
        wefton_contracts::usage_outcome_records::UsageLifecycleKind::LeaderTurnStart
    );
    let unknown = rig.handles.request_status("p1", "m-unknown").unwrap();
    let JsonValue::Object(unknown) = unknown else {
        panic!("object status")
    };
    assert_eq!(unknown.get("older_reply"), Some(&JsonValue::Bool(false)));
    assert_eq!(unknown.get("reply_message_id"), Some(&JsonValue::Null));

    rig.state
        .global
        .insert(
            "messages",
            &owner_message(OwnerMsg {
                project: "p1",
                id: "m1",
                from: "leader",
                to: "worker",
                kind: "QUESTION",
                in_reply_to: None,
                extra: &[],
                seq: 1,
            }),
        )
        .unwrap();
    rig.state
        .global
        .insert(
            "messages",
            &owner_message(OwnerMsg {
                project: "p1",
                id: "reply-1",
                from: "worker",
                to: "leader",
                kind: "ANSWER",
                in_reply_to: Some("m1"),
                extra: &[],
                seq: 2,
            }),
        )
        .unwrap();
    let found = rig.handles.request_status("p1", "m1").unwrap();
    let JsonValue::Object(found) = found else {
        panic!("object status")
    };
    assert_eq!(found.get("older_reply"), Some(&JsonValue::Bool(false)));
    assert_eq!(
        found.get("reply_message_id"),
        Some(&JsonValue::String("reply-1".into()))
    );
    assert_eq!(
        found.get("run_id"),
        Some(&JsonValue::String("run_1".into()))
    );
    let older = rig.handles.request_status("p1", "m-unknown").unwrap();
    let JsonValue::Object(older) = older else {
        panic!("object status")
    };
    assert_eq!(older.get("older_reply"), Some(&JsonValue::Bool(true)));
    assert_eq!(older.get("reply_message_id"), Some(&JsonValue::Null));
    let runner = rig.handles.runner_status("p1", "human:test").unwrap();
    let JsonValue::Object(runner) = runner else {
        panic!("object runner")
    };
    assert_eq!(
        runner.get("running_count"),
        Some(&JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(1)
        ))
    );
    assert_eq!(
        runner.get("total_runs"),
        Some(&JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(2)
        ))
    );
    assert_eq!(
        rig.handles.runner_status("p1", "bogus").unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        rig.handles.latest_event("no-project").unwrap_err().code,
        ErrorCode::NotFound
    );
}

#[test]
fn reads_request_status_finds_global_store_reply() {
    let rig = rig();
    seed(&rig);

    rig.state
        .global
        .insert(
            "messages",
            &owner_message(OwnerMsg {
                project: "p1",
                id: "m1",
                from: "leader",
                to: "worker",
                kind: "QUESTION",
                in_reply_to: None,
                extra: &[],
                seq: 1,
            }),
        )
        .unwrap();
    rig.state
        .global
        .insert(
            "messages",
            &owner_message(OwnerMsg {
                project: "p1",
                id: "reply-real",
                from: "worker",
                to: "leader",
                kind: "ANSWER",
                in_reply_to: Some("m1"),
                extra: &[],
                seq: 2,
            }),
        )
        .unwrap();
    let found = rig.handles.request_status("p1", "m1").unwrap();
    let JsonValue::Object(found) = found else {
        panic!("object status")
    };
    assert_eq!(
        found.get("reply_message_id"),
        Some(&JsonValue::String("reply-real".into()))
    );
    assert_eq!(found.get("older_reply"), Some(&JsonValue::Bool(false)));
    assert_eq!(
        found.get("run_id"),
        Some(&JsonValue::String("run_1".into()))
    );
}

#[test]
fn reads_request_status_ignores_unrelated_correlated_message() {
    let rig = rig();
    seed(&rig);
    rig.state
        .global
        .insert(
            "messages",
            &owner_message(OwnerMsg {
                project: "p1",
                id: "m1",
                from: "leader",
                to: "worker",
                kind: "QUESTION",
                in_reply_to: None,
                extra: &[],
                seq: 1,
            }),
        )
        .unwrap();

    rig.state
        .global
        .insert(
            "messages",
            &owner_message(OwnerMsg {
                project: "p1",
                id: "decoy-1",
                from: "spy",
                to: "bystander",
                kind: "INFO",
                in_reply_to: None,
                extra: &[("correlation_id", "m1"), ("thread_id", "m1")],
                seq: 2,
            }),
        )
        .unwrap();
    let status = rig.handles.request_status("p1", "m1").unwrap();
    let JsonValue::Object(status) = status else {
        panic!("object status")
    };
    assert_eq!(status.get("reply_message_id"), Some(&JsonValue::Null));
    assert_eq!(status.get("older_reply"), Some(&JsonValue::Bool(false)));
}

#[test]
fn reads_request_status_refuses_foreign_project_reply() {
    let rig = rig();
    seed(&rig);

    rig.state
        .global
        .insert(
            "messages",
            &owner_message(OwnerMsg {
                project: "p2",
                id: "foreign",
                from: "leader2",
                to: "worker2",
                kind: "QUESTION",
                in_reply_to: None,
                extra: &[],
                seq: 1,
            }),
        )
        .unwrap();
    rig.state
        .global
        .insert(
            "messages",
            &owner_message(OwnerMsg {
                project: "p2",
                id: "foreign-reply",
                from: "worker2",
                to: "leader2",
                kind: "ANSWER",
                in_reply_to: Some("foreign"),
                extra: &[],
                seq: 2,
            }),
        )
        .unwrap();
    let status = rig.handles.request_status("p1", "foreign").unwrap();
    let JsonValue::Object(status) = status else {
        panic!("object status")
    };
    assert_eq!(status.get("reply_message_id"), Some(&JsonValue::Null));
    assert_eq!(status.get("older_reply"), Some(&JsonValue::Bool(false)));
}
