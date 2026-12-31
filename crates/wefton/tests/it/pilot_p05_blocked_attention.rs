//! ACCEPTANCE: `runner status` (text + JSON).
//! lists tasks waiting on a worker BLOCKER/PARTIAL reply and the leader gets
//! one notice per waiting task.

#![cfg(target_os = "linux")]

use crate::harness;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::InsertRecord;

const PROJECT: &str = "project_a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5";
const EMPTY_PROJECT: &str = "project_b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5";
const LEADER: &str = "agent_c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5";
const ACTOR: &str = "human:operator";
const TASK_WAIT: &str = "task_d05050505050505050505050505050505";
const TASK_LONG: &str = "task_d06060606060606060606060606060606";
const TASK_INPROG: &str = "task_d07070707070707070707070707070707";
const BLOCKER_LINE: &str = "BLOCKER: need owner decision on the rollout";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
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
    store
        .insert(
            "agents",
            &InsertRecord {
                id: LEADER.into(),
                fields: [
                    ("projectId".into(), text(project)),
                    ("role".into(), text("leader")),
                    ("status".into(), text("IDLE")),
                ]
                .into(),
            },
        )
        .unwrap();
    store
        .insert(
            "leases",
            &InsertRecord {
                id: project.into(),
                fields: [
                    ("holderId".into(), text(LEADER)),
                    ("expiresAt".into(), text("2036-01-01T00:00:00.000Z")),
                ]
                .into(),
            },
        )
        .unwrap();
}

fn seed_task(
    h: &harness::Prod,
    project: &str,
    task: &str,
    state: &str,
    blocked: bool,
    summary: Option<&str>,
    revision: u64,
) {
    let store = h.state_inputs().state.project_store(project).unwrap();
    let partial = match summary {
        Some(summary) => JsonValue::Object(
            [
                ("status".into(), text("PARTIAL BLOCKED")),
                ("summary".into(), text(summary)),
                ("artifacts".into(), JsonValue::Array(vec![])),
                ("checks".into(), JsonValue::Array(vec![])),
                ("at".into(), text("2026-12-14T00:00:00.000Z")),
            ]
            .into_iter()
            .collect(),
        ),
        None => JsonValue::Null,
    };
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: task.into(),
                fields: [
                    ("projectId".into(), text(project)),
                    ("state".into(), text(state)),
                    ("description".into(), text("pilot p05 fixture task")),
                    ("blocked".into(), JsonValue::Bool(blocked)),
                    ("partialReport".into(), partial),
                    (
                        "reportRevision".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                            revision,
                        )),
                    ),
                    ("updatedAt".into(), text("2026-12-14T00:00:00.000Z")),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
}

fn seed_waiting(h: &harness::Prod) {
    seed_project(h, PROJECT);
    seed_task(
        h,
        PROJECT,
        TASK_WAIT,
        "ASSIGNED",
        true,
        Some(&format!(
            "{BLOCKER_LINE}\nTASK_REPORT {TASK_WAIT}: PARTIAL BLOCKED"
        )),
        3,
    );
    let long_line = format!("BLOCKER: {}", "x".repeat(200));
    seed_task(h, PROJECT, TASK_LONG, "ASSIGNED", true, Some(&long_line), 1);
    seed_task(
        h,
        PROJECT,
        TASK_INPROG,
        "IN_PROGRESS",
        false,
        Some("PARTIAL STOPPED: worker gave up after retries"),
        1,
    );
    seed_task(
        h,
        PROJECT,
        "task_d08080808080808080808080808080808",
        "REPORTED",
        true,
        Some(BLOCKER_LINE),
        2,
    );
    seed_task(
        h,
        PROJECT,
        "task_d09090909090909090909090909090909",
        "ASSIGNED",
        false,
        None,
        0,
    );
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

fn run_wait(h: &harness::Prod, project: &str) -> serde_json::Value {
    let out = crate::harness::ext::wefton_command()
        .args([
            "wait",
            "--project",
            project,
            "--actor",
            &format!("agent:{LEADER}"),
            "--for",
            "any",
            "--timeout",
            "1",
            "--json",
            "--data-dir",
        ])
        .arg(h.data_dir())
        .output()
        .expect("installed binary runs");
    serde_json::from_slice(&out.stdout).expect("wait prints one valid JSON line")
}

fn truncated(line: &str) -> String {
    let kept: String = line.chars().take(120).collect();
    format!("{kept}…")
}

#[test]
fn waiting_section_lists_task_id_and_first_line_in_text() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_waiting(&h);
    let out = run_status(&h, PROJECT, &[], "en");
    assert!(
        out.status.success(),
        "status succeeds: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let human = String::from_utf8(out.stdout).expect("human output is UTF-8");
    assert!(
        human.contains("Waiting for the leader"),
        "section header: {human}"
    );
    assert!(
        human.contains(&format!("{TASK_WAIT}:\n| {BLOCKER_LINE}")),
        "task id with the BLOCKER first line: {human}"
    );
    let long_line = format!("BLOCKER: {}", "x".repeat(200));
    let capped = truncated(&long_line);
    assert!(
        human.contains(&capped),
        "long BLOCKER line is capped: {human}"
    );
    assert!(
        !human.contains(&long_line),
        "the full 200-char line is never printed raw: {human}"
    );
    assert!(
        human.contains("BLOCKER lines capped at 120 chars"),
        "the cap is stated: {human}"
    );
    assert!(
        human.contains(TASK_INPROG),
        "IN_PROGRESS tasks with a partial report are listed: {human}"
    );
    let waiting = human
        .split_once("Leader queue /")
        .map_or(human.as_str(), |(waiting, _)| waiting);
    assert!(
        !waiting.contains("task_d08080808080808080808080808080808"),
        "REPORTED tasks stay out of the blocker section: {human}"
    );
    assert!(
        !human.contains("task_d09090909090909090909090909090909"),
        "tasks without a partial report are not waiting: {human}"
    );
}

#[test]
fn waiting_section_json_shape_and_sorted_keys() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_waiting(&h);
    let out = run_status(&h, PROJECT, &["--json"], "en");
    assert!(
        out.status.success(),
        "JSON status succeeds: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("status prints one valid JSON line");
    for field in [
        "daemon",
        "running",
        "tasks",
        "waiting",
        "quota_holds",
        "rate_holds",
    ] {
        assert!(
            value.get(field).is_some(),
            "existing field {field} preserved: {value}"
        );
    }
    let waiting = value
        .get("waitingOnHuman")
        .and_then(|rows| rows.as_array())
        .expect("waitingOnHuman array present");
    assert_eq!(waiting.len(), 3, "three waiting tasks: {waiting:?}");
    let entry = waiting
        .iter()
        .find(|row| row["taskId"] == TASK_WAIT)
        .expect("blocked task present");
    assert_eq!(entry["state"], "ASSIGNED");
    assert_eq!(entry["blocked"], true);
    assert_eq!(entry["blockerLine"], BLOCKER_LINE);
    assert_eq!(entry["reportRevision"], 3);
    assert_eq!(entry["updatedAt"], "2026-12-14T00:00:00.000Z");
    let keys: Vec<&str> = entry
        .as_object()
        .expect("entry is an object")
        .keys()
        .map(String::as_str)
        .collect();
    let mut sorted = keys.clone();
    sorted.sort_unstable();
    assert_eq!(keys, sorted, "JSON keys stay sorted: {keys:?}");
    assert!(
        value["waitingOnHumanError"].is_null(),
        "no error on a readable store: {value}"
    );
}

#[test]
fn second_status_read_sends_no_second_notice() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project(&h, PROJECT);
    seed_task(
        &h,
        PROJECT,
        TASK_WAIT,
        "ASSIGNED",
        true,
        Some(BLOCKER_LINE),
        3,
    );
    let first = run_status(&h, PROJECT, &[], "en");
    assert!(first.status.success());
    let delivered = run_wait(&h, PROJECT);
    let events = delivered["events"].as_array().unwrap();
    let notices: Vec<_> = events
        .iter()
        .filter(|event| event["record"]["kind"] == "waiting_on_human")
        .collect();
    assert_eq!(notices.len(), 1, "exactly one notice: {events:?}");
    let notice_text = notices[0]["text"].as_str().unwrap();
    assert!(
        notice_text.contains(TASK_WAIT),
        "notice names the task: {notice_text}"
    );
    assert!(
        notice_text.contains(BLOCKER_LINE),
        "notice quotes the BLOCKER line: {notice_text}"
    );
    assert!(
        notice_text.contains("等待") && notice_text.contains("任務"),
        "notice is bilingual: {notice_text}"
    );
    let second = run_status(&h, PROJECT, &[], "en");
    assert!(second.status.success());
    let redelivered = run_wait(&h, PROJECT);
    assert_eq!(
        redelivered["events"].as_array().unwrap().len(),
        0,
        "a repeated status read sends no second notice: {redelivered:?}"
    );
    let store = h.state_inputs().state.project_store(PROJECT).unwrap();
    store
        .update("tasks", TASK_WAIT, None, &mut |row| {
            row.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(4)),
            );
            row.fields.insert(
                "partialReport".into(),
                JsonValue::Object(
                    [
                        ("status".into(), text("PARTIAL BLOCKED")),
                        (
                            "summary".into(),
                            text("BLOCKER: still waiting on the owner"),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                ),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    let third = run_status(&h, PROJECT, &[], "en");
    assert!(third.status.success());
    let renewed = run_wait(&h, PROJECT);
    let fresh: Vec<_> = renewed["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["record"]["kind"] == "waiting_on_human")
        .collect();
    assert_eq!(
        fresh.len(),
        1,
        "a new PARTIAL revision notifies once: {renewed:?}"
    );
    assert!(
        fresh[0]["text"].as_str().unwrap().contains(TASK_WAIT),
        "the new notice names the task: {fresh:?}"
    );
}

#[test]
fn empty_project_prints_explicit_none_waiting_line() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project(&h, EMPTY_PROJECT);
    let out = run_status(&h, EMPTY_PROJECT, &[], "en");
    assert!(out.status.success());
    let human = String::from_utf8(out.stdout).expect("human output is UTF-8");
    assert!(
        human.contains("none waiting / 無等待中的任務"),
        "absence is observable: {human}"
    );
    let json = run_status(&h, EMPTY_PROJECT, &["--json"], "en");
    assert!(json.status.success());
    let value: serde_json::Value =
        serde_json::from_slice(&json.stdout).expect("status prints one valid JSON line");
    assert_eq!(
        value["waitingOnHuman"],
        serde_json::Value::Array(vec![]),
        "empty array when nothing waits: {value}"
    );
    let zh = run_status(&h, EMPTY_PROJECT, &[], "zh-TW");
    assert!(zh.status.success());
    let zh_text = String::from_utf8(zh.stdout).expect("human output is UTF-8");
    assert!(zh_text.contains("等待負責人"), "zh-TW header: {zh_text}");
    assert!(
        zh_text.contains("無等待中的任務"),
        "zh-TW none line: {zh_text}"
    );
}

#[test]
fn waiting_header_is_bilingual() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_waiting(&h);
    let zh = run_status(&h, PROJECT, &[], "zh-TW");
    assert!(zh.status.success());
    let zh_text = String::from_utf8(zh.stdout).expect("human output is UTF-8");
    assert!(zh_text.contains("等待負責人"), "zh-TW header: {zh_text}");
    assert!(zh_text.contains(TASK_WAIT), "task id present: {zh_text}");
}

fn report_show(h: &harness::Prod, task: &str, json: bool) -> std::process::Output {
    let mut command = crate::harness::ext::wefton_command();
    command.args(["task", "show", task, "--project", PROJECT, "--actor", ACTOR]);
    if json {
        command.arg("--json");
    }
    command
        .arg("--data-dir")
        .arg(h.data_dir())
        .env("WEFTON_LANG", "en");
    command.output().unwrap()
}

#[test]
fn report_preview_ends_with_the_whole_report_command() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_waiting(&h);
    let output = run_status(&h, PROJECT, &[], "en");
    assert!(output.status.success(), "{output:?}");
    let shown = String::from_utf8(output.stdout).unwrap();
    let command = wefton_foundation::next_command::command(&[
        "task".into(),
        "show".into(),
        TASK_LONG.into(),
        "--project".into(),
        PROJECT.into(),
        "--actor".into(),
        ACTOR.into(),
        "--data-dir".into(),
        h.data_dir().to_str().unwrap().into(),
    ]);
    let preview = shown
        .lines()
        .skip_while(|line| !line.starts_with(TASK_LONG))
        .nth(2)
        .unwrap();
    assert!(
        preview.ends_with(&command),
        "preview has a pasteable whole-report command: {preview}"
    );
    let events = run_wait(&h, PROJECT);
    let notice = events["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| {
            event["record"]["id"]
                .as_str()
                .is_some_and(|id| id.contains(TASK_LONG))
        })
        .unwrap();
    let reader_command = wefton_foundation::next_command::command(&[
        "task".into(),
        "show".into(),
        TASK_LONG.into(),
        "--project".into(),
        PROJECT.into(),
        "--actor".into(),
        format!("agent:{LEADER}"),
        "--data-dir".into(),
        h.data_dir().to_str().unwrap().into(),
    ]);
    assert!(
        notice["text"].as_str().unwrap().ends_with(&reader_command),
        "{notice}"
    );
    // Run the printed command's arguments verbatim through the built CLI.
    let shell = format!(
        "exec {}{}",
        wefton_foundation::next_command::quote(env!("CARGO_BIN_EXE_wefton")),
        reader_command.strip_prefix("wefton").unwrap()
    );
    let whole = wefton_testkit::command_from("sh")
        .arg("-c")
        .arg(shell)
        .output()
        .unwrap();
    assert!(whole.status.success(), "{whole:?}");
    assert!(
        String::from_utf8_lossy(&whole.stdout).contains(&format!("BLOCKER: {}", "x".repeat(200)))
    );
    let whole = report_show(&h, TASK_LONG, false);
    assert!(whole.status.success(), "{whole:?}");
    assert!(
        String::from_utf8_lossy(&whole.stdout).contains(&format!("BLOCKER: {}", "x".repeat(200)))
    );
}

#[test]
fn report_human_show_has_readable_state_assignee_report_and_next() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project(&h, PROJECT);
    let report = "DONE: PARTIAL work saved\nNOT DONE: one check remains\nRISKS: details at the end";
    seed_task(&h, PROJECT, TASK_WAIT, "IN_PROGRESS", true, Some(report), 3);
    let store = h.state_inputs().state.project_store(PROJECT).unwrap();
    store
        .update("tasks", TASK_WAIT, None, &mut |row| {
            row.fields.insert("assignee".into(), text("worker-report"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let before = store.get("tasks", TASK_WAIT).unwrap().unwrap();
    let output = report_show(&h, TASK_WAIT, false);
    assert!(output.status.success(), "{output:?}");
    let shown = String::from_utf8(output.stdout).unwrap();
    assert!(shown.contains("State / 狀態: IN_PROGRESS"), "{shown}");
    assert!(
        shown.contains("Assignee / 負責人: worker-report"),
        "{shown}"
    );
    assert!(
        shown.contains(&format!("| {}", report.replace('\n', "\n| "))),
        "multiline report is whole: {shown}"
    );
    assert!(shown.contains("Next / 下一步:"), "{shown}");
    assert!(!shown.starts_with('{'), "human output is readable: {shown}");
    // The brief stays as a human block, raw fields leave.
    assert!(shown.contains("Brief / 簡述:"), "{shown}");
    assert!(shown.contains("pilot p05 fixture task"), "{shown}");
    assert!(!shown.contains("reportRevision:"), "{shown}");
    assert!(!shown.contains("blocked:"), "{shown}");
    let output = report_show(&h, TASK_WAIT, true);
    assert!(output.status.success(), "{output:?}");
    let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["partialReport"]["summary"], report);
    assert_eq!(document["assignee"], "worker-report");
    assert_eq!(document["reportRevision"], 3);
    let after = store.get("tasks", TASK_WAIT).unwrap().unwrap();
    assert_eq!(before.version, after.version);
    assert_eq!(
        before.fields, after.fields,
        "display never rewrites the task"
    );
}

#[test]
fn report_partial_event_names_runner_continuation_and_leader_decision() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project(&h, PROJECT);
    for (task, used, no_progress, blocked, state, expected) in [
        (
            TASK_INPROG,
            1,
            0,
            false,
            "IN_PROGRESS",
            "wefton goes on with turn 2 of at most 8; nothing to do",
        ),
        (TASK_WAIT, 8, 0, false, "IN_PROGRESS", "the leader decides"),
        (TASK_LONG, 1, 2, false, "IN_PROGRESS", "the leader decides"),
        (
            "task_named_blocker",
            1,
            0,
            true,
            "IN_PROGRESS",
            "the leader decides",
        ),
        (
            "task_superseded",
            1,
            0,
            false,
            "DONE",
            "PARTIAL superseded by state DONE",
        ),
    ] {
        seed_task(
            &h,
            PROJECT,
            task,
            state,
            blocked,
            Some("DONE: PARTIAL saved\nNOT DONE: remaining"),
            1,
        );
        let store = h.state_inputs().state.project_store(PROJECT).unwrap();
        store
            .update("tasks", task, None, &mut |row| {
                row.fields.insert("assignee".into(), text("worker-report"));
                row.fields.insert("lastTurnOutcome".into(), text("partial"));
                row.fields.insert(
                    "loopguard".into(),
                    JsonValue::Object(
                        [
                            (
                                "hopsUsed".into(),
                                JsonValue::Number(
                                    wefton_foundation::core_error::JsonNumber::Unsigned(used),
                                ),
                            ),
                            (
                                "hopsMax".into(),
                                JsonValue::Number(
                                    wefton_foundation::core_error::JsonNumber::Unsigned(8),
                                ),
                            ),
                            (
                                "noProgressTurns".into(),
                                JsonValue::Number(
                                    wefton_foundation::core_error::JsonNumber::Unsigned(
                                        no_progress,
                                    ),
                                ),
                            ),
                            ("lastOutcome".into(), text("partial")),
                        ]
                        .into(),
                    ),
                );
                Ok(Some(row.clone()))
            })
            .unwrap();
        let event = wefton_state_ports::audit::sanitize_audit_event(
            ACTOR,
            "task.report_partial",
            &JsonValue::Object([("projectId".into(), text(PROJECT))].into()),
            &JsonValue::Null,
            &JsonValue::Object([("taskId".into(), text(task))].into()),
            &wefton_foundation::redact::held_value_registry(),
        )
        .unwrap();
        h.state_inputs()
            .state
            .audit()
            .append(&event, &mut |_| {})
            .unwrap();
        let output = crate::harness::ext::wefton_command()
            .args([
                "wait",
                "--project",
                PROJECT,
                "--actor",
                ACTOR,
                "--since",
                "m0.a0.r0",
                "--timeout",
                "1",
                "--json",
                "--data-dir",
            ])
            .arg(h.data_dir())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let events: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let event = events["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["record"]["data"]["taskId"] == task)
            .unwrap();
        assert!(
            event["text"].as_str().unwrap().contains(expected),
            "{event}"
        );
    }
    let output = run_status(&h, PROJECT, &[], "en");
    assert!(output.status.success(), "{output:?}");
    let shown = String::from_utf8(output.stdout).unwrap();
    assert!(
        !shown.lines().any(|line| line.starts_with(TASK_INPROG)),
        "continuing tasks do not wait on the leader: {shown}"
    );
}

#[test]
fn report_worker_role_command_names_the_sandbox_cli_and_precheck() {
    let output = crate::harness::ext::wefton_command()
        .args(["context", "show", "--role", "worker", "--offset", "0"])
        .env("WEFTON_LANG", "en")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let shown = String::from_utf8(output.stdout).unwrap();
    assert!(shown.contains("/run/wefton-worker/bin/wefton"), "{shown}");
    assert!(shown.contains("task show|precheck|report"), "{shown}");
    assert!(!shown.contains("no wefton command"), "{shown}");
}
