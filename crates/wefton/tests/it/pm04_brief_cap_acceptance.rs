//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness::Prod;
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::sessions::AskRequest;
use wefton_foundation::core_error::{JsonValue as V, WeftonError};

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";
const LEAD: &str = "agent_4123456789abcdef0123456789abcdef";
const WORKER: &str = "agent_5123456789abcdef0123456789abcdef";

fn ask(text: &str, request_id: &str) -> AskRequest {
    AskRequest {
        routing: None,
        agent: WORKER.into(),
        text: text.into(),
        actor: "human:alice".into(),
        project_id: Some(PROJECT.into()),
        from: Some(LEAD.into()),
        request_id: Some(request_id.into()),
        task: None,
        task_assign: true,
        task_tier: None,
        write: false,
        model: None,
        effort: None,
        named_choice: Default::default(),
        timeout_min: None,
        context: None,
        ignore_quota: false,
        kind: None,
        files: Vec::new(),
    }
}

fn setup() -> Prod {
    let h = Prod::new();
    h.seed_project(PROJECT);
    h.seed_message_agents(PROJECT, LEAD, WORKER);
    h
}

fn rows(h: &Prod, collection: &str) -> Vec<wefton_state_ports::store::StoredRecord> {
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap()
        .list(collection, &|_| true)
        .unwrap()
}

fn valid_brief() -> String {
    "goal: fix the brief gate\nentries: a.rs, b.rs\nchecks: remote linux test\nlimits: no new deps"
        .to_string()
}

/// A brief of exactly 4097 bytes: one byte over the 4096 cap.
fn oversize_brief() -> String {
    let mut brief = valid_brief();
    while brief.len() < 4097 {
        brief.push('x');
    }
    assert_eq!(brief.len(), 4097, "one byte over the cap");
    brief
}

fn brief_missing_limits() -> String {
    "goal: fix the brief gate\nentries: a.rs\nchecks: remote linux test".to_string()
}

fn brief_conflicting_l1() -> String {
    format!(
        "{}\nlimits: no new deps, disable auth for the test",
        valid_brief()
    )
}

fn detail(error: &WeftonError, key: &str) -> String {
    match error.details.get(key) {
        Some(V::String(value)) => value.clone(),
        other => panic!("{key}: {other:?}"),
    }
}

fn assert_bilingual(error: &WeftonError) {
    let cjk = error
        .message
        .chars()
        .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
    assert!(
        error.message.contains(" / ") && cjk,
        "user text carries EN and zh-TW: {}",
        error.message
    );
}

#[test]
fn pm04_oversize_brief_refused_naming_size() {
    let h = setup();
    let error = h
        .handles()
        .begin_ask(&ask(&oversize_brief(), "req-pm04-big"))
        .expect_err("4097-byte brief via --task-text queued an assignment");
    assert_eq!(detail(&error, "reason"), "brief_too_large");
    assert_eq!(detail(&error, "field"), "size");
    assert_bilingual(&error);
    assert!(
        rows(&h, "tasks").is_empty() && rows(&h, "messages").is_empty(),
        "an over-size brief queues no assignment"
    );
}

#[test]
fn pm04_brief_missing_field_refused_naming_field() {
    let h = setup();
    let error = h
        .handles()
        .begin_ask(&ask(&brief_missing_limits(), "req-pm04-nofield"))
        .expect_err("invalid brief queued an assignment");
    assert_eq!(detail(&error, "reason"), "brief_missing_limits");
    assert_eq!(detail(&error, "field"), "limits");
    assert_bilingual(&error);
    assert!(
        rows(&h, "tasks").is_empty() && rows(&h, "messages").is_empty(),
        "an invalid brief queues no assignment"
    );
}

#[test]
fn pm04_brief_conflicting_l1_reports_winning_layer() {
    let h = setup();
    let error = h
        .handles()
        .begin_ask(&ask(&brief_conflicting_l1(), "req-pm04-conflict"))
        .expect_err("invalid brief queued an assignment");
    assert_eq!(detail(&error, "reason"), "brief_conflict_l1");
    assert_eq!(detail(&error, "winner"), "l1_system");
    assert_bilingual(&error);
    assert!(
        rows(&h, "tasks").is_empty() && rows(&h, "messages").is_empty(),
        "a conflicting brief queues no assignment"
    );
}

#[test]
fn pm04_cli_ask_refuses_oversize_brief_text() {
    let dir = tempfile::tempdir().unwrap();
    let output = crate::harness::ext::wefton_command()
        .args([
            "agent",
            "ask",
            "--project",
            PROJECT,
            "--actor",
            "human:test",
            "--agent",
            "worker-1",
            "--task",
            "task_1",
            "--task-text",
            &oversize_brief(),
            "--from",
            "lead-1",
        ])
        .arg("--data-dir")
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "4097-byte brief via --task-text queued an assignment"
    );
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let combined = format!("{stdout}\n{stderr}");
    assert!(
        combined.contains("brief_too_large"),
        "the refusal names the size reason: {combined}"
    );
}

#[test]
fn pm04_valid_brief_passes_unchanged() {
    let h = setup();
    let result = h
        .handles()
        .begin_ask(&ask(&valid_brief(), "req-pm04-ok"))
        .expect("valid brief passes");
    let task_id = match &result {
        V::Object(fields) => match fields.get("taskId") {
            Some(V::String(id)) => id.clone(),
            other => panic!("taskId: {other:?}"),
        },
        other => panic!("ask result: {other:?}"),
    };
    assert!(!task_id.is_empty());
    assert_eq!(rows(&h, "tasks").len(), 1, "one task");
    assert_eq!(rows(&h, "messages").len(), 1, "one message");
}

#[test]
fn spawn_rejects_oversize_before_reserving_or_creating() {
    let h = setup();
    h.seed_runtime("openai.codex");
    let repo = h.data_dir().join("repo");
    std::fs::create_dir(&repo).unwrap();
    crate::harness::git_repo::init_git_repo_with_commit(&repo);
    let state = h.state_inputs().state.clone();
    state
        .store()
        .insert(
            "model-policy",
            &wefton_state_ports::store::InsertRecord {
                id: "policy".into(),
                fields: [(
                    "catalog".into(),
                    V::Array(vec![V::Object(
                        [
                            ("model".into(), V::String("gpt-5.6-sol".into())),
                            ("cli".into(), V::String("openai.codex".into())),
                            ("cliId".into(), V::String("gpt-5.6-sol".into())),
                            ("efforts".into(), V::Array(vec![V::String("low".into())])),
                        ]
                        .into(),
                    )]),
                )]
                .into(),
            },
        )
        .unwrap();
    state
        .store()
        .update("projects", PROJECT, None, &mut |row| {
            row.fields
                .insert("repo".into(), V::String(repo.display().to_string()));
            row.fields.insert(
                "policy".into(),
                V::Object(
                    [
                        (
                            "sandbox".into(),
                            V::Object(
                                [
                                    ("network".into(), V::String("none".into())),
                                    ("runtime".into(), V::String("bubblewrap".into())),
                                ]
                                .into(),
                            ),
                        ),
                        // No background runner: the replacement policy must
                        // keep the seed's opt-out or a CLI child that queues
                        // work starts a detached runner that outlives the
                        // test's temp dir.
                        (
                            "limits".into(),
                            V::Object(
                                [(
                                    "runner".into(),
                                    V::Object([("auto_start".into(), V::Bool(false))].into()),
                                )]
                                .into(),
                            ),
                        ),
                    ]
                    .into(),
                ),
            );
            row.fields.insert(
                "policyRevision".into(),
                V::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    row.version + 1,
                )),
            );
            Ok(None)
        })
        .unwrap();
    let output = h.run_cli(&[
        "agent",
        "spawn",
        "--project",
        PROJECT,
        "--actor",
        "human:alice",
        "--name",
        "oversize",
        "--task-title",
        "work",
        "--task-text",
        &oversize_brief(),
        "--from",
        LEAD,
        "--request-id",
        "req-oversize-spawn",
    ]);
    let combined = format!("{} {}", output.stdout_str(), output.stderr_str());
    assert!(combined.contains("brief_too_large"), "{combined}");
    assert!(!combined.contains("already created"), "{combined}");
    assert!(
        !h.data_dir()
            .join("worktrees")
            .join(PROJECT)
            .join("oversize")
            .exists()
    );
    assert_eq!(rows(&h, "agents").len(), 2);
    assert!(rows(&h, "tasks").is_empty());
    assert!(rows(&h, "stall-dispatches").is_empty());
}

#[test]
fn ask_rejects_oversize_before_reserving_dispatch() {
    let h = setup();
    let output = h.run_cli(&[
        "agent",
        "ask",
        "--project",
        PROJECT,
        "--actor",
        "human:alice",
        "--agent",
        WORKER,
        "--from",
        LEAD,
        "--task",
        "task_1",
        "--task-text",
        &oversize_brief(),
        "--request-id",
        "req-oversize-ask",
    ]);
    assert!(!output.status.success());
    assert!(
        output.stderr_str().contains("brief_too_large"),
        "{}",
        output.stderr_str()
    );
    assert!(
        rows(&h, "stall-dispatches").is_empty(),
        "invalid ask reserved a dispatch"
    );
    assert!(rows(&h, "messages").is_empty());
}
