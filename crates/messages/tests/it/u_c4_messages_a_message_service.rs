#[allow(dead_code, unused_imports)]
#[path = "../../../feature-ports/tests/it/u_n01_graph_owner_support/mod.rs"]
mod graph_support;

fn open_fixture_graph(graph: &mut wefton_feature_ports::compose::ServiceGraph) {
    use wefton_feature_ports::compose::{
        bind_service, bound_service, open_service_graph, service_handles,
    };
    let handles = service_handles(graph);
    let owner = graph_support::owner();
    for (slot, service) in graph_support::bindings(&owner) {
        if bound_service(&handles, slot).is_err() {
            bind_service(&handles, service).expect("bind fixture slot");
        }
    }
    open_service_graph(graph, &graph_support::deadline()).expect("open fixture graph");
}
use wefton_feature_ports::messages::MessageService;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
#[path = "message_service/fixtures.rs"]
mod input_fixtures;
use input_fixtures::fixtures;

#[test]
fn delivery_advances_only_legal_authorized_transitions() {
    use wefton_contracts::proto_vocab::DeliveryState;
    use wefton_state_ports::store::InsertRecord;
    let fx = fixtures::fx();
    let state = fixtures::state(&fx);
    let s = |v: &str| JsonValue::String(v.into());
    let fields = [
        ("schema_version", s("1.0")),
        ("message_id", s("m1")),
        ("project_id", s(fixtures::PROJECT)),
        ("from", s(fixtures::LEAD_ID)),
        ("to", s(fixtures::WORKER_ID)),
        ("type", s("QUESTION")),
        ("idempotency_key", s("key")),
        ("priority", s("normal")),
        ("delivery_state", s("QUEUED")),
        ("body", JsonValue::Object(Default::default())),
        ("response_required", JsonValue::Bool(true)),
        (
            "seq",
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
        ),
        ("queued_at", s("2026-01-01T00:00:00.000Z")),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v))
    .collect();
    state
        .store()
        .insert(
            "messages",
            &InsertRecord {
                id: "m1".into(),
                fields,
            },
        )
        .unwrap();
    let facade = fixtures::facade(&fx);
    assert_eq!(
        facade
            .advance_delivery("", fixtures::WORKER, DeliveryState::Routed, None)
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    assert_eq!(
        facade
            .advance_delivery("missing", fixtures::WORKER, DeliveryState::Routed, None)
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    assert_eq!(
        facade
            .advance_delivery("m1", "agent:other-1", DeliveryState::Routed, None)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        facade
            .advance_delivery("m1", fixtures::WORKER, DeliveryState::Injected, None)
            .unwrap_err()
            .code,
        ErrorCode::InvalidTransition
    );
    let JsonValue::Object(value) = facade
        .advance_delivery("m1", fixtures::WORKER, DeliveryState::Routed, None)
        .unwrap()
    else {
        panic!("message object")
    };
    assert_eq!(value.get("delivery_state"), Some(&s("ROUTED")));
    let row = state.store().get("messages", "m1").unwrap().unwrap();
    assert_eq!(row.fields.get("delivery_state"), Some(&s("ROUTED")));
    assert!(matches!(
        row.fields.get("routed_at"),
        Some(JsonValue::String(_))
    ));
}

#[test]
fn facade_tasks_delegates_to_list_tasks() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "t1", "READY", None, &[]);
    let owner = wefton_messages::task_lifecycle::list_tasks(&fx.tasks, fixtures::PROJECT).unwrap();
    let result = fixtures::facade(&fx).tasks(fixtures::PROJECT).unwrap();
    let expected: Vec<_> = owner
        .into_iter()
        .map(|t| wefton_feature_ports::messages::TaskSummary {
            id: t.id,
            project_id: t.project_id,
            creator: t.creator,
            assignee: t.assignee,
            description: t.description,
            state: t.state,
            created_at: t.created_at,
            updated_at: t.updated_at,
        })
        .collect();
    assert!(result == expected, "complete summaries match owner");
    let before = fixtures::snapshot(&fx);
    assert!(fixtures::facade(&fx).tasks("different").unwrap().is_empty());
    assert!(fixtures::snapshot(&fx) == before, "read only");
}

#[test]
fn facade_send_preserves_envelope_fields_and_is_idempotent() {
    let fx = fixtures::fx();
    let input = wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: fixtures::PROJECT.into(),
        from: fixtures::LEAD_ID.into(),
        to: fixtures::WORKER_ID.into(),
        message_type: wefton_contracts::proto_vocab::MessageType::Question,
        body: [("text".into(), JsonValue::String("please review".into()))].into(),
        idempotency_key: "key".into(),
        task_id: None,
        thread_id: Some("thread".into()),
        correlation_id: Some("correlation".into()),
        priority: None,
        response_required: Some(true),
        message_id: Some("message".into()),
        context_policy: None,
    };
    let facade = fixtures::facade(&fx);
    let first = facade.send(&input).unwrap();
    assert_eq!(first.thread_id.as_deref(), Some("thread"));
    assert_eq!(first.correlation_id.as_deref(), Some("correlation"));
    assert_eq!(facade.send(&input).unwrap(), first);
    let conflicting = wefton_contracts::proto_envelope::EnvelopeInput {
        correlation_id: Some("different".into()),
        ..input
    };
    assert_eq!(
        facade.send(&conflicting).unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(fixtures::records(&fx, "messages").len(), 1);
}

fn assert_task_not_found(error: &wefton_foundation::core_error::WeftonError) {
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(
        error.details.get("reason") == Some(&JsonValue::String("task_not_found".into())),
        "task_not_found reason"
    );
}

#[test]
fn facade_blank_task_id_is_task_not_found() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "ASSIGNED", Some(fixtures::WORKER_ID), &[]);
    let before = fixtures::snapshot(&fx);
    let facade = fixtures::facade(&fx);
    let artifacts = vec![JsonValue::Object(Default::default())];
    let checks = vec![JsonValue::Object(Default::default())];
    assert_task_not_found(&facade.get_task("").err().unwrap());
    assert_task_not_found(&facade.cancel_task("", fixtures::HUMAN).err().unwrap());
    assert_task_not_found(
        &facade
            .report_task("", fixtures::WORKER, &artifacts, &checks, Some("summary"))
            .err()
            .unwrap(),
    );
    assert_task_not_found(
        &facade
            .delegate_task("", fixtures::HUMAN, fixtures::WORKER_ID)
            .err()
            .unwrap(),
    );
    assert!(fixtures::snapshot(&fx) == before, "store unchanged");
}

#[test]
fn facade_held_owner_methods_refuse_typed() {
    let fx = fixtures::fx();
    let facade = fixtures::facade(&fx);
    let before = fixtures::snapshot(&fx);
    let ops = fixtures::operations(&fx);
    let agent_calls = fixtures::agent_calls(&fx);
    let e = facade.settle("t").err().unwrap();
    assert_eq!(e.code, ErrorCode::Unsupported);
    assert_eq!(
        e.details.get("reason"),
        Some(&JsonValue::String("owner_held".into()))
    );
    assert_eq!(e.message, "MessageRecovery::settle_message is held");
    assert_eq!(
        facade
            .withdraw_message("m", "actor", "reason")
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    let mut request = wefton_feature_ports::messages::WaitRequest {
        project_id: "p".into(),
        actor_ref: "a".into(),
        agent: None,
        for_kinds: "any".into(),
        since: None,
        timeout_ms: 1,
        poll_ms: 1,
    };
    let waited = facade.wait_for_events(&request).unwrap();
    let waited = match waited {
        JsonValue::Object(map) => map,
        _ => panic!("wait result is an object"),
    };
    assert_eq!(
        waited.get("timeout"),
        Some(&JsonValue::Bool(true)),
        "empty store times out"
    );
    assert_eq!(
        waited.get("cursor"),
        Some(&JsonValue::String("m0.a0.r0".into())),
        "heads of the empty fixture"
    );
    assert_eq!(
        waited.get("events"),
        Some(&JsonValue::Array(Vec::new())),
        "no events"
    );
    request.for_kinds = "invalid".into();
    let invalid = facade.wait_for_events(&request).err().unwrap();
    assert_eq!(invalid.code, ErrorCode::InvalidInput);
    assert!(
        invalid.details.get("reason") == Some(&JsonValue::String("invalid_wait_kind".into())),
        "error reason"
    );
    assert!(invalid.message == "invalid wait kind", "error message");
    assert!(fixtures::snapshot(&fx) == before, "store unchanged");
    assert!(fixtures::operations(&fx) > ops, "reads happened");
    assert_eq!(fixtures::agent_calls(&fx), agent_calls);
}

#[test]
fn facade_list_tasks_projects_views() {
    let a = fixtures::fx();
    let b = fixtures::fx();
    for fx in [&a, &b] {
        fixtures::raw_task(fx, "t1", "READY", None, &[]);
    }
    let before_a = fixtures::snapshot(&a);
    let before_b = fixtures::snapshot(&b);
    let owner =
        wefton_messages::msg_query::task_views(&fixtures::query(&b), fixtures::PROJECT).unwrap();
    let actual = fixtures::facade(&a).list_tasks(fixtures::PROJECT).unwrap();
    let expected: Vec<_> = owner.iter().map(expected_empty_view).collect();
    assert!(actual == expected, "whole views and ordering");
    assert!(
        fixtures::snapshot(&a) == before_a && fixtures::snapshot(&b) == before_b,
        "read only"
    );
}

#[test]
fn facade_say_agent_forwards_identical_request() {
    let fx = fixtures::fx();
    let req = wefton_feature_ports::messages::SayRequest {
        agent: "worker".into(),
        text: "hello".into(),
        actor: "human:a".into(),
        project_id: Some("p".into()),
        from: Some("a".into()),
        message_type: Some(wefton_contracts::proto_vocab::MessageType::Question),
        request_id: Some("request".into()),
        context: Some(wefton_contracts::proto_vocab::ContextPolicy::Fresh),
    };
    let result = fixtures::facade(&fx).say_agent(&req).unwrap();
    assert!(
        result == JsonValue::String("agent reply".into()),
        "agent reply unchanged"
    );
    let calls = fx.agents.say_calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(
        calls[0]
            == (
                req.agent.clone(),
                req.text.clone(),
                req.actor.clone(),
                req.project_id.clone(),
                req.from.clone(),
                req.message_type.clone(),
                req.request_id.clone(),
                req.context.clone()
            ),
        "request unchanged"
    );
    drop(calls);
    fx.agents
        .fail_say
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let error = fixtures::facade(&fx).say_agent(&req).err().unwrap();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.message == "agent refused", "error message");
    assert!(
        error.details.get("reason") == Some(&JsonValue::String("agent_refused".into())),
        "error reason"
    );
    assert_eq!(fx.agents.say_calls.lock().unwrap().len(), 2);
}

#[test]
fn facade_get_task_projects_task_view() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "READY", None, &[]);
    let before = fixtures::snapshot(&fx);
    let owner = wefton_messages::msg_query::task_view(&fixtures::query(&fx), "task-1").unwrap();
    let result = fixtures::facade(&fx).get_task("task-1").unwrap();
    assert!(result == expected_empty_view(&owner), "whole task view");
    assert!(fixtures::snapshot(&fx) == before, "read only");
}

#[test]
fn facade_create_task_maps_request() {
    let a = fixtures::fx();
    let b = fixtures::fx();
    let result = fixtures::facade(&a)
        .create_task(
            fixtures::PROJECT,
            fixtures::HUMAN,
            "work",
            &["done".into()],
            &[],
            None,
        )
        .unwrap();
    let req = wefton_messages::task_lifecycle::TaskCreateRequest {
        tier: None,
        project_id: fixtures::PROJECT.into(),
        actor: fixtures::HUMAN.into(),
        description: "work".into(),
        acceptance_criteria: vec!["done".into()],
        dependencies: vec![],
        assignee_agent_id: None,
        directive_source: None,
        meta: None,
        hops_max: None,
        mod_snapshot: None,
    };
    let mut owner = wefton_messages::task_lifecycle::create_task(&b.tasks, &req).unwrap();
    let a_records = fixtures::records(&a, "tasks");
    let b_records = fixtures::records(&b, "tasks");
    assert_eq!(a_records.len(), 1);
    assert_eq!(b_records.len(), 1);
    let mut expected_store = fixtures::snapshot(&b);
    let old_key = ("tasks".to_string(), b_records[0].id.clone());
    let mut saved = expected_store.remove(&old_key).unwrap();
    owner.id = a_records[0].id.clone();
    saved.id = owner.id.clone();
    expected_store.insert(("tasks".to_string(), owner.id.clone()), saved);
    assert!(result == expected_task(&owner), "whole task JSON");
    let reread = wefton_messages::task_lifecycle::get_task(&a.tasks, &owner.id).unwrap();
    assert!(
        reread == owner,
        "real writer record round trips through lifecycle reader"
    );
    assert!(
        fixtures::snapshot(&a) == expected_store,
        "stores match after normalizing generated IDs"
    );
}

#[test]
fn facade_created_task_round_trips_through_queries() {
    let fx = fixtures::fx();
    let facade = fixtures::facade(&fx);
    let created = facade
        .create_task(
            fixtures::PROJECT,
            fixtures::HUMAN,
            "round trip",
            &["acceptance".into()],
            &[],
            None,
        )
        .unwrap();
    let JsonValue::Object(created_fields) = created else {
        panic!("expected task object")
    };
    let Some(JsonValue::String(id)) = created_fields.get("id") else {
        panic!("expected task id")
    };
    assert!(
        created_fields.get("projectId") == Some(&JsonValue::String(fixtures::PROJECT.into())),
        "created project"
    );
    assert!(
        created_fields.get("acceptanceCriteria")
            == Some(&JsonValue::Array(vec![JsonValue::String(
                "acceptance".into()
            )])),
        "created criteria"
    );
    let before = fixtures::snapshot(&fx);
    let fetched = facade.get_task(id).unwrap();
    let JsonValue::Object(fetched_fields) = fetched else {
        panic!("expected task view")
    };
    for key in ["projectId", "acceptanceCriteria", "createdAt", "updatedAt"] {
        assert!(created_fields.contains_key(key), "created field present");
        assert!(
            fetched_fields.get(key) == created_fields.get(key),
            "query field matches creation"
        );
    }
    let listed = facade.list_tasks(fixtures::PROJECT).unwrap();
    assert!(listed.iter().any(|row| matches!(row, JsonValue::Object(fields) if fields.get("id") == Some(&JsonValue::String(id.clone())))), "created task listed");
    assert!(
        fixtures::snapshot(&fx) == before,
        "query leaves store unchanged"
    );
}

#[test]
fn facade_delegate_task_passes_arguments() {
    let a = fixtures::fx();
    let b = fixtures::fx();
    fixtures::raw_task(&a, "task-1", "READY", None, &[]);
    fixtures::raw_task(&b, "task-1", "READY", None, &[]);
    let value = fixtures::facade(&a)
        .delegate_task("task-1", fixtures::HUMAN, fixtures::WORKER_ID)
        .unwrap();
    let owner = wefton_messages::task_lifecycle::delegate_task(
        &b.tasks,
        "task-1",
        fixtures::HUMAN,
        fixtures::WORKER_ID,
        None,
    )
    .unwrap();
    assert!(value == expected_task(&owner), "whole task JSON");
    assert!(
        fixtures::snapshot(&a) == fixtures::snapshot(&b),
        "same store"
    );
}

#[test]
fn facade_report_task_maps_request() {
    let a = fixtures::fx();
    let b = fixtures::fx();
    fixtures::raw_task(&a, "task-1", "ASSIGNED", Some(fixtures::WORKER_ID), &[]);
    fixtures::raw_task(&b, "task-1", "ASSIGNED", Some(fixtures::WORKER_ID), &[]);
    let artifacts = vec![JsonValue::Object(Default::default())];
    let checks = vec![JsonValue::Object(Default::default())];
    let value = fixtures::facade(&a)
        .report_task(
            "task-1",
            fixtures::WORKER,
            &artifacts,
            &checks,
            Some("summary"),
        )
        .unwrap();
    let req = wefton_messages::task_lifecycle::TaskReportRequest {
        actor: fixtures::WORKER.into(),
        artifacts: artifacts.clone(),
        checks: checks.clone(),
        summary: Some("summary".into()),
        written_label: None,
    };
    let owner = wefton_messages::task_lifecycle::report_task(&b.tasks, "task-1", &req).unwrap();
    assert!(value == expected_task(&owner), "whole task JSON");
    assert!(
        fixtures::snapshot(&a) == fixtures::snapshot(&b),
        "same store"
    );
}

#[test]
fn facade_cancel_task_passes_arguments() {
    let a = fixtures::fx();
    let b = fixtures::fx();
    fixtures::raw_task(&a, "task-1", "READY", None, &[]);
    fixtures::raw_task(&b, "task-1", "READY", None, &[]);
    let value = fixtures::facade(&a)
        .cancel_task("task-1", fixtures::HUMAN)
        .unwrap();
    let owner =
        wefton_messages::task_lifecycle::cancel_task(&b.tasks, "task-1", fixtures::HUMAN).unwrap();
    assert!(value == expected_task(&owner), "whole task JSON");
    assert!(
        fixtures::snapshot(&a) == fixtures::snapshot(&b),
        "same store"
    );
}

#[test]
fn facade_unowned_methods_unsupported_without_call() {
    use wefton_contracts::usage_outcome_records::*;
    let fx = fixtures::fx();
    let facade = fixtures::facade(&fx);
    let before = fixtures::snapshot(&fx);
    let ops = fixtures::operations(&fx);
    let agent_calls = fixtures::agent_calls(&fx);
    let key = UsageNoticeKey::Legacy {
        identity: "key".into(),
    };
    let candidate = UsageNoticeCandidate {
        key: key.clone(),
        kind: UsageNoticeKind::LegacyIdle,
        body: "body".into(),
        evidence_snapshot: CandidateEvidence {
            evaluation_id: "eval".into(),
            observed_at_utc: std::time::UNIX_EPOCH,
            readings: vec![],
            binding_health: None,
            forecast: None,
            eligibility: None,
            unused_annotations: None,
            evidence_refs: vec![],
        },
        created_at_utc: std::time::UNIX_EPOCH,
        destination_role: NoticeDestinationRole::CurrentLeader,
        initial_wake_request: false,
        reset_at: None,
        latest_presentation_at: None,
    };
    let intent = WakeEscalationIntent {
        kind: DeliveryControlKind::Wake,
        candidate_key: key.clone(),
        latest_presentation_at: std::time::UNIX_EPOCH,
        requested_at: std::time::UNIX_EPOCH,
    };
    let errors = [
        facade.queued_tasks("p").err().unwrap(),
        facade.eligibility("p", &[], "eval").err().unwrap(),
        facade.accept_notice(&candidate).err().unwrap(),
        facade.receipt(&key).err().unwrap(),
        facade.escalate_wake(&intent).err().unwrap(),
    ];
    for (e, method) in errors.into_iter().zip([
        "queued_tasks",
        "eligibility",
        "accept_notice",
        "receipt",
        "escalate_wake",
    ]) {
        assert_eq!(e.code, ErrorCode::Unsupported);
        assert!(
            e.details.get("reason")
                == Some(&JsonValue::String(format!("{method}_owner_unresolved"))),
            "error reason"
        );
        assert!(
            e.message == format!("{method} owner unresolved"),
            "error message"
        );
    }
    assert!(fixtures::snapshot(&fx) == before, "store unchanged");
    assert_eq!(fixtures::operations(&fx), ops);
    assert_eq!(fixtures::agent_calls(&fx), agent_calls);
}

#[test]
fn facade_inbox_and_queue_return_pages() {
    let fx = fixtures::fx();
    fixtures::agent(&fx, "worker");
    let query = fixtures::query(&fx);
    let facade = fixtures::facade(&fx);
    let before = fixtures::snapshot(&fx);
    let p = wefton_messages::msg_query::inbox(&query, "worker", 7, 10).unwrap();
    assert!(p.messages.is_empty());
    assert_eq!(p.next_cursor, 7);
    let q = wefton_messages::msg_query::queue(&query, "worker", "human:a", 7, 10).unwrap();
    assert!(q.items.is_empty());
    assert_eq!(q.next_cursor, 7);
    let expected_inbox = JsonValue::Object(std::collections::BTreeMap::from([
        ("messages".into(), JsonValue::Array(vec![])),
        (
            "nextCursor".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(7)),
        ),
    ]));
    let expected_queue = JsonValue::Object(std::collections::BTreeMap::from([
        ("agentId".into(), JsonValue::String("worker".into())),
        ("items".into(), JsonValue::Array(vec![])),
        (
            "nextCursor".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(7)),
        ),
    ]));
    assert!(
        facade.inbox("worker", 7, 10).unwrap() == expected_inbox,
        "inbox page"
    );
    assert!(
        facade.queue("worker", "human:a", 7, 10).unwrap() == expected_queue,
        "queue page"
    );
    assert!(fixtures::snapshot(&fx) == before, "read only");
}

#[test]
fn facade_inbox_queue_zero_cursor_and_limit() {
    let fx = fixtures::fx();
    fixtures::agent(&fx, "worker");
    let query = fixtures::query(&fx);
    let facade = fixtures::facade(&fx);
    let before = fixtures::snapshot(&fx);

    let p = wefton_messages::msg_query::inbox(&query, "worker", 0, 10).unwrap();
    assert!(p.messages.is_empty());
    assert_eq!(p.next_cursor, 0);
    let expected_inbox_a = JsonValue::Object(std::collections::BTreeMap::from([
        ("messages".into(), JsonValue::Array(vec![])),
        (
            "nextCursor".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(0)),
        ),
    ]));
    assert!(
        facade.inbox("worker", 0, 10).unwrap() == expected_inbox_a,
        "inbox page"
    );

    let p = wefton_messages::msg_query::inbox(&query, "worker", 7, 0).unwrap();
    assert!(p.messages.is_empty());
    assert_eq!(p.next_cursor, 7);
    let expected_inbox_b = JsonValue::Object(std::collections::BTreeMap::from([
        ("messages".into(), JsonValue::Array(vec![])),
        (
            "nextCursor".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(7)),
        ),
    ]));
    assert!(
        facade.inbox("worker", 7, 0).unwrap() == expected_inbox_b,
        "inbox page"
    );

    let q = wefton_messages::msg_query::queue(&query, "worker", "human:a", 0, 10).unwrap();
    assert!(q.items.is_empty());
    assert_eq!(q.next_cursor, 0);
    let expected_queue_c = JsonValue::Object(std::collections::BTreeMap::from([
        ("agentId".into(), JsonValue::String("worker".into())),
        ("items".into(), JsonValue::Array(vec![])),
        (
            "nextCursor".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(0)),
        ),
    ]));
    assert!(
        facade.queue("worker", "human:a", 0, 10).unwrap() == expected_queue_c,
        "queue page"
    );

    let q = wefton_messages::msg_query::queue(&query, "worker", "human:a", 7, 0).unwrap();
    assert!(q.items.is_empty());
    assert_eq!(q.next_cursor, 7);
    let expected_queue_d = JsonValue::Object(std::collections::BTreeMap::from([
        ("agentId".into(), JsonValue::String("worker".into())),
        ("items".into(), JsonValue::Array(vec![])),
        (
            "nextCursor".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(7)),
        ),
    ]));
    assert!(
        facade.queue("worker", "human:a", 7, 0).unwrap() == expected_queue_d,
        "queue page"
    );

    assert!(fixtures::snapshot(&fx) == before, "read only");
}

fn composed(
    fx: &fixtures::Fx,
) -> (
    wefton_feature_ports::compose::ServiceGraph,
    std::sync::Arc<dyn MessageService>,
) {
    let fake = std::sync::Arc::new(input_fixtures::InputFake);
    let state = wefton_state_ports::compose::StateInputs {
        state: fixtures::state(fx),
        filesystem: fake.clone(),
        folder_guard: fake.clone(),
        token_issuer: fake.clone(),
        token_verifier: fake.clone(),
        held: std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
        data_dir: std::env::temp_dir().join("messages-service-state-inputs"),
    };
    let execution = wefton_execution_ports::compose::ExecutionInputs {
        process: fake.clone(),
        probe: fake.clone(),
        backend: fake.clone(),
        verification_probe: None,
        retained_backend: None,
        registration: fake.clone(),
        http: fake.clone(),
        clock: fx.clock.clone(),
        platform_scope: wefton_contracts::platform_records::PlatformScope {
            os: "test-os".into(),
            user_identity: "test-user".into(),
            data_dir_identity: "/fixture/root".into(),
            project_id: None,
        },
        transports: vec![],
        status_exclusion: std::sync::Arc::new(FakeStatusExclusion),
        child_environment: Default::default(),
        git_run: std::sync::Arc::new(FakeGitRun),
        runner_host: std::sync::Arc::new(TestRunnerHost),
        runtime_probe_inputs: std::sync::Arc::new(RefusingRuntimeProbeInput),
        os_events: fake,
    };
    let mut graph_for_handles_1 =
        wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let handles = std::sync::Arc::new(wefton_feature_ports::compose::service_handles(
        &graph_for_handles_1,
    ));
    wefton_feature_ports::compose::bind_service(
        &handles,
        wefton_feature_ports::compose::BoundService::Agents(fx.agents.clone()),
    )
    .unwrap();
    wefton_messages::msg_send::construct(&state, &execution, &handles).unwrap();
    assert!(matches!(
        wefton_feature_ports::compose::bound_service(
            &handles,
            wefton_feature_ports::compose::ServiceSlot::MessageRecovery,
        ),
        Ok(wefton_feature_ports::compose::BoundService::MessageRecovery(_))
    ));
    open_fixture_graph(&mut graph_for_handles_1);
    match wefton_feature_ports::compose::bound_service(
        &handles,
        wefton_feature_ports::compose::ServiceSlot::Messages,
    )
    .unwrap()
    {
        wefton_feature_ports::compose::BoundService::Messages(service) => {
            (graph_for_handles_1, service)
        }
        _ => panic!("wrong service"),
    }
}

#[test]
fn construct_binds_facade_as_messages() {
    let fx = fixtures::fx();
    let (_graph_for_service, service) = composed(&fx);
    assert_eq!(
        service.tasks("p").unwrap(),
        Vec::<wefton_feature_ports::messages::TaskSummary>::new()
    );
    let input = wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: "p".into(),
        from: "a".into(),
        to: "b".into(),
        message_type: wefton_contracts::proto_vocab::MessageType::Info,
        body: Default::default(),
        idempotency_key: "key".into(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    };
    let error = service.send(&input).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.message, "agent not found in project");
    assert_eq!(
        wefton_messages::msg_send::idempotency_window_ms(),
        604_800_000
    );
}

#[test]
fn construct_token_source_reads_unavailable() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "READY", None, &[]);
    let before = fixtures::records(&fx, "tasks");
    let (_graph_for_service, service) = composed(&fx);
    let JsonValue::Object(view) = service.get_task("task-1").expect("get_task works unwired")
    else {
        panic!("task view is an object")
    };
    let Some(JsonValue::Object(usage)) = view.get("token_usage") else {
        panic!("token_usage missing")
    };
    assert_eq!(
        usage.get("coverage"),
        Some(&JsonValue::String("unavailable".into()))
    );
    assert_eq!(
        usage.get("reasons"),
        Some(&JsonValue::Array(vec![JsonValue::String(
            "token_source_not_wired".into()
        )]))
    );
    let Some(JsonValue::Object(totals)) = usage.get("totals") else {
        panic!("totals missing")
    };
    for key in [
        "turns",
        "unknown_turns",
        "input_tokens",
        "output_tokens",
        "cached_input_tokens",
        "cached_output_tokens",
        "total_tokens",
    ] {
        assert_eq!(totals.get(key), Some(&JsonValue::Null), "{key} is unknown");
    }
    assert_eq!(usage.get("turns"), Some(&JsonValue::Array(vec![])));
    assert!(fixtures::records(&fx, "tasks") == before, "store unchanged");
}

fn expected_task(t: &wefton_messages::task_lifecycle::TaskRecord) -> JsonValue {
    use wefton_contracts::proto_vocab::TaskState::*;
    use wefton_foundation::core_error::JsonNumber;
    let string = |s: &str| JsonValue::String(s.into());
    let optional = |v: &Option<String>| v.as_ref().map(|s| string(s)).unwrap_or(JsonValue::Null);
    let number = |n| JsonValue::Number(JsonNumber::Unsigned(n));
    let strings = |v: &[String]| JsonValue::Array(v.iter().map(|x| string(x)).collect());
    let source = t
        .directive_source
        .as_ref()
        .map(|v| {
            JsonValue::Object(std::collections::BTreeMap::from([
                ("sourceId".into(), string(&v.source_id)),
                ("index".into(), number(v.index.into())),
            ]))
        })
        .unwrap_or(JsonValue::Null);
    let meta = t
        .meta
        .as_ref()
        .map(|v| {
            JsonValue::Object(std::collections::BTreeMap::from([(
                "checks".into(),
                strings(&v.checks),
            )]))
        })
        .unwrap_or(JsonValue::Null);
    let reason = t
        .cancel_reason
        .as_ref()
        .map(|v| {
            string(match v {
                wefton_messages::task_lifecycle::CancelReason::UpstreamFailed => "upstream_failed",
                wefton_messages::task_lifecycle::CancelReason::UpstreamCancelled => {
                    "upstream_cancelled"
                }
            })
        })
        .unwrap_or(JsonValue::Null);
    let state = match &t.state {
        Pending => "PENDING",
        Ready => "READY",
        Assigned => "ASSIGNED",
        InProgress => "IN_PROGRESS",
        Reported => "REPORTED",
        Verified => "VERIFIED",
        Done => "DONE",
        Failed => "FAILED",
        Cancelled => "CANCELLED",
    };
    let timestamp = |v: std::time::SystemTime| {
        let millis = v.duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
        let text = match millis {
            0 => "1970-01-01T00:00:00.000Z",
            1_000 => "1970-01-01T00:00:01.000Z",
            1_760_000_000_000 => "2025-10-09T08:53:20.000Z",
            _ => panic!("unexpected fixture time"),
        };
        string(text)
    };
    JsonValue::Object(std::collections::BTreeMap::from([
        ("id".into(), string(&t.id)),
        ("projectId".into(), string(&t.project_id)),
        ("creator".into(), string(&t.creator)),
        ("assignee".into(), optional(&t.assignee)),
        ("directiveSource".into(), source),
        ("meta".into(), meta),
        ("role".into(), optional(&t.role)),
        ("description".into(), string(&t.description)),
        ("acceptanceCriteria".into(), strings(&t.acceptance_criteria)),
        ("dependencies".into(), strings(&t.dependencies)),
        ("state".into(), string(state)),
        ("cancelReason".into(), reason),
        ("attempt".into(), number(t.attempt.into())),
        ("maxAttempt".into(), number(t.max_attempt.into())),
        (
            "reportedArtifacts".into(),
            JsonValue::Array(t.reported_artifacts.clone()),
        ),
        (
            "reportedChecks".into(),
            JsonValue::Array(t.reported_checks.clone()),
        ),
        ("checks".into(), JsonValue::Array(t.checks.clone())),
        (
            "runnerEvidence".into(),
            t.runner_evidence.clone().unwrap_or(JsonValue::Null),
        ),
        ("summary".into(), optional(&t.summary)),
        ("createdAt".into(), timestamp(t.created_at)),
        ("updatedAt".into(), timestamp(t.updated_at)),
        ("reportRevision".into(), number(t.report_revision)),
        ("blocked".into(), JsonValue::Bool(t.blocked)),
        ("closeNote".into(), optional(&t.close_note)),
        ("returnedPatchRef".into(), optional(&t.returned_patch_ref)),
        ("skills".into(), strings(&t.skills)),
        (
            "loopguard".into(),
            wefton_messages::task_lifecycle::loopguard::encode(&t.loopguard),
        ),
        (
            "lastTurnOutcome".into(),
            t.loopguard.last_outcome.map_or(JsonValue::Null, |outcome| {
                string(wefton_messages::task_lifecycle::loopguard::outcome_text(
                    outcome,
                ))
            }),
        ),
    ]))
}

fn expected_empty_view(v: &wefton_messages::msg_query::TaskView) -> JsonValue {
    use wefton_foundation::core_error::JsonNumber;
    assert!(v.review.reviewer.is_none() && v.review.artifact.is_none());
    assert!(
        v.token_usage.by_agent.is_empty()
            && v.token_usage.by_model.is_empty()
            && v.token_usage.turns.is_empty()
    );
    let JsonValue::Object(mut map) = expected_task(&v.task) else {
        panic!("expected object")
    };
    let n = |v: Option<u64>| {
        v.map(|x| JsonValue::Number(JsonNumber::Unsigned(x)))
            .unwrap_or(JsonValue::Null)
    };
    let t = &v.token_usage.totals;
    let totals = JsonValue::Object(std::collections::BTreeMap::from([
        ("turns".into(), n(Some(t.turns))),
        ("unknown_turns".into(), n(Some(t.unknown_turns))),
        ("input_tokens".into(), n(t.input_tokens)),
        ("output_tokens".into(), n(t.output_tokens)),
        ("cached_input_tokens".into(), n(t.cached_input_tokens)),
        ("cached_output_tokens".into(), n(t.cached_output_tokens)),
        ("total_tokens".into(), n(t.total_tokens)),
    ]));
    map.insert(
        "review".into(),
        JsonValue::Object(std::collections::BTreeMap::from([
            ("status".into(), JsonValue::String(v.review.status.clone())),
            ("reviewer".into(), JsonValue::Null),
            ("artifact".into(), JsonValue::Null),
        ])),
    );
    map.insert(
        "token_usage".into(),
        JsonValue::Object(std::collections::BTreeMap::from([
            ("totals".into(), totals),
            ("by_agent".into(), JsonValue::Array(vec![])),
            ("by_model".into(), JsonValue::Array(vec![])),
            ("turns".into(), JsonValue::Array(vec![])),
        ])),
    );
    JsonValue::Object(map)
}

#[test]
fn edge_refusals_exercised() {
    facade_unowned_methods_unsupported_without_call();
    facade_send_preserves_envelope_fields_and_is_idempotent();
    facade_held_owner_methods_refuse_typed();
    let fx = fixtures::fx();
    let before = fixtures::snapshot(&fx);
    let e = fixtures::facade(&fx).queued_tasks("other").err().unwrap();
    assert_eq!(e.code, ErrorCode::Unsupported);
    assert!(fixtures::snapshot(&fx) == before, "store unchanged");
}

#[test]
fn edge_delegates_exercised() {
    facade_tasks_delegates_to_list_tasks();
    facade_get_task_projects_task_view();
    facade_create_task_maps_request();
    facade_delegate_task_passes_arguments();
    facade_report_task_maps_request();
    facade_cancel_task_passes_arguments();
    facade_list_tasks_projects_views();
    facade_inbox_and_queue_return_pages();
    facade_say_agent_forwards_identical_request();
    construct_binds_facade_as_messages();
    let fx = fixtures::fx();
    assert_eq!(fixtures::facade(&fx).tasks("none").unwrap().len(), 0);
}

#[test]
fn edge_wait_kind_refusals() {
    let fx = fixtures::fx();
    let facade = fixtures::facade(&fx);
    let mut request = wefton_feature_ports::messages::WaitRequest {
        project_id: "p".into(),
        actor_ref: "a".into(),
        agent: None,
        for_kinds: String::new(),
        since: None,
        timeout_ms: 0,
        poll_ms: 0,
    };
    for kind in ["", "   ", "天"] {
        request.for_kinds = kind.into();
        let error = facade.wait_for_events(&request).err().unwrap();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(
            error.details.get("reason") == Some(&JsonValue::String("invalid_wait_kind".into())),
            "error reason"
        );
        assert!(error.message == "invalid wait kind", "error message");
    }
    request.for_kinds = "any".into();
    request.timeout_ms = 1;
    request.poll_ms = 1;
    let waited = facade.wait_for_events(&request).unwrap();
    let waited = match waited {
        JsonValue::Object(map) => map,
        _ => panic!("wait result is an object"),
    };
    assert_eq!(
        waited.get("timeout"),
        Some(&JsonValue::Bool(true)),
        "empty store times out"
    );
}

#[test]
fn edge_owner_refusals() {
    facade_blank_task_id_is_task_not_found();
    facade_say_agent_forwards_identical_request();
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "READY", None, &[]);
    let before = fixtures::snapshot(&fx);
    let error = fixtures::facade(&fx).get_task("").err().unwrap();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert!(fixtures::snapshot(&fx) == before, "store unchanged");
}

#[test]
fn edge_report_empty_task_id() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "ASSIGNED", Some(fixtures::WORKER_ID), &[]);
    let before = fixtures::snapshot(&fx);
    let artifacts = vec![JsonValue::Object(Default::default())];
    let checks = vec![JsonValue::Object(Default::default())];
    let error = fixtures::facade(&fx)
        .report_task("", fixtures::WORKER, &artifacts, &checks, Some("summary"))
        .err()
        .unwrap();
    assert_task_not_found(&error);
    assert!(fixtures::snapshot(&fx) == before, "report store unchanged");
}

#[test]
fn edge_cancel_empty_task_id() {
    let fx = fixtures::fx();
    fixtures::raw_task(&fx, "task-1", "READY", None, &[]);
    let before = fixtures::snapshot(&fx);
    let error = fixtures::facade(&fx)
        .cancel_task("", fixtures::HUMAN)
        .err()
        .unwrap();
    assert_task_not_found(&error);
    assert!(fixtures::snapshot(&fx) == before, "cancel store unchanged");
}

#[test]
fn e36_facade_inbox_queued_at_iso() {
    let fx = fixtures::fx();
    fixtures::agent(&fx, fixtures::WORKER_ID);

    let sender = fixtures::sender(&fx);
    let result = wefton_messages::msg_send::send_message(
        &sender,
        &wefton_messages::msg_send::SendRequest {
            project_id: fixtures::PROJECT.into(),
            from: fixtures::LEAD_ID.into(),
            to: fixtures::WORKER_ID.into(),
            message_type: wefton_contracts::proto_vocab::MessageType::Info,
            body: Default::default(),
            task_id: None,
            response_required: false,
            idempotency_key: "e36-inbox-key".into(),
            priority: None,
            context_policy: None,
            actor: fixtures::LEAD.into(),
        },
    )
    .unwrap();
    let message_id = result.record.id.clone();
    let inbox = fixtures::facade(&fx)
        .inbox(fixtures::WORKER_ID, 0, 10)
        .unwrap();
    let JsonValue::Object(fields) = inbox else {
        panic!("expected inbox object")
    };
    let Some(JsonValue::Array(messages)) = fields.get("messages") else {
        panic!("expected messages array")
    };
    assert!(messages.len() == 1, "exactly one message");
    let JsonValue::Object(first) = &messages[0] else {
        panic!("expected message object")
    };
    let expected_iso = "2025-10-09T08:53:20.000Z";
    let Some(JsonValue::String(queued_at)) = first.get("queued_at") else {
        panic!("queued_at missing")
    };
    assert!(
        queued_at == expected_iso,
        "inbox queued_at is ISO text: got {queued_at}, want {expected_iso}"
    );
    let records = fixtures::records(&fx, "messages");
    let stored = records
        .iter()
        .find(|r| r.id == message_id)
        .expect("stored message found");
    let Some(JsonValue::String(stored_queued_at)) = stored.fields.get("queued_at") else {
        panic!("stored queued_at missing")
    };
    assert!(
        stored_queued_at == expected_iso,
        "stored queued_at is ISO text: got {stored_queued_at}, want {expected_iso}"
    );
    assert!(
        queued_at == stored_queued_at,
        "facade and stored queued_at match"
    );
}

#[test]
fn e36_facade_task_turn_at_iso() {
    let fx = fixtures::fx();
    let created = fixtures::facade(&fx)
        .create_task(
            fixtures::PROJECT,
            fixtures::HUMAN,
            "turn task",
            &["accept".into()],
            &[],
            None,
        )
        .unwrap();
    let JsonValue::Object(fields) = created else {
        panic!("expected task object")
    };
    let Some(JsonValue::String(task_id)) = fields.get("id") else {
        panic!("expected task id")
    };
    let facade = fixtures::facade_with_tokens(&fx, task_id);
    let view = facade.get_task(task_id).unwrap();
    let JsonValue::Object(view_fields) = view else {
        panic!("expected task view")
    };
    let Some(JsonValue::Object(token_usage)) = view_fields.get("token_usage") else {
        panic!("token_usage missing")
    };
    let Some(JsonValue::Array(turns)) = token_usage.get("turns") else {
        panic!("turns missing")
    };
    assert!(turns.len() == 1, "exactly one turn");
    let JsonValue::Object(first_turn) = &turns[0] else {
        panic!("expected turn object")
    };
    let expected_iso = "2025-10-09T08:53:20.000Z";
    let Some(JsonValue::String(at)) = first_turn.get("at") else {
        panic!("turn at missing")
    };
    assert!(
        at == expected_iso,
        "turn at is ISO text: got {at}, want {expected_iso}"
    );
}

struct FakeStatusExclusion;

impl wefton_execution_ports::process::StatusExclusionPort for FakeStatusExclusion {
    fn exclude_from_status(
        &self,
        _repo: &std::path::Path,
        _entry: &str,
        _git: &wefton_foundation::git_repo::GitRepo,
    ) -> wefton_execution_ports::process::StatusExcludeOutcome {
        wefton_execution_ports::process::StatusExcludeOutcome::Applied
    }
}

struct TestRunnerHost;
impl wefton_execution_ports::runner_host::RunnerHostPort for TestRunnerHost {
    fn daemon_spawn_request(
        &self,
        _: &str,
    ) -> Result<
        wefton_execution_ports::process::ProcessSpawnRequest,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unused test host")
    }
    fn self_pid(&self) -> Result<u32, wefton_foundation::core_error::WeftonError> {
        panic!("unused test host")
    }
    fn process_start_identity(
        &self,
        _: u32,
        _: std::time::Duration,
    ) -> Result<Option<std::time::SystemTime>, wefton_foundation::core_error::WeftonError> {
        panic!("unused test host")
    }
    fn terminate_tree(
        &self,
        _: u32,
        _: Option<std::time::SystemTime>,
        _: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _: std::time::Duration,
    ) -> Result<
        wefton_execution_ports::runner_host::RunnerTerminationOutcome,
        wefton_foundation::core_error::WeftonError,
    > {
        panic!("unused test host")
    }
}

struct RefusingRuntimeProbeInput;

impl wefton_execution_ports::transport::RuntimeProbeInputPort for RefusingRuntimeProbeInput {
    fn context(
        &self,
        _runtime_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::RuntimeProbeContextInput,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "service dependency unavailable".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
}

struct FakeGitRun;
impl wefton_execution_ports::process::GitRunPort for FakeGitRun {
    fn run_git(
        &self,
        _cwd: &std::path::Path,
        _args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        _input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<
        wefton_execution_ports::process::GitRunOutput,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "unused Git runner".to_owned(),
            details: Default::default(),
        })
    }
}

#[path = "message_service/delivery.rs"]
mod delivery;
