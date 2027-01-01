//! ACCEPTANCE: settled terminal-notice replies.

#![cfg(target_os = "linux")]

use crate::harness;

mod review_request;

use harness::sessions::host_request;
use wefton_contracts::proto_vocab::ContextPolicy;
use wefton_feature_ports::messages::{MessageRecovery, ReplySettlement, reply_settlement_audit};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::{InsertRecord, StorePort};

const PROJECT_A: &str = "project_a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0";
const PROJECT_B: &str = "project_b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0";
const WORKER: &str = "agent_c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0";
const LEADER: &str = "agent_d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0";
const LEADER_B: &str = "agent_d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1d1";
const WORKER_B: &str = "agent_c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2";
const ACTOR: &str = "human:operator";
const RUNTIME: &str = "openai.codex";
const TASK_A1: &str = "task_trd_a1";
const TASK_A2: &str = "task_trd_a2";
const TASK_B1: &str = "task_trd_b1";
const TASK_G4: &str = "task_trd_g4";

fn text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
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

#[allow(clippy::too_many_arguments)]
fn send_request(
    h: &harness::Prod,
    project: &str,
    task: &str,
    key: &str,
    body_text: &str,
    message_type: wefton_contracts::proto_vocab::MessageType,
    from: &str,
    to: &str,
) -> String {
    h.send(&wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: project.into(),
        from: from.into(),
        to: to.into(),
        message_type,
        body: [("text".into(), text(body_text))].into(),
        idempotency_key: key.into(),
        task_id: Some(task.into()),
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

fn fail_turn(h: &harness::Prod, project: &str, worker: &str, request_id: &str) {
    let mut request = host_request(worker, project, ACTOR);
    // The scripted transport uses one vendor thread. Keep it across tasks so
    // these tests exercise terminal settlements for both requests.
    request.context = Some(ContextPolicy::Continue);
    let error = h
        .run_host(&request)
        .expect_err("model refusal ends the run");
    assert!(
        error.code == wefton_foundation::core_error::ErrorCode::Unsupported
            || error.message.contains("turn_not_completed"),
        "production turn failure surfaces, got: {error:?}"
    );
    assert!(
        settled_rows(h, project)
            .iter()
            .any(|row| row.fields.get("message_id") == Some(&text(request_id))),
        "failed turn commits its terminal settlement for {request_id}"
    );
}

#[allow(clippy::too_many_arguments)]
fn settle_terminal_direct(
    h: &harness::Prod,
    project: &str,
    agent: &str,
    message_id: &str,
    turn_id: &str,
    session_id: &str,
    reply_text: &str,
) {
    let payload = serde_json::json!({
        "text": reply_text,
        "inReplyTo": message_id,
        "reason": "rate_limited",
        "attempts": 1,
        "agentId": agent,
    })
    .to_string();
    let addressed = vec![message_id.to_string()];
    let audit = reply_settlement_audit(project, agent, message_id, session_id, turn_id, &addressed)
        .expect("production audit binding");
    let settlement = ReplySettlement {
        project_id: project.to_string(),
        agent_id: agent.to_string(),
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
    let owner = h.production_settlement();
    owner
        .stage_reply(&settlement)
        .expect("production stage_reply");
    owner
        .settle_reply(&settlement)
        .expect("production settle_reply");
}

fn settled_rows(h: &harness::Prod, project: &str) -> Vec<wefton_state_ports::store::StoredRecord> {
    h.state_inputs()
        .state
        .project_store(project)
        .unwrap()
        .list("settled-replies", &|_| true)
        .unwrap()
}

fn settled_text(row: &wefton_state_ports::store::StoredRecord) -> String {
    match row.fields.get("reply") {
        Some(JsonValue::String(raw)) => serde_json::from_str::<serde_json::Value>(raw)
            .ok()
            .and_then(|value| value.get("text").cloned())
            .and_then(|text| text.as_str().map(str::to_owned))
            .expect("settled terminal payload carries text"),
        other => panic!("settled reply is a string, got: {other:?}"),
    }
}

fn run_status(
    h: &harness::Prod,
    project: &str,
    extra: &[&str],
    lang: &str,
) -> std::process::Output {
    let mut command = crate::harness::ext::wefton_command();
    command
        .args(["runner", "status", "--project", project, "--actor", ACTOR])
        .args(extra)
        .arg("--data-dir")
        .arg(h.data_dir())
        .env("WEFTON_LANG", lang);
    command.output().expect("installed binary runs")
}

#[test]
fn terminal_reply_cli_shows_settled_notice() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project_with_task(&h, PROJECT_A, TASK_A1, LEADER);
    seed_agent(&h, PROJECT_A, LEADER, "leader", RUNTIME);
    seed_agent(&h, PROJECT_A, WORKER, "worker", RUNTIME);
    let request_id = send_request(
        &h,
        PROJECT_A,
        TASK_A1,
        "trd-a1-1",
        "please harness-stall:model-refusal",
        wefton_contracts::proto_vocab::MessageType::Info,
        LEADER,
        WORKER,
    );
    fail_turn(&h, PROJECT_A, WORKER, &request_id);
    let rows = settled_rows(&h, PROJECT_A);
    assert_eq!(rows.len(), 1, "one committed settlement: {rows:?}");
    assert_eq!(
        rows[0].fields.get("message_id"),
        Some(&text(&request_id)),
        "settlement keys on the failed request"
    );
    let expected = settled_text(&rows[0]);
    let out = run_status(&h, PROJECT_A, &[], "en");
    assert!(
        out.status.success(),
        "status succeeds: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let human = String::from_utf8(out.stdout).expect("human output is UTF-8");
    assert!(
        human.contains("Terminal replies"),
        "section header: {human}"
    );
    assert!(human.contains(WORKER), "replying agent: {human}");
    assert!(human.contains(TASK_A1), "request task: {human}");
    assert!(
        human.contains(&format!("| {}", expected.replace('\n', "\n| "))),
        "decoded terminal text: {human}"
    );
    assert!(
        !human.contains("\"inReplyTo\""),
        "stored JSON is decoded, not printed raw: {human}"
    );
}

#[test]
fn terminal_reply_json_preserves_identity_and_text() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project_with_task(&h, PROJECT_A, TASK_A1, LEADER);
    seed_agent(&h, PROJECT_A, LEADER, "leader", RUNTIME);
    seed_agent(&h, PROJECT_A, WORKER, "worker", RUNTIME);
    let request_id = send_request(
        &h,
        PROJECT_A,
        TASK_A1,
        "trd-a2-1",
        "please harness-stall:model-refusal",
        wefton_contracts::proto_vocab::MessageType::Info,
        LEADER,
        WORKER,
    );
    fail_turn(&h, PROJECT_A, WORKER, &request_id);
    let rows = settled_rows(&h, PROJECT_A);
    assert_eq!(rows.len(), 1);
    let expected = settled_text(&rows[0]);
    let settled_at = match rows[0].fields.get("settled_at") {
        Some(JsonValue::String(at)) => at.clone(),
        other => panic!("settled_at is recorded at settle, got: {other:?}"),
    };
    let out = run_status(&h, PROJECT_A, &["--json"], "en");
    assert!(
        out.status.success(),
        "JSON status succeeds: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("status prints one valid JSON line");
    for field in ["daemon", "running", "quota_holds", "rate_holds", "waiting"] {
        assert!(
            value.get(field).is_some(),
            "existing field {field} preserved: {value}"
        );
    }
    let replies = value
        .get("terminalReplies")
        .and_then(|replies| replies.as_array())
        .expect("terminalReplies array present");
    assert_eq!(replies.len(), 1, "one terminal reply: {replies:?}");
    let entry = &replies[0];
    let keys: std::collections::BTreeSet<&str> = entry
        .as_object()
        .expect("reply is an object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        ["seq", "taskId", "from", "settledAt", "text"]
            .into_iter()
            .collect(),
        "exactly the approved keys: {entry}"
    );
    assert_eq!(
        entry["seq"],
        serde_json::json!(1),
        "settle sequence: {entry}"
    );
    assert_eq!(entry["taskId"], serde_json::json!(TASK_A1), "task: {entry}");
    assert_eq!(entry["from"], serde_json::json!(WORKER), "sender: {entry}");
    assert_eq!(
        entry["settledAt"],
        serde_json::json!(settled_at),
        "time: {entry}"
    );
    assert_eq!(entry["text"], serde_json::json!(expected), "text: {entry}");
}

#[test]
fn terminal_reply_multiple_and_project_scope() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project_with_task(&h, PROJECT_A, TASK_A1, LEADER);
    seed_agent(&h, PROJECT_A, LEADER, "leader", RUNTIME);
    seed_agent(&h, PROJECT_A, WORKER, "worker", RUNTIME);
    h.state_inputs()
        .state
        .project_store(PROJECT_A)
        .unwrap()
        .insert(
            "tasks",
            &InsertRecord {
                id: TASK_A2.into(),
                fields: [
                    ("projectId".into(), text(PROJECT_A)),
                    ("state".into(), text("READY")),
                    ("assignee".into(), text(LEADER)),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    seed_project_with_task(&h, PROJECT_B, TASK_B1, LEADER_B);
    seed_agent(&h, PROJECT_B, LEADER_B, "leader", RUNTIME);
    seed_agent(&h, PROJECT_B, WORKER_B, "worker", RUNTIME);

    let req_a1 = send_request(
        &h,
        PROJECT_A,
        TASK_A1,
        "trd-a3-1",
        "please harness-stall:model-refusal",
        wefton_contracts::proto_vocab::MessageType::Info,
        LEADER,
        WORKER,
    );
    fail_turn(&h, PROJECT_A, WORKER, &req_a1);
    let req_a2 = send_request(
        &h,
        PROJECT_A,
        TASK_A2,
        "trd-a3-2",
        "please harness-stall:model-refusal",
        wefton_contracts::proto_vocab::MessageType::Info,
        LEADER,
        WORKER,
    );
    fail_turn(&h, PROJECT_A, WORKER, &req_a2);
    let req_b = send_request(
        &h,
        PROJECT_B,
        TASK_B1,
        "trd-a3-b",
        "please harness-stall:model-refusal",
        wefton_contracts::proto_vocab::MessageType::Info,
        LEADER_B,
        WORKER_B,
    );
    fail_turn(&h, PROJECT_B, WORKER_B, &req_b);

    let review_request = send_request(
        &h,
        PROJECT_A,
        TASK_A1,
        "trd-a3-review",
        "review the report",
        wefton_contracts::proto_vocab::MessageType::ReviewRequest,
        LEADER,
        WORKER,
    );
    settle_terminal_direct(
        &h,
        PROJECT_A,
        WORKER,
        &review_request,
        "turn_review_distinct",
        "session_review_distinct",
        "review terminal distinctive REVIEW-DISTINCTIVE-7q",
    );
    assert_eq!(settled_rows(&h, PROJECT_A).len(), 3);
    assert_eq!(settled_rows(&h, PROJECT_B).len(), 1);
    let out = run_status(&h, PROJECT_A, &["--json"], "en");
    assert!(out.status.success());
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let replies = value["terminalReplies"].as_array().unwrap();
    assert_eq!(
        replies.len(),
        2,
        "only the two terminal settlements: {replies:?}"
    );
    assert_eq!(replies[0]["taskId"], serde_json::json!(TASK_A2));
    assert_eq!(replies[1]["taskId"], serde_json::json!(TASK_A1));
    assert_eq!(replies[0]["from"], serde_json::json!(WORKER));
    assert_eq!(replies[1]["from"], serde_json::json!(WORKER));
    assert_eq!(replies[0]["seq"], serde_json::json!(2));
    assert_eq!(replies[1]["seq"], serde_json::json!(1));
    let text = serde_json::to_string(&value).unwrap();
    assert!(
        !text.contains(TASK_B1),
        "other project replies do not appear: {text}"
    );
    assert!(
        !text.contains("REVIEW-DISTINCTIVE-7q"),
        "review replies do not appear: {text}"
    );
    let human = run_status(&h, PROJECT_A, &[], "en");
    assert!(human.status.success());
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(human.contains(TASK_A1), "first task: {human}");
    assert!(human.contains(TASK_A2), "second task: {human}");
    assert!(!human.contains(TASK_B1), "no B task: {human}");
    assert!(
        human.matches(WORKER).count() >= 2,
        "both settlements list the replying agent: {human}"
    );
    assert!(
        !human.contains("REVIEW-DISTINCTIVE-7q"),
        "no review reply: {human}"
    );
}

#[test]
fn terminal_reply_display_uses_public_localized_labels() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project_with_task(&h, PROJECT_A, TASK_A1, LEADER);
    seed_agent(&h, PROJECT_A, LEADER, "leader", RUNTIME);
    seed_agent(&h, PROJECT_A, WORKER, "worker", RUNTIME);
    let a4_request = send_request(
        &h,
        PROJECT_A,
        TASK_A1,
        "trd-a4-1",
        "please harness-stall:model-refusal",
        wefton_contracts::proto_vocab::MessageType::Info,
        LEADER,
        WORKER,
    );
    fail_turn(&h, PROJECT_A, WORKER, &a4_request);
    let english = run_status(&h, PROJECT_A, &[], "en");
    assert!(english.status.success());
    let english = String::from_utf8(english.stdout).unwrap();
    for label in [
        "Terminal replies",
        "Sender:",
        "Task:",
        "Settled at:",
        "Reply:",
    ] {
        assert!(english.contains(label), "English label {label}: {english}");
    }
    let traditional = run_status(&h, PROJECT_A, &[], "zh-TW");
    assert!(traditional.status.success());
    let traditional = String::from_utf8(traditional.stdout).unwrap();
    for label in ["終端回覆", "寄件者", "任務", "結算時間", "回覆"] {
        assert!(
            traditional.contains(label),
            "Traditional Chinese label {label}: {traditional}"
        );
    }
}

#[test]
fn terminal_reply_remains_visible_after_reopen() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project_with_task(&h, PROJECT_A, TASK_A1, LEADER);
    seed_agent(&h, PROJECT_A, LEADER, "leader", RUNTIME);
    seed_agent(&h, PROJECT_A, WORKER, "worker", RUNTIME);
    let a5_request = send_request(
        &h,
        PROJECT_A,
        TASK_A1,
        "trd-a5-1",
        "please harness-stall:model-refusal",
        wefton_contracts::proto_vocab::MessageType::Info,
        LEADER,
        WORKER,
    );
    fail_turn(&h, PROJECT_A, WORKER, &a5_request);
    let snapshot = |h: &harness::Prod| {
        let store = h.state_inputs().state.project_store(PROJECT_A).unwrap();
        let settled = store.list("settled-replies", &|_| true).unwrap();
        let staged = store.list("reply-settlements", &|_| true).unwrap();
        let messages = store.list("messages", &|_| true).unwrap();
        (
            settled
                .iter()
                .map(|row| (row.id.clone(), row.version))
                .collect::<Vec<_>>(),
            staged
                .iter()
                .map(|row| (row.id.clone(), row.version))
                .collect::<Vec<_>>(),
            settled.iter().map(settled_text).collect::<Vec<_>>(),
            messages
                .iter()
                .map(|row| {
                    (
                        row.id.clone(),
                        row.fields
                            .get("delivery_state")
                            .cloned()
                            .unwrap_or(JsonValue::Null),
                    )
                })
                .collect::<Vec<_>>(),
        )
    };
    let before = snapshot(&h);
    assert_eq!(before.0.len(), 1, "one settlement: {:?}", before.0);
    let first = run_status(&h, PROJECT_A, &[], "en");
    assert!(first.status.success());
    let first_text = String::from_utf8(first.stdout).unwrap();
    let marked = format!("| {}", before.2[0].replace('\n', "\n| "));
    assert!(first_text.contains(&marked));
    let second = run_status(&h, PROJECT_A, &[], "en");
    assert!(second.status.success());
    assert_eq!(snapshot(&h), before, "display writes nothing");
    drop(second);
    let reopened =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: h.data_dir().join("projects").join(PROJECT_A),
            lock_timeout: std::time::Duration::from_secs(5),
            max_cache_bytes: 0,
        });
    let reread = reopened.list("settled-replies", &|_| true).unwrap();
    assert_eq!(reread.len(), 1, "settlement survives reopen");
    assert_eq!(settled_text(&reread[0]), before.2[0]);
    let third = run_status(&h, PROJECT_A, &[], "en");
    assert!(third.status.success());
    let third_text = String::from_utf8(third.stdout).unwrap();
    assert!(
        third_text.contains(&marked),
        "same reply visible after reopen: {third_text}"
    );
    assert_eq!(snapshot(&h), before, "reopen and display write nothing");
}

#[test]
fn terminal_reply_redacts_secret_shaped_token() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project_with_task(&h, PROJECT_A, TASK_G4, LEADER);
    seed_agent(&h, PROJECT_A, LEADER, "leader", RUNTIME);
    seed_agent(&h, PROJECT_A, WORKER, "worker", RUNTIME);
    let request_id = send_request(
        &h,
        PROJECT_A,
        TASK_G4,
        "trd-g4-1",
        "a routine status update",
        wefton_contracts::proto_vocab::MessageType::Info,
        LEADER,
        WORKER,
    );
    settle_terminal_direct(
        &h,
        PROJECT_A,
        WORKER,
        &request_id,
        "turn_redact_case",
        "session_redact_case",
        "terminal failure detail password=harness-secret-9z end",
    );
    for (extra, name) in [(vec![], "human"), (vec!["--json"], "json")] {
        let out = run_status(&h, PROJECT_A, &extra, "en");
        assert!(out.status.success(), "{name} status succeeds");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(
            !stdout.contains("harness-secret-9z"),
            "{name} redacts the secret: {stdout}"
        );
        assert!(
            stdout.contains("password=***"),
            "{name} masks the credential shape: {stdout}"
        );
    }
}

#[test]
fn terminal_reply_since_pages_to_older_entries() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project_with_task(&h, PROJECT_A, TASK_A1, LEADER);
    seed_agent(&h, PROJECT_A, LEADER, "leader", RUNTIME);
    seed_agent(&h, PROJECT_A, WORKER, "worker", RUNTIME);

    let first = send_request(
        &h,
        PROJECT_A,
        TASK_A1,
        "trd-page-0",
        "please harness-stall:model-refusal",
        wefton_contracts::proto_vocab::MessageType::Info,
        LEADER,
        WORKER,
    );
    fail_turn(&h, PROJECT_A, WORKER, &first);
    for index in 1..3 {
        let request = send_request(
            &h,
            PROJECT_A,
            TASK_A1,
            &format!("trd-page-{index}"),
            "please harness-stall:model-refusal",
            wefton_contracts::proto_vocab::MessageType::Info,
            LEADER,
            WORKER,
        );
        settle_terminal_direct(
            &h,
            PROJECT_A,
            WORKER,
            &request,
            &format!("turn_page_{index}"),
            &format!("session_page_{index}"),
            &format!("paging notice {index}"),
        );
    }
    for index in 3..25 {
        let request = send_request(
            &h,
            PROJECT_A,
            TASK_A1,
            &format!("trd-page-{index}"),
            "a routine status update",
            wefton_contracts::proto_vocab::MessageType::Info,
            LEADER,
            WORKER,
        );
        settle_terminal_direct(
            &h,
            PROJECT_A,
            WORKER,
            &request,
            &format!("turn_page_{index}"),
            &format!("session_page_{index}"),
            &format!("paging notice {index}"),
        );
    }
    assert_eq!(settled_rows(&h, PROJECT_A).len(), 25);
    let default = run_status(&h, PROJECT_A, &["--json"], "en");
    assert!(default.status.success());
    let default: serde_json::Value = serde_json::from_slice(&default.stdout).unwrap();
    let replies = default["terminalReplies"].as_array().unwrap();
    assert_eq!(replies.len(), 20, "default page is 20: {}", replies.len());
    let seqs: Vec<u64> = replies
        .iter()
        .map(|entry| entry["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(
        seqs,
        (6..=25).rev().collect::<Vec<_>>(),
        "newest first by settle sequence"
    );
    let older = run_status(&h, PROJECT_A, &["--json", "--since", "6"], "en");
    assert!(older.status.success());
    let older: serde_json::Value = serde_json::from_slice(&older.stdout).unwrap();
    let replies = older["terminalReplies"].as_array().unwrap();
    let seqs: Vec<u64> = replies
        .iter()
        .map(|entry| entry["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(seqs, vec![5, 4, 3, 2, 1], "older page reaches every reply");
    let empty = run_status(&h, PROJECT_A, &["--json", "--since", "1"], "en");
    assert!(empty.status.success());
    let empty: serde_json::Value = serde_json::from_slice(&empty.stdout).unwrap();
    assert_eq!(
        empty["terminalReplies"].as_array().unwrap().len(),
        0,
        "nothing older than the first"
    );
    let human = run_status(&h, PROJECT_A, &["--since", "6"], "en");
    assert!(human.status.success());
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(human.contains("#5"), "older page shows seq 5: {human}");
    assert!(!human.contains("#6"), "page bound is exclusive: {human}");
    let bad = run_status(&h, PROJECT_A, &["--since", "nope"], "en");
    assert!(
        !bad.status.success(),
        "an invalid --since is a usage error: {}",
        String::from_utf8_lossy(&bad.stderr)
    );
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("invalid_since"),
        "coded reason: {}",
        String::from_utf8_lossy(&bad.stderr)
    );
}

#[test]
fn terminal_reply_unavailable_store_warns_without_failing() {
    let prefix = tempfile::Builder::new()
        .prefix("wefton data 空間 trd-g5")
        .tempdir()
        .unwrap();
    println!(
        "temp store root with space and CJK: {}",
        prefix.path().display()
    );
    let h = harness::Prod::new_with_scripted_runtime_in(prefix.path());
    println!("harness data dir: {}", h.data_dir().display());
    seed_project_with_task(&h, PROJECT_A, TASK_A1, LEADER);
    seed_agent(&h, PROJECT_A, LEADER, "leader", RUNTIME);
    seed_agent(&h, PROJECT_A, WORKER, "worker", RUNTIME);
    let g5_request = send_request(
        &h,
        PROJECT_A,
        TASK_A1,
        "trd-g5-1",
        "please harness-stall:model-refusal",
        wefton_contracts::proto_vocab::MessageType::Info,
        LEADER,
        WORKER,
    );
    fail_turn(&h, PROJECT_A, WORKER, &g5_request);
    assert_eq!(settled_rows(&h, PROJECT_A).len(), 1);
    let db = h
        .data_dir()
        .join("projects")
        .join(PROJECT_A)
        .join("wefton.db");
    assert!(db.is_file(), "project store file: {}", db.display());
    let corrupt = rusqlite::Connection::open(&db).expect("open project store");
    let damaged = corrupt
        .execute(
            "UPDATE records SET body = 'corrupt{{{' WHERE collection = 'settled-replies'",
            [],
        )
        .expect("corrupt the settled-replies rows");
    assert_eq!(damaged, 1, "exactly the settled-replies row is damaged");
    corrupt.close().expect("close project store");
    for leftover in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(db.with_extension(format!("db{leftover}")));
    }
    let read_back = h
        .state_inputs()
        .state
        .project_store(PROJECT_A)
        .unwrap()
        .list("settled-replies", &|_| true);
    assert!(
        read_back.is_err(),
        "the settled-replies read now fails: {read_back:?}"
    );
    for extra in [&[] as &[&str], &["--json"] as &[&str]] {
        let out = run_status(&h, PROJECT_A, extra, "en");
        assert!(
            out.status.success(),
            "status exit code unchanged: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        let warning_lines: Vec<&str> = stderr
            .lines()
            .filter(|line| line.contains("terminal_replies_unavailable"))
            .collect();
        assert_eq!(
            warning_lines.len(),
            1,
            "exactly one coded warning line: {stderr}"
        );
        if !extra.is_empty() {
            let value: serde_json::Value =
                serde_json::from_slice(stdout.as_bytes()).expect("JSON status stays valid");
            for field in ["daemon", "running", "quota_holds", "rate_holds", "waiting"] {
                assert!(
                    value.get(field).is_some(),
                    "other sections still print: {value}"
                );
            }
            assert!(
                value.get("terminalReplies").is_none(),
                "no empty successful section: {value}"
            );
        } else {
            assert!(
                stdout.contains("Runner status"),
                "other sections still print: {stdout}"
            );
            assert!(
                !stdout.contains("Terminal replies"),
                "no empty successful section: {stdout}"
            );
        }
    }
}

#[test]
fn terminal_reply_project_predicate_filters_stray_row() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project_with_task(&h, PROJECT_A, TASK_A1, LEADER);
    seed_agent(&h, PROJECT_A, LEADER, "leader", RUNTIME);
    seed_agent(&h, PROJECT_A, WORKER, "worker", RUNTIME);
    let request_id = send_request(
        &h,
        PROJECT_A,
        TASK_A1,
        "trd-pred-1",
        "please harness-stall:model-refusal",
        wefton_contracts::proto_vocab::MessageType::Info,
        LEADER,
        WORKER,
    );
    fail_turn(&h, PROJECT_A, WORKER, &request_id);
    assert_eq!(settled_rows(&h, PROJECT_A).len(), 1);

    let stray_message = "stray-out-of-project-message";
    let stray_text = "STRAY-DISTINCTIVE-9x out-of-project must stay hidden";
    let stray_payload = serde_json::json!({
        "text": stray_text,
        "inReplyTo": stray_message,
        "reason": "rate_limited",
        "attempts": 1,
        "agentId": WORKER,
    })
    .to_string();
    h.state_inputs()
        .state
        .project_store(PROJECT_A)
        .unwrap()
        .insert(
            "settled-replies",
            &InsertRecord {
                id: "reply:stray-out-of-project".into(),
                fields: [
                    ("project_id".into(), text(PROJECT_B)),
                    ("agent_id".into(), text(WORKER)),
                    ("message_id".into(), text(stray_message)),
                    ("turn_id".into(), text("turn_stray_predicate")),
                    ("session_id".into(), text("session_stray_predicate")),
                    ("reply".into(), text(&stray_payload)),
                    (
                        "addressed_message_ids".into(),
                        JsonValue::Array(vec![text(stray_message)]),
                    ),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();

    assert_eq!(
        settled_rows(&h, PROJECT_A).len(),
        2,
        "stray row shares the selected store"
    );
    let out = run_status(&h, PROJECT_A, &["--json"], "en");
    assert!(
        out.status.success(),
        "JSON status succeeds: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("status prints one valid JSON line");
    let replies = value["terminalReplies"].as_array().unwrap();
    assert_eq!(
        replies.len(),
        1,
        "stray out-of-project row is filtered: {replies:?}"
    );
    assert_eq!(replies[0]["taskId"], serde_json::json!(TASK_A1));
    assert!(
        !serde_json::to_string(&value)
            .unwrap()
            .contains("STRAY-DISTINCTIVE-9x"),
        "stray text hidden: {value}"
    );
    let human = run_status(&h, PROJECT_A, &[], "en");
    assert!(human.status.success());
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(
        !human.contains("STRAY-DISTINCTIVE-9x"),
        "stray text hidden in human output: {human}"
    );
    assert!(human.contains(TASK_A1), "own reply still shown: {human}");
}

fn seed_refusal(h: &harness::Prod, project: &str, action: &str, reason: &str, task: &str) {
    let data = JsonValue::Object(
        [
            ("reason".into(), text(reason)),
            ("detail".into(), text("fixture refusal")),
            ("taskId".into(), text(task)),
        ]
        .into_iter()
        .collect(),
    );
    let event = wefton_state_ports::audit::sanitize_audit_event(
        &format!("agent:{WORKER}"),
        action,
        &JsonValue::String(project.into()),
        &JsonValue::String("turn-1".into()),
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )
    .expect("production audit event builds");
    h.state_inputs()
        .state
        .audit()
        .append(&event, &mut |_| {})
        .expect("production audit appends");
}

#[test]
fn runner_status_drops_refusals_after_a_scoped_report_or_failure() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project_with_task(&h, PROJECT_A, TASK_A1, WORKER);
    seed_agent(&h, PROJECT_A, LEADER, "leader", RUNTIME);
    seed_agent(&h, PROJECT_A, WORKER, "worker", RUNTIME);
    let state = h.state_inputs().state.clone();
    let store = state.project_store(PROJECT_A).unwrap();
    store
        .update("tasks", TASK_A1, None, &mut |task| {
            task.fields.insert("state".into(), text("IN_PROGRESS"));
            Ok(Some(task.clone()))
        })
        .unwrap();
    let status = || {
        let out = crate::harness::ext::run_wefton(
            h.data_dir(),
            &[
                "runner",
                "status",
                "--project",
                PROJECT_A,
                "--actor",
                ACTOR,
                "--json",
            ],
        );
        assert!(out.status.success(), "{}", out.stderr_str());
        let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        value["refusedReports"].as_array().unwrap().clone()
    };
    let accepted = |project, action| {
        let scope = JsonValue::Object(
            [
                ("projectId".into(), text(project)),
                ("taskId".into(), text(TASK_A1)),
            ]
            .into(),
        );
        let event = wefton_state_ports::audit::sanitize_audit_event(
            &format!("agent:{WORKER}"),
            action,
            &scope,
            &JsonValue::Null,
            &JsonValue::Object(Default::default()),
            &wefton_foundation::redact::held_value_registry(),
        )
        .unwrap();
        state.audit().append(&event, &mut |_| {}).unwrap();
    };
    seed_refusal(
        &h,
        PROJECT_A,
        "worker.report_missing",
        "worker_report_missing",
        TASK_A1,
    );
    accepted(PROJECT_B, "task.report");
    assert_eq!(status().len(), 1);
    accepted(PROJECT_A, "task.report_partial");
    assert!(status().is_empty());

    // A refusal after that partial report is current. A successful
    // report followed by rework must not bring it back.
    seed_refusal(
        &h,
        PROJECT_A,
        "worker.report_unregistered",
        "report_tip_mismatch",
        TASK_A1,
    );
    let after = status();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0]["reason"], "report_tip_mismatch");
    accepted(PROJECT_A, "task.report");
    assert!(status().is_empty());
    seed_refusal(
        &h,
        PROJECT_A,
        "research.report_failed",
        "worktree_unconfirmed",
        TASK_A1,
    );
    assert_eq!(status().len(), 1);
    store
        .update("tasks", TASK_A1, None, &mut |task| {
            task.fields.insert("state".into(), text("FAILED"));
            Ok(Some(task.clone()))
        })
        .unwrap();
    assert!(status().is_empty());
}

#[test]
fn refused_reports_reach_runner_status_with_reason_code() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project_with_task(&h, PROJECT_A, TASK_A1, LEADER);
    seed_agent(&h, PROJECT_A, LEADER, "leader", RUNTIME);
    seed_agent(&h, PROJECT_A, WORKER, "worker", RUNTIME);
    seed_refusal(
        &h,
        PROJECT_A,
        "research.report_failed",
        "worktree_unconfirmed",
        TASK_A1,
    );
    seed_refusal(
        &h,
        PROJECT_A,
        "worker.report_unregistered",
        "worker_complete_tip_missing",
        TASK_A2,
    );
    seed_refusal(
        &h,
        PROJECT_B,
        "research.report_failed",
        "report_tip_mismatch",
        TASK_B1,
    );
    let out = run_status(&h, PROJECT_A, &[], "en");
    assert!(
        out.status.success(),
        "status succeeds: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let human = String::from_utf8(out.stdout).expect("human output is UTF-8");
    assert!(human.contains("Refused reports"), "section header: {human}");
    for marker in [
        "worktree_unconfirmed",
        "worker_complete_tip_missing",
        TASK_A1,
        TASK_A2,
        "Confirm the assigned worktree and commit",
        "確認指派的工作區與提交",
        "Ask the worker to resend COMPLETE",
        "重送 COMPLETE 報告",
    ] {
        assert!(human.contains(marker), "status names {marker}: {human}");
    }
    assert_eq!(
        human.matches("report refused").count(),
        2,
        "each refusal listed once: {human}"
    );
    assert!(
        !human.contains("report_tip_mismatch"),
        "other projects stay out: {human}"
    );
    let traditional = run_status(&h, PROJECT_A, &[], "zh-TW");
    assert!(traditional.status.success());
    let traditional = String::from_utf8(traditional.stdout).unwrap();
    assert!(
        traditional.contains("被拒報告"),
        "localized header: {traditional}"
    );
    let json_out = run_status(&h, PROJECT_A, &["--json"], "en");
    assert!(json_out.status.success());
    let value: serde_json::Value =
        serde_json::from_slice(&json_out.stdout).expect("status prints one valid JSON line");
    for field in ["daemon", "running", "quota_holds", "rate_holds", "waiting"] {
        assert!(
            value.get(field).is_some(),
            "existing field {field} preserved: {value}"
        );
    }
    let refused = value
        .get("refusedReports")
        .and_then(|reports| reports.as_array())
        .expect("refusedReports array present");
    assert_eq!(refused.len(), 2, "each refusal listed once: {refused:?}");
    for (reason, task) in [
        ("worktree_unconfirmed", TASK_A1),
        ("worker_complete_tip_missing", TASK_A2),
    ] {
        let hit = refused
            .iter()
            .find(|entry| entry["reason"] == reason && entry["taskId"] == task)
            .unwrap_or_else(|| panic!("{reason} for {task}: {refused:?}"));
        assert!(
            hit["text"]
                .as_str()
                .is_some_and(|text| text.contains(reason)),
            "entry text names the reason: {hit}"
        );
    }
}
