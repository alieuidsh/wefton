use std::{collections::BTreeMap, time::Duration};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

const PROJECT: &str = "project_00000000000000000000000000000001";
const LEADER: &str = "agent_0000000000000000000000000000000a";
const WORKER: &str = "agent_0000000000000000000000000000000b";
const LEADER2: &str = "agent_0000000000000000000000000000000d";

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

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    open_file_store(options(dir.path().into()))
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    let store = project_store(&dir);
    for (id, role) in [(LEADER, "leader"), (WORKER, "worker")] {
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
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: "task-1".into(),
                fields: [
                    ("projectId".into(), text(PROJECT)),
                    ("state".into(), text("REPORTED")),
                ]
                .into(),
            },
        )
        .unwrap();
    dir
}

fn project_store(dir: &tempfile::TempDir) -> impl StorePort + use<> {
    let path = dir.path().join("projects").join(PROJECT);
    std::fs::create_dir_all(&path).unwrap();
    open_file_store(options(path))
}

/// A live leader lease for the fixture project, held by the named seat.
fn lease_live(dir: &tempfile::TempDir, holder: &str) {
    project_store(dir)
        .insert(
            "leases",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [
                    ("leaderId".into(), text(holder)),
                    ("expiresAt".into(), text("2999-01-01T00:00:00.000Z")),
                ]
                .into(),
            },
        )
        .unwrap();
}

/// An expired leader lease: the named seat led once, but leads no more.
fn lease_expired(dir: &tempfile::TempDir, holder: &str) {
    project_store(dir)
        .insert(
            "leases",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [
                    ("leaderId".into(), text(holder)),
                    ("expiresAt".into(), text("2001-01-01T00:00:00.000Z")),
                ]
                .into(),
            },
        )
        .unwrap();
}

/// A git repo for the fixture project, so `review promote` can resolve
/// main: promote refuses before any repo work, but it reads the main
/// commit first. Returns the main head for `--expect-main`.
fn attach_repo(dir: &tempfile::TempDir) -> String {
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("git runs");
        assert!(output.status.success(), "git {args:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    git(&["init", "-q", "--initial-branch=main"]);
    git(&[
        "-c",
        "user.email=t@t.invalid",
        "-c",
        "user.name=t",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "base",
    ]);
    let head = git(&["rev-parse", "HEAD"]);
    open_file_store(options(dir.path().into()))
        .update("projects", PROJECT, None, &mut |row| {
            row.fields
                .insert("repo".into(), text(repo.to_str().unwrap()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    head.trim().to_string()
}

/// A review policy for the fixture project, so `review promote` passes
/// the required-checks gate and reaches the hold it must print. Same
/// shape as the leadflow rig's policy.
fn attach_policy(dir: &tempfile::TempDir) {
    let review = JsonValue::Object(BTreeMap::from([
        ("mode".to_string(), text("t3-only")),
        (
            "max_rework_rounds".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(5)),
        ),
    ]));
    open_file_store(options(dir.path().into()))
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                JsonValue::Object(BTreeMap::from([("review".to_string(), review.clone())])),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
}

fn run(dir: &tempfile::TempDir, args: &[&str]) -> std::process::Output {
    let mut command = crate::harness::ext::wefton_command();
    command.args(args);
    command.args(["--data-dir", dir.path().to_str().unwrap()]);
    command.output().unwrap()
}

fn close(dir: &tempfile::TempDir, actor: &str) -> std::process::Output {
    close_with(dir, actor, &[])
}

fn close_with(dir: &tempfile::TempDir, actor: &str, extra: &[&str]) -> std::process::Output {
    let mut command = crate::harness::ext::wefton_command();
    command.args([
        "task",
        "close",
        "task-1",
        "--actor",
        actor,
        "--data-dir",
        dir.path().to_str().unwrap(),
    ]);
    command.args(extra);
    command.output().unwrap()
}

fn show(dir: &tempfile::TempDir, actor: &str) -> std::process::Output {
    let mut command = crate::harness::ext::wefton_command();
    command.args([
        "task",
        "show",
        "task-1",
        "--actor",
        actor,
        "--data-dir",
        dir.path().to_str().unwrap(),
    ]);
    command.output().unwrap()
}

fn attach_pass(dir: &tempfile::TempDir) {
    let tip = attach_repo(dir);
    let store = project_store(dir);
    store
        .update("tasks", "task-1", None, &mut |record| {
            let mut row = BTreeMap::new();
            row.insert("id".into(), text("r1"));
            row.insert("verdict".into(), text("PASS"));
            row.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            row.insert("reviewedOid".into(), text(&tip));
            record.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            record.fields.insert(
                "reviews".into(),
                JsonValue::Array(vec![JsonValue::Object(row)]),
            );
            record.fields.insert("tip".into(), text(&tip));
            Ok(Some(record.clone()))
        })
        .unwrap();
}

fn attach_needs_owner_loop(dir: &tempfile::TempDir) {
    project_store(dir)
        .insert(
            "review_fix_loops",
            &InsertRecord {
                id: "task-1".into(),
                fields: [("status".into(), text("needs_owner"))].into(),
            },
        )
        .unwrap();
}

fn task_state(dir: &tempfile::TempDir) -> Option<JsonValue> {
    project_store(dir)
        .get("tasks", "task-1")
        .unwrap()
        .unwrap()
        .fields
        .get("state")
        .cloned()
}

fn close_events(dir: &tempfile::TempDir) -> Vec<(String, JsonValue)> {
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: dir.path().join("audit.log"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: 5_000_000,
        },
    );
    audit
        .read_since(0, &mut |_| {})
        .unwrap()
        .into_iter()
        .filter(|record| record.action == "task.close")
        .map(|record| (record.actor, record.data))
        .collect()
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn close_reports_done_if_main_disappears_after_commit() {
    let dir = fixture();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(&repo)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&[
        "-c",
        "user.name=test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "--allow-empty",
        "-qm",
        "base",
    ]);
    open_file_store(options(dir.path().into()))
        .update("projects", PROJECT, None, &mut |row| {
            row.fields
                .insert("repo".into(), text(repo.to_str().unwrap()));
            row.fields.insert("mainRef".into(), text("refs/heads/main"));
            Ok(None)
        })
        .unwrap();
    set_tip_pass(&dir, &git_in(&repo, &["rev-parse", "HEAD"]));
    let pause = dir.path().join("pause");
    std::fs::create_dir(&pause).unwrap();
    let mut cmd = crate::harness::ext::wefton_command();
    cmd.args([
        "task",
        "close",
        "task-1",
        "--force",
        "--actor",
        "human:alex",
        "--data-dir",
    ])
    .arg(dir.path())
    .env("WEFTON_TEST_TASK_CLOSE_PAUSE", &pause)
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());
    let mut child = wefton_process::test_guard::ChildGuard::spawn(&mut cmd).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !pause.join("paused").exists() {
        assert!(
            child.try_wait().unwrap().is_none(),
            "close exited before its commit"
        );
        assert!(
            std::time::Instant::now() < deadline,
            "close did not reach its commit"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(task_state(&dir), Some(text("DONE")));
    git(&["branch", "-m", "main", "renamed"]);
    std::fs::write(pause.join("release"), b"go").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("merged=unknown"), "{stdout}");
    assert!(
        stdout.contains("set-main-branch") && stdout.contains("合併狀態未知"),
        "{stdout}"
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("next: wefton task show"));
    assert_eq!(task_state(&dir), Some(text("DONE")));
    assert_eq!(close_events(&dir).len(), 1);
    let inspected = show(&dir, "human:alex");
    assert!(
        inspected.status.success(),
        "{}",
        String::from_utf8_lossy(&inspected.stderr)
    );
    assert!(String::from_utf8_lossy(&inspected.stdout).contains("DONE"));
    assert_eq!(close_events(&dir).len(), 1);
}

fn assert_close_audited(dir: &tempfile::TempDir, actor: &str) {
    let events = close_events(dir);
    assert_eq!(events.len(), 1, "one task.close event");
    assert_eq!(events[0].0, actor);
    let JsonValue::Object(data) = &events[0].1 else {
        panic!("event data is an object");
    };
    assert_eq!(data.get("gate"), Some(&text("B6")));
    assert_eq!(data.get("actor"), Some(&text(actor)));
    assert_eq!(data.get("before"), Some(&text("REPORTED")));
    assert_eq!(data.get("after"), Some(&text("DONE")));
}

fn audit_actions(dir: &tempfile::TempDir) -> Vec<(String, String, JsonValue)> {
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: dir.path().join("audit.log"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: 5_000_000,
        },
    );
    audit
        .read_since(0, &mut |_| {})
        .unwrap()
        .into_iter()
        .map(|record| (record.action, record.actor, record.data))
        .collect()
}

#[test]
fn gag_show_model_claim_reads_no_task() {
    let dir = fixture();
    let output = show(&dir, "human:test");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = show(&dir, "model:atlas");
    assert!(!output.status.success(), "a bare model claim reads no task");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("Only a human or project leader may show this task"),
        "{stderr}"
    );
}

#[test]
fn gag_close_leader_agent_passes_and_audits() {
    let dir = fixture();
    attach_pass(&dir);
    let actor = format!("agent:{LEADER}");
    let output = close(&dir, &actor);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        stdout.contains("merged=true")
            && stdout.contains("work has reached main")
            && stdout.contains("工作已合併至 main"),
        "{stdout}"
    );
    assert_eq!(task_state(&dir), Some(text("DONE")));
    assert_close_audited(&dir, &actor);
}

#[test]
fn gag_close_unreviewed_refused_with_stable_reason() {
    let dir = fixture();
    let output = close(&dir, "human:test");
    assert!(!output.status.success(), "unreviewed close must fail");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("task_close_review_required"),
        "refusal carries the stable reason: {stderr}"
    );
    assert!(
        stderr.contains("task-1")
            && stderr.contains("review state: none")
            && stderr.contains("review assign")
            && stderr.contains("review verify")
            && stderr.contains("任務 task-1 已回報")
            && stderr.contains("審查狀態"),
        "refusal names the task, the review state and the next command in both languages: {stderr}"
    );
    assert_eq!(task_state(&dir), Some(text("REPORTED")));
    let actions = audit_actions(&dir);
    assert!(
        !actions.iter().any(|(action, _, _)| action == "task.close"),
        "no task.close event on refusal"
    );
    let refused: Vec<_> = actions
        .iter()
        .filter(|(action, _, _)| *action == "task.close.refused")
        .collect();
    assert_eq!(refused.len(), 1, "exactly one refusal audit line");
    assert_eq!(refused[0].1, "human:test");
    let JsonValue::Object(data) = &refused[0].2 else {
        panic!("missing refusal audit data");
    };
    assert_eq!(
        data.get("taskId"),
        Some(&text("task-1")),
        "refusal audit names the task"
    );
    assert_eq!(
        data.get("reason"),
        Some(&text("task_close_review_required")),
        "refusal audit reason"
    );
}

#[test]
fn gag_close_escalated_without_pass_or_waiver_refused() {
    let dir = fixture();
    attach_needs_owner_loop(&dir);
    let output = close(&dir, "human:test");
    assert!(
        !output.status.success(),
        "escalated close without a waiver must fail"
    );
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("task_close_review_required"),
        "escalated refusal carries the stable reason: {stderr}"
    );
    assert_eq!(task_state(&dir), Some(text("REPORTED")));
    let actions = audit_actions(&dir);
    assert!(
        !actions.iter().any(|(action, _, _)| action == "task.close"),
        "no task.close event on escalated refusal"
    );
}

#[test]
fn gag_close_escalated_with_leader_waiver_closes() {
    let dir = fixture();
    // The waiving leader holds the living lease (a bare
    // leader role no longer waives).
    lease_live(&dir, LEADER);
    attach_needs_owner_loop(&dir);
    let actor = format!("agent:{LEADER}");
    let output = close_with(
        &dir,
        &actor,
        &["--waive-review", "owner accepts after escalation"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(task_state(&dir), Some(text("DONE")));
    let actions = audit_actions(&dir);
    let waived: Vec<_> = actions
        .iter()
        .filter(|(action, _, _)| *action == "task.close.waive")
        .collect();
    assert_eq!(waived.len(), 1, "one waiver audit record");
    let JsonValue::Object(data) = &waived[0].2 else {
        panic!("missing waiver audit data");
    };
    assert_eq!(
        data.get("waiveReason"),
        Some(&text("owner accepts after escalation")),
        "waiver audit carries the reason"
    );
}

#[test]
fn gag_close_waive_by_leader_closes_and_audits() {
    let dir = fixture();
    // The waiving leader holds the living lease (a bare
    // leader role no longer waives).
    lease_live(&dir, LEADER);
    let actor = format!("agent:{LEADER}");
    let output = close_with(&dir, &actor, &["--waive-review", "ship it"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(task_state(&dir), Some(text("DONE")));
    let actions = audit_actions(&dir);
    let waived: Vec<_> = actions
        .iter()
        .filter(|(action, _, _)| *action == "task.close.waive")
        .collect();
    assert_eq!(waived.len(), 1, "one waiver audit record");
    assert_eq!(waived[0].1, actor, "waiver audit carries the actor");
    let JsonValue::Object(data) = &waived[0].2 else {
        panic!("missing waiver audit data");
    };
    assert_eq!(
        data.get("waiveReason"),
        Some(&text("ship it")),
        "waiver audit carries the reason"
    );
    assert!(
        actions.iter().any(|(action, _, _)| *action == "task.close"),
        "the waived close still audits task.close"
    );
}

#[test]
fn gag_close_waive_by_worker_refused() {
    let dir = fixture();
    let actor = format!("agent:{WORKER}");
    let output = close_with(&dir, &actor, &["--waive-review", "ship it"]);
    assert!(!output.status.success(), "worker waiver must fail");
    assert_eq!(task_state(&dir), Some(text("REPORTED")));
    let actions = audit_actions(&dir);
    assert!(
        actions.iter().all(|(action, _, _)| *action != "task.close"),
        "no task.close event on worker waiver"
    );
}

#[test]
fn gag_close_force_cancel_still_works() {
    let dir = fixture();
    project_store(&dir)
        .insert(
            "tasks",
            &InsertRecord {
                id: "task-2".into(),
                fields: [
                    ("projectId".into(), text(PROJECT)),
                    ("state".into(), text("ASSIGNED")),
                ]
                .into(),
            },
        )
        .unwrap();
    let output = crate::harness::ext::wefton_command()
        .args([
            "task",
            "close",
            "task-2",
            "--force",
            "--actor",
            "human:alex",
            "--data-dir",
            dir.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        stdout.contains("merged=false"),
        "cancelled close carries merged=false: {stdout}"
    );
    assert!(
        stdout.contains("closed as cancelled; nothing to merge")
            && stdout.contains("已取消關閉；無需合併"),
        "cancelled close says nothing is merged in both languages: {stdout}"
    );
    let state = project_store(&dir)
        .get("tasks", "task-2")
        .unwrap()
        .unwrap()
        .fields
        .get("state")
        .cloned();
    assert_eq!(state, Some(text("CANCELLED")));
}

#[cfg(target_os = "linux")]
#[test]
fn mcp_task_close_dispatches_with_selected_context_and_audits() {
    use std::io::Write;
    use std::process::Stdio;

    let dir = fixture();
    attach_pass(&dir);
    let other = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("context.json"), r#"{"actor":"human:test"}"#).unwrap();
    let call = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "task",
            "arguments": {"args": ["close", "task-1", "--data-dir", dir.path()]}
        }
    });
    let mut child = crate::harness::ext::wefton_command()
        .args(["mcp", "--data-dir"])
        .arg(other.path())
        .env_remove("WEFTON_ACTOR")
        .env_remove("WEFTON_AGENT_ID")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{call}").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let frame: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(frame["id"], 1);
    assert_eq!(frame["result"]["isError"], false, "{frame}");
    assert_eq!(task_state(&dir), Some(text("DONE")));
    assert_close_audited(&dir, "human:test");
}

#[test]
fn gag_close_worker_agent_refused() {
    let dir = fixture();
    for actor in [
        format!("agent:{WORKER}"),
        "agent:agent_0000000000000000000000000000000c".to_string(),
    ] {
        let output = close(&dir, &actor);
        assert!(!output.status.success(), "{actor} refused");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("human or authorized leader"),
            "{actor}: {stderr}"
        );
        assert_eq!(task_state(&dir), Some(text("REPORTED")));
    }
    assert!(close_events(&dir).is_empty(), "no close event");
}

#[test]
fn gag_close_human_still_passes_and_audits() {
    let dir = fixture();
    attach_pass(&dir);
    let output = close(&dir, "human:test");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(task_state(&dir), Some(text("DONE")));
    assert_close_audited(&dir, "human:test");
}

#[test]
fn gag_close_unknown_project_flag_names_flag_and_keeps_state() {
    // `--project` is a known flag on task close: the project it names is
    // resolved, and an unknown one is refused with its reason.
    let dir = fixture();
    let output = close_with(
        &dir,
        "human:alex",
        &["--project", "project_99999999999999999999999999999999"],
    );
    assert!(
        !output.status.success(),
        "unknown project must exit non-zero"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("project not found"), "{stderr}");
    assert!(stderr.contains("找不到專案"), "{stderr}");
    assert_eq!(task_state(&dir), Some(text("REPORTED")));
    assert!(close_events(&dir).is_empty(), "no close event");
    // The known project is accepted: the close runs into the review
    // check, not into a flag error.
    let output = close_with(&dir, "human:alex", &["--project", PROJECT]);
    assert!(!output.status.success(), "no fresh PASS review");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("unknown flag"), "{stderr}");
    assert!(stderr.contains("task_close_review_required"), "{stderr}");
    assert_eq!(task_state(&dir), Some(text("REPORTED")));
}

#[test]
fn gag_close_redirects_plain_artifact_and_check_to_report() {
    let dir = fixture();
    attach_pass(&dir);
    let output = crate::harness::ext::wefton_command()
        .args([
            "task",
            "close",
            "task-1",
            "--artifact",
            "x",
            "--check",
            "y",
            "--actor",
            "human:alex",
            "--data-dir",
            dir.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        !output.status.success()
            && String::from_utf8_lossy(&output.stderr)
                .contains("Use wefton task report for --artifact"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(task_state(&dir), Some(text("REPORTED")));
}

#[test]
fn gag_close_redirects_equals_artifact_and_check_to_report() {
    for flag in ["--artifact=x", "--check=y"] {
        let dir = fixture();
        let output = crate::harness::ext::wefton_command()
            .args([
                "task",
                "close",
                "task-1",
                flag,
                "--actor",
                "human:alex",
                "--data-dir",
                dir.path().to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{flag} must exit non-zero");
        let stderr = String::from_utf8_lossy(&output.stderr);
        let name = flag.split_once('=').unwrap().0;
        assert!(
            stderr.contains(&format!("Use wefton task report for {name}")),
            "{flag}: {stderr}"
        );
        assert_eq!(task_state(&dir), Some(text("REPORTED")));
    }
}

fn insert_assigned(dir: &tempfile::TempDir) {
    project_store(dir)
        .insert(
            "tasks",
            &InsertRecord {
                id: "task-assigned".into(),
                fields: [
                    ("projectId".into(), text(PROJECT)),
                    ("state".into(), text("ASSIGNED")),
                ]
                .into(),
            },
        )
        .unwrap();
}

fn assigned_state(dir: &tempfile::TempDir) -> Option<JsonValue> {
    project_store(dir)
        .get("tasks", "task-assigned")
        .unwrap()
        .unwrap()
        .fields
        .get("state")
        .cloned()
}

#[test]
fn p02_close_assigned_without_force_names_real_verbs_only() {
    let dir = fixture();
    insert_assigned(&dir);
    let output = crate::harness::ext::wefton_command()
        .args([
            "task",
            "close",
            "task-assigned",
            "--actor",
            "human:test",
            "--data-dir",
            dir.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!output.status.success(), "close must be refused");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("task-assigned is ASSIGNED"),
        "names id and state: {stderr}"
    );
    assert!(
        stderr.contains("close is only for REPORTED tasks"),
        "keeps the gate: {stderr}"
    );
    assert!(
        stderr.contains("--force") && stderr.contains("task report"),
        "names only real verbs: {stderr}"
    );
    assert!(
        !stderr.contains("task cancel"),
        "must not name a missing verb: {stderr}"
    );
    assert!(
        stderr.contains("僅適用於 REPORTED"),
        "zh-TW twin keeps the gate: {stderr}"
    );
    assert_eq!(assigned_state(&dir), Some(text("ASSIGNED")));
    assert!(close_events(&dir).is_empty(), "no close event");
}

#[test]
fn p02_close_assigned_with_force_cancels() {
    let dir = fixture();
    insert_assigned(&dir);
    let output = crate::harness::ext::wefton_command()
        .args([
            "task",
            "close",
            "task-assigned",
            "--force",
            "--actor",
            "human:test",
            "--data-dir",
            dir.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(assigned_state(&dir), Some(text("CANCELLED")));
}

#[test]
fn p02_task_cancel_is_unknown_subcommand() {
    let dir = fixture();
    let output = crate::harness::ext::wefton_command()
        .args([
            "task",
            "cancel",
            "task-1",
            "--actor",
            "human:test",
            "--data-dir",
            dir.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!output.status.success(), "cancel must exit non-zero");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("unknown or missing task subcommand"),
        "{stderr}"
    );
    // The plain form lists the valid words, read from the same
    // catalog the code reads, so a new word is covered by itself.
    let words: Vec<&str> = wefton_feature_ports::commands::catalog::GROUPS
        .iter()
        .find(|group| group.group == "task")
        .map(|group| group.words.to_vec())
        .expect("task group in the catalog");
    for word in words {
        assert!(
            stderr.contains(word),
            "valid word {word:?} missing in {stderr}"
        );
    }
    assert_eq!(task_state(&dir), Some(text("REPORTED")));
}

#[test]
fn p02_task_help_lists_only_close_and_report() {
    let dir = fixture();
    let output = crate::harness::ext::wefton_command()
        .args(["task", "--help", "--data-dir", dir.path().to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("task close"), "lists close: {stdout}");
    assert!(stdout.contains("task report"), "lists report: {stdout}");
    assert!(!stdout.contains("cancel"), "no phantom verb: {stdout}");
}

#[test]
fn gag_close_malformed_actor_keeps_usage_refusal() {
    let dir = fixture();
    let output = close(&dir, "robot:x");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("task close requires --actor agent:<leader>|human:<name>"),
        "{stderr}"
    );
}

#[test]
fn gag_drop_done_is_refused_with_reason_and_keeps_state() {
    let dir = fixture();
    attach_pass(&dir);
    let closed = close(&dir, "human:test");
    assert!(
        closed.status.success(),
        "{}",
        String::from_utf8_lossy(&closed.stderr)
    );
    assert_eq!(task_state(&dir), Some(text("DONE")));
    let output = close_with(
        &dir,
        "human:test",
        &["--drop", "--reason", "second thoughts"],
    );
    assert!(!output.status.success(), "drop of DONE must exit non-zero");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("task_drop_refused_done"), "{stderr}");
    assert!(stderr.contains("無法捨棄"), "{stderr}");
    assert_eq!(task_state(&dir), Some(text("DONE")));
}

#[test]
fn gag_drop_twice_answers_already_closed() {
    let dir = fixture();
    let first = close_with(
        &dir,
        "human:test",
        &["--drop", "--reason", "no longer wanted"],
    );
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(task_state(&dir), Some(text("CANCELLED")));
    let second = close_with(&dir, "human:test", &["--drop", "--reason", "again"]);
    assert!(
        second.status.success(),
        "second drop succeeds: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    let stdout = String::from_utf8_lossy(&second.stdout);
    assert!(stdout.contains("already closed"), "{stdout}");
    assert!(stdout.contains("已關閉"), "{stdout}");
    assert_eq!(task_state(&dir), Some(text("CANCELLED")));
}

#[test]
fn gag_drop_failed_answers_already_closed() {
    let dir = fixture();
    project_store(&dir)
        .update("tasks", "task-1", None, &mut |record| {
            record.fields.insert("state".into(), text("FAILED"));
            Ok(Some(record.clone()))
        })
        .unwrap();
    let output = close_with(&dir, "human:test", &["--drop", "--reason", "cleanup"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("already closed"), "{stdout}");
    assert!(stdout.contains("FAILED"), "{stdout}");
    assert_eq!(task_state(&dir), Some(text("FAILED")));
}

fn close_task_with(
    dir: &tempfile::TempDir,
    actor: &str,
    task: &str,
    extra: &[&str],
) -> std::process::Output {
    let mut command = crate::harness::ext::wefton_command();
    command.args([
        "task",
        "close",
        task,
        "--actor",
        actor,
        "--data-dir",
        dir.path().to_str().unwrap(),
    ]);
    command.args(extra);
    command.output().unwrap()
}

fn show_task(dir: &tempfile::TempDir, actor: &str, task: &str) -> std::process::Output {
    let mut command = crate::harness::ext::wefton_command();
    command.args([
        "task",
        "show",
        task,
        "--actor",
        actor,
        "--data-dir",
        dir.path().to_str().unwrap(),
    ]);
    command.output().unwrap()
}

fn run_words(dir: &tempfile::TempDir, words: &[String]) -> std::process::Output {
    let mut command = crate::harness::ext::wefton_command();
    command.args(words.iter().skip(1));
    command.args(["--data-dir", dir.path().to_str().unwrap()]);
    command.output().unwrap()
}

fn insert_task(dir: &tempfile::TempDir, id: &str, state: &str, assignee: &str) {
    project_store(dir)
        .insert(
            "tasks",
            &InsertRecord {
                id: id.into(),
                fields: [
                    ("projectId".into(), text(PROJECT)),
                    ("state".into(), text(state)),
                    ("assignee".into(), text(assignee)),
                ]
                .into(),
            },
        )
        .unwrap();
}

fn insert_message(
    dir: &tempfile::TempDir,
    id: &str,
    seq: u64,
    task: &str,
    from: &str,
    to: &str,
    body: &str,
) {
    project_store(dir)
        .insert(
            "messages",
            &InsertRecord {
                id: id.into(),
                fields: [
                    ("project_id".into(), text(PROJECT)),
                    ("task_id".into(), text(task)),
                    ("from".into(), text(from)),
                    ("to".into(), text(to)),
                    ("delivery_state".into(), text("QUEUED")),
                    ("seq".into(), JsonValue::Number(JsonNumber::Unsigned(seq))),
                    (
                        "body".into(),
                        JsonValue::Object([("text".into(), text(body))].into_iter().collect()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
}

fn seed_notices(dir: &tempfile::TempDir, notices: Vec<wefton_state_ports::leader_inbox::Notice>) {
    // The inbox row is one payload string of `{pending, overflow}`; a
    // plain insert seeds it, where an audited commit of the inbox
    // change alone is refused without its originating event.
    let count = notices.len();
    let pending: Vec<serde_json::Value> = notices
        .iter()
        .map(|notice| serde_json::to_value(notice).expect("notice json"))
        .collect();
    let payload = serde_json::json!({
        "pending": pending,
        "overflow": 0,
    });
    project_store(dir)
        .insert(
            "leader-inbox",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [("payload".into(), text(&payload.to_string()))].into(),
            },
        )
        .unwrap();
    assert_eq!(
        pending_notice_ids(dir).len(),
        count,
        "the seeded inbox reads back"
    );
}

fn pending_notice_ids(dir: &tempfile::TempDir) -> std::collections::BTreeSet<String> {
    let store = project_store(dir);
    wefton_state_ports::leader_inbox::peek(&store, PROJECT)
        .0
        .into_iter()
        .map(|notice| notice.id)
        .collect()
}

fn task_row(dir: &tempfile::TempDir, id: &str) -> BTreeMap<String, JsonValue> {
    project_store(dir)
        .get("tasks", id)
        .unwrap()
        .unwrap_or_else(|| panic!("task {id} exists"))
        .fields
}

/// Every leader-inbox notice kind the program writes.
const NOTICE_KINDS: [&str; 15] = [
    "turn_not_started",
    "runner_stopped",
    "waiting_on_human",
    "runner_round_failed",
    "restart_limit",
    "loopguard_stalled",
    "loopguard_hop_limit",
    "stall_notice",
    "stall_detected",
    "timer_alert",
    "consumption_reminder",
    "promoted_unchecked",
    "promoted_note",
    "recovery.hold",
    "carried_words_more",
];

/// Dropping a task ends only the notices of THIS task — by its id,
/// or, for a notice that names only a message, by the task of that
/// message — never by the agent alone. Undelivered words survive both. Two tasks of one seat; every
/// notice below has the production builder's own shape (id, kind,
/// agent, text): kinds whose production shape names the task or one
/// of its messages end with their task, and kinds whose production
/// shape names neither stay as decoys.
#[test]
fn drop_ends_only_the_dropped_tasks_notices() {
    use wefton_state_ports::leader_inbox::Notice;
    let dir = fixture();
    const A: &str = "task_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "task_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    insert_task(&dir, A, "REPORTED", WORKER);
    insert_task(&dir, B, "IN_PROGRESS", WORKER);
    insert_message(&dir, "ma1aaaaa", 1, A, "lead-1", WORKER, "word for A");
    insert_message(&dir, "mb1bbbbb", 2, B, "lead-1", WORKER, "word for B");
    // The review timer alert below names A's live review request.
    project_store(&dir)
        .update("tasks", A, None, &mut |row| {
            row.fields
                .insert("reviewRequestMessageId".into(), text("ma1aaaaa"));
            Ok(None)
        })
        .unwrap();
    let mut about_a = Vec::new();
    let mut about_b = Vec::new();
    let mut notices: Vec<Notice> = Vec::new();
    let mut push = |notice: Notice, ids: &mut Vec<String>| {
        ids.push(notice.id.clone());
        notices.push(notice);
    };
    let digest32 = |text: &str| wefton_foundation::sha256_hex(text.as_bytes())[..32].to_string();
    for (task, msg, side, ids) in [
        (A, "ma1aaaaa", "a", &mut about_a),
        (B, "mb1bbbbb", "b", &mut about_b),
    ] {
        // runner_svc/wake.rs not_started_notice: the waiting message and
        // the seat, never the task. Cause "busy" carries no hint.
        push(
            Notice {
                id: format!("turn-not-started:{WORKER}:{msg}:9:{}", digest32("busy")),
                kind: "turn_not_started".into(),
                agent: WORKER.into(),
                text: format!(
                    "message {msg} to {WORKER} is still waiting, nothing was sent: busy / 訊息 {msg}（代理 {WORKER}）仍在等待，尚未送出任何內容：busy"
                ),
                at_ms: 1,
            },
            ids,
        );
        // runner_svc/board.rs notify_waiting_on_human: the task in the
        // id and the text.
        push(
            Notice {
                id: format!("waiting-on-human:{task}:2"),
                kind: "waiting_on_human".into(),
                agent: "system:runner".into(),
                text: format!(
                    "waiting_on_human: Task {task} waits on a worker BLOCKER/PARTIAL reply (revision 2): BLOCKER: need a decision / 任務 {task} 正在等待工作者的 BLOCKER/PARTIAL 回覆（版本 2）：BLOCKER: need a decision"
                ),
                at_ms: 1,
            },
            ids,
        );
        // task_lifecycle/loopguard park_notice, both reasons: the task
        // in the id and the text, to the assignee.
        for (kind, reason) in [
            (
                "loopguard_stalled",
                wefton_messages::task_lifecycle::loopguard::REASON_NO_PROGRESS,
            ),
            (
                "loopguard_hop_limit",
                wefton_messages::task_lifecycle::loopguard::REASON_HOP_LIMIT,
            ),
        ] {
            let (id, text) =
                wefton_messages::task_lifecycle::loopguard::park_notice(task, reason, 2, 4);
            push(
                Notice {
                    id,
                    kind: kind.into(),
                    agent: WORKER.into(),
                    text,
                    at_ms: 1,
                },
                ids,
            );
        }
        // runner_svc/stall.rs stall_prompt, noticed from
        // watchdog.rs publish_stall: the task in the text.
        push(
            Notice {
                id: format!("stall:dispatch-{side}-1:3:start"),
                kind: "stall_detected".into(),
                agent: WORKER.into(),
                text: format!(
                    "stall_detected: Dispatch dispatch-{side}-1 generation 3 (task: {task}) has stalled. Check its status and coordinate the next action. / 偵測到工作停滯。請確認狀態並協調後續處理。"
                ),
                at_ms: 1,
            },
            ids,
        );
        // runner_svc/timers.rs message_text: the queued message.
        push(
            Notice {
                id: format!("message:{msg}:15"),
                kind: "timer_alert".into(),
                agent: WORKER.into(),
                text: format!(
                    "Timers: message {msg} from lead-1 to {WORKER} sits QUEUED unconsumed for at least 15 min (alert step 15 min). Inspect with `wefton runner status --project {PROJECT}` / 定時器：訊息 {msg}（發送者 lead-1，接收者 {WORKER}）已在佇列中至少 15 分鐘無人處理（告警級別 15 分鐘）。請用 `wefton runner status --project {PROJECT}` 查看"
                ),
                at_ms: 1,
            },
            ids,
        );
        // A timer alert whose cause is gone is gone, so each side plants
        // the kind its task still waits for: A (REPORTED) a review
        // request, B (IN_PROGRESS) a rework request.
        if side == "a" {
            // runner_svc/timers.rs review_text: the task and its request.
            let clear = format!(
                "wefton review record --task {task} --verdict PASS|FAIL --reviewer {WORKER} --request {msg}"
            );
            push(
                Notice {
                    id: format!("review_request:{msg}:15"),
                    kind: "timer_alert".into(),
                    agent: WORKER.into(),
                    text: format!(
                        "Timers: review request {msg} for task {task} to reviewer {WORKER} is unconsumed for at least 15 min (alert step 15 min). Clear with one command: `{clear}` / 定時器：審查請求 {msg}（任務 {task}，審查者 {WORKER}）已至少 15 分鐘無人處理（告警級別 15 分鐘）。請用一行命令清除：`{clear}`"
                    ),
                    at_ms: 1,
                },
                ids,
            );
        } else {
            // runner_svc/timers.rs rework_text: the task and its request.
            push(
                Notice {
                    id: format!("rework_request:{msg}:15"),
                    kind: "timer_alert".into(),
                    agent: WORKER.into(),
                    text: format!(
                        "Timers: rework request {msg} for task {task} (round 1) to worker {WORKER} is unanswered for at least 15 min (alert step 15 min). Inspect with `wefton runner status --project {PROJECT}` / 定時器：重做請求 {msg}（任務 {task}，第 1 輪，工作者 {WORKER}）已至少 15 分鐘無回應（告警級別 15 分鐘）。請用 `wefton runner status --project {PROJECT}` 查看"
                    ),
                    at_ms: 1,
                },
                ids,
            );
        }
        // runner_svc/timers.rs consumption_round: the task in the text.
        push(
            Notice {
                id: format!("consumption:result-{side}-1:1"),
                kind: "consumption_reminder".into(),
                agent: "system:runner".into(),
                text: format!(
                    "consumption_reminder: Result result-{side}-1 for task {task} revision 1 is awaiting disposition. Review it with result ack or act on the task. / 結果仍待處置。請檢視結果並確認處理方式。"
                ),
                at_ms: 1,
            },
            ids,
        );
        // task_message leftover_words_notice / recovery_settlement: names task and request.
        push(
            Notice {
                id: format!("carried-words-more:{msg}"),
                kind: "carried_words_more".into(),
                agent: WORKER.into(),
                text: format!(
                    "{WORKER} on {task} has not got 2 more word(s) of the leader yet; the next message brings them / {WORKER}（任務 {task}）尚有 2 則領導者指示未收到；下一則訊息會一併帶上"
                ),
                at_ms: 1,
            },
            ids,
        );
        // n01_integrate_promote.rs: the promoted tasks in the text.
        // Two batches: the production id names the batch, so two
        // notices never share one.
        for (kind, batch) in [
            ("promoted_unchecked", format!("batch-{side}-1")),
            ("promoted_note", format!("batch-{side}-2")),
        ] {
            push(
                Notice {
                    id: format!("promoted-unchecked:{batch}"),
                    kind: kind.into(),
                    agent: String::new(),
                    text: format!("Task {task} / 任務 {task}: promoted without checks"),
                    at_ms: 1,
                },
                ids,
            );
        }
    }
    // Decoys in production shape: they name neither task nor message,
    // so neither drop ends them.
    let mut decoys = Vec::new();
    // runner_svc.rs note_stopped: the runner, never a task.
    decoys.push(Notice {
        id: "runner-stopped:7".into(),
        kind: "runner_stopped".into(),
        agent: "system:runner".into(),
        text: format!(
            "work is waiting, but human:test stopped the runner; it stays stopped until it is started: wefton runner start --project {PROJECT} / 有工作在等待，但 human:test 已停止執行器；啟動前維持停止：wefton runner start --project {PROJECT}"
        ),
        at_ms: 1,
    });
    // runner_svc/daemon.rs round failure: the error, never a task.
    decoys.push(Notice {
        id: format!("runner-round-failed:{}", digest32("boom")),
        kind: "runner_round_failed".into(),
        agent: "system:runner".into(),
        text: "a runner round failed and will be tried again: boom / 執行器有一輪失敗，稍後會重試：boom"
            .into(),
        at_ms: 1,
    });
    // runner_svc/daemon.rs restart limit: a fixed line, never a task.
    decoys.push(Notice {
        id: format!("runner-restart-limit:{PROJECT}:9"),
        kind: "restart_limit".into(),
        agent: "system:runner".into(),
        text: "restart_limit: The runner exhausted its restart limit. / 執行器已達重啟次數上限。"
            .into(),
        at_ms: 1,
    });
    // runner_svc/stall.rs idle notice: the seat alone, never a task.
    decoys.push(Notice {
        id: format!("stall:{WORKER}:4242:1700000000000"),
        kind: "stall_notice".into(),
        agent: WORKER.into(),
        text: format!(
            "stall_notice: Agent {WORKER} has stalled (5 min idle). It will be stopped automatically at 60 min idle (about 55 min from now) unless it wakes; to stop it earlier, run `wefton session stop --agent {WORKER}` / 代理 {WORKER} 的工作階段已停滯（已 5 分鐘無活動）。它會在閒置滿 60 分鐘時自動停止（約 55 分鐘後），除非它先醒來；要提早停止，請執行 `wefton session stop --agent {WORKER}`。"
        ),
        at_ms: 1,
    });
    // sessions recovery_provider.rs save_hold: the work and the reason,
    // never a task.
    decoys.push(Notice {
        id: "hold:2:attempt-a1".into(),
        kind: "recovery.hold".into(),
        agent: "system:recovery".into(),
        text: format!(
            "attempt-a1 recovery_evidence_missing {}",
            wefton_sessions::sessions::recovery_provider::recovery_line(
                "recovery_evidence_missing"
            )
        ),
        at_ms: 1,
    });
    let mut kinds: Vec<&str> = notices
        .iter()
        .chain(decoys.iter())
        .map(|notice| notice.kind.as_str())
        .collect();
    kinds.sort();
    kinds.dedup();
    let mut wanted: Vec<&str> = NOTICE_KINDS.to_vec();
    wanted.sort();
    assert_eq!(kinds, wanted, "every production kind is covered");
    let decoy_ids: Vec<String> = decoys.iter().map(|notice| notice.id.clone()).collect();
    notices.extend(decoys);
    seed_notices(&dir, notices);
    let output = close_task_with(
        &dir,
        "human:test",
        A,
        &["--drop", "--reason", "round three"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        task_row(&dir, A).get("state"),
        Some(&text("CANCELLED")),
        "the dropped task is cancelled"
    );
    assert_eq!(
        task_row(&dir, B).get("state"),
        Some(&text("IN_PROGRESS")),
        "the other task of the same seat is untouched"
    );
    let pending = pending_notice_ids(&dir);
    for id in &about_a {
        if id.starts_with("carried-words-more:") {
            assert!(pending.contains(id), "the undelivered words {id} must stay");
            continue;
        }
        assert!(
            !pending.contains(id),
            "the dropped task's notice {id} must end"
        );
    }
    for id in about_b.iter().chain(decoy_ids.iter()) {
        assert!(
            pending.contains(id),
            "the other task's notice {id} must stay"
        );
    }
}

/// The exhausted step's printed commands
/// work when they are typed in that order — create, then drop the old
/// one — through the installed program. The new task is made WITHOUT
/// `--depends-on` the exhausted one, so it never waits on it and never
/// dies with it.
#[test]
fn exhausted_rounds_printed_create_then_drop_work_in_order() {
    let dir = fixture();
    project_store(&dir)
        .insert(
            "review_fix_loops",
            &InsertRecord {
                id: "task-1".into(),
                fields: [
                    ("task_id".into(), text("task-1")),
                    ("status".into(), text("needs_owner")),
                    ("limit".into(), JsonValue::Number(JsonNumber::Unsigned(6))),
                    ("charged".into(), JsonValue::Number(JsonNumber::Unsigned(6))),
                    (
                        "base_round".into(),
                        JsonValue::Number(JsonNumber::Unsigned(0)),
                    ),
                    (
                        "leaderOpenedRounds".into(),
                        JsonValue::Array(vec![
                            JsonValue::Number(JsonNumber::Unsigned(4)),
                            JsonValue::Number(JsonNumber::Unsigned(5)),
                            JsonValue::Number(JsonNumber::Unsigned(6)),
                        ]),
                    ),
                    ("owner_notice_emitted".into(), JsonValue::Bool(true)),
                ]
                .into(),
            },
        )
        .unwrap();
    let show = show_task(&dir, "human:test", "task-1");
    assert!(
        show.status.success(),
        "show: {}",
        String::from_utf8_lossy(&show.stderr)
    );
    let shown = format!(
        "{}\n{}",
        String::from_utf8_lossy(&show.stdout),
        String::from_utf8_lossy(&show.stderr)
    );
    assert!(
        shown.contains("no more are left"),
        "show names the exhausted step: {shown}"
    );
    assert!(
        !shown.contains("unheardLeaderWords"),
        "no unheard words, no new field: {shown}"
    );
    let create = shown
        .split('`')
        .find(|part| part.starts_with("wefton task create "))
        .unwrap_or_else(|| panic!("the step prints the create command: {shown}"))
        .to_owned();
    let drop = shown
        .split('`')
        .find(|part| part.starts_with("wefton task close "))
        .unwrap_or_else(|| panic!("the step prints the drop command: {shown}"))
        .to_owned();
    assert!(
        !create.contains("--depends-on"),
        "the new task must not wait on the exhausted one: {create}"
    );
    // Create first: the `<brief-file>` placeholder takes a real brief.
    let brief = dir.path().join("brief-new.txt");
    std::fs::write(&brief, "goal: again\nacceptance: done\nconstraints: none\n").unwrap();
    let words: Vec<String> = create
        .split_whitespace()
        .map(|word| {
            if word == "<brief-file>" {
                brief.display().to_string()
            } else {
                word.to_string()
            }
        })
        .collect();
    let created = run_words(&dir, &words);
    assert!(
        created.status.success(),
        "printed create: {}",
        String::from_utf8_lossy(&created.stderr)
    );
    let new_task = String::from_utf8_lossy(&created.stdout)
        .split_whitespace()
        .find(|word| word.starts_with("task_"))
        .expect("the new task id")
        .to_owned();
    assert_eq!(
        task_row(&dir, &new_task).get("state"),
        Some(&text("READY")),
        "the new task waits on nothing"
    );
    assert!(
        task_row(&dir, &new_task)
            .get("dependencies")
            .is_none_or(|deps| *deps == JsonValue::Array(Vec::new())),
        "the new task depends on nothing"
    );
    // Then drop the old one: the new task lives on.
    let dropped = run_words(
        &dir,
        &drop
            .split_whitespace()
            .map(str::to_string)
            .collect::<Vec<_>>(),
    );
    assert!(
        dropped.status.success(),
        "printed drop: {}",
        String::from_utf8_lossy(&dropped.stderr)
    );
    assert_eq!(task_state(&dir), Some(text("CANCELLED")));
    assert_eq!(
        task_row(&dir, &new_task).get("state"),
        Some(&text("READY")),
        "the new task survives the drop of the old one"
    );
}

/// `task show` carries the seats'
/// unheard words in full on the shown row — the command a cut carry
/// names. It runs as the leader, and for a human caller too; each
/// word is labeled with the seat that has not heard it.
#[test]
fn task_show_prints_the_seats_unheard_words_in_full() {
    let dir = fixture();
    project_store(&dir)
        .insert(
            "leader-record",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [("leaderId".into(), text(LEADER))].into(),
            },
        )
        .unwrap();
    project_store(&dir)
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("assignee".into(), text(WORKER));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let long = format!("longshow-{}", "s".repeat(2100));
    let pstore = project_store(&dir);
    for (id, seq, body) in [
        ("w0start1", 1, "start it"),
        ("w1short1", 2, "shortshow-words-here"),
        ("w2long12", 3, &long),
    ] {
        r7_stamp_and_insert_word(&pstore, id, seq, WORKER, body);
    }
    // The printed form, verbatim: `wefton task show <task> --project
    // <project> --actor agent:<leader>`.
    let leader_actor = format!("agent:{LEADER}");
    for actor in [&leader_actor, "human:test"] {
        let show = show_task(&dir, actor, "task-1");
        assert!(
            show.status.success(),
            "show as {actor}: {}",
            String::from_utf8_lossy(&show.stderr)
        );
        let shown = String::from_utf8_lossy(&show.stdout).to_string();
        assert!(
            shown.contains("shortshow-words-here"),
            "show as {actor} carries the short word: {shown}"
        );
        assert!(
            shown.contains(&long),
            "show as {actor} carries the long word in full"
        );
        assert!(
            shown.contains(&format!("[to {WORKER}]")),
            "show as {actor} labels the seat that has not heard: {shown}"
        );
    }
}

#[test]
fn probe_p1_cli_handover_resets_exhausted_review_loop() {
    const WORKER2: &str = "agent_0000000000000000000000000000000c";
    let dir = fixture();
    open_file_store(options(dir.path().into()))
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                JsonValue::Object(
                    [(
                        "review".into(),
                        JsonValue::Object(
                            [(
                                "max_rework_rounds".into(),
                                JsonValue::Number(JsonNumber::Unsigned(3)),
                            )]
                            .into(),
                        ),
                    )]
                    .into(),
                ),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    let store = project_store(&dir);
    store
        .insert(
            "agents",
            &InsertRecord {
                id: WORKER2.into(),
                fields: [
                    ("projectId".into(), text(PROJECT)),
                    ("role".into(), text("worker")),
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
                .into(),
            },
        )
        .unwrap();
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("state".into(), text("ASSIGNED"));
            row.fields.insert("assignee".into(), text(WORKER));
            row.fields.insert(
                "reworkRound".into(),
                JsonValue::Number(JsonNumber::Unsigned(6)),
            );
            row.fields
                .insert("reworkLimitReached".into(), JsonValue::Bool(true));
            row.fields
                .insert("reworkWorkerSwappedFrom".into(), text("old-w"));
            row.fields.insert(
                "reworkWorkerSwapRound".into(),
                JsonValue::Number(JsonNumber::Unsigned(3)),
            );
            row.fields
                .insert("reworkWorkerSwapReviewId".into(), text("rev-3"));
            row.fields
                .insert("reworkWorkerSwapUnavailable".into(), JsonValue::Bool(true));
            row.fields
                .insert("reworkWorkerSwapEarlier".into(), text("earlier-w"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    store
        .insert(
            "review_fix_loops",
            &InsertRecord {
                id: "task-1".into(),
                fields: [
                    ("task_id".into(), text("task-1")),
                    ("status".into(), text("needs_owner")),
                    ("limit".into(), JsonValue::Number(JsonNumber::Unsigned(6))),
                    ("charged".into(), JsonValue::Number(JsonNumber::Unsigned(6))),
                    (
                        "base_round".into(),
                        JsonValue::Number(JsonNumber::Unsigned(0)),
                    ),
                    (
                        "leaderOpenedRounds".into(),
                        JsonValue::Array(vec![
                            JsonValue::Number(JsonNumber::Unsigned(4)),
                            JsonValue::Number(JsonNumber::Unsigned(5)),
                            JsonValue::Number(JsonNumber::Unsigned(6)),
                        ]),
                    ),
                    ("owner_notice_emitted".into(), JsonValue::Bool(true)),
                ]
                .into(),
            },
        )
        .unwrap();
    let handover = run_words(
        &dir,
        &[
            "wefton".into(),
            "task".into(),
            "hand-over".into(),
            "task-1".into(),
            "--agent".into(),
            WORKER2.into(),
            "--project".into(),
            PROJECT.into(),
            "--actor".into(),
            "human:test".into(),
            "--data-dir".into(),
            dir.path().to_str().unwrap().into(),
        ],
    );
    assert!(
        handover.status.success(),
        "hand-over failed: {}",
        String::from_utf8_lossy(&handover.stderr)
    );
    let loop_row = store.get("review_fix_loops", "task-1").unwrap().unwrap();
    let show = show_task(&dir, "human:test", "task-1");
    let shown = format!(
        "{}\n{}",
        String::from_utf8_lossy(&show.stdout),
        String::from_utf8_lossy(&show.stderr)
    );
    let shown_exhausted = shown.contains("no more are left");
    assert_eq!(
        loop_row.fields.get("status"),
        Some(&text("open")),
        "loop={:?}, shown_exhausted={shown_exhausted}",
        loop_row.fields
    );
    assert_eq!(
        loop_row.fields.get("charged"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(0)))
    );
    assert_eq!(
        loop_row.fields.get("base_round"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(0)))
    );
    assert_eq!(
        loop_row.fields.get("limit"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(3)))
    );
    assert!(!loop_row.fields.contains_key("leaderOpenedRounds"));
    assert_eq!(
        loop_row.fields.get("owner_notice_emitted"),
        Some(&JsonValue::Bool(false))
    );
    assert!(!shown_exhausted, "show still exhausted: {shown}");
    let task = store.get("tasks", "task-1").unwrap().unwrap();
    assert_eq!(task.fields.get("assignee"), Some(&text(WORKER2)));
    assert_eq!(
        task.fields.get("reworkRound"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(0)))
    );
    assert_eq!(
        task.fields.get("reworkLimitReached"),
        Some(&JsonValue::Bool(false))
    );
    for key in [
        "reworkWorkerSwappedFrom",
        "reworkWorkerSwapRound",
        "reworkWorkerSwapReviewId",
        "reworkWorkerSwapEarlier",
    ] {
        assert_eq!(task.fields.get(key), Some(&JsonValue::Null), "{key}");
    }
    assert_eq!(
        task.fields.get("reworkWorkerSwapUnavailable"),
        Some(&JsonValue::Bool(false))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn probe_p1_delegate_project_round_limit_reads_root_store() {
    use std::sync::Arc;
    const WORKER2: &str = "agent_0000000000000000000000000000000c";
    let prod = crate::harness::Prod::new();
    prod.seed_project(PROJECT);
    let root_state = prod.state_inputs().state.clone();
    root_state
        .store()
        .update("projects", PROJECT, None, &mut |row| {
            let mut policy = match row.fields.get("policy") {
                Some(JsonValue::Object(map)) => map.clone(),
                _ => BTreeMap::new(),
            };
            policy.insert(
                "review".into(),
                JsonValue::Object(
                    [(
                        "max_rework_rounds".into(),
                        JsonValue::Number(JsonNumber::Unsigned(4)),
                    )]
                    .into(),
                ),
            );
            row.fields
                .insert("policy".into(), JsonValue::Object(policy));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let pstore = root_state.project_store(PROJECT).unwrap();
    for (id, role) in [(LEADER, "leader"), (WORKER, "worker"), (WORKER2, "worker")] {
        pstore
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
                    .into(),
                },
            )
            .unwrap();
    }
    pstore
        .insert(
            "tasks",
            &InsertRecord {
                id: "task-1".into(),
                fields: [
                    ("projectId".into(), text(PROJECT)),
                    ("state".into(), text("ASSIGNED")),
                    ("assignee".into(), text(WORKER)),
                    (
                        "reworkRound".into(),
                        JsonValue::Number(JsonNumber::Unsigned(6)),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    pstore
        .insert(
            "review_fix_loops",
            &InsertRecord {
                id: "task-1".into(),
                fields: [
                    ("task_id".into(), text("task-1")),
                    ("status".into(), text("needs_owner")),
                    ("limit".into(), JsonValue::Number(JsonNumber::Unsigned(6))),
                    ("charged".into(), JsonValue::Number(JsonNumber::Unsigned(6))),
                    (
                        "base_round".into(),
                        JsonValue::Number(JsonNumber::Unsigned(0)),
                    ),
                    (
                        "leaderOpenedRounds".into(),
                        JsonValue::Array(vec![
                            JsonValue::Number(JsonNumber::Unsigned(4)),
                            JsonValue::Number(JsonNumber::Unsigned(5)),
                            JsonValue::Number(JsonNumber::Unsigned(6)),
                        ]),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    let scoped = wefton_messages::project_scope::scope_via_project_store(&root_state, PROJECT)
        .expect("scope project store");
    let clock: Arc<dyn wefton_execution_ports::clock::ClockPort> =
        Arc::new(wefton_process::clock::NativeClock);
    let agents = Arc::new(wefton_agents::agent_registry::agent_registry(
        root_state.clone(),
        clock.clone(),
    ));
    let tasks =
        wefton_messages::task_lifecycle::task_lifecycle(scoped, agents, prod.handles(), clock)
            .with_report_root(root_state.clone());
    wefton_messages::task_lifecycle::delegate_task(&tasks, "task-1", "human:test", WORKER2, None)
        .expect("delegate_task succeeds");
    let loop_row = pstore.get("review_fix_loops", "task-1").unwrap().unwrap();
    assert_eq!(loop_row.fields.get("status"), Some(&text("open")));
    assert_eq!(
        loop_row.fields.get("charged"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(0)))
    );
    assert_eq!(
        loop_row.fields.get("limit"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(4)))
    );
    assert!(!loop_row.fields.contains_key("leaderOpenedRounds"));
}

#[test]
fn cli_handover_ping_pong_does_not_reset_cycle_but_fresh_seat_does() {
    const WORKER2: &str = "agent_0000000000000000000000000000000c";
    const WORKER3: &str = "agent_0000000000000000000000000000000d";
    let dir = fixture();
    open_file_store(options(dir.path().into()))
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                JsonValue::Object(
                    [(
                        "review".into(),
                        JsonValue::Object(
                            [(
                                "max_rework_rounds".into(),
                                JsonValue::Number(JsonNumber::Unsigned(3)),
                            )]
                            .into(),
                        ),
                    )]
                    .into(),
                ),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    let store = project_store(&dir);
    store
        .update("agents", WORKER, None, &mut |row| {
            row.fields.insert(
                "modelSelection".into(),
                JsonValue::Object(
                    [
                        ("model".into(), text("explicit")),
                        ("effort".into(), text("explicit")),
                    ]
                    .into(),
                ),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    for id in [WORKER2, WORKER3] {
        store
            .insert(
                "agents",
                &InsertRecord {
                    id: id.into(),
                    fields: [
                        ("projectId".into(), text(PROJECT)),
                        ("role".into(), text("worker")),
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
                    .into(),
                },
            )
            .unwrap();
    }
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("state".into(), text("ASSIGNED"));
            row.fields.insert("assignee".into(), text(WORKER));
            row.fields.insert(
                "reworkRound".into(),
                JsonValue::Number(JsonNumber::Unsigned(6)),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    store
        .insert(
            "review_fix_loops",
            &InsertRecord {
                id: "task-1".into(),
                fields: [
                    ("task_id".into(), text("task-1")),
                    ("status".into(), text("needs_owner")),
                    ("limit".into(), JsonValue::Number(JsonNumber::Unsigned(6))),
                    ("charged".into(), JsonValue::Number(JsonNumber::Unsigned(6))),
                    (
                        "base_round".into(),
                        JsonValue::Number(JsonNumber::Unsigned(0)),
                    ),
                    (
                        "leaderOpenedRounds".into(),
                        JsonValue::Array(vec![
                            JsonValue::Number(JsonNumber::Unsigned(4)),
                            JsonValue::Number(JsonNumber::Unsigned(5)),
                            JsonValue::Number(JsonNumber::Unsigned(6)),
                        ]),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    let handover_to = |seat: &str| {
        let out = run_words(
            &dir,
            &[
                "wefton".into(),
                "task".into(),
                "hand-over".into(),
                "task-1".into(),
                "--agent".into(),
                seat.into(),
                "--project".into(),
                PROJECT.into(),
                "--actor".into(),
                "human:test".into(),
                "--data-dir".into(),
                dir.path().to_str().unwrap().into(),
            ],
        );
        assert!(
            out.status.success(),
            "hand-over to {seat} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    // Fresh seat WORKER2 starts a new cycle at 0/3.
    handover_to(WORKER2);
    let loop_row = store.get("review_fix_loops", "task-1").unwrap().unwrap();
    assert_eq!(loop_row.fields.get("status"), Some(&text("open")));
    assert_eq!(
        loop_row.fields.get("charged"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(0)))
    );
    assert_eq!(
        loop_row.fields.get("limit"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(3)))
    );
    // Spend WORKER2's budget and hand back to WORKER (already held task): no reset!
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert(
                "reworkRound".into(),
                JsonValue::Number(JsonNumber::Unsigned(3)),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    store
        .update("review_fix_loops", "task-1", None, &mut |row| {
            row.fields.insert("status".into(), text("needs_owner"));
            row.fields
                .insert("charged".into(), JsonValue::Number(JsonNumber::Unsigned(3)));
            Ok(Some(row.clone()))
        })
        .unwrap();
    handover_to(WORKER);
    let loop_row = store.get("review_fix_loops", "task-1").unwrap().unwrap();
    let task_row = store.get("tasks", "task-1").unwrap().unwrap();
    assert_eq!(task_row.fields.get("assignee"), Some(&text(WORKER)));
    assert_eq!(
        task_row.fields.get("reworkRound"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(3)))
    );
    assert_eq!(loop_row.fields.get("status"), Some(&text("needs_owner")));
    assert_eq!(
        loop_row.fields.get("charged"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(3)))
    );
    // Fresh seat WORKER3 starts a new cycle at 0/3.
    handover_to(WORKER3);
    let loop_row = store.get("review_fix_loops", "task-1").unwrap().unwrap();
    let task_row = store.get("tasks", "task-1").unwrap().unwrap();
    assert_eq!(task_row.fields.get("assignee"), Some(&text(WORKER3)));
    assert_eq!(
        task_row.fields.get("reworkRound"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(0)))
    );
    assert_eq!(loop_row.fields.get("status"), Some(&text("open")));
    assert_eq!(
        loop_row.fields.get("charged"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(0)))
    );
    assert_eq!(
        loop_row.fields.get("limit"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(3)))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn settle_reply_with_leftover_words_writes_one_leader_notice() {
    use wefton_feature_ports::messages::{
        MessageRecovery, ReplySettlement, reply_settlement_audit,
    };
    let prod = crate::harness::Prod::new();
    prod.seed_project(PROJECT);
    let root_state = prod.state_inputs().state.clone();
    let pstore = root_state.project_store(PROJECT).unwrap();
    let seed_req = |id: &str, more: Option<u64>| {
        let mut fields = BTreeMap::from([
            ("schema_version".into(), text("1.0")),
            ("message_id".into(), text(id)),
            ("project_id".into(), text(PROJECT)),
            ("task_id".into(), text("task-1")),
            ("from".into(), text(LEADER)),
            ("to".into(), text(WORKER)),
            ("type".into(), text("QUESTION")),
            ("idempotency_key".into(), text(&format!("idem-{id}"))),
            ("priority".into(), text("normal")),
            ("response_required".into(), JsonValue::Bool(true)),
            ("delivery_state".into(), text("INJECTED")),
            ("queued_at".into(), text("2026-01-01T00:00:00.000Z")),
            ("seq".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
            (
                "body".into(),
                JsonValue::Object([("text".into(), text("do it"))].into()),
            ),
        ]);
        if let Some(more) = more {
            fields.insert(
                "carriedWordsMore".into(),
                JsonValue::Number(JsonNumber::Unsigned(more)),
            );
        }
        pstore
            .insert(
                "messages",
                &InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
            .unwrap();
    };
    let owner = prod.production_settlement();
    // Request without leftover words produces no notice.
    seed_req("msg_none", None);
    let r1 = ReplySettlement {
        project_id: PROJECT.into(),
        agent_id: WORKER.into(),
        message_id: "msg_none".into(),
        turn_id: "turn_1".into(),
        runtime_session_id: "sess_1".into(),
        reply: "ok".into(),
        early: false,
        addressed_message_ids: vec!["msg_none".into()],
        audit: reply_settlement_audit(
            PROJECT,
            WORKER,
            "msg_none",
            "sess_1",
            "turn_1",
            &["msg_none".into()],
        )
        .unwrap(),
    };
    owner.stage_reply(&r1).unwrap();
    owner.settle_reply(&r1).unwrap();
    let (pending, _) = wefton_state_ports::leader_inbox::peek(pstore, PROJECT);
    assert!(
        pending.is_empty(),
        "no leftover words -> no notice: {pending:?}"
    );
    // Request with 2 leftover words writes exactly one notice, even on replay.
    seed_req("msg_more", Some(2));
    let r2 = ReplySettlement {
        project_id: PROJECT.into(),
        agent_id: WORKER.into(),
        message_id: "msg_more".into(),
        turn_id: "turn_2".into(),
        runtime_session_id: "sess_1".into(),
        reply: "ok".into(),
        early: false,
        addressed_message_ids: vec!["msg_more".into()],
        audit: reply_settlement_audit(
            PROJECT,
            WORKER,
            "msg_more",
            "sess_1",
            "turn_2",
            &["msg_more".into()],
        )
        .unwrap(),
    };
    owner.stage_reply(&r2).unwrap();
    owner.settle_reply(&r2).unwrap();
    owner.settle_reply(&r2).unwrap();
    let (pending, _) = wefton_state_ports::leader_inbox::peek(pstore, PROJECT);
    assert_eq!(pending.len(), 1, "exactly one leftover notice: {pending:?}");
    assert_eq!(pending[0].kind, "carried_words_more");
    assert!(
        pending[0].text.contains(WORKER)
            && pending[0].text.contains("task-1")
            && pending[0].text.contains("2 more word(s)")
            && pending[0].text.contains("next message brings them"),
        "unexpected notice text: {}",
        pending[0].text
    );
    // Also check run_done event text via wait_for_events includes the same line.
    pstore
        .insert(
            "runs",
            &InsertRecord {
                id: "run_more".into(),
                fields: [
                    ("runId".into(), text("run_more")),
                    ("requestMessageId".into(), text("msg_more")),
                ]
                .into(),
            },
        )
        .unwrap();
    pstore
        .insert(
            "host-run-records",
            &InsertRecord {
                id: "hrr_more".into(),
                fields: [
                    ("runId".into(), text("run_more")),
                    ("agentId".into(), text(WORKER)),
                    ("kind".into(), text("native-rpc")),
                    ("result".into(), text("completed")),
                    ("at".into(), text("2026-01-01T00:00:01.000Z")),
                ]
                .into(),
            },
        )
        .unwrap();
    let handles = prod.handles();
    let query = wefton_messages::msg_query::message_query(
        root_state.clone(),
        handles.clone(),
        handles.clone(),
    );
    let waiter = wefton_messages::wait_events::event_waiter(
        root_state.clone(),
        handles,
        query,
        prod.execution_inputs().clock.clone(),
    );
    let waited = wefton_messages::wait_events::wait_for_events(
        &waiter,
        &wefton_messages::wait_events::WaitRequest {
            project_id: PROJECT.into(),
            actor_ref: "human:test".into(),
            agent: None,
            since: Some("m0.a0.r0".into()),
            timeout_ms: 1000,
            poll_ms: 50,
            for_kinds: wefton_messages::wait_events::WaitKind::Run,
        },
    )
    .unwrap();
    let run_event = waited
        .events
        .iter()
        .find(|e| e.text.contains("run_more"))
        .unwrap_or_else(|| panic!("no run_done event: {:?}", waited.events));
    assert!(
        run_event.text.contains("2 more word(s)")
            && run_event.text.contains("next message brings them"),
        "run_done missing leftover notice: {}",
        run_event.text
    );
}

struct R7FileState {
    project: wefton_storage::st_store::FileStore,
    audit: wefton_storage::st_audit_log::AuditLog,
    fs: wefton_testkit::filesystem::FakeFilesystemPort,
    creds: wefton_testkit::credentials::FakeCredentialPort,
}

impl wefton_state_ports::store::StatePorts for R7FileState {
    fn store(&self) -> &dyn StorePort {
        &self.project
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        &self.fs
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        &self.creds
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn StorePort, wefton_foundation::core_error::WeftonError> {
        Ok(&self.project)
    }
}

struct R7RootState {
    root: wefton_storage::st_store::FileStore,
    project: wefton_storage::st_store::FileStore,
    audit: wefton_testkit::audit::FakeAudit,
    fs: wefton_testkit::filesystem::FakeFilesystemPort,
    creds: wefton_testkit::credentials::FakeCredentialPort,
}

impl wefton_state_ports::store::StatePorts for R7RootState {
    fn store(&self) -> &dyn StorePort {
        &self.root
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        &self.fs
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        &self.creds
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn StorePort, wefton_foundation::core_error::WeftonError> {
        Ok(&self.project)
    }
}

fn r7_tasks(dir: &tempfile::TempDir) -> wefton_messages::task_lifecycle::TaskLifecycle {
    use std::sync::Arc;
    let project_path = dir.path().join("projects").join(PROJECT);
    std::fs::create_dir_all(project_path.join("locks")).unwrap();
    let root = open_file_store(options(dir.path().into()));
    let project = open_file_store(options(project_path.clone()));
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: project_path.join("audit.jsonl"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: 1024 * 1024,
        },
    );
    let state: Arc<dyn wefton_state_ports::store::StatePorts> = Arc::new(R7FileState {
        project: project.clone(),
        audit,
        fs: wefton_testkit::filesystem::FakeFilesystemPort::new(),
        creds: wefton_testkit::credentials::FakeCredentialPort::new(),
    });
    let root_state: Arc<dyn wefton_state_ports::store::StatePorts> = Arc::new(R7RootState {
        root,
        project,
        audit: wefton_testkit::audit::FakeAudit::new(),
        fs: wefton_testkit::filesystem::FakeFilesystemPort::new(),
        creds: wefton_testkit::credentials::FakeCredentialPort::new(),
    });
    let clock: Arc<dyn wefton_execution_ports::clock::ClockPort> =
        Arc::new(wefton_process::clock::NativeClock);
    let agents = Arc::new(wefton_agents::agent_registry::agent_registry(
        root_state.clone(),
        clock.clone(),
    ));
    let graph = wefton_feature_ports::compose::service_graph(1).expect("service graph");
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    wefton_messages::task_lifecycle::task_lifecycle(state, agents, handles, clock)
        .with_report_root(root_state)
}

fn r7_seed_agent(store: &dyn StorePort, id: &str, role: &str) {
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
                .into(),
            },
        )
        .unwrap();
}

fn r7_seed_policy(dir: &tempfile::TempDir, max_rework_rounds: u64) {
    open_file_store(options(dir.path().into()))
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                JsonValue::Object(
                    [(
                        "review".into(),
                        JsonValue::Object(
                            [(
                                "max_rework_rounds".into(),
                                JsonValue::Number(JsonNumber::Unsigned(max_rework_rounds)),
                            )]
                            .into(),
                        ),
                    )]
                    .into(),
                ),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
}

fn r7_stamp_and_insert_word(store: &dyn StorePort, id: &str, seq: u64, to: &str, words: &str) {
    let mut fields = BTreeMap::from([
        ("project_id".into(), text(PROJECT)),
        ("task_id".into(), text("task-1")),
        ("from".into(), text(LEADER)),
        ("to".into(), text(to)),
        ("seq".into(), JsonValue::Number(JsonNumber::Unsigned(seq))),
        ("delivery_state".into(), text("QUEUED")),
        (
            "body".into(),
            JsonValue::Object(
                [("kind".into(), text("steer")), ("text".into(), text(words))].into(),
            ),
        ),
    ]);
    wefton_messages::task_message::stamp(store, &mut fields).unwrap();
    store
        .insert(
            "messages",
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .unwrap();
}

fn r7_handover_cli(dir: &tempfile::TempDir, seat: &str) {
    let out = run_words(
        dir,
        &[
            "wefton".into(),
            "task".into(),
            "hand-over".into(),
            "task-1".into(),
            "--agent".into(),
            seat.into(),
            "--project".into(),
            PROJECT.into(),
            "--actor".into(),
            "human:test".into(),
        ],
    );
    assert!(
        out.status.success(),
        "hand-over to {seat} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn r7_cli_reviewer_becomes_holder_review_note_does_not_ride_to_w2() {
    const WORKER2: &str = "agent_0000000000000000000000000000000c";
    const REVIEWER: &str = "agent_0000000000000000000000000000000r";
    let dir = fixture();
    let store = project_store(&dir);
    store
        .insert(
            "leader-record",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [("leaderId".into(), text(LEADER))].into(),
            },
        )
        .unwrap();
    store
        .update("agents", WORKER, None, &mut |row| {
            row.fields.insert(
                "modelSelection".into(),
                JsonValue::Object(
                    [
                        ("model".into(), text("explicit")),
                        ("effort".into(), text("explicit")),
                    ]
                    .into(),
                ),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    r7_seed_agent(&store, WORKER2, "worker");
    r7_seed_agent(&store, REVIEWER, "reviewer");
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("state".into(), text("ASSIGNED"));
            row.fields.insert("assignee".into(), text(WORKER));
            Ok(Some(row.clone()))
        })
        .unwrap();

    r7_stamp_and_insert_word(&store, "m_w1", 1, WORKER, "worker guidance");
    r7_stamp_and_insert_word(&store, "m_r1", 2, REVIEWER, "private reviewer rubric");

    // w1 -> r1 -> w2 through the real CLI.
    r7_handover_cli(&dir, REVIEWER);
    r7_handover_cli(&dir, WORKER2);

    let mut req = BTreeMap::from([
        ("project_id".into(), text(PROJECT)),
        ("task_id".into(), text("task-1")),
        ("to".into(), text(WORKER2)),
        (
            "body".into(),
            JsonValue::Object(
                [
                    ("kind".into(), text("rework_request")),
                    ("text".into(), text("finish it")),
                ]
                .into(),
            ),
        ),
    ]);
    wefton_messages::task_message::stamp(&store, &mut req).unwrap();
    let said = wefton_messages::task_message::shown_text(&store, &req).unwrap();
    let for_w2 =
        wefton_messages::task_message::unheard_words_for(&store, PROJECT, "task-1", WORKER2)
            .unwrap();
    let all = wefton_messages::task_message::unheard_words_all(&store, PROJECT, "task-1").unwrap();
    let show = show_task(&dir, "human:test", "task-1");
    assert!(show.status.success());
    let show_stdout = String::from_utf8_lossy(&show.stdout);

    assert!(
        !said.contains("private reviewer rubric")
            && !for_w2.iter().any(|l| l.contains("private reviewer rubric"))
            && !all.iter().any(|l| l.contains("private reviewer rubric"))
            && !show_stdout.contains("private reviewer rubric"),
        "reviewer note leaked: said={said:?} for_w2={for_w2:?} all={all:?} show={show_stdout:?}"
    );
    assert!(
        said.contains("worker guidance") && said.contains("said to the seat before you"),
        "former holder word must ride marked: {said:?}"
    );
}

#[test]
fn r7_cli_auto_swap_then_handover_preserves_word_and_ping_pong_guard() {
    const WORKER2: &str = "agent_0000000000000000000000000000000c";
    const WORKER3: &str = "agent_0000000000000000000000000000000d";
    let dir = fixture();
    r7_seed_policy(&dir, 3);
    let store = project_store(&dir);
    store
        .insert(
            "leader-record",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [("leaderId".into(), text(LEADER))].into(),
            },
        )
        .unwrap();
    store
        .update("agents", WORKER, None, &mut |row| {
            row.fields.insert(
                "modelSelection".into(),
                JsonValue::Object(
                    [
                        ("model".into(), text("explicit")),
                        ("effort".into(), text("explicit")),
                    ]
                    .into(),
                ),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    r7_seed_agent(&store, WORKER2, "worker");
    r7_seed_agent(&store, WORKER3, "worker");
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("state".into(), text("ASSIGNED"));
            row.fields.insert("assignee".into(), text(WORKER));
            row.fields.insert(
                "reworkRound".into(),
                JsonValue::Number(JsonNumber::Unsigned(3)),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    store
        .insert(
            "review_fix_loops",
            &InsertRecord {
                id: "task-1".into(),
                fields: [
                    ("task_id".into(), text("task-1")),
                    ("status".into(), text("open")),
                    ("limit".into(), JsonValue::Number(JsonNumber::Unsigned(3))),
                    ("charged".into(), JsonValue::Number(JsonNumber::Unsigned(3))),
                    (
                        "base_round".into(),
                        JsonValue::Number(JsonNumber::Unsigned(0)),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();

    r7_stamp_and_insert_word(&store, "m_w1", 1, WORKER, "word before auto swap");

    // Automatic swap: w1 -> w2.
    let tasks = r7_tasks(&dir);
    wefton_messages::task_lifecycle::hand_to_seat(
        &tasks,
        PROJECT,
        "task-1",
        WORKER2,
        &wefton_feature_ports::messages::SwapMarker {
            from: WORKER.into(),
            review_id: "rev-3".into(),
            swap_round: 3,
        },
    )
    .unwrap();
    let after_swap = store.get("tasks", "task-1").unwrap().unwrap();
    assert_eq!(after_swap.fields.get("assignee"), Some(&text(WORKER2)));
    assert_eq!(
        after_swap.fields.get("reworkRound"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(3)))
    );
    let held_after_swap = after_swap
        .fields
        .get("heldBy")
        .and_then(|v| match v {
            JsonValue::Array(items) => Some(items.as_slice()),
            _ => None,
        })
        .unwrap_or(&[]);
    assert!(
        held_after_swap.contains(&text(WORKER)),
        "heldBy must record swapped-out seat w1: {:?}",
        after_swap.fields.get("heldBy")
    );

    // Explicit CLI handover: w2 -> w3 (fresh seat resets counters, carries w1's word).
    r7_handover_cli(&dir, WORKER3);
    let after_w3 = store.get("tasks", "task-1").unwrap().unwrap();
    let loop_w3 = store.get("review_fix_loops", "task-1").unwrap().unwrap();
    assert_eq!(after_w3.fields.get("assignee"), Some(&text(WORKER3)));
    assert_eq!(
        after_w3.fields.get("reworkRound"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(0)))
    );
    assert_eq!(
        loop_w3.fields.get("charged"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(0)))
    );
    assert_eq!(loop_w3.fields.get("status"), Some(&text("open")));
    let mut req = BTreeMap::from([
        ("project_id".into(), text(PROJECT)),
        ("task_id".into(), text("task-1")),
        ("to".into(), text(WORKER3)),
        (
            "body".into(),
            JsonValue::Object(
                [
                    ("kind".into(), text("rework_request")),
                    ("text".into(), text("finish it")),
                ]
                .into(),
            ),
        ),
    ]);
    wefton_messages::task_message::stamp(&store, &mut req).unwrap();
    let said = wefton_messages::task_message::shown_text(&store, &req).unwrap();
    let for_w3 =
        wefton_messages::task_message::unheard_words_for(&store, PROJECT, "task-1", WORKER3)
            .unwrap();
    assert!(
        said.contains("word before auto swap")
            && said.contains("said to the seat before you")
            && for_w3.iter().any(|l| l.contains("word before auto swap")),
        "w1 unheard word must ride to w3: said={said:?} for_w3={for_w3:?}"
    );

    // Spend w3's cycle and hand back to w1: counters must NOT begin anew.
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert(
                "reworkRound".into(),
                JsonValue::Number(JsonNumber::Unsigned(3)),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    store
        .update("review_fix_loops", "task-1", None, &mut |row| {
            row.fields.insert("status".into(), text("needs_owner"));
            row.fields
                .insert("charged".into(), JsonValue::Number(JsonNumber::Unsigned(3)));
            Ok(Some(row.clone()))
        })
        .unwrap();
    r7_handover_cli(&dir, WORKER);
    let after_back = store.get("tasks", "task-1").unwrap().unwrap();
    let loop_back = store.get("review_fix_loops", "task-1").unwrap().unwrap();
    assert_eq!(after_back.fields.get("assignee"), Some(&text(WORKER)));
    assert_eq!(
        after_back.fields.get("reworkRound"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(3)))
    );
    assert_eq!(
        loop_back.fields.get("charged"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(3)))
    );
    assert_eq!(loop_back.fields.get("status"), Some(&text("needs_owner")));
}

#[test]
fn r7_cli_70_handovers_first_holder_still_known() {
    let dir = fixture();
    r7_seed_policy(&dir, 3);
    let store = project_store(&dir);
    store
        .insert(
            "leader-record",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [("leaderId".into(), text(LEADER))].into(),
            },
        )
        .unwrap();
    for i in 0..=70 {
        r7_seed_agent(&store, &format!("w{i}"), "worker");
    }
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("state".into(), text("ASSIGNED"));
            row.fields.insert("assignee".into(), text("w0"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    store
        .insert(
            "review_fix_loops",
            &InsertRecord {
                id: "task-1".into(),
                fields: [
                    ("task_id".into(), text("task-1")),
                    ("status".into(), text("open")),
                    ("limit".into(), JsonValue::Number(JsonNumber::Unsigned(3))),
                    ("charged".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
                    (
                        "base_round".into(),
                        JsonValue::Number(JsonNumber::Unsigned(0)),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();

    r7_stamp_and_insert_word(&store, "m0", 1, "w0", "earliest holder instruction");

    let tasks = r7_tasks(&dir);
    for i in 1..=70 {
        wefton_messages::task_lifecycle::handover_task(
            &tasks,
            "task-1",
            "human:test",
            &format!("w{i}"),
            None,
        )
        .unwrap();
    }
    let after_70 = store.get("tasks", "task-1").unwrap().unwrap();
    let handovers_len = match after_70.fields.get("handovers") {
        Some(JsonValue::Array(items)) => items.len(),
        _ => 0,
    };
    assert_eq!(handovers_len, 64, "display history stays bounded at 64");
    assert_eq!(
        after_70.fields.get("handoversDropped"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(6)))
    );
    let held_by = match after_70.fields.get("heldBy") {
        Some(JsonValue::Array(items)) => items.clone(),
        other => panic!("heldBy missing after 70 handovers: {other:?}"),
    };
    assert_eq!(held_by.len(), 70);
    assert!(held_by.contains(&text("w0")));

    let mut req = BTreeMap::from([
        ("project_id".into(), text(PROJECT)),
        ("task_id".into(), text("task-1")),
        ("to".into(), text("w70")),
        (
            "body".into(),
            JsonValue::Object(
                [
                    ("kind".into(), text("rework_request")),
                    ("text".into(), text("finish it")),
                ]
                .into(),
            ),
        ),
    ]);
    wefton_messages::task_message::stamp(&store, &mut req).unwrap();
    let said = wefton_messages::task_message::shown_text(&store, &req).unwrap();
    assert!(
        said.contains("earliest holder instruction"),
        "w0 word lost after 70 handovers: {said:?}"
    );

    // Spend w70's cycle and hand back to w0: counters must NOT begin anew.
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert(
                "reworkRound".into(),
                JsonValue::Number(JsonNumber::Unsigned(3)),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    store
        .update("review_fix_loops", "task-1", None, &mut |row| {
            row.fields.insert("status".into(), text("needs_owner"));
            row.fields
                .insert("charged".into(), JsonValue::Number(JsonNumber::Unsigned(3)));
            Ok(Some(row.clone()))
        })
        .unwrap();
    wefton_messages::task_lifecycle::handover_task(&tasks, "task-1", "human:test", "w0", None)
        .unwrap();
    let after_back = store.get("tasks", "task-1").unwrap().unwrap();
    let loop_back = store.get("review_fix_loops", "task-1").unwrap().unwrap();
    assert_eq!(after_back.fields.get("assignee"), Some(&text("w0")));
    assert_eq!(
        after_back.fields.get("reworkRound"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(3)))
    );
    assert_eq!(
        loop_back.fields.get("charged"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(3)))
    );
    assert_eq!(loop_back.fields.get("status"), Some(&text("needs_owner")));
}

#[test]
fn audflow_close_delivered_unreviewed_t1_and_t0_in_standard_mode() {
    let seed = |tier: &str, skip: &str| {
        let dir = fixture();
        let store = project_store(&dir);
        let tip = &attach_repo(&dir);
        let base = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let receipt = BTreeMap::from([
            ("tier".into(), text(tier)),
            ("tip".into(), text(tip)),
            (
                "ownerEpoch".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            ),
            ("assignedBase".into(), text(base)),
            ("reviewSkip".into(), text(skip)),
            ("leaderSeat".into(), text(LEADER)),
            ("at".into(), text("2026-12-29T00:00:00.000Z")),
        ]);
        store
            .update("tasks", "task-1", None, &mut |row| {
                row.fields.insert("tier".into(), text(tier));
                row.fields.insert("tip".into(), text(tip));
                row.fields.insert("assignedBase".into(), text(base));
                row.fields.insert(
                    "ownerEpoch".into(),
                    JsonValue::Number(JsonNumber::Unsigned(1)),
                );
                row.fields.insert(
                    "reportRevision".into(),
                    JsonValue::Number(JsonNumber::Unsigned(1)),
                );
                row.fields.insert(
                    "reportDeliveries".into(),
                    JsonValue::Object(BTreeMap::from([(
                        "1".into(),
                        JsonValue::Object(receipt.clone()),
                    )])),
                );
                Ok(Some(row.clone()))
            })
            .unwrap();
        dir
    };

    // T1 not sampled under default standard mode closes cleanly.
    let t1_dir = seed("T1", "not in the T1 sample");
    let out = close(&t1_dir, "human:test");
    assert!(
        out.status.success(),
        "unsampled T1 must close cleanly: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(task_state(&t1_dir), Some(text("DONE")));
    let note = project_store(&t1_dir)
        .get("tasks", "task-1")
        .unwrap()
        .unwrap()
        .fields
        .get("closeNote")
        .cloned();
    assert!(
        matches!(&note, Some(JsonValue::String(s)) if s.contains("not in the T1 sample")),
        "closeNote records skip reason: {note:?}"
    );

    // T0 under default standard mode closes cleanly.
    let t0_dir = seed("T0", "T0");
    let out = close(&t0_dir, "human:test");
    assert!(
        out.status.success(),
        "T0 must close cleanly: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(task_state(&t0_dir), Some(text("DONE")));

    // Safety guard: a manual FAIL review on current_review overrides the skip receipt.
    let fail_dir = seed("T1", "not in the T1 sample");
    let req = "msg-manual-fail-1";
    let digest = wefton_foundation::sha256_hex(req.as_bytes());
    let fail_store = project_store(&fail_dir);
    fail_store
        .insert(
            "review-records",
            &InsertRecord {
                id: format!("review_{}", &digest[..32]),
                fields: BTreeMap::from([
                    ("verdict".into(), text("FAIL")),
                    (
                        "reviewedOid".into(),
                        fail_store.get("tasks", "task-1").unwrap().unwrap().fields["tip"].clone(),
                    ),
                ]),
            },
        )
        .unwrap();
    fail_store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields
                .insert("reviewRequestMessageId".into(), text(req));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let out = close(&fail_dir, "human:test");
    assert!(!out.status.success(), "FAIL verdict must refuse close");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("task_close_review_required"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(task_state(&fail_dir), Some(text("REPORTED")));

    // Safety guard: a receipt whose tip no longer matches refuses close.
    let stale_dir = seed("T1", "not in the T1 sample");
    project_store(&stale_dir)
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert(
                "tip".into(),
                text("cccccccccccccccccccccccccccccccccccccccc"),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    let out = close(&stale_dir, "human:test");
    assert!(
        !out.status.success(),
        "stale skip receipt must refuse close"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("task_close_review_required"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(task_state(&stale_dir), Some(text("REPORTED")));
}

#[test]
fn audflow_rework_worker_swap_does_not_trigger_moved_after_report() {
    const WORKER2: &str = "agent_0000000000000000000000000000000c";
    let dir = fixture();
    let store = project_store(&dir);
    store
        .insert(
            "agents",
            &InsertRecord {
                id: WORKER2.into(),
                fields: [
                    ("projectId".into(), text(PROJECT)),
                    ("role".into(), text("worker")),
                    ("runtimePluginId".into(), text("runtime")),
                    ("status".into(), text("IDLE")),
                    ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
                ]
                .into(),
            },
        )
        .unwrap();
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("state".into(), text("IN_PROGRESS"));
            row.fields.insert("assignee".into(), text(WORKER2));
            row.fields.insert("reportedBy".into(), text(WORKER));
            row.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(2)),
            );
            row.fields
                .insert("reworkWorkerSwappedFrom".into(), text(WORKER));
            row.fields.insert(
                "reworkWorkerSwapRound".into(),
                JsonValue::Number(JsonNumber::Unsigned(3)),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();

    let out = show(&dir, "human:test");
    assert!(out.status.success(), "{out:?}");
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !combined.contains("moved after its report")
            && !combined.contains(&format!("task hand-over task-1 --agent {WORKER}")),
        "automatic rework worker swap must not trigger moved-after-report alarm: {combined}"
    );

    // Safety guard: without reworkWorkerSwappedFrom (real quiet move), alarm still fires.
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.remove("reworkWorkerSwappedFrom");
            Ok(Some(row.clone()))
        })
        .unwrap();
    let out = show(&dir, "human:test");
    assert!(out.status.success(), "{out:?}");
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        combined.contains(&format!("task hand-over task-1 --agent {WORKER}")),
        "real quiet move after report must still trigger hand-over alarm: {combined}"
    );
}

/// A waived close keeps its waiver on the row
/// for exactly the present report, and both the close answer and
/// `task show` say `not reviewed: waived by <who>: <reason>`.
#[test]
fn forceclose_waived_close_stores_waiver_and_shows_it() {
    let dir = fixture();
    let tip = &attach_repo(&dir);
    project_store(&dir)
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(2)),
            );
            row.fields.insert("tip".into(), text(tip));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let out = close_with(
        &dir,
        "human:test",
        &["--force", "--waive-review", "ship it"],
    );
    assert!(
        out.status.success(),
        "waived close failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(task_state(&dir), Some(text("DONE")));
    let row = project_store(&dir).get("tasks", "task-1").unwrap().unwrap();
    let JsonValue::Object(waiver) = row.fields.get("reviewWaiver").unwrap() else {
        panic!("the waive close keeps its waiver");
    };
    assert_eq!(waiver.get("reason"), Some(&text("ship it")));
    assert_eq!(waiver.get("by"), Some(&text("human:test")));
    assert!(
        matches!(waiver.get("at"), Some(JsonValue::String(at)) if !at.trim().is_empty()),
        "the waiver carries its proof (who, when, revision): {waiver:?}"
    );
    assert_eq!(
        waiver.get("reportRevision"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(2)))
    );
    assert_eq!(waiver.get("tip"), Some(&text(tip)));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("not reviewed: waived by human:test: ship it"),
        "the close answer names the waiver: {stdout}"
    );
    let shown = show(&dir, "human:test");
    assert!(shown.status.success());
    let shown = String::from_utf8_lossy(&shown.stdout);
    assert!(
        shown.contains("not reviewed: waived by human:test: ship it"),
        "task show names the waiver: {shown}"
    );
}

/// A leader that released the lease
/// is refused with the sentence that says who leads now; no waiver is
/// written and nothing promotes.
#[test]
fn forceclose_r2_waive_by_released_leader_refused_without_waiver() {
    let dir = fixture();
    lease_live(&dir, LEADER);
    let released = run(
        &dir,
        &[
            "leader",
            "release",
            "--force",
            "--project",
            PROJECT,
            "--actor",
            "human:gag",
        ],
    );
    assert!(
        released.status.success(),
        "release: {}",
        String::from_utf8_lossy(&released.stderr)
    );
    let actor = format!("agent:{LEADER}");
    let out = close_with(&dir, &actor, &["--force", "--waive-review", "ship it"]);
    assert!(!out.status.success(), "a released leader must not waive");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        stderr.contains("task_close_waive_forbidden"),
        "stable reason: {stderr}"
    );
    assert!(
        stderr.contains("no leader yet"),
        "the refusal says who leads now: {stderr}"
    );
    assert_eq!(task_state(&dir), Some(text("REPORTED")));
    let row = project_store(&dir).get("tasks", "task-1").unwrap().unwrap();
    assert!(
        !row.fields.contains_key("reviewWaiver"),
        "no waiver is written: {:?}",
        row.fields.get("reviewWaiver")
    );
    // Nothing to promote without a review: DONE skips the in-flight
    // scan, and the hold accepts REPORTED and DONE alike.
    project_store(&dir)
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("state".into(), text("DONE"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let main = attach_repo(&dir);
    attach_policy(&dir);
    let promoted = run(
        &dir,
        &[
            "review",
            "promote",
            "--task",
            "task-1",
            "--project",
            PROJECT,
            "--expect-main",
            main.as_str(),
            "--actor",
            "human:gag",
        ],
    );
    let stdout = String::from_utf8_lossy(&promoted.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&promoted.stderr).into_owned();
    assert!(
        stdout.contains("promote_needs_review"),
        "nothing promotes: out={stdout} err={stderr}"
    );
}

/// A seat that never held the lease
/// cannot close at all, so it never reaches the waive check: the
/// refusal is the close authority, and no waiver is written. (The
/// sentence that names who leads now is for past leaders, who pass
/// the close authority by role and fail the live-lease check.)
#[test]
fn forceclose_r2_waive_by_wrong_seat_refused_at_close_authority() {
    let dir = fixture();
    lease_live(&dir, LEADER);
    let actor = format!("agent:{WORKER}");
    let out = close_with(&dir, &actor, &["--force", "--waive-review", "ship it"]);
    assert!(!out.status.success(), "a non-leader must not waive");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        stderr.contains("human or authorized leader"),
        "the close authority refuses a worker: {stderr}"
    );
    assert_eq!(task_state(&dir), Some(text("REPORTED")));
    let row = project_store(&dir).get("tasks", "task-1").unwrap().unwrap();
    assert!(
        !row.fields.contains_key("reviewWaiver"),
        "no waiver is written: {:?}",
        row.fields.get("reviewWaiver")
    );
}

/// A replaced leader passes the
/// close authority by role but fails the live-lease check, and the
/// refusal names who leads now.
#[test]
fn forceclose_r2_waive_by_replaced_leader_names_the_live_leader() {
    let dir = fixture();
    project_store(&dir)
        .insert(
            "agents",
            &InsertRecord {
                id: LEADER2.into(),
                fields: [
                    ("projectId".into(), text(PROJECT)),
                    ("role".into(), text("leader")),
                    ("runtimePluginId".into(), text("runtime")),
                    ("status".into(), text("IDLE")),
                    ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
                ]
                .into(),
            },
        )
        .unwrap();
    lease_live(&dir, LEADER2);
    let actor = format!("agent:{LEADER}");
    let out = close_with(&dir, &actor, &["--force", "--waive-review", "ship it"]);
    assert!(!out.status.success(), "a replaced leader must not waive");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        stderr.contains("task_close_waive_forbidden"),
        "stable reason: {stderr}"
    );
    assert!(
        stderr.contains(&format!("the leader is agent:{LEADER2}")),
        "the refusal names who leads now: {stderr}"
    );
    assert_eq!(task_state(&dir), Some(text("REPORTED")));
}

/// An expired lease leads no more.
#[test]
fn forceclose_r2_waive_by_expired_leader_refused() {
    let dir = fixture();
    lease_expired(&dir, LEADER);
    let actor = format!("agent:{LEADER}");
    let out = close_with(&dir, &actor, &["--force", "--waive-review", "ship it"]);
    assert!(!out.status.success(), "an expired leader must not waive");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        stderr.contains("leader_lease_expired") && stderr.contains("leader renew"),
        "the expired lease is named with its renew command: {stderr}"
    );
    assert_eq!(task_state(&dir), Some(text("REPORTED")));
}

fn attach_report(dir: &tempfile::TempDir, revision: u64, tip: &str) {
    project_store(dir)
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(revision)),
            );
            row.fields.insert("tip".into(), text(tip));
            Ok(Some(row.clone()))
        })
        .unwrap();
}

/// Promotion reads the waiver as it
/// was written — an older waiver by a leader who led at that time
/// stays good after the release.
#[test]
fn forceclose_r2_old_waiver_by_past_leader_still_promotes() {
    let dir = fixture();
    let tip = &attach_repo(&dir);
    attach_report(&dir, 1, tip);
    lease_live(&dir, LEADER);
    let actor = format!("agent:{LEADER}");
    let out = close_with(&dir, &actor, &["--force", "--waive-review", "ship it"]);
    assert!(
        out.status.success(),
        "the live leader waives: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(task_state(&dir), Some(text("DONE")));
    let released = run(
        &dir,
        &[
            "leader",
            "release",
            "--force",
            "--project",
            PROJECT,
            "--actor",
            "human:gag",
        ],
    );
    assert!(
        released.status.success(),
        "release: {}",
        String::from_utf8_lossy(&released.stderr)
    );
    let promoted = run(
        &dir,
        &[
            "review",
            "promote",
            "--task",
            "task-1",
            "--project",
            PROJECT,
            "--actor",
            "human:gag",
        ],
    );
    let stdout = String::from_utf8_lossy(&promoted.stdout).into_owned();
    assert!(
        !stdout.contains("promote_needs_review"),
        "the old waiver still counts after the release: {stdout}"
    );
}

/// A waiver without the proof does not
/// promote; the text says to waive again, and the re-waived proof
/// promotes.
#[test]
fn forceclose_r2_proofless_waiver_says_waive_again_then_rewaive_promotes() {
    let dir = fixture();
    let tip = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    attach_report(&dir, 1, tip);
    // An old store: the waiver names its report but carries no proof.
    project_store(&dir)
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("state".into(), text("DONE"));
            let waiver = JsonValue::Object(BTreeMap::from([
                ("reason".to_string(), text("ship it")),
                ("by".to_string(), text("human:test")),
                (
                    "reportRevision".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(1)),
                ),
                ("tip".to_string(), text(tip)),
            ]));
            row.fields.insert("reviewWaiver".into(), waiver);
            Ok(Some(row.clone()))
        })
        .unwrap();
    let main = attach_repo(&dir);
    attach_policy(&dir);
    let promoted = run(
        &dir,
        &[
            "review",
            "promote",
            "--task",
            "task-1",
            "--project",
            PROJECT,
            "--expect-main",
            main.as_str(),
            "--actor",
            "human:gag",
        ],
    );
    let stdout = String::from_utf8_lossy(&promoted.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&promoted.stderr).into_owned();
    assert!(
        stdout.contains("promote_needs_review") && stdout.contains("waive again"),
        "the text says to waive again: out={stdout} err={stderr}"
    );
    let stderr = String::from_utf8_lossy(&promoted.stderr).into_owned();
    assert!(
        stderr.contains("task close task-1 --force --waive-review"),
        "the next line is the waive-again command: {stderr}"
    );
    // Waive again: the same close rewrites the waiver with fresh proof.
    let out = close_with(&dir, "human:gag", &["--force", "--waive-review", "ship it"]);
    assert!(
        out.status.success(),
        "re-waive: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(task_state(&dir), Some(text("DONE")));
    let row = project_store(&dir).get("tasks", "task-1").unwrap().unwrap();
    let JsonValue::Object(waiver) = row.fields.get("reviewWaiver").unwrap() else {
        panic!("the re-waive keeps its waiver");
    };
    assert!(
        matches!(waiver.get("at"), Some(JsonValue::String(at)) if !at.trim().is_empty()),
        "the re-waiver carries its proof: {waiver:?}"
    );
    let promoted = run(
        &dir,
        &[
            "review",
            "promote",
            "--task",
            "task-1",
            "--project",
            PROJECT,
            "--expect-main",
            main.as_str(),
            "--actor",
            "human:gag",
        ],
    );
    let stdout = String::from_utf8_lossy(&promoted.stdout).into_owned();
    assert!(
        !stdout.contains("promote_needs_review") && !stdout.contains("waive again"),
        "the re-waived proof counts: {stdout}"
    );
}

/// A real data folder carries `audit.log`; without it
/// `keep_acting_leader` returns early and the expired-lease hole hides.
fn touch_audit(dir: &tempfile::TempDir) {
    std::fs::write(dir.path().join("audit.log"), b"").unwrap();
}

fn git_in(repo: &std::path::Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

/// A repo whose main holds a base commit, plus a worker commit carrying
/// `work.txt`. With `land_same_content`, main cherry-picks that commit
/// (same content, another commit). Returns `(main_head, worker_tip)`.
fn attach_repo_with_work(dir: &tempfile::TempDir, land_same_content: bool) -> (String, String) {
    let main = attach_repo(dir);
    let repo = dir.path().join("repo");
    git_in(&repo, &["checkout", "-q", "-b", "worker"]);
    std::fs::write(repo.join("work.txt"), b"work\n").unwrap();
    git_in(&repo, &["add", "work.txt"]);
    git_in(
        &repo,
        &[
            "-c",
            "user.email=t@t.invalid",
            "-c",
            "user.name=t",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "work",
        ],
    );
    let tip = git_in(&repo, &["rev-parse", "HEAD"]);
    git_in(&repo, &["checkout", "-q", "main"]);
    if land_same_content {
        git_in(
            &repo,
            &[
                "-c",
                "user.email=t@t.invalid",
                "-c",
                "user.name=t",
                "-c",
                "commit.gpgsign=false",
                "cherry-pick",
                &tip,
            ],
        );
    }
    let main_head = git_in(&repo, &["rev-parse", "HEAD"]);
    if land_same_content {
        assert_ne!(main_head, main, "cherry-pick moved main");
    }
    (main_head, tip)
}

fn set_tip_pass(dir: &tempfile::TempDir, tip: &str) {
    attach_report(dir, 1, tip);
    let store = project_store(dir);
    store
        .update("tasks", "task-1", None, &mut |record| {
            let mut row = BTreeMap::new();
            row.insert("id".into(), text("r1"));
            row.insert("verdict".into(), text("PASS"));
            row.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            row.insert("reviewedOid".into(), text(tip));
            record.fields.insert(
                "reviews".into(),
                JsonValue::Array(vec![JsonValue::Object(row)]),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();
}

#[test]
fn forceclose_r3_close_preserves_unmerged_unicode_path() {
    let dir = fixture();
    touch_audit(&dir);
    attach_repo(&dir);
    let repo = dir.path().join("repo");
    git_in(&repo, &["checkout", "-q", "-b", "worker"]);
    std::fs::write(repo.join("報告.txt"), b"work\n").unwrap();
    git_in(&repo, &["add", "."]);
    git_in(
        &repo,
        &[
            "-c",
            "user.email=t@t.invalid",
            "-c",
            "user.name=t",
            "commit",
            "-qm",
            "work",
        ],
    );
    let tip = git_in(&repo, &["rev-parse", "HEAD"]);
    git_in(&repo, &["checkout", "-q", "main"]);
    set_tip_pass(&dir, &tip);
    let out = close(&dir, "human:gag");
    assert!(
        !out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("task_close_unmerged"));
    assert_eq!(task_state(&dir), Some(text("REPORTED")));
}

#[test]
fn forceclose_r3_close_requires_current_content_even_for_a_patch_id_match() {
    let dir = fixture();
    touch_audit(&dir);
    let (_, tip) = attach_repo_with_work(&dir, false);
    let repo = dir.path().join("repo");
    std::fs::write(repo.join("work.txt"), b"    work\n").unwrap();
    git_in(&repo, &["add", "."]);
    git_in(
        &repo,
        &[
            "-c",
            "user.email=t@t.invalid",
            "-c",
            "user.name=t",
            "commit",
            "-qm",
            "different indentation",
        ],
    );
    assert!(git_in(&repo, &["cherry", "main", &tip]).starts_with('-'));
    set_tip_pass(&dir, &tip);
    let out = close_with(&dir, "human:gag", &["--force"]);
    assert!(
        !out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("task_close_unmerged"));
    assert_eq!(task_state(&dir), Some(text("REPORTED")));
}

#[test]
fn forceclose_r3_close_unmerged_reported_refused_with_promote() {
    let dir = fixture();
    touch_audit(&dir);
    let (main, tip) = attach_repo_with_work(&dir, false);
    set_tip_pass(&dir, &tip);
    let out = close(&dir, "human:gag");
    assert!(!out.status.success(), "unmerged close must fail");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        stderr.contains("task_close_unmerged")
            && stderr.contains("review promote")
            && stderr.contains(&main)
            && stderr.contains(&tip),
        "one refusal naming the exact promote command: {stderr}"
    );
    assert_eq!(task_state(&dir), Some(text("REPORTED")));
    // The printed promote command is in the next line, ready to run.
    assert!(
        stderr
            .lines()
            .any(|line| line.starts_with("next: wefton review promote")),
        "next line: {stderr}"
    );
    // A waiver settles review only until the commit lands.
    let out = close_with(&dir, "human:gag", &["--force", "--waive-review", "ship it"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("next: wefton review promote"));
    assert_eq!(task_state(&dir), Some(text("REPORTED")));
}

#[test]
fn forceclose_r3_close_squash_reports_landed_and_empty_change_is_safe() {
    for empty in [false, true] {
        let dir = fixture();
        touch_audit(&dir);
        attach_repo(&dir);
        let repo = dir.path().join("repo");
        let commit = |message: &str| {
            git_in(&repo, &["add", "."]);
            git_in(
                &repo,
                &[
                    "-c",
                    "user.email=t@t.invalid",
                    "-c",
                    "user.name=t",
                    "commit",
                    "--allow-empty",
                    "-qm",
                    message,
                ],
            );
        };
        git_in(&repo, &["checkout", "-q", "-b", "worker"]);
        if !empty {
            std::fs::write(repo.join("note"), "draft").unwrap();
            commit("draft");
            std::fs::write(repo.join("note"), "final").unwrap();
        }
        commit("reported");
        let tip = git_in(&repo, &["rev-parse", "HEAD"]);
        git_in(&repo, &["checkout", "-q", "main"]);
        std::fs::write(repo.join("other"), "main only").unwrap();
        if !empty {
            std::fs::write(repo.join("note"), "final").unwrap();
        }
        commit("squash plus unrelated work");
        assert_ne!(tip, git_in(&repo, &["rev-parse", "HEAD"]));
        set_tip_pass(&dir, &tip);
        let out = close(&dir, "human:gag");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        // An unmerged empty commit has no work at risk, but it has no
        // changed files that could establish a content match either.
        let status = if empty { "merged=false" } else { "merged=true" };
        assert!(String::from_utf8_lossy(&out.stdout).contains(status));
        assert_eq!(
            String::from_utf8_lossy(&out.stderr).contains("review promote"),
            empty
        );
        let shown = show(&dir, "human:gag");
        assert!(shown.status.success());
        if !empty {
            assert!(!String::from_utf8_lossy(&shown.stderr).contains("review promote"));
        }
        assert_eq!(task_state(&dir), Some(text("DONE")));
    }
}

#[test]
fn forceclose_r3_close_merged_and_same_content_close_as_before() {
    // Already on main: the tip is the main head itself.
    let dir = fixture();
    touch_audit(&dir);
    let (main, _tip) = attach_repo_with_work(&dir, false);
    set_tip_pass(&dir, &main);
    let out = close(&dir, "human:gag");
    assert!(
        out.status.success(),
        "merged close: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("merged=true"));
    assert_eq!(task_state(&dir), Some(text("DONE")));
    // Same content under another commit (cherry-picked onto main).
    let dir = fixture();
    touch_audit(&dir);
    let (_main, tip) = attach_repo_with_work(&dir, true);
    set_tip_pass(&dir, &tip);
    let out = close(&dir, "human:gag");
    assert!(
        out.status.success(),
        "same-content close: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(task_state(&dir), Some(text("DONE")));
    // No commit at all: a waived close still closes as before.
    let dir = fixture();
    touch_audit(&dir);
    attach_repo_with_work(&dir, false);
    let out = close_with(&dir, "human:gag", &["--force", "--waive-review", "no work"]);
    assert!(
        out.status.success(),
        "no-commit waive close: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(task_state(&dir), Some(text("DONE")));
}

#[test]
fn forceclose_r3_drop_unmerged_says_closed_without_merging() {
    let dir = fixture();
    touch_audit(&dir);
    let (_main, tip) = attach_repo_with_work(&dir, false);
    set_tip_pass(&dir, &tip);
    let out = close_with(&dir, "human:gag", &["--drop", "--reason", "not wanted"]);
    assert!(
        out.status.success(),
        "drop: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        stdout.contains(&format!(
            "closed WITHOUT merging: not wanted, the work stays at {tip}"
        )),
        "drop output: {stdout}"
    );
    assert_eq!(task_state(&dir), Some(text("CANCELLED")));
    let drops: Vec<String> = audit_actions(&dir)
        .into_iter()
        .filter(|(action, _, _)| action == "task.drop")
        .map(|(_, _, data)| format!("{data:?}"))
        .collect();
    assert!(
        drops
            .iter()
            .any(|data| data.contains("closed WITHOUT merging: not wanted") && data.contains(&tip)),
        "drop audit says so: {drops:?}"
    );
}

#[test]
fn forceclose_r3_waive_by_expired_leader_refused_with_audit_log() {
    let dir = fixture();
    touch_audit(&dir);
    lease_expired(&dir, LEADER);
    let actor = format!("agent:{LEADER}");
    let out = close_with(&dir, &actor, &["--force", "--waive-review", "ship it"]);
    assert!(!out.status.success(), "an expired leader must not waive");
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        stderr.contains("leader_lease_expired") && stderr.contains("leader renew"),
        "expired refusal: {stderr}"
    );
    assert_eq!(task_state(&dir), Some(text("REPORTED")));
    // The command did not revive the lease.
    let row = project_store(&dir).get("leases", PROJECT).unwrap().unwrap();
    assert_eq!(
        row.fields.get("expiresAt"),
        Some(&text("2001-01-01T00:00:00.000Z")),
        "the expired lease stays expired"
    );
}

#[test]
fn forceclose_r3_waive_by_expired_leader_restored_backup_refused() {
    // A restored backup is the same files in a new folder: audit.log and
    // an expired lease among them. Copy the fixture as restore leaves it.
    let dir = fixture();
    touch_audit(&dir);
    lease_expired(&dir, LEADER);
    let restored = tempfile::tempdir().unwrap();
    fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                std::fs::create_dir_all(&target).unwrap();
                copy_tree(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), &target).unwrap();
            }
        }
    }
    copy_tree(dir.path(), restored.path());
    let actor = format!("agent:{LEADER}");
    let out = close_with(&restored, &actor, &["--force", "--waive-review", "ship it"]);
    assert!(
        !out.status.success(),
        "a restored expired leader must not waive"
    );
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        stderr.contains("leader_lease_expired"),
        "restored refusal: {stderr}"
    );
    assert_eq!(task_state(&restored), Some(text("REPORTED")));
}

#[test]
fn forceclose_r4_drop_external_landing_closes_without_drop_receipt() {
    let dir = fixture();
    let (_, tip) = attach_repo_with_work(&dir, false);
    set_tip_pass(&dir, &tip);
    git_in(&dir.path().join("repo"), &["merge", "--ff-only", "worker"]);
    let result = close_with(
        &dir,
        "human:operator",
        &["--drop", "--reason", "not shipping"],
    );
    assert!(result.status.success(), "{result:?}");
    assert_eq!(task_state(&dir), Some(text("DONE")));
    let out = String::from_utf8_lossy(&result.stdout);
    assert!(out.contains("already") && !out.contains("WITHOUT"), "{out}");
    assert!(!task_row(&dir, "task-1").contains_key("droppedAt"));
    assert_close_audited(&dir, "human:operator");
}

#[test]
fn forceclose_r4_expired_leader_cannot_use_batch_or_set_due() {
    for verb in ["waive", "drop", "due"] {
        let dir = fixture();
        lease_expired(&dir, LEADER);
        touch_audit(&dir);
        let locks = dir.path().join("locks");
        std::fs::create_dir_all(&locks).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&locks, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let actor = format!("agent:{LEADER}");
        let mut command = crate::harness::ext::wefton_command();
        if verb == "due" {
            command.args([
                "task",
                "set-due",
                "task-1",
                "--due",
                "2031-01-01T00:00:00Z",
                "--actor",
                &actor,
                "--project",
                PROJECT,
            ]);
        } else {
            let mut cmd = vec![
                "task",
                "close",
                "task-1",
                "--actor",
                &actor,
                "--project",
                PROJECT,
            ];
            if verb == "drop" {
                cmd.extend(["--drop", "--reason", "no"]);
            } else {
                cmd.extend(["--force", "--waive-review", "urgent"]);
            }
            let path = dir.path().join("batch.jsonl");
            std::fs::write(&path, format!("{}\n", serde_json::json!({"cmd":cmd}))).unwrap();
            command.args(["batch", "--json", "--file"]).arg(path);
        }
        command
            .arg("--data-dir")
            .arg(dir.path())
            .env("WEFTON_AGENT_ID", LEADER)
            .env("WEFTON_PROJECT", PROJECT);
        let out = crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(60))
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            !out.status.success()
                && !text.contains("authorization lock unavailable")
                && text.contains(&format!("leader renew --agent {LEADER}"))
                && text.contains(&format!("--project {PROJECT}"))
                && text.contains(&format!("--actor {actor}")),
            "{verb}: {text}"
        );
        assert_eq!(
            project_store(&dir)
                .get("leases", PROJECT)
                .unwrap()
                .unwrap()
                .fields["expiresAt"],
            self::text("2001-01-01T00:00:00.000Z")
        );
        assert_eq!(task_state(&dir), Some(self::text("REPORTED")));
    }
}

#[test]
fn forceclose_r4_only_finish_task_writes_done() {
    use std::io::Read;
    let writer = regex::Regex::new(
        r#"(?:\bput_state\([^;]{0,120},|(?:\bput\([^;]{0,100},|\()\s*"state"(?:\.\w+\(\))?\s*,|\[\s*"state"\s*\]\s*=)\s*(?:[\w:]+\(\s*)?(?:"DONE"|TaskState::Done)"#,
    ).unwrap();
    // Inline fixtures also construct maps of already-finished tasks. Skip
    // only the test module, keeping production code after its closing brace.
    let test_module = regex::Regex::new(r"(?ms)^#\[cfg\(test\)\]\s+mod \w+ \{\r?\n.*?^\}").unwrap();
    let sample = r#"#[cfg(test)]
mod tests {
    fn fixture() { put_state(tasks, patch, "DONE"); }
}
fn after() { put(patch, "state".to_owned(), text("DONE")); }"#;
    let production = test_module.replace_all(sample, "");
    assert_eq!(writer.find_iter(&production).count(), 1);
    assert!(production.contains("fn after()"));
    for planted in [
        r#"put(fields, "state".to_owned(), text("DONE"))"#,
        r#"BTreeMap::from([("state".to_string(), JsonValue::String("DONE".into()))])"#,
        r#"put_state(tasks, &mut patch, "DONE")"#,
        r#"current.fields.insert("state".into(), text("DONE"))"#,
        r#"task.fields.insert("state".to_string(), JsonValue::String("DONE".into()))"#,
        r#"task["state"] = "DONE""#,
    ] {
        assert!(writer.is_match(planted), "{planted}");
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let mut dirs = Vec::new();
    let mut count = 0;
    for entry in std::fs::read_dir(root).unwrap() {
        count += 1;
        assert!(count < 20_000);
        let entry = entry.unwrap();
        let src = entry.path().join("src");
        if entry.file_type().unwrap().is_dir() && src.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            dirs.push(src);
        }
    }
    let mut writers = Vec::new();
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            count += 1;
            assert!(count < 20_000);
            let entry = entry.unwrap();
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                dirs.push(path);
            } else if kind.is_file()
                && path.extension().is_some_and(|ext| ext == "rs")
                && !entry.file_name().to_string_lossy().ends_with("_tests.rs")
            {
                let mut src = String::new();
                std::fs::File::open(&path)
                    .unwrap()
                    .take(2 << 20)
                    .read_to_string(&mut src)
                    .unwrap();
                assert!(src.len() < 2 << 20);
                let src = test_module.replace_all(&src, "");
                for found in writer.find_iter(&src) {
                    let function = src[..found.start()]
                        .rsplit_once("fn ")
                        .unwrap()
                        .1
                        .split('(')
                        .next()
                        .unwrap();
                    writers.push((
                        path.strip_prefix(root).unwrap().to_owned(),
                        function.to_owned(),
                    ));
                }
            }
        }
    }
    writers.sort();
    assert_eq!(
        writers,
        [
            (
                std::path::PathBuf::from("messages/src/task_lifecycle/flow/close.rs"),
                "finish_task".to_string()
            ),
            (
                std::path::PathBuf::from("review/src/review_record/settle.rs"),
                "record_under_review_lock".to_string()
            ),
        ]
    );
    // SECONDLOOK closes advisory (second-look sample) tasks when their verdict
    // is recorded. That DONE write must stay inside the advisory branch:
    // ordinary tasks still close only through finish_task.
    let settle = std::fs::read_to_string(root.join("review/src/review_record/settle.rs")).unwrap();
    let settle_lines: Vec<&str> = settle.lines().collect();
    let mut gated = 0;
    for (at, line) in settle_lines.iter().enumerate() {
        if line.contains("text(\"DONE\")") {
            let context = settle_lines[at.saturating_sub(3)..at].join("\n");
            assert!(
                context.contains("if advisory"),
                "settle.rs DONE write escaped the advisory branch: {context}"
            );
            gated += 1;
        }
    }
    assert_eq!(gated, 1, "one advisory DONE write in settle.rs");
}
