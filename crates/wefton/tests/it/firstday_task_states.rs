//! ACCEPTANCE: `task show` over every task state: the
//! printed `next:` never leads back to the same screen.
//!
//! Linux-only: the Prod harness and the real CLI behavior it drives are
//! Linux paths.

#![cfg(target_os = "linux")]

use crate::harness;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::InsertRecord;

const BARE: &str = "project_e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1";
const SEATED: &str = "project_e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2";
const LEADER: &str = "agent_e3e3e3e3e3e3e3e3e3e3e3e3e3e3e3e3";
const WORKER: &str = "agent_e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4e4";
const ACTOR: &str = "human:operator";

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
}

fn seed_idle_worker(h: &harness::Prod, project: &str) {
    let store = h.state_inputs().state.project_store(project).unwrap();
    store
        .insert(
            "agents",
            &InsertRecord {
                id: WORKER.into(),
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

fn show(h: &harness::Prod, project: &str, task: &str) -> String {
    let mut command = crate::harness::ext::wefton_command();
    command.args(["task", "show", task, "--project", project, "--actor", ACTOR]);
    command
        .arg("--data-dir")
        .arg(h.data_dir())
        .env("WEFTON_LANG", "en");
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn firstday_runner_off_status_names_the_start() {
    // The runner-off rule lives where the runner state shows: with no
    // daemon running, `runner status` names the start command.
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project(&h, BARE);
    let mut command = crate::harness::ext::wefton_command();
    command.args(["runner", "status", "--project", BARE, "--actor", ACTOR]);
    command
        .arg("--data-dir")
        .arg(h.data_dir())
        .env("WEFTON_LANG", "en");
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let shown = String::from_utf8(output.stdout).unwrap();
    assert!(shown.contains("Runner is off"), "{shown}");
    assert!(
        shown.contains(&format!("runner start --project {BARE}")),
        "{shown}"
    );
}

fn next_of(shown: &str) -> &str {
    shown
        .lines()
        .find(|line| line.starts_with("next:"))
        .unwrap_or("")
}

/// One state row: show the task through the real CLI and check the
/// `next:` line is a step forward, never the same screen again.
fn check(_project: &str, task: &str, shown: &str, expect: &str) {
    let next = next_of(shown);
    assert!(!next.is_empty(), "{task}: no next: line at all:\n{shown}");
    assert!(
        !next.contains(&format!("task show {task}")),
        "{task}: the next step is itself:\n{shown}"
    );
    assert!(
        next.contains(expect),
        "{task}: next: names no {expect}:\n{shown}"
    );
}

#[test]
fn firstday_task_show_next_step_never_shows_itself() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed_project(&h, BARE);
    seed_project(&h, SEATED);
    seed_idle_worker(&h, SEATED);

    // READY/PENDING with nobody there: hire. Somebody free: hand over.
    seed_task(
        &h,
        BARE,
        "task_f10101010101010101010101010101010",
        &[("state", text("READY"))],
    );
    seed_task(
        &h,
        BARE,
        "task_f10202020202020202020202020202020",
        &[("state", text("PENDING"))],
    );
    seed_task(
        &h,
        BARE,
        "task_f10303030303030303030303030303030",
        &[("state", text("ASSIGNED"))],
    );
    seed_task(
        &h,
        SEATED,
        "task_f10404040404040404040404040404040",
        &[("state", text("READY"))],
    );
    seed_task(
        &h,
        SEATED,
        "task_f10505050505050505050505050505050",
        &[("state", text("ASSIGNED"))],
    );
    // Taken work reports; blocked work answers the worker.
    seed_task(
        &h,
        BARE,
        "task_f10606060606060606060606060606060",
        &[("state", text("ASSIGNED")), ("assignee", text(WORKER))],
    );
    seed_task(
        &h,
        BARE,
        "task_f10707070707070707070707070707070",
        &[("state", text("IN_PROGRESS")), ("assignee", text(WORKER))],
    );
    seed_task(
        &h,
        BARE,
        "task_f10808080808080808080808080808080",
        &[
            ("state", text("IN_PROGRESS")),
            ("assignee", text(WORKER)),
            ("blocked", JsonValue::Bool(true)),
        ],
    );
    // A report filed, then the seat moved on: hand back to the reporter.
    seed_task(
        &h,
        BARE,
        "task_f10909090909090909090909090909090",
        &[
            ("state", text("IN_PROGRESS")),
            ("assignee", text(WORKER)),
            ("reportedBy", text(LEADER)),
            (
                "reportRevision",
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
            ),
        ],
    );
    // Reported and nobody reviews yet: the review is the next step.
    seed_task(
        &h,
        BARE,
        "task_f10a0a0a0a0a0a0a0a0a0a0a0a0a0a0",
        &[("state", text("REPORTED"))],
    );
    // Settled states and the unknown: nothing left to do.
    seed_task(
        &h,
        BARE,
        "task_f10b0b0b0b0b0b0b0b0b0b0b0b0b0b0",
        &[("state", text("CANCELLED"))],
    );
    seed_task(
        &h,
        BARE,
        "task_f10c0c0c0c0c0c0c0c0c0c0c0c0c0c0",
        &[("state", text("FAILED"))],
    );
    seed_task(
        &h,
        BARE,
        "task_f10d0d0d0d0d0d0d0d0d0d0d0d0d0d0",
        &[("state", text("BOGUS"))],
    );

    let cases: &[(&str, &str, &str)] = &[
        (
            BARE,
            "task_f10101010101010101010101010101010",
            "agent spawn",
        ),
        (
            BARE,
            "task_f10202020202020202020202020202020",
            "agent spawn",
        ),
        (
            BARE,
            "task_f10303030303030303030303030303030",
            "agent spawn",
        ),
        (
            SEATED,
            "task_f10404040404040404040404040404040",
            "task hand-over",
        ),
        (
            SEATED,
            "task_f10505050505050505050505050505050",
            "task hand-over",
        ),
        (
            BARE,
            "task_f10606060606060606060606060606060",
            "task report",
        ),
        (
            BARE,
            "task_f10707070707070707070707070707070",
            "task report",
        ),
        (
            BARE,
            "task_f10808080808080808080808080808080",
            "message send",
        ),
        (
            BARE,
            "task_f10909090909090909090909090909090",
            "task hand-over",
        ),
        (
            BARE,
            "task_f10a0a0a0a0a0a0a0a0a0a0a0a0a0a0",
            "review assign --task",
        ),
        (BARE, "task_f10b0b0b0b0b0b0b0b0b0b0b0b0b0b0", "next: none"),
        (BARE, "task_f10c0c0c0c0c0c0c0c0c0c0c0c0c0c0", "next: none"),
        (BARE, "task_f10d0d0d0d0d0d0d0d0d0d0d0d0d0d0", "next: none"),
    ];
    for (project, task, expect) in cases {
        let shown = show(&h, project, task);
        check(project, task, &shown, expect);
    }

    // VERIFIED and DONE with no recorded repo honestly name no step.
    seed_task(
        &h,
        BARE,
        "task_f10e0e0e0e0e0e0e0e0e0e0e0e0e0e0",
        &[("state", text("VERIFIED"))],
    );
    seed_task(
        &h,
        BARE,
        "task_f10f0f0f0f0f0f0f0f0f0f0f0f0f0f0",
        &[("state", text("DONE"))],
    );
    for (task, expect) in [
        ("task_f10e0e0e0e0e0e0e0e0e0e0e0e0e0e0", "open it again"),
        ("task_f10f0f0f0f0f0f0f0f0f0f0f0f0f0f0", "task is done"),
    ] {
        let shown = show(&h, BARE, task);
        check(BARE, task, &shown, expect);
    }
}
