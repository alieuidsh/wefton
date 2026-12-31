#![cfg(feature = "test-runtime")]

use crate::harness::review_loop::*;
use std::path::{Path, PathBuf};
use std::process::Output;

use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::StorePort;
use wefton_storage::st_store::FileStore;

#[path = "support/git_repo.rs"]
mod git_repo;

fn run_with_env(root: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    command.args(args).arg("--data-dir").arg(root);
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().unwrap()
}

fn setup_dir() -> (TempRoot, PathBuf) {
    let root = TempRoot(tempfile::tempdir().unwrap());
    let dir = root.path().join("loop fix 審查 資料");
    std::fs::create_dir_all(&dir).unwrap();
    println!("data dir: {}", dir.display());
    let worktree = dir.join("worker");
    std::fs::create_dir(&worktree).unwrap();
    std::fs::write(worktree.join(SOURCE), "initial").unwrap();
    git_repo::git(
        &worktree,
        &["init", "-b", &git_repo::worker_branch(PROJECT, "worker")],
    );
    git_repo::init_git_repo_with_commit(&worktree);
    (root, dir)
}

fn put_agent(
    store: &FileStore,
    worktree: &str,
    id: &str,
    role: &str,
    model: &str,
    effort: &str,
    vendor: Option<&str>,
) {
    put(
        store,
        "agents",
        id,
        [
            ("projectId", text(PROJECT)),
            ("role", text(role)),
            ("name", text(role)),
            ("status", text("IDLE")),
            ("runtimePluginId", text("openai.codex")),
            ("modelId", text(model)),
            ("effort", text(effort)),
            ("createdAt", text("2025-01-01T00:00:00.000Z")),
            (
                "modelSelection",
                JsonValue::Object(
                    [
                        ("model".into(), text("explicit")),
                        ("effort".into(), text("explicit")),
                    ]
                    .into(),
                ),
            ),
            ("worktree", text(worktree)),
        ],
    );
    if let Some(vendor) = vendor {
        store
            .update("agents", id, None, &mut |row| {
                row.fields.insert("vendor".into(), text(vendor));
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
}

fn seed_agents(store: &FileStore, worktree: &str, with_fresh: bool) {
    let mut agents: Vec<(&str, &str, &str, &str, Option<&str>)> = vec![
        (AUTHOR, "worker", "gpt-5.6-terra", "high", None),
        (REVIEWER, "reviewer", "gpt-5.6-sol", "high", None),
        (LEADER, "leader", "gpt-5.6-terra", "high", None),
    ];
    if with_fresh {
        agents.push((FRESH, "reviewer", "claude-opus-4-6", "high", None));
    }
    for (id, role, model, effort, vendor) in agents {
        put_agent(store, worktree, id, role, model, effort, vendor);
    }
}

fn seed_project(dir: &Path, max_rounds: Option<u32>, with_fresh: bool, tasks: &[&str]) {
    seed_project_with(dir, max_rounds, tasks, &[], with_fresh);
}

fn seed_project_with(
    dir: &Path,
    max_rounds: Option<u32>,
    tasks: &[&str],
    extra: &[(&str, &str, &str, &str, Option<&str>)],
    with_fresh: bool,
) {
    let worktree = dir.join("worker");
    put(
        &bind(dir),
        "projects",
        PROJECT,
        [("repo", text(worktree.to_str().unwrap()))],
    );
    let catalog = ["gpt-5.6-terra", "gpt-5.6-sol", "claude-opus-4-6"].map(|model| {
        JsonValue::Object(
            [
                ("model".into(), text(model)),
                ("cli".into(), text("openai.codex")),
                ("cliId".into(), text(model)),
                (
                    "efforts".into(),
                    JsonValue::Array([text("low"), text("high")].into()),
                ),
            ]
            .into(),
        )
    });
    put(
        &bind(dir),
        "model-policy",
        "policy",
        [("catalog", JsonValue::Array(catalog.into()))],
    );
    bind(dir)
        .update("projects", PROJECT, None, &mut |record| {
            // Every seat here is of one vendor, and these tests are about
            // recovery with the requested reviewer: the project allows it.
            let mut review: std::collections::BTreeMap<String, JsonValue> =
                [("diversity".to_string(), text("off"))].into();
            if let Some(max) = max_rounds {
                review.insert("max_rework_rounds".into(), number(u64::from(max)));
            }
            record.fields.insert(
                "policy".into(),
                JsonValue::Object([("review".into(), JsonValue::Object(review))].into()),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();
    let store = bind(&dir.join("projects").join(PROJECT));
    seed_agents(&store, worktree.to_str().unwrap(), with_fresh);
    for (id, role, model, effort, vendor) in extra {
        put_agent(
            &store,
            worktree.to_str().unwrap(),
            id,
            role,
            model,
            effort,
            *vendor,
        );
    }
    for task in tasks {
        put(
            &store,
            "tasks",
            task,
            [
                ("projectId", text(PROJECT)),
                ("assignee", text(AUTHOR)),
                ("state", text("REPORTED")),
                ("description", text("repair the file")),
                ("summary", text("original report")),
                ("reportRevision", number(1)),
                ("mod", wefton_mods::core::builtin_selection().to_json()),
            ],
        );
        seed_runner_evidence(&store, task, 1, 2);
    }
}

fn failpoint_record(dir: &Path, task: &str, reviewer: &str, request: &str) -> Output {
    let signer = format!("agent:{reviewer}");
    run_with_env(
        dir,
        &[
            "review",
            "record",
            task,
            "--project",
            PROJECT,
            "--actor",
            signer.as_str(),
            "--reviewer",
            reviewer,
            "--verdict",
            "FAIL",
            "--request",
            request,
        ],
        &[("WEFTON_TEST_LOOP_SYNC_FAIL", "after_verdict")],
    )
}

fn task_rework_round(dir: &Path, task: &str) -> u64 {
    match project_store(dir)
        .get("tasks", task)
        .unwrap()
        .unwrap()
        .fields
        .get("reworkRound")
    {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
        other => panic!("task reworkRound must be a number, got {other:?}"),
    }
}

fn task_review_id(dir: &Path, task: &str, reviewer: &str) -> String {
    match project_store(dir)
        .get("tasks", task)
        .unwrap()
        .unwrap()
        .fields
        .get("reviews")
    {
        Some(JsonValue::Array(reviews)) => reviews
            .iter()
            .filter_map(|entry| match entry {
                JsonValue::Object(entry) => match (entry.get("id"), entry.get("reviewerAgentId")) {
                    (Some(JsonValue::String(id)), Some(JsonValue::String(agent)))
                        if agent == reviewer =>
                    {
                        Some(id.clone())
                    }
                    _ => None,
                },
                _ => None,
            })
            .next()
            .unwrap_or_else(|| panic!("task {task} must carry a review by {reviewer}")),
        other => panic!("task reviews must be an array, got {other:?}"),
    }
}

/// The store before and after: a failed or killed record may leave no trace.
fn trace(dir: &Path) -> Vec<Vec<wefton_state_ports::store::StoredRecord>> {
    let store = project_store(dir);
    [
        "tasks",
        "messages",
        "review-records",
        "quality-events",
        "review_fix_loops",
        "agents",
    ]
    .map(|name| store.list(name, &|_| true).unwrap())
    .into()
}

#[test]
fn a_failed_loop_step_records_nothing_and_the_same_verdict_is_taken_later() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), false, &[TASK]);
    let assigned = assign(&dir, TASK, REVIEWER);
    let request = assigned["review_request"]["message_id"].as_str().unwrap();
    let before = trace(&dir);

    let failed = failpoint_record(&dir, TASK, REVIEWER, request);
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("loop_sync_failpoint"));
    assert_eq!(trace(&dir), before, "all of a verdict or nothing of it");

    record_ok(&dir, TASK, REVIEWER, "FAIL", request);
    let settled = loop_record(&dir, TASK);
    assert_eq!(task_rework_round(&dir, TASK), 1);
    assert_eq!(loop_u32(&settled, "charged"), 1);
    assert!(settled.fields.contains_key("verdict_due_ms"));
    assert_eq!(messages_with_kind(&dir, "rework_request").len(), 1);
    let after = trace(&dir);
    record_ok(&dir, TASK, REVIEWER, "FAIL", request);
    assert_eq!(trace(&dir), after, "a second record writes nothing");
}

/// The loop row in the shape an earlier version left when it stopped between
/// the recorded verdict and its loop: the row of before the verdict, with the
/// marker and its leftover. `entry` is the later stop: the verdict's own entry
/// is in, its dispatch is not charged.
fn half_recorded(dir: &Path, verdict: &str, entry: bool) -> String {
    let assigned = assign(dir, TASK, REVIEWER);
    let request = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    record_ok(dir, TASK, REVIEWER, verdict, &request);
    let review_id = task_review_id(dir, TASK, REVIEWER);
    let done = loop_record(dir, TASK);
    let fail = verdict == "FAIL";
    let leftover = [
        ("kind", text(if fail { "fail" } else { "pass" })),
        ("reviewId", text(&review_id)),
        ("cycle", number(u64::from(fail))),
        ("seat", text(AUTHOR)),
        ("ownerEpoch", number(0)),
        ("round", number(u64::from(fail))),
        ("base", number(0)),
    ];
    let empty = || JsonValue::Object(Default::default());
    project_store(dir)
        .update("review_fix_loops", TASK, None, &mut |row| {
            row.fields.insert("syncPending".into(), text(&review_id));
            row.fields.insert(
                "pendingLeftover".into(),
                JsonValue::Object(
                    leftover
                        .iter()
                        .map(|(key, value)| ((*key).to_string(), value.clone()))
                        .collect(),
                ),
            );
            row.fields.insert("status".into(), text("open"));
            row.fields.insert("charged".into(), number(0));
            row.fields.insert("dispatches".into(), empty());
            if entry {
                assert_eq!(row.fields.get("verdicts"), done.fields.get("verdicts"));
                row.fields.insert("next_round".into(), number(1));
            } else {
                row.fields.insert("verdicts".into(), empty());
                row.fields.insert("next_round".into(), JsonValue::Null);
            }
            for key in ["verdict_due_ms", "verdict_round", "repair_due_ms"] {
                row.fields.remove(key);
            }
            Ok(Some(row.clone()))
        })
        .unwrap();
    request
}

fn assert_no_leftover(dir: &Path) {
    let row = loop_record(dir, TASK);
    for key in [
        "syncPending",
        "pendingLeftover",
        "syncRecoveryAttempts",
        "syncRecoveryBlocked",
    ] {
        assert!(!row.fields.contains_key(key), "{key}: {row:?}");
    }
}

fn assert_first_fail_taken_in(dir: &Path) {
    assert_no_leftover(dir);
    let row = loop_record(dir, TASK);
    assert_eq!(loop_u32(&row, "charged"), 1);
    assert_eq!(loop_u32(&row, "next_round"), 1);
    assert!(row.fields.contains_key("verdict_due_ms"));
    assert_ne!(row.fields.get("diverged"), Some(&JsonValue::Bool(true)));
    assert_eq!(task_rework_round(dir, TASK), 1);
    assert_eq!(messages_with_kind(dir, "rework_request").len(), 1);
}

#[cfg(target_os = "linux")]
fn runner_pass(dir: &Path) -> std::time::Duration {
    let set = crate::wf_review_parts::invariants::services(dir, PROJECT);
    let store = set
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let started = std::time::Instant::now();
    wefton::runner_command::recover_reviews(&set.handles(), store, PROJECT).unwrap();
    started.elapsed()
}

#[cfg(target_os = "linux")]
#[test]
fn an_old_half_recorded_verdict_is_finished_by_one_runner_pass() {
    for entry in [false, true] {
        let (_root, dir) = setup_dir();
        seed_project(&dir, Some(5), false, &[TASK]);
        half_recorded(&dir, "FAIL", entry);
        runner_pass(&dir);
        assert_first_fail_taken_in(&dir);
        let settled = trace(&dir);
        runner_pass(&dir);
        assert_eq!(trace(&dir), settled, "once");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn an_old_half_recorded_pass_closes_the_loop() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), false, &[TASK]);
    half_recorded(&dir, "PASS", false);
    runner_pass(&dir);
    assert_no_leftover(&dir);
    assert_eq!(loop_str(&loop_record(&dir, TASK), "status"), "passed");
}

#[test]
fn a_record_finishes_an_old_half_recorded_verdict_first() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), false, &[TASK]);
    let request = half_recorded(&dir, "FAIL", false);
    record_ok(&dir, TASK, REVIEWER, "FAIL", &request);
    assert_first_fail_taken_in(&dir);
}

#[cfg(target_os = "linux")]
#[test]
fn an_old_leftover_nobody_waits_for_is_only_cleaned() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), false, &[TASK]);
    half_recorded(&dir, "FAIL", false);
    let store = project_store(&dir);
    // Reported again since: the verdict is of an older report.
    report(&dir, TASK, 2, "corrected the file");
    // A loop whose task is gone, and one whose verdict was never recorded.
    let gone = format!("task_{:032x}", 0xa0ff);
    put(
        &store,
        "review_fix_loops",
        &gone,
        [
            ("status", text("open")),
            ("limit", number(5)),
            ("charged", number(0)),
            ("syncPending", text("review_gone")),
            ("syncRecoveryBlocked", text("review_gone")),
        ],
    );
    runner_pass(&dir);
    assert_no_leftover(&dir);
    assert_eq!(loop_u32(&loop_record(&dir, TASK), "charged"), 0);
    assert!(store.get("review_fix_loops", &gone).unwrap().is_none());
    assert!(messages_with_kind(&dir, "owner_notice").is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn a_held_lock_does_not_stall_the_round_and_the_next_one_finishes() {
    for name in ["review", "project"] {
        let (_root, dir) = setup_dir();
        seed_project(&dir, Some(5), false, &[TASK]);
        half_recorded(&dir, "FAIL", false);
        // Another thread holds it: a lock knows its own holder.
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let (taken, ready) = std::sync::mpsc::channel::<()>();
        let folder = dir.clone();
        let holder = std::thread::spawn(move || {
            let held = project_store(&folder)
                .acquire_file_lock(
                    &PathBuf::from(format!("locks/{name}-{PROJECT}.lock")),
                    &wefton_state_ports::store::default_lock_options(),
                )
                .unwrap();
            taken.send(()).unwrap();
            wait.recv().unwrap();
            held.release().unwrap();
        });
        ready
            .recv_timeout(std::time::Duration::from_secs(60))
            .unwrap();
        let spent = runner_pass(&dir);
        assert!(
            spent < std::time::Duration::from_secs(60),
            "a busy {name} lock must not stall the round: {spent:?}"
        );
        assert!(loop_record(&dir, TASK).fields.contains_key("syncPending"));
        release.send(()).unwrap();
        holder.join().unwrap();
        runner_pass(&dir);
        assert_first_fail_taken_in(&dir);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn one_bad_old_row_does_not_hold_up_the_others() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), false, &[TASK]);
    half_recorded(&dir, "FAIL", false);
    let store = project_store(&dir);
    // Sorts before the good row; its status cannot be read.
    let bad = format!("task_{:032x}", 0);
    let mut fields = store.get("tasks", TASK).unwrap().unwrap().fields;
    fields.remove("id");
    let insert = |collection: &str, fields| {
        store
            .insert(
                collection,
                &wefton_state_ports::store::InsertRecord {
                    id: bad.clone(),
                    fields,
                },
            )
            .unwrap();
    };
    insert("tasks", fields);
    let mut row = loop_record(&dir, TASK).fields;
    row.insert("task_id".into(), text(&bad));
    row.insert("status".into(), text("bogus"));
    insert("review_fix_loops", row);
    runner_pass(&dir);
    assert_first_fail_taken_in(&dir);
}

#[test]
fn two_processes_record_one_verdict_once() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), false, &[TASK]);
    let assigned = assign(&dir, TASK, REVIEWER);
    let request = assigned["review_request"]["message_id"].as_str().unwrap();
    std::thread::scope(|scope| {
        let both: Vec<_> = (0..2)
            .map(|_| scope.spawn(|| record_ok(&dir, TASK, REVIEWER, "FAIL", request)))
            .collect();
        for one in both {
            one.join().unwrap();
        }
    });
    let store = project_store(&dir);
    assert_eq!(store.list("review-records", &|_| true).unwrap().len(), 1);
    assert_first_fail_taken_in(&dir);
}

#[cfg(target_os = "linux")]
#[test]
fn a_stopped_part_recovery_names_a_command_with_its_actor() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), false, &[TASK]);
    let store = project_store(&dir);
    store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("state".into(), text("REPORTED"));
            row.fields.insert("reportRevision".into(), number(1));
            row.fields.insert("assignee".into(), text("agent_gone"));
            row.fields.insert(
                "reviewPlan".into(),
                JsonValue::Object([("review".to_string(), text("full"))].into()),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    store
        .insert(
            "review-part-dispatch-pending",
            &wefton_state_ports::store::InsertRecord {
                id: TASK.into(),
                fields: [
                    ("projectId".to_string(), text(PROJECT)),
                    ("taskId".to_string(), text(TASK)),
                    ("reportRevision".to_string(), number(1)),
                    ("assignee".to_string(), text("agent_gone")),
                ]
                .into(),
            },
        )
        .unwrap();
    drop(store);
    runner_pass(&dir);
    let inbox = format!(
        "{:?}",
        project_store(&dir).list("leader-inbox", &|_| true).unwrap()
    );
    assert!(
        inbox.contains(&format!(
            "review assign {TASK} --project {PROJECT} --actor "
        )),
        "{inbox}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn busyzero_r2_reads_wait_through_momentary_busy() {
    // Both recovery scans are pure reads on the normal
    // budget. A momentary EXCLUSIVE lock waits instead of failing with
    // "database is busy (waited 0 seconds)" — and instead of silently
    // skipping: the same call finishes the waiting work after the
    // release. Rollback-journal mode, so a held EXCLUSIVE lock makes
    // every read wait. (In WAL mode readers would bypass it.)
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), false, &[TASK]);
    half_recorded(&dir, "PASS", false);
    let set = crate::wf_review_parts::invariants::services(&dir, PROJECT);
    let project_db = dir.join("projects").join(PROJECT).join("wefton.db");
    assert!(project_db.is_file(), "project store must exist");
    let held = rusqlite::Connection::open(&project_db).unwrap();
    held.execute_batch("PRAGMA journal_mode=DELETE").unwrap();
    held.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let handles = set.handles();
    // The scans wait on the normal budget; release while they wait.
    let (started, waiting) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let waiter = scope.spawn(|| {
            started.send(()).unwrap();
            wefton_feature_ports::review::ReviewService::finish_half_recorded(&*handles, PROJECT)
        });
        waiting
            .recv_timeout(std::time::Duration::from_secs(60))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        drop(held);
        let result = waiter.join().unwrap();
        assert!(
            result.is_ok(),
            "reads must wait through momentary busy, not fail: {result:?}"
        );
    });
    // Waited, not skipped: the same call finished the waiting work.
    assert_no_leftover(&dir);
    assert_eq!(loop_str(&loop_record(&dir, TASK), "status"), "passed");
}

#[cfg(target_os = "linux")]
#[test]
fn busyzero_r2_non_busy_scan_error_still_fails() {
    // Only a busy store waits or defers. A corrupt project
    // database still fails the recovery loudly through the same call.
    let (_root, dir) = setup_dir();
    put(&bind(&dir), "projects", PROJECT, [("repo", text("worker"))]);
    put(
        &bind(&dir.join("projects").join(PROJECT)),
        "tasks",
        TASK,
        [
            ("projectId", text(PROJECT)),
            ("assignee", text(AUTHOR)),
            ("state", text("REPORTED")),
            ("description", text("repair the file")),
        ],
    );
    let set = crate::wf_review_parts::invariants::services(&dir, PROJECT);
    let project_db = dir.join("projects").join(PROJECT).join("wefton.db");
    assert!(project_db.is_file(), "project store must exist");
    let corrupt = rusqlite::Connection::open(&project_db).unwrap();
    corrupt.execute_batch("PRAGMA user_version = -1").unwrap();
    drop(corrupt);
    let handles = set.handles();
    match wefton_feature_ports::review::ReviewService::finish_half_recorded(&*handles, PROJECT) {
        Err(error) => assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("schema_corrupt".into())),
            "a corrupt store must fail as corrupt, not busy: {error:?}"
        ),
        Ok(()) => panic!("a corrupt store must fail the recovery"),
    }
}

#[cfg(target_os = "linux")]
#[test]
fn busyzero_r2_ten_deferrals_name_task_in_status_once() {
    // A half-recorded review put off ten times in a row is
    // named once in `runner status` until it finishes. The meeting is
    // structural: another thread holds the review lock for all ten rounds.
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), false, &[TASK]);
    half_recorded(&dir, "PASS", false);
    let set = crate::wf_review_parts::invariants::services(&dir, PROJECT);
    let handles = set.handles();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let (taken, ready) = std::sync::mpsc::channel::<()>();
    let folder = dir.clone();
    let holder = std::thread::spawn(move || {
        let held = project_store(&folder)
            .acquire_file_lock(
                &PathBuf::from(format!("locks/review-{PROJECT}.lock")),
                &wefton_state_ports::store::default_lock_options(),
            )
            .unwrap();
        taken.send(()).unwrap();
        wait.recv().unwrap();
        held.release().unwrap();
    });
    ready
        .recv_timeout(std::time::Duration::from_secs(60))
        .unwrap();
    for round in 1..=10 {
        wefton_feature_ports::review::ReviewService::finish_half_recorded(&*handles, PROJECT)
            .unwrap_or_else(|error| panic!("round {round} must defer, not fail: {error:?}"));
    }
    let status = |args: &[&str]| {
        let output = successful(&dir, args);
        String::from_utf8(output.stdout).unwrap()
    };
    let value: serde_json::Value = serde_json::from_str(&status(&[
        "runner",
        "status",
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
        "--json",
    ]))
    .expect("status JSON");
    let blocked = value
        .get("reviewRecoveryBlocked")
        .and_then(|blocked| blocked.as_array())
        .expect("blocked recovery is named in status JSON");
    assert_eq!(blocked.len(), 1, "named once: {blocked:?}");
    assert_eq!(blocked[0]["taskId"].as_str(), Some(TASK));
    assert_eq!(blocked[0]["kind"].as_str(), Some("half-recorded"));
    assert_eq!(blocked[0]["attempts"].as_u64(), Some(10));
    let human = status(&[
        "runner",
        "status",
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
    ]);
    let named: Vec<_> = human
        .lines()
        .filter(|line| line.contains("review recovery put off") && line.contains(TASK))
        .collect();
    assert_eq!(named.len(), 1, "named once in status text: {human}");
    // An eleventh round names nothing new.
    wefton_feature_ports::review::ReviewService::finish_half_recorded(&*handles, PROJECT)
        .expect("round eleven defers");
    let human = status(&[
        "runner",
        "status",
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
    ]);
    assert_eq!(
        human
            .lines()
            .filter(|line| line.contains("review recovery put off") && line.contains(TASK))
            .count(),
        1,
        "still named once: {human}"
    );
    release.send(()).unwrap();
    holder.join().unwrap();
    wefton_feature_ports::review::ReviewService::finish_half_recorded(&*handles, PROJECT)
        .expect("finish after release");
    assert_no_leftover(&dir);
    assert_eq!(loop_str(&loop_record(&dir, TASK), "status"), "passed");
    let value: serde_json::Value = serde_json::from_str(&status(&[
        "runner",
        "status",
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
        "--json",
    ]))
    .expect("status JSON");
    assert!(
        value
            .get("reviewRecoveryBlocked")
            .is_none_or(|blocked| blocked.as_array().is_some_and(|rows| rows.is_empty())),
        "finished work leaves status: {value}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn busyzero_r2_once_finishes_half_recorded_through_cli() {
    // `runner run --once` reaches the recovery
    // through recover_reviews and finishes a half-recorded review, exit 0.
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), false, &[TASK]);
    half_recorded(&dir, "PASS", false);
    successful(
        &dir,
        &[
            "runner",
            "run",
            "--once",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ],
    );
    assert_no_leftover(&dir);
    assert_eq!(loop_str(&loop_record(&dir, TASK), "status"), "passed");
}

#[cfg(target_os = "linux")]
fn recovery_status_json(dir: &Path) -> serde_json::Value {
    let out = successful(
        dir,
        &[
            "runner",
            "status",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--json",
        ],
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn busyzero_status_ignores_previous_review() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), false, &[TASK]);
    half_recorded(&dir, "PASS", false);
    put(
        &project_store(&dir),
        "review-recovery-deferrals",
        TASK,
        [
            ("marker", text("previous-review")),
            ("kind", text("half-recorded")),
            ("attempts", number(10)),
            ("blocked", JsonValue::Bool(true)),
        ],
    );
    let status = &recovery_status_json(&dir)["reviewRecoveryBlocked"];
    assert!(
        status.is_null(),
        "new episode, no attempts yet, status={status}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn busyzero_status_finds_live_warning_after_stale_rows() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), false, &[TASK]);
    half_recorded(&dir, "PASS", false);
    let store = project_store(&dir);
    let blocked = |id: &str, marker: &str| {
        put(
            &store,
            "review-recovery-deferrals",
            id,
            [
                ("marker", text(marker)),
                ("kind", text("half-recorded")),
                ("attempts", number(10)),
                ("blocked", JsonValue::Bool(true)),
            ],
        );
    };
    for i in 0..128 {
        blocked(&format!("task_{i:032x}"), "finished");
    }
    blocked(TASK, &task_review_id(&dir, TASK, REVIEWER));
    let status = &recovery_status_json(&dir)["reviewRecoveryBlocked"];
    assert_eq!(status[0]["taskId"].as_str(), Some(TASK), "status={status}");

    // Beyond the scan budget, status must disclose the incomplete list
    // even when no live warning is visible in the first page.
    for i in 128..1024 {
        put(
            &store,
            "review-recovery-deferrals",
            &format!("task_{i:032x}"),
            [("attempts", number(1))],
        );
    }
    let capped = recovery_status_json(&dir);
    assert_eq!(capped["reviewRecoveryScanIncomplete"], true);
    assert!(capped["reviewRecoveryBlocked"].is_null());
    let human = successful(
        &dir,
        &[
            "runner",
            "status",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ],
    );
    assert!(
        String::from_utf8(human.stdout)
            .unwrap()
            .contains("Review recovery list incomplete")
    );
}

#[cfg(target_os = "linux")]
#[test]
fn rvbz_writer() {
    // A writer holding the project database
    // during every recovery attempt must not suppress the warning. The
    // meeting is structural: BEGIN IMMEDIATE is held across each whole
    // call, so every database write answers busy deterministically.
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), false, &[TASK]);
    half_recorded(&dir, "PASS", false);
    let id = task_review_id(&dir, TASK, REVIEWER);
    let set = crate::wf_review_parts::invariants::services(&dir, PROJECT);
    let handles = set.handles();
    let held =
        rusqlite::Connection::open(dir.join("projects").join(PROJECT).join("wefton.db")).unwrap();
    for _ in 0..10 {
        held.execute_batch("BEGIN IMMEDIATE").unwrap();
        wefton_feature_ports::review::ReviewService::finish_half_recorded(&*handles, PROJECT)
            .unwrap();
        held.execute_batch("ROLLBACK").unwrap();
        assert_eq!(
            loop_record(&dir, TASK).fields.get("syncPending"),
            Some(&text(&id))
        );
    }
    let status = &recovery_status_json(&dir)["reviewRecoveryBlocked"];
    let row = project_store(&dir)
        .get("review-recovery-deferrals", TASK)
        .unwrap();
    wefton_feature_ports::review::ReviewService::finish_half_recorded(&*handles, PROJECT).unwrap();
    assert_no_leftover(&dir);
    assert_eq!(
        status[0]["taskId"].as_str(),
        Some(TASK),
        "ten deferred, status={status}, counter={row:?}, eleventh finished"
    );
}
