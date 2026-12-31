#![cfg(target_os = "linux")]
//! From PASS to "in the project's main" with no word of the leader, even
//! when main has moved on: conflict -> join sent -> joined -> join review
//! -> main. Through the real installed commands with stand-in worker and
//! reviewer seats.

use crate::harness;
use crate::harness::review_loop::*;
use std::path::{Path, PathBuf};
use std::time::Duration;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{StorePort, StoredRecord};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

const PROJECT: &str = "proj_00000000000000000000000000000aa1";
const TASK: &str = "t-join";
const WORKER: &str = "agent_000000000000000000000000000000e1";
const REVIEWER: &str = "agent_000000000000000000000000000000e2";
const LEADER: &str = "agent_000000000000000000000000000000e3";
const WORKER_ACTOR: &str = "agent:agent_000000000000000000000000000000e1";
const REVIEWER_ACTOR: &str = "agent:agent_000000000000000000000000000000e2";
const HUMAN: &str = "human:operator";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn bind(path: &Path) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: path.into(),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 0,
    })
}

fn run(root: &Path, args: &[&str]) -> harness::ext::CliOutput {
    harness::ext::run_wefton(root, args)
}

fn git(worktree: &Path, args: &[&str]) {
    let status = wefton_testkit::git::command()
        .current_dir(worktree)
        .args(args)
        .status()
        .expect("git spawn");
    assert!(status.success(), "git {args:?} failed in {worktree:?}");
}

fn git_out(worktree: &Path, args: &[&str]) -> String {
    let output = wefton_testkit::git::command()
        .current_dir(worktree)
        .args(args)
        .output()
        .expect("git spawn");
    assert!(
        output.status.success(),
        "git {args:?} failed in {worktree:?}: {output:?}"
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

fn git_commit(worktree: &Path, message: &str) {
    git(worktree, &["add", "-A"]);
    git(
        worktree,
        &[
            "-c",
            "user.email=join@example.invalid",
            "-c",
            "user.name=join",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            message,
        ],
    );
}

fn temp_root() -> Root {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    Root(dir)
}

struct Rig {
    /// Owns the temp dir for the rig's lifetime; never read directly.
    #[allow(dead_code)]
    root: Root,
    /// Canonical data dir: the report guard pins worktrees by canonical path.
    dir: PathBuf,
    repo: PathBuf,
    wt: PathBuf,
    /// The seat outside the data dir. Integrate needs the seat inside
    /// (the exact worktree path); the report guard's git is confined
    /// inside and the test hosts have no bubblewrap, so the stand-in
    /// worker steps out to report and back in to promote.
    seat_outside: PathBuf,
    _outside: tempfile::TempDir,
}

fn put(store: &FileStore, collection: &str, id: &str, fields: Vec<(&str, JsonValue)>) {
    store
        .insert(
            collection,
            &wefton_state_ports::store::InsertRecord {
                id: id.into(),
                fields: fields
                    .into_iter()
                    .map(|(key, value)| (key.to_string(), value))
                    .collect(),
            },
        )
        .unwrap();
}

/// A project whose worker passed its review at a tip that descends from
/// the project main's base commit.
fn rig() -> Rig {
    rig_with_pinned_commit(false)
}

fn rig_with_pinned_commit(discarded: bool) -> Rig {
    let root = temp_root();
    let dir = root.path().canonicalize().unwrap();
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    std::fs::write(repo.join("base.txt"), "base\n").unwrap();
    std::fs::write(repo.join("f.txt"), "base\n").unwrap();
    git_commit(&repo, "base");
    if discarded {
        std::fs::write(repo.join("discarded.txt"), "from discarded main\n").unwrap();
        git_commit(&repo, "discarded main change");
    }
    let base = git_out(&repo, &["rev-parse", "HEAD"]);

    let wt = dir.join("worktrees").join(PROJECT).join("worker");
    std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
    git_out(
        &dir,
        &[
            "clone",
            "--quiet",
            repo.to_str().unwrap(),
            wt.to_str().unwrap(),
        ],
    );
    git(&wt, &["config", "user.name", "Worker"]);
    git(&wt, &["config", "user.email", "worker@example.com"]);
    git(
        &wt,
        &[
            "checkout",
            "-B",
            &harness::git_repo::worker_branch(PROJECT, "worker"),
            &base,
        ],
    );
    std::fs::write(wt.join("f.txt"), "worker\n").unwrap();
    git_commit(&wt, "worker change");
    let tip = git_out(&wt, &["rev-parse", "HEAD"]);

    put(
        &bind(&dir),
        "projects",
        PROJECT,
        vec![
            ("repo", text(repo.to_str().unwrap())),
            (
                "policy",
                JsonValue::Object(
                    [(
                        "review".to_string(),
                        JsonValue::Object(
                            [("diversity".to_string(), text("off"))]
                                .into_iter()
                                .collect(),
                        ),
                    )]
                    .into_iter()
                    .collect(),
                ),
            ),
        ],
    );
    let catalog: Vec<JsonValue> = ["gpt-5.6-terra", "gpt-5.6-sol"]
        .map(|model| {
            JsonValue::Object(
                [
                    ("model".to_string(), text(model)),
                    ("cli".to_string(), text("openai.codex")),
                    ("cliId".to_string(), text(model)),
                    (
                        "efforts".to_string(),
                        JsonValue::Array([text("low"), text("high")].into()),
                    ),
                ]
                .into_iter()
                .collect(),
            )
        })
        .into();
    put(
        &bind(&dir),
        "model-policy",
        "policy",
        vec![("catalog", JsonValue::Array(catalog))],
    );
    let store = bind(&dir.join("projects").join(PROJECT));
    for (id, role, model) in [
        (WORKER, "worker", "gpt-5.6-terra"),
        (REVIEWER, "reviewer", "gpt-5.6-sol"),
        (LEADER, "leader", "gpt-5.6-terra"),
    ] {
        let mut fields = vec![
            ("projectId", text(PROJECT)),
            ("role", text(role)),
            ("name", text(role)),
            ("status", text("IDLE")),
            ("runtimePluginId", text("openai.codex")),
            ("modelId", text(model)),
            ("effort", text("high")),
            ("createdAt", text("2025-01-01T00:00:00.000Z")),
            (
                "modelSelection",
                JsonValue::Object(
                    [
                        ("model".to_string(), text("explicit")),
                        ("effort".to_string(), text("explicit")),
                    ]
                    .into_iter()
                    .collect(),
                ),
            ),
        ];
        if id == WORKER {
            fields.push(("worktree", text(wt.to_str().unwrap())));
            fields.push(("base", text(&base)));
        }
        put(&store, "agents", id, fields);
    }
    put(
        &store,
        "tasks",
        TASK,
        vec![
            ("projectId", text(PROJECT)),
            ("assignee", text(WORKER)),
            ("state", text("REPORTED")),
            ("description", text("change f.txt")),
            ("summary", text("original report")),
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
            ("assignedBase", text(&base)),
            ("tip", text(&tip)),
            (
                "reviews",
                JsonValue::Array(vec![JsonValue::Object(
                    [
                        ("id".to_string(), text("join-pass-1")),
                        ("verdict".to_string(), text("PASS")),
                        (
                            "reportRevision".to_string(),
                            JsonValue::Number(JsonNumber::Unsigned(1)),
                        ),
                        ("reviewerAgentId".to_string(), text(REVIEWER)),
                        ("reviewedOid".to_string(), text(&tip)),
                    ]
                    .into_iter()
                    .collect(),
                )]),
            ),
        ],
    );
    // Outside the data folder, and gone with the rig.
    let outside = tempfile::tempdir().unwrap();
    let seat_outside = outside.path().canonicalize().unwrap().join("seat");
    Rig {
        root,
        dir: dir.clone(),
        repo,
        wt,
        seat_outside,
        _outside: outside,
    }
}

impl Rig {
    fn dir(&self) -> &Path {
        &self.dir
    }
    fn store(&self) -> FileStore {
        bind(&self.dir().join("projects").join(PROJECT))
    }
    fn task(&self) -> StoredRecord {
        self.store().get("tasks", TASK).unwrap().unwrap()
    }
    /// Where the worker's seat stands right now.
    fn seat(&self) -> PathBuf {
        let agent = self.store().get("agents", WORKER).unwrap().unwrap();
        match agent.fields.get("worktree") {
            Some(JsonValue::String(worktree)) => PathBuf::from(worktree),
            _ => panic!("worker seat has no worktree"),
        }
    }
    /// Move the seat inside (to promote) or outside (to report) the data dir.
    fn set_seat(&self, inside: bool) {
        let target = if inside {
            self.wt.clone()
        } else {
            self.seat_outside.clone()
        };
        let current = self.seat();
        if current == target {
            return;
        }
        std::fs::rename(&current, &target).unwrap();
        self.store()
            .update("agents", WORKER, None, &mut |agent| {
                agent
                    .fields
                    .insert("worktree".into(), text(target.to_str().unwrap()));
                Ok(Some(agent.clone()))
            })
            .unwrap();
        assert_eq!(self.seat(), target);
    }
    fn main(&self) -> String {
        git_out(&self.repo, &["rev-parse", "main"])
    }
    /// Main moves with a conflicting change to f.txt.
    fn move_main_conflicting(&self) -> String {
        std::fs::write(self.repo.join("f.txt"), "main\n").unwrap();
        git_commit(&self.repo, "main change");
        self.main()
    }
    /// Main moves without touching the worker's files.
    fn move_main_clean(&self) -> String {
        std::fs::write(self.repo.join("other.txt"), "main\n").unwrap();
        git_commit(&self.repo, "main other change");
        self.main()
    }
    fn promote(&self, main: &str) -> harness::ext::CliOutput {
        self.set_seat(true);
        run(
            self.dir(),
            &[
                "review",
                "promote",
                "--task",
                TASK,
                "--project",
                PROJECT,
                "--expect-main",
                main,
                "--actor",
                HUMAN,
                "--no-check-reason",
                "join flow test",
            ],
        )
    }
    /// The stand-in worker merges `target` into its branch, resolving the
    /// conflict in f.txt by hand, and returns the merge commit.
    fn worker_merge(&self, target: &str) -> String {
        let seat = self.seat();
        git(&seat, &["fetch", "--quiet", "origin"]);
        let merged = wefton_testkit::git::command()
            .current_dir(&seat)
            .args(["merge", "--no-commit", target])
            .status()
            .expect("git merge spawn");
        assert!(
            !merged.success(),
            "the test setup must conflict so the worker resolves by hand"
        );
        assert!(
            seat.join(".git/MERGE_HEAD").is_file(),
            "a real conflict leaves MERGE_HEAD behind"
        );
        std::fs::write(seat.join("f.txt"), "both\n").unwrap();
        git_commit(&seat, "join main");
        git_out(&seat, &["rev-parse", "HEAD"])
    }
    /// The stand-in worker reports through the installed binary. Needs
    /// bubblewrap: the report guard's git runs confined.
    fn worker_report_binary(&self, tip: &str) -> harness::ext::CliOutput {
        run(
            self.dir(),
            &[
                "task",
                "report",
                TASK,
                "--summary",
                &format!("done joined main tip={tip}"),
                "--actor",
                WORKER_ACTOR,
            ],
        )
    }
    /// The stand-in worker reports through the same `task report` entry
    /// the binary calls, in-process, with the seat outside the data dir:
    /// the test hosts have no bubblewrap and the report guard's git runs
    /// confined under it.
    fn worker_report(&self, tip: &str) -> (wefton_cli::cli_output::ExitCode, String) {
        self.set_seat(false);
        use std::sync::Arc;
        let backend = Arc::new(wefton_testkit::isolation::FakeBackend::new());
        let factory: wefton::task_close::CheckEnvFactory = Arc::new(
            move |data_dir: &Path, state: Arc<dyn wefton_state_ports::store::StatePorts>| {
                wefton::host_check_environment_with_override(
                    data_dir,
                    state,
                    backend.clone(),
                    wefton_contracts::platform_records::BackendProbeResult {
                        interface_revision:
                            wefton_contracts::platform_records::interface_revision(),
                        schema_version: wefton_contracts::platform_records::schema_version(),
                        request_id: "join-probe".into(),
                        scope: wefton_contracts::platform_records::PlatformScope {
                            os: "linux".into(),
                            user_identity: "worker".into(),
                            data_dir_identity: "/tmp".into(),
                            project_id: None,
                        },
                        reason_code: "ok".into(),
                        status: wefton_contracts::platform_records::BackendProbeStatus::Supported,
                        backend_id: "fake-backend".into(),
                        observed_integration: None,
                        os_version: None,
                        interactive_session:
                            wefton_contracts::platform_records::InteractiveSessionStatus::Unconfirmed,
                        capabilities: vec![],
                        observed_at: std::time::SystemTime::UNIX_EPOCH,
                        fix_keys: vec![],
                    },
                )
            },
        );
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: self.dir().to_path_buf(),
            data_source: "test".into(),
            actor: Some(WORKER_ACTOR.into()),
            project: Some(PROJECT.into()),
            json_output: true,
            platform: "linux".into(),
        };
        let args = [
            "task".to_string(),
            "report".to_string(),
            TASK.to_string(),
            "--summary".to_string(),
            format!("done joined main tip={tip}"),
            "--actor".to_string(),
            WORKER_ACTOR.to_string(),
        ];
        let mut out = Vec::new();
        let code =
            wefton::task_close::dispatch_with_env(&args, &context, Some(factory), None, &mut out)
                .expect("task report dispatches");
        (code, String::from_utf8_lossy(&out).into_owned())
    }
    fn worker_merge_clean(&self, target: &str) -> String {
        let seat = self.seat();
        git(&seat, &["fetch", "--quiet", "origin"]);
        git(
            &seat,
            &[
                "-c",
                "user.email=join@example.invalid",
                "-c",
                "user.name=join",
                "-c",
                "commit.gpgsign=false",
                "merge",
                "--quiet",
                target,
            ],
        );
        git_out(&seat, &["rev-parse", "HEAD"])
    }
    fn reviewer_record(&self, verdict: &str) -> harness::ext::CliOutput {
        let task = self.task();
        let request = match task.fields.get("reviewRequestMessageId") {
            Some(JsonValue::String(request)) => request.clone(),
            other => panic!("no pending review request: {other:?}"),
        };
        run(
            self.dir(),
            &[
                "review",
                "record",
                TASK,
                "--project",
                PROJECT,
                "--actor",
                REVIEWER_ACTOR,
                "--reviewer",
                REVIEWER,
                "--verdict",
                verdict,
                "--request",
                &request,
            ],
        )
    }
}

fn restack_of(task: &StoredRecord) -> std::collections::BTreeMap<String, JsonValue> {
    match task.fields.get("restack") {
        Some(JsonValue::Object(restack)) => restack.clone(),
        other => panic!("no restack row: {other:?}"),
    }
}

/// Conflict -> sent back -> joined -> join review -> main, without a word
/// of the leader: the host asks the SAME reviewer by itself. Needs
/// bubblewrap: the join review is assigned while the seat stands inside
/// the data dir, where git runs confined. No `review assign` is ever run
/// by hand here; the test drives only the stand-in worker, the stand-in
/// reviewer, and promote reruns.
#[test]
fn join_host_driven_full_flow() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let rig = rig();
    let target = rig.move_main_conflicting();

    // 1. Promote meets the conflict: it names the file and sends the task
    // back to its worker as a join step, by itself.
    let out = rig.promote(&target);
    assert!(!out.status.success(), "promote must stop at the conflict");
    let stdout = out.stdout_str();
    assert!(stdout.contains("join_sent"), "{stdout}");
    assert!(stdout.contains("f.txt"), "{stdout}");
    assert!(stdout.contains(WORKER), "{stdout}");
    let stderr = out.stderr_str();
    assert!(
        stderr.contains("merge"),
        "the next line names the merge step: {stderr}"
    );
    let task = rig.task();
    let restack = restack_of(&task);
    assert_eq!(restack.get("kind"), Some(&text("join")));
    assert_eq!(restack.get("state"), Some(&text("pending")));
    // The row keeps ids; the conflict names travel in the message only.
    assert!(
        !restack.contains_key("joinFiles"),
        "no conflict list is stored: {restack:?}"
    );
    assert_eq!(restack.get("reviewer"), Some(&text(REVIEWER)));
    assert_eq!(
        task.fields.get("joins"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1)))
    );
    // One atomic join: the restack row, the worker message and the queued
    // run belong together.
    let store = rig.store();
    let messages = store
        .list("messages", &|row| {
            row.fields.get("task_id") == Some(&text(TASK))
                && matches!(
                    row.fields.get("body"),
                    Some(JsonValue::Object(body)) if body.get("kind") == Some(&text("join_request"))
                )
        })
        .unwrap();
    assert_eq!(messages.len(), 1, "one join request is sent");
    let runs = store
        .list("runs", &|row| row.fields.get("taskId") == Some(&text(TASK)))
        .unwrap();
    assert_eq!(runs.len(), 1, "one worker run is queued");
    assert_eq!(
        runs[0].fields.get("requestMessageId"),
        Some(&text(&messages[0].id))
    );
    assert_eq!(
        restack.get("id"),
        Some(&text(&messages[0].id)),
        "the restack row carries the message id"
    );

    // 2. The stand-in worker merges main, resolves f.txt by hand, reports.
    let joined = rig.worker_merge(&target);
    let out = rig.worker_report_binary(&joined);
    assert!(
        out.status.success(),
        "join report: {}{}",
        out.stdout_str(),
        out.stderr_str()
    );
    let task = rig.task();
    let restack = restack_of(&task);
    assert_eq!(restack.get("state"), Some(&text("reported")));
    assert_eq!(restack.get("target"), Some(&text(&target)));
    // Three ids, no scope: the reported tip joins the passed commit and
    // the asked main, and the review scope is derived from them.
    assert_eq!(restack.get("joinTip"), Some(&text(&joined)));
    assert_eq!(
        task.fields.get("restackScope"),
        Some(&JsonValue::Null),
        "a join stores no scope: {restack:?}"
    );
    assert_eq!(task.fields.get("reviews"), Some(&JsonValue::Array(vec![])));

    // 3. Promote asks the SAME reviewer for the join review, by itself.
    let out = rig.promote(&target);
    assert!(!out.status.success(), "promote waits for the join review");
    assert!(
        out.stdout_str().contains("join_review_requested"),
        "{}{}",
        out.stdout_str(),
        out.stderr_str()
    );
    let task = rig.task();
    assert_eq!(
        task.fields.get("reviewerAgentId"),
        Some(&text(REVIEWER)),
        "the same reviewer judges the join"
    );
    let diff = match task.fields.get("diffText") {
        Some(JsonValue::String(diff)) => diff.clone(),
        other => panic!("the packet carries the join diff: {other:?}"),
    };
    let tip = match task.fields.get("tip") {
        Some(JsonValue::String(tip)) => tip.clone(),
        _ => panic!("no tip"),
    };
    assert!(diff.contains("parents:"), "{diff}");
    assert!(diff.contains(&target), "{diff}");
    assert!(
        diff.contains("judge only the decisions in this diff"),
        "{diff}"
    );
    assert!(diff.contains("conflicting files: f.txt"), "{diff}");
    assert!(diff.contains("remerge diff:"), "{diff}");
    assert!(diff.contains("+both"), "{diff}");
    assert_eq!(tip, joined);

    // 4. The stand-in reviewer passes the join.
    let out = rig.reviewer_record("PASS");
    assert!(out.status.success(), "join verdict: {}", out.stderr_str());
    let task = rig.task();
    let restack = restack_of(&task);
    assert_eq!(restack.get("state"), Some(&text("settled")));
    assert_eq!(task.fields.get("assignedBase"), Some(&text(&target)));

    // 5. Promote lands the join on main.
    let out = rig.promote(&target);
    assert!(
        out.status.success(),
        "promote after join PASS: {}{}",
        out.stdout_str(),
        out.stderr_str()
    );
    assert_eq!(rig.main(), joined, "main fast-forwards to the join");
    let task = rig.task();
    assert!(
        task.fields.contains_key("integratedBatch"),
        "the task is integrated"
    );

    // 6. A rerun after landing (a post-crash retry) says so.
    let out = rig.promote(&target);
    assert!(out.status.success());
    assert!(
        out.stdout_str().contains("already_promoted"),
        "{}",
        out.stdout_str()
    );
}

/// The same flow where the host cannot ask by itself (the test hosts have
/// no bubblewrap): the join_review_needed answer names the reviewer and
/// the complete assign command, the leader runs it verbatim, and the join
/// still lands. On hosts with bubblewrap the host asks by itself and the
/// hand assign is skipped.
#[test]
fn join_fallback_assign_full_flow() {
    let rig = rig();
    let target = rig.move_main_conflicting();

    // 1. Promote meets the conflict and sends the join by itself.
    let out = rig.promote(&target);
    assert!(!out.status.success(), "promote must stop at the conflict");
    assert!(out.stdout_str().contains("join_sent"));

    // 2. The stand-in worker merges main, resolves f.txt by hand, reports.
    let joined = rig.worker_merge(&target);
    let (code, stdout) = rig.worker_report(&joined);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "join report: {stdout}"
    );

    // 3. The join review: by the host itself when it can, else by the
    // named command, verbatim.
    let out = rig.promote(&target);
    assert!(!out.status.success(), "promote waits for the join review");
    eprintln!(
        "promote2 stdout={} stderr={}",
        out.stdout_str(),
        out.stderr_str()
    );
    if out.stdout_str().contains("join_review_requested") {
        // The host asked by itself.
    } else {
        let stdout = out.stdout_str();
        assert!(stdout.contains("join_review_needed"), "{stdout}");
        assert!(stdout.contains(REVIEWER), "{stdout}");
        let stderr = out.stderr_str();
        assert!(
            stderr.contains("review assign"),
            "the answer names the assign command: {stderr}"
        );
        rig.set_seat(false);
        let assign = run(
            rig.dir(),
            &[
                "review",
                "assign",
                TASK,
                "--project",
                PROJECT,
                "--actor",
                HUMAN,
                "--reviewer",
                REVIEWER,
            ],
        );
        assert!(
            assign.status.success(),
            "fallback assign runs verbatim: {}{}",
            assign.stdout_str(),
            assign.stderr_str()
        );
        rig.set_seat(true);
    }
    let task = rig.task();
    assert_eq!(
        task.fields.get("reviewerAgentId"),
        Some(&text(REVIEWER)),
        "the same reviewer judges the join"
    );
    let diff = match task.fields.get("diffText") {
        Some(JsonValue::String(diff)) => diff.clone(),
        other => panic!("the packet carries the join diff: {other:?}"),
    };
    assert!(diff.contains("parents:"), "{diff}");
    assert!(
        diff.contains("judge only the decisions in this diff"),
        "{diff}"
    );
    assert!(diff.contains("conflicting files: f.txt"), "{diff}");
    assert!(diff.contains("+both"), "{diff}");

    // 4. The stand-in reviewer passes the join; 5. promote lands it.
    let out = rig.reviewer_record("PASS");
    assert!(out.status.success(), "join verdict: {}", out.stderr_str());
    let out = rig.promote(&target);
    assert!(
        out.status.success(),
        "promote after join PASS: {}{}",
        out.stdout_str(),
        out.stderr_str()
    );
    assert_eq!(rig.main(), joined, "main fast-forwards to the join");
    assert!(
        rig.task().fields.contains_key("integratedBatch"),
        "the task is integrated"
    );
}

#[test]
fn livefind4_promote_explains_task_still_in_rework() {
    let rig = rig();
    rig.store()
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("state".into(), text("IN_PROGRESS"));
            row.fields.insert(
                "reworkRound".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            Ok(None)
        })
        .unwrap();
    let out = rig.promote(&rig.main());
    assert!(!out.status.success());
    let output = format!("{}{}", out.stdout_str(), out.stderr_str());
    assert!(
        output.contains("in rework") && output.contains(TASK),
        "{output}"
    );
    assert!(output.contains("wefton task show"), "{output}");
    assert!(!output.contains("No ready rows fit"), "{output}");
    let shown = run(
        rig.dir(),
        &["task", "show", TASK, "--project", PROJECT, "--actor", HUMAN],
    );
    assert!(
        shown.status.success(),
        "{}{}",
        shown.stdout_str(),
        shown.stderr_str()
    );
}

#[test]
fn livefind4_promote_names_join_review_even_with_skip_receipt() {
    let rig = rig();
    let target = rig.move_main_conflicting();
    let sent = rig.promote(&target);
    assert!(!sent.status.success());
    assert!(sent.stdout_str().contains("join_sent"));
    let joined = rig.worker_merge(&target);
    let (code, stdout) = rig.worker_report(&joined);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "{stdout}"
    );
    rig.store()
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("tier".into(), text("T1"));
            let revision = row.fields.get("reportRevision").cloned().unwrap();
            let key = match &revision {
                JsonValue::Number(n) => n.as_u64().unwrap().to_string(),
                _ => panic!("missing revision"),
            };
            let mut receipt = std::collections::BTreeMap::from([
                ("tier".into(), row.fields.get("tier").cloned().unwrap()),
                ("tip".into(), row.fields.get("tip").cloned().unwrap()),
                ("reviewSkip".into(), text("review mode off")),
            ]);
            for name in ["ownerEpoch", "assignedBase"] {
                if let Some(value) = row.fields.get(name) {
                    receipt.insert(name.into(), value.clone());
                }
            }
            row.fields.remove("reviewerAgentId");
            row.fields.remove("reviewPartsRevision");
            row.fields
                .insert("reviews".into(), JsonValue::Array(vec![]));
            row.fields.insert(
                "reportDeliveries".into(),
                JsonValue::Object([(key, JsonValue::Object(receipt))].into()),
            );
            Ok(None)
        })
        .unwrap();
    let out = rig.promote(&target);
    assert!(!out.status.success());
    let text = out.stdout_str();
    assert!(
        text.contains("join_review_needed") || text.contains("join_review_requested"),
        "{text}"
    );
    assert!(!text.contains("No ready rows fit"), "{text}");
}

/// Main moved and the automatic merge is clean: promote does it, no review.
/// The worker's tip is itself a clean merge, which the old cherry-pick
/// stack could never apply, so this is red on main.
#[test]
fn join_clean_moved_main_promotes_without_review() {
    let rig = rig();
    let first = rig.move_main_clean();
    // The worker merges the moved main cleanly on its own.
    let merged = rig.worker_merge_clean(&first);
    // The task passed at the merge tip.
    rig.store()
        .update("tasks", TASK, None, &mut |task| {
            task.fields.insert("tip".into(), text(&merged));
            if let Some(JsonValue::Array(reviews)) = task.fields.get_mut("reviews")
                && let Some(JsonValue::Object(pass)) = reviews.first_mut()
            {
                pass.insert("reviewedOid".into(), text(&merged));
            }
            Ok(Some(task.clone()))
        })
        .unwrap();
    // Main moves again, still clean.
    std::fs::write(rig.repo.join("third.txt"), "main\n").unwrap();
    git_commit(&rig.repo, "main third change");
    let second = rig.main();

    let out = rig.promote(&second);
    assert!(
        out.status.success(),
        "clean moved main promotes: {}{}",
        out.stdout_str(),
        out.stderr_str()
    );
    let task = rig.task();
    assert!(
        !task.fields.contains_key("reviewRequestMessageId"),
        "no review is asked for a clean join"
    );
    assert!(
        task.fields.contains_key("integratedBatch"),
        "the task is integrated"
    );
    let main = rig.main();
    // The landed main holds both the worker's change and main's moves.
    let tree = git_out(&rig.repo, &["ls-tree", "-r", "--name-only", &main]);
    assert!(tree.contains("f.txt"), "{tree}");
    assert!(tree.contains("other.txt"), "{tree}");
    assert!(tree.contains("third.txt"), "{tree}");
    let show = git_out(&rig.repo, &["show", &format!("{main}:f.txt")]);
    assert_eq!(show, "worker");
    // The reviewed merge stays in history.
    let contains = wefton_testkit::git::command()
        .current_dir(&rig.repo)
        .args(["merge-base", "--is-ancestor", &merged, &main])
        .status()
        .unwrap();
    assert!(contains.success(), "the reviewed merge is kept");

    // A later, unrelated main commit must not change which commit the
    // promotion retry attributes to this task.
    std::fs::write(rig.repo.join("later.txt"), "later\n").unwrap();
    git_commit(&rig.repo, "later unrelated change");
    let later = rig.main();
    assert_ne!(later, main);
    let retry = rig.promote(&second);
    assert!(
        retry.status.success(),
        "{}{}",
        retry.stdout_str(),
        retry.stderr_str()
    );
    assert!(
        retry.stdout_str().contains("already_promoted"),
        "{}",
        retry.stdout_str()
    );
    assert!(retry.stdout_str().contains(&main), "{}", retry.stdout_str());
    assert!(
        !retry.stdout_str().contains(&later),
        "{}",
        retry.stdout_str()
    );
}

/// A join that carries more than the join: the worker's own change to a
/// file that never conflicted is named first in the packet.
#[test]
fn join_hidden_change_is_named_first() {
    let rig = rig();
    let target = rig.move_main_conflicting();
    let out = rig.promote(&target);
    assert!(!out.status.success());
    assert!(out.stdout_str().contains("join_sent"));

    let seat = rig.seat();
    git(&seat, &["fetch", "--quiet", "origin"]);
    let merged = wefton_testkit::git::command()
        .current_dir(&seat)
        .args(["merge", "--no-commit", &target])
        .status()
        .expect("git merge spawn");
    assert!(!merged.success(), "the setup must conflict");
    std::fs::write(seat.join("f.txt"), "both\n").unwrap();
    std::fs::write(seat.join("sneaky.txt"), "mine\n").unwrap();
    git_commit(&seat, "join main with extra");
    let joined = git_out(&seat, &["rev-parse", "HEAD"]);

    let (code, stdout) = rig.worker_report(&joined);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "{stdout}"
    );
    // Nothing is stored; the packet derives the hidden change and names
    // it first.
    let restack = restack_of(&rig.task());
    assert!(
        !restack.contains_key("joinHidden") && !restack.contains_key("joinOrdered"),
        "no hidden list is stored: {restack:?}"
    );

    let out = rig.promote(&target);
    assert!(!out.status.success());
    if out.stdout_str().contains("join_review_requested") {
        // The host asked by itself.
    } else {
        // No bubblewrap on this host: the leader runs the named command.
        assert!(out.stdout_str().contains("join_review_needed"));
        rig.set_seat(false);
        let assign = run(
            rig.dir(),
            &[
                "review",
                "assign",
                TASK,
                "--project",
                PROJECT,
                "--actor",
                HUMAN,
                "--reviewer",
                REVIEWER,
            ],
        );
        assert!(
            assign.status.success(),
            "fallback assign runs verbatim: {}{}",
            assign.stdout_str(),
            assign.stderr_str()
        );
        rig.set_seat(true);
    }
    let task = rig.task();
    let diff = match task.fields.get("diffText") {
        Some(JsonValue::String(diff)) => diff.clone(),
        other => panic!("the packet carries the join diff: {other:?}"),
    };
    let sneaky = diff.find("sneaky.txt").expect("hidden file named");
    let conflicted = diff.find("conflicting files").expect("conflicts named");
    assert!(
        sneaky < conflicted,
        "the hidden change is named first: {diff}"
    );
}

/// An empty remerge diff (main un-conflicted itself before the worker
/// merged): the PASS holds, no review is asked, checks run.
#[test]
fn join_empty_remerge_carries_the_pass() {
    let rig = rig();
    let first = rig.move_main_conflicting();
    let out = rig.promote(&first);
    assert!(!out.status.success());
    assert!(out.stdout_str().contains("join_sent"));

    // Main moves again and takes its conflicting change back.
    std::fs::write(rig.repo.join("f.txt"), "base\n").unwrap();
    git_commit(&rig.repo, "main takes back");
    let second = rig.main();

    // The worker's merge with the new main is clean: nothing resolved.
    let joined = rig.worker_merge_clean(&second);
    let (code, stdout) = rig.worker_report(&joined);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "{stdout}"
    );
    let task = rig.task();
    let restack = restack_of(&task);
    assert_eq!(restack.get("state"), Some(&text("settled")));
    // Settled by emptiness: the decision is the state, nothing is stored.
    assert!(
        !restack.contains_key("joinEmpty"),
        "no flag is stored: {restack:?}"
    );
    assert_eq!(task.fields.get("assignedBase"), Some(&text(&second)));
    let reviews = match task.fields.get("reviews") {
        Some(JsonValue::Array(reviews)) => reviews.clone(),
        other => panic!("the PASS is carried: {other:?}"),
    };
    assert_eq!(reviews.len(), 1);
    let JsonValue::Object(pass) = &reviews[0] else {
        panic!("pass row");
    };
    assert_eq!(pass.get("verdict"), Some(&text("PASS")));
    assert_eq!(pass.get("reviewedOid"), Some(&text(&joined)));
    assert!(
        !task.fields.contains_key("reviewRequestMessageId"),
        "no review is asked for an empty join"
    );

    let out = rig.promote(&second);
    assert!(
        out.status.success(),
        "promote after carried PASS: {}{}",
        out.stdout_str(),
        out.stderr_str()
    );
    assert_eq!(rig.main(), joined);
}

/// At most 3 joins per task: the third is sent, the fourth is heard by
/// the leader with the complete command.
#[test]
fn join_three_join_limit() {
    let rig3 = rig();
    rig3.store()
        .update("tasks", TASK, None, &mut |task| {
            task.fields
                .insert("joins".into(), JsonValue::Number(JsonNumber::Unsigned(2)));
            Ok(Some(task.clone()))
        })
        .unwrap();
    let target = rig3.move_main_conflicting();
    let out = rig3.promote(&target);
    assert!(!out.status.success());
    assert!(
        out.stdout_str().contains("join_sent"),
        "the third join is sent: {}",
        out.stdout_str()
    );
    assert_eq!(
        rig3.task().fields.get("joins"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(3)))
    );

    let rig = rig();
    rig.store()
        .update("tasks", TASK, None, &mut |task| {
            task.fields
                .insert("joins".into(), JsonValue::Number(JsonNumber::Unsigned(3)));
            Ok(Some(task.clone()))
        })
        .unwrap();
    let target = rig.move_main_conflicting();
    let out = rig.promote(&target);
    assert!(!out.status.success());
    let stdout = out.stdout_str();
    assert!(stdout.contains("join_limit"), "{stdout}");
    assert!(stdout.contains("wefton task show"), "{stdout}");
    assert!(stdout.contains(TASK), "{stdout}");
    assert!(stdout.contains(PROJECT), "{stdout}");
}

/// A dead host between "sent back" and "recorded" leaves nothing half
/// done: the restack row, the message and the run are one commit, and a
/// second promote replays it without sending twice or counting twice.
#[test]
fn join_dead_host_replay_sends_once() {
    let rig = rig();
    let target = rig.move_main_conflicting();
    let first = rig.promote(&target);
    assert!(!first.status.success());
    assert!(first.stdout_str().contains("join_sent"));
    // The retry (a host that died after sending) waits for the worker:
    // it never sends the join twice.
    let second = rig.promote(&target);
    assert!(!second.status.success());
    let waiting = second.stdout_str();
    assert!(
        waiting.contains("plan_nothing_fits") && waiting.contains(WORKER),
        "{waiting}"
    );
    let task = rig.task();
    assert_eq!(
        task.fields.get("joins"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
        "the replay counts no second join"
    );
    let store = rig.store();
    let messages = store
        .list("messages", &|row| {
            row.fields.get("task_id") == Some(&text(TASK))
                && matches!(
                    row.fields.get("body"),
                    Some(JsonValue::Object(body)) if body.get("kind") == Some(&text("join_request"))
                )
        })
        .unwrap();
    assert_eq!(messages.len(), 1, "the replay sends no second message");
    let runs = store
        .list("runs", &|row| row.fields.get("taskId") == Some(&text(TASK)))
        .unwrap();
    assert_eq!(runs.len(), 1, "the replay queues no second run");
}

/// An absolute --focus-file is refused with the relative path wanted and
/// the corrected command.
#[test]
fn join_focus_file_absolute_names_relative_command() {
    let rig = rig();
    let absolute = rig.wt.join("f.txt").to_string_lossy().into_owned();
    let out = run(
        rig.dir(),
        &[
            "review",
            "assign",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--reviewer",
            REVIEWER,
            "--focus-file",
            &absolute,
        ],
    );
    assert!(!out.status.success());
    let text = out.stdout_str() + &out.stderr_str();
    assert!(text.contains("focus_path_unsafe"), "{text}");
    assert!(text.contains("relative to the current folder"), "{text}");
    assert!(
        text.contains(&format!(
            "wefton review assign --task {TASK} --focus-file f.txt"
        )),
        "{text}"
    );
}

/// The leader returns the task to the worker: the assignment reopens
/// (the restack row stays), so the worker can report a newer tip.
fn reopen(rig: &Rig) {
    let out = run(
        rig.dir(),
        &[
            "task",
            "return",
            TASK,
            "--reason",
            "report your new tip",
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        out.status.success(),
        "return reopens the assignment: {}{}",
        out.stdout_str(),
        out.stderr_str()
    );
}

/// Fail the test unless `merge` stops on a conflict in the seat.
fn merge_conflicts(seat: &std::path::Path, target: &str) {
    let merged = wefton_testkit::git::command()
        .current_dir(seat)
        .args(["merge", "--quiet", "--no-commit", target])
        .status()
        .expect("git merge spawn");
    assert!(
        !merged.success(),
        "the test setup must conflict so the worker resolves by hand"
    );
    assert!(
        seat.join(".git").join("MERGE_HEAD").exists(),
        "the merge waits for the hand resolution"
    );
}

/// Promote until the join review is requested (by the host itself when it
/// can, else by the named assign command), then read the packet the
/// reviewer was given.
fn review_join_packet(rig: &Rig, target: &str) -> String {
    let out = rig.promote(target);
    assert!(!out.status.success(), "promote waits for the join review");
    if !out.stdout_str().contains("join_review_requested") {
        let stdout = out.stdout_str();
        assert!(stdout.contains("join_review_needed"), "{stdout}");
        rig.set_seat(false);
        let assign = run(
            rig.dir(),
            &[
                "review",
                "assign",
                TASK,
                "--project",
                PROJECT,
                "--actor",
                HUMAN,
                "--reviewer",
                REVIEWER,
            ],
        );
        assert!(
            assign.status.success(),
            "fallback assign runs verbatim: {}{}",
            assign.stdout_str(),
            assign.stderr_str()
        );
        rig.set_seat(true);
    }
    let task = rig.task();
    match task.fields.get("diffText") {
        Some(JsonValue::String(diff)) => diff.clone(),
        other => panic!("the join review carries no packet: {other:?}"),
    }
}

/// The worker's own follow-up commits on the passed tip ride along openly:
/// the report is accepted, their files are named first, and their diff is
/// shown in the packet. The join still lands.
#[test]
fn join_followup_commit_rides_along_openly() {
    let rig = rig();
    let target = rig.move_main_conflicting();
    let out = rig.promote(&target);
    assert!(!out.status.success());
    assert!(out.stdout_str().contains("join_sent"));

    // The worker commits its own follow-up first, then merges main.
    let seat = rig.seat();
    std::fs::write(seat.join("followup.txt"), "more of mine\n").unwrap();
    git_commit(&seat, "worker follow-up");
    let joined = rig.worker_merge(&target);
    let (code, stdout) = rig.worker_report(&joined);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "join report: {stdout}"
    );
    // Nothing is stored; the packet derives the follow-up range from
    // the passed commit and shows it openly.
    let restack = restack_of(&rig.task());
    assert!(
        !restack.contains_key("joinHidden"),
        "no hidden list is stored: {restack:?}"
    );
    let diff = review_join_packet(&rig, &target);
    assert!(diff.contains("followup.txt"), "{diff}");
    assert!(diff.contains("more of mine"), "{diff}");

    let out = rig.reviewer_record("PASS");
    assert!(
        out.status.success(),
        "{}{}",
        out.stdout_str(),
        out.stderr_str()
    );
    let out = rig.promote(&target);
    assert!(
        out.status.success(),
        "the join lands: {}{}",
        out.stdout_str(),
        out.stderr_str()
    );
}

/// The worker reports twice: the second merge is verified again (never
/// trusted from the first proof), its hand touch is named first, and the
/// second join is reviewed before it lands. Nothing lands unseen.
#[test]
fn join_second_report_is_verified_again() {
    let rig = rig();
    let target = rig.move_main_conflicting();
    let out = rig.promote(&target);
    assert!(!out.status.success());
    assert!(out.stdout_str().contains("join_sent"));

    let first = rig.worker_merge(&target);
    let (code, stdout) = rig.worker_report(&first);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "first join report: {stdout}"
    );
    assert_eq!(
        restack_of(&rig.task()).get("joinTip"),
        Some(&text(&first)),
        "the first verification binds the first tip"
    );

    // Main moves cleanly while the worker joins; the leader asks the
    // worker to continue, and the worker merges again, touching main's
    // new file by hand while at it.
    reopen(&rig);
    git(&rig.repo, &["checkout", "--quiet", "main"]);
    std::fs::write(rig.repo.join("other.txt"), "main\n").unwrap();
    git_commit(&rig.repo, "main moves on");
    let moved = git_out(&rig.repo, &["rev-parse", "HEAD"]);
    let seat = rig.seat();
    git(&seat, &["fetch", "--quiet", "origin"]);
    git(&seat, &["merge", "--quiet", "--no-commit", &moved]);
    let unmerged = git_out(&seat, &["ls-files", "-u"]);
    assert!(unmerged.is_empty(), "the second merge is clean");
    std::fs::write(seat.join("other.txt"), "main plus mine\n").unwrap();
    git(&seat, &["add", "-A"]);
    git_commit(&seat, "join main again");
    let second = git_out(&seat, &["rev-parse", "HEAD"]);

    let (code, stdout) = rig.worker_report(&second);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "second join report: {stdout}"
    );
    let restack = restack_of(&rig.task());
    assert_eq!(
        restack.get("joinTip"),
        Some(&text(&second)),
        "the second verification binds the second tip: {restack:?}"
    );

    // The second join is reviewed and lands on the new main.
    let diff = review_join_packet(&rig, &moved);
    assert!(diff.contains("main plus mine"), "{diff}");
    let out = rig.reviewer_record("PASS");
    assert!(out.status.success());
    let out = rig.promote(&moved);
    assert!(
        out.status.success(),
        "the second join lands: {}{}",
        out.stdout_str(),
        out.stderr_str()
    );
    let main = git_out(&rig.repo, &["rev-parse", "main"]);
    assert_eq!(main, second, "main is the second merge");
}

/// A second report over a join that was already verified: the seat's own
/// side derives against the passed commit AND the main commit that was
/// asked for, so main-side names never count as the worker's, while the
/// first join's own resolution stays judged. Through the real entry:
/// join, report, main moves, second join, report.
#[test]
fn join_second_report_excludes_main_side_files() {
    let rig = rig();
    // The asked main carries a file the worker never touches.
    std::fs::write(rig.repo.join("mainside.txt"), "main\n").unwrap();
    let target = rig.move_main_conflicting();
    let out = rig.promote(&target);
    assert!(!out.status.success());
    assert!(out.stdout_str().contains("join_sent"));

    let first = rig.worker_merge(&target);
    let (code, stdout) = rig.worker_report(&first);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "first join report: {stdout}"
    );

    // Main moves again with its own file; the worker merges again and
    // touches main's new file by hand, but never main's own files.
    reopen(&rig);
    git(&rig.repo, &["checkout", "--quiet", "main"]);
    std::fs::write(rig.repo.join("other.txt"), "main\n").unwrap();
    std::fs::write(rig.repo.join("movedside.txt"), "main\n").unwrap();
    git_commit(&rig.repo, "main moves on");
    let moved = git_out(&rig.repo, &["rev-parse", "HEAD"]);
    let seat = rig.seat();
    git(&seat, &["fetch", "--quiet", "origin"]);
    git(&seat, &["merge", "--quiet", "--no-commit", &moved]);
    let unmerged = git_out(&seat, &["ls-files", "-u"]);
    assert!(unmerged.is_empty(), "the second merge is clean");
    std::fs::write(seat.join("other.txt"), "main plus mine\n").unwrap();
    git(&seat, &["add", "-A"]);
    git_commit(&seat, "join main again");
    let second = git_out(&seat, &["rev-parse", "HEAD"]);

    let (code, stdout) = rig.worker_report(&second);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "second join report: {stdout}"
    );
    let restack = restack_of(&rig.task());
    assert_eq!(
        restack.get("joinTip"),
        Some(&text(&second)),
        "the second verification binds the second tip: {restack:?}"
    );
    assert_eq!(
        restack.get("joinPrev"),
        Some(&text(&first)),
        "the superseded verification stays an id to derive against: {restack:?}"
    );

    // The second packet judges both hand touches, and no main-side file.
    let diff = review_join_packet(&rig, &moved);
    assert!(diff.contains("main plus mine"), "{diff}");
    assert!(
        diff.contains("+both"),
        "the first join's own resolution stays judged: {diff}"
    );
    assert!(
        !diff.contains("mainside.txt"),
        "the asked main's own file never counts as the worker's: {diff}"
    );
    assert!(
        !diff.contains("movedside.txt"),
        "the moved main's own file never counts as the worker's: {diff}"
    );
    assert!(
        diff.contains("judge only the decisions in this diff"),
        "every decision and every name is in the text in full: {diff}"
    );

    // The second join is reviewed and lands on the new main.
    let out = rig.reviewer_record("PASS");
    assert!(out.status.success());
    let out = rig.promote(&moved);
    assert!(
        out.status.success(),
        "the second join lands: {}{}",
        out.stdout_str(),
        out.stderr_str()
    );
    let main = git_out(&rig.repo, &["rev-parse", "main"]);
    assert_eq!(main, second, "main is the second merge");
}

/// Main moves conflictingly while the worker joins: the first join is
/// reviewed and passed, the next promote sends join two, and the worker's
/// second resolution lands. No resolution is lost between the joins.
#[test]
fn join_main_moves_during_join() {
    let rig = rig();
    let target = rig.move_main_conflicting();
    let out = rig.promote(&target);
    assert!(!out.status.success());
    assert!(out.stdout_str().contains("join_sent"));

    let first = rig.worker_merge(&target);
    let (code, stdout) = rig.worker_report(&first);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "first join report: {stdout}"
    );
    let diff = review_join_packet(&rig, &target);
    assert!(diff.contains("+both"), "{diff}");
    let out = rig.reviewer_record("PASS");
    assert!(out.status.success());

    // Main moves conflictingly before the landing.
    git(&rig.repo, &["checkout", "--quiet", "main"]);
    std::fs::write(rig.repo.join("f.txt"), "main again\n").unwrap();
    git_commit(&rig.repo, "main moves again");
    let moved = git_out(&rig.repo, &["rev-parse", "HEAD"]);

    // The stale pin waits; the fresh promote sends join two.
    let out = rig.promote(&target);
    assert!(!out.status.success());
    let out = rig.promote(&moved);
    assert!(!out.status.success());
    assert!(
        out.stdout_str().contains("join_sent"),
        "join two is sent: {}",
        out.stdout_str()
    );
    assert_eq!(
        rig.task().fields.get("joins"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(2))),
        "the second join is counted"
    );

    let seat = rig.seat();
    git(&seat, &["fetch", "--quiet", "origin"]);
    merge_conflicts(&seat, &moved);
    std::fs::write(seat.join("f.txt"), "both twice\n").unwrap();
    git(&seat, &["add", "-A"]);
    git_commit(&seat, "join main twice");
    let second = git_out(&seat, &["rev-parse", "HEAD"]);
    let (code, stdout) = rig.worker_report(&second);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "second join report: {stdout}"
    );
    let diff = review_join_packet(&rig, &moved);
    assert!(diff.contains("both twice"), "{diff}");
    let out = rig.reviewer_record("PASS");
    assert!(out.status.success());
    let out = rig.promote(&moved);
    assert!(
        out.status.success(),
        "the second join lands: {}{}",
        out.stdout_str(),
        out.stderr_str()
    );
    let landed = git_out(&rig.repo, &["show", "main:f.txt"]);
    assert!(
        landed.contains("both twice"),
        "the second resolution lands: {landed}"
    );
}

/// The worker reports a join, then rebases onto the moved main instead:
/// the linear tip gets a normal review (no parents, no remerge) and the
/// replayed change still lands.
#[test]
fn join_rebase_after_join_gets_normal_review() {
    let rig = rig();
    let target = rig.move_main_conflicting();
    let out = rig.promote(&target);
    assert!(!out.status.success());
    assert!(out.stdout_str().contains("join_sent"));

    let first = rig.worker_merge(&target);
    let (code, stdout) = rig.worker_report(&first);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "join report: {stdout}"
    );

    // Main moves; the leader asks the worker to continue, and the
    // worker rebases its branch onto it (linear tip).
    reopen(&rig);
    git(&rig.repo, &["checkout", "--quiet", "main"]);
    std::fs::write(rig.repo.join("f.txt"), "main again\n").unwrap();
    git_commit(&rig.repo, "main moves again");
    let moved = git_out(&rig.repo, &["rev-parse", "HEAD"]);
    let seat = rig.seat();
    git(&seat, &["fetch", "--quiet", "origin"]);
    let rebase = std::process::Command::new("git")
        .current_dir(&seat)
        .args(["rebase", &moved])
        .output()
        .unwrap();
    assert!(!rebase.status.success(), "the rebase replays the conflict");
    std::fs::write(seat.join("f.txt"), "both rebased\n").unwrap();
    git(&seat, &["add", "-A"]);
    git(&seat, &["-c", "core.editor=true", "rebase", "--continue"]);
    let tip = git_out(&seat, &["rev-parse", "HEAD"]);
    let parents = git_out(&seat, &["rev-list", "--parents", "-n", "1", &tip]);
    assert_eq!(parents.split_whitespace().count(), 2, "the tip is linear");

    let (code, stdout) = rig.worker_report(&tip);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "rebase report: {stdout}"
    );
    let restack = restack_of(&rig.task());
    assert_eq!(
        restack.get("kind"),
        Some(&text("rebase")),
        "a rebased join demotes to a rebase row: {restack:?}"
    );
    assert_eq!(
        restack.get("target"),
        Some(&text(&moved)),
        "the recorded target is the true fork: {restack:?}"
    );

    // An ordinary review follows with the normal content diff: no
    // parents, no remerge.
    let out = rig.promote(&moved);
    assert!(
        out.stdout_str().contains("promote_needs_review"),
        "promote asks the leader for an ordinary review: {}",
        out.stdout_str()
    );
    rig.set_seat(false);
    let assign = run(
        rig.dir(),
        &[
            "review",
            "assign",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--reviewer",
            REVIEWER,
        ],
    );
    assert!(
        assign.status.success(),
        "the leader assigns the ordinary review: {}{}",
        assign.stdout_str(),
        assign.stderr_str()
    );
    rig.set_seat(true);
    let diff = match rig.task().fields.get("diffText") {
        Some(JsonValue::String(diff)) => diff.clone(),
        other => panic!("the review carries its packet: {other:?}"),
    };
    assert!(!diff.contains("parents:"), "{diff}");
    assert!(!diff.contains("remerge"), "{diff}");

    let out = rig.reviewer_record("PASS");
    assert!(out.status.success());
    let out = rig.promote(&moved);
    assert!(
        out.status.success(),
        "the rebased change lands: {}{}",
        out.stdout_str(),
        out.stderr_str()
    );
}

/// Promotion never trusts the report: a restack row that claims a join
/// the rule would refuse (here a merge of a side branch, stored with the
/// requested main as its target) never lands. The answer names the ask
/// command that tells the worker to report a proper merge.
#[test]
fn join_promotion_rechecks_a_stale_proof() {
    use std::collections::BTreeMap;

    let rig = rig();
    let target = rig.move_main_conflicting();
    let out = rig.promote(&target);
    assert!(!out.status.success());
    assert!(out.stdout_str().contains("join_sent"));
    let before = rig.task();
    let reviewed = match before.fields.get("tip") {
        Some(JsonValue::String(tip)) => tip.clone(),
        other => panic!("no worker tip: {other:?}"),
    };

    // A side branch off main with its own payload.
    git(&rig.repo, &["checkout", "--quiet", "-b", "side"]);
    std::fs::write(rig.repo.join("payload.txt"), "smuggled\n").unwrap();
    git_commit(&rig.repo, "side payload");
    let side = git_out(&rig.repo, &["rev-parse", "HEAD"]);
    git(&rig.repo, &["checkout", "--quiet", "main"]);

    // The worker merges the side branch and resolves f.txt to main's own
    // content, so the tree would land cleanly. The report refuses it.
    let seat = rig.seat();
    git(&seat, &["fetch", "--quiet", "origin"]);
    merge_conflicts(&seat, &side);
    std::fs::write(seat.join("f.txt"), "main\n").unwrap();
    git(&seat, &["add", "-A"]);
    git_commit(&seat, "join the side branch");
    let foreign = git_out(&seat, &["rev-parse", "HEAD"]);
    let (code, stdout) = rig.worker_report(&foreign);
    assert!(
        !matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "the foreign merge is refused at the report"
    );
    assert!(stdout.contains("join_foreign_merge"), "{stdout}");

    // Fault injection: the row of a report the rule would refuse, as if
    // an older host had accepted and reviewed it (a PASS settles the
    // restack and moves the base to the target). Promotion must still
    // refuse to land.
    let mut restack = BTreeMap::new();
    restack.insert("kind".to_string(), text("join"));
    restack.insert("state".to_string(), text("settled"));
    restack.insert(
        "oldBase".to_string(),
        before.fields.get("assignedBase").unwrap().clone(),
    );
    restack.insert("reviewed".to_string(), text(&reviewed));
    restack.insert("target".to_string(), text(&target));
    restack.insert("joinTip".to_string(), text(&foreign));
    restack.insert("reviewer".to_string(), text(REVIEWER));
    let pass = JsonValue::Object(
        [
            ("id".to_string(), text("join-pass-2")),
            ("reviewerAgentId".to_string(), text(REVIEWER)),
            (
                "reportRevision".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(2)),
            ),
            ("reviewedOid".to_string(), text(&foreign)),
            ("verdict".to_string(), text("PASS")),
        ]
        .into_iter()
        .collect(),
    );
    rig.store()
        .update("tasks", TASK, None, &mut |task| {
            task.fields.insert("tip".into(), text(&foreign));
            task.fields.insert("state".into(), text("REPORTED"));
            task.fields.insert("assignedBase".into(), text(&target));
            task.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(2)),
            );
            task.fields
                .insert("reviews".into(), JsonValue::Array(vec![pass.clone()]));
            task.fields
                .insert("restack".into(), JsonValue::Object(restack.clone()));
            Ok(Some(task.clone()))
        })
        .unwrap();

    let out = rig.promote(&target);
    assert!(!out.status.success());
    let stdout = out.stdout_str();
    assert!(
        stdout.contains("join_invalid"),
        "promotion rechecks the proof: {stdout}"
    );
    assert!(
        stdout.contains("task return") && stdout.contains(&reviewed),
        "the answer names the return command: {stdout}"
    );
    let out = rig.promote(&target);
    assert!(!out.status.success());
    assert!(
        out.stdout_str().contains("join_invalid"),
        "the stale proof never lands"
    );
    let payload = std::process::Command::new("git")
        .current_dir(&rig.repo)
        .args(["show", "main:payload.txt"])
        .output()
        .unwrap();
    assert!(
        !payload.status.success(),
        "the side payload never lands on main"
    );
}

// Re-report break-tests: a second report over a verified join keeps the
// verified scope instead of silently widening or dropping it.

/// A same-tip second report after a leader return keeps the verified join
/// scope: the proof row still binds this tip, so the review stays scoped
/// instead of silently judging the worktree diff.
#[test]
fn join_same_tip_rereport_keeps_scope() {
    let rig = rig();
    let target = rig.move_main_conflicting();
    let out = rig.promote(&target);
    assert!(
        out.stdout_str().contains("join_sent"),
        "promote sends the join: {}",
        out.stdout_str()
    );
    let joined = rig.worker_merge(&target);
    let (code, stdout) = rig.worker_report(&joined);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "join report: {stdout}"
    );
    reopen(&rig);
    let (code, stdout) = rig.worker_report(&joined);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "same-tip re-report: {stdout}"
    );
    // Nothing is stored, so nothing is cleared: the re-report binds the
    // same tip, and the review derives the same scoped packet.
    let restack = restack_of(&rig.task());
    assert_eq!(
        restack.get("joinTip"),
        Some(&text(&joined)),
        "the re-report binds the same tip: {restack:?}"
    );
    let diff = review_join_packet(&rig, &target);
    assert!(
        diff.contains("judge only the decisions in this diff"),
        "the re-report derives the same scope: {diff}"
    );
    assert!(diff.contains("conflicting files: f.txt"), "{diff}");
}

/// The corrected `--focus-file` command must survive a copy-paste when the
/// path holds a space: an unquoted suggestion splits into two words and the
/// pasted command dies in argument parsing.
#[test]
fn join_focus_file_with_space_names_pasteable_command() {
    let rig = rig();
    let absolute = rig
        .dir()
        .join("review note.txt")
        .to_string_lossy()
        .into_owned();
    let out = run(
        rig.dir(),
        &[
            "review",
            "assign",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--reviewer",
            REVIEWER,
            "--focus-file",
            &absolute,
        ],
    );
    assert!(!out.status.success());
    let text = out.stdout_str() + &out.stderr_str();
    assert!(text.contains("focus_path_unsafe"), "{text}");
    assert!(
        text.contains("--focus-file 'review note.txt'"),
        "the suggested command quotes the space: {text}"
    );
}

/// A `--focus-file` that escapes the folder must still name the corrected
/// relative command, like an absolute path does, instead of dead-ending at
/// `focus_path_unsafe` with no next step.
#[test]
fn join_focus_file_parent_names_relative_command() {
    let rig = rig();
    let out = run(
        rig.dir(),
        &[
            "review",
            "assign",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--reviewer",
            REVIEWER,
            "--focus-file",
            "../note.txt",
        ],
    );
    assert!(!out.status.success());
    let text = out.stdout_str() + &out.stderr_str();
    assert!(text.contains("focus_path_unsafe"), "{text}");
    assert!(
        text.contains("--focus-file note.txt"),
        "the refusal names the corrected relative command: {text}"
    );
}

/// Read `reviewCopy`'s `dir` and `tmpDir`, assert no `.git` exists in `dir`,
/// no git listing commands appear in the packet, `tmpDir/worker-changed-files.txt`
/// sits beside `worker-review.diff` (NOT inside `work/files`), is read-only,
/// names every changed file, and survives `git gc --prune=now`.
fn assert_changed_files_copy(rig: &Rig, packet: &str, expected: &[String]) -> (PathBuf, PathBuf) {
    assert!(
        packet.contains("(full list in /tmp/worker-changed-files.txt)"),
        "the cut packet names the read-only list path: {packet}"
    );
    assert!(
        !packet.contains("git diff-tree") && !packet.contains("git merge-tree"),
        "the packet prints no git listing commands: {packet}"
    );
    let task = rig.task();
    let Some(JsonValue::Object(copy)) = task.fields.get("reviewCopy") else {
        panic!(
            "expected reviewCopy object: {:?}",
            task.fields.get("reviewCopy")
        );
    };
    let copy_dir = match copy.get("dir") {
        Some(JsonValue::String(s)) => PathBuf::from(s),
        other => panic!("expected reviewCopy.dir: {other:?}"),
    };
    let tmp_dir = match copy.get("tmpDir") {
        Some(JsonValue::String(s)) => PathBuf::from(s),
        other => panic!("expected reviewCopy.tmpDir: {other:?}"),
    };
    assert!(!copy_dir.join(".git").exists(), "reviewer copy has no .git");
    assert!(
        !copy_dir.join("worker-changed-files.txt").exists(),
        "list file is NOT among the project files"
    );
    let list_file = tmp_dir.join("worker-changed-files.txt");
    assert!(list_file.exists(), "list file exists in copy tmpDir");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&list_file).unwrap().permissions().mode();
        assert_eq!(mode & 0o222, 0, "list file is read-only: {mode:o}");
    }
    git(&rig.repo, &["gc", "--prune=now", "--quiet"]);
    let content = std::fs::read_to_string(&list_file).expect("read list file");
    for file in expected {
        assert!(
            content.lines().any(|line| line == file),
            "list file names {file}: {content}"
        );
    }
    (copy_dir, tmp_dir)
}

fn setup_regular_join_26() -> (Rig, String, Vec<String>) {
    let regular = rig();
    let seat = regular.seat();
    let files: Vec<String> = (0..25).map(|n| format!("c{n:02}.txt")).collect();
    for file in &files {
        std::fs::write(seat.join(file), "worker\n").unwrap();
    }
    git_commit(&seat, "worker files");
    for file in &files {
        std::fs::write(regular.repo.join(file), "main\n").unwrap();
    }
    let target = regular.move_main_conflicting();
    let tip = git_out(&seat, &["rev-parse", "HEAD"]);
    regular
        .store()
        .update("tasks", TASK, None, &mut |task| {
            task.fields.insert("tip".into(), text(&tip));
            if let Some(JsonValue::Array(reviews)) = task.fields.get_mut("reviews")
                && let Some(JsonValue::Object(pass)) = reviews.first_mut()
            {
                pass.insert("reviewedOid".into(), text(&tip));
            }
            Ok(Some(task.clone()))
        })
        .unwrap();
    let out = regular.promote(&target);
    assert!(!out.status.success());
    assert!(out.stdout_str().contains("join_sent"));
    let seat = regular.seat();
    git(&seat, &["fetch", "--quiet", "origin"]);
    merge_conflicts(&seat, &target);
    std::fs::write(seat.join("f.txt"), "both\n").unwrap();
    for file in &files {
        std::fs::write(seat.join(file), "both\n").unwrap();
    }
    git(&seat, &["add", "-A"]);
    git_commit(&seat, "join main");
    let joined = git_out(&seat, &["rev-parse", "HEAD"]);
    let (code, stdout) = regular.worker_report(&joined);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "regular join report: {stdout}"
    );
    let mut want = files;
    want.push("f.txt".to_string());
    (regular, target, want)
}

/// Regular join (>20 files) and superseding join (>20 files): no git listing
/// commands or ephemeral tree object ids in the packet; full changed-files list
/// lives read-only in `tmpDir/worker-changed-files.txt`, outside `work/files`.
#[test]
fn join_changed_files_list_lives_in_the_reviewers_copy() {
    let (regular, target, want) = setup_regular_join_26();
    let packet = review_join_packet(&regular, &target);
    assert_changed_files_copy(&regular, &packet, &want);

    let rig2 = rig();
    let target2 = rig2.move_main_conflicting();
    let out = rig2.promote(&target2);
    assert!(!out.status.success());
    assert!(out.stdout_str().contains("join_sent"));
    let first = rig2.worker_merge(&target2);
    let (code, stdout) = rig2.worker_report(&first);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "first join report: {stdout}"
    );
    reopen(&rig2);
    git(&rig2.repo, &["checkout", "--quiet", "main"]);
    std::fs::write(rig2.repo.join("other.txt"), "main\n").unwrap();
    git_commit(&rig2.repo, "main moves on");
    let moved = git_out(&rig2.repo, &["rev-parse", "HEAD"]);
    let seat2 = rig2.seat();
    git(&seat2, &["fetch", "--quiet", "origin"]);
    let own: Vec<String> = (0..25).map(|n| format!("o{n:02}.txt")).collect();
    for file in &own {
        std::fs::write(seat2.join(file), "mine\n").unwrap();
    }
    git(&seat2, &["add", "-A"]);
    git_commit(&seat2, "own files");
    git(&seat2, &["merge", "--quiet", "--no-commit", &moved]);
    assert!(git_out(&seat2, &["ls-files", "-u"]).is_empty());
    git_commit(&seat2, "join main again");
    let second = git_out(&seat2, &["rev-parse", "HEAD"]);
    let (code, stdout) = rig2.worker_report(&second);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "second join report: {stdout}"
    );
    let restack = restack_of(&rig2.task());
    assert_eq!(restack.get("joinPrev"), Some(&text(&first)));
    let packet2 = review_join_packet(&rig2, &moved);
    assert_changed_files_copy(&rig2, &packet2, &own);
}

/// Real reviewer sandbox mount: `copyDir` ro and `tmpDir` at `/tmp` inside
/// bwrap. The reviewer's own tools read `/tmp/worker-changed-files.txt` and
/// cannot modify it.
#[cfg(target_os = "linux")]
#[test]
fn real_iso_join_changed_files_readable_by_reviewer_tools() {
    let (regular, target, want) = setup_regular_join_26();
    let packet = review_join_packet(&regular, &target);
    let (copy_dir, tmp_dir) = assert_changed_files_copy(&regular, &packet, &want);
    let out = std::process::Command::new("/usr/bin/bwrap")
        .args([
            "--ro-bind",
            "/usr",
            "/usr",
            "--ro-bind",
            "/lib",
            "/lib",
            "--ro-bind",
            "/lib64",
            "/lib64",
            "--ro-bind",
            "/bin",
            "/bin",
            "--ro-bind",
            copy_dir.to_str().unwrap(),
            "/work",
            "--bind",
            tmp_dir.to_str().unwrap(),
            "/tmp",
            "--unshare-all",
            "--die-with-parent",
            "--",
            "/bin/sh",
            "-c",
            "/bin/cat /tmp/worker-changed-files.txt",
        ])
        .output()
        .expect("bwrap run");
    assert!(
        out.status.success(),
        "reviewer tool reads list: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).expect("utf8");
    for file in &want {
        assert!(
            stdout.lines().any(|line| line == file),
            "reviewer tool saw {file}: {stdout}"
        );
    }
    let ro = std::process::Command::new("/usr/bin/bwrap")
        .args([
            "--ro-bind",
            "/usr",
            "/usr",
            "--ro-bind",
            "/lib",
            "/lib",
            "--ro-bind",
            "/lib64",
            "/lib64",
            "--ro-bind",
            "/bin",
            "/bin",
            "--ro-bind",
            tmp_dir.to_str().unwrap(),
            "/tmp",
            "--unshare-all",
            "--die-with-parent",
            "--",
            "/bin/sh",
            "-c",
            "echo x >> /tmp/worker-changed-files.txt",
        ])
        .output()
        .expect("bwrap ro write");
    assert!(!ro.status.success(), "list file is not writable");
}

#[test]
fn reset_main_printed_restack_reopens_and_reviews_the_full_returned_work() {
    let rig = rig_with_pinned_commit(true);
    let pinned = rig.main();
    let seat = rig.seat();
    git(&seat, &["checkout", "-b", "side", "HEAD~1"]);
    std::fs::write(seat.join("side.txt"), "worker side\n").unwrap();
    git_commit(&seat, "side work");
    git(&seat, &["checkout", "-"]);
    git(&seat, &["merge", "--no-ff", "--no-edit", "side"]);
    let reviewed = git_out(&seat, &["rev-parse", "HEAD"]);
    rig.store()
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("tip".into(), text(&reviewed));
            let Some(JsonValue::Array(reviews)) = row.fields.get_mut("reviews") else {
                panic!("missing review");
            };
            let JsonValue::Object(pass) = &mut reviews[0] else {
                panic!("missing PASS");
            };
            pass.insert("reviewedOid".into(), text(&reviewed));
            Ok(None)
        })
        .unwrap();
    git(&rig.repo, &["reset", "--hard", "main~1"]);
    let target = rig.move_main_clean();

    let before = rig.promote(&target);
    assert!(!before.status.success(), "reset main must hold");
    let reply: serde_json::Value = serde_json::from_slice(&before.stdout).unwrap();
    assert_eq!(reply["reason"], "merge_base_unclear", "{reply}");
    assert_eq!(rig.task().fields.get("assignedBase"), Some(&text(&pinned)));
    assert!(!rig.task().fields.contains_key("restack"));
    let printed = reply["command"].as_str().unwrap();
    let invoke = || {
        let binary = Path::new(env!("CARGO_BIN_EXE_wefton"));
        let mut paths = vec![binary.parent().unwrap().to_path_buf()];
        paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        let mut shell = wefton_testkit::wefton_command_from("timeout");
        shell
            .args([
                "--foreground",
                "60s",
                "bash",
                "-o",
                "pipefail",
                "-c",
                printed,
            ])
            .env("PATH", std::env::join_paths(paths).unwrap());
        let out = shell.output().unwrap();
        assert!(out.status.success(), "{printed}: {out:?}");
        out.stdout
    };
    assert_eq!(invoke(), invoke(), "replay returns the same answer");
    let task = rig.task();
    assert_eq!(task.fields.get("assignedBase"), Some(&text(&target)));
    assert_eq!(task.fields.get("state"), Some(&text("IN_PROGRESS")));
    assert_eq!(task.fields.get("reviews"), Some(&JsonValue::Array(vec![])));
    assert_eq!(rig.main(), target);
    let restack = restack_of(&task);
    let request = match &restack["id"] {
        JsonValue::String(id) => rig.store().get("messages", id).unwrap().unwrap(),
        other => panic!("missing restack request: {other:?}"),
    };
    let Some(JsonValue::Object(body)) = request.fields.get("body") else {
        panic!("missing restack request body");
    };
    assert!(matches!(&body["text"], JsonValue::String(text)
        if text.contains("Main was set back") && text.contains(&target)));
    assert_eq!(
        rig.store()
            .list("runs", &|row| row.fields.get("taskId") == Some(&text(TASK)))
            .unwrap()
            .len(),
        1
    );

    // The previous proposed workaround merges main into the old tip and
    // carries discarded.txt into the range. The reviewer must see it.
    let joined = rig.worker_merge_clean(&target);
    let (code, stdout) = rig.worker_report(&joined);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "{stdout}"
    );
    let held = rig.promote(&target);
    assert!(!held.status.success());
    assert!(
        held.stdout_str().contains("promote_needs_review"),
        "{}",
        held.stdout_str()
    );
    assert_eq!(rig.main(), target);
    rig.set_seat(false);
    let assign = run(
        rig.dir(),
        &[
            "review",
            "assign",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--reviewer",
            REVIEWER,
        ],
    );
    assert!(
        assign.status.success(),
        "{}{}",
        assign.stdout_str(),
        assign.stderr_str()
    );
    let assigned = rig.task();
    assert!(
        matches!(assigned.fields.get("diffText"), Some(JsonValue::String(diff))
        if diff.contains("+from discarded main") && diff.contains("+worker side"))
    );
    let Some(JsonValue::Object(copy)) = assigned.fields.get("reviewCopy") else {
        panic!("missing review copy");
    };
    let JsonValue::String(tmp) = &copy["tmpDir"] else {
        panic!("missing reviewer temp folder");
    };
    let list = std::fs::read_to_string(Path::new(tmp).join("worker-changed-files.txt")).unwrap();
    assert_eq!(
        list.lines().collect::<Vec<_>>(),
        ["discarded.txt", "f.txt", "side.txt"]
    );

    let pass = rig.reviewer_record("PASS");
    assert!(
        pass.status.success(),
        "{}{}",
        pass.stdout_str(),
        pass.stderr_str()
    );
    git(&rig.repo, &["checkout", "--detach", "main"]);
    let promoted = rig.promote(&target);
    assert!(
        promoted.status.success(),
        "{}{}",
        promoted.stdout_str(),
        promoted.stderr_str()
    );
    assert_eq!(rig.main(), joined);
}
