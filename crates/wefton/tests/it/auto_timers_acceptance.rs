//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;
use crate::harness::time_fmt::*;

use std::collections::BTreeMap;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StoredRecord};

const PROJECT: &str = "project_aacc0000000000000000000000000001";
const TASK: &str = "task_aacc0000000000000000000000000001";
const AUTHOR: &str = "agent_aacc0000000000000000000000000001";
const REVIEWER: &str = "agent_aacc0000000000000000000000000002";
const LEADER: &str = "agent_aacc0000000000000000000000000003";
const REQUEST: &str = "msg_acc_timers_request_____1";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn num(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn iso_now_minus(minutes: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    iso_ms(now - minutes as i64 * 60_000)
}

fn seed(h: &harness::Prod) {
    h.seed_project(PROJECT);
    let store = h
        .state_inputs()
        .state
        .project_store(PROJECT)
        .expect("harness acceptance project store");
    for (id, role) in [
        (REVIEWER, "reviewer"),
        (AUTHOR, "worker"),
        (LEADER, "leader"),
    ] {
        store
            .insert(
                "agents",
                &InsertRecord {
                    id: id.into(),
                    fields: [
                        ("projectId".into(), text(PROJECT)),
                        ("role".into(), text(role)),
                        ("status".into(), text("IDLE")),
                        ("paused".into(), JsonValue::Bool(true)),
                        ("runtimePluginId".into(), text("openai.codex")),
                        ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
                        (
                            "modelSelection".into(),
                            JsonValue::Object(
                                [
                                    ("model".into(), text("explicit")),
                                    ("effort".into(), text("explicit")),
                                ]
                                .into(),
                            ),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                },
            )
            .unwrap();
    }
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: TASK.into(),
                fields: [
                    ("projectId".into(), text(PROJECT)),
                    ("state".into(), text("REPORTED")),
                    ("assignee".into(), text(AUTHOR)),
                    ("creator".into(), text(LEADER)),
                    ("reviewerAgentId".into(), text(REVIEWER)),
                    ("reviewRequestMessageId".into(), text(REQUEST)),
                    ("reportRevision".into(), num(1)),
                    ("reworkRound".into(), num(0)),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    store
        .insert(
            "messages",
            &InsertRecord {
                id: REQUEST.into(),
                fields: BTreeMap::from([
                    ("schema_version".into(), text("1")),
                    ("message_id".into(), text(REQUEST)),
                    ("project_id".into(), text(PROJECT)),
                    ("from".into(), text(LEADER)),
                    ("to".into(), text(REVIEWER)),
                    ("type".into(), text("QUESTION")),
                    (
                        "body".into(),
                        JsonValue::Object(BTreeMap::from([
                            ("kind".into(), text("review_request")),
                            ("taskId".into(), text(TASK)),
                            ("reportRevision".into(), num(1)),
                            ("text".into(), text("review it")),
                        ])),
                    ),
                    ("idempotency_key".into(), text("seed-acc")),
                    ("seq".into(), num(1)),
                    ("delivery_state".into(), text("QUEUED")),
                    ("queued_at".into(), text(&iso_now_minus(17))),
                    ("priority".into(), text("normal")),
                    ("response_required".into(), JsonValue::Bool(false)),
                    ("thread_id".into(), JsonValue::Null),
                    ("correlation_id".into(), JsonValue::Null),
                    ("contextPolicy".into(), JsonValue::Null),
                    ("outcome".into(), JsonValue::Null),
                ]),
            },
        )
        .unwrap();
}

fn timer_blockers(h: &harness::Prod) -> Vec<StoredRecord> {
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .expect("harness acceptance project store")
        .list("messages", &|row| {
            row.fields.get("type") == Some(&text("BLOCKER"))
                && matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                    if body.get("kind") == Some(&text("timer_alert")))
        })
        .unwrap()
}

#[test]
fn auto_timers_acceptance_queued_review_alerts() {
    let h = harness::Prod::new();
    println!("data directory: {}", h.data_dir().display());
    seed(&h);
    let handlers = wefton::n01_commands::handlers();
    let (_, handler) = handlers
        .iter()
        .find(|(group, _)| *group == "runner")
        .expect("production runner handler is registered");
    let argv = vec![
        "runner".to_owned(),
        "run".to_owned(),
        "--once".to_owned(),
        "--project".to_owned(),
        PROJECT.to_owned(),
        "--actor".to_owned(),
        "human:test".to_owned(),
    ];
    let context = GlobalContext {
        data_dir: h.data_dir().to_path_buf(),
        data_source: "harness".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let mut out = Vec::new();
    handler(&argv, &context, &mut out).expect("production runner run --once succeeds");
    let blockers = timer_blockers(&h);
    assert_eq!(blockers.len(), 1, "one BLOCKER for the due review");
    let blocker = &blockers[0];
    assert_eq!(blocker.fields.get("to"), Some(&text(LEADER)));
    let key = format!("review_request:{REQUEST}:15");
    assert_eq!(
        blocker.fields.get("idempotency_key"),
        Some(&text(&key)),
        "idempotency key names kind, item and step"
    );
    let body = match blocker.fields.get("body") {
        Some(JsonValue::Object(body)) => match body.get("text") {
            Some(JsonValue::String(body)) => body.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    };
    for needle in [REQUEST, TASK, "15", "wefton task show", "審查", "--project"] {
        assert!(body.contains(needle), "missing {needle}: {body}");
    }
    assert!(!body.contains("review record"), "{body}");
    assert!(
        h.state_inputs()
            .state
            .project_store(PROJECT)
            .expect("harness acceptance project store")
            .get("runner-alerts", &key)
            .unwrap()
            .is_some(),
        "the alert key is recorded"
    );
}
