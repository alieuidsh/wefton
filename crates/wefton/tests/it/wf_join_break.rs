#![cfg(target_os = "linux")]
//! Join-merge break-tests: each test pins a way a bad merge must be refused
//! or a degraded join must stay honest. Real entry throughout: the installed
//! `wefton` CLI binary plus the same in-process `task report` entry the binary
//! calls (the test hosts cannot confine git inside the data dir).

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
    #[allow(dead_code)]
    root: Root,
    dir: PathBuf,
    repo: PathBuf,
    wt: PathBuf,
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
    let root = temp_root();
    let dir = root.path().canonicalize().unwrap();
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    std::fs::write(repo.join("base.txt"), "base\n").unwrap();
    std::fs::write(repo.join("f.txt"), "base\n").unwrap();
    git_commit(&repo, "base");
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
    fn seat(&self) -> PathBuf {
        let agent = self.store().get("agents", WORKER).unwrap().unwrap();
        match agent.fields.get("worktree") {
            Some(JsonValue::String(worktree)) => PathBuf::from(worktree),
            _ => panic!("worker seat has no worktree"),
        }
    }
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
    fn move_main_conflicting(&self) -> String {
        std::fs::write(self.repo.join("f.txt"), "main\n").unwrap();
        git_commit(&self.repo, "main change");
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
                "join break test",
            ],
        )
    }
    /// The same `task report` entry the binary calls, in-process, with the
    /// seat outside the data dir (the report guard's git runs confined).
    fn worker_report(&self, tip: &str) -> (wefton_cli::cli_output::ExitCode, String) {
        self.worker_report_tolerant(tip)
            .expect("task report dispatches")
    }
    /// The same dispatch, with the error surfaced: outage tests drive the
    /// report through a failing audit and must see the failure, not a panic.
    fn worker_report_inner(
        &self,
        args: &[String],
        context: &wefton_feature_ports::commands::GlobalContext,
        factory: wefton::task_close::CheckEnvFactory,
    ) -> Result<
        (wefton_cli::cli_output::ExitCode, String),
        wefton_foundation::core_error::WeftonError,
    > {
        let mut out = Vec::new();
        let code =
            wefton::task_close::dispatch_with_env(args, context, Some(factory), None, &mut out)?;
        Ok((code, String::from_utf8_lossy(&out).into_owned()))
    }
    /// The full in-process report with the dispatch error surfaced instead
    /// of panicking: outage tests drive through a failing audit.
    fn worker_report_tolerant(
        &self,
        tip: &str,
    ) -> Result<
        (wefton_cli::cli_output::ExitCode, String),
        wefton_foundation::core_error::WeftonError,
    > {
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
        self.worker_report_inner(&args, &context, factory)
    }
    /// Merge `target` into the seat, resolving f.txt by hand; `extra` runs
    /// before the commit (sneaky files, config changes). Returns the merge.
    fn worker_merge_with(&self, target: &str, extra: impl FnOnce(&Path)) -> String {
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
        std::fs::write(seat.join("f.txt"), "both\n").unwrap();
        extra(&seat);
        git_commit(&seat, "join main");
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
                "agent:agent_000000000000000000000000000000e2",
                "--reviewer",
                REVIEWER,
                "--verdict",
                verdict,
                "--request",
                &request,
            ],
        )
    }
    /// Move past the join review gate the way the fallback test does: the
    /// host-driven path when it can, else the named assign command verbatim.
    /// Returns the packet diff text on the task row.
    fn join_packet_diff(&self, target: &str) -> String {
        let out = self.promote(target);
        assert!(!out.status.success(), "promote waits for the join review");
        if !out.stdout_str().contains("join_review_requested") {
            assert!(out.stdout_str().contains("join_review_needed"));
            self.set_seat(false);
            let assign = run(
                self.dir(),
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
            self.set_seat(true);
        }
        match self.task().fields.get("diffText") {
            Some(JsonValue::String(diff)) => diff.clone(),
            other => panic!("the packet carries the join diff: {other:?}"),
        }
    }
}

fn restack_of(task: &StoredRecord) -> std::collections::BTreeMap<String, JsonValue> {
    match task.fields.get("restack") {
        Some(JsonValue::Object(restack)) => restack.clone(),
        other => panic!("no restack row: {other:?}"),
    }
}

/// Threat: a merge with another branch than main. A side branch that
/// descends from main is NOT main: its payload is invisible in the remerge
/// diff (clean-merged side changes leave no hunk), so accepting it lands
/// unreviewed code. The report must be refused with join_foreign_merge.
#[test]
fn brk_join_foreign_merge_is_refused() {
    let rig = rig();
    let target = rig.move_main_conflicting();
    let out = rig.promote(&target);
    assert!(!out.status.success());
    assert!(out.stdout_str().contains("join_sent"));

    // A side branch off main with an unreviewed payload, not on main.
    git(&rig.repo, &["checkout", "-q", "-b", "side"]);
    std::fs::write(rig.repo.join("payload.txt"), "PAYLOAD\n").unwrap();
    git_commit(&rig.repo, "side payload");
    let side = git_out(&rig.repo, &["rev-parse", "HEAD"]);
    git(&rig.repo, &["checkout", "-q", "main"]);
    assert_eq!(rig.main(), target, "main itself did not move");

    // The worker merges the side branch instead of main.
    let joined = rig.worker_merge_with(&side, |_| {});
    let parents = git_out(&rig.seat(), &["rev-list", "--parents", "-n", "1", &joined]);
    assert!(
        parents.contains(&side),
        "the merge really took the side branch: {parents}"
    );

    let (code, stdout) = rig.worker_report(&joined);
    assert!(
        !matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "a foreign merge must be refused, but the report passed: {stdout}"
    );
    assert!(
        stdout.contains("join_foreign_merge"),
        "the refusal names join_foreign_merge: {stdout}"
    );
}

/// Impact of the accepted foreign merge: the blind join review passes, and
/// promote must then either land main without the payload or (today) wedge.
/// Either way the worker's unreviewed branch must never reach main.
#[test]
fn brk_join_foreign_merge_never_lands() {
    let rig = rig();
    let target = rig.move_main_conflicting();
    let out = rig.promote(&target);
    assert!(!out.status.success());
    assert!(out.stdout_str().contains("join_sent"));

    git(&rig.repo, &["checkout", "-q", "-b", "side"]);
    std::fs::write(rig.repo.join("payload.txt"), "PAYLOAD\n").unwrap();
    git_commit(&rig.repo, "side payload");
    let side = git_out(&rig.repo, &["rev-parse", "HEAD"]);
    git(&rig.repo, &["checkout", "-q", "main"]);

    let joined = rig.worker_merge_with(&side, |_| {});
    let (code, stdout) = rig.worker_report(&joined);
    if !matches!(code, wefton_cli::cli_output::ExitCode::Success) {
        assert!(
            stdout.contains("join_foreign_merge"),
            "the refusal names join_foreign_merge: {stdout}"
        );
        return;
    }
    // Accepted (the bug): the blind review passes and promote runs.
    let diff = rig.join_packet_diff(&target);
    assert!(
        !diff.contains("payload.txt"),
        "the packet hides the payload, so the reviewer cannot judge it: {diff}"
    );
    let out = rig.reviewer_record("PASS");
    assert!(out.status.success(), "join verdict: {}", out.stderr_str());
    let out = rig.promote(&target);
    assert!(
        out.status.success(),
        "promote after join PASS wedges on the accepted foreign merge: {}{}",
        out.stdout_str(),
        out.stderr_str()
    );
    let landed = wefton_testkit::git::command()
        .current_dir(&rig.repo)
        .args(["show", "main:payload.txt"])
        .output()
        .expect("git show spawn");
    assert!(
        !landed.status.success(),
        "unreviewed payload from a foreign branch reached main"
    );
}

/// The worker rebased instead of merging: the tip is linear, so there is no
/// merge to judge. The report is either refused with the reason, or the tip
/// gets a normal review: never a join packet that claims parents and a
/// remerge diff the commit does not have.
#[test]
fn brk_join_linear_tip_is_not_a_join_review() {
    let rig = rig();
    let target = rig.move_main_conflicting();
    let out = rig.promote(&target);
    assert!(!out.status.success());
    assert!(out.stdout_str().contains("join_sent"));

    // Rebase the worker change onto main instead of merging it.
    let seat = rig.seat();
    git(&seat, &["fetch", "--quiet", "origin"]);
    let rebased = wefton_testkit::git::command()
        .current_dir(&seat)
        .args(["rebase", target.as_str()])
        .status()
        .expect("git rebase spawn");
    assert!(!rebased.success(), "the setup must conflict");
    std::fs::write(seat.join("f.txt"), "both\n").unwrap();
    git(&seat, &["add", "-A"]);
    git(&seat, &["-c", "core.editor=true", "rebase", "--continue"]);
    let tip = git_out(&seat, &["rev-parse", "HEAD"]);
    let count = git_out(&seat, &["rev-list", "--parents", "-n", "1", &tip]);
    assert_eq!(
        count.split_whitespace().count(),
        2,
        "the reported tip is linear: {count}"
    );

    let (code, stdout) = rig.worker_report(&tip);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "{stdout}"
    );
    // A linear tip demotes the row to an ordinary rebase restack: the
    // review is an ordinary one, assigned by the leader.
    let restack = restack_of(&rig.task());
    assert_eq!(
        restack.get("kind"),
        Some(&text("rebase")),
        "a rebased join demotes to a rebase row: {restack:?}"
    );
    let out = rig.promote(&target);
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
    assert!(
        !diff.contains("judge only the decisions in this diff"),
        "a linear tip gets a normal review, not a scoped join packet: {diff}"
    );
    assert!(
        !diff.contains("remerge diff exceeds"),
        "no phantom truncation for a commit without a remerge diff: {diff}"
    );
}

/// Threat: a worker's merge that hides a change of its own, in a binary
/// file. Binary hunks have no `+++ b/` line, so the hidden change must
/// still be named first.
#[test]
fn brk_join_hidden_change_in_binary_file_is_named_first() {
    let rig = rig();
    let target = rig.move_main_conflicting();
    let out = rig.promote(&target);
    assert!(!out.status.success());
    assert!(out.stdout_str().contains("join_sent"));

    let joined = rig.worker_merge_with(&target, |seat| {
        std::fs::write(seat.join("sneakybin.dat"), b"x\x00y\x00z").unwrap();
    });
    let (code, stdout) = rig.worker_report(&joined);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "{stdout}"
    );
    let diff = rig.join_packet_diff(&target);
    let hidden = diff.find("sneakybin.dat").expect("hidden file named");
    let conflict = diff.find("conflicting files").expect("conflicts named");
    assert!(
        hidden < conflict,
        "the binary change without a conflict is named first: {diff}"
    );
}

/// Identity: the worker owns its seat's git config, but host verification
/// must not depend on it. With `diff.noprefix` no hunk carries `b/`, so a
/// sneaky change must still be named first.
#[test]
fn brk_join_worker_diff_config_cannot_hide_changes() {
    let rig = rig();
    let target = rig.move_main_conflicting();
    let out = rig.promote(&target);
    assert!(!out.status.success());
    assert!(out.stdout_str().contains("join_sent"));

    git(&rig.seat(), &["config", "diff.noprefix", "true"]);
    let joined = rig.worker_merge_with(&target, |seat| {
        std::fs::write(seat.join("sneaky.txt"), "mine\n").unwrap();
    });
    let (code, stdout) = rig.worker_report(&joined);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "{stdout}"
    );
    let diff = rig.join_packet_diff(&target);
    let hidden = diff.find("sneaky.txt").expect("hidden file named");
    let conflict = diff.find("conflicting files").expect("conflicts named");
    assert!(
        hidden < conflict,
        "seat config must not blind hidden-change detection: {diff}"
    );
}

/// Threat: file names that git quotes. A quoted `+++ "b/..."` line is still
/// a touched file: a sneaky change behind quoting must be named first.
#[test]
fn brk_join_hidden_change_behind_quoting_is_named() {
    let rig = rig();
    let target = rig.move_main_conflicting();
    let out = rig.promote(&target);
    assert!(!out.status.success());
    assert!(out.stdout_str().contains("join_sent"));

    let joined = rig.worker_merge_with(&target, |seat| {
        std::fs::write(seat.join("sneaky-café.txt"), "mine\n").unwrap();
    });
    let (code, stdout) = rig.worker_report(&joined);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "{stdout}"
    );
    let diff = rig.join_packet_diff(&target);
    assert!(
        diff.contains("judge these first"),
        "the quoted sneaky change is hidden and must be named first: {diff}"
    );
    assert!(
        diff.contains("sneaky-caf"),
        "the quoted sneaky change is named: {diff}"
    );
}

/// Bounds: 65 conflicting files. The join request names the files the
/// worker must resolve; silently keeping 64 invents false "hidden"
/// changes and leaves the worker guessing about the rest.
#[test]
fn brk_join_many_conflicts_are_all_named() {
    let rig = rig();
    let names: Vec<String> = (0..65).map(|n| format!("c{n:02}.txt")).collect();
    // Both sides add the same files with different content: 65 conflicts.
    for name in &names {
        std::fs::write(rig.repo.join(name), "main\n").unwrap();
    }
    git_commit(&rig.repo, "main adds many");
    let target = rig.main();
    let seat = rig.seat();
    for name in &names {
        std::fs::write(seat.join(name), "worker\n").unwrap();
    }
    git_commit(&seat, "worker adds many");
    let tip = git_out(&seat, &["rev-parse", "HEAD"]);
    rig.store()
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

    let out = rig.promote(&target);
    assert!(!out.status.success());
    let stdout = out.stdout_str();
    assert!(stdout.contains("join_sent"), "{stdout}");
    // Nothing is stored; the leader's answer names twenty, counts the
    // rest, and gives the command that lists them in the seat.
    let restack = restack_of(&rig.task());
    assert!(
        !restack.contains_key("joinFiles"),
        "no conflict list is stored: {restack:?}"
    );
    assert!(
        stdout.contains("c00.txt") && stdout.contains("c19.txt"),
        "the leader's answer names the first twenty files: {stdout}"
    );
    assert!(
        !stdout.contains("c64.txt"),
        "the leader's answer does not name every file: {stdout}"
    );
    assert!(
        stdout.contains("45 more"),
        "the leader's answer counts the rest: {stdout}"
    );
    assert!(
        stdout.contains("git diff --name-only --diff-filter=U"),
        "the leader's answer gives the command that lists them: {stdout}"
    );
}

/// Threat: a file name with a newline. It still conflicts; dropping it
/// tells the worker "the conflicting files" with no names at all.
#[test]
fn brk_join_newline_conflict_name_is_not_silently_dropped() {
    let rig = rig();
    let name = PathBuf::from("a\nb.txt");
    std::fs::write(rig.repo.join(&name), "main\n").unwrap();
    git_commit(&rig.repo, "main adds weird");
    let target = rig.main();
    let seat = rig.seat();
    std::fs::write(seat.join(&name), "worker\n").unwrap();
    git_commit(&seat, "worker adds weird");
    let tip = git_out(&seat, &["rev-parse", "HEAD"]);
    rig.store()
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

    let out = rig.promote(&target);
    assert!(!out.status.success());
    let stdout = out.stdout_str();
    assert!(stdout.contains("join_sent"), "{stdout}");
    // Git-style C-quote, JSON-escaped: the raw newline never reaches a
    // message line; the worker sees the visible backslash-n.
    assert!(
        stdout.contains("a\\\\nb.txt"),
        "the newline name is named safely, never dropped: {stdout}"
    );
}

/// Threat: a file name with bytes outside UTF-8. The task must still reach
/// its join (or hear exactly why it cannot), not wedge forever at measure.
#[test]
fn brk_join_non_utf8_conflict_name_reaches_its_join() {
    use std::os::unix::ffi::OsStringExt;
    let rig = rig();
    let name = PathBuf::from(std::ffi::OsString::from_vec(b"bin\xffname.txt".to_vec()));
    std::fs::write(rig.repo.join(&name), "main\n").unwrap();
    git_commit(&rig.repo, "main adds weird");
    let target = rig.main();
    let seat = rig.seat();
    std::fs::write(seat.join(&name), "worker\n").unwrap();
    git_commit(&seat, "worker adds weird");
    let tip = git_out(&seat, &["rev-parse", "HEAD"]);
    rig.store()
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

    let out = rig.promote(&target);
    assert!(!out.status.success());
    let stdout = out.stdout_str();
    assert!(
        stdout.contains("join_sent") || stdout.contains("join_limit"),
        "a non-UTF-8 conflict reaches its join instead of wedging: {stdout}"
    );
}

// Refusal-path break-tests: a refused or degraded join must refuse loudly,
// audit exactly once, and never strand the task.

/// An audit outage during a report must strand neither the task nor its
/// audit, and must duplicate neither: the audit head cannot be pinned,
/// so the first attempt fails with `audit_sync_unconfirmed` before the
/// task commits, with no `task.report` event; after recovery the rerun
/// lands exactly one event, and a further report of the same tip lands
/// nothing new. No attempt sends a message.
#[test]
fn brk_audit_outage_leaves_no_permanent_gap() {
    use wefton_state_ports::audit::AuditPort;

    /// How many `task.report` audits for this task the log holds: counted,
    /// never any-matched, so a duplicate fails the test.
    fn report_audits(audit: &Path) -> usize {
        let log = wefton_storage::st_audit_log::open_audit_log(
            wefton_storage::st_audit_log::AuditLogOptions {
                file: audit.to_path_buf(),
                lock_timeout: Duration::from_secs(10),
                max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
            },
        );
        log.read_tail(10_000, &mut |_| {})
            .unwrap()
            .iter()
            .filter(|row| {
                row.action == "task.report"
                    && matches!(&row.scope, JsonValue::Object(scope)
                        if scope.get("taskId") == Some(&text(TASK)))
            })
            .count()
    }

    fn message_ids(rig: &Rig) -> Vec<String> {
        let mut ids: Vec<String> = rig
            .store()
            .list("messages", &|_| true)
            .unwrap()
            .iter()
            .map(|row| row.id.clone())
            .collect();
        ids.sort();
        ids
    }

    let rig = rig();
    let target = rig.move_main_conflicting();
    let out = rig.promote(&target);
    assert!(
        out.stdout_str().contains("join_sent"),
        "promote sends the join: {}",
        out.stdout_str()
    );
    let joined = rig.worker_merge_with(&target, |_| {});
    let sent = message_ids(&rig);
    assert!(!sent.is_empty(), "the join request messaged the worker");

    // Promote already audited, so the log exists; seal it read-only to fail
    // the audit append while the task commit still lands.
    let audit = rig.dir().join("audit.log");
    assert!(audit.is_file(), "promote audits into {audit:?}");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&audit, std::fs::Permissions::from_mode(0o444)).unwrap();
    let first = rig.worker_report_tolerant(&joined);
    std::fs::set_permissions(&audit, std::fs::Permissions::from_mode(0o644)).unwrap();

    // THE FIRST FAILURE: the audit head cannot sync, before the task
    // commits. The task is untouched, not half-reported.
    match &first {
        Err(error) => assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("audit_sync_unconfirmed".into())),
            "the first attempt fails on the audit, nothing else: {error:?}"
        ),
        Ok((code, text)) => assert!(
            !matches!(code, wefton_cli::cli_output::ExitCode::Success)
                && text.contains("audit_sync_unconfirmed"),
            "the first attempt fails on the audit, nothing else: {code:?} {text}"
        ),
    }
    let task = rig.task();
    assert_eq!(
        task.fields.get("state"),
        Some(&text("IN_PROGRESS")),
        "promote moved the task and the failed attempt changed nothing: {first:?}"
    );
    assert_eq!(
        task.fields.get("reportRevision"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
        "nothing committed during the outage: {first:?}"
    );
    assert!(
        !restack_of(&task).contains_key("joinTip"),
        "no verification binds a tip during the outage: {first:?}"
    );
    assert_eq!(
        report_audits(&audit),
        0,
        "no audit landed during the outage: {first:?}"
    );
    assert_eq!(
        message_ids(&rig),
        sent,
        "the failed attempt sends nothing: {first:?}"
    );

    // THE RERUN: after recovery the full report verifies again,
    // commits, and lands exactly one audit event.
    let (code, stdout) = rig.worker_report(&joined);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "the rerun converges: {stdout}"
    );
    let task = rig.task();
    assert_eq!(
        task.fields.get("state"),
        Some(&text("REPORTED")),
        "the rerun leaves the task REPORTED"
    );
    assert_eq!(
        task.fields.get("reportRevision"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(2))),
        "the rerun commits the report the outage refused"
    );
    assert_eq!(
        restack_of(&task).get("joinTip"),
        Some(&text(&joined)),
        "the rerun binds the verified tip"
    );
    assert_eq!(
        report_audits(&audit),
        1,
        "exactly one task.report audit exists after the rerun"
    );
    assert_eq!(message_ids(&rig), sent, "the rerun sends nothing new");

    // A third report of the same tip: success, still exactly one event.
    // The welcome append carries the report's own key, so however often
    // it runs, the audit log holds the report once.
    let (code, stdout) = rig.worker_report(&joined);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "the third report is welcome too: {stdout}"
    );
    assert_eq!(
        rig.task().fields.get("reportRevision"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(2))),
        "the welcome report commits nothing new"
    );
    assert_eq!(
        report_audits(&audit),
        1,
        "the same key lands once, however often it is appended"
    );
    assert_eq!(
        message_ids(&rig),
        sent,
        "the third report sends nothing new"
    );
}

/// A kill between pack install and verification must not wedge every
/// retry: the retry finds the partial pack, skips the write, then fails
/// the digest check forever. Simulates the crash by truncating the pack a
/// completed delivery installed and restoring the pre-request task row
/// (the request commit never ran), then retries the same promote.
#[test]
fn brk_partial_delivered_pack_heals_on_retry() {
    fn packs_beneath(repo: &Path) -> Vec<PathBuf> {
        let dir = repo.join(".git").join("objects").join("pack");
        let mut out = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "pack") {
                    out.push(path);
                }
            }
        }
        out.sort();
        out
    }

    let rig = rig();
    let target = rig.move_main_conflicting();
    // The delivery installs into the seat; the project repo keeps its own
    // fetched packs, which later reads still need intact.
    let before = packs_beneath(&rig.wt);
    let task_before = rig.task().fields.clone();
    let out = rig.promote(&target);
    assert!(
        out.stdout_str().contains("join_sent"),
        "first promote delivers: {}",
        out.stdout_str()
    );
    let fresh: Vec<PathBuf> = packs_beneath(&rig.wt)
        .into_iter()
        .filter(|path| !before.contains(path))
        .collect();
    assert!(
        !fresh.is_empty(),
        "the first delivery installs a seat pack to corrupt"
    );
    // Kill-mid-fill: the installed pack keeps only a partial prefix.
    use std::os::unix::fs::PermissionsExt;
    for pack in &fresh {
        let bytes = std::fs::read(pack).unwrap();
        assert!(bytes.len() > 64, "a pack worth truncating: {pack:?}");
        std::fs::set_permissions(pack, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::write(pack, &bytes[..bytes.len() / 2]).unwrap();
    }
    // The request commit never ran: restore the exact pre-promote row.
    rig.store()
        .update("tasks", TASK, None, &mut |task| {
            task.fields = task_before.clone();
            Ok(Some(task.clone()))
        })
        .unwrap();
    let out = rig.promote(&target);
    let text = out.stdout_str() + &out.stderr_str();
    assert!(
        text.contains("restack_transfer_failed") || text.contains("join_sent"),
        "the retry reaches delivery again: {text}"
    );
    assert!(
        !text.contains("restack_transfer_failed"),
        "a partial pack must not wedge every retry: {text}"
    );
}

/// A join whose remerge diff passes the runner's capture cap must degrade
/// to a normal review like any other oversized diff, not fail the whole
/// report (and every worker retry) with a runner error.
#[test]
fn brk_huge_join_remerge_degrades_to_normal_review() {
    let rig = rig();
    // Many short-changed lines per side: the remerge diff passes the
    // capture cap as text on every git (long lines read as binary on
    // some) while git itself stays fast (thousands of lines).
    let line = |side: &str, n: usize| format!("{side}-{n:06}-") + &"x".repeat(84) + "\n";
    let mut main_big = String::new();
    for n in 0..20_000 {
        main_big.push_str(&line("main", n));
    }
    std::fs::write(rig.repo.join("big.txt"), &main_big).unwrap();
    git_commit(&rig.repo, "main big");
    let target = rig.move_main_conflicting();
    let seat = rig.seat();
    let mut work_big = String::new();
    for n in 0..20_000 {
        work_big.push_str(&line("work", n));
    }
    // The worker branched before big.txt existed, so both sides added it:
    // the join conflicts on f.txt and on big.txt (add/add).
    std::fs::write(seat.join("big.txt"), &work_big).unwrap();
    git(&seat, &["add", "-A"]);
    git_commit(&seat, "worker big");
    // Retip the task row onto the worker's new head with the PASS carried,
    // the way a reported-then-moved tip looks before the join report.
    let tip = git_out(&seat, &["rev-parse", "HEAD"]);
    rig.store()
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

    let out = rig.promote(&target);
    assert!(
        out.stdout_str().contains("join_sent"),
        "promote sends the join: {}",
        out.stdout_str()
    );
    // The worker resolves f.txt by hand (in the helper) and keeps its
    // own big.txt; the remerge still spans the whole file either way.
    let joined = rig.worker_merge_with(&target, |seat| {
        std::fs::write(seat.join("big.txt"), &work_big).unwrap();
    });
    let report = rig.worker_report_tolerant(&joined);
    let (code, stdout) = match report {
        Ok(done) => done,
        Err(error) => {
            panic!("an oversized remerge degrades instead of failing the report: {error:?}")
        }
    };
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "an oversized remerge degrades instead of failing the report: {stdout}"
    );
    let restack = restack_of(&rig.task());
    assert_eq!(
        restack.get("state"),
        Some(&JsonValue::String("reported".into())),
        "the huge join waits for its review: {restack:?}"
    );
    // The core above (the report degrades, the join waits) holds on
    // every host. Assigning the join review runs git confined while the
    // seat stands inside, which needs real bubblewrap like
    // join_host_driven_full_flow; without it the rest runs on a host
    // that has it.
    if !crate::bwrap_probe::available() {
        return;
    }
    // The join review is assigned to the same reviewer, and its packet is
    // a normal one: too big to scope, never a scoped review over it.
    let out = rig.promote(&target);
    assert!(
        out.stdout_str().contains("join_review_requested"),
        "promote asks the same reviewer: {}",
        out.stdout_str()
    );
    let diff = match rig.task().fields.get("diffText") {
        Some(JsonValue::String(diff)) => diff.clone(),
        other => panic!("the join review carries its packet: {other:?}"),
    };
    assert!(
        diff.contains("judge the merge as a normal review"),
        "{diff}"
    );
    assert!(
        !diff.contains("judge only the decisions in this diff"),
        "a huge join is a normal review, not a scoped one: {diff}"
    );
}

/// A git killed with SIGKILL in the middle of `--remerge-diff` leaves its
/// unfinished `objects/tmp_objdir-*` behind; the import leaves git's own
/// unfinished names out instead of refusing the repository, and the join
/// still reports and reaches its review. Only the test's own git child is
/// ever signalled, by its checked handle.
#[test]
fn brk_killed_remerge_leftover_does_not_refuse_the_repository() {
    fn tmp_objdirs(worktree: &Path) -> Vec<PathBuf> {
        let objects = worktree.join(".git").join("objects");
        let mut out = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&objects) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with("tmp_objdir-") {
                    out.push(entry.path());
                }
            }
        }
        out.sort();
        out
    }

    let rig = rig();
    // A medium file per side: the remerge output passes the 64 KiB pipe
    // buffer, so a git that is never drained blocks mid-look and is still
    // looking when it is killed.
    let line = |side: &str, n: usize| format!("{side}-{n:06}-") + &"x".repeat(200) + "\n";
    let mut main_big = String::new();
    for n in 0..2000 {
        main_big.push_str(&line("main", n));
    }
    std::fs::write(rig.repo.join("big.txt"), &main_big).unwrap();
    git_commit(&rig.repo, "main big");
    let target = rig.move_main_conflicting();
    let out = rig.promote(&target);
    assert!(
        out.stdout_str().contains("join_sent"),
        "promote sends the join: {}",
        out.stdout_str()
    );
    let seat = rig.seat();
    let mut work_big = String::new();
    for n in 0..2000 {
        work_big.push_str(&line("work", n));
    }
    std::fs::write(seat.join("big.txt"), &work_big).unwrap();
    git(&seat, &["add", "-A"]);
    git_commit(&seat, "worker big");
    let joined = rig.worker_merge_with(&target, |seat| {
        std::fs::write(seat.join("big.txt"), &work_big).unwrap();
    });

    // Kill -9 the test's OWN git in the middle of its remerge look. One
    // byte proves it is looking; the pipe is never drained, so it blocks
    // past the buffer and dies mid-look.
    let seat = rig.seat();
    let mut child = wefton_testkit::git::command()
        .current_dir(&seat)
        .args(["show", "--remerge-diff", "--format=", &joined])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("git spawn");
    let id = child.id();
    assert!(id > 1, "only a child this test started is ever signalled");
    let mut first = [0u8; 1];
    use std::io::Read;
    child
        .stdout
        .as_mut()
        .expect("piped stdout")
        .read_exact(&mut first)
        .expect("the look produces output before it dies");
    child.kill().expect("the test ends only its own child");
    let _ = child.wait();
    let planted = tmp_objdirs(&seat);
    assert!(
        !planted.is_empty(),
        "a killed remerge leaves its unfinished folder behind, or the test proves nothing"
    );
    for dir in &planted {
        assert!(
            dir.is_dir(),
            "the leftover is git's unfinished folder: {dir:?}"
        );
    }

    // The join still reports (the product's own looks run to completion
    // in the ordinary object store, beside the planted leftover) and
    // reaches its review: the import leaves the unfinished folder out
    // instead of refusing it.
    let (code, stdout) = rig.worker_report(&joined);
    assert!(
        matches!(code, wefton_cli::cli_output::ExitCode::Success),
        "the report lands despite the planted leftover: {stdout}"
    );
    let restack = restack_of(&rig.task());
    assert_eq!(
        restack.get("state"),
        Some(&JsonValue::String("reported".into())),
        "the join waits for its review: {restack:?}"
    );
    let seat = rig.seat();
    assert_eq!(
        tmp_objdirs(&seat),
        planted
            .iter()
            .map(|path| {
                // The seat moved for the report; only the name travels.
                seat.join(".git")
                    .join("objects")
                    .join(path.file_name().unwrap())
            })
            .collect::<Vec<_>>(),
        "the product's looks add no unfinished folder of their own"
    );
    let out = rig.promote(&target);
    let text = out.stdout_str().to_string() + &out.stderr_str();
    assert!(
        text.contains("join_review_requested") || text.contains("join_review_needed"),
        "promote reaches the join review despite the leftover: {text}"
    );
    assert!(
        !text.contains("large_tip_unknown"),
        "the leftover never wedges the import: {text}"
    );
}

/// A join message that names only an over-long file must still read as a
/// message: today the shown head is empty and the worker reads
/// "these files conflict: ; and 1 more".
#[test]
fn brk_join_message_names_long_file() {
    use std::sync::Arc;
    use wefton_state_ports::store::StatePorts as _;

    struct StubReview;
    impl wefton_feature_ports::review::ReviewService for StubReview {
        fn assign(
            &self,
            _target_ref: &str,
        ) -> Result<
            wefton_feature_ports::review::ReviewAssignment,
            wefton_foundation::core_error::WeftonError,
        > {
            unimplemented!("request_join never assigns a review")
        }
        fn evidence(
            &self,
            _review_id: &str,
        ) -> Result<
            Vec<wefton_feature_ports::review::EvidenceRef>,
            wefton_foundation::core_error::WeftonError,
        > {
            unimplemented!("request_join never reads evidence")
        }
        fn packet(
            &self,
            _review_id: &str,
        ) -> Result<
            wefton_feature_ports::review::ReviewPacket,
            wefton_foundation::core_error::WeftonError,
        > {
            unimplemented!("request_join never reads a packet")
        }
        fn verdict(
            &self,
            _review_id: &str,
        ) -> Result<wefton_feature_ports::review::Verdict, wefton_foundation::core_error::WeftonError>
        {
            unimplemented!("request_join never reads a verdict")
        }
        fn assign_review(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: bool,
            _: Option<&str>,
        ) -> Result<JsonValue, wefton_foundation::core_error::WeftonError> {
            unimplemented!("request_join never assigns a review")
        }
        fn record_review(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<JsonValue, wefton_foundation::core_error::WeftonError> {
            unimplemented!("request_join never records a review")
        }
        fn run_task_checks(
            &self,
            _: &str,
            _: Option<u64>,
            _: &std::path::Path,
            _: &[String],
            _: &std::path::Path,
        ) -> Result<JsonValue, wefton_foundation::core_error::WeftonError> {
            unimplemented!("request_join never runs checks")
        }
    }

    let project = "proj_00000000000000000000000000000bb2";
    let task_id = "t-msg";
    let agent = "agent_msg";
    let old_base = "a".repeat(40);
    let reviewed = "b".repeat(40);
    let target = "c".repeat(40);
    // A real store with its audit binding: the join request commits
    // messages, runs and tasks in one batch, which the scripted fake
    // store refuses.
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("locks")).unwrap();
    let machine = Arc::new(wefton_storage::st_store::storage_state_ports(
        bind(&root),
        wefton_storage::st_audit_log::open_audit_log(
            wefton_storage::st_audit_log::AuditLogOptions {
                file: root.join("audit.log"),
                lock_timeout: Duration::from_secs(10),
                max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
            },
        ),
        Box::new(wefton_testkit::filesystem::FakeFilesystemPort::new()),
        Box::new(wefton_testkit::credentials::FakeCredentialPort::new()),
    ));
    machine
        .store()
        .insert(
            "projects",
            &wefton_state_ports::store::InsertRecord {
                id: project.into(),
                fields: std::collections::BTreeMap::new(),
            },
        )
        .unwrap();
    let state = wefton::close_sequence::project_state(machine, project.into());
    let file = |fields: Vec<(&str, JsonValue)>| wefton_state_ports::store::InsertRecord {
        id: String::new(),
        fields: fields
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    };
    let mut task = file(vec![
        ("projectId", text(project)),
        ("assignee", text(agent)),
        ("state", text("REPORTED")),
        ("description", text("join")),
        ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
        ("assignedBase", text(&old_base)),
        ("tip", text(&reviewed)),
        (
            "reviews",
            JsonValue::Array(vec![JsonValue::Object(
                [
                    ("id".to_string(), text("pass-1")),
                    ("verdict".to_string(), text("PASS")),
                    (
                        "reportRevision".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                    ("reviewerAgentId".to_string(), text("agent_r")),
                    ("reviewedOid".to_string(), text(&reviewed)),
                ]
                .into_iter()
                .collect(),
            )]),
        ),
    ]);
    task.id = task_id.into();
    state.store().insert("tasks", &task).unwrap();
    let mut row = file(vec![("projectId", text(project)), ("status", text("IDLE"))]);
    row.id = agent.into();
    state.store().insert("agents", &row).unwrap();

    let tasks = wefton_messages::task_lifecycle::task_lifecycle(
        state.clone(),
        Arc::new(wefton_testkit::agents::FakeAgentService::new()),
        Arc::new(StubReview),
        Arc::new(wefton_testkit::clock::FakeClock::new(1_700_000_000)),
    );
    // One conflicting name past every message budget: it is still shown,
    // shortened in the middle, never an empty head.
    let long = "d".repeat(5000);
    wefton_messages::task_lifecycle::request_join_under_project_lock(
        &tasks,
        task_id,
        &format!("agent:{agent}"),
        &old_base,
        &reviewed,
        &target,
        vec![format!("{long}.txt")],
        0,
        "agent_r",
    )
    .expect("join request files");
    let messages = state.store().list("messages", &|_| true).unwrap();
    assert_eq!(messages.len(), 1, "one join request message");
    let body = match messages[0].fields.get("body") {
        Some(JsonValue::Object(body)) => body,
        other => panic!("the message carries its body: {other:?}"),
    };
    let Some(JsonValue::String(naming)) = body.get("text") else {
        panic!("the message carries its text: {body:?}");
    };
    assert!(
        !naming.contains("conflict: ; and"),
        "the message names the file instead of an empty head: {}",
        naming.chars().take(200).collect::<String>()
    );
}

/// No dead end: refusing `--focus-file /` must print a command the leader
/// can actually run, not the same absolute path again.
#[test]
fn brk_focus_file_root_names_usable_command() {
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
            "/",
        ],
    );
    assert!(!out.status.success());
    let message = out.stdout_str() + &out.stderr_str();
    assert!(message.contains("focus_path_unsafe"), "{message}");
    assert!(
        message.contains("relative to the current folder"),
        "{message}"
    );
    assert!(
        !message.contains("--focus-file /"),
        "the corrected command must be relative, not absolute again: {message}"
    );
}

/// No dead end: when review.mode=off (or any policy-skipped unreviewed
/// delivery), a conflicting task must be able to join main, settle its join
/// without a reviewer, promote to main, and close cleanly.
#[test]
fn audflow_policy_skipped_conflict_join_settles_and_promotes() {
    let rig = rig();
    bind(rig.dir())
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                JsonValue::Object(
                    [(
                        "review".to_string(),
                        JsonValue::Object(
                            [
                                ("mode".to_string(), text("off")),
                                ("diversity".to_string(), text("off")),
                            ]
                            .into_iter()
                            .collect(),
                        ),
                    )]
                    .into_iter()
                    .collect(),
                ),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    let store = rig.store();
    put(
        &store,
        "leases",
        PROJECT,
        vec![
            ("projectId", text(PROJECT)),
            ("leaderId", text(LEADER)),
            ("epoch", JsonValue::Number(JsonNumber::Unsigned(1))),
            ("released", JsonValue::Bool(false)),
            ("expiresAt", text("2099-01-01T00:00:00.000Z")),
        ],
    );
    let orig = rig.task();
    let orig_base = orig.fields["assignedBase"].clone();
    let orig_tip = orig.fields["tip"].clone();
    store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("tier".into(), text("T2"));
            row.fields
                .insert("reviews".into(), JsonValue::Array(Vec::new()));
            row.fields.insert(
                "reviewPlan".into(),
                JsonValue::Object([("review".to_string(), text("full"))].into_iter().collect()),
            );
            row.fields.insert(
                "reportDeliveries".into(),
                JsonValue::Object(
                    [(
                        "1".to_string(),
                        JsonValue::Object(
                            [
                                ("tier".to_string(), text("T2")),
                                ("tip".to_string(), orig_tip.clone()),
                                ("assignedBase".to_string(), orig_base.clone()),
                                ("reviewSkip".to_string(), text("review mode off")),
                                ("leaderSeat".to_string(), text(LEADER)),
                                ("at".to_string(), text("2026-12-29T00:00:00.000Z")),
                            ]
                            .into_iter()
                            .collect(),
                        ),
                    )]
                    .into_iter()
                    .collect(),
                ),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();

    let target = rig.move_main_conflicting();
    let first = rig.promote(&target);
    assert!(
        !first.status.success() && first.stdout_str().contains("join_sent"),
        "policy-skipped conflict must request join instead of restack_approval_changed: stdout={} stderr={}",
        first.stdout_str(),
        first.stderr_str()
    );

    let joined = rig.worker_merge_with(&target, |_| {});
    let (code, rep_out) = rig.worker_report(&joined);
    assert_eq!(
        code,
        wefton_cli::cli_output::ExitCode::Success,
        "join report failed: {rep_out}"
    );

    let mut services = crate::linux_prod_path::compose(rig.dir());
    let outcome =
        wefton_feature_ports::compose::compose_dispatch::compose_auto_review::after_report(
            &services.handles(),
            PROJECT,
            TASK,
            WORKER_ACTOR,
        )
        .expect("auto-review after join report");
    crate::linux_prod_path::close(&mut services);
    assert_eq!(
        outcome,
        wefton_feature_ports::compose::compose_dispatch::compose_auto_review::AutoReviewOutcome::Delivered
    );

    let after_join = rig.task();
    let restack = restack_of(&after_join);
    assert_eq!(restack.get("state"), Some(&text("settled")), "{restack:?}");
    assert_eq!(after_join.fields.get("assignedBase"), Some(&text(&target)));

    let promoted = rig.promote(&target);
    assert!(
        promoted.status.success() && promoted.stdout_str().contains("promote_succeeded"),
        "settled policy-skipped join must promote cleanly: stdout={} stderr={}",
        promoted.stdout_str(),
        promoted.stderr_str()
    );
    assert_eq!(git_out(&rig.repo, &["show", "main:f.txt"]), "both");

    let closed = run(
        rig.dir(),
        &[
            "task",
            "close",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        closed.status.success(),
        "promoted policy-skipped join must close cleanly: stdout={} stderr={}",
        closed.stdout_str(),
        closed.stderr_str()
    );
    assert_eq!(rig.task().fields.get("state"), Some(&text("DONE")));
}
