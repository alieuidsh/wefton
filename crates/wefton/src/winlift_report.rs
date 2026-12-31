use super::*;
use std::path::{Path, PathBuf};
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

const PROJECT: &str = "proj_00000000000000000000000000000041";
const TASK: &str = "task_00000000000000000000000000000042";
const WORKER: &str = "agent_00000000000000000000000000000043";
const ACTOR: &str = "agent:agent_00000000000000000000000000000043";
#[cfg(target_os = "linux")]
const BRANCH: &str = "wefton/proj_00000000000/worker";
const TIME: &str = "2026-01-01T00:00:00.000Z";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn store(path: &Path) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: path.into(),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 0,
    })
}

fn insert(store: &FileStore, name: &str, id: &str, fields: &[(&str, JsonValue)]) {
    store
        .insert(
            name,
            &InsertRecord {
                id: id.into(),
                fields: fields
                    .iter()
                    .map(|(key, value)| ((*key).into(), value.clone()))
                    .collect(),
            },
        )
        .unwrap();
}

struct Fixture {
    _root: tempfile::TempDir,
    state: PathBuf,
    repo: PathBuf,
    project: FileStore,
}

impl Fixture {
    fn new(role: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("scratch repository");
        let state = root.path().join("data");
        let project_path = state.join("projects").join(PROJECT);
        std::fs::create_dir_all(project_path.join("locks")).unwrap();
        std::fs::create_dir_all(state.join("locks")).unwrap();
        std::fs::create_dir(&repo).unwrap();
        insert(
            &store(&state),
            "projects",
            PROJECT,
            &[
                ("name", text("G9 scratch")),
                ("repo", text(repo.to_str().unwrap())),
                ("createdAt", text(TIME)),
            ],
        );
        let project = store(&project_path);
        insert(
            &project,
            "agents",
            WORKER,
            &[
                ("projectId", text(PROJECT)),
                ("role", text(role)),
                ("name", text("worker")),
                ("runtimePluginId", text("openai.codex")),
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
                ("status", text("IDLE")),
                ("createdAt", text(TIME)),
                ("worktree", text(repo.to_str().unwrap())),
            ],
        );
        insert(
            &project,
            "tasks",
            TASK,
            &[
                ("projectId", text(PROJECT)),
                ("creator", text("human:owner")),
                ("assignee", text(WORKER)),
                ("state", text("ASSIGNED")),
                ("description", text("G9 scratch assignment")),
                ("createdAt", text(TIME)),
            ],
        );
        Self {
            _root: root,
            state,
            repo,
            project,
        }
    }

    fn task(&self) -> StoredRecord {
        self.project.get("tasks", TASK).unwrap().unwrap()
    }

    fn audit(&self) -> Vec<u8> {
        std::fs::read(self.state.join("audit.log")).unwrap_or_default()
    }

    fn invoke(&self, args: &[&str], out: &mut Vec<u8>) -> Result<ExitCode, WeftonError> {
        let context = GlobalContext {
            data_dir: self.state.clone(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: if cfg!(windows) { "win32" } else { "linux" }.into(),
        };
        let args = args.iter().map(|arg| (*arg).into()).collect::<Vec<_>>();
        dispatch(&args, &context, out)
    }

    fn report(
        &self,
        actor: &str,
        summary: &str,
        out: &mut Vec<u8>,
    ) -> Result<ExitCode, WeftonError> {
        self.invoke(
            &[
                "task",
                "report",
                TASK,
                "--actor",
                actor,
                "--summary",
                summary,
            ],
            out,
        )
    }

    fn refused(&self, actor: &str, summary: &str, reason: &str) {
        let before = self.task();
        let audit = self.audit();
        let mut out = Vec::new();
        let error = self.report(actor, summary, &mut out).unwrap_err();
        assert_eq!(error.details["reason"], text(reason), "{error:?}");
        assert!(out.is_empty());
        let after = self.task();
        assert_eq!(after.version, before.version);
        assert_eq!(after.fields, before.fields);
        assert_eq!(self.audit(), audit);
    }

    #[cfg(target_os = "linux")]
    fn git(&self, args: &[&str]) -> String {
        let output = wefton_testkit::git::command()
            .current_dir(&self.repo)
            .args([
                "-c",
                "user.name=fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "fixture git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().into()
    }

    #[cfg(target_os = "linux")]
    fn committed(&self) -> String {
        self.git(&["init", "-b", BRANCH]);
        std::fs::write(self.repo.join("tracked"), "before\n").unwrap();
        std::fs::write(self.repo.join(".gitignore"), "ignored\n").unwrap();
        self.git(&["add", "--all"]);
        self.git(&["commit", "-m", "fixture"]);
        self.git(&["rev-parse", "HEAD"])
    }
}

#[test]
fn authorization_first() {
    let fixture = Fixture::new("worker");
    for actor in ["agent:unauthorized", "human:not-the-assignee"] {
        let before = fixture.task();
        let audit = fixture.audit();
        let mut out = Vec::new();
        let error = fixture
            .report(actor, &format!("done tip={}", "a".repeat(40)), &mut out)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert!(!error.message.contains("worktree"));
        assert!(out.is_empty());
        assert_eq!(fixture.task().version, before.version);
        assert_eq!(fixture.audit(), audit);
    }
}

#[test]
fn partial_blocker_is_not_review_ready() {
    let fixture = Fixture::new("worker");
    fixture
        .report(ACTOR, "PARTIAL BLOCKED: waiting for input", &mut Vec::new())
        .unwrap();
    let task = fixture.task();
    assert_eq!(task.fields["state"], text("ASSIGNED"));
    assert_eq!(task.fields["blocked"], JsonValue::Bool(true));
    for key in ["tip", "winCandidate"] {
        assert!(
            task.fields
                .get(key)
                .is_none_or(|value| *value == JsonValue::Null)
        );
    }
    #[cfg(target_os = "linux")]
    assert_eq!(
        task.fields["reportRevision"],
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1))
    );
    #[cfg(not(target_os = "linux"))]
    assert!(
        task.fields
            .get("reportRevision")
            .is_none_or(|value| *value == JsonValue::Null)
    );
}

#[test]
fn read_report_is_unchanged() {
    let fixture = Fixture::new("researcher");
    let mut out = Vec::new();
    fixture
        .report(ACTOR, "done without a Git commit", &mut out)
        .unwrap();
    let task = fixture.task();
    assert_eq!(task.fields["state"], text("REPORTED"));
    assert_eq!(task.fields["tip"], JsonValue::Null);
    let output: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert!(output.get("winCandidate").is_none());
}

#[cfg(target_os = "linux")]
#[test]
fn dirty_tracked_is_refused_and_untracked_only_files() {
    for tracked in [true, false] {
        let fixture = Fixture::new("worker");
        let tip = fixture.committed();
        std::fs::write(
            fixture
                .repo
                .join(if tracked { "tracked" } else { "untracked" }),
            "dirty",
        )
        .unwrap();
        let summary = format!("done tip={tip}");
        if tracked {
            fixture.refused(ACTOR, &summary, "worktree_dirty");
            continue;
        }
        // The commit is what is judged; the file that was never added is named.
        let mut out = Vec::new();
        fixture.report(ACTOR, &summary, &mut out).unwrap();
        let task = fixture.task();
        assert_eq!(task.fields.get("state"), Some(&text("REPORTED")));
        assert!(
            format!("{:?}", task.fields).contains("not committed: untracked"),
            "{:?}",
            task.fields
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn ignored_only() {
    let fixture = Fixture::new("worker");
    let tip = fixture.committed();
    std::fs::write(fixture.repo.join("ignored"), "not included").unwrap();
    fixture
        .report(ACTOR, &format!("done tip={tip}"), &mut Vec::new())
        .unwrap();
    assert_eq!(fixture.task().fields["tip"], text(&tip));
}

#[cfg(target_os = "linux")]
#[test]
fn git_failure_or_detached() {
    let fixture = Fixture::new("worker");
    fixture.refused(
        ACTOR,
        &format!("done tip={}", "a".repeat(40)),
        "worktree_unconfirmed",
    );
    let tip = fixture.committed();
    fixture.git(&["checkout", "--detach", &tip]);
    fixture.refused(
        ACTOR,
        &format!("done tip={tip}"),
        "worktree_branch_mismatch",
    );
    fixture.git(&["checkout", "-b", "wrong-branch"]);
    fixture.refused(
        ACTOR,
        &format!("done tip={tip}"),
        "worktree_branch_mismatch",
    );
}

#[cfg(target_os = "linux")]
#[test]
fn clean_revision() {
    let fixture = Fixture::new("worker");
    let tip = fixture.committed();
    let mut out = Vec::new();
    fixture
        .report(
            ACTOR,
            &format!(
                "summary\nTASK_REPORT {TASK}: done tip={}\n  CHECK fixture: exit 0",
                tip.to_uppercase()
            ),
            &mut out,
        )
        .unwrap();
    let output: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(output["tip"], tip);
    assert_eq!(output["reportRevision"], 1);
    assert!(output.get("winCandidate").is_none());
    assert_eq!(fixture.task().fields["tip"], text(&tip));
    // The same report again is welcome: it finishes what is missing
    // (the audit) and moves nothing, not even the revision.
    let mut out = Vec::new();
    fixture
        .report(ACTOR, &format!("done tip={tip}"), &mut out)
        .unwrap();
    let output: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(output["reportRevision"], 1);
    assert_eq!(fixture.task().fields["tip"], text(&tip));
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), tip);
}

/// The host reads the commit: a missing, wrong, or older `tip=` claim is
/// noted in the stored summary, never refused. The filed tip is the seat
/// HEAD — the same commit the review pins (the review candidate is built
/// from the task row, never from the claim).
#[cfg(target_os = "linux")]
#[test]
fn a_wrong_or_missing_tip_is_noted_and_head_counts() {
    // Missing claim.
    let fixture = Fixture::new("worker");
    let tip = fixture.committed();
    let mut out = Vec::new();
    fixture.report(ACTOR, "done", &mut out).unwrap();
    let output: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(output["tip"], tip);
    assert_eq!(fixture.task().fields["tip"], text(&tip));
    let summary = fixture.task().fields["summary"].clone();
    let shown = format!("{summary:?}");
    assert!(
        shown.contains("tip read by wefton") && shown.contains(&format!("tip={tip}")),
        "a missing claim is noted with the filed HEAD: {shown}"
    );
    // Wrong claim: one hex digit off.
    let fixture = Fixture::new("worker");
    let tip = fixture.committed();
    let mut wrong = tip.clone();
    let last = wrong.pop().unwrap();
    wrong.push(if last == '0' { '1' } else { '0' });
    let mut out = Vec::new();
    fixture
        .report(ACTOR, &format!("done tip={wrong}"), &mut out)
        .unwrap();
    let output: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(output["tip"], tip);
    assert_eq!(fixture.task().fields["tip"], text(&tip));
    let summary = fixture.task().fields["summary"].clone();
    let shown = format!("{summary:?}");
    assert!(
        shown.contains(&format!("tip={wrong}")) && shown.contains(&format!("tip={tip}")),
        "a wrong claim is noted and HEAD counts: {shown}"
    );
    // Older real commit of the branch: HEAD counts, and the notice says so.
    let fixture = Fixture::new("worker");
    fixture.committed();
    fixture.git(&["commit", "--allow-empty", "-m", "second"]);
    let head = fixture.git(&["rev-parse", "HEAD"]);
    let older = fixture.git(&["rev-parse", "HEAD~1"]);
    assert_ne!(head, older);
    let mut out = Vec::new();
    fixture
        .report(ACTOR, &format!("done tip={older}"), &mut out)
        .unwrap();
    let output: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(output["tip"], head);
    assert_eq!(fixture.task().fields["tip"], text(&head));
    let summary = fixture.task().fields["summary"].clone();
    let shown = format!("{summary:?}");
    assert!(
        shown.contains(&format!("tip={older}"))
            && shown.contains("filed tip")
            && shown.contains(&format!("tip={head}")),
        "an older claim is noted and HEAD counts: {shown}"
    );
}

#[cfg(windows)]
#[test]
fn no_collector_cannot_be_replaced_by_a_claim() {
    let fixture = Fixture::new("worker");
    let tip = "a".repeat(40);
    fixture.refused(
        ACTOR,
        &format!("done tip={tip} winCandidate=forged"),
        "win_candidate_unconfirmed",
    );
}

#[cfg(windows)]
#[test]
fn configured_shell_checks_refuse_before_report() {
    let fixture = Fixture::new("worker");
    fixture
        .project
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert(
                "meta".into(),
                JsonValue::Object(
                    [("checks".into(), JsonValue::Array(vec![text("compile")]))].into(),
                ),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    fixture.refused(
        ACTOR,
        &format!("done tip={}", "a".repeat(40)),
        "runner_checks_platform_unsupported",
    );
}

#[cfg(windows)]
#[test]
fn close_no_merge() {
    let fixture = Fixture::new("worker");
    fixture
        .project
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("state".into(), text("REPORTED"));
            row.fields.insert("tip".into(), text(&"a".repeat(40)));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let before = fixture.task();
    let audit = fixture.audit();
    let mut out = Vec::new();
    let error = fixture
        .invoke(&["task", "close", TASK, "--actor", "human:owner"], &mut out)
        .unwrap_err();
    assert_eq!(error.details["reason"], text("win_candidate_unconfirmed"));
    assert_eq!(fixture.task().fields, before.fields);
    assert_eq!(fixture.audit(), audit);
    assert!(!fixture.repo.join(".git").exists());
    assert!(out.is_empty());
}

#[cfg(windows)]
#[path = "winlift_report_native.rs"]
mod native;

#[cfg(any(target_os = "linux", windows))]
#[test]
fn worker_task_show_keeps_runtime_labels_mod_fields_and_blocks_legacy_replies() {
    let f = Fixture::new("worker");
    let put = |table, id, pairs: &[(&str, &str)]| {
        let fields: Vec<_> = pairs.iter().map(|(k, v)| (*k, text(v))).collect();
        insert(&f.project, table, id, &fields);
    };
    let mode = wefton_mods::core::builtin_selection().to_json();
    let _ = f.project.update("tasks", TASK, None, &mut |row| {
        row.fields.insert("mod".into(), mode.clone());
        Ok(Some(row.clone()))
    });
    put(
        "agent-admissions",
        WORKER,
        &[
            ("runtime_tier", "community"),
            ("runtime_admission", "community"),
            ("warning_en", "Community runtime (unverified)"),
            ("warning_zh_tw", "社群執行環境（未驗證）"),
        ],
    );
    put("messages", "msg-1", &[("task_id", TASK), ("to", WORKER)]);
    put(
        "settled-replies",
        "reply-1",
        &[
            ("project_id", PROJECT),
            ("agent_id", WORKER),
            ("turn_id", "turn-1"),
            ("message_id", "msg-1"),
            ("reply", "leader-only"),
            ("settled_at", TIME),
        ],
    );
    let other = "task_00000000000000000000000000000099";
    put("tasks", other, &[("projectId", PROJECT), ("assignee", "x")]);
    let ctx = GlobalContext {
        data_dir: f.state.clone(),
        data_source: "worker-cli".into(),
        actor: Some(ACTOR.into()),
        project: Some(PROJECT.into()),
        json_output: true,
        platform: std::env::consts::OS.into(),
    };
    let mut out = Vec::new();
    let args = |id: &str| ["task".into(), "show".into(), id.into()];
    let permit =
        wefton::channel_permission::permit("worker", "task show", WORKER, &args(TASK)).unwrap();
    dispatch_worker(&args(TASK), &ctx, WORKER, &mut out, &permit).unwrap();
    let shown: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(shown["id"], TASK);
    assert_eq!(shown["runtime_tier"], "community");
    assert_eq!(shown["runtime_admission"], "community");
    assert_eq!(shown["warning_en"], "Community runtime (unverified)");
    assert_eq!(shown["warning_zh_tw"], "社群執行環境（未驗證）");
    assert!(shown["briefSha256"].is_string() && shown["briefOrigin"] == "legacy");
    assert!(shown["modDigestShort"].is_string() && shown["modEffective"].is_object());
    assert!(shown.get("workerTurnReplies").is_none());
    let mut denied = Vec::new();
    let err = dispatch_worker(&args(other), &ctx, WORKER, &mut denied, &permit).unwrap_err();
    assert_eq!(err.details["reason"], text("worker_task_refused"));
    assert!(denied.is_empty());
}

/// Words that are no completed report file nothing, whatever the seat holds.
#[cfg(target_os = "linux")]
#[test]
fn only_a_completed_report_files_the_seat_commit() {
    // A foreign id that is not a one-character typo of TASK. The importer
    // admits a single typo when the seat holds exactly one open task.
    let other = "task_00000000000000000000000000000099";
    let mut filed = Vec::new();
    for summary in [
        "BLOCKER: I need the interface decision".to_string(),
        "still working on it".to_string(),
        format!("TASK_REPORT {TASK}: BLOCKED waiting"),
        format!("half\nTASK_REPORT {other}: PARTIAL halfway"),
    ] {
        let fixture = Fixture::new("worker");
        fixture.committed();
        let before = fixture.task();
        let result = fixture.report(ACTOR, &summary, &mut Vec::new());
        if result.is_ok() || fixture.task().fields != before.fields {
            filed.push((summary, fixture.task().fields["state"].clone()));
        }
    }
    assert!(filed.is_empty(), "filed as finished: {filed:?}");
}

/// A seat still at the commit it was given holds no work of its own.
#[cfg(target_os = "linux")]
#[test]
fn a_seat_without_a_commit_of_its_own_is_not_filed() {
    let mut filed = Vec::new();
    for summary in ["done".to_string(), format!("done tip={}", "a".repeat(40))] {
        let fixture = Fixture::new("worker");
        let base = fixture.committed();
        fixture
            .project
            .update("agents", WORKER, None, &mut |row| {
                row.fields.insert("base".into(), text(&base));
                Ok(None)
            })
            .unwrap();
        if fixture.report(ACTOR, &summary, &mut Vec::new()).is_ok() {
            filed.push((summary, fixture.task().fields["tip"].clone()));
        }
    }
    assert!(
        filed.is_empty(),
        "the given commit filed as finished: {filed:?}"
    );
}
