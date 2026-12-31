//! ACCEPTANCE:

#![cfg(target_os = "linux")]

use crate::harness;
use std::sync::Arc;
use wefton_feature_ports::messages::{MessageRecovery, ReplySettlement, reply_settlement_audit};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::InsertRecord;

const PROJECT: &str = "project_d56a0a0a0a0a0a0a0a0a0a0a0a0a0a0a";
const WORKER: &str = "agent_d56c0c0c0c0c0c0c0c0c0c0c0c0c0c0c";
const LEADER: &str = "agent_d56d0d0d0d0d0d0d0d0d0d0d0d0d0d0d";
const ACTOR: &str = "human:operator";
const RUNTIME: &str = "openai.codex";
const TASK: &str = "task_d56_a1";
const T0_SECS: u64 = 1_750_000_000;
const T1_SECS: u64 = 1_750_003_600;
const T2_SECS: u64 = 1_750_007_200;

fn text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}

fn format_clock(at: std::time::SystemTime) -> String {
    wefton_messages::msg_send::message_time::format_time(at).expect("fixture time formats")
}

fn test_clock(secs: u64) -> Arc<harness::lock_loss_support::FixedClock> {
    let clock = Arc::new(harness::lock_loss_support::FixedClock::default());
    set_clock(&clock, secs);
    clock
}

fn set_clock(clock: &harness::lock_loss_support::FixedClock, secs: u64) {
    clock
        .millis
        .store(secs * 1000, std::sync::atomic::Ordering::SeqCst);
}

fn seed_project_with_task(h: &harness::Prod, project: &str, task: &str, leader: &str) {
    h.seed_project(project);
    let state = h.state_inputs().state.clone();
    state
        .store()
        .update("projects", project, None, &mut |row| {
            row.fields.insert("openedBy".into(), text(ACTOR));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let worktree = h.data_dir().join(format!("worker-{project}"));
    std::fs::create_dir_all(&worktree).unwrap();
    std::fs::create_dir_all(worktree.join(".git")).unwrap();
    let store = state.project_store(project).unwrap();
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: task.into(),
                fields: [
                    ("projectId".into(), text(project)),
                    ("state".into(), text("READY")),
                    ("assignee".into(), text(leader)),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
}

fn seed_agent(h: &harness::Prod, project: &str, agent: &str, role: &str, runtime: &str) {
    h.seed_runtime(runtime);
    let state = h.state_inputs().state.clone();
    let global = state.store();
    if global.get("model-policy", "policy").unwrap().is_none() {
        let catalog = ["gpt-5.6-terra"]
            .map(|model| {
                JsonValue::Object(
                    [
                        ("model".into(), text(model)),
                        ("cli".into(), text(RUNTIME)),
                        ("cliId".into(), text(model)),
                        (
                            "efforts".into(),
                            JsonValue::Array([text("low"), text("high")].into()),
                        ),
                    ]
                    .into(),
                )
            })
            .to_vec();
        global
            .insert(
                "model-policy",
                &InsertRecord {
                    id: "policy".into(),
                    fields: [("catalog".into(), JsonValue::Array(catalog))].into(),
                },
            )
            .unwrap();
    }
    let worktree = h
        .data_dir()
        .join(format!("worker-{project}"))
        .to_str()
        .unwrap()
        .to_owned();
    let fields: std::collections::BTreeMap<String, JsonValue> = [
        ("projectId".into(), text(project)),
        ("role".into(), text(role)),
        ("name".into(), text(role)),
        ("status".into(), text("IDLE")),
        ("runtimePluginId".into(), text(runtime)),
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
        ("worktree".into(), text(&worktree)),
    ]
    .into_iter()
    .collect();
    state
        .project_store(project)
        .unwrap()
        .insert(
            "agents",
            &InsertRecord {
                id: agent.into(),
                fields,
            },
        )
        .unwrap();
}

fn send_request(h: &harness::Prod, key: &str) -> String {
    h.send(&wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: PROJECT.into(),
        from: LEADER.into(),
        to: WORKER.into(),
        message_type: wefton_contracts::proto_vocab::MessageType::Info,
        body: [("text".into(), text("d56 probe"))].into(),
        idempotency_key: key.into(),
        task_id: Some(TASK.into()),
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    })
    .expect("production send queues the request")
    .message_id
}

fn fix_queued_at(h: &harness::Prod, message_id: &str, queued_at: &str) {
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap()
        .update("messages", message_id, None, &mut |row| {
            row.fields.insert("queued_at".into(), text(queued_at));
            Ok(Some(row.clone()))
        })
        .unwrap();
}

fn make_settlement(
    message_id: &str,
    turn_id: &str,
    session_id: &str,
    reply_text: &str,
) -> ReplySettlement {
    let payload = serde_json::json!({
        "text": reply_text,
        "inReplyTo": message_id,
        "reason": "rate_limited",
        "attempts": 1,
        "agentId": WORKER,
    })
    .to_string();
    let addressed = vec![message_id.to_string()];
    let audit =
        reply_settlement_audit(PROJECT, WORKER, message_id, session_id, turn_id, &addressed)
            .expect("production audit binding");
    let settlement = ReplySettlement {
        project_id: PROJECT.to_string(),
        agent_id: WORKER.to_string(),
        message_id: message_id.to_string(),
        turn_id: turn_id.to_string(),
        runtime_session_id: session_id.to_string(),
        reply: payload,
        early: false,
        addressed_message_ids: addressed,
        audit,
    };
    settlement
        .validate()
        .expect("production settlement validates");
    settlement
}

fn settled_rows(h: &harness::Prod) -> Vec<wefton_state_ports::store::StoredRecord> {
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap()
        .list("settled-replies", &|_| true)
        .unwrap()
}

fn run_status(h: &harness::Prod, extra: &[&str], lang: &str) -> std::process::Output {
    let mut command = crate::harness::ext::wefton_command();
    command
        .args(["runner", "status", "--project", PROJECT, "--actor", ACTOR])
        .args(extra)
        .arg("--data-dir")
        .arg(h.data_dir())
        .env("WEFTON_LANG", lang);
    command.output().expect("installed binary runs")
}

fn setup() -> harness::Prod {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project_with_task(&h, PROJECT, TASK, LEADER);
    seed_agent(&h, PROJECT, LEADER, "leader", RUNTIME);
    seed_agent(&h, PROJECT, WORKER, "worker", RUNTIME);
    h
}

#[test]
fn lnx_d56_settled_at_is_settle_time() {
    let h = setup();
    let fake = test_clock(T0_SECS);
    let clock: Arc<dyn wefton_execution_ports::clock::ClockPort> = fake.clone();
    let t0 = format_clock(clock.now());
    let request_id = send_request(&h, "d56-a-1");
    fix_queued_at(&h, &request_id, &t0);
    set_clock(&fake, T1_SECS);
    let t1 = format_clock(clock.now());
    assert!(t1 > t0, "T1 {t1} is after T0 {t0}");
    let settlement = make_settlement(
        &request_id,
        "turn_d56_a",
        "session_d56_a",
        "d56 settle-time reply",
    );
    let owner = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
        h.state_inputs().state.clone(),
        clock.clone(),
    );
    owner
        .stage_reply(&settlement)
        .expect("production stage_reply");
    owner
        .settle_reply(&settlement)
        .expect("production settle_reply");
    let rows = settled_rows(&h);
    assert_eq!(rows.len(), 1, "one settlement: {rows:?}");
    assert_eq!(
        rows[0].fields.get("settled_at"),
        Some(&text(&t1)),
        "row records the settle time"
    );
    let out = run_status(&h, &["--json"], "en");
    assert!(
        out.status.success(),
        "JSON status succeeds: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("status prints one valid JSON line");
    let replies = value["terminalReplies"]
        .as_array()
        .expect("terminalReplies array");
    assert_eq!(replies.len(), 1, "one terminal reply: {replies:?}");
    assert_eq!(
        replies[0]["settledAt"],
        serde_json::json!(t1),
        "JSON shows T1"
    );
    let out = run_status(&h, &[], "en");
    assert!(out.status.success());
    let human = String::from_utf8(out.stdout).unwrap();
    assert!(human.contains("Settled at"), "text label: {human}");
    assert!(human.contains(&t1), "text shows T1: {human}");
    assert!(
        !human.contains(&t0),
        "text never shows the queue time: {human}"
    );
}

#[test]
fn lnx_d56_settle_replay_keeps_first_time() {
    let h = setup();
    let fake = test_clock(T0_SECS);
    let clock: Arc<dyn wefton_execution_ports::clock::ClockPort> = fake.clone();
    let t0 = format_clock(clock.now());
    let request_id = send_request(&h, "d56-b-1");
    fix_queued_at(&h, &request_id, &t0);
    set_clock(&fake, T1_SECS);
    let t1 = format_clock(clock.now());
    let settlement = make_settlement(
        &request_id,
        "turn_d56_b",
        "session_d56_b",
        "d56 replay reply",
    );
    let owner = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
        h.state_inputs().state.clone(),
        clock.clone(),
    );
    owner.stage_reply(&settlement).expect("stage");
    owner.settle_reply(&settlement).expect("first settle");
    owner
        .settle_reply(&settlement)
        .expect("replay succeeds without conflict");
    set_clock(&fake, T2_SECS);
    owner
        .settle_reply(&settlement)
        .expect("later replay still succeeds");
    let rows = settled_rows(&h);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].fields.get("settled_at"),
        Some(&text(&t1)),
        "replay keeps the first settle time"
    );
    let out = run_status(&h, &["--json"], "en");
    assert!(out.status.success());
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let replies = value["terminalReplies"].as_array().unwrap();
    assert_eq!(replies[0]["settledAt"], serde_json::json!(t1));
}

#[test]
fn lnx_d56_legacy_row_shows_unknown() {
    let h = setup();
    let request_id = send_request(&h, "d56-c-1");
    let queued_at = h
        .state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap()
        .get("messages", &request_id)
        .unwrap()
        .expect("request stored");
    let queued_at = match queued_at.fields.get("queued_at") {
        Some(JsonValue::String(at)) => at.clone(),
        other => panic!("queued_at is a string, got: {other:?}"),
    };
    let payload = serde_json::json!({
        "text": "d56 legacy reply",
        "inReplyTo": request_id,
    })
    .to_string();
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap()
        .insert(
            "settled-replies",
            &InsertRecord {
                id: "reply:legacy-d56".into(),
                fields: [
                    ("project_id".into(), text(PROJECT)),
                    ("agent_id".into(), text(WORKER)),
                    ("message_id".into(), text(&request_id)),
                    ("turn_id".into(), text("turn_legacy_d56")),
                    ("session_id".into(), text("session_legacy_d56")),
                    ("reply".into(), text(&payload)),
                    (
                        "addressed_message_ids".into(),
                        JsonValue::Array([text(&request_id)].into()),
                    ),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    let out = run_status(&h, &["--json"], "en");
    assert!(out.status.success());
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let replies = value["terminalReplies"].as_array().unwrap();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["settledAt"], serde_json::json!("unknown"));
    let out = run_status(&h, &["--json"], "zh-TW");
    assert!(out.status.success());
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let replies = value["terminalReplies"].as_array().unwrap();
    assert_eq!(replies[0]["settledAt"], serde_json::json!("未知"));
    let out = run_status(&h, &[], "en");
    assert!(out.status.success());
    let human = String::from_utf8(out.stdout).unwrap();
    assert!(human.contains("Settled at"), "EN label: {human}");
    assert!(human.contains("unknown"), "EN unknown: {human}");
    assert!(!human.contains(&queued_at), "never the queue time: {human}");
    let out = run_status(&h, &[], "zh-TW");
    assert!(out.status.success());
    let human = String::from_utf8(out.stdout).unwrap();
    assert!(human.contains("結算時間"), "zh-TW label: {human}");
    assert!(human.contains("未知"), "zh-TW unknown: {human}");
    assert!(!human.contains(&queued_at), "never the queue time: {human}");
}
