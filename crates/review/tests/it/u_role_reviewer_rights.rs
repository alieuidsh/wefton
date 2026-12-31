#![allow(dead_code, unused_imports)]

use crate::r13b_agents as agents;
use crate::r13b_history as history;
#[path = "review_copy_fakes.rs"]
mod review_copy_fakes;
use crate::r13b_sessions as sessions;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use review_copy_fakes::extra::attach;
use review_copy_fakes::*;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_review::review_record::{
    RecordRequest, ReviewRecorder, StoredReview, record_review, review_recorder, route_fail,
};
use wefton_review::review_verify_cli::{
    ReviewFreshness, VerifyRequest, VerifyStatus, review_cli, verify_exit_code, verify_reviews,
};
use wefton_review_rules::review_directives::{CheckLine, Verdict};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};

const PROJECT: &str = "test-project";
const TASK: &str = "task_1";

fn s(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn n(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn obj(pairs: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn artifact() -> JsonValue {
    obj(vec![
        ("format", n(2)),
        ("head", s("h1")),
        ("diffSha256", s("d1")),
    ])
}

fn reason_of(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        _ => String::new(),
    }
}

fn field(record: &wefton_state_ports::store::StoredRecord, key: &str) -> JsonValue {
    record.fields.get(key).cloned().unwrap_or(JsonValue::Null)
}

fn task_record(state: &Arc<FakeState>, id: &str) -> wefton_state_ports::store::StoredRecord {
    state
        .store
        .get("tasks", id)
        .expect("read")
        .expect("task exists")
}

fn seed_task(state: &Arc<FakeState>, round: u64, extra: Vec<(&str, JsonValue)>) {
    let mut fields: BTreeMap<String, JsonValue> = BTreeMap::new();
    for (key, value) in [
        ("projectId", s(PROJECT)),
        ("creator", s("lead")),
        ("assignee", s("worker")),
        ("state", s("REPORTED")),
        ("reportRevision", n(1)),
        ("mod", wefton_mods::core::builtin_selection().to_json()),
        ("reviewerAgentId", s("rev")),
        ("reworkRound", n(round)),
        ("reviews", JsonValue::Array(Vec::new())),
    ] {
        fields.insert(key.to_string(), value);
    }
    for (key, value) in extra {
        fields.insert(key.to_string(), value);
    }
    state
        .store
        .insert(
            "tasks",
            &InsertRecord {
                id: TASK.to_string(),
                fields,
            },
        )
        .expect("seed task");
}

struct Seed<'a> {
    id: &'a str,
    from: &'a str,
    seq: u64,
    model: &'a str,
    artifact: JsonValue,
}

fn seed_request_with(state: &Arc<FakeState>, seed: Seed<'_>) {
    let body = obj(vec![
        ("kind", s("review_request")),
        ("taskId", s(TASK)),
        ("reportRevision", n(1)),
        ("model", s(seed.model)),
        ("artifact", seed.artifact),
    ]);
    let fields: BTreeMap<String, JsonValue> = [
        ("project_id", s(PROJECT)),
        ("to", s("rev")),
        ("from", s(seed.from)),
        ("type", s("QUESTION")),
        ("body", body),
        ("seq", n(seed.seq)),
        ("delivery_state", s("DELIVERED")),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    state
        .store
        .insert(
            "messages",
            &InsertRecord {
                id: seed.id.to_string(),
                fields,
            },
        )
        .expect("seed request");
}

fn seed_request(state: &Arc<FakeState>) {
    seed_request_with(
        state,
        Seed {
            id: "msg_req1",
            from: "lead",
            seq: 1,
            model: "model-x",
            artifact: artifact(),
        },
    );
}

fn fake_agents(worktree: Option<&str>) -> Arc<agents::FakeAgents> {
    let mut map = BTreeMap::new();
    map.insert(
        "rev".to_string(),
        obj(vec![
            ("name", s("Reviewer")),
            ("model", s("model-x")),
            ("runtimePluginId", s("openai.codex")),
        ]),
    );
    let mut worker = vec![
        ("name", s("Worker")),
        ("runtimePluginId", s("anthropic.cli")),
    ];
    if let Some(path) = worktree {
        worker.push(("worktree", s(path)));
    }
    map.insert("worker".to_string(), obj(worker));
    Arc::new(agents::FakeAgents {
        agents: map,
        leader: Some("lead".to_string()),
        members: BTreeMap::new(),
    })
}

fn recorder_over(state: &Arc<FakeState>) -> ReviewRecorder {
    let ports: Arc<dyn StatePorts> = state.clone();
    let copies = Arc::new(copies_of(state));
    review_recorder(ports, fake_agents(None), copies).with_clock(Arc::new(FakeClock))
}

fn record_request(verdict: Verdict, summary: &str) -> RecordRequest {
    RecordRequest {
        task_id: TASK.to_string(),
        actor: "agent:rev".to_string(),
        reviewer_agent_id: "rev".to_string(),
        verdict,
        summary: Some(summary.to_string()),
        artifact: Some(artifact()),
        request_message_id: None,
        checks: Some(vec![CheckLine {
            name: "unit".to_string(),
            exit_code: 0,
        }]),
        findings: Vec::new(),
        read_only_review: Some(false),
    }
}

fn check_verdict(verdict: Verdict) {
    let state = make_state();
    seed_task(&state, 0, vec![]);
    seed_request(&state);
    let (_base, data, work) = setup_tree(&[("a.txt", "x")]);
    let copy = create_ok(&state, &data, &work, TASK, "rev", 1);
    attach(&state, "tmp_copy", &copy);
    let attached = field(&task_record(&state, "tmp_copy"), "reviewCopy");
    state
        .store
        .update("tasks", TASK, None, &mut |current| {
            current
                .fields
                .insert("reviewCopy".to_string(), attached.clone());
            Ok(Some(current.clone()))
        })
        .expect("attach copy");
    record_review(&recorder_over(&state), &record_request(verdict, "reviewed")).expect("record");
    assert!(!copy.root_dir.exists());
    assert_eq!(
        field(&task_record(&state, TASK), "reviewCopy"),
        JsonValue::Null
    );
    assert!(!audit_data(&state, "review.copy_removed").is_empty());
    rm(&data);
    rm(&work);
}

#[test]
fn verdict_pass_wipes_review_copy() {
    check_verdict(Verdict::Pass);
}

#[test]
fn verdict_fail_wipes_review_copy() {
    check_verdict(Verdict::Fail);
}

#[test]
fn second_review_gets_new_copy() {
    let state = make_state();
    seed_task(&state, 0, vec![]);
    seed_request(&state);
    let second_fields = task_record(&state, TASK).fields;
    let (_base, data, work) = setup_tree(&[("a.txt", "x")]);
    let first = create_ok(&state, &data, &work, TASK, "rev", 1);
    attach(&state, "tmp_first", &first);
    let attached = field(&task_record(&state, "tmp_first"), "reviewCopy");
    state
        .store
        .update("tasks", TASK, None, &mut |current| {
            current
                .fields
                .insert("reviewCopy".to_string(), attached.clone());
            Ok(Some(current.clone()))
        })
        .expect("attach copy");
    record_review(
        &recorder_over(&state),
        &record_request(Verdict::Pass, "reviewed"),
    )
    .expect("record");
    let second = create_ok(&state, &data, &work, "task_2", "rev", 1);
    attach(&state, "task_2", &second);
    state
        .store
        .update("tasks", "task_2", None, &mut |current| {
            current.fields.extend(second_fields.clone());
            Ok(Some(current.clone()))
        })
        .expect("seed second task");
    let mut request_fields = state
        .store
        .get("messages", "msg_req1")
        .unwrap()
        .unwrap()
        .fields;
    if let Some(JsonValue::Object(body)) = request_fields.get_mut("body") {
        body.insert("taskId".into(), s("task_2"));
    }
    state
        .store
        .insert(
            "messages",
            &InsertRecord {
                id: "msg_req2".into(),
                fields: request_fields,
            },
        )
        .unwrap();
    assert_ne!(first.root_dir, second.root_dir);
    assert!(!first.root_dir.exists());
    assert!(second.root_dir.exists());
    let mut request = record_request(Verdict::Pass, "second review");
    request.task_id = "task_2".into();
    record_review(&recorder_over(&state), &request).expect("record second review");
    assert!(!second.root_dir.exists());
    rm(&data);
    rm(&work);
}
