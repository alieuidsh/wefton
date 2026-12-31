//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness::review_loop::*;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

pub(super) const PROJECT: &str = "project_00000000000000000000000000000021";
pub(super) const TASK: &str = "task_00000000000000000000000000000022";
const WORKER: &str = "agent_00000000000000000000000000000023";
const REVIEWER: &str = "agent_00000000000000000000000000000024";
const LEADER: &str = "agent_00000000000000000000000000000025";
pub(super) const WORKER_ACTOR: &str = "agent:agent_00000000000000000000000000000023";
const REVIEWER_ACTOR: &str = "agent:agent_00000000000000000000000000000024";

fn text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}

fn num(n: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(n))
}

fn object(fields: impl IntoIterator<Item = (&'static str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect(),
    )
}

fn git_fixture(repo: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    success(&out);
}

fn commit_fixture(repo: &Path) {
    if !repo.join(".git").exists() {
        let branch =
            wefton_projects::worktree_alloc::branch_name_for(Some("worker"), PROJECT).unwrap();
        git_fixture(repo, &["init", "-b", &branch]);
    }
    git_fixture(repo, &["add", "-A"]);
    git_fixture(
        repo,
        &[
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "P13 fixture",
        ],
    );
}

fn store(path: &Path) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: path.into(),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 0,
    })
}

fn insert(store: &dyn StorePort, collection: &str, id: &str, fields: JsonValue) {
    let JsonValue::Object(fields) = fields else {
        panic!("fixture fields are not an object");
    };
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .unwrap();
}

pub(super) struct Fixture {
    _dir: tempfile::TempDir,
    pub(super) root: PathBuf,
    pub(super) repo: PathBuf,
    pub(super) project: FileStore,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        remove_tree(&self.root);
        let _ = std::fs::remove_dir_all(self._dir.path());
    }
}
impl Fixture {
    pub(super) fn new(state: &str) -> Self {
        let dir = tempfile::Builder::new()
            .prefix("p13 審查 ")
            .tempdir()
            .unwrap();
        let root = dir.path().join("project data 審查");
        let repo = root.join("worker repository 工作");
        eprintln!("P13 data directory: {}", root.display());
        std::fs::create_dir_all(root.join("projects").join(PROJECT).join("locks")).unwrap();
        std::fs::create_dir_all(root.join("locks")).unwrap();
        std::fs::write(root.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
        std::fs::create_dir(&repo).unwrap();
        std::fs::write(repo.join("work.txt"), "initial").unwrap();
        commit_fixture(&repo);
        let global = store(&root);
        insert(
            &global,
            "projects",
            PROJECT,
            object([
                ("name", text("fixture")),
                ("repo", text(repo.to_str().unwrap())),
                ("openedBy", text("human:operator")),
                ("createdAt", text("2025-01-01T00:00:00.000Z")),
                // The vendor answer is `prefer`: this rig predates the
                // vendor question, and its tests are about the copy, not
                // the vendors.
                (
                    "policy",
                    object([("review", object([("diversity", text("prefer"))]))]),
                ),
            ]),
        );
        let catalog = ["gpt-5.6-terra", "gpt-5.6-sol"].map(|model| {
            object([
                ("model", text(model)),
                ("cli", text("openai.codex")),
                ("cliId", text(model)),
                ("efforts", JsonValue::Array(vec![text("low"), text("high")])),
            ])
        });
        insert(
            &global,
            "model-policy",
            "policy",
            object([("catalog", JsonValue::Array(catalog.into()))]),
        );
        insert(
            &global,
            "effect-authorization",
            "current",
            object([
                ("authorizationRevision", num(1)),
                ("roleGrants", object([])),
            ]),
        );
        let project = store(&root.join("projects").join(PROJECT));
        for (id, role, model) in [
            (WORKER, "worker", "gpt-5.6-terra"),
            (REVIEWER, "reviewer", "gpt-5.6-sol"),
            (LEADER, "leader", "gpt-5.6-terra"),
        ] {
            insert(
                &project,
                "agents",
                id,
                object([
                    ("projectId", text(PROJECT)),
                    ("role", text(role)),
                    ("name", text(role)),
                    ("status", text("IDLE")),
                    ("runtimePluginId", text("openai.codex")),
                    (
                        "vendor",
                        text(if role == "reviewer" {
                            "another"
                        } else {
                            "openai"
                        }),
                    ),
                    ("modelId", text(model)),
                    ("effort", text("high")),
                    ("createdAt", text("2025-01-01T00:00:00.000Z")),
                    (
                        "modelSelection",
                        object([("model", text("explicit")), ("effort", text("explicit"))]),
                    ),
                    ("worktree", text(repo.to_str().unwrap())),
                ]),
            );
        }
        insert(
            &project,
            "tasks",
            TASK,
            object([
                ("projectId", text(PROJECT)),
                ("assignee", text(WORKER)),
                ("state", text(state)),
                ("creator", text(&format!("agent:{LEADER}"))),
                ("description", text("Review work")),
                ("summary", text("original report")),
                ("reportRevision", num(1)),
                ("mod", wefton_mods::core::builtin_selection().to_json()),
            ]),
        );
        Self {
            _dir: dir,
            root,
            repo,
            project,
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = crate::harness::ext::wefton_command();
        command
            .args(args)
            .arg("--data-dir")
            .arg(&self.root)
            .env_remove("WEFTON_ACTOR")
            .env_remove("WEFTON_AGENT_ID")
            .env_remove("WEFTON_PROJECT")
            .env_remove("WEFTON_PROJECT_ID");
        command
    }

    fn report(&self, summary: &str) -> Command {
        self.command(&[
            "task",
            "report",
            TASK,
            "--actor",
            WORKER_ACTOR,
            "--summary",
            summary,
        ])
    }

    pub(super) fn assign(&self) -> Command {
        self.command(&[
            "review",
            "assign",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            REVIEWER,
        ])
    }

    pub(super) fn record(&self, verdict: &str, request: &str) -> Command {
        self.command(&[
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
            request,
        ])
    }

    pub(super) fn verify(&self) -> Command {
        self.command(&["review", "verify", "--task", TASK])
    }

    fn verify_with_git_deadline(&self) -> Output {
        use std::os::unix::process::ExitStatusExt;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let args = ["review", "verify", "--task", TASK].map(str::to_owned);
        let outcome = wefton_cli::compose::run_installed_command_with_handlers(
            &args,
            self.context(),
            |_, _, _| unreachable!(),
            &[("review", |args, context, out| {
                wefton::n01_commands::review_with_git(args, context, out, Some(&ShortGit))
            })],
            &mut stdout,
            &mut stderr,
        )
        .unwrap_or_else(|failure| panic!("verify dispatch: {:?}", failure.cause));
        Output {
            status: std::process::ExitStatus::from_raw(
                wefton_cli::cli_output::exit_code(outcome) << 8,
            ),
            stdout,
            stderr,
        }
    }

    fn close(&self) -> Command {
        self.command(&["task", "close", TASK, "--actor", "human:operator"])
    }

    pub(super) fn tip(&self) -> String {
        let out = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&self.repo)
            .output()
            .unwrap();
        success(&out);
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    /// Put the reviewer seat back on the author's vendor.
    pub(super) fn one_vendor_only(&self) {
        self.project
            .update("agents", REVIEWER, None, &mut |row| {
                row.fields.insert("vendor".into(), text("openai"));
                Ok(Some(row.clone()))
            })
            .unwrap();
    }

    pub(super) fn advance(&self, contents: Option<&str>) -> String {
        if let Some(contents) = contents {
            std::fs::write(self.repo.join("work.txt"), contents).unwrap();
        }
        commit_fixture(&self.repo);
        self.tip()
    }

    pub(super) fn task(&self) -> StoredRecord {
        self.project.get("tasks", TASK).unwrap().unwrap()
    }

    pub(super) fn update(&self, fields: impl IntoIterator<Item = (&'static str, JsonValue)>) {
        let fields: Vec<_> = fields.into_iter().collect();
        self.project
            .update("tasks", TASK, None, &mut |record| {
                record.fields.extend(
                    fields
                        .iter()
                        .map(|(key, value)| ((*key).into(), value.clone())),
                );
                Ok(Some(record.clone()))
            })
            .unwrap();
    }

    fn approve(&self, oid: Option<&str>) {
        let head = self.tip();
        let mut row = vec![
            ("id", text("review-a")),
            ("reviewerAgentId", text(REVIEWER)),
            ("verdict", text("PASS")),
            ("reportRevision", num(1)),
            ("artifact", object([("head", text(&head))])),
        ];
        if let Some(oid) = oid {
            row.push(("reviewedOid", text(oid)));
        }
        self.update([
            ("tip", text(&head)),
            ("reviews", JsonValue::Array(vec![object(row)])),
        ]);
    }

    pub(super) fn review_id(&self) -> String {
        let row = self.task();
        field_text(&row.fields["reviewRequestMessageId"]).to_owned()
    }

    fn context(&self) -> GlobalContext {
        GlobalContext {
            data_dir: self.root.clone(),
            data_source: "acceptance".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        }
    }

    pub(super) fn composed(&self) -> wefton_cli::compose::ServiceSet {
        wefton_cli::compose::compose(&wefton::n01_service_factories(), &self.context(), None)
            .unwrap_or_else(|failure| panic!("compose: {:?}", failure.cause))
    }

    fn audit_count(&self) -> usize {
        let set = self.composed();
        let state = &set.state_inputs().unwrap().state;
        state
            .audit()
            .read_since(0, &mut |_| {})
            .unwrap()
            .iter()
            .filter(|record| record.action == "review.stale")
            .count()
    }
}

struct ShortGit;

impl wefton_execution_ports::process::GitRunPort for ShortGit {
    fn run_git(
        &self,
        cwd: &Path,
        args: &[String],
        env: &wefton_contracts::child_env::ChildEnvironment,
        input: Option<&[u8]>,
        repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<
        wefton_execution_ports::process::GitRunOutput,
        wefton_foundation::core_error::WeftonError,
    > {
        wefton_process::worktree_git::run_git_output_with_timeout(
            cwd,
            args,
            env,
            input,
            Duration::from_millis(500),
            repo,
        )
    }
}

pub(super) fn field_text(value: &JsonValue) -> &str {
    match value {
        JsonValue::String(value) => value,
        _ => panic!("expected text, got {value:?}"),
    }
}

pub(super) fn success(out: &Output) {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn verify(out: Output, code: i32, state: &str, reviewed: Option<&str>, tip: Option<&str>) {
    assert_eq!(
        out.status.code(),
        Some(code),
        "stderr: {}, stdout: {}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    let got: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        got,
        serde_json::json!({"state":state,"reviewed":reviewed,"tip":tip})
    );
}

#[test]
fn p13_report_persists_verified_tip() {
    let f = Fixture::new("ASSIGNED");
    let a = f.tip();
    let out = f
        .report(&format!(
            "summary\nTASK_REPORT {TASK}: done tip={}",
            a.to_uppercase()
        ))
        .output()
        .unwrap();
    success(&out);
    assert_eq!(f.task().fields.get("tip"), Some(&text(&a)));
}

#[test]
fn p13_saved_report_keeps_tip_payload() {
    let f = Fixture::new("ASSIGNED");
    let a = f.tip();
    let services = f.composed();
    assert!(
        wefton_sessions::session_command::research_report::report_saved_reply(
            services.handles().as_ref(),
            TASK,
            WORKER,
            &f.root.join("reply"),
            &crate::said_final(&format!("TASK_REPORT {TASK}: COMPLETE; tip={a}")),
        )
        .unwrap()
    );
    assert_eq!(f.task().fields.get("tip"), Some(&text(&a)));
}

#[test]
fn p13_report_without_tip_files_the_seat_tip_with_a_note() {
    // A bare done names no commit: the host reads the seat HEAD and files
    // it, noting the missing claim in the stored summary.
    let f = Fixture::new("ASSIGNED");
    let stale = "0".repeat(40);
    f.update([("tip", text(&stale))]);
    let out = f.report("done").output().unwrap();
    success(&out);
    let head = f.tip();
    assert_ne!(head, stale);
    let task = f.task();
    assert_eq!(task.fields["state"], text("REPORTED"));
    assert_eq!(task.fields["tip"], text(&head));
    let stored = format!("{:?}", task.fields["summary"]);
    assert!(
        stored.contains("tip read by wefton") && stored.contains(&format!("tip={head}")),
        "the missing claim is noted with the filed HEAD: {stored}"
    );
}

#[test]
fn tipless_report_retry_names_the_tip_needed_to_finish_replay() {
    let f = Fixture::new("ASSIGNED");
    success(&f.report("done").output().unwrap());
    let before = f.task();
    let head = f.tip();
    let refused = f.report("done").output().unwrap();
    assert!(!refused.status.success());
    let message = format!(
        "{} {}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(
        message.contains(&format!("tip={head}"))
            && message.contains("retrying the same report")
            && message.contains("重試相同的回報"),
        "{message}"
    );
    success(&f.report(&format!("done tip={head}")).output().unwrap());
    let after = f.task();
    assert_eq!(
        after.fields["reportRevision"],
        before.fields["reportRevision"]
    );
}

#[test]
fn p13_report_rejects_invalid_tip_evidence() {
    for case in 0..6 {
        let f = Fixture::new("ASSIGNED");
        let a = f.tip();
        f.update([("tip", text(&a))]);
        let summary = match case {
            0 => format!("done tip={}", &a[..11]),
            1 => format!("done tip={a} tip={a}"),
            2 => format!("TASK_REPORT other: done tip={a}"),
            3 => format!("~~~\nTASK_REPORT {TASK}: done tip={a}"),
            4 => format!("> TASK_REPORT {TASK}: done tip={a}"),
            _ => format!("Prose with tip={a}"),
        };
        let before = f.task();
        let out = f.report(&summary).output().unwrap();
        assert!(!out.status.success(), "{summary}");
        assert_eq!(f.task().version, before.version);
        assert_eq!(f.task().fields, before.fields, "{summary}");
    }
}

#[test]
fn p13_report_does_not_trust_claimed_tip() {
    // The seat moved back: the claim names a real commit that is not HEAD.
    // HEAD counts and the notice says so.
    let f = Fixture::new("ASSIGNED");
    let b = f.advance(None);
    git_fixture(&f.repo, &["reset", "--hard", "HEAD^"]);
    let head = f.tip();
    assert_ne!(head, b);
    let out = f.report(&format!("done tip={b}")).output().unwrap();
    success(&out);
    let task = f.task();
    assert_eq!(task.fields["state"], text("REPORTED"));
    assert_eq!(task.fields["tip"], text(&head));
    let stored = format!("{:?}", task.fields["summary"]);
    assert!(
        stored.contains(&format!("tip={b}"))
            && stored.contains("filed tip")
            && stored.contains(&format!("tip={head}")),
        "HEAD counts and the notice says so: {stored}"
    );
}

#[test]
fn p13_partial_report_preserves_tip() {
    let f = Fixture::new("ASSIGNED");
    let a = f.tip();
    f.update([("tip", text(&a))]);
    let b = f.advance(None);
    let out = f
        .report(&format!("TASK_REPORT {TASK}: PARTIAL tip={b}"))
        .output()
        .unwrap();
    success(&out);
    let task = f.task();
    assert_eq!(task.fields["tip"], text(&a));
    assert_eq!(task.fields["reportRevision"], num(2));
    assert_eq!(task.fields["state"], text("ASSIGNED"));
    let ordinary = f.close().output().unwrap();
    assert!(!ordinary.status.success());
    let explanation = String::from_utf8_lossy(&ordinary.stderr);
    assert!(explanation.contains("task close --force"));
    assert!(explanation.contains("關閉為已取消"));
    let cancelled = f.close().arg("--force").output().unwrap();
    success(&cancelled);
    assert_eq!(f.task().fields["state"], text("CANCELLED"));
}

#[test]
fn p13_assign_binds_tip_and_archived_commit() {
    let f = Fixture::new("REPORTED");
    let old = f.tip();
    f.update([(
        "reviews",
        JsonValue::Array(vec![object([(
            "artifact",
            object([("head", text(&old)), ("format", num(2))]),
        )])]),
    )]);
    let a = f.advance(Some("assigned bytes"));
    let out = f.assign().output().unwrap();
    success(&out);
    let task = f.task();
    assert_eq!(task.fields["tip"], text(&a));
    let JsonValue::Object(copy) = &task.fields["reviewCopy"] else {
        panic!("copy absent");
    };
    assert_eq!(
        std::fs::read_to_string(Path::new(field_text(&copy["dir"])).join("work.txt")).unwrap(),
        "assigned bytes"
    );
}

#[test]
fn p13_assign_same_tip_reuses_request() {
    let f = Fixture::new("REPORTED");
    success(&f.assign().output().unwrap());
    let before = f.task();
    let out = f.assign().output().unwrap();
    success(&out);
    let after = f.task();
    assert_eq!(
        before.fields["reviewRequestMessageId"],
        after.fields["reviewRequestMessageId"]
    );
    assert_eq!(before.fields["reviewCopy"], after.fields["reviewCopy"]);
}

#[test]
fn p13_assign_recovers_snapshot_without_published_request() {
    let f = Fixture::new("REPORTED");
    let a = f.tip();
    let run = |mut command: Command| {
        crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(30)).unwrap()
    };
    success(&run(f.assign()));
    let before = f.task();
    let request = f.review_id();
    let message = || f.project.get("messages", &request).unwrap().unwrap();
    let delivery = || f.project.get("review-outbox", &request).unwrap().unwrap();
    let original = message();
    let ready = delivery();
    assert_eq!(ready.fields["state"], text("ready"));
    assert!(!field_text(&ready.fields["runId"]).is_empty());
    assert!(f.project.delete("messages", &request, None).unwrap().value);
    let b = f.advance(None);
    verify(run(f.verify()), 1, "unverifiable", None, Some(&b));
    git_fixture(&f.repo, &["reset", "--hard", &a]);
    success(&run(f.assign()));
    let after = f.task();
    assert_eq!(after.fields["tip"], text(&a));
    assert_eq!(after.fields["reviewCopy"], before.fields["reviewCopy"]);
    assert_eq!(f.review_id(), request);
    let restored = message();
    assert_ne!(restored.fields["seq"], original.fields["seq"]);
    assert_eq!(delivery(), ready);

    // A further retry finds the restored row and queues no additional work.
    success(&run(f.assign()));
    assert_eq!(message(), restored);
    assert_eq!(delivery(), ready);
    assert_eq!(f.review_id(), request);
    assert_eq!(f.task().fields["reviewCopy"], before.fields["reviewCopy"]);
    let set = f.composed();
    let audit = set
        .state_inputs()
        .unwrap()
        .state
        .audit()
        .read_tail(128, &mut |_| {})
        .unwrap();
    assert_eq!(
        audit
            .iter()
            .filter(|r| r.action == "review.assigned")
            .count(),
        1
    );
    // The dispatch ledger has its own publication path. Direct sends
    // must account for each insert exactly once, even across recovery.
    #[cfg(not(feature = "stall-zero-a"))]
    {
        let scope = object([("projectId", text(PROJECT)), ("messageId", text(&request))]);
        let keys: Vec<_> = audit
            .iter()
            .filter(|r| r.action == "message.send" && r.scope == scope)
            .map(|r| {
                let JsonValue::Object(data) = &r.data else {
                    panic!("missing send data")
                };
                field_text(&data["outboxKey"])
            })
            .collect();
        assert_eq!(keys.len(), 2);
        assert_ne!(keys[0], keys[1]);
    }
}

#[test]
fn p13_assign_new_tip_replaces_request() {
    let f = Fixture::new("REPORTED");
    success(&f.assign().output().unwrap());
    let before = f.task();
    let b = f.advance(Some("next"));
    let out = f.assign().output().unwrap();
    success(&out);
    let after = f.task();
    assert_ne!(
        before.fields["reviewRequestMessageId"],
        after.fields["reviewRequestMessageId"]
    );
    assert_ne!(before.fields["reviewCopy"], after.fields["reviewCopy"]);
    assert_eq!(after.fields["tip"], text(&b));
}

#[test]
fn p13_assign_unavailable_keeps_evidence() {
    let f = Fixture::new("REPORTED");
    success(&f.assign().output().unwrap());
    let before = f.task();
    let messages = f.project.list("messages", &|_| true).unwrap();
    let bindings = f.project.list("review_copy_bindings", &|_| true).unwrap();
    std::fs::rename(&f.repo, f.repo.with_extension("away")).unwrap();
    let out = f.assign().output().unwrap();
    assert!(!out.status.success());
    assert_eq!(f.task(), before);
    assert_eq!(f.project.list("messages", &|_| true).unwrap(), messages);
    assert_eq!(
        f.project.list("review_copy_bindings", &|_| true).unwrap(),
        bindings
    );
}

include!("p13_reviewoid_verdict_cases.rs");
#[test]
fn invalid_review_evidence_never_binds() {
    for (key, value) in [
        ("runtime", Some("unverified.other")),
        ("runtimePluginId", Some("")),
        ("runtimePluginId", Some(" ")),
        ("runtimePluginId", None),
    ] {
        let f = Fixture::new("REPORTED");
        f.project
            .update("agents", REVIEWER, None, &mut |row| {
                if let Some(value) = value {
                    row.fields.insert(key.to_string(), text(value));
                } else {
                    row.fields.remove(key);
                    row.fields.remove("runtime");
                }
                Ok(Some(row.clone()))
            })
            .unwrap();
        let before = f.task();
        let out = f.assign().output().unwrap();
        assert!(
            !out.status.success()
                && String::from_utf8_lossy(&out.stderr).contains("review_runtime_unconfirmed"),
            "{out:?}"
        );
        assert_eq!(f.task(), before);
    }
}

#[test]
fn conflicting_review_evidence_refuses_installed_assignment() {
    let f = Fixture::new("REPORTED");
    insert(
        &f.project,
        "agent-admissions",
        REVIEWER,
        object([
            ("runtimeId", text("unverified.other")),
            ("runtime_admission", text("community")),
        ]),
    );
    let before = f.task();
    let out = f.assign().output().unwrap();
    assert!(
        !out.status.success()
            && String::from_utf8_lossy(&out.stderr).contains("review_runtime_unconfirmed"),
        "{out:?}"
    );
    assert_eq!(f.task(), before);
    assert!(
        f.project
            .list("review_copy_bindings", &|_| true)
            .unwrap()
            .is_empty()
    );
    assert!(f.project.list("messages", &|_| true).unwrap().is_empty());
    assert!(!f.root.join("review-copies").exists());
}

#[test]
fn unknown_review_evidence_refuses_close_even_at_matching_commit() {
    let f = Fixture::new("REPORTED");
    f.approve(Some(&f.tip()));
    let mut task = f.task();
    let Some(JsonValue::Array(rows)) = task.fields.get_mut("reviews") else {
        panic!("reviews missing")
    };
    let JsonValue::Object(review) = &mut rows[0] else {
        panic!("verdict missing")
    };
    review.insert("reviewer_tier".into(), text("unknown"));
    f.update([("reviews", JsonValue::Array(rows.clone()))]);
    let out = f.close().output().unwrap();
    assert!(
        !out.status.success()
            && String::from_utf8_lossy(&out.stderr).contains("task_close_review_required"),
        "{out:?}"
    );
    assert!(wefton_feature_ports::review_freshness::selected_pass(&f.task().fields).is_none());
}

mod safelib;
