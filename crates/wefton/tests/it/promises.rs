//! ACCEPTANCE: Task commitments

use crate::harness::{
    Prod,
    ext::run_wefton,
    review_loop::{AUTHOR, FRESH, PROJECT, text},
    time_fmt::iso_ms,
};
use wefton_foundation::{
    core_error::{JsonNumber, JsonValue},
    deadline,
};
use wefton_state_ports::{reminders, store::StorePort};

const BRIEF: &str = "goal: add text\nacceptance: grep text README.md\nconstraints: local\n";

fn now() -> i64 {
    deadline::unix_ms(std::time::SystemTime::now()).unwrap()
}

fn fixture() -> Prod {
    let host = Prod::new();
    host.seed_project(PROJECT);
    host
}

fn store(host: &Prod) -> &dyn StorePort {
    host.state_inputs().state.project_store(PROJECT).unwrap()
}

fn cli(host: &Prod, words: &[&str]) -> String {
    let args: Vec<_> = words
        .iter()
        .copied()
        .chain(["--project", PROJECT, "--actor", "human:promises"])
        .collect();
    let output = run_wefton(host.data_dir(), &args);
    assert!(output.status.success(), "{args:?}: {}", output.stderr_str());
    output.stdout_str()
}

fn json(host: &Prod, words: &[&str]) -> serde_json::Value {
    serde_json::from_str(&cli(host, words)).unwrap()
}

fn round(host: &Prod) {
    cli(host, &["runner", "run", "--once"]);
}

fn create(host: &Prod, request: &str, brief: &str, flags: &[&str]) -> String {
    let file = host.data_dir().join("due-brief.md");
    std::fs::write(&file, brief).unwrap();
    let mut argv = vec![
        "task",
        "create",
        "--brief-file",
        file.to_str().unwrap(),
        "--request-id",
        request,
        "--json",
    ];
    argv.extend_from_slice(flags);
    json(host, &argv)["taskId"].as_str().unwrap().to_owned()
}

fn show(host: &Prod, task: &str) -> serde_json::Value {
    json(host, &["task", "show", task, "--json"])
}

fn notices(host: &Prod, needle: &str) -> usize {
    cli(host, &["inbox"]).matches(needle).count()
}

#[test]
fn promises_cli_create_replay_refuses_changed_due_flag() {
    for (id, original, changed) in [
        ("none", None, Some("+4h")),
        ("relative", Some("+4h"), Some("+5h")),
        ("removed", Some("+4h"), None),
    ] {
        let host = fixture();
        let flags = original.map_or_else(Vec::new, |due| vec!["--due", due]);
        let task = create(&host, id, BRIEF, &flags);
        cli(&host, &["task", "set-due", &task, "+2d"]);
        let before = store(&host).get("tasks", &task).unwrap().unwrap();
        assert_eq!(
            create(&host, id, BRIEF, &flags),
            task,
            "original retry remains valid"
        );
        let file = host.data_dir().join("due-brief.md");
        let mut args = vec![
            "task",
            "create",
            "--brief-file",
            file.to_str().unwrap(),
            "--request-id",
            id,
            "--project",
            PROJECT,
            "--actor",
            "human:promises",
        ];
        if let Some(due) = changed {
            args.extend(["--due", due]);
        }
        let output = run_wefton(host.data_dir(), &args);
        assert!(
            !output.status.success(),
            "changed due date was accepted: {}",
            output.stdout_str()
        );
        assert_eq!(store(&host).get("tasks", &task).unwrap().unwrap(), before);
    }
}

#[test]
fn promises_task_deadline_cli_normalizes_and_replays() {
    let host = fixture();
    let offset = "2031-06-10T07:40:15+08:00";
    let utc = "2031-06-09T23:40:15Z";
    let expected = deadline::parse(utc, now()).unwrap();
    let task = create(&host, "flag", BRIEF, &["--due", offset]);
    let row = show(&host, &task);
    assert_eq!(row["dueAt"], expected);
    assert_eq!(row["dueLocal"], deadline::display(expected));
    let brief = format!("{BRIEF}due: +90m\n");
    let relative = create(&host, "brief", &brief, &[]);
    let record = store(&host).get("tasks", &relative).unwrap().unwrap();
    assert_eq!(
        reminders::number(&record.fields, "dueAt").unwrap()
            - reminders::number(&record.fields, "dueSince").unwrap(),
        90 * 60_000,
    );
    assert_eq!(create(&host, "brief", &brief, &[]), relative);
    assert_eq!(
        show(&host, &relative)["dueAt"],
        reminders::number(&record.fields, "dueAt").unwrap()
    );

    cli(&host, &["task", "set-due", &task, "+2d"]);
    let set = store(&host).get("tasks", &task).unwrap().unwrap();
    assert_eq!(
        reminders::number(&set.fields, "dueAt").unwrap()
            - reminders::number(&set.fields, "dueSince").unwrap(),
        2 * 86_400_000,
    );
    let before = set.version;
    let invalid = run_wefton(
        host.data_dir(),
        &[
            "task",
            "set-due",
            &task,
            "--due",
            "2031-02-30T10:00:00Z",
            "--project",
            PROJECT,
            "--actor",
            "human:promises",
        ],
    );
    assert!(!invalid.status.success(), "{}", invalid.stdout_str());
    assert_eq!(
        store(&host).get("tasks", &task).unwrap().unwrap().version,
        before
    );
}

#[test]
fn promises_add_list_done_and_overdue_uses_the_leader_queue() {
    let host = fixture();
    let task = create(&host, "link", BRIEF, &[]);
    let due = "2024-09-06T09:00:00Z";
    let args = [
        "promise",
        "add",
        "Send the notes",
        "--due",
        due,
        "--task",
        &task,
        "--request-id",
        "send-notes",
        "--json",
    ];
    let promise = json(&host, &args);
    assert_eq!(json(&host, &args), promise);
    let id = promise["id"].as_str().unwrap();
    let list = json(&host, &["promise", "list", "--json"]);
    assert_eq!(list, promise);
    assert_eq!(list["taskId"], task);
    assert_eq!(
        list["dueLocal"],
        deadline::display(deadline::parse(due, now()).unwrap())
    );
    round(&host);
    round(&host);
    assert_eq!(notices(&host, "Send the notes) was due"), 1);
    assert_eq!(notices(&host, "Send the notes) is due soon"), 0);
    assert!(cli(&host, &["runner", "status"]).contains(&format!("wefton promise done {id}")));
    assert_eq!(
        json(&host, &["promise", "done", id, "--json"])["done"],
        true
    );
    assert!(cli(&host, &["promise", "done", id]).contains("already done"));
    assert_eq!(
        json(&host, &["promise", "done", id, "--json"])["alreadyDone"],
        true
    );
    round(&host);
    assert_eq!(notices(&host, "Send the notes"), 0);
    let events = store(&host)
        .list("runner-escalation", &|row| row.id.contains(id))
        .unwrap();
    assert_eq!(events.len(), 1, "the runner never publishes a third notice");
}

#[test]
fn promises_runner_warns_then_reports_overdue_once_and_skips_closed_tasks() {
    let host = fixture();
    let task = create(&host, "running", BRIEF, &["--due", "+4h"]);
    let skipped = create(&host, "finished", BRIEF, &["--due", "2024-01-01T00:00:00Z"]);
    store(&host)
        .update("tasks", &skipped, None, &mut |row| {
            row.fields.insert("state".into(), text("DONE"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    round(&host);
    assert_eq!(notices(&host, &format!("Task {task} is due soon")), 0);
    assert_eq!(notices(&host, &format!("Task {skipped}")), 0);
    // Move the beginning of the allotted time back. The live clock is now
    // inside the last tenth, so this works without sleeping or racing a timer.
    store(&host)
        .update("tasks", &task, None, &mut |row| {
            let before = now() - 48 * 3_600_000;
            row.fields.insert(
                "dueSince".into(),
                JsonValue::Number(JsonNumber::from_i64(before)),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    round(&host);
    round(&host);
    assert_eq!(notices(&host, &format!("Task {task} is due soon")), 1);
    let was_due = "2024-01-02T00:00:00Z";
    cli(&host, &["task", "set-due", &task, "--due", was_due]);
    round(&host);
    round(&host);
    assert_eq!(notices(&host, &format!("Task {task} was due")), 1);
    assert_eq!(notices(&host, &format!("Task {task} is due soon")), 0);
    // Repeating the same UTC instant neither advances the notice nor rearms it.
    cli(
        &host,
        &[
            "task",
            "set-due",
            &task,
            "--due",
            "2024-01-02T08:00:00+08:00",
        ],
    );
    round(&host);
    let events = store(&host)
        .list("runner-escalation", &|row| row.id.contains(&task))
        .unwrap();
    assert_eq!(events.len(), 2);
}

#[test]
fn promises_runner_reports_handover_after_one_slot() {
    let host = fixture();
    host.seed_message_agents(PROJECT, AUTHOR, FRESH);
    let task = create(&host, "handover", BRIEF, &[]);
    cli(&host, &["task", "hand-over", &task, "--agent", AUTHOR]);
    cli(&host, &["task", "hand-over", &task, "--agent", FRESH]);
    let move_at = |at| {
        store(&host)
            .update("tasks", &task, None, &mut |row| {
                let Some(JsonValue::Array(history)) = row.fields.get_mut("handovers") else {
                    panic!("handover history")
                };
                let Some(JsonValue::Object(entry)) = history.last_mut() else {
                    panic!("latest handover")
                };
                entry.insert("at".into(), text(&iso_ms(at)));
                Ok(Some(row.clone()))
            })
            .unwrap();
    };
    // A move stamped ahead of this clock cannot have used its first slot.
    move_at(now() + 60_000);
    round(&host);
    let words = format!("Task {task} moved from {AUTHOR} to {FRESH}");
    assert_eq!(notices(&host, &words), 0);
    move_at(now() - 60_000);
    round(&host);
    round(&host);
    assert_eq!(notices(&host, &words), 1);
    let shown = show(&host, &task);
    assert_eq!(shown["assignee"], FRESH);
    assert_eq!(shown["state"], "ASSIGNED");
    assert!(shown["lastHandover"]["atLocal"].is_string());
    cli(&host, &["task", "hand-over", &task, "--agent", AUTHOR]);
    assert_eq!(notices(&host, &words), 0);
    move_at(now() - 60_000);
    round(&host);
    let words = format!("Task {task} moved from {FRESH} to {AUTHOR}");
    assert_eq!(notices(&host, &words), 1);
    cli(
        &host,
        &[
            "task",
            "close",
            &task,
            "--drop",
            "--reason",
            "no longer needed",
        ],
    );
    assert_eq!(notices(&host, &words), 0);
}

#[test]
fn promises_runner_retries_a_failed_inbox_commit_once() {
    let host = fixture();
    let task = create(&host, "retry", BRIEF, &["--due", "2024-01-01T00:00:00Z"]);
    let db = rusqlite::Connection::open(
        host.data_dir()
            .join("projects")
            .join(PROJECT)
            .join("wefton.db"),
    )
    .unwrap();
    db.execute_batch(
        "CREATE TRIGGER refuse_reminder BEFORE INSERT ON records
         WHEN NEW.collection='leader-inbox'
         BEGIN SELECT RAISE(ABORT,'test: inbox write failed'); END;",
    )
    .unwrap();
    let args = [
        "runner",
        "run",
        "--once",
        "--project",
        PROJECT,
        "--actor",
        "human:promises",
    ];
    let failed = run_wefton(host.data_dir(), &args);
    assert!(!failed.status.success(), "{}", failed.stdout_str());
    let row = store(&host).get("tasks", &task).unwrap().unwrap();
    assert!(!row.fields.contains_key("dueStage"));
    let matching = || {
        store(&host)
            .list("runner-escalation", &|row| row.id.contains(&task))
            .unwrap()
    };
    assert!(matching().is_empty());
    db.execute_batch("DROP TRIGGER refuse_reminder").unwrap();
    round(&host);
    round(&host);
    assert_eq!(matching().len(), 1);
    assert_eq!(notices(&host, &format!("Task {task} was due")), 1);
}

#[test]
fn promises_next_command_reads_the_rest_in_the_same_project() {
    use wefton_state_ports::store::InsertRecord;
    let host = fixture();
    let store = store(&host);
    for n in 0..65 {
        store
            .insert(
                reminders::PROMISES,
                &InsertRecord {
                    id: format!("promise_{n:032x}"),
                    fields: [
                        ("projectId".into(), text(PROJECT)),
                        ("text".into(), text(&format!("call {n}"))),
                        (
                            "dueAt".into(),
                            JsonValue::Number(JsonNumber::from_i64(now())),
                        ),
                        ("done".into(), JsonValue::Bool(false)),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    let page = cli(&host, &["promise", "list", "--json"]);
    let end: serde_json::Value = serde_json::from_str(page.lines().last().unwrap()).unwrap();
    let next = end["next"].as_str().unwrap();
    let args = shlex::split(next).unwrap();
    assert_eq!(args[0], "wefton");
    let mut command = crate::harness::ext::wefton_command();
    command.args(&args[1..]);
    let result =
        crate::harness::ext::run_command_timeout(&mut command, std::time::Duration::from_secs(20))
            .unwrap();
    assert!(
        result.status.success(),
        "{next}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let last: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(last["text"], "call 64");
    assert!(last.get("next").is_none());
}
