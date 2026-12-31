//! A report taken at the end of a turn starts the automatic review at once.

#![cfg(target_os = "linux")]

use crate::harness::{self, ext, sessions::host_request};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::InsertRecord;

const PROJECT: &str = "project_e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7e7";
const WORKER: &str = "agent_e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1";
const REVIEWER: &str = "agent_e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2";
const LEADER: &str = "agent_e3e3e3e3e3e3e3e3e3e3e3e3e3e3e3e3";
const ACTOR: &str = "human:operator";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn object(fields: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn seed(h: &harness::Prod, collection: &str, id: &str, fields: Vec<(&str, JsonValue)>) {
    let JsonValue::Object(fields) = object(fields) else {
        unreachable!()
    };
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap()
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .unwrap();
}

/// A worker's turn on a task that asks for a review; the first reply names a
/// task that does not exist, the second reports.
fn turns_until_reported(task: &'static str) -> (harness::Prod, tempfile::TempDir) {
    let h = harness::Prod::new_with_scripted_runtime();
    let temp = tempfile::tempdir().unwrap();
    let work = temp.path().join("worker");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("a.txt"), "x").unwrap();
    // The branch a seat of this name works on.
    let branch = harness::git_repo::worker_branch(PROJECT, "worker");
    let init = std::process::Command::new("git")
        .args(["init", "-b", &branch])
        .current_dir(&work)
        .status()
        .unwrap();
    assert!(init.success());
    harness::git_repo::init_git_repo_with_commit(&work);
    let report = harness::git_repo::worker_report(&work, task, "finished")
        .replace(": done tip=", ": COMPLETE tip=");
    h.seed_project(PROJECT);
    h.state_inputs()
        .state
        .store()
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert("openedBy".into(), text(ACTOR));
            row.fields
                .insert("repo".into(), text(work.to_str().unwrap()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    for (agent, role, runtime) in [
        (WORKER, "worker", "openai.codex"),
        (REVIEWER, "reviewer", "anthropic.claude-code"),
        (LEADER, "leader", "openai.codex"),
    ] {
        h.seed_runtime(runtime);
        let mut fields = vec![
            ("projectId", text(PROJECT)),
            ("role", text(role)),
            ("name", text(role)),
            ("status", text("IDLE")),
            ("runtimePluginId", text(runtime)),
            ("vendor", text(runtime.split('.').next().unwrap_or(runtime))),
            ("createdAt", text("2026-01-01T00:00:00.000Z")),
        ];
        fields.push(("worktree", text(work.to_str().unwrap())));
        fields.push((
            "modelSelection",
            object(vec![
                ("model", text("explicit")),
                ("effort", text("explicit")),
            ]),
        ));
        seed(&h, "agents", agent, fields);
    }
    let models = ["gpt-5.6-terra"]
        .map(|model| {
            object(vec![
                ("model", text(model)),
                ("cli", text("openai.codex")),
                ("cliId", text(model)),
                ("efforts", JsonValue::Array(vec![text("low"), text("high")])),
            ])
        })
        .to_vec();
    let JsonValue::Object(policy) = object(vec![("catalog", JsonValue::Array(models))]) else {
        unreachable!()
    };
    h.state_inputs()
        .state
        .store()
        .insert(
            "model-policy",
            &InsertRecord {
                id: "policy".into(),
                fields: policy,
            },
        )
        .unwrap();
    let acquired = h.run_cli(&[
        "leader",
        "acquire",
        "--project",
        PROJECT,
        "--agent",
        LEADER,
        "--actor",
        ACTOR,
    ]);
    assert!(acquired.status.success(), "{}", acquired.stderr_str());
    seed(
        &h,
        "tasks",
        task,
        vec![
            ("projectId", text(PROJECT)),
            ("state", text("ASSIGNED")),
            ("assignee", text(WORKER)),
            ("creator", text(LEADER)),
            ("dispatchedBy", text(LEADER)),
            ("description", text("a brief")),
            ("ownerEpoch", JsonValue::Number(JsonNumber::Unsigned(1))),
            ("reviewPlan", object(vec![("review", text("full"))])),
        ],
    );
    ext::script_replies(
        task,
        vec!["TASK_REPORT task_wrong: COMPLETE all green".into(), report],
    );
    h.send(&wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: PROJECT.into(),
        from: LEADER.into(),
        to: WORKER.into(),
        message_type: wefton_contracts::proto_vocab::MessageType::Question,
        body: [("text".into(), text(&format!("do {task}")))].into(),
        idempotency_key: format!("key-{task}"),
        task_id: Some(task.into()),
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: Some(true),
        message_id: None,
        context_policy: None,
    })
    .unwrap();
    for turn in 0..2 {
        let ran = h.run_host(&host_request(WORKER, PROJECT, ACTOR));
        assert!(ran.is_ok(), "turn {turn}: {ran:?}");
    }
    (h, temp)
}

#[test]
fn a_report_taken_at_turn_end_assigns_the_review_at_once() {
    const TASK: &str = "task_e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4";
    let (h, _temp) = turns_until_reported(TASK);
    let task = h
        .state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap()
        .get("tasks", TASK)
        .unwrap()
        .unwrap();
    let audits: Vec<(String, JsonValue)> = h
        .state_inputs()
        .state
        .audit()
        .read_tail(200, &mut |_| {})
        .unwrap()
        .into_iter()
        .map(|row| (row.action, row.data))
        .collect();
    let failed: Vec<_> = audits
        .iter()
        .filter(|(action, _)| action.starts_with("auto_review."))
        .collect();
    assert!(
        !failed
            .iter()
            .any(|(action, _)| action == "auto_review.failed"),
        "{failed:?}"
    );
    assert!(
        task.fields.contains_key("reviewRequestMessageId"),
        "{:?} {:?}",
        task.fields.get("state"),
        audits.iter().map(|(action, _)| action).collect::<Vec<_>>()
    );
}
