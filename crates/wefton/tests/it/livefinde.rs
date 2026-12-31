//! ACCEPTANCE: repairs for what the leader stumbled over in
//! real use (REPORT-ENVDREAL section 6, F3/F4/F5/F7/F8/F9/F10/F13).
//!
//! Linux-only: the Prod harness and the real CLI behavior it drives are
//! Linux paths.

#![cfg(target_os = "linux")]

use crate::harness;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::InsertRecord;

const PROJECT: &str = "project_d6d6d6d6d6d6d6d6d6d6d6d6d6d6d6d6";
const LEADER: &str = "agent_d7d7d7d7d7d7d7d7d7d7d7d7d7d7d7d7";
const WORKER: &str = "agent_d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8d8";
const IDLE_SEAT: &str = "agent_d9d9d9d9d9d9d9d9d9d9d9d9d9d9d9d9";
const ACTOR: &str = "human:operator";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn num(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

static MESSAGE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_seq() -> JsonValue {
    num(MESSAGE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

fn seed_project(h: &harness::Prod, project: &str) {
    h.seed_project(project);
    let state = h.state_inputs().state.clone();
    let store = state.project_store(project).unwrap();
    store
        .insert(
            "leader-record",
            &InsertRecord {
                id: project.into(),
                fields: [("leaderId".into(), text(LEADER))].into_iter().collect(),
            },
        )
        .unwrap();
}

fn seed_worker(h: &harness::Prod, project: &str, seat: &str) {
    let store = h.state_inputs().state.project_store(project).unwrap();
    store
        .insert(
            "agents",
            &InsertRecord {
                id: seat.into(),
                fields: [
                    ("projectId".into(), text(project)),
                    ("role".into(), text("worker")),
                    ("status".into(), text("IDLE")),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
}

fn seed_task(h: &harness::Prod, project: &str, task: &str, fields: &[(&str, JsonValue)]) {
    let store = h.state_inputs().state.project_store(project).unwrap();
    let mut all: Vec<(String, JsonValue)> = vec![
        ("projectId".into(), text(project)),
        ("tier".into(), text("T1")),
    ];
    all.extend(fields.iter().map(|(k, v)| ((*k).to_owned(), v.clone())));
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: task.into(),
                fields: all.into_iter().collect(),
            },
        )
        .unwrap();
}

fn agent_list(h: &harness::Prod, project: &str) -> String {
    let out = crate::harness::ext::run_wefton(
        h.data_dir(),
        &["agent", "list", "--project", project, "--actor", ACTOR],
    );
    assert!(out.status.success(), "{}", out.stderr_str());
    out.stdout_str()
}

fn seed_message(h: &harness::Prod, project: &str, id: &str, to: &str, task: &str, delivery: &str) {
    let store = h.state_inputs().state.project_store(project).unwrap();
    store
        .insert(
            "messages",
            &InsertRecord {
                id: id.into(),
                fields: [
                    ("to".into(), text(to)),
                    ("task_id".into(), text(task)),
                    ("delivery_state".into(), text(delivery)),
                    ("seq".into(), next_seq()),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
}

fn seed_settled_reply(
    h: &harness::Prod,
    project: &str,
    id: &str,
    message: &str,
    agent: &str,
    reply: &str,
) {
    let store = h.state_inputs().state.project_store(project).unwrap();
    store
        .insert(
            "settled-replies",
            &InsertRecord {
                id: id.into(),
                fields: [
                    ("message_id".into(), text(message)),
                    ("agent_id".into(), text(agent)),
                    ("project_id".into(), text(project)),
                    ("reply".into(), text(reply)),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
}

fn seed_timer_notice(h: &harness::Prod, project: &str, id: &str, text: &str, at_ms: u64) {
    use wefton_state_ports::leader_inbox::{Notice, enqueue};
    let state = h.state_inputs().state.clone();
    let store = state.project_store(project).unwrap();
    let change = enqueue(
        store,
        project,
        Notice {
            id: id.into(),
            kind: "timer_alert".into(),
            agent: WORKER.into(),
            text: text.into(),
            at_ms,
        },
    )
    .unwrap();
    store.commit_batch(&[change]).unwrap();
}

fn seed_queued_message(
    h: &harness::Prod,
    project: &str,
    id: &str,
    to: &str,
    task: Option<&str>,
    delivery: &str,
) {
    let store = h.state_inputs().state.project_store(project).unwrap();
    let mut fields: Vec<(String, JsonValue)> = vec![
        ("from".into(), text("lead-1")),
        ("to".into(), text(to)),
        ("delivery_state".into(), text(delivery)),
        ("seq".into(), next_seq()),
    ];
    if let Some(task) = task {
        fields.push(("task_id".into(), text(task)));
    }
    store
        .insert(
            "messages",
            &InsertRecord {
                id: id.into(),
                fields: fields.into_iter().collect(),
            },
        )
        .unwrap();
}

fn seed_audit_review(h: &harness::Prod, project: &str, task: &str, verdict: &str) {
    use std::collections::BTreeMap;
    use std::time::Duration;
    use wefton_state_ports::audit::AuditPort;
    let scope = JsonValue::Object(BTreeMap::from([(
        "projectId".to_string(),
        JsonValue::String(project.to_owned()),
    )]));
    let data = JsonValue::Object(BTreeMap::from([
        ("taskId".to_string(), JsonValue::String(task.to_owned())),
        ("verdict".to_string(), JsonValue::String(verdict.to_owned())),
        (
            "reviewerAgentId".to_string(),
            JsonValue::String(REVIEWER_OLD.to_owned()),
        ),
        (
            "requestMessageId".to_string(),
            JsonValue::String("msg_f4000000000000000000000000000009".to_owned()),
        ),
    ]));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        "agent:worker-1",
        "task.review",
        &scope,
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )
    .unwrap();
    let log = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: h.data_dir().join("audit.log"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: 5_000_000,
        },
    );
    log.append(&event, &mut |_| {}).unwrap();
}

fn audit_head(h: &harness::Prod) -> u64 {
    use std::time::Duration;
    use wefton_state_ports::audit::AuditPort;
    let log = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: h.data_dir().join("audit.log"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: 5_000_000,
        },
    );
    log.read_tail(1, &mut |_| {})
        .unwrap()
        .last()
        .map(|record| record.seq)
        .unwrap_or(0)
}

fn wait_body(h: &harness::Prod, project: &str, extra: &[&str]) -> String {
    let mut command = crate::harness::ext::wefton_command();
    command.args(["wait", "--project", project, "--actor", ACTOR]);
    command.args(extra);
    command.arg("--data-dir").arg(h.data_dir());
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn task_show_next(h: &harness::Prod, project: &str, task: &str) -> String {
    let mut command = crate::harness::ext::wefton_command();
    command.args(["task", "show", task, "--project", project, "--actor", ACTOR]);
    command.arg("--data-dir").arg(h.data_dir());
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let mut shown = String::from_utf8(output.stdout).unwrap();
    shown.push_str(&String::from_utf8(output.stderr).unwrap());
    shown
        .lines()
        .filter(|line| line.starts_with("next:"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A seat that owns an open assigned task is busy and names the task,
/// even when its status word was never flipped and no current turn is
/// recorded. A seat with no work stays free.
#[test]
fn livefinde_f7_agent_list_busy_for_assigned_open_task() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project(&h, PROJECT);
    seed_worker(&h, PROJECT, WORKER);
    seed_worker(&h, PROJECT, IDLE_SEAT);
    let task = "task_f7000000000000000000000000000001";
    seed_task(
        &h,
        PROJECT,
        task,
        &[("state", text("IN_PROGRESS")), ("assignee", text(WORKER))],
    );
    let listed = agent_list(&h, PROJECT);
    let busy: Vec<&str> = listed
        .lines()
        .filter(|line| line.contains(WORKER))
        .collect();
    assert_eq!(busy.len(), 1, "one line for the worker:\n{listed}");
    assert!(
        busy[0].contains("busy") && busy[0].contains(&format!("task={task}")),
        "the working seat is busy with its task:\n{listed}"
    );
    let free: Vec<&str> = listed
        .lines()
        .filter(|line| line.contains(IDLE_SEAT))
        .collect();
    assert_eq!(free.len(), 1, "one line for the idle seat:\n{listed}");
    assert!(
        free[0].contains("free"),
        "the seat with no work stays free:\n{listed}"
    );
}

const REVIEWER: &str = "agent_e8e8e8e8e8e8e8e8e8e8e8e8e8e8e8e8";
const REVIEWER_OLD: &str = "agent_e9e9e9e9e9e9e9e9e9e9e9e9e9e9e9e9";

/// After a rework, when the assigned review ended without a verdict
/// and nothing of it is still open, the next step names a fresh
/// `review assign`, not `review verify` (which would answer
/// unverifiable).
#[test]
fn livefinde_f8_stalled_review_next_step_is_fresh_assign() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project(&h, PROJECT);
    let task = "task_f8000000000000000000000000000001";
    let request = "msg_f8000000000000000000000000000001";
    seed_task(
        &h,
        PROJECT,
        task,
        &[
            ("state", text("REPORTED")),
            ("assignee", text(WORKER)),
            ("reviewerAgentId", text(REVIEWER)),
            ("reviewRequestMessageId", text(request)),
        ],
    );
    seed_message(&h, PROJECT, request, REVIEWER, task, "ACKNOWLEDGED");
    seed_settled_reply(
        &h,
        PROJECT,
        "reply_f8000000000000000000000000000001",
        request,
        REVIEWER,
        "QUESTION: the review copy is gone, please restore it",
    );
    let next = task_show_next(&h, PROJECT, task);
    assert!(
        next.contains("review assign"),
        "a stalled review names a fresh assign:\n{next}"
    );
    assert!(
        !next.contains("review verify"),
        "a stalled review never names verify:\n{next}"
    );
    assert!(
        !next.contains("<agent>"),
        "the printed command must not name a placeholder seat:\n{next}"
    );
}

#[test]
fn livefinde_review_stalled_after_reviewer_history() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project(&h, PROJECT);
    let task = "task_f8000000000000000000000000000003";
    let request = "msg_f8000000000000000000000000000003";
    seed_task(
        &h,
        PROJECT,
        task,
        &[
            ("state", text("REPORTED")),
            ("assignee", text(WORKER)),
            ("reviewerAgentId", text(REVIEWER)),
            ("reviewRequestMessageId", text(request)),
        ],
    );
    seed_message(&h, PROJECT, request, REVIEWER, task, "ACKNOWLEDGED");
    seed_settled_reply(&h, PROJECT, "reply_current", request, REVIEWER, "question");
    for n in 0..128 {
        seed_settled_reply(
            &h,
            PROJECT,
            &format!("reply_old_{n}"),
            &format!("msg_old_{n}"),
            REVIEWER,
            "done",
        );
    }
    let next = task_show_next(&h, PROJECT, task);
    assert!(
        next.contains("review assign"),
        "history must not conceal a stalled review:\n{next}"
    );
}

#[test]
#[ignore = "manual queue-size measurement"]
fn livefinde_queue_size_measurement() {
    // 2,000 tasks (200 REPORTED) and 10,000 messages;
    // `inbox`, `wait` and `status` must each answer in under 1 second on
    // a build machine. Prints MEASURE lines; asserts nothing (timing).
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project(&h, PROJECT);
    seed_task(
        &h,
        PROJECT,
        "task_ffffffffffffffffffffffffffffffff",
        &[("state", text("DONE"))],
    );
    let path = h
        .data_dir()
        .join("projects")
        .join(PROJECT)
        .join("wefton.db");
    let mut db = rusqlite::Connection::open(path).unwrap();
    let tx = db.transaction().unwrap();
    for n in 0..10_000_u64 {
        let msg = format!("msg_{n:032x}");
        let task = format!("task_{n:032x}");
        if n < 2_000 {
            let body = if n < 200 {
                serde_json::json!({"projectId": PROJECT, "state": "REPORTED", "assignee": WORKER, "reviewerAgentId": REVIEWER, "reviewRequestMessageId": msg})
            } else {
                serde_json::json!({"projectId": PROJECT, "state": "DONE", "assignee": WORKER})
            };
            tx.execute("INSERT INTO records(collection,id,version,body,protected_pending) VALUES('tasks',?1,1,?2,0)", rusqlite::params![task, body.to_string()]).unwrap();
        }
        let body = serde_json::json!({"project_id": PROJECT, "task_id": task, "to": REVIEWER, "from": WORKER, "delivery_state": "ACKNOWLEDGED", "seq": n + 1});
        tx.execute("INSERT INTO records(collection,id,version,body,protected_pending) VALUES('messages',?1,1,?2,0)", rusqlite::params![msg, body.to_string()]).unwrap();
        if n % 2 == 0 {
            let settled = format!("set_{n:032x}");
            let body = serde_json::json!({"project_id": PROJECT, "message_id": msg, "agent_id": REVIEWER, "reply": "ok"});
            tx.execute("INSERT INTO records(collection,id,version,body,protected_pending) VALUES('settled-replies',?1,1,?2,0)", rusqlite::params![settled, body.to_string()]).unwrap();
        }
    }
    tx.commit().unwrap();
    for args in [
        vec!["inbox", "--project", PROJECT, "--actor", ACTOR],
        vec![
            "wait",
            "--project",
            PROJECT,
            "--actor",
            ACTOR,
            "--timeout",
            "1",
        ],
        vec!["status"],
    ] {
        let start = std::time::Instant::now();
        let result = crate::harness::ext::run_wefton_timeout(
            h.data_dir(),
            &args,
            std::time::Duration::from_secs(60),
        );
        match result {
            Ok(out) => println!(
                "MEASURE {}: {:.3}s exit={}",
                args[0],
                start.elapsed().as_secs_f64(),
                out.status
            ),
            Err(_) => println!(
                "MEASURE {}: timed out at {:.3}s",
                args[0],
                start.elapsed().as_secs_f64()
            ),
        }
    }
}

/// P1 overflow: when the review mail exceeds the screen's bounded
/// scan, the queue says the review state is unknown with `task show` —
/// never a `review verify` that may answer nothing.
#[test]
fn livefinde_overflowed_review_mail_says_unknown_with_task_show() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project(&h, PROJECT);
    let task = "task_b1000000000000000000000000000001";
    let request = "msg_b1000000000000000000000000000001";
    seed_task(
        &h,
        PROJECT,
        task,
        &[
            ("state", text("REPORTED")),
            ("assignee", text(WORKER)),
            ("reviewerAgentId", text(REVIEWER)),
            ("reviewRequestMessageId", text(request)),
        ],
    );
    seed_message(&h, PROJECT, request, REVIEWER, task, "ACKNOWLEDGED");
    // More reviewer mail than the screen's bounded scan reads.
    let path = h
        .data_dir()
        .join("projects")
        .join(PROJECT)
        .join("wefton.db");
    let mut db = rusqlite::Connection::open(path).unwrap();
    let tx = db.transaction().unwrap();
    for n in 0..20_005_u64 {
        let msg = format!("msg_c{n:032x}");
        let body = serde_json::json!({"project_id": PROJECT, "task_id": task, "to": REVIEWER, "from": WORKER, "delivery_state": "ACKNOWLEDGED", "seq": n + 1});
        tx.execute("INSERT INTO records(collection,id,version,body,protected_pending) VALUES('messages',?1,1,?2,0)", rusqlite::params![msg, body.to_string()]).unwrap();
    }
    tx.commit().unwrap();
    let out = crate::harness::ext::run_wefton(
        h.data_dir(),
        &["inbox", "--project", PROJECT, "--actor", ACTOR],
    );
    assert!(out.status.success(), "{}", out.stderr_str());
    let stdout = out.stdout_str();
    assert!(
        stdout.contains("unknown whether the review still runs"),
        "the queue says unknown, never verify: {stdout}"
    );
    assert!(
        stdout.contains("Next: `wefton task show "),
        "the next step looks at the task: {stdout}"
    );
    assert!(
        !stdout.contains("review verify"),
        "no verify for an unknown review: {stdout}"
    );
}

/// r2 follow-up: when the post-create runner ensure cannot open its
/// services, `task create` still reports the creation (with a warning),
/// never a failure after the fact.
#[test]
fn livefinde_task_create_reports_success_when_ensure_fails() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project(&h, PROJECT);
    let brief = h.data_dir().join("brief-r2-ensure.md");
    std::fs::write(
        &brief,
        "goal: edit file\nacceptance: ok\nconstraints: local\n",
    )
    .unwrap();
    let mut command = crate::harness::ext::wefton_command();
    command
        .args(["task", "create", "--brief-file"])
        .arg(&brief)
        .args([
            "--request-id",
            "r2-ensure-fail",
            "--project",
            PROJECT,
            "--actor",
            ACTOR,
            "--json",
        ])
        .arg("--data-dir")
        .arg(h.data_dir())
        .env("WEFTON_TEST_TASK_CREATE_ENSURE_FAIL", "1");
    let output =
        crate::harness::ext::run_command_timeout(&mut command, std::time::Duration::from_secs(20))
            .unwrap();
    assert!(
        output.status.success(),
        "create succeeds despite ensure failure: {output:?}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    // The default binary must ignore the fault switch. Both builds must
    // return the committed task and let the caller read it back.
    assert_eq!(
        stderr.contains("could not be ensured"),
        cfg!(feature = "test-runtime"),
        "the warning must match the injected failure: {stderr}"
    );
    let created: serde_json::Value =
        serde_json::from_str(&String::from_utf8_lossy(&output.stdout)).unwrap();
    let id = created["taskId"].as_str().expect("created task id");
    let shown =
        crate::harness::ext::run_wefton(h.data_dir(), &["task", "show", id, "--actor", ACTOR]);
    assert!(
        shown.status.success(),
        "the created task exists: {}",
        shown.stderr_str()
    );
}

/// P1 overflow: when the review runs exceed the screen's bounded
/// scan, the queue says the review state is unknown with `task show` —
/// a failed run the screen cannot see must not read as a clean wait.
#[test]
fn livefinde_overflowed_review_runs_say_unknown_with_task_show() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project(&h, PROJECT);
    let task = "task_b2000000000000000000000000000001";
    let request = "msg_b2000000000000000000000000000001";
    seed_task(
        &h,
        PROJECT,
        task,
        &[
            ("state", text("REPORTED")),
            ("assignee", text(WORKER)),
            ("reviewerAgentId", text(REVIEWER)),
            ("reviewRequestMessageId", text(request)),
        ],
    );
    seed_message(&h, PROJECT, request, REVIEWER, task, "ACKNOWLEDGED");
    // More runs than the screen's bounded scan reads.
    let path = h
        .data_dir()
        .join("projects")
        .join(PROJECT)
        .join("wefton.db");
    let mut db = rusqlite::Connection::open(path).unwrap();
    let tx = db.transaction().unwrap();
    for n in 0..20_005_u64 {
        let id = format!("run_d3{n:032x}");
        let body = serde_json::json!({"project_id": PROJECT, "requestMessageId": request, "runId": format!("runid_{n:032x}"), "status": "queued"});
        tx.execute("INSERT INTO records(collection,id,version,body,protected_pending) VALUES('runs',?1,1,?2,0)", rusqlite::params![id, body.to_string()]).unwrap();
    }
    tx.commit().unwrap();
    let out = crate::harness::ext::run_wefton(
        h.data_dir(),
        &["inbox", "--project", PROJECT, "--actor", ACTOR],
    );
    assert!(out.status.success(), "{}", out.stderr_str());
    let stdout = out.stdout_str();
    assert!(
        stdout.contains("unknown whether the review still runs"),
        "the queue says unknown, never verify: {stdout}"
    );
    assert!(
        stdout.contains("Next: `wefton task show "),
        "the next step looks at the task: {stdout}"
    );
    assert!(
        !stdout.contains("review verify"),
        "no verify for an unknown review: {stdout}"
    );
}

#[test]
fn livefinde_active_review_part_timer_remains_visible() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project(&h, PROJECT);
    let task = "task_f8000000000000000000000000000010";
    let first = "msg_f8000000000000000000000000000011";
    let second = "msg_f8000000000000000000000000000012";
    let finished = "msg_f8000000000000000000000000000013";
    let replaced = "msg_f8000000000000000000000000000014";
    let parts = JsonValue::Object(
        [
            (
                "first".into(),
                JsonValue::Object([("request".into(), text(first))].into_iter().collect()),
            ),
            (
                "second".into(),
                JsonValue::Object([("request".into(), text(second))].into_iter().collect()),
            ),
            (
                "finished".into(),
                JsonValue::Object([("request".into(), text(finished))].into_iter().collect()),
            ),
        ]
        .into_iter()
        .collect(),
    );
    seed_task(
        &h,
        PROJECT,
        task,
        &[
            ("state", text("REPORTED")),
            ("assignee", text(WORKER)),
            ("reviewerAgentId", text(REVIEWER)),
            ("reviewRequestMessageId", text(second)),
            ("reviewParts", parts),
            (
                "reviewPartVerdicts",
                JsonValue::Object(
                    [(
                        "finished".into(),
                        JsonValue::Object([("verdict".into(), text("PASS"))].into_iter().collect()),
                    )]
                    .into_iter()
                    .collect(),
                ),
            ),
        ],
    );
    seed_message(&h, PROJECT, first, REVIEWER, task, "QUEUED");
    seed_message(&h, PROJECT, second, REVIEWER, task, "QUEUED");
    seed_message(&h, PROJECT, finished, REVIEWER, task, "QUEUED");
    seed_message(&h, PROJECT, replaced, REVIEWER, task, "QUEUED");
    seed_timer_notice(
        &h,
        PROJECT,
        &format!("review_request:{first}:15"),
        "first part still waiting",
        1000,
    );
    seed_timer_notice(
        &h,
        PROJECT,
        &format!("review_request:{finished}:15"),
        "finished part is stale",
        1001,
    );
    seed_timer_notice(
        &h,
        PROJECT,
        &format!("review_request:{replaced}:15"),
        "replaced part is stale",
        1002,
    );
    let output = wait_body(&h, PROJECT, &["--timeout", "1"]);
    assert!(
        output.contains("first part still waiting"),
        "an active part must not disappear: {output}"
    );
    assert!(
        !output.contains("finished part is stale") && !output.contains("replaced part is stale"),
        "finished and replaced parts must not persist: {output}"
    );
}

/// F8 control: while the review request still waits for pickup, the
/// next step stays `review verify`.
#[test]
fn livefinde_f8_queued_review_next_step_stays_verify() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project(&h, PROJECT);
    let task = "task_f8000000000000000000000000000002";
    let request = "msg_f8000000000000000000000000000002";
    seed_task(
        &h,
        PROJECT,
        task,
        &[
            ("state", text("REPORTED")),
            ("assignee", text(WORKER)),
            ("reviewerAgentId", text(REVIEWER)),
            ("reviewRequestMessageId", text(request)),
        ],
    );
    seed_message(&h, PROJECT, request, REVIEWER, task, "QUEUED");
    let next = task_show_next(&h, PROJECT, task);
    assert!(
        next.contains("review verify"),
        "a queued review still names verify:\n{next}"
    );
}

/// One source for what waits. A message stuck for days shows once
/// (not once per alert step), an alert whose message was consumed is
/// gone, and the newest work comes first.
#[test]
fn livefinde_f3_wait_shows_each_stuck_thing_once_newest_first() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project(&h, PROJECT);
    let stuck = "msg_f3000000000000000000000000000001";
    let consumed = "msg_f3000000000000000000000000000002";
    seed_queued_message(&h, PROJECT, stuck, WORKER, None, "QUEUED");
    seed_queued_message(&h, PROJECT, consumed, WORKER, None, "ACKNOWLEDGED");
    seed_timer_notice(
        &h,
        PROJECT,
        &format!("message:{stuck}:15"),
        "Timers: stuck, step 15",
        1000,
    );
    seed_timer_notice(
        &h,
        PROJECT,
        &format!("message:{stuck}:30"),
        "Timers: stuck, step 30",
        2000,
    );
    seed_timer_notice(
        &h,
        PROJECT,
        &format!("message:{consumed}:15"),
        "Timers: consumed, step 15",
        1500,
    );
    let task = "task_f3000000000000000000000000000001";
    seed_task(
        &h,
        PROJECT,
        task,
        &[
            ("state", text("REPORTED")),
            ("assignee", text(WORKER)),
            ("updatedAt", text("2026-12-29T00:00:00Z")),
        ],
    );
    let body = wait_body(&h, PROJECT, &["--timeout", "1"]);
    let open: Vec<&str> = body
        .lines()
        .filter(|line| line.starts_with("open "))
        .collect();
    assert_eq!(
        open.len(),
        2,
        "the fresh task plus the stuck message once:\n{body}"
    );
    assert!(
        open[0].contains(task),
        "the newest work comes first:\n{body}"
    );
    assert!(
        open[1].starts_with(&format!("open message:{stuck}:30 ")),
        "the stuck message shows once, at its newest step:\n{body}"
    );
    assert!(
        !body.contains(consumed),
        "the consumed message's alert is gone:\n{body}"
    );
}

fn seed_completed_turn(h: &harness::Prod, project: &str, id: &str, runtime: &str, at: &str) {
    let store = h.state_inputs().state.project_store(project).unwrap();
    store
        .insert(
            "host-run-records",
            &InsertRecord {
                id: id.into(),
                fields: [
                    ("runtimeId".into(), text(runtime)),
                    ("action".into(), text("send_turn")),
                    ("status".into(), text("completed")),
                    ("at".into(), text(at)),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
}

/// When the sign-in check cannot run but turns succeed, doctor
/// names the last successful turn as its witness.
#[test]
fn livefinde_f10_doctor_witnesses_working_vendor() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project(&h, PROJECT);
    seed_completed_turn(
        &h,
        PROJECT,
        "turn_f10000000000000000000000000000001",
        "openai.codex",
        "2026-12-29T07:21:00Z",
    );
    std::fs::create_dir_all(h.data_dir().join("runtimes")).unwrap();
    std::fs::write(
        h.data_dir().join("runtimes/registry.json"),
        serde_json::json!({
            "version": 1,
            "runtimes": [{
                "id": "openai.codex",
                "state": "READY",
                "plugin_version": "1.0.0",
            }],
        })
        .to_string(),
    )
    .unwrap();
    let empty_home = tempfile::tempdir().unwrap();
    let mut command = crate::harness::ext::wefton_command();
    command
        .args(["doctor", "--no-canary"])
        .arg("--data-dir")
        .arg(h.data_dir())
        .env("WEFTON_LANG", "en")
        .env("HOME", empty_home.path())
        .env("TZ", "UTC")
        .env("WEFTON_DOCTOR_DNS_HOST", "127.0.0.1")
        .env("WEFTON_DOCTOR_DNS_TIMEOUT_MS", "2000");
    let output = command.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        !stdout.trim().is_empty(),
        "doctor produced no JSON: status={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let registered = report["turn"]["registered"].as_array().unwrap();
    let codex = registered
        .iter()
        .find(|entry| entry["runtime"] == "openai.codex")
        .expect("codex registered row");
    assert_eq!(
        codex["signIn"]["state"], "not_checked",
        "no sign-in file under the empty home: {codex}"
    );
    assert_eq!(
        codex["signIn"]["witness"], "worked at 07:21",
        "the last successful turn witnesses the vendor: {codex}"
    );
    assert_eq!(
        codex["signIn"]["workedAt"], "2026-12-29T07:21:00Z",
        "the witness carries its time: {codex}"
    );
}

/// r2 follow-up: past 256 completed turns in one project, doctor still
/// witnesses that the vendor worked — only the exact time is unknown.
#[test]
fn livefinde_doctor_witnesses_vendor_past_turn_cap() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project(&h, PROJECT);
    let path = h
        .data_dir()
        .join("projects")
        .join(PROJECT)
        .join("wefton.db");
    let mut db = rusqlite::Connection::open(path).unwrap();
    let tx = db.transaction().unwrap();
    for n in 0..257_u64 {
        let id = format!("turn_d2{n:032x}");
        let body = serde_json::json!({"runtimeId": "openai.codex", "action": "send_turn", "status": "completed", "at": "2026-12-29T07:21:00Z"});
        tx.execute("INSERT INTO records(collection,id,version,body,protected_pending) VALUES('host-run-records',?1,1,?2,0)", rusqlite::params![id, body.to_string()]).unwrap();
    }
    tx.commit().unwrap();
    std::fs::create_dir_all(h.data_dir().join("runtimes")).unwrap();
    std::fs::write(
        h.data_dir().join("runtimes/registry.json"),
        serde_json::json!({
            "version": 1,
            "runtimes": [{
                "id": "openai.codex",
                "state": "READY",
                "plugin_version": "1.0.0",
            }],
        })
        .to_string(),
    )
    .unwrap();
    let empty_home = tempfile::tempdir().unwrap();
    let mut command = crate::harness::ext::wefton_command();
    command
        .args(["doctor", "--no-canary"])
        .arg("--data-dir")
        .arg(h.data_dir())
        .env("WEFTON_LANG", "en")
        .env("HOME", empty_home.path())
        .env("TZ", "UTC")
        .env("WEFTON_DOCTOR_DNS_HOST", "127.0.0.1")
        .env("WEFTON_DOCTOR_DNS_TIMEOUT_MS", "2000");
    let output = command.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        !stdout.trim().is_empty(),
        "doctor produced no JSON: status={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let registered = report["turn"]["registered"].as_array().unwrap();
    let codex = registered
        .iter()
        .find(|entry| entry["runtime"] == "openai.codex")
        .expect("codex registered row");
    assert_eq!(
        codex["signIn"]["witness"], "worked (latest time unknown)",
        "past the turn cap the vendor still counts as worked: {codex}"
    );
    assert!(
        codex["signIn"]["workedAt"].is_null(),
        "no invented time past the cap: {codex}"
    );
}

/// A replayed PASS verdict never overrides the task's present
/// state: the event names what the task waits for now.
#[test]
fn livefinde_f4_wait_event_reads_present_review_state() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project(&h, PROJECT);
    let task = "task_f4000000000000000000000000000001";
    let request = "msg_f4000000000000000000000000000001";
    seed_task(
        &h,
        PROJECT,
        task,
        &[
            ("state", text("REPORTED")),
            ("assignee", text(WORKER)),
            ("reviewerAgentId", text(REVIEWER)),
            ("reviewRequestMessageId", text(request)),
        ],
    );
    seed_message(&h, PROJECT, request, REVIEWER, task, "QUEUED");
    let since = format!("m0.a{}.r0", audit_head(&h));
    seed_audit_review(&h, PROJECT, task, "PASS");
    let body = wait_body(&h, PROJECT, &["--since", &since, "--timeout", "1"]);
    assert!(
        body.contains("no verdict yet"),
        "the event names the present wait:\n{body}"
    );
    assert!(
        !body.contains("review PASS"),
        "the stale recorded verdict never shows as current:\n{body}"
    );
}
