//! LIVEFIND3 point 1 (QUOTALIVE F18): `task close --drop` ends the
//! running turn of the dropped task instead of letting it spend quota.
use std::collections::BTreeMap;
use std::time::Duration;
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
use wefton_execution_ports::runner_host::RunnerHostPort;
use wefton_foundation::core_error::JsonNumber;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

#[path = "support/git_repo.rs"]
mod git_repo;

const PROJECT: &str = "project_00000000000000000000000000000001";
const LEADER: &str = "agent_0000000000000000000000000000000a";
const WORKER: &str = "agent_0000000000000000000000000000000b";
const OTHER: &str = "agent_0000000000000000000000000000000c";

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

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn unsigned(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn ms_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn project_store(dir: &tempfile::TempDir) -> impl StorePort + use<> {
    let path = dir.path().join("projects").join(PROJECT);
    std::fs::create_dir_all(&path).unwrap();
    open_file_store(options(path))
}

/// A record the drop keeps (no review copy, no integration queue row).
fn fixture(dir: &tempfile::TempDir, worktree: &std::path::Path) {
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
        let mut fields: BTreeMap<String, JsonValue> = [
            ("projectId".into(), text(PROJECT)),
            ("role".into(), text(role)),
            ("runtimePluginId".into(), text("runtime")),
            ("status".into(), text("IDLE")),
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
        ]
        .into();
        if id == WORKER {
            fields.insert("worktree".into(), text(worktree.to_str().unwrap()));
        }
        store
            .insert(
                "agents",
                &InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
            .unwrap();
    }
    for (task, assignee) in [("task-1", WORKER), ("task-2", OTHER)] {
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: task.into(),
                    fields: [
                        ("projectId".into(), text(PROJECT)),
                        ("state".into(), text("ASSIGNED")),
                        ("assignee".into(), text(assignee)),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn insert_message(store: &impl StorePort, id: &str, task: &str, to: &str, state: &str) {
    store
        .insert(
            "messages",
            &InsertRecord {
                id: id.into(),
                fields: [
                    ("project_id".into(), text(PROJECT)),
                    ("task_id".into(), text(task)),
                    ("from".into(), text(LEADER)),
                    ("to".into(), text(to)),
                    ("type".into(), text("TASK_ASSIGN")),
                    ("delivery_state".into(), text(state)),
                    ("seq".into(), unsigned(1)),
                ]
                .into(),
            },
        )
        .unwrap();
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn insert_running(
    store: &impl StorePort,
    agent: &str,
    message: &str,
    run: &str,
    pid: u32,
    started_ms: u64,
) {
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
                    ("runtime".into(), text("runtime")),
                ]
                .into(),
            },
        )
        .unwrap();
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn started_ms(pid: u32) -> u64 {
    let host = wefton_process::native_runner_host(None).unwrap();
    let start: std::time::SystemTime = host
        .process_start_identity(pid, Duration::from_secs(2))
        .unwrap()
        .unwrap();
    u64::try_from(
        start
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn is_alive(pid: u32) -> bool {
    use wefton_execution_ports::process::LocalProbePort;
    wefton_process::runtime_probe::LocalExecutableProbe
        .is_pid_alive(pid)
        .unwrap_or(false)
}

/// Reaps the test's own child, true when it exited (a zombie still
/// answers kill probes, so only the wait proves it is gone).
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn exited(child: &mut std::process::Child) -> bool {
    for _ in 0..100 {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => return false,
        }
    }
    false
}

fn drop_task(dir: &tempfile::TempDir, task: &str) -> std::process::Output {
    let mut command = crate::harness::ext::wefton_command();
    command.args([
        "task",
        "close",
        task,
        "--actor",
        "human:test",
        "--project",
        PROJECT,
        "--reason",
        "no longer wanted",
        "--drop",
        "--data-dir",
        dir.path().to_str().unwrap(),
    ]);
    command.output().unwrap()
}

/// Dropping a task with a running turn ends that turn's own process,
/// settles its rows, says what was stopped and where the half work
/// stays; another task's turn is untouched.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_drop_stops_the_tasks_running_turn_only() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    std::fs::write(worktree.join("half.txt"), "unfinished\n").unwrap();
    fixture(&dir, &worktree);
    let store = project_store(&dir);
    // The dropped task's running turn, queued turn, and another task's
    // running turn.
    insert_message(&store, "msg-1", "task-1", WORKER, "INJECTED");
    insert_message(&store, "msg-2", "task-1", WORKER, "QUEUED");
    insert_message(&store, "msg-3", "task-2", OTHER, "INJECTED");
    let mut own = std::process::Command::new("sleep")
        .arg("120")
        .spawn()
        .unwrap();
    let own_pid = own.id();
    let mut other = std::process::Command::new("sleep")
        .arg("120")
        .spawn()
        .unwrap();
    let other_pid = other.id();
    insert_running(
        &store,
        WORKER,
        "msg-1",
        "run-1",
        own_pid,
        started_ms(own_pid),
    );
    insert_running(
        &store,
        OTHER,
        "msg-3",
        "run-3",
        other_pid,
        started_ms(other_pid),
    );
    assert!(is_alive(own_pid));
    assert!(is_alive(other_pid));

    let output = drop_task(&dir, "task-1");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "drop failed: {stderr}");
    // The answer says what was stopped and where the half work stays.
    assert!(stdout.contains("CANCELLED dropped"), "{stdout}");
    assert!(stdout.contains("stopped turn run-1 on"), "{stdout}");
    assert!(stdout.contains(WORKER), "{stdout}");
    assert!(stdout.contains("half work stays in"), "{stdout}");
    assert!(stdout.contains(worktree.to_str().unwrap()), "{stdout}");
    assert!(stdout.contains("no commit was made"), "{stdout}");
    // Only the dropped task's own process is gone; the other task's
    // turn still runs.
    assert!(exited(&mut own), "the dropped turn still runs");
    assert!(is_alive(other_pid), "another task's turn was killed");
    // The half work stays where it is.
    assert_eq!(
        std::fs::read(worktree.join("half.txt")).unwrap(),
        b"unfinished\n"
    );
    // Rows: the running row is settled, the live messages withdrawn.
    let store = project_store(&dir);
    assert!(
        store
            .get("runner-running", &format!("{PROJECT}:{WORKER}"))
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get("runner-running", &format!("{PROJECT}:{OTHER}"))
            .unwrap()
            .is_some()
    );
    for id in ["msg-1", "msg-2"] {
        let state = store
            .get("messages", id)
            .unwrap()
            .unwrap()
            .fields
            .get("delivery_state")
            .cloned();
        assert_eq!(state, Some(text("WITHDRAWN")), "{id}");
    }
    let task = store.get("tasks", "task-1").unwrap().unwrap();
    assert_eq!(task.fields.get("state"), Some(&text("CANCELLED")));
    // Cleanup: only the processes this test started itself.
    other.kill().unwrap();
    let _ = other.wait();
    let _ = own.wait();
}

/// A drop that died between its commit and its stops leaves a live
/// turn behind (task CANCELLED, message withdrawn, turn running); the
/// second drop says already closed and finishes the turn.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_second_drop_finishes_the_orphaned_turn() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    fixture(&dir, &worktree);
    let store = project_store(&dir);
    // The state a crash between the drop commit and its stops leaves.
    store.delete("tasks", "task-1", None).unwrap();
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: "task-1".into(),
                fields: [
                    ("projectId".into(), text(PROJECT)),
                    ("state".into(), text("CANCELLED")),
                    ("assignee".into(), text(WORKER)),
                ]
                .into(),
            },
        )
        .unwrap();
    insert_message(&store, "msg-1", "task-1", WORKER, "WITHDRAWN");
    let mut own = std::process::Command::new("sleep")
        .arg("120")
        .spawn()
        .unwrap();
    let own_pid = own.id();
    insert_running(
        &store,
        WORKER,
        "msg-1",
        "run-1",
        own_pid,
        started_ms(own_pid),
    );

    let output = drop_task(&dir, "task-1");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "second drop failed: {stderr}");
    assert!(stdout.contains("already closed"), "{stdout}");
    assert!(stdout.contains("stopped turn run-1 on"), "{stdout}");
    assert!(stdout.contains("half work stays in"), "{stdout}");
    assert!(exited(&mut own), "the orphaned turn still runs");
    let store = project_store(&dir);
    assert!(
        store
            .get("runner-running", &format!("{PROJECT}:{WORKER}"))
            .unwrap()
            .is_none()
    );
    let _ = own.wait();
}

/// Review off for this project, so `task close` has no review gate.
fn review_off(dir: &tempfile::TempDir) {
    use std::collections::BTreeMap;
    let policy = JsonValue::Object(
        [(
            "review".to_string(),
            JsonValue::Object(
                [("mode".to_string(), JsonValue::String("off".to_string()))]
                    .into_iter()
                    .collect::<BTreeMap<String, JsonValue>>(),
            ),
        )]
        .into_iter()
        .collect::<BTreeMap<String, JsonValue>>(),
    );
    open_file_store(options(dir.path().into()))
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert("policy".into(), policy.clone());
            Ok(Some(row.clone()))
        })
        .unwrap();
}

/// A REPORTED task the integrate flow promoted, the way promotion
/// leaves it: the stamp on the task and the batch naming it.
fn promote_task(store: &impl StorePort, task: &str, batch: &str, stamp: bool, tip: &str) {
    store
        .update("tasks", task, None, &mut |row| {
            row.fields.insert("state".into(), text("REPORTED"));
            row.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            row.fields.insert("tip".into(), text(tip));
            if stamp {
                row.fields.insert("integratedBatch".into(), text(batch));
            }
            Ok(Some(row.clone()))
        })
        .unwrap();
    store
        .insert(
            "integration-batches",
            &InsertRecord {
                id: batch.into(),
                fields: [
                    ("projectId".into(), text(PROJECT)),
                    ("state".into(), text("promoted")),
                    ("stackedTip".into(), text(tip)),
                    (
                        "publishingMembers".into(),
                        JsonValue::Object(
                            [(
                                task.to_string(),
                                JsonValue::Array(vec![
                                    text(task),
                                    JsonValue::Number(JsonNumber::Unsigned(1)),
                                    text(tip),
                                    JsonValue::Null,
                                    JsonValue::Null,
                                ]),
                            )]
                            .into_iter()
                            .collect(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
}

/// A drop closes landed work even if finalization missed the task stamp.
#[test]
fn drop_closes_work_already_promoted_to_main() {
    for stamp in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
        std::fs::create_dir_all(&worktree).unwrap();
        fixture(&dir, &worktree);
        review_off(&dir);
        let tip = landed_tip(&dir, &review_work(&dir));
        promote_task(
            &project_store(&dir),
            "task-1",
            "batch-promoted",
            stamp,
            &tip,
        );
        let output = drop_task(&dir, "task-1");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            stdout.contains("DONE merged=true") && !stdout.contains("unmerged"),
            "{stdout}"
        );
        let task = project_store(&dir).get("tasks", "task-1").unwrap().unwrap();
        assert_eq!(task.fields.get("state"), Some(&text("DONE")));
        assert!(!task.fields.contains_key("droppedAt"));
    }
}

/// A turn caught mid-start: its starting row is down, no running row
/// yet. The drop waits for it to settle or run.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn insert_starting(
    store: &impl StorePort,
    agent: &str,
    message: &str,
    run: &str,
    pid: Option<u32>,
) {
    use std::collections::BTreeMap;
    let mut fields = BTreeMap::from([
        ("project_id".into(), text(PROJECT)),
        ("agent_id".into(), text(agent)),
        ("message_id".into(), text(message)),
        ("run_id".into(), text(run)),
        (
            "started_ms".into(),
            JsonValue::Number(JsonNumber::Unsigned(ms_now())),
        ),
    ]);
    if let Some(pid) = pid {
        fields.insert(
            "pid".into(),
            JsonValue::Number(JsonNumber::Unsigned(u64::from(pid))),
        );
    }
    store
        .insert(
            "runner-starting",
            &InsertRecord {
                id: format!("{PROJECT}:{agent}"),
                fields,
            },
        )
        .unwrap();
}

/// The drop commits first, then reads both rows. A
/// start that reaches its running row while the drop waits is ended
/// like any running turn: its own process dies and its rows settle.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_drop_waits_for_a_starting_turn_then_ends_it() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    fixture(&dir, &worktree);
    let store = project_store(&dir);
    insert_message(&store, "msg-1", "task-1", WORKER, "INJECTED");
    insert_starting(&store, WORKER, "msg-1", "run-1", None);
    let mut own = std::process::Command::new("sleep")
        .arg("120")
        .spawn()
        .unwrap();
    let own_pid = own.id();
    // The start reaches its running row 800ms later, while the drop
    // waits: the drop committed in well under that.
    let flip_dir = dir.path().to_path_buf();
    let flip = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(800));
        let path = flip_dir.join("projects").join(PROJECT);
        let store = open_file_store(options(path));
        // The real order: the running row first, the starting row after.
        insert_running(
            &store,
            WORKER,
            "msg-1",
            "run-1",
            own_pid,
            started_ms(own_pid),
        );
        store
            .delete("runner-starting", &format!("{PROJECT}:{WORKER}"), None)
            .unwrap();
    });

    let output = drop_task(&dir, "task-1");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    flip.join().expect("the flip lands");
    assert!(output.status.success(), "drop failed: {stderr}");
    assert!(stdout.contains("stopped turn run-1 on"), "{stdout}");
    assert!(exited(&mut own), "the started turn still runs");
    let store = project_store(&dir);
    assert!(
        store
            .get("runner-running", &format!("{PROJECT}:{WORKER}"))
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get("runner-starting", &format!("{PROJECT}:{WORKER}"))
            .unwrap()
            .is_none()
    );
    let _ = own.wait();
}

/// A start that never settles nor runs is reported,
/// bounded — the drop does not hang on it, and the next drop finishes
/// it.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_drop_reports_a_start_that_never_settles() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    fixture(&dir, &worktree);
    let store = project_store(&dir);
    insert_message(&store, "msg-1", "task-1", WORKER, "INJECTED");
    insert_starting(&store, WORKER, "msg-1", "run-1", None);

    let before = std::time::Instant::now();
    let output = drop_task(&dir, "task-1");
    let waited = before.elapsed();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "drop failed: {stderr}");
    assert!(
        stdout.contains("could not stop starting turn run-1 on"),
        "{stdout}"
    );
    assert!(stdout.contains("may still start"), "{stdout}");
    assert!(
        waited < std::time::Duration::from_secs(30),
        "the wait is bounded: {waited:?}"
    );
    // The drop itself committed; only the start stays open.
    let store = project_store(&dir);
    let task = store.get("tasks", "task-1").unwrap().unwrap();
    assert_eq!(task.fields.get("state"), Some(&text("CANCELLED")));
}

/// A review-copies handle over the fixture's data dir, built the way
/// the drop builds it.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn review_copies_over(dir: &tempfile::TempDir) -> wefton_review::review_copy::ReviewCopies {
    use std::sync::Arc;
    use std::time::Duration;
    let root = dir.path();
    let pin = wefton_storage::st_must_exist::pin_data_dir(root).unwrap();
    let store = wefton_storage::st_store::open_pinned_file_store(
        &pin,
        FileStoreOptions {
            dir: root.to_path_buf(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 8 * 1024 * 1024,
        },
    );
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        },
    );
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap();
    let credentials =
        Box::new(wefton_host_state::signin_store::host_credential_store(root, vec![]).unwrap());
    let state = Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(filesystem),
        credentials,
    ));
    wefton_review::review_copy::archive_copy::review_copies_with_git(
        state,
        PROJECT.to_string(),
        Arc::new(wefton_process::clock::NativeClock),
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
    )
}

/// The stored copy value, the way a review attach writes it
/// (`review_assign::lifecycle::copy_value`, mirrored field for field —
/// the removal proves the envelope from these directories).
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn attached_json(
    copy: &wefton_review::review_copy::ReviewCopy,
    reviewer: &str,
    revision: u64,
) -> JsonValue {
    let path = |value: &std::path::Path| text(&value.to_string_lossy());
    let identity = |value: &wefton_state_ports::filesystem::EntryIdentity| {
        text(&format!("{}:{}", value.device, value.inode))
    };
    let directories = copy
        .isolation
        .directories
        .iter()
        .map(|dir| {
            JsonValue::Object(
                [
                    ("path".into(), path(&dir.path)),
                    ("identity".into(), identity(&dir.identity)),
                ]
                .into(),
            )
        })
        .collect();
    let mount = copy
        .isolation
        .mount
        .as_ref()
        .map_or(JsonValue::Null, |mount| {
            JsonValue::Object(
                [
                    ("device".into(), text(&mount.device)),
                    ("path".into(), text(&mount.path)),
                ]
                .into(),
            )
        });
    let source = &copy.isolation.source_identity;
    JsonValue::Object(
        [
            ("reviewerAgentId".into(), text(reviewer)),
            (
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(revision)),
            ),
            ("dir".into(), text(copy.dir.to_str().unwrap())),
            ("rootDir".into(), text(copy.root_dir.to_str().unwrap())),
            ("tmpDir".into(), text(copy.tmp_dir.to_str().unwrap())),
            (
                "isolation".into(),
                JsonValue::Object(
                    [
                        ("directories".into(), JsonValue::Array(directories)),
                        (
                            "source".into(),
                            text(copy.isolation.source.to_str().unwrap()),
                        ),
                        (
                            "sourceIdentity".into(),
                            text(&format!("{}:{}", source.device, source.inode)),
                        ),
                        ("mount".into(), mount),
                    ]
                    .into(),
                ),
            ),
            (
                "copiedBytes".into(),
                JsonValue::Number(JsonNumber::Unsigned(copy.copied_bytes)),
            ),
            (
                "leftOutLinks".into(),
                JsonValue::Array(copy.left_out.iter().map(|item| text(item)).collect()),
            ),
            (
                "skippedSymlinks".into(),
                JsonValue::Array(
                    copy.skipped_symlinks
                        .iter()
                        .map(|item| text(item))
                        .collect(),
                ),
            ),
        ]
        .into(),
    )
}

/// One review copy from the reviewed work.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn make_copy(
    dir: &tempfile::TempDir,
    work: &std::path::Path,
    reviewer: &str,
) -> wefton_review::review_copy::ReviewCopy {
    let copies = review_copies_over(dir);
    wefton_review::review_copy::create_review_copy(
        &copies,
        &wefton_review::review_copy::CreateCopyRequest {
            data_dir: dir.path().to_path_buf(),
            worktree: work.to_path_buf(),
            task_id: "task-1".into(),
            reviewer_agent_id: reviewer.into(),
            report_revision: 1,
            max_bytes: 1024 * 1024,
        },
    )
    .unwrap()
}

/// The reviewed work: a tiny git repo to copy from.
fn review_work(dir: &tempfile::TempDir) -> std::path::PathBuf {
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("a.txt"), "part a work\n").unwrap();
    std::fs::write(work.join("b.txt"), "part b work\n").unwrap();
    git_repo::init_git_repo_with_commit(&work);
    work
}

/// A divided review with half work in one part. The
/// drop removes no copy at all; it only names the one that holds
/// changes. Both copies stay on disk and attached; the regular sweep
/// takes idle ones later.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_drop_names_only_the_changed_part_and_removes_none() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    fixture(&dir, &worktree);
    let work = review_work(&dir);
    let copy_a = make_copy(&dir, &work, WORKER);
    let copy_b = make_copy(&dir, &work, OTHER);
    let store = project_store(&dir);
    let dir_a = copy_a.dir.to_str().unwrap().to_string();
    let dir_b = copy_b.dir.to_str().unwrap().to_string();
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("state".into(), text("REPORTED"));
            let parts = JsonValue::Object(
                [
                    (
                        "a".to_string(),
                        JsonValue::Object(
                            [
                                ("reviewer".into(), text(WORKER)),
                                ("request".into(), text("msg-ra")),
                                ("runId".into(), text("run-ra")),
                                ("copy".into(), attached_json(&copy_a, WORKER, 1)),
                                ("copyDir".into(), text(&dir_a)),
                            ]
                            .into(),
                        ),
                    ),
                    (
                        "b".to_string(),
                        JsonValue::Object(
                            [
                                ("reviewer".into(), text(OTHER)),
                                ("request".into(), text("msg-rb")),
                                ("runId".into(), text("run-rb")),
                                ("copy".into(), attached_json(&copy_b, OTHER, 1)),
                                ("copyDir".into(), text(&dir_b)),
                            ]
                            .into(),
                        ),
                    ),
                ]
                .into(),
            );
            row.fields.insert("reviewParts".into(), parts);
            Ok(Some(row.clone()))
        })
        .unwrap();
    // Half work in part a only: a new file after the copy was made.
    std::fs::write(copy_a.dir.join("notes.txt"), "half work\n").unwrap();

    let output = drop_task(&dir, "task-1");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "drop failed: {stderr}");
    assert!(
        stdout.contains("kept review part a copy with half work in"),
        "{stdout}"
    );
    assert!(stdout.contains(&dir_a), "{stdout}");
    assert!(!stdout.contains("part b copy"), "{stdout}");
    // Both parts stay on disk and attached: the drop removes nothing.
    assert!(copy_a.dir.join("notes.txt").is_file());
    assert!(copy_b.root_dir.is_dir(), "the untouched copy stays");
    let store = project_store(&dir);
    let task = store.get("tasks", "task-1").unwrap().unwrap();
    assert_eq!(task.fields.get("state"), Some(&text("CANCELLED")));
    let JsonValue::Object(parts) = &task.fields["reviewParts"] else {
        panic!("parts survive the drop");
    };
    let JsonValue::Object(a) = &parts["a"] else {
        panic!("part a survives");
    };
    assert!(a.contains_key("copy"), "the named copy stays attached");
    let JsonValue::Object(b) = &parts["b"] else {
        panic!("part b survives");
    };
    assert!(b.contains_key("copy"), "the unnamed copy stays attached");
    assert!(b.contains_key("copyDir"), "the unnamed dir stays attached");
    // A second drop names the changed copy again: nothing is decided away.
    let output = drop_task(&dir, "task-1");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "second drop failed: {stderr}");
    assert!(stdout.contains("already closed"), "{stdout}");
    assert!(
        stdout.contains("kept review part a copy with half work in"),
        "{stdout}"
    );
}

/// No copy is ever moved aside. A second drop says
/// already closed and names the attached changed copy again; the copy
/// stays where it is.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_second_drop_names_the_changed_copy_again() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    fixture(&dir, &worktree);
    let work = review_work(&dir);
    let copy = make_copy(&dir, &work, WORKER);
    let copy_dir = copy.dir.to_str().unwrap().to_string();
    std::fs::write(copy.dir.join("notes.txt"), "half work\n").unwrap();
    let store = project_store(&dir);
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("state".into(), text("REPORTED"));
            row.fields
                .insert("reviewCopy".into(), attached_json(&copy, WORKER, 1));
            Ok(Some(row.clone()))
        })
        .unwrap();

    let output = drop_task(&dir, "task-1");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "first drop failed: {stderr}");
    let output = drop_task(&dir, "task-1");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "second drop failed: {stderr}");
    assert!(stdout.contains("already closed"), "{stdout}");
    assert!(
        stdout.contains("kept review copy with half work in"),
        "{stdout}"
    );
    assert!(stdout.contains(&copy_dir), "{stdout}");
    assert!(copy.dir.join("notes.txt").is_file());
    let store = project_store(&dir);
    let task = store.get("tasks", "task-1").unwrap().unwrap();
    assert!(
        task.fields
            .get("reviewCopy")
            .is_some_and(|copy| matches!(copy, JsonValue::Object(_))),
        "the copy stays attached"
    );
    assert!(!task.fields.contains_key("droppedReviewCopy"));
    assert!(!task.fields.contains_key("keptReviewCopies"));
}

/// A single review copy with half work is named on
/// the drop and stays attached; nothing is moved aside or consumed.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_drop_keeps_a_changed_single_copy() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    fixture(&dir, &worktree);
    let work = review_work(&dir);
    let copy = make_copy(&dir, &work, WORKER);
    let copy_dir = copy.dir.to_str().unwrap().to_string();
    std::fs::write(copy.dir.join("notes.txt"), "half work\n").unwrap();
    let store = project_store(&dir);
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("state".into(), text("REPORTED"));
            row.fields
                .insert("reviewCopy".into(), attached_json(&copy, WORKER, 1));
            Ok(Some(row.clone()))
        })
        .unwrap();

    let output = drop_task(&dir, "task-1");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "drop failed: {stderr}");
    assert!(
        stdout.contains("kept review copy with half work in"),
        "{stdout}"
    );
    assert!(stdout.contains(&copy_dir), "{stdout}");
    assert!(copy.dir.join("notes.txt").is_file());
    let store = project_store(&dir);
    let task = store.get("tasks", "task-1").unwrap().unwrap();
    assert_eq!(task.fields.get("state"), Some(&text("CANCELLED")));
    assert!(
        task.fields
            .get("reviewCopy")
            .is_some_and(|copy| matches!(copy, JsonValue::Object(_))),
        "the copy stays attached"
    );
    assert!(!task.fields.contains_key("droppedReviewCopy"));
    assert!(!task.fields.contains_key("keptReviewCopies"));
}

/// The hand-over command a held ask prints runs as
/// it stands — the same words, a task on one seat, another real seat.
#[test]
fn handover_command_with_named_seats_runs_as_printed() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    fixture(&dir, &worktree);
    // Exactly what the held ask prints for a task on WORKER: `wefton
    // task hand-over task-1 --agent OTHER --project P --actor A
    // --data-dir D`.
    let mut command = crate::harness::ext::wefton_command();
    command.args([
        "task",
        "hand-over",
        "task-1",
        "--agent",
        OTHER,
        "--project",
        PROJECT,
        "--actor",
        "human:test",
        "--data-dir",
        dir.path().to_str().unwrap(),
    ]);
    let output = command.output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "hand-over failed: {stderr}");
    let store = project_store(&dir);
    let task = store.get("tasks", "task-1").unwrap().unwrap();
    assert_eq!(task.fields.get("assignee"), Some(&text(OTHER)));
}

/// An unchanged
/// review copy attached to a REPORTED task, an INJECTED review message
/// and an unresolved starting row. The drop reports the start it could
/// not stop — and the copy's root directory still exists afterwards.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_drop_keeps_an_untouched_copy_with_an_unsettled_start() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    fixture(&dir, &worktree);
    let work = review_work(&dir);
    let copy = make_copy(&dir, &work, WORKER);
    let store = project_store(&dir);
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("state".into(), text("REPORTED"));
            row.fields
                .insert("reviewCopy".into(), attached_json(&copy, WORKER, 1));
            Ok(Some(row.clone()))
        })
        .unwrap();
    insert_message(&store, "msg-r", "task-1", WORKER, "INJECTED");
    insert_starting(&store, WORKER, "msg-r", "run-r", None);

    let output = drop_task(&dir, "task-1");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "drop failed: {stderr}");
    assert!(
        stdout.contains("could not stop starting turn run-r on"),
        "{stdout}"
    );
    assert!(
        copy.root_dir.is_dir(),
        "the untouched copy survives an unsettled start"
    );
    let store = project_store(&dir);
    let task = store.get("tasks", "task-1").unwrap().unwrap();
    assert!(
        task.fields
            .get("reviewCopy")
            .is_some_and(|copy| matches!(copy, JsonValue::Object(_))),
        "the copy stays attached"
    );
}

/// A starting row whose outcome is uncertain: state `uncertain` with
/// the reconcile token, no pid the drop may use.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn insert_uncertain_starting(store: &impl StorePort, agent: &str, message: &str, run: &str) {
    insert_starting(store, agent, message, run, None);
    store
        .update(
            "runner-starting",
            &format!("{PROJECT}:{agent}"),
            None,
            &mut |row| {
                row.fields.insert("state".into(), text("uncertain"));
                row.fields.insert("token".into(), text("token-1"));
                Ok(Some(row.clone()))
            },
        )
        .unwrap();
}

/// A start of uncertain ownership is counted as
/// "not confirmed ended" in one line. The drop does not claim that
/// everything has stopped, and the row stays for reconciliation.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_drop_reports_an_uncertain_start_as_not_confirmed() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    fixture(&dir, &worktree);
    let store = project_store(&dir);
    insert_message(&store, "msg-1", "task-1", WORKER, "INJECTED");
    insert_uncertain_starting(&store, WORKER, "msg-1", "run-1");

    let output = drop_task(&dir, "task-1");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "drop failed: {stderr}");
    assert!(stdout.contains("not confirmed ended"), "{stdout}");
    assert!(!stdout.contains("could not stop starting turn"), "{stdout}");
    let store = project_store(&dir);
    let row = store
        .get("runner-starting", &format!("{PROJECT}:{WORKER}"))
        .unwrap()
        .expect("the uncertain row stays for reconciliation");
    assert_eq!(row.fields.get("state"), Some(&text("uncertain")));
}

/// `task close --force`, the installed command.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn force_close(dir: &tempfile::TempDir, task: &str) -> std::process::Output {
    let mut command = crate::harness::ext::wefton_command();
    command.args([
        "task",
        "close",
        task,
        "--force",
        "--actor",
        "human:test",
        "--project",
        PROJECT,
        "--data-dir",
        dir.path().to_str().unwrap(),
    ]);
    command.output().unwrap()
}

/// Force-cancel goes through the same withdraw-and-end
/// call as the drop. A running vendor turn is ended (its own process),
/// its message withdrawn, the task CANCELLED.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_force_close_ends_the_running_turn() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    fixture(&dir, &worktree);
    let store = project_store(&dir);
    insert_message(&store, "msg-1", "task-1", WORKER, "QUEUED");
    let mut own = std::process::Command::new("sleep")
        .arg("120")
        .spawn()
        .unwrap();
    let own_pid = own.id();
    insert_running(
        &store,
        WORKER,
        "msg-1",
        "run-1",
        own_pid,
        started_ms(own_pid),
    );

    let output = force_close(&dir, "task-1");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "force close failed: {stderr}");
    assert!(stdout.contains("closed as cancelled"), "{stdout}");
    assert!(stderr.contains("stopped turn run-1 on"), "{stderr}");
    assert!(exited(&mut own), "the vendor still runs");
    let store = project_store(&dir);
    let task = store.get("tasks", "task-1").unwrap().unwrap();
    assert_eq!(task.fields.get("state"), Some(&text("CANCELLED")));
    assert!(
        task.fields.contains_key("forceCancelledAt"),
        "a force cancel marks its starts"
    );
    let message = store.get("messages", "msg-1").unwrap().unwrap();
    assert_eq!(
        message.fields.get("delivery_state"),
        Some(&text("WITHDRAWN"))
    );
    assert!(
        store
            .get("runner-running", &format!("{PROJECT}:{WORKER}"))
            .unwrap()
            .is_none()
    );
    let _ = own.wait();
}

/// The same for the reported part of a divided
/// review awaiting export: force cancels it, and the reviewer's running
/// turn is ended first through the same call.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_force_close_of_split_export_wait_ends_the_reviewer() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    fixture(&dir, &worktree);
    let work = review_work(&dir);
    let copy = make_copy(&dir, &work, WORKER);
    let store = project_store(&dir);
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("state".into(), text("REPORTED"));
            row.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            row.fields.insert(
                "reviewPartsRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            row.fields.insert(
                "reviewExportReask".into(),
                JsonValue::Object([("p1".to_string(), text("waiting"))].into()),
            );
            row.fields
                .insert("reviewCopy".into(), attached_json(&copy, WORKER, 1));
            Ok(Some(row.clone()))
        })
        .unwrap();
    insert_message(&store, "msg-r", "task-1", WORKER, "INJECTED");
    let mut own = std::process::Command::new("sleep")
        .arg("120")
        .spawn()
        .unwrap();
    let own_pid = own.id();
    insert_running(
        &store,
        WORKER,
        "msg-r",
        "run-r",
        own_pid,
        started_ms(own_pid),
    );

    let output = force_close(&dir, "task-1");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "force close failed: {stderr}");
    assert!(stdout.contains("closed as cancelled"), "{stdout}");
    assert!(stderr.contains("stopped turn run-r on"), "{stderr}");
    assert!(exited(&mut own), "the reviewer still runs");
    let store = project_store(&dir);
    let task = store.get("tasks", "task-1").unwrap().unwrap();
    assert_eq!(task.fields.get("state"), Some(&text("CANCELLED")));
    let message = store.get("messages", "msg-r").unwrap().unwrap();
    assert_eq!(
        message.fields.get("delivery_state"),
        Some(&text("WITHDRAWN"))
    );
    let _ = own.wait();
}

/// A batch in state `publishing` holds the task. The
/// drop is refused in the same transaction — "its work is being taken
/// in at this moment; try again" — never "unmerged", with the one
/// command that finishes the promotion. That command, run as printed,
/// finalizes the stale batch; the next drop is refused as promoted.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_drop_refuses_a_task_in_a_publishing_batch() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    fixture(&dir, &worktree);
    // Main already holds the batch tip: the promotion crashed after the
    // ref moved, before finalize. Status must finish it, not roll back.
    let repo = review_work(&dir);
    let tip = wefton_testkit::git::command()
        .args(["rev-parse", "HEAD"])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert!(tip.status.success());
    let tip = String::from_utf8_lossy(&tip.stdout).trim().to_string();
    open_file_store(options(dir.path().into()))
        .update("projects", PROJECT, None, &mut |row| {
            row.fields
                .insert("repo".into(), text(repo.to_str().unwrap()));
            row.fields.insert("mainRef".into(), text("refs/heads/main"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let store = project_store(&dir);
    store
        .insert(
            "integration-batches",
            &InsertRecord {
                id: "batch-1".into(),
                fields: [
                    ("projectId".into(), text(PROJECT)),
                    ("state".into(), text("publishing")),
                    (
                        "publishingMembers".into(),
                        JsonValue::Object(
                            [("task-1".to_string(), JsonValue::Array(vec![]))].into(),
                        ),
                    ),
                    ("stackedTip".into(), text(&tip)),
                    (
                        "integrationRef".into(),
                        text("refs/heads/integration/batch-1"),
                    ),
                    ("promotedFrom".into(), text(&tip)),
                    ("base".into(), text(&tip)),
                ]
                .into(),
            },
        )
        .unwrap();
    // The reconcile checks intentVersion against the row's own version,
    // so it names the version this update lands on.
    let version = store
        .get("integration-batches", "batch-1")
        .unwrap()
        .unwrap()
        .version;
    store
        .update("integration-batches", "batch-1", None, &mut |row| {
            row.fields.insert(
                "intentVersion".into(),
                JsonValue::Number(JsonNumber::Unsigned(version + 1)),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();

    let output = drop_task(&dir, "task-1");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "the drop is refused: {stdout}");
    assert!(stderr.contains("being taken in at this moment"), "{stderr}");
    assert!(stderr.contains("try again"), "{stderr}");
    assert!(!stderr.contains("unmerged"), "{stderr}");
    assert!(!stdout.contains("nothing was merged"), "{stdout}");
    let store = project_store(&dir);
    let task = store.get("tasks", "task-1").unwrap().unwrap();
    assert_eq!(task.fields.get("state"), Some(&text("ASSIGNED")));
    // The printed command finishes the stale promotion as it stands.
    let next = stderr
        .lines()
        .find_map(|line| line.strip_prefix("next: "))
        .expect("the refusal names the finishing command")
        .to_string();
    assert!(next.contains("review integrate"), "{next}");
    let wefton = crate::harness::ext::wefton_command()
        .get_program()
        .to_string_lossy()
        .into_owned();
    let next = next.replacen(
        "wefton review integrate",
        &format!("{wefton} review integrate"),
        1,
    );
    let status = std::process::Command::new("sh")
        .args(["-c", &next])
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "status finishes the promotion: cmd={next} code={} out={} err={}",
        status.status,
        String::from_utf8_lossy(&status.stdout),
        String::from_utf8_lossy(&status.stderr)
    );
    let store = project_store(&dir);
    let batch = store
        .get("integration-batches", "batch-1")
        .unwrap()
        .unwrap();
    assert_eq!(batch.fields.get("state"), Some(&text("promoted")));
    // The work is on main now: the next drop is refused as promoted,
    // still never "unmerged".
    let output = drop_task(&dir, "task-1");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "the drop is refused: {stdout}");
    assert!(stderr.contains("already promoted"), "{stderr}");
    assert!(!stderr.contains("unmerged"), "{stderr}");
    assert!(!stdout.contains("nothing was merged"), "{stdout}");
}

/// A drop with no running turn keeps the plain answer (and the C9 fix:
/// no contradiction between `commit=none` and `its commit is kept`).
#[test]
fn gag_drop_without_a_turn_says_no_commit_was_made() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    fixture(&dir, &worktree);
    let output = drop_task(&dir, "task-1");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "drop failed: {stderr}");
    assert!(stdout.contains("commit=none"), "{stdout}");
    assert!(stdout.contains("no commit was made"), "{stdout}");
    assert!(!stdout.contains("its commit is kept"), "{stdout}");
    assert!(!stdout.contains("stopped turn"), "{stdout}");
}

/// A forced cancel commits before its scan: parked between the two, the
/// task already reads CANCELLED with its force mark (a turn starting
/// here ends itself on its recheck), and a turn started in between is
/// still found by the scan after the commit.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_force_close_ends_a_turn_started_after_its_commit() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    fixture(&dir, &worktree);
    let pause = dir.path().join("pause");
    std::fs::create_dir(&pause).unwrap();
    let mut command = crate::harness::ext::wefton_command();
    command
        .args([
            "task",
            "close",
            "task-1",
            "--force",
            "--actor",
            "human:test",
            "--project",
            PROJECT,
            "--data-dir",
            dir.path().to_str().unwrap(),
        ])
        .env("WEFTON_TEST_CLOSE_SCAN_PAUSE", &pause)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut command).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !pause.join("paused").exists() {
        assert!(
            child.try_wait().unwrap().is_none(),
            "close exited before its scan pause"
        );
        assert!(
            std::time::Instant::now() < deadline,
            "close did not reach its scan pause"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    // Between commit and scan the cancellation stands: a starter's
    // recheck (CANCELLED plus the force mark) already sees it.
    let store = project_store(&dir);
    let task = store.get("tasks", "task-1").unwrap().unwrap();
    assert_eq!(task.fields.get("state"), Some(&text("CANCELLED")));
    assert!(
        task.fields.contains_key("forceCancelledAt"),
        "the force mark is committed first"
    );
    // A turn that starts in between: its message is still live, its
    // child runs.
    insert_message(&store, "msg-9", "task-1", WORKER, "QUEUED");
    let mut own = std::process::Command::new("sleep")
        .arg("120")
        .spawn()
        .unwrap();
    let own_pid = own.id();
    insert_running(
        &store,
        WORKER,
        "msg-9",
        "run-9",
        own_pid,
        started_ms(own_pid),
    );
    assert!(is_alive(own_pid));
    std::fs::write(pause.join("release"), b"go").unwrap();
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "force close failed: {stderr}");
    assert!(stdout.contains("closed as cancelled"), "{stdout}");
    // The scan after the commit found the rest: the child is ended, its
    // message withdrawn, its row settled.
    assert!(
        exited(&mut own),
        "the turn started after the commit still runs"
    );
    let store = project_store(&dir);
    let message = store.get("messages", "msg-9").unwrap().unwrap();
    assert_eq!(
        message.fields.get("delivery_state"),
        Some(&text("WITHDRAWN"))
    );
    assert!(
        store
            .get("runner-running", &format!("{PROJECT}:{WORKER}"))
            .unwrap()
            .is_none()
    );
    let _ = own.wait();
}

/// A forced cancel keeps the review copy while its reviewer is not
/// confirmed ended: an uncertain reviewer start stays on disk, says so
/// in one line, and the regular sweep takes it later.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_force_close_keeps_the_copy_of_an_unconfirmed_reviewer() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    fixture(&dir, &worktree);
    let work = review_work(&dir);
    let copy = make_copy(&dir, &work, WORKER);
    let store = project_store(&dir);
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("state".into(), text("REPORTED"));
            row.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            row.fields.insert(
                "reviewPartsRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            row.fields.insert(
                "reviewExportReask".into(),
                JsonValue::Object([("p1".to_string(), text("waiting"))].into()),
            );
            row.fields
                .insert("reviewCopy".into(), attached_json(&copy, WORKER, 1));
            Ok(Some(row.clone()))
        })
        .unwrap();
    insert_message(&store, "msg-r", "task-1", WORKER, "INJECTED");
    insert_uncertain_starting(&store, WORKER, "msg-r", "run-r");

    let output = force_close(&dir, "task-1");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "force close failed: {stderr}");
    assert!(stdout.contains("closed as cancelled"), "{stdout}");
    assert!(stderr.contains("not confirmed ended"), "{stderr}");
    assert!(stderr.contains("kept review copy"), "{stderr}");
    assert!(
        copy.root_dir.is_dir(),
        "the copy survives an unconfirmed reviewer"
    );
    let store = project_store(&dir);
    let task = store.get("tasks", "task-1").unwrap().unwrap();
    assert_eq!(task.fields.get("state"), Some(&text("CANCELLED")));
    assert_eq!(task.fields.get("reviewCopy"), Some(&JsonValue::Null));
}

/// `task close --force` given again after a crash
/// behind the commit, for a task with a partial report. The row already
/// reads CANCELLED with the force mark, so the same command goes
/// straight to the finishing — it ends the orphaned turn instead of
/// refusing with `task_close_partial_requires_force`.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_force_retry_after_partial_report_crash() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    fixture(&dir, &worktree);
    // The committed crash state: the first close cancelled the task and
    // died before its scan; the partial report stays on the row.
    let store = project_store(&dir);
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("state".into(), text("CANCELLED"));
            row.fields
                .insert("forceCancelledAt".into(), text("2026-12-28T00:00:00.000Z"));
            row.fields
                .insert("closeNote".into(), text("closed by human:test (forced)"));
            row.fields.insert(
                "partialReport".into(),
                JsonValue::Object(
                    [
                        ("status".to_string(), text("partial")),
                        ("summary".to_string(), text("half the work")),
                    ]
                    .into(),
                ),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    insert_message(&store, "msg-1", "task-1", WORKER, "QUEUED");
    let mut own = std::process::Command::new("sleep")
        .arg("120")
        .spawn()
        .unwrap();
    let own_pid = own.id();
    insert_running(
        &store,
        WORKER,
        "msg-1",
        "run-1",
        own_pid,
        started_ms(own_pid),
    );

    let output = force_close(&dir, "task-1");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        // A refusal leaves the orphan running: reap the test's own child
        // before asserting, so a red run leaks nothing.
        let _ = own.kill();
        let _ = own.wait();
    }
    assert!(
        output.status.success(),
        "the retry finishes the cancelled task: {stderr}"
    );
    assert!(stdout.contains("closed as cancelled"), "{stdout}");
    assert!(stderr.contains("stopped turn run-1 on"), "{stderr}");
    assert!(exited(&mut own), "the orphaned vendor still runs");
    let store = project_store(&dir);
    let task = store.get("tasks", "task-1").unwrap().unwrap();
    assert_eq!(task.fields.get("state"), Some(&text("CANCELLED")));
    assert!(
        task.fields.contains_key("forceCancelledAt"),
        "the force mark stays"
    );
    let message = store.get("messages", "msg-1").unwrap().unwrap();
    assert_eq!(
        message.fields.get("delivery_state"),
        Some(&text("WITHDRAWN"))
    );
    assert!(
        store
            .get("runner-running", &format!("{PROJECT}:{WORKER}"))
            .unwrap()
            .is_none()
    );
    let _ = own.wait();
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn force_waive_close(dir: &tempfile::TempDir, task: &str, reason: &str) -> std::process::Output {
    let mut command = crate::harness::ext::wefton_command();
    command.args([
        "task",
        "close",
        task,
        "--force",
        "--waive-review",
        reason,
        "--actor",
        "human:test",
        "--project",
        PROJECT,
        "--data-dir",
        dir.path().to_str().unwrap(),
    ]);
    command.output().unwrap()
}

fn landed_tip(dir: &tempfile::TempDir, repo: &std::path::Path) -> String {
    let output = wefton_testkit::git::command()
        .args(["rev-parse", "HEAD"])
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(output.status.success());
    open_file_store(options(dir.path().into()))
        .update("projects", PROJECT, None, &mut |row| {
            row.fields
                .insert("repo".into(), text(repo.to_str().unwrap()));
            row.fields.insert("mainRef".into(), text("refs/heads/main"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// `task close --force --waive-review` on a
/// reported task with a running reviewer ends the reviewer's turn
/// first through the same withdraw-and-end call as a force cancel,
/// confirms the end, and only then takes the review copy away.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_force_waive_close_ends_the_running_reviewer() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    fixture(&dir, &worktree);
    let work = review_work(&dir);
    let tip = landed_tip(&dir, &work);
    let copy = make_copy(&dir, &work, WORKER);
    let store = project_store(&dir);
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("state".into(), text("REPORTED"));
            row.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            row.fields.insert("tip".into(), text(&tip));
            row.fields.insert("reviewerAgentId".into(), text(WORKER));
            row.fields
                .insert("reviewCopy".into(), attached_json(&copy, WORKER, 1));
            Ok(Some(row.clone()))
        })
        .unwrap();
    insert_message(&store, "msg-r", "task-1", WORKER, "INJECTED");
    let mut own = std::process::Command::new("sleep")
        .arg("120")
        .spawn()
        .unwrap();
    let own_pid = own.id();
    insert_running(
        &store,
        WORKER,
        "msg-r",
        "run-r",
        own_pid,
        started_ms(own_pid),
    );

    let output = force_waive_close(&dir, "task-1", "ship it");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "waive close failed: {stderr}");
    assert!(stdout.contains(" Done "), "{stdout}");
    assert!(stderr.contains("stopped turn run-r on"), "{stderr}");
    assert!(exited(&mut own), "the reviewer still runs");
    assert!(
        !copy.root_dir.exists(),
        "the review copy goes after the confirmed end"
    );
    let store = project_store(&dir);
    let task = store.get("tasks", "task-1").unwrap().unwrap();
    assert_eq!(task.fields.get("state"), Some(&text("DONE")));
    assert_eq!(task.fields.get("reviewCopy"), Some(&JsonValue::Null));
    let JsonValue::Object(waiver) = task.fields.get("reviewWaiver").unwrap() else {
        panic!("the waive close keeps its waiver");
    };
    assert_eq!(
        waiver.get("reason"),
        Some(&text("ship it")),
        "the waiver keeps its reason"
    );
    assert_eq!(waiver.get("by"), Some(&text("human:test")));
    assert_eq!(
        waiver.get("reportRevision"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1)))
    );
    assert_eq!(waiver.get("tip"), Some(&text(&tip)));
    let message = store.get("messages", "msg-r").unwrap().unwrap();
    assert_eq!(
        message.fields.get("delivery_state"),
        Some(&text("WITHDRAWN"))
    );
    let _ = own.wait();
}

/// When the reviewer's end cannot be
/// confirmed, the forced waive close still commits, but the review
/// copy stays on disk (the regular sweep takes it later) and one line
/// says so.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_force_waive_close_keeps_the_copy_of_an_unconfirmed_reviewer() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    fixture(&dir, &worktree);
    let work = review_work(&dir);
    let tip = landed_tip(&dir, &work);
    let copy = make_copy(&dir, &work, WORKER);
    let store = project_store(&dir);
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("state".into(), text("REPORTED"));
            row.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            row.fields.insert("tip".into(), text(&tip));
            row.fields
                .insert("reviewCopy".into(), attached_json(&copy, WORKER, 1));
            Ok(Some(row.clone()))
        })
        .unwrap();
    insert_message(&store, "msg-r", "task-1", WORKER, "INJECTED");
    insert_uncertain_starting(&store, WORKER, "msg-r", "run-r");

    let output = force_waive_close(&dir, "task-1", "ship it");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "waive close failed: {stderr}");
    assert!(stdout.contains(" Done "), "{stdout}");
    assert!(stderr.contains("not confirmed ended"), "{stderr}");
    assert!(stderr.contains("kept review copy"), "{stderr}");
    assert!(
        copy.root_dir.is_dir(),
        "the copy survives an unconfirmed reviewer"
    );
    let store = project_store(&dir);
    let task = store.get("tasks", "task-1").unwrap().unwrap();
    assert_eq!(task.fields.get("state"), Some(&text("DONE")));
    assert_eq!(task.fields.get("reviewCopy"), Some(&JsonValue::Null));
}

/// Killed between the commit and the finish, the
/// same command given again ends the orphaned turn instead of refusing
/// with `task_close_not_reported` — the row already reads DONE with
/// the waiver for the present report.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn real_iso_force_waive_close_retry_finishes_after_crash() {
    let dir = tempfile::tempdir().unwrap();
    let worktree = dir.path().join("worktrees").join(PROJECT).join("w1");
    std::fs::create_dir_all(&worktree).unwrap();
    fixture(&dir, &worktree);
    let tip = landed_tip(&dir, &review_work(&dir));
    // The committed crash state: the first close stored DONE with the
    // waiver and detached the copy, then died before the finish.
    let store = project_store(&dir);
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("state".into(), text("DONE"));
            row.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            row.fields.insert("tip".into(), text(&tip));
            row.fields.insert(
                "reviewWaiver".into(),
                JsonValue::Object(
                    [
                        ("reason".into(), text("ship it")),
                        ("by".into(), text("human:test")),
                        ("at".into(), text("2026-12-28T00:00:00Z")),
                        (
                            "reportRevision".into(),
                            JsonValue::Number(JsonNumber::Unsigned(1)),
                        ),
                        ("tip".into(), text(&tip)),
                    ]
                    .into(),
                ),
            );
            row.fields.insert("reviewCopy".into(), JsonValue::Null);
            Ok(Some(row.clone()))
        })
        .unwrap();
    insert_message(&store, "msg-r", "task-1", WORKER, "INJECTED");
    let mut own = std::process::Command::new("sleep")
        .arg("120")
        .spawn()
        .unwrap();
    let own_pid = own.id();
    insert_running(
        &store,
        WORKER,
        "msg-r",
        "run-r",
        own_pid,
        started_ms(own_pid),
    );

    let output = force_waive_close(&dir, "task-1", "ship it");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the retry finishes the waived task: {stderr}"
    );
    assert!(stdout.contains(" Done "), "{stdout}");
    assert!(stderr.contains("stopped turn run-r on"), "{stderr}");
    assert!(exited(&mut own), "the orphaned reviewer still runs");
    let store = project_store(&dir);
    let message = store.get("messages", "msg-r").unwrap().unwrap();
    assert_eq!(
        message.fields.get("delivery_state"),
        Some(&text("WITHDRAWN"))
    );
    assert!(
        store
            .get("runner-running", &format!("{PROJECT}:{WORKER}"))
            .unwrap()
            .is_none()
    );
    let _ = own.wait();
}
