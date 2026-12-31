use crate::msg_query_fakes::*;
use std::collections::BTreeMap;
use std::sync::Arc;
use wefton_contracts::usage_records::{TokenIntervalCoverage, TokenSnapshot};
use wefton_messages::msg_query::inbox_digest;

#[test]
fn digest_filters_project() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "leader", "project_test", None, &[]);
    let first = message_row(
        "first",
        1,
        "worker-a",
        "leader",
        "ANSWER",
        "QUEUED",
        BTreeMap::new(),
    );
    let mut other = message_row(
        "other",
        2,
        "worker-b",
        "leader",
        "ANSWER",
        "QUEUED",
        BTreeMap::new(),
    );
    other.fields.insert(
        field_str("project_id", "other").0,
        field_str("project_id", "other").1,
    );
    store.insert("messages", other);
    store.insert("messages", first);
    let snapshot = TokenSnapshot {
        project_id: "project_test".to_string(),
        contributions: Vec::new(),
        earliest_retained_cursor: None,
        current_cursor: None,
        coverage: TokenIntervalCoverage::Complete,
        reasons: Vec::new(),
        observed_at_utc: std::time::UNIX_EPOCH,
    };
    let digest = inbox_digest(&fixture(store, snapshot), "leader", None).expect("digest");
    assert_eq!(
        digest
            .rows
            .iter()
            .map(|row| row.worker.as_str())
            .collect::<Vec<_>>(),
        vec!["worker-a"]
    );
}

use wefton_contracts::proto_vocab::{
    ContextPolicy, DeliveryState, MessagePriority, MessageType, TaskState,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_messages::msg_query::{
    WithdrawRefusal, inbox, message_status, queue, task_view, task_views,
};
use wefton_messages::task_lifecycle::CancelReason;

fn snapshot() -> TokenSnapshot {
    TokenSnapshot {
        project_id: "project_test".to_string(),
        contributions: Vec::new(),
        earliest_retained_cursor: None,
        current_cursor: None,
        coverage: TokenIntervalCoverage::Complete,
        reasons: Vec::new(),
        observed_at_utc: std::time::UNIX_EPOCH,
    }
}

#[test]
fn queue_withdraw_and_consuming_branches() {
    let store = Arc::new(FakeStore::new());
    let mut target = wefton_state_ports::store::StoredRecord {
        id: "worker".into(),
        version: 1,
        fields: BTreeMap::from([field_str("projectId", "project_test")]),
    };
    target.fields.insert(
        "currentTurn".into(),
        JsonValue::Object(BTreeMap::from([field_str("messageId", "m1")])),
    );
    store.insert("agents", target);
    for (id, seq, from, state) in [
        ("m1", 1, "worker", "QUEUED"),
        ("m2", 2, "other", "ROUTED"),
        ("m3", 3, "worker", "INJECTED"),
    ] {
        store.insert(
            "messages",
            message_row(id, seq, from, "worker", "INFO", state, BTreeMap::new()),
        );
    }
    let query = fixture(store, snapshot());
    let human = queue(&query, "worker", "human:test", 0, 20).expect("queue");
    assert_eq!(
        human
            .items
            .iter()
            .map(|i| (i.may_withdraw, i.withdraw_reason.clone(), i.consuming))
            .collect::<Vec<_>>(),
        vec![
            (true, None, true),
            (true, None, false),
            (false, Some(WithdrawRefusal::NotWithdrawable), false)
        ]
    );
    let sender = queue(&query, "worker", "agent:worker", 0, 20).expect("queue");
    assert_eq!(
        sender
            .items
            .iter()
            .map(|i| (i.may_withdraw, i.withdraw_reason.clone(), i.consuming))
            .collect::<Vec<_>>(),
        vec![
            (true, None, true),
            (false, Some(WithdrawRefusal::NotSender), false),
            (false, Some(WithdrawRefusal::NotWithdrawable), false)
        ]
    );
}

#[test]
fn message_unknown_enum_is_error() {
    let store = Arc::new(FakeStore::new());
    store.insert(
        "messages",
        message_row("bad", 1, "a", "b", "NOT_A_TYPE", "QUEUED", BTreeMap::new()),
    );
    let error = message_status(&fixture(store, snapshot()), "bad").expect_err("error");
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn task_unknown_enum_is_error() {
    let store = Arc::new(FakeStore::new());
    let mut task = task_row("bad", 1, "bad");
    task.fields
        .insert(field_str("state", "BOGUS").0, field_str("state", "BOGUS").1);
    store.insert("tasks", task);
    let error = task_view(&fixture(store, snapshot()), "bad").expect_err("error");
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn message_decodes_full_record() {
    let store = Arc::new(FakeStore::new());
    let mut row = message_row(
        "m",
        7,
        "sender",
        "receiver",
        "QUESTION",
        "ROUTED",
        BTreeMap::from([field_str("text", "hello")]),
    );
    row.fields.extend(BTreeMap::from([
        field_str("thread_id", "thread"),
        field_str("correlation_id", "corr"),
        field_str("task_id", "task"),
        field_str("priority", "urgent"),
        field_str("contextPolicy", "compact"),
        field_str("outcome", "ok"),
        field_str("schema_version", "1.1"),
        field_str("queued_at", "1970-01-01T00:00:42.000Z"),
    ]));
    row.fields
        .insert("response_required".into(), JsonValue::Bool(true));
    row.fields
        .insert("run_id".into(), JsonValue::String("run".into()));
    store.insert("messages", row);
    let status = message_status(&fixture(store, snapshot()), "m").expect("status");
    let e = &status.record.envelope;
    assert_eq!(
        (
            e.schema_version.as_str(),
            e.message_id.as_str(),
            e.project_id.as_str(),
            e.from.as_str(),
            e.to.as_str()
        ),
        ("1.1", "m", "project_test", "sender", "receiver")
    );
    assert_eq!(
        (
            e.message_type.clone(),
            e.priority.clone(),
            e.context_policy.clone(),
            e.response_required
        ),
        (
            MessageType::Question,
            MessagePriority::Urgent,
            Some(ContextPolicy::Compact),
            true
        )
    );
    assert_eq!(
        (
            e.task_id.as_deref(),
            e.thread_id.as_deref(),
            e.correlation_id.as_deref(),
            e.idempotency_key.as_str()
        ),
        (Some("task"), Some("thread"), Some("corr"), "key-fixed")
    );
    assert_eq!(e.body.get("text"), Some(&JsonValue::String("hello".into())));
    assert_eq!(
        (
            status.record.id.as_str(),
            status.record.seq,
            status.record.delivery_state.clone(),
            status.record.queued_at,
            status.record.outcome.as_deref()
        ),
        (
            "m",
            7,
            DeliveryState::Routed,
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(42),
            Some("ok")
        )
    );
}

#[test]
fn task_decodes_full_record() {
    let store = Arc::new(FakeStore::new());
    let mut row = task_row("t", 1, "description");
    row.fields.extend(BTreeMap::from([
        field_str("assignee", "worker"),
        field_str("role", "builder"),
        field_str("state", "PENDING"),
        field_str("cancelReason", "upstream_failed"),
        field_str("summary", "summary"),
        field_str("closeNote", "note"),
    ]));
    row.fields.insert(
        "directiveSource".into(),
        JsonValue::Object(BTreeMap::from([
            field_str("sourceId", "source"),
            field_u64("index", 2),
        ])),
    );
    row.fields.insert(
        "meta".into(),
        JsonValue::Object(BTreeMap::from([(
            "checks".into(),
            JsonValue::Array(vec![JsonValue::String("lint".into())]),
        )])),
    );
    for (key, value) in [
        ("acceptanceCriteria", "acceptance_criteria"),
        ("dependencies", "dependencies"),
        ("reportedArtifacts", "reported_artifacts"),
        ("reportedChecks", "reported_checks"),
        ("checks", "checks"),
    ] {
        row.fields.insert(
            key.into(),
            JsonValue::Array(vec![JsonValue::String(value.into())]),
        );
    }
    row.fields.insert(
        "runnerEvidence".into(),
        JsonValue::String("evidence".into()),
    );
    row.fields.insert("blocked".into(), JsonValue::Bool(true));
    store.insert("tasks", row);
    let task = task_view(&fixture(store, snapshot()), "t")
        .expect("view")
        .task;
    assert_eq!(
        (
            task.id.as_str(),
            task.project_id.as_str(),
            task.creator.as_str(),
            task.assignee.as_deref(),
            task.role.as_deref(),
            task.description.as_str()
        ),
        (
            "t",
            "project_test",
            "human:tester",
            Some("worker"),
            Some("builder"),
            "description"
        )
    );
    assert_eq!(
        (
            task.directive_source
                .as_ref()
                .map(|s| (s.source_id.as_str(), s.index)),
            task.meta.as_ref().map(|m| m.checks.clone())
        ),
        (Some(("source", 2)), Some(vec!["lint".to_string()]))
    );
    assert_eq!(
        (
            task.acceptance_criteria,
            task.dependencies,
            task.state,
            task.cancel_reason,
            task.attempt,
            task.max_attempt
        ),
        (
            vec!["acceptance_criteria".to_string()],
            vec!["dependencies".to_string()],
            TaskState::Pending,
            Some(CancelReason::UpstreamFailed),
            1,
            3
        )
    );
    assert!(
        (
            task.reported_artifacts,
            task.reported_checks,
            task.checks,
            task.runner_evidence
        ) == (
            vec![JsonValue::String("reported_artifacts".into())],
            vec![JsonValue::String("reported_checks".into())],
            vec![JsonValue::String("checks".into())],
            Some(JsonValue::String("evidence".into()))
        ),
        "reported artifacts, checks and runner evidence match"
    );
    assert_eq!(
        (
            task.summary.as_deref(),
            task.created_at,
            task.updated_at,
            task.report_revision,
            task.blocked,
            task.close_note.as_deref()
        ),
        (
            Some("summary"),
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(1),
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(1),
            1,
            true,
            Some("note")
        )
    );
}

#[test]
fn inbox_agent_get_error() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "leader", "project_test", None, &[]);
    store.fail_read("get", "agents:leader", 1);
    let query = fixture(store, snapshot());
    let error = inbox(&query, "leader", 0, 20).expect_err("store error");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message == UNAVAILABLE, "unavailable error message");
    assert!(error.details.is_empty());
}

#[test]
fn inbox_messages_list_error() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "leader", "project_test", None, &[]);
    store.fail_read("list", "messages", 1);
    let query = fixture(store, snapshot());
    let error = inbox(&query, "leader", 0, 20).expect_err("store error");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message == UNAVAILABLE, "unavailable error message");
    assert!(error.details.is_empty());
}

#[test]
fn inbox_sender_name_error() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "leader", "project_test", None, &[]);
    store.insert(
        "messages",
        message_row(
            "m",
            1,
            "sender",
            "leader",
            "INFO",
            "QUEUED",
            BTreeMap::new(),
        ),
    );
    store.fail_read("get", "agents:sender", 1);
    let query = fixture(store, snapshot());
    let error = inbox(&query, "leader", 0, 20).expect_err("store error");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message == UNAVAILABLE, "unavailable error message");
    assert!(error.details.is_empty());
}

#[test]
fn queue_busy_agent_error() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "leader", "project_test", None, &[]);
    store.fail_read("get", "agents:leader", 2);
    let query = fixture(store, snapshot());
    let error = queue(&query, "leader", "human:test", 0, 20).expect_err("store error");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message == UNAVAILABLE, "unavailable error message");
    assert!(error.details.is_empty());
}

#[test]
fn digest_project_agent_error() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "leader", "project_test", None, &[]);
    store.fail_read("get", "agents:leader", 1);
    let query = fixture(store, snapshot());
    let error = inbox_digest(&query, "leader", None).expect_err("store error");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message == UNAVAILABLE, "unavailable error message");
    assert!(error.details.is_empty());
}

#[test]
fn digest_task_list_error() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "leader", "project_test", None, &[]);
    store.fail_read("list", "tasks", 1);
    let query = fixture(store, snapshot());
    let error = inbox_digest(&query, "leader", Some("project_test")).expect_err("store error");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message == UNAVAILABLE, "unavailable error message");
    assert!(error.details.is_empty());
}

#[test]
fn digest_worker_name_error() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "leader", "project_test", None, &[]);
    store.insert(
        "messages",
        message_row(
            "m",
            1,
            "worker",
            "leader",
            "ANSWER",
            "QUEUED",
            BTreeMap::new(),
        ),
    );
    store.fail_read("get", "agents:worker", 2);
    let query = fixture(store, snapshot());
    let error = inbox_digest(&query, "leader", Some("project_test")).expect_err("store error");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message == UNAVAILABLE, "unavailable error message");
    assert!(error.details.is_empty());
}

#[test]
fn store_error_table() {
    struct Case {
        name: &'static str,
        op: &'static str,
        target: &'static str,
        kind: u8,
    }
    const CASES: &[Case] = &[
        Case {
            name: "message_get_error",
            op: "get",
            target: "messages:m",
            kind: 0,
        },
        Case {
            name: "task_get_error",
            op: "get",
            target: "tasks:t",
            kind: 1,
        },
        Case {
            name: "task_list_error",
            op: "list",
            target: "tasks",
            kind: 2,
        },
    ];
    crate::check_cases(
        CASES,
        |case| case.name,
        |case| {
            let store = Arc::new(FakeStore::new());
            store.fail_read(case.op, case.target, 1);
            let query = fixture(store, snapshot());
            let error = match case.kind {
                0 => message_status(&query, "m").expect_err("store error"),
                1 => task_view(&query, "t").expect_err("store error"),
                _ => task_views(&query, "project_test").expect_err("store error"),
            };
            assert_eq!(error.code, ErrorCode::Unsupported, "case {}", case.name);
            assert!(
                error.message == UNAVAILABLE,
                "case {}: unavailable error message",
                case.name
            );
            assert!(
                error.details.is_empty(),
                "case {}: details must be empty",
                case.name
            );
        },
    );
}

#[test]
fn message_replies_list_error() {
    let store = Arc::new(FakeStore::new());
    store.insert(
        "messages",
        message_row(
            "m",
            1,
            "sender",
            "worker",
            "QUESTION",
            "QUEUED",
            BTreeMap::new(),
        ),
    );
    store.fail_read("list", "messages", 1);
    let query = fixture(store, snapshot());
    let error = message_status(&query, "m").expect_err("store error");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message == UNAVAILABLE, "unavailable error message");
    assert!(error.details.is_empty());
}

#[test]
fn message_runs_list_error() {
    let store = Arc::new(FakeStore::new());
    store.insert(
        "messages",
        message_row(
            "m",
            1,
            "sender",
            "worker",
            "QUESTION",
            "QUEUED",
            BTreeMap::new(),
        ),
    );
    store.fail_read("list", "runs", 1);
    let query = fixture(store, snapshot());
    let error = message_status(&query, "m").expect_err("store error");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message == UNAVAILABLE, "unavailable error message");
    assert!(error.details.is_empty());
}

#[test]
fn task_reviewer_name_error() {
    let store = Arc::new(FakeStore::new());
    let mut task = task_row("t", 1, "task");
    task.fields.insert(
        "reviewerAgentId".into(),
        JsonValue::String("reviewer".into()),
    );
    store.insert("tasks", task);
    store.fail_read("get", "agents:reviewer", 1);
    let query = fixture(store, snapshot());
    let error = task_view(&query, "t").expect_err("store error");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.message == UNAVAILABLE, "unavailable error message");
    assert!(error.details.is_empty());
}

#[test]
fn task_attempt_overflow_is_error() {
    let store = Arc::new(FakeStore::new());
    let mut task = task_row("t", 1, "task");
    task.fields.insert(
        field_u64("attempt", u64::from(u32::MAX) + 1).0,
        field_u64("attempt", u64::from(u32::MAX) + 1).1,
    );
    store.insert("tasks", task);
    let error = task_view(&fixture(store, snapshot()), "t").expect_err("error");
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn unknown_enum_table() {
    struct Case {
        name: &'static str,
        field: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "delivery_unknown_enum",
            field: "delivery_state",
        },
        Case {
            name: "priority_unknown_enum",
            field: "priority",
        },
        Case {
            name: "context_unknown_enum",
            field: "contextPolicy",
        },
    ];
    crate::check_cases(
        CASES,
        |case| case.name,
        |case| {
            let store = Arc::new(FakeStore::new());
            let mut row = message_row(
                "m",
                1,
                "sender",
                "worker",
                "INFO",
                "QUEUED",
                BTreeMap::new(),
            );
            row.fields
                .insert(case.field.into(), JsonValue::String("BOGUS".into()));
            store.insert("messages", row);
            let error = message_status(&fixture(store, snapshot()), "m").expect_err("error");
            assert_eq!(error.code, ErrorCode::InvalidInput, "case {}", case.name);
        },
    );
}

#[test]
fn task_attempt_invalid_number_is_error() {
    let store = Arc::new(FakeStore::new());
    let mut task = task_row("t", 1, "task");
    task.fields
        .insert("attempt".into(), JsonValue::String("bad".into()));
    store.insert("tasks", task);
    let error = task_view(&fixture(store, snapshot()), "t").expect_err("error");
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn total_only_has_no_turn_counters() {
    let store = Arc::new(FakeStore::new());
    store.insert("tasks", task_row("task_a", 1, "A"));
    let mut tokens = snapshot();
    tokens.contributions.push(contribution(
        "agent-a",
        "task_a",
        None,
        wefton_contracts::usage_records::TokenCounters {
            input_count: None,
            output_count: None,
            cache_read_count: None,
            cache_write_count: None,
            total_count: Some(2),
        },
    ));
    let view = task_view(&fixture(store, tokens), "task_a").expect("view");
    assert!(view.token_usage.turns[0].tokens.is_none());
    assert!(view.token_usage.turns[0].unknown);
}

#[test]
fn budget_info_is_not_usage_notice() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "leader", "project_test", None, &[]);
    store.insert(
        "messages",
        message_row(
            "m",
            1,
            "worker",
            "leader",
            "INFO",
            "QUEUED",
            BTreeMap::from([field_str("text", "budget planning")]),
        ),
    );
    let digest = inbox_digest(&fixture(store, snapshot()), "leader", None).expect("digest");
    assert_eq!(digest.usage_notices.len(), 0);
}

#[test]
fn review_artifact_preserves_head_without_worktree_fingerprint() {
    let store = Arc::new(FakeStore::new());
    let mut task = task_row("task_a", 1, "A");
    task.fields.insert(
        "reviewerAgentId".into(),
        JsonValue::String("reviewer".into()),
    );
    let artifact = JsonValue::Object(BTreeMap::from([field_str("head", "0123456789abcdef")]));
    let review = JsonValue::Object(BTreeMap::from([
        field_str("reviewerAgentId", "reviewer"),
        ("artifact".into(), artifact),
    ]));
    task.fields
        .insert("reviews".into(), JsonValue::Array(vec![review]));
    store.insert("tasks", task);
    let view = task_view(&fixture(store, snapshot()), "task_a").expect("view");
    let artifact = view.review.artifact.expect("artifact");
    assert_eq!(artifact.head.as_deref(), Some("0123456789abcdef"));
    assert_eq!(artifact.current, None);
    assert_eq!(
        artifact.status,
        wefton_messages::msg_query::ArtifactFreshness::Unknown
    );
}

#[test]
fn k1_task_views_read_lifecycle_records() {
    use wefton_messages::task_lifecycle::{TaskCreateRequest, create_task, task_lifecycle};

    let store = Arc::new(FakeStore::writable());
    let state = integration_state(store.clone());
    let agents = Arc::new(FakeAgents);
    let clock = Arc::new(FakeClock);
    let graph_for_review = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let lifecycle = task_lifecycle(
        state,
        agents,
        std::sync::Arc::new(wefton_feature_ports::compose::service_handles(
            &graph_for_review,
        )),
        clock,
    );
    let request = TaskCreateRequest {
        tier: None,
        project_id: "project_test".into(),
        actor: "human:tester".into(),
        description: "Build the feature".into(),
        acceptance_criteria: vec!["Works".into()],
        dependencies: Vec::new(),
        assignee_agent_id: None,
        directive_source: None,
        meta: None,
        hops_max: None,
        mod_snapshot: None,
    };
    let created = create_task(&lifecycle, &request).expect("create task");
    let query = fixture(store, snapshot());
    let list = task_views(&query, "project_test").expect("project tasks");
    let other = task_views(&query, "another_project").expect("other project");
    let single = task_view(&query, &created.id).expect("task view");
    assert_eq!(list.len(), 1);
    assert_eq!(other.len(), 0);
    assert!(single.task == created, "created task matches projection");
    assert!(list[0] == single, "listed task view matches single view");
    assert_eq!(single.task.project_id, "project_test");
    assert_eq!(single.task.description, "Build the feature");
    assert_eq!(single.task.acceptance_criteria, vec!["Works"]);
    assert_eq!(
        single.task.created_at,
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(42)
    );
    assert_eq!(single.review.status, "NONE");
    assert!(single.review.reviewer.is_none());
    assert!(single.review.artifact.is_none());
    assert!(
        single.token_usage.totals
            == wefton_usage_rules::aggregate::TokenTotals {
                turns: 0,
                unknown_turns: 0,
                input_tokens: Some(0),
                output_tokens: Some(0),
                cached_input_tokens: Some(0),
                cached_output_tokens: Some(0),
                total_tokens: Some(0),
            },
        "task token totals match"
    );
    assert!(single.token_usage.by_agent.is_empty());
    assert!(single.token_usage.by_model.is_empty());
    assert!(single.token_usage.turns.is_empty());
}

#[test]
fn k1_inbox_reads_sent_messages() {
    use wefton_messages::msg_query::{MessageCategory, QueueItem};
    use wefton_messages::msg_send::{SendRequest, message_sender, send_message};
    use wefton_messages::task_lifecycle::task_lifecycle;

    let store = Arc::new(FakeStore::writable());
    agent(&store, "sender", "project_test", Some("Sender"), &[]);
    agent(&store, "recipient", "project_test", None, &[]);
    let state = integration_state(store.clone());
    let agents = Arc::new(FakeAgents);
    let clock = Arc::new(FakeClock);
    let graph_for_review = wefton_feature_ports::compose::service_graph(1).expect("test graph");
    let lifecycle = task_lifecycle(
        state.clone(),
        agents.clone(),
        std::sync::Arc::new(wefton_feature_ports::compose::service_handles(
            &graph_for_review,
        )),
        clock.clone(),
    );
    let sender = message_sender(state, agents, lifecycle, clock);
    let request = SendRequest {
        project_id: "project_test".into(),
        from: "sender".into(),
        to: "recipient".into(),
        message_type: MessageType::Info,
        body: BTreeMap::from([field_str("text", "hello")]),
        task_id: None,
        response_required: false,
        idempotency_key: "key-main".into(),
        priority: Some(MessagePriority::High),
        context_policy: Some(ContextPolicy::Continue),
        actor: "human:tester".into(),
    };
    let sent = send_message(&sender, &request).expect("send");
    let mut foreign = request.clone();
    foreign.project_id = "another_project".into();
    foreign.idempotency_key = "key-other".into();
    let other = send_message(&sender, &foreign).expect("send foreign");
    let query = fixture(store, snapshot());
    let page = inbox(&query, "recipient", 0, 50).expect("inbox");
    let pending = queue(&query, "recipient", "human:tester", 0, 50).expect("queue");
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.next_cursor, 1);
    assert!(
        page.messages[0].record == sent.record,
        "inbox record matches sent message"
    );
    assert_eq!(page.messages[0].category, MessageCategory::Notice);
    assert_eq!(page.messages[0].from_name.as_deref(), Some("Sender"));
    assert_ne!(page.messages[0].record.id, other.record.id);
    assert_eq!(pending.agent_id, "recipient");
    assert_eq!(pending.next_cursor, 1);
    assert!(
        pending.items
            == vec![QueueItem {
                id: sent.record.id.clone(),
                from: "sender".into(),
                message_type: MessageType::Info,
                status: DeliveryState::Queued,
                seq: 1,
                consuming: false,
                may_withdraw: true,
                withdraw_reason: None,
            }],
        "queued items match"
    );
}

#[test]
fn task_views_decode_js_iso_times() {
    let store = Arc::new(FakeStore::new());
    let mut newer = task_row("newer", 0, "newer");
    newer.fields.insert(
        "createdAt".into(),
        JsonValue::String("1970-01-01T00:00:50.000Z".into()),
    );
    newer.fields.insert(
        "updatedAt".into(),
        JsonValue::String("1970-01-01T00:00:50.000Z".into()),
    );
    let mut older = task_row("older", 0, "older");
    older.fields.insert(
        "createdAt".into(),
        JsonValue::String("1970-01-01T00:00:42.000Z".into()),
    );
    older.fields.insert(
        "updatedAt".into(),
        JsonValue::String("1970-01-01T00:00:43.000Z".into()),
    );
    store.insert("tasks", newer);
    store.insert("tasks", older);
    let views = task_views(&fixture(store, snapshot()), "project_test").expect("task views");
    assert_eq!(
        views
            .iter()
            .map(|view| view.task.id.as_str())
            .collect::<Vec<_>>(),
        vec!["older", "newer"]
    );
    assert_eq!(
        views[0].task.created_at,
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(42)
    );
    assert_eq!(
        views[0].task.updated_at,
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(43)
    );
}

#[test]
fn task_views_created_tie_sorts_by_id() {
    let store = Arc::new(FakeStore::new());
    for id in ["z", "a"] {
        let mut task = task_row(id, 0, id);
        task.fields.insert(
            "createdAt".into(),
            JsonValue::String("1970-01-01T00:00:42.000Z".into()),
        );
        store.insert("tasks", task);
    }
    let views = task_views(&fixture(store, snapshot()), "project_test").expect("task views");
    assert_eq!(
        views
            .iter()
            .map(|view| view.task.id.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "z"]
    );
}

#[test]
fn e36_task_query_rejects_millis() {
    use std::time::{Duration, UNIX_EPOCH};

    let store = Arc::new(FakeStore::new());
    let mut t = task_row("a", 0, "a");
    t.fields.insert(
        "createdAt".into(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1000)),
    );
    t.fields.insert(
        "updatedAt".into(),
        JsonValue::String("2026-11-13T04:00:00.000Z".into()),
    );
    store.insert("tasks", t);
    let v = task_view(&fixture(store.clone(), snapshot()), "a").expect("view");
    assert_eq!(v.task.created_at, UNIX_EPOCH);
    assert_eq!(
        v.task.updated_at,
        UNIX_EPOCH + Duration::from_secs(1_794_542_400)
    );

    let views = task_views(&fixture(store, snapshot()), "project_test").expect("views");
    let va = views.iter().find(|x| x.task.id == "a").unwrap();
    assert_eq!(va.task.created_at, UNIX_EPOCH);
    assert_eq!(
        va.task.updated_at,
        UNIX_EPOCH + Duration::from_secs(1_794_542_400)
    );

    let store = Arc::new(FakeStore::new());
    let mut t = task_row("b", 0, "b");
    t.fields
        .insert("createdAt".into(), JsonValue::String("1000".into()));
    t.fields.insert(
        "updatedAt".into(),
        JsonValue::String("2026-11-13T04:00:00.000Z".into()),
    );
    store.insert("tasks", t);
    let v = task_view(&fixture(store.clone(), snapshot()), "b").expect("view");
    assert_eq!(v.task.created_at, UNIX_EPOCH);
    assert_eq!(
        v.task.updated_at,
        UNIX_EPOCH + Duration::from_secs(1_794_542_400)
    );
    let views = task_views(&fixture(store, snapshot()), "project_test").expect("views");
    let vb = views.iter().find(|x| x.task.id == "b").unwrap();
    assert_eq!(vb.task.created_at, UNIX_EPOCH);
    assert_eq!(
        vb.task.updated_at,
        UNIX_EPOCH + Duration::from_secs(1_794_542_400)
    );

    let store = Arc::new(FakeStore::new());
    let mut t = task_row("c", 0, "c");
    t.fields.insert(
        "createdAt".into(),
        JsonValue::String("2026-11-13T04:00:00.000Z".into()),
    );
    t.fields.insert(
        "updatedAt".into(),
        JsonValue::String("2026-11-13T04:00:00.000Z".into()),
    );
    store.insert("tasks", t);
    let v = task_view(&fixture(store.clone(), snapshot()), "c").expect("view");
    assert_eq!(
        v.task.created_at,
        UNIX_EPOCH + Duration::from_secs(1_794_542_400)
    );
    assert_eq!(
        v.task.updated_at,
        UNIX_EPOCH + Duration::from_secs(1_794_542_400)
    );
    let views = task_views(&fixture(store, snapshot()), "project_test").expect("views");
    let vc = views.iter().find(|x| x.task.id == "c").unwrap();
    assert_eq!(
        vc.task.created_at,
        UNIX_EPOCH + Duration::from_secs(1_794_542_400)
    );
    assert_eq!(
        vc.task.updated_at,
        UNIX_EPOCH + Duration::from_secs(1_794_542_400)
    );
}
