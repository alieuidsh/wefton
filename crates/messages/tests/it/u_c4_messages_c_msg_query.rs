use std::collections::BTreeMap;
use std::sync::Arc;

use wefton_contracts::usage_records::{
    TokenContribution, TokenCounters, TokenIntervalCoverage, TokenSnapshot,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_messages::msg_query::{
    inbox, inbox_default_limit, inbox_digest, inbox_max_limit, message_status, queue, task_view,
    task_views,
};
use wefton_state_ports::store::{StorePort, StoredRecord};

use crate::msg_query_fakes::*;

#[test]
fn t11_backfill_recipient_run() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "worker", "project_test", Some("Worker"), &[]);
    store.insert(
        "messages",
        message_row(
            "msg_req",
            1,
            "leader",
            "worker",
            "QUESTION",
            "QUEUED",
            BTreeMap::new(),
        ),
    );
    store.insert(
        "runs",
        StoredRecord {
            id: "run_1".to_string(),
            version: 1,
            fields: BTreeMap::from([
                field_str("agentId", "worker"),
                field_str("requestMessageId", "msg_req"),
                field_str("runId", "run_backfill"),
            ]),
        },
    );
    let query = fixture(
        store,
        TokenSnapshot {
            project_id: "project_test".to_string(),
            contributions: Vec::new(),
            earliest_retained_cursor: None,
            current_cursor: None,
            coverage: TokenIntervalCoverage::Complete,
            reasons: Vec::new(),
            observed_at_utc: std::time::UNIX_EPOCH,
        },
    );
    let status = message_status(&query, "msg_req").expect("status");
    assert_eq!(status.run_id.as_deref(), Some("run_backfill"));
}

#[test]
fn t12_withdrawn_filtered() {
    let store = Arc::new(FakeStore::new());
    agent(
        &store,
        "recipient",
        "project_test",
        None,
        &["message.withdraw"],
    );
    store.insert(
        "messages",
        message_row(
            "msg_live",
            1,
            "sender",
            "recipient",
            "QUESTION",
            "QUEUED",
            BTreeMap::new(),
        ),
    );
    store.insert(
        "messages",
        message_row(
            "msg_gone",
            2,
            "sender",
            "recipient",
            "QUESTION",
            "WITHDRAWN",
            BTreeMap::new(),
        ),
    );
    let query = fixture(store.clone(), empty_snapshot());
    let page = queue(
        &query,
        "recipient",
        "human:tester",
        0,
        inbox_default_limit(),
    )
    .expect("queue");
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].id, "msg_live");
    assert_eq!(store.write_count(), 0);
}

#[test]
fn t18_separate_usage_notices() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "leader", "project_test", Some("Lead"), &[]);
    let mut usage_body = BTreeMap::new();
    usage_body.insert(
        "kind".to_string(),
        JsonValue::String("usage.held".to_string()),
    );
    usage_body.insert("text".to_string(), JsonValue::String("quota".to_string()));
    store.insert(
        "messages",
        message_row(
            "msg_usage",
            2,
            "worker",
            "leader",
            "INFO",
            "QUEUED",
            usage_body,
        ),
    );
    let mut answer_body = BTreeMap::new();
    answer_body.insert("text".to_string(), JsonValue::String("done".to_string()));
    store.insert(
        "messages",
        message_row(
            "msg_answer",
            3,
            "worker",
            "leader",
            "ANSWER",
            "QUEUED",
            answer_body,
        ),
    );
    let query = fixture(store, empty_snapshot());
    let digest = inbox_digest(&query, "leader", Some("project_test")).expect("digest");
    assert_eq!(digest.usage_notices.len(), 1);
    assert_eq!(digest.usage_notices[0].id, "msg_usage");
    assert_eq!(digest.rows.len(), 1);
    assert_eq!(
        digest.rows[0]
            .latest
            .as_ref()
            .map(|entry| entry.id.as_str()),
        Some("msg_answer")
    );
}

#[test]
fn e1_16_group_null_first() {
    let store = Arc::new(FakeStore::new());
    store.insert("tasks", task_row("task_a", 1, "A"));
    let counters = TokenCounters {
        input_count: Some(1),
        output_count: Some(1),
        cache_read_count: Some(0),
        cache_write_count: Some(0),
        total_count: Some(2),
    };
    let query = fixture(
        store,
        token_snapshot(vec![
            contribution("agent-z", "task_a", Some("model-z"), counters.clone()),
            contribution("agent-a", "task_a", None, counters),
        ]),
    );
    let view = task_view(&query, "task_a").expect("task view");
    assert_eq!(view.token_usage.by_model.len(), 2);
    assert_eq!(view.token_usage.by_model[0].key, None);
    assert_eq!(view.token_usage.by_model[1].key.as_deref(), Some("model-z"));
    assert_eq!(view.token_usage.by_model[0].totals.input_tokens, Some(1));
}

#[test]
fn t11_running_request_correlation() {
    let store = Arc::new(FakeStore::new());
    let mut worker_fields = BTreeMap::from([field_str("projectId", "project_test")]);
    worker_fields.insert(
        "currentTurn".to_string(),
        JsonValue::Object(BTreeMap::from([field_str("messageId", "msg_req")])),
    );
    store.insert(
        "agents",
        StoredRecord {
            id: "worker".to_string(),
            version: 1,
            fields: worker_fields,
        },
    );
    store.insert(
        "messages",
        message_row(
            "msg_req",
            1,
            "leader",
            "worker",
            "QUESTION",
            "INJECTED",
            BTreeMap::new(),
        ),
    );
    store.insert(
        "runs",
        StoredRecord {
            id: "run_live".to_string(),
            version: 1,
            fields: BTreeMap::from([
                field_str("agentId", "worker"),
                field_str("requestMessageId", "msg_req"),
                field_str("runId", "run_visible"),
            ]),
        },
    );
    let query = fixture(store, empty_snapshot());
    let status = message_status(&query, "msg_req").expect("status");
    assert_eq!(status.run_id.as_deref(), Some("run_visible"));
    assert_eq!(status.reply_message_id, None);
}

#[test]
fn t04_views_created_order() {
    let store = Arc::new(FakeStore::new());
    store.insert("tasks", task_row("task_new", 2, "new"));
    store.insert("tasks", task_row("task_old", 1, "old"));
    let query = fixture(store, empty_snapshot());
    let views = task_views(&query, "project_test").expect("views");
    assert_eq!(
        views
            .iter()
            .map(|view| view.task.id.as_str())
            .collect::<Vec<_>>(),
        vec!["task_old", "task_new"]
    );
}

#[test]
fn t11_unknown_message() {
    let store = Arc::new(FakeStore::new());
    let query = fixture(store, empty_snapshot());
    let err = message_status(&query, "missing").expect_err("missing");
    assert_eq!(err.code, ErrorCode::NotFound);
    assert!(matches!(
        err.details.get("reason"),
        Some(JsonValue::String(text)) if text == "message_not_found"
    ));
}

#[test]
fn t12_inbox_withdrawn_filtered() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "recipient", "project_test", None, &[]);
    store.insert(
        "messages",
        message_row(
            "msg_live",
            1,
            "sender",
            "recipient",
            "QUESTION",
            "QUEUED",
            BTreeMap::new(),
        ),
    );
    store.insert(
        "messages",
        message_row(
            "msg_gone",
            2,
            "sender",
            "recipient",
            "QUESTION",
            "WITHDRAWN",
            BTreeMap::new(),
        ),
    );
    let query = fixture(store, empty_snapshot());
    let page = inbox(&query, "recipient", 0, inbox_default_limit()).expect("inbox");
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].record.id, "msg_live");
}

#[test]
fn t18_default_agent_project() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "leader", "project_default", Some("L"), &[]);
    let query = fixture(store, empty_snapshot());
    let digest = inbox_digest(&query, "leader", None).expect("digest");
    assert_eq!(digest.project_id, "project_default");
}

#[test]
fn t18_digest_sorted() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "leader", "project_test", None, &[]);
    for (id, seq, task, worker) in [
        ("m3", 3, "a-", "worker-a"),
        ("m1", 1, "a", "worker-z"),
        ("m2", 2, "a", "worker-b"),
    ] {
        let mut row = message_row(
            id,
            seq,
            worker,
            "leader",
            "ANSWER",
            "QUEUED",
            BTreeMap::new(),
        );
        row.fields
            .insert("task_id".to_string(), JsonValue::String(task.to_string()));
        store.insert("messages", row);
    }
    let query = fixture(store, empty_snapshot());
    let digest = inbox_digest(&query, "leader", Some("project_test")).expect("digest");
    assert_eq!(
        digest
            .rows
            .iter()
            .map(|row| (row.task_id.as_deref(), row.worker.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (Some("a"), "worker-b"),
            (Some("a"), "worker-z"),
            (Some("a-"), "worker-a")
        ]
    );
}

#[test]
fn e1_16_missing_input_total() {
    let store = Arc::new(FakeStore::new());
    store.insert("tasks", task_row("task_a", 1, "A"));
    let query = fixture(
        store,
        token_snapshot(vec![contribution(
            "agent-a",
            "task_a",
            Some("m1"),
            TokenCounters {
                input_count: None,
                output_count: Some(2),
                cache_read_count: Some(0),
                cache_write_count: Some(0),
                total_count: None,
            },
        )]),
    );
    let view = task_view(&query, "task_a").expect("view");
    assert_eq!(view.token_usage.totals.input_tokens, None);
    assert_eq!(view.token_usage.totals.total_tokens, None);
    assert_eq!(
        view.token_usage.turns[0]
            .tokens
            .as_ref()
            .and_then(|t| t.input_count),
        None
    );
}

#[test]
fn e1_16_missing_output_unknown() {
    let store = Arc::new(FakeStore::new());
    store.insert("tasks", task_row("task_a", 1, "A"));
    let query = fixture(
        store,
        token_snapshot(vec![contribution(
            "agent-a",
            "task_a",
            Some("m1"),
            TokenCounters {
                input_count: Some(1),
                output_count: None,
                cache_read_count: Some(0),
                cache_write_count: Some(0),
                total_count: None,
            },
        )]),
    );
    let view = task_view(&query, "task_a").expect("view");
    assert!(view.token_usage.turns[0].unknown);
    assert_eq!(view.token_usage.totals.total_tokens, None);
}

#[test]
fn tokens_complete_unchanged() {
    let store = Arc::new(FakeStore::new());
    store.insert("tasks", task_row("task_a", 1, "A"));
    let query = fixture(
        store,
        token_snapshot(vec![contribution(
            "agent-a",
            "task_a",
            Some("m1"),
            TokenCounters {
                input_count: Some(3),
                output_count: Some(4),
                cache_read_count: Some(5),
                cache_write_count: Some(6),
                total_count: Some(7),
            },
        )]),
    );
    let usage = task_view(&query, "task_a").expect("view").token_usage;
    assert_eq!(usage.coverage, TokenIntervalCoverage::Complete);
    assert!(usage.reasons.is_empty());
    assert_eq!(usage.totals.turns, 1);
    assert_eq!(usage.totals.unknown_turns, 0);
    assert_eq!(usage.totals.input_tokens, Some(3));
    assert_eq!(usage.totals.output_tokens, Some(4));
    assert_eq!(usage.totals.cached_input_tokens, Some(5));
    assert_eq!(usage.totals.cached_output_tokens, Some(6));
    assert_eq!(usage.totals.total_tokens, Some(7));
    assert_eq!(usage.by_agent.len(), 1);
    assert_eq!(usage.by_model.len(), 1);
    assert_eq!(usage.turns.len(), 1);
    assert!(!usage.turns[0].unknown);
}

#[test]
fn tokens_reported_total_preserves_known_work_without_claiming_other_tasks() {
    let store = Arc::new(FakeStore::new());
    for id in ["task_a", "task_b"] {
        store.insert("tasks", task_row(id, 1, "test"));
    }
    let mut row = contribution(
        "agent",
        "task_a",
        None,
        TokenCounters {
            input_count: None,
            output_count: None,
            cache_read_count: None,
            cache_write_count: None,
            total_count: None,
        },
    );
    row.reported_total = Some(23);
    let query = fixture(store, token_snapshot(vec![row]));
    let views = task_views(&query, "project_test").unwrap();
    let known = &views[0].token_usage;
    assert_eq!(known.totals.total_tokens, Some(23));
    assert!(known.turns[0].unknown);
    assert_eq!(
        known.turns[0].tokens.as_ref().unwrap().total_count,
        Some(23)
    );
    let absent = &views[1].token_usage;
    assert_eq!(absent.coverage, TokenIntervalCoverage::Unavailable);
    assert_eq!(absent.totals.total_tokens, None);
    assert!(absent.turns.is_empty());
}

#[test]
fn tokens_incomplete_coverage_is_unknown_not_zero() {
    for coverage in [
        TokenIntervalCoverage::Partial,
        TokenIntervalCoverage::Unknown,
        TokenIntervalCoverage::Unavailable,
    ] {
        let store = Arc::new(FakeStore::new());
        store.insert("tasks", task_row("task_a", 1, "A"));
        let mut snapshot = token_snapshot(vec![contribution(
            "agent-a",
            "task_a",
            Some("m1"),
            TokenCounters {
                input_count: Some(3),
                output_count: Some(4),
                cache_read_count: Some(5),
                cache_write_count: Some(6),
                total_count: Some(7),
            },
        )]);
        snapshot.coverage = coverage.clone();
        snapshot.reasons = vec!["source_gap".to_string()];
        let usage = task_view(&fixture(store, snapshot), "task_a")
            .expect("view")
            .token_usage;
        assert_eq!(usage.coverage, coverage);
        assert_eq!(usage.reasons, vec!["source_gap".to_string()]);
        assert_eq!(usage.totals.input_tokens, None);
        assert_eq!(usage.totals.output_tokens, None);
        assert_eq!(usage.totals.cached_input_tokens, None);
        assert_eq!(usage.totals.cached_output_tokens, None);
        assert_eq!(usage.totals.total_tokens, None);
        assert!(usage.by_agent.is_empty() && usage.by_model.is_empty());
        if coverage == TokenIntervalCoverage::Partial {
            assert_eq!(usage.turns.len(), 1);
            assert_eq!(usage.turns[0].tokens.as_ref().unwrap().total_count, Some(7));
        } else {
            assert!(usage.turns.is_empty());
        }
    }
}

#[test]
fn e1_16_model_fallback() {
    let store = Arc::new(FakeStore::new());
    store.insert("tasks", task_row("task_a", 1, "A"));
    let query = fixture(
        store,
        token_snapshot(vec![contribution(
            "agent-a",
            "task_a",
            Some("m1"),
            TokenCounters {
                input_count: Some(1),
                output_count: Some(1),
                cache_read_count: Some(0),
                cache_write_count: Some(0),
                total_count: Some(2),
            },
        )]),
    );
    let view = task_view(&query, "task_a").expect("view");
    assert_eq!(view.token_usage.by_model[0].key.as_deref(), Some("m1"));
    assert_eq!(view.token_usage.turns[0].model.as_deref(), Some("m1"));
}

#[test]
fn e1_16_absent_counts() {
    let store = Arc::new(FakeStore::new());
    store.insert("tasks", task_row("task_a", 1, "A"));
    let query = fixture(
        store,
        token_snapshot(vec![contribution(
            "agent-a",
            "task_a",
            Some("m1"),
            TokenCounters {
                input_count: None,
                output_count: None,
                cache_read_count: None,
                cache_write_count: None,
                total_count: None,
            },
        )]),
    );
    let view = task_view(&query, "task_a").expect("view");
    assert!(view.token_usage.turns[0].unknown);
    assert_eq!(view.token_usage.turns[0].tokens, None);
}

#[test]
fn e1_16_no_approx_percent() {
    let store = Arc::new(FakeStore::new());
    store.insert("tasks", task_row("task_a", 1, "A"));
    let query = fixture(store, empty_snapshot());
    let view = task_view(&query, "task_a").expect("view");
    let wefton_messages::msg_query::TaskTokenUsage {
        coverage: _,
        reasons: _,
        totals: _,
        by_agent: _,
        by_model: _,
        turns: _,
    } = &view.token_usage;
    assert_eq!(view.token_usage.totals.turns, 0);
    assert!(view.token_usage.by_agent.is_empty());
    assert!(view.token_usage.by_model.is_empty());
    assert!(view.token_usage.turns.is_empty());
}

#[test]
fn t12_inbox_default_limit() {
    assert_eq!(inbox_default_limit(), 50);
}

#[test]
fn t12_inbox_max_limit() {
    assert_eq!(inbox_max_limit(), 200);
}

#[test]
fn t12_queue_other_agent() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "recipient", "project_test", None, &[]);
    let query = fixture(store, empty_snapshot());
    let err = queue(&query, "recipient", "agent:intruder", 0, 50).expect_err("forbidden");
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert!(matches!(
        err.details.get("reason"),
        Some(JsonValue::String(text)) if text == "inbox_not_own"
    ));
}

#[test]
fn t12_sender_name() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "recipient", "project_test", None, &[]);
    agent(&store, "sender", "project_test", Some("Sender Name"), &[]);
    store.insert(
        "messages",
        message_row(
            "msg_1",
            1,
            "sender",
            "recipient",
            "QUESTION",
            "QUEUED",
            BTreeMap::new(),
        ),
    );
    let query = fixture(store, empty_snapshot());
    let page = inbox(&query, "recipient", 0, 50).expect("inbox");
    assert_eq!(page.messages[0].from_name.as_deref(), Some("Sender Name"));
}

#[test]
fn t12_inbox_read_only() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "recipient", "project_test", None, &[]);
    store.insert(
        "messages",
        message_row(
            "msg_1",
            1,
            "sender",
            "recipient",
            "QUESTION",
            "QUEUED",
            BTreeMap::new(),
        ),
    );
    let query = fixture(store.clone(), empty_snapshot());
    let _ = inbox(&query, "recipient", 0, 50).expect("inbox");
    assert_eq!(store.write_count(), 0);
}

#[test]
fn t12_queue_read_only() {
    let store = Arc::new(FakeStore::new());
    agent(
        &store,
        "recipient",
        "project_test",
        None,
        &["message.withdraw"],
    );
    store.insert(
        "messages",
        message_row(
            "msg_1",
            1,
            "sender",
            "recipient",
            "QUESTION",
            "QUEUED",
            BTreeMap::new(),
        ),
    );
    let query = fixture(store.clone(), empty_snapshot());
    let _ = queue(&query, "recipient", "human:tester", 0, 50).expect("queue");
    assert_eq!(store.write_count(), 0);
}

#[test]
fn t18_digest_does_not_ack() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "leader", "project_test", None, &[]);
    store.insert(
        "messages",
        message_row(
            "msg_1",
            1,
            "worker",
            "leader",
            "BLOCKER",
            "QUEUED",
            BTreeMap::from([field_str("text", "blocked")]),
        ),
    );
    let query = fixture(store.clone(), empty_snapshot());
    let before = store
        .get("messages", "msg_1")
        .expect("get")
        .expect("row")
        .fields
        .get("delivery_state")
        .and_then(|value| match value {
            JsonValue::String(text) => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default();
    let _ = inbox_digest(&query, "leader", Some("project_test")).expect("digest");
    let after = store
        .get("messages", "msg_1")
        .expect("get")
        .expect("row")
        .fields
        .get("delivery_state")
        .and_then(|value| match value {
            JsonValue::String(text) => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default();
    assert_eq!(before, after);
    assert_eq!(before, "QUEUED");
}

fn queued_messages(store: &FakeStore, count: u64) {
    for seq in 1..=count {
        store.insert(
            "messages",
            message_row(
                &format!("msg_{seq}"),
                seq,
                "sender",
                "recipient",
                "QUESTION",
                "QUEUED",
                BTreeMap::new(),
            ),
        );
    }
}

#[test]
fn edge_inbox_agent_not_found() {
    let store = Arc::new(FakeStore::new());
    let query = fixture(store, empty_snapshot());
    for agent_id in ["", "   ", "missing", "recipient_ñ"] {
        let err = inbox(&query, agent_id, 0, 50).expect_err("not found");
        assert_eq!(err.code, ErrorCode::NotFound);
        assert!(matches!(
            err.details.get("reason"),
            Some(JsonValue::String(text)) if text == "agent_not_found"
        ));
    }
}

#[test]
fn edge_inbox_cursor_after_seq() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "recipient", "project_test", None, &[]);
    queued_messages(&store, 2);
    let query = fixture(store, empty_snapshot());
    let page = inbox(&query, "recipient", 1, 50).expect("inbox");
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].record.id, "msg_2");
    assert_eq!(page.next_cursor, 2);
}

#[test]
fn edge_inbox_limit_cases() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "recipient", "project_test", None, &[]);
    queued_messages(&store, 201);
    let query = fixture(store, empty_snapshot());
    let zero = inbox(&query, "recipient", 0, 0).expect("zero");
    assert!(zero.messages.is_empty());
    assert_eq!(zero.next_cursor, 0);
    let requested = inbox(&query, "recipient", 0, 50).expect("requested");
    assert_eq!(requested.messages.len(), 50);
    let below = inbox(&query, "recipient", 0, 199).expect("below");
    assert_eq!(below.messages.len(), 199);
    let at = inbox(&query, "recipient", 0, 200).expect("at");
    assert_eq!(at.messages.len(), 200);
    let above = inbox(&query, "recipient", 0, 201).expect("above");
    assert_eq!(above.messages.len(), 200);
}

#[test]
fn edge_inbox_valid_call() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "recipient", "project_test", None, &[]);
    queued_messages(&store, 1);
    let query = fixture(store, empty_snapshot());
    let page = inbox(&query, "recipient", 0, 50).expect("inbox");
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.next_cursor, 1);
}

#[test]
fn edge_queue_human_actor() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "recipient", "project_test", None, &[]);
    queued_messages(&store, 1);
    let query = fixture(store, empty_snapshot());
    let page = queue(&query, "recipient", "human:tester", 0, 50).expect("queue");
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].id, "msg_1");
}

#[test]
fn edge_queue_model_actor_reads_no_inbox() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "recipient", "project_test", None, &[]);
    queued_messages(&store, 1);
    let query = fixture(store, empty_snapshot());
    assert!(queue(&query, "recipient", "model:atlas", 0, 50).is_err());
}

#[test]
fn edge_queue_actor_forbidden() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "recipient", "project_test", None, &[]);
    let query = fixture(store, empty_snapshot());
    for actor in ["", "   ", "agent:ñ-intruder"] {
        let err = queue(&query, "recipient", actor, 0, 50).expect_err("forbidden");
        assert_eq!(err.code, ErrorCode::Forbidden);
        assert!(matches!(
            err.details.get("reason"),
            Some(JsonValue::String(text)) if text == "inbox_not_own"
        ));
    }
}

#[test]
fn edge_queue_agent_not_found() {
    let store = Arc::new(FakeStore::new());
    let query = fixture(store, empty_snapshot());
    for agent_id in ["", "   ", "missing", "recipient_ñ"] {
        let err = queue(&query, agent_id, "human:tester", 0, 50).expect_err("not found");
        assert_eq!(err.code, ErrorCode::NotFound);
        assert!(matches!(
            err.details.get("reason"),
            Some(JsonValue::String(text)) if text == "agent_not_found"
        ));
    }
}

#[test]
fn edge_queue_cursor_pages() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "recipient", "project_test", None, &[]);
    queued_messages(&store, 2);
    let query = fixture(store, empty_snapshot());
    let first = queue(&query, "recipient", "human:tester", 0, 50).expect("first");
    assert_eq!(first.items.len(), 2);
    assert_eq!(first.next_cursor, 2);
    let after = queue(&query, "recipient", "human:tester", 1, 50).expect("after");
    assert_eq!(after.items.len(), 1);
    assert_eq!(after.items[0].id, "msg_2");
    assert_eq!(after.next_cursor, 2);
}

#[test]
fn edge_queue_limit_cases() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "recipient", "project_test", None, &[]);
    queued_messages(&store, 201);
    let query = fixture(store, empty_snapshot());
    let zero = queue(&query, "recipient", "human:tester", 0, 0).expect("zero");
    assert!(zero.items.is_empty());
    assert_eq!(zero.next_cursor, 0);
    let requested = queue(&query, "recipient", "human:tester", 0, 50).expect("requested");
    assert_eq!(requested.items.len(), 50);
    let below = queue(&query, "recipient", "human:tester", 0, 199).expect("below");
    assert_eq!(below.items.len(), 199);
    let at = queue(&query, "recipient", "human:tester", 0, 200).expect("at");
    assert_eq!(at.items.len(), 200);
    let above = queue(&query, "recipient", "human:tester", 0, 201).expect("above");
    assert_eq!(above.items.len(), 200);
}

#[test]
fn edge_queue_valid_call() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "recipient", "project_test", None, &[]);
    queued_messages(&store, 1);
    let query = fixture(store, empty_snapshot());
    let page = queue(&query, "recipient", "human:tester", 0, 50).expect("queue");
    assert_eq!(page.agent_id, "recipient");
    assert_eq!(page.items.len(), 1);
}

#[test]
fn edge_status_not_found() {
    let store = Arc::new(FakeStore::new());
    let query = fixture(store, empty_snapshot());
    for message_id in ["", "   ", "msg_ñ", "msg_missing"] {
        let err = message_status(&query, message_id).expect_err("not found");
        assert_eq!(err.code, ErrorCode::NotFound);
        assert!(matches!(
            err.details.get("reason"),
            Some(JsonValue::String(text)) if text == "message_not_found"
        ));
    }
}

#[test]
fn edge_status_valid_query() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "worker", "project_test", None, &[]);
    store.insert(
        "messages",
        message_row(
            "msg_plain",
            1,
            "leader",
            "worker",
            "QUESTION",
            "QUEUED",
            BTreeMap::new(),
        ),
    );
    let query = fixture(store, empty_snapshot());
    let status = message_status(&query, "msg_plain").expect("status");
    assert_eq!(status.record.id, "msg_plain");
    assert_eq!(status.run_id, None);
    assert_eq!(status.reply_message_id, None);
}

#[test]
fn edge_digest_agent_not_found() {
    let store = Arc::new(FakeStore::new());
    let query = fixture(store, empty_snapshot());
    for agent_id in ["", "   ", "missing", "leader_ñ"] {
        let err = inbox_digest(&query, agent_id, Some("project_test")).expect_err("not found");
        assert_eq!(err.code, ErrorCode::NotFound);
        assert!(matches!(
            err.details.get("reason"),
            Some(JsonValue::String(text)) if text == "agent_not_found"
        ));
    }
}

#[test]
fn edge_digest_project_cases() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "leader", "project_test", None, &[]);
    let query = fixture(store, empty_snapshot());
    for project_id in ["", "   ", "project_missing", "projeto_ñ"] {
        let digest = inbox_digest(&query, "leader", Some(project_id)).expect("digest");
        assert_eq!(digest.project_id.as_str(), project_id);
        assert!(digest.rows.is_empty());
    }
}

#[test]
fn edge_digest_valid_call() {
    let store = Arc::new(FakeStore::new());
    agent(&store, "leader", "project_test", None, &[]);
    store.insert(
        "messages",
        message_row(
            "msg_1",
            1,
            "worker",
            "leader",
            "ANSWER",
            "QUEUED",
            BTreeMap::new(),
        ),
    );
    let query = fixture(store, empty_snapshot());
    let digest = inbox_digest(&query, "leader", Some("project_test")).expect("digest");
    assert_eq!(digest.rows.len(), 1);
    assert_eq!(digest.rows[0].worker, "worker");
    assert!(digest.usage_notices.is_empty());
}

#[test]
fn edge_task_not_found() {
    let store = Arc::new(FakeStore::new());
    let query = fixture(store, empty_snapshot());
    for task_id in ["", "   ", "task_ñ", "task_missing"] {
        let err = task_view(&query, task_id).expect_err("not found");
        assert_eq!(err.code, ErrorCode::NotFound);
        assert!(matches!(
            err.details.get("reason"),
            Some(JsonValue::String(text)) if text == "task_not_found"
        ));
    }
}

#[test]
fn edge_task_valid_query() {
    let store = Arc::new(FakeStore::new());
    store.insert("tasks", task_row("task_a", 1, "A"));
    let query = fixture(store, empty_snapshot());
    let view = task_view(&query, "task_a").expect("task view");
    assert_eq!(view.task.id, "task_a");
    assert_eq!(view.token_usage.totals.turns, 0);
}

#[test]
fn edge_task_views_projects() {
    let store = Arc::new(FakeStore::new());
    store.insert("tasks", task_row("task_a", 1, "A"));
    let query = fixture(store, empty_snapshot());
    for project_id in ["", "   ", "project_missing", "projeto_ñ"] {
        let views = task_views(&query, project_id).expect("views");
        assert!(views.is_empty());
    }
    let empty = fixture(Arc::new(FakeStore::new()), empty_snapshot());
    let views = task_views(&empty, "project_test").expect("views");
    assert!(views.is_empty());
}

#[test]
fn edge_task_views_valid_query() {
    let store = Arc::new(FakeStore::new());
    store.insert("tasks", task_row("task_old", 1, "old"));
    store.insert("tasks", task_row("task_new", 2, "new"));
    let query = fixture(store, empty_snapshot());
    let views = task_views(&query, "project_test").expect("views");
    assert_eq!(views.len(), 2);
}

fn empty_snapshot() -> TokenSnapshot {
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

fn token_snapshot(contributions: Vec<TokenContribution>) -> TokenSnapshot {
    TokenSnapshot {
        project_id: "project_test".to_string(),
        contributions,
        earliest_retained_cursor: None,
        current_cursor: None,
        coverage: TokenIntervalCoverage::Complete,
        reasons: Vec::new(),
        observed_at_utc: std::time::UNIX_EPOCH,
    }
}
