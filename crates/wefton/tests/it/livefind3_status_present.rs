//! LIVEFIND3 point 4: `runner status` shows the present - an old
//! ended-turn line never stands beside a running turn, idle minutes
//! follow the working turn, and a running turn names since when THIS
//! turn works plus whether it is over its tier's time. Nothing is told:
//! there is no watch outside the read, so no notice goes out.
#![cfg(all(target_os = "linux", feature = "test-runtime"))]
use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

const PROJECT: &str = "project_00000000000000000000000000000002";
const LEADER: &str = "agent_0000000000000000000000000000001a";
const WORKER: &str = "agent_0000000000000000000000000000001b";
const OTHER: &str = "agent_0000000000000000000000000000001c";

fn options(path: std::path::PathBuf) -> FileStoreOptions {
    FileStoreOptions {
        dir: path,
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    }
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn unsigned(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn project_store(dir: &tempfile::TempDir) -> impl StorePort + use<> {
    let path = dir.path().join("projects").join(PROJECT);
    std::fs::create_dir_all(&path).unwrap();
    open_file_store(options(path))
}

fn iso(instant: SystemTime) -> String {
    wefton_usage_rules::present::quota_utc_timestamp(instant)
}

fn ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn fixture(dir: &tempfile::TempDir) {
    open_file_store(options(dir.path().into()))
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    let store = project_store(dir);
    for (id, role) in [(LEADER, "leader"), (WORKER, "worker"), (OTHER, "worker")] {
        store
            .insert(
                "agents",
                &InsertRecord {
                    id: id.into(),
                    fields: [
                        ("projectId".into(), text(PROJECT)),
                        ("role".into(), text(role)),
                        ("runtimePluginId".into(), text("runtime")),
                        ("status".into(), text("IDLE")),
                        ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
}

fn insert_task(
    store: &impl StorePort,
    id: &str,
    assignee: &str,
    updated_ago: Duration,
    assigned_ago: Duration,
    tier: &str,
) {
    let now = SystemTime::now();
    let mut fields: BTreeMap<String, JsonValue> = [
        ("projectId".into(), text(PROJECT)),
        ("state".into(), text("ASSIGNED")),
        ("assignee".into(), text(assignee)),
        ("updatedAt".into(), text(&iso(now - updated_ago))),
        ("assignedAt".into(), text(&iso(now - assigned_ago))),
    ]
    .into();
    if !tier.is_empty() {
        fields.insert("tier".into(), text(tier));
    }
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .unwrap();
}

/// A live running turn for `task` on `agent`: a real child of this
/// test, so the runner's own liveness check agrees it runs.
fn insert_live_turn(
    store: &impl StorePort,
    agent: &str,
    task: &str,
    message: &str,
    run: &str,
    child: &mut std::process::Child,
) {
    use wefton_execution_ports::runner_host::RunnerHostPort;
    store
        .insert(
            "messages",
            &InsertRecord {
                id: message.into(),
                fields: [
                    ("project_id".into(), text(PROJECT)),
                    ("task_id".into(), text(task)),
                    ("from".into(), text(LEADER)),
                    ("to".into(), text(agent)),
                    ("type".into(), text("TASK_ASSIGN")),
                    ("delivery_state".into(), text("INJECTED")),
                    ("seq".into(), unsigned(1)),
                ]
                .into(),
            },
        )
        .unwrap();
    let pid = child.id();
    let host = wefton_process::native_runner_host(None).unwrap();
    let start: SystemTime = host
        .process_start_identity(pid, Duration::from_secs(2))
        .unwrap()
        .unwrap();
    let started_ms = start.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
    store
        .insert(
            "runner-running",
            &InsertRecord {
                id: format!("{PROJECT}:{agent}"),
                fields: [
                    ("project_id".into(), text(PROJECT)),
                    ("agent_id".into(), text(agent)),
                    ("message_id".into(), text(message)),
                    ("run_id".into(), text(run)),
                    ("pid".into(), unsigned(u64::from(pid))),
                    ("process_started_at".into(), unsigned(started_ms)),
                    ("started_at".into(), unsigned(ms_now())),
                    ("last_activity_at".into(), unsigned(ms_now())),
                    ("runtime".into(), text("runtime")),
                ]
                .into(),
            },
        )
        .unwrap();
}

fn insert_continuation(store: &impl StorePort, task: &str, agent: &str, reason: &str) {
    store
        .insert(
            "turn-continuations",
            &InsertRecord {
                id: format!("{task}:{agent}:0:0"),
                fields: [
                    ("projectId".into(), text(PROJECT)),
                    ("taskId".into(), text(task)),
                    ("agentId".into(), text(agent)),
                    ("epoch".into(), unsigned(0)),
                    ("revision".into(), unsigned(0)),
                    ("count".into(), unsigned(3)),
                    ("reason".into(), text(reason)),
                ]
                .into(),
            },
        )
        .unwrap();
}

fn run_status(dir: &tempfile::TempDir, extra: &[&str]) -> std::process::Output {
    let mut command = crate::harness::ext::wefton_command();
    command.args([
        "runner",
        "status",
        "--project",
        PROJECT,
        "--actor",
        "human:test",
    ]);
    command.args(extra);
    command.arg("--data-dir");
    command.arg(dir.path().to_str().unwrap());
    command.output().unwrap()
}

fn status_json(dir: &tempfile::TempDir) -> serde_json::Value {
    let output = run_status(dir, &["--json"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "runner status failed: {stderr}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(&stdout).expect("status JSON")
}

/// An agent that runs again shows its run, not its old ends; an idle
/// agent's old end still shows (and stays in the history).
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_status_hides_old_ends_behind_a_running_turn() {
    let dir = tempfile::tempdir().unwrap();
    fixture(&dir);
    let store = project_store(&dir);
    insert_task(
        &store,
        "task-old",
        WORKER,
        Duration::from_secs(600),
        Duration::from_secs(60),
        "T1",
    );
    insert_task(
        &store,
        "task-quiet",
        OTHER,
        Duration::from_secs(60),
        Duration::from_secs(60),
        "T1",
    );
    insert_continuation(&store, "task-old", WORKER, "timeout_idle");
    insert_continuation(&store, "task-quiet", OTHER, "timeout_idle");
    let mut child = std::process::Command::new("sleep")
        .arg("120")
        .spawn()
        .unwrap();
    insert_live_turn(&store, WORKER, "task-old", "msg-old", "run-old", &mut child);

    let status = status_json(&dir);
    let running: Vec<&str> = status["running"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["agent_id"].as_str().unwrap())
        .collect();
    assert!(running.contains(&WORKER), "worker runs: {status}");
    let ended = status["endedTurns"].as_array().unwrap();
    assert!(
        ended
            .iter()
            .all(|line| !line.as_str().unwrap().contains(WORKER)),
        "no old end beside the running turn: {ended:?}"
    );
    assert!(
        ended
            .iter()
            .any(|line| line.as_str().unwrap().contains(OTHER)),
        "the idle agent's old end still shows: {ended:?}"
    );
    child.kill().unwrap();
    let _ = child.wait();
}

#[test]
fn real_iso_status_keeps_other_tasks_unresolved_end_visible() {
    let dir = tempfile::tempdir().unwrap();
    fixture(&dir);
    let store = project_store(&dir);
    for task in ["task-unresolved", "task-current"] {
        insert_task(
            &store,
            task,
            WORKER,
            Duration::from_secs(60),
            Duration::from_secs(60),
            "T1",
        );
    }
    insert_continuation(&store, "task-unresolved", WORKER, "timeout_idle");
    let mut child = std::process::Command::new("sleep")
        .arg("120")
        .spawn()
        .unwrap();
    insert_live_turn(
        &store,
        WORKER,
        "task-current",
        "msg-current",
        "run-current",
        &mut child,
    );
    let status = status_json(&dir);
    child.kill().unwrap();
    let _ = child.wait();
    assert!(
        status["endedTurns"]
            .as_array()
            .unwrap()
            .iter()
            .any(|line| line.as_str().unwrap().contains("task-unresolved")),
        "unresolved failure hidden: {status}"
    );
}

/// Idle minutes follow the working turn, not the untouched task row.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_status_idle_follows_the_working_turn() {
    let dir = tempfile::tempdir().unwrap();
    fixture(&dir);
    let store = project_store(&dir);
    // Untouched for 100 minutes, but worked right now.
    insert_task(
        &store,
        "task-old",
        WORKER,
        Duration::from_secs(6_000),
        Duration::from_secs(6_000),
        "T3",
    );
    let mut child = std::process::Command::new("sleep")
        .arg("120")
        .spawn()
        .unwrap();
    insert_live_turn(&store, WORKER, "task-old", "msg-old", "run-old", &mut child);

    let status = status_json(&dir);
    let idle = status["tasks"]["oldest_open_task_idle_minutes"]
        .as_u64()
        .unwrap();
    assert!(idle <= 5, "idle follows the turn, not the row: {idle}");
    child.kill().unwrap();
    let _ = child.wait();
}

/// The tier clock runs from the turn's own start: a task assigned an
/// hour ago whose turn started now is not overdue, while a turn that
/// worked an hour is. Nothing is told and nothing is queued: the read
/// only names what it sees.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_status_overdue_counts_the_turn_not_the_assignment() {
    let dir = tempfile::tempdir().unwrap();
    fixture(&dir);
    let store = project_store(&dir);
    // T1 allows 45 minutes. Both assigned 60 ago; only one's turn is old.
    for task in ["task-fresh-turn", "task-old-turn"] {
        insert_task(
            &store,
            task,
            WORKER,
            Duration::from_secs(3_600),
            Duration::from_secs(3_600),
            "T1",
        );
    }
    let mut fresh = std::process::Command::new("sleep")
        .arg("120")
        .spawn()
        .unwrap();
    insert_live_turn(
        &store,
        WORKER,
        "task-fresh-turn",
        "msg-fresh",
        "run-fresh",
        &mut fresh,
    );
    // The old turn runs on the other seat: one live turn per seat.
    store
        .update("tasks", "task-old-turn", None, &mut |row| {
            row.fields.insert("assignee".into(), text(OTHER));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let mut old = std::process::Command::new("sleep")
        .arg("120")
        .spawn()
        .unwrap();
    insert_live_turn(
        &store,
        OTHER,
        "task-old-turn",
        "msg-old",
        "run-old",
        &mut old,
    );
    // Its turn started 60 minutes ago; the process itself is new.
    let started_ago = ms_now() - 3_600_000;
    store
        .update(
            "runner-running",
            &format!("{PROJECT}:{OTHER}"),
            None,
            &mut |row| {
                row.fields
                    .insert("started_at".into(), unsigned(started_ago));
                Ok(Some(row.clone()))
            },
        )
        .unwrap();

    let status = status_json(&dir);
    let overdue = status["tierOverdue"].as_array().unwrap();
    assert_eq!(overdue.len(), 1, "{status}");
    assert_eq!(overdue[0]["taskId"], "task-old-turn");
    assert_eq!(overdue[0]["tier"], "T1");
    assert_eq!(overdue[0]["limitMinutes"], 45);
    let elapsed = overdue[0]["elapsedMinutes"].as_u64().unwrap();
    assert!(
        (59..=61).contains(&elapsed),
        "elapsed counts the turn: {elapsed}"
    );
    let output = run_status(&dir, &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("turn working since"),
        "the turn's own start shows: {stdout}"
    );
    assert!(
        stdout.contains("overdue: task-old-turn (T1"),
        "the old turn is over it: {stdout}"
    );
    assert!(
        stdout.contains("over the 45 min limit"),
        "past the tier's time: {stdout}"
    );
    assert!(stdout.contains("nothing is ended by it"), "{stdout}");
    assert!(
        !stdout.contains("task-fresh-turn (T1"),
        "the fresh turn is not overdue: {stdout}"
    );
    assert!(
        !stdout.to_lowercase().contains("told") && !stdout.contains("通知"),
        "no word that somebody was told: {stdout}"
    );

    // No notice went out, here or in the inbox.
    let store = project_store(&dir);
    let escalation = store
        .get(
            "runner-escalation",
            &format!("{PROJECT}:tier-overdue:task-old-turn"),
        )
        .unwrap();
    assert!(escalation.is_none(), "no notice row: {escalation:?}");
    let (pending, _) = wefton_state_ports::leader_inbox::peek(&store, PROJECT);
    assert!(
        pending
            .iter()
            .all(|notice| !notice.id.starts_with("tier-overdue:")),
        "no tier notice in the inbox: {pending:?}"
    );
    // Both tasks still stand open.
    for task in ["task-fresh-turn", "task-old-turn"] {
        let row = store.get("tasks", task).unwrap().unwrap();
        assert_eq!(row.fields.get("state"), Some(&text("ASSIGNED")));
    }
    fresh.kill().unwrap();
    let _ = fresh.wait();
    old.kill().unwrap();
    let _ = old.wait();
}
