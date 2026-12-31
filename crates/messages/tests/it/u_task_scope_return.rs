//! A worker's reply registers its report through the lifecycle service:
//! the brief-scope note is stored with it, and a leader return carries the
//! owner epoch for the worker's next report. The return and its message
//! commit in one step, or neither does.

use crate::task_lifecycle_fakes::*;
use std::collections::BTreeMap;
#[cfg(not(windows))]
use std::sync::Arc;
use wefton_contracts::proto_vocab::TaskState;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_messages::task_lifecycle::{
    WorkerReply, classify_worker_reply, leader_return_task, read_note, report_task_at_epoch,
};
#[cfg(not(windows))]
use wefton_state_ports::store::InsertRecord;
use wefton_state_ports::store::StatePorts;

#[cfg(not(windows))]
const BASE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TIP: &str = "54be7531fe51e21bbdd15d2bcb9a40d88044a8e1";

fn set_fields(fx: &Fx, id: &str, fields: &[(&str, JsonValue)]) {
    fx.state
        .store()
        .update("tasks", id, None, &mut |record| {
            for (key, value) in fields {
                record.fields.insert((*key).to_string(), value.clone());
            }
            Ok(Some(record.clone()))
        })
        .unwrap();
}

fn task_row(fx: &Fx, id: &str) -> wefton_state_ports::store::StoredRecord {
    fx.state
        .store()
        .get("tasks", id)
        .unwrap()
        .unwrap_or_else(|| panic!("task {id} exists"))
}

fn return_messages(fx: &Fx) -> Vec<wefton_state_ports::store::StoredRecord> {
    fx.state
        .store()
        .list("messages", &|row| {
            matches!(row.fields.get("body"), Some(JsonValue::Object(body)) if matches!(body.get("kind"), Some(JsonValue::String(kind)) if kind == "leader_return"))
        })
        .unwrap()
}

fn state_of(fx: &Fx, id: &str) -> String {
    match task_row(fx, id).fields.get("state") {
        Some(JsonValue::String(state)) => state.clone(),
        other => panic!("task {id} has no state: {other:?}"),
    }
}

#[cfg(not(windows))]
fn seed_seat(fx: &Fx) {
    fx.state
        .store()
        .insert(
            "agents",
            &InsertRecord {
                id: WORKER_ID.to_string(),
                fields: BTreeMap::from([
                    (
                        "projectId".to_string(),
                        JsonValue::String(PROJECT.to_string()),
                    ),
                    (
                        "role".to_string(),
                        JsonValue::String("researcher".to_string()),
                    ),
                    (
                        "worktree".to_string(),
                        JsonValue::String("/work/seat".to_string()),
                    ),
                    ("base".to_string(), JsonValue::String(BASE.to_string())),
                ]),
            },
        )
        .unwrap();
}

#[cfg(not(windows))]
struct ScopeGit {
    head: String,
    names: Vec<String>,
}

#[cfg(not(windows))]
impl wefton_execution_ports::process::GitRunPort for ScopeGit {
    fn run_git(
        &self,
        _cwd: &std::path::Path,
        args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        _input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<
        wefton_execution_ports::process::GitRunOutput,
        wefton_foundation::core_error::WeftonError,
    > {
        let stdout = if args.iter().any(|arg| arg == "diff") {
            self.names.join("\0").into_bytes()
        } else {
            self.head.clone().into_bytes()
        };
        Ok(wefton_execution_ports::process::GitRunOutput {
            exit_code: 0,
            stdout,
            stderr: Vec::new(),
        })
    }
}

#[cfg(not(windows))]
fn fx_with_git(git: Arc<ScopeGit>) -> Fx {
    let mut scoped = fx();
    let tasks = std::mem::replace(&mut scoped.tasks, fx().tasks);
    scoped.tasks = tasks.with_git(git);
    scoped
}

fn brief(entries: &str) -> String {
    format!("Change only the listed paths\nentries: {entries}")
}

/// A worker's reply, not the CLI report, stores the scope note: the reply
/// passes the lifecycle service, which compares the reported commit with
/// the brief and names the outside file in the leader's line, the review
/// sentence and the stored JSON.
#[test]
#[cfg(not(windows))]
fn worker_reply_report_stores_brief_scope_note() {
    let git = Arc::new(ScopeGit {
        head: TIP.to_string(),
        names: vec![
            "crates/mods/worker.rs".to_string(),
            "scripts/release.sh".to_string(),
        ],
    });
    let fx = fx_with_git(git);
    seed_seat(&fx);
    let id = "task_scope00000000000000000000000001";
    raw_task(&fx, id, "ASSIGNED", Some(WORKER_ID), &[]);
    set_fields(
        &fx,
        id,
        &[
            ("description", JsonValue::String(brief("crates/mods"))),
            ("assignedBase", JsonValue::String(BASE.to_string())),
        ],
    );
    let reply = format!("did the change\nTASK_REPORT {id}: COMPLETE done tip={TIP}\nChecks: ok");
    assert!(matches!(
        classify_worker_reply(
            &reply,
            id,
            None,
            wefton_messages::task_lifecycle::ReportScope::strict(),
        ),
        WorkerReply::Complete { .. }
    ));
    let reported = report_task_at_epoch(&fx.tasks, id, &report_req(WORKER, &reply), 0).unwrap();
    assert_eq!(reported.state, TaskState::Reported);
    let row = task_row(&fx, id);
    let note = read_note(&row).expect("the report stores the scope line");
    assert!(note.contains("brief scope:"), "{note}");
    assert!(note.contains("1 outside the brief"), "{note}");
    assert!(note.contains("scripts/release.sh"), "{note}");
    assert!(
        note.contains(&format!(
            "git diff --name-only --no-renames {BASE} {TIP} --"
        )),
        "{note}"
    );
    let scope = match row.fields.get("briefScope") {
        Some(JsonValue::Object(scope)) => scope.clone(),
        other => panic!("the report stores the scope object: {other:?}"),
    };
    assert_eq!(
        scope.get("outside"),
        Some(&JsonValue::Array(vec![JsonValue::String(
            "scripts/release.sh".to_string()
        )])),
        "JSON has every outside file"
    );
    match scope.get("reviewNote") {
        Some(JsonValue::String(review)) => assert!(
            review.contains("outside the brief: scripts/release.sh; judge whether each is needed, else it is a finding"),
            "{review}"
        ),
        other => panic!("the review sentence is stored: {other:?}"),
    }
}

/// The note counts every changed name: one hundred in-scope files never hide
/// the outside ones, and a long list shows ten, counts the rest and names
/// the command that prints them all.
#[test]
#[cfg(not(windows))]
fn worker_reply_scope_note_uses_the_whole_changed_list() {
    let mut names: Vec<String> = (0..100)
        .map(|n| format!("crates/mods/file{n:03}.rs"))
        .collect();
    names.extend((1..=11).map(|n| format!("elsewhere-{n:02}.sh")));
    let git = Arc::new(ScopeGit {
        head: TIP.to_string(),
        names,
    });
    let fx = fx_with_git(git);
    seed_seat(&fx);
    let id = "task_scope00000000000000000000000002";
    raw_task(&fx, id, "ASSIGNED", Some(WORKER_ID), &[]);
    set_fields(
        &fx,
        id,
        &[
            ("description", JsonValue::String(brief("crates/mods"))),
            ("assignedBase", JsonValue::String(BASE.to_string())),
        ],
    );
    let reply = format!("TASK_REPORT {id}: COMPLETE done tip={TIP}");
    report_task_at_epoch(&fx.tasks, id, &report_req(WORKER, &reply), 0).unwrap();
    let row = task_row(&fx, id);
    let note = read_note(&row).expect("the report stores the scope line");
    assert!(note.contains("111 files changed"), "{note}");
    assert!(note.contains("11 outside the brief"), "{note}");
    assert!(note.contains("elsewhere-10.sh"), "{note}");
    assert!(!note.contains("elsewhere-11.sh"), "{note}");
    assert!(note.contains("and 1 more"), "{note}");
    assert!(
        note.contains(&format!(
            "git diff --name-only --no-renames {BASE} {TIP} --"
        )),
        "{note}"
    );
    match row.fields.get("briefScope") {
        Some(JsonValue::Object(scope)) => match scope.get("outside") {
            Some(JsonValue::Array(outside)) => {
                assert_eq!(outside.len(), 11);
                assert!(
                    outside.contains(&JsonValue::String("elsewhere-11.sh".to_string())),
                    "JSON has every outside file: {outside:?}"
                );
            }
            other => panic!("JSON has every outside file: {other:?}"),
        },
        other => panic!("the report stores the scope object: {other:?}"),
    }
}

/// A new report never keeps a stale note: when the comparison is unavailable,
/// the leader and reviewer are told that they must check the scope.
#[test]
fn new_report_clears_the_scope_note_it_cannot_compare() {
    let fx = fx();
    let id = "task_scope00000000000000000000000003";
    raw_task(&fx, id, "ASSIGNED", Some(WORKER_ID), &[]);
    set_fields(
        &fx,
        id,
        &[
            (
                "briefScope",
                JsonValue::Object(BTreeMap::from([(
                    "note".to_string(),
                    JsonValue::String("brief scope: stale".to_string()),
                )])),
            ),
            ("description", JsonValue::String(brief("crates/mods"))),
        ],
    );
    assert!(read_note(&task_row(&fx, id)).is_some());
    // No seat record and no live tip: the report registers, the scope does
    // not compare.
    let reply = format!("TASK_REPORT {id}: COMPLETE done tip={TIP}");
    report_task_at_epoch(&fx.tasks, id, &report_req(WORKER, &reply), 0).unwrap();
    let row = task_row(&fx, id);
    let note = read_note(&row).expect("an unavailable comparison is visible");
    assert!(
        note.contains("not checked") && note.contains("未檢查"),
        "{note}"
    );
    assert!(!note.contains("stale"));
    let Some(JsonValue::Object(scope)) = row.fields.get("briefScope") else {
        panic!("the reviewer also needs the warning");
    };
    assert!(
        matches!(scope.get("reviewNote"), Some(JsonValue::String(text)) if text.contains("not checked") && text.contains("未檢查"))
    );
}

/// The return carries the task's present owner epoch exactly as an
/// assignment does: returned at epoch 1, the worker answers with a COMPLETE
/// line and the report is registered.
#[test]
fn leader_return_carries_owner_epoch_for_the_worker_rereport() {
    let fx = fx();
    let id = "task_return0000000000000000000000001";
    raw_task(&fx, id, "REPORTED", Some(WORKER_ID), &[]);
    set_fields(
        &fx,
        id,
        &[
            ("ownerEpoch", JsonValue::Number(JsonNumber::Unsigned(1))),
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
        ],
    );
    let returned = leader_return_task(&fx.tasks, id, LEAD, "needs a test").unwrap();
    assert_eq!(returned.state, TaskState::InProgress);
    let messages = return_messages(&fx);
    assert_eq!(messages.len(), 1, "one return message: {messages:?}");
    assert_eq!(
        messages[0].fields.get("ownerEpoch"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
        "the return carries the present epoch"
    );
    assert_eq!(
        messages[0].fields.get("to"),
        Some(&JsonValue::String(WORKER_ID.to_string()))
    );
    let reply = format!("reworked\nTASK_REPORT {id}: COMPLETE done tip={TIP}\nChecks: ok");
    assert!(matches!(
        classify_worker_reply(
            &reply,
            id,
            None,
            wefton_messages::task_lifecycle::ReportScope::strict(),
        ),
        WorkerReply::Complete { .. }
    ));
    let rereported = report_task_at_epoch(&fx.tasks, id, &report_req(WORKER, &reply), 1).unwrap();
    assert_eq!(rereported.state, TaskState::Reported);
}

/// A retired worker keeps the task REPORTED: the return is one step, so no
/// state change and no message commit, and one sentence says why.
#[test]
fn leader_return_to_retired_worker_leaves_task_reported() {
    let fx = fx();
    fx.agents.retire_member(PROJECT, WORKER_ID);
    let id = "task_return0000000000000000000000002";
    raw_task(&fx, id, "REPORTED", Some(WORKER_ID), &[]);
    let error = leader_return_task(&fx.tasks, id, LEAD, "needs a test").unwrap_err();
    assert!(error.message.contains("retired"), "{}", error.message);
    assert!(
        error.message.contains("stays REPORTED"),
        "{}",
        error.message
    );
    assert_eq!(state_of(&fx, id), "REPORTED");
    assert!(return_messages(&fx).is_empty());
}

/// A person returning without an active leader is allowed: the sender is
/// that person, and the task still moves back to the worker.
#[test]
fn human_return_without_leader_sends_as_that_person() {
    let fx = fx_custom(None, &[WORKER_ID]);
    let id = "task_return0000000000000000000000003";
    raw_task(&fx, id, "REPORTED", Some(WORKER_ID), &[]);
    let returned = leader_return_task(&fx.tasks, id, HUMAN, "once more").unwrap();
    assert_eq!(returned.state, TaskState::InProgress);
    let messages = return_messages(&fx);
    assert_eq!(messages.len(), 1, "one return message: {messages:?}");
    assert_eq!(
        messages[0].fields.get("from"),
        Some(&JsonValue::String(HUMAN.to_string()))
    );
}
