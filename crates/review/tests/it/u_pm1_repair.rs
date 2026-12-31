use crate::r13b_agents as agents;
#[path = "review_copy_fakes.rs"]
mod review_copy_fakes;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use review_copy_fakes::extra::attach;
use review_copy_fakes::*;
use sha2::{Digest, Sha256};
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_review::review_copy::ReviewCopy;
use wefton_review::review_record::{
    PatchRefusal, PatchReturnOutcome, PatchSkip, RecordOutcome, RecordRequest, ReviewRecorder,
    record_review, returned_patch, review_recorder,
};
use wefton_review_rules::review_directives::{CheckLine, Verdict};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort, StoredRecord};
struct NoGit;
impl wefton_execution_ports::process::GitRunPort for NoGit {
    fn run_git(
        &self,
        _cwd: &std::path::Path,
        _args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        _input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<wefton_execution_ports::process::GitRunOutput, WeftonError> {
        Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "unused git runner".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
}

const PROJECT: &str = "test-project";
const TASK: &str = "task_1";
const REVIEW_ID: &str = "task_1:rev:1";

fn s(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn n(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn obj(pairs: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn reason_of(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        _ => String::new(),
    }
}

fn open_copy_path(dir: &Path, name: &str) {
    let mut current = dir.join(name);
    loop {
        if let Ok(meta) = std::fs::symlink_metadata(&current)
            && !meta.file_type().is_symlink()
        {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mut permissions = meta.permissions();
                permissions.set_mode(permissions.mode() | 0o200);
                let _ = std::fs::set_permissions(&current, permissions);
            }
            #[cfg(not(unix))]
            {
                let mut permissions = meta.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                let _ = std::fs::set_permissions(&current, permissions);
            }
        }
        if current == *dir {
            break;
        }
        let Some(parent) = current.parent() else {
            break;
        };
        if !parent.starts_with(dir) {
            break;
        }
        current = parent.to_path_buf();
    }
}

fn artifact() -> JsonValue {
    obj(vec![
        ("format", n(2)),
        ("head", s("h1")),
        ("diffSha256", s("d1")),
    ])
}

fn lines(range: std::ops::RangeInclusive<u32>) -> String {
    range.map(|line| format!("line {line}\n")).collect()
}

struct Fixture {
    _base: FreshDir,
    state: Arc<FakeState>,
    data: PathBuf,
    work: PathBuf,
    copy: ReviewCopy,
}

impl Fixture {
    fn new(files: &[(&str, &str)]) -> Self {
        Self::with_reviewer(files, "rev")
    }

    fn with_reviewer(files: &[(&str, &str)], assigned: &str) -> Self {
        let state = make_state();
        seed_task(&state, assigned);
        seed_request(&state);
        let (base, data, work) = setup_tree(files);
        let copy = create_ok(&state, &data, &work, "tmp_copy", "rev", 1);
        attach(&state, "tmp_copy", &copy);
        let attached = task_record(&state, "tmp_copy")
            .fields
            .get("reviewCopy")
            .cloned()
            .expect("attached copy");
        state
            .store
            .update("tasks", TASK, None, &mut |current| {
                current
                    .fields
                    .insert("reviewCopy".to_string(), attached.clone());
                Ok(Some(current.clone()))
            })
            .expect("attach copy to the task");
        Self {
            _base: base,
            state,
            data,
            work,
            copy,
        }
    }

    fn copy_file(&self, name: &str) -> PathBuf {
        self.copy.dir.join(name)
    }

    fn edit(&self, name: &str, content: &[u8]) {
        open_copy_path(&self.copy.dir, name);
        std::fs::write(self.copy_file(name), content).expect("edit the copy");
    }

    fn recorder(&self) -> ReviewRecorder {
        let ports: Arc<dyn StatePorts> = self.state.clone();
        review_recorder(ports, fake_agents(), Arc::new(copies_of(&self.state)))
            .with_clock(Arc::new(FakeClock))
    }

    fn record(&self, verdict: Verdict, read_only: bool) -> Result<RecordOutcome, WeftonError> {
        record_review(&self.recorder(), &request(verdict, read_only))
    }

    fn task(&self) -> StoredRecord {
        task_record(&self.state, TASK)
    }

    fn reviews(&self) -> Vec<JsonValue> {
        match self.task().fields.get("reviews") {
            Some(JsonValue::Array(items)) => items.clone(),
            other => panic!("reviews is {other:?}"),
        }
    }

    fn review(&self) -> BTreeMap<String, JsonValue> {
        match self.reviews().first() {
            Some(JsonValue::Object(map)) => map.clone(),
            other => panic!("first review is {other:?}"),
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(base) = self.data.parent() {
            rm(base);
        }
    }
}

fn task_record(state: &Arc<FakeState>, id: &str) -> StoredRecord {
    state
        .store
        .get("tasks", id)
        .expect("read")
        .expect("task exists")
}

fn seed_task(state: &Arc<FakeState>, assigned: &str) {
    let fields: BTreeMap<String, JsonValue> = [
        ("projectId", s(PROJECT)),
        ("creator", s("lead")),
        ("assignee", s("worker")),
        ("state", s("REPORTED")),
        ("reportRevision", n(1)),
        ("reviewerAgentId", s(assigned)),
        ("reworkRound", n(0)),
        ("reviews", JsonValue::Array(Vec::new())),
        ("mod", wefton_mods::core::builtin_selection().to_json()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    state
        .store
        .insert(
            "tasks",
            &InsertRecord {
                id: TASK.to_string(),
                fields,
            },
        )
        .expect("seed task");
}

fn seed_request(state: &Arc<FakeState>) {
    let body = obj(vec![
        ("kind", s("review_request")),
        ("taskId", s(TASK)),
        ("reportRevision", n(1)),
        ("model", s("model-x")),
        ("artifact", artifact()),
    ]);
    let fields: BTreeMap<String, JsonValue> = [
        ("project_id", s(PROJECT)),
        ("to", s("rev")),
        ("from", s("lead")),
        ("type", s("QUESTION")),
        ("body", body),
        ("seq", n(1)),
        ("delivery_state", s("DELIVERED")),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    state
        .store
        .insert(
            "messages",
            &InsertRecord {
                id: "msg_req1".to_string(),
                fields,
            },
        )
        .expect("seed request");
}

fn fake_agents() -> Arc<agents::FakeAgents> {
    let mut map = BTreeMap::new();
    map.insert(
        "rev".to_string(),
        obj(vec![
            ("name", s("Reviewer")),
            ("model", s("model-x")),
            ("runtimePluginId", s("openai.codex")),
        ]),
    );
    map.insert(
        "worker".to_string(),
        obj(vec![
            ("name", s("Worker")),
            ("runtimePluginId", s("anthropic.cli")),
        ]),
    );
    Arc::new(agents::FakeAgents {
        agents: map,
        leader: Some("lead".to_string()),
        members: BTreeMap::new(),
    })
}

fn request(verdict: Verdict, read_only: bool) -> RecordRequest {
    RecordRequest {
        task_id: TASK.to_string(),
        actor: "agent:rev".to_string(),
        reviewer_agent_id: "rev".to_string(),
        verdict,
        summary: Some("reviewed".to_string()),
        artifact: Some(artifact()),
        request_message_id: None,
        checks: Some(vec![CheckLine {
            name: "unit".to_string(),
            exit_code: 0,
        }]),
        findings: Vec::new(),
        read_only_review: Some(read_only),
    }
}

fn object(value: Option<&JsonValue>) -> BTreeMap<String, JsonValue> {
    match value {
        Some(JsonValue::Object(map)) => map.clone(),
        other => panic!("expected an object, got {other:?}"),
    }
}

fn text_of(map: &BTreeMap<String, JsonValue>, key: &str) -> String {
    match map.get(key) {
        Some(JsonValue::String(value)) => value.clone(),
        other => panic!("{key} is {other:?}"),
    }
}

fn file_entry(repair: &BTreeMap<String, JsonValue>, path: &str) -> BTreeMap<String, JsonValue> {
    let Some(JsonValue::Array(files)) = repair.get("files") else {
        panic!("repair.files missing");
    };
    files
        .iter()
        .map(|file| object(Some(file)))
        .find(|file| text_of(file, "path") == path)
        .unwrap_or_else(|| panic!("no repair entry for {path}"))
}

fn assert_refused(fixture: &Fixture, outcome: &RecordOutcome, refusal: PatchRefusal, text: &str) {
    assert_eq!(outcome.patch_return, PatchReturnOutcome::Refused(refusal));
    let review = fixture.review();
    assert_eq!(review.get("repairRefused"), Some(&s(text)));
    assert_eq!(review.get("outcome"), Some(&s("pass_repair_refused")));
    assert!(
        !review.contains_key("repair"),
        "a refused repair is not stored"
    );
    assert!(
        !object(review.get("artifact")).contains_key("repairDiffSha256"),
        "a refused repair never binds the artifact"
    );
    assert!(!fixture.copy.root_dir.exists(), "copy removed");
}

fn a1_fixture() -> (Fixture, String) {
    let fixture = Fixture::new(&[("a.txt", &lines(1..=10)), ("b.txt", "keep\n")]);
    let edited = lines(1..=10)
        .replace("line 4\n", "LINE 4\n")
        .replace("line 5\n", "LINE 5\n")
        .replace("line 6\n", "LINE 6\n");
    fixture.edit("a.txt", edited.as_bytes());
    (fixture, edited)
}

#[test]
fn repair_without_task_mod_keeps_copy_and_can_retry() {
    let (fixture, edited) = a1_fixture();
    fixture
        .state
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.remove("mod");
            Ok(Some(row.clone()))
        })
        .unwrap();
    let error = fixture
        .record(Verdict::Pass, false)
        .expect_err("missing mod must stop the review");
    assert_eq!(reason_of(&error), "task_mod_invalid");
    assert!(fixture.reviews().is_empty(), "no verdict may be recorded");
    assert_eq!(
        std::fs::read(fixture.copy_file("a.txt")).unwrap(),
        edited.as_bytes()
    );
    fixture
        .state
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert(
                "mod".into(),
                wefton_mods::core::builtin_selection().to_json(),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    let outcome = fixture
        .record(Verdict::Pass, false)
        .expect("retry after restoring the mod");
    assert!(matches!(
        outcome.patch_return,
        PatchReturnOutcome::Returned { .. }
    ));
    assert!(fixture.review().contains_key("repair"));
}

#[test]
fn a1_pass_with_three_modified_lines_is_stored_and_bound() {
    let (fixture, edited) = a1_fixture();
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    let review = fixture.review();
    assert_eq!(review.get("outcome"), Some(&s("pass_with_repair")));
    assert_eq!(review.get("verdict"), Some(&s("PASS")));
    let repair = object(review.get("repair"));
    assert_eq!(repair.get("changedLines"), Some(&n(6)));
    assert_eq!(repair.get("filesChanged"), Some(&n(1)));
    let diff = text_of(&repair, "diff");
    let diff_sha = text_of(&repair, "diffSha256");
    assert_eq!(diff_sha, sha(diff.as_bytes()));
    assert!(diff.starts_with("--- a/a.txt\n+++ b/a.txt\n@@ -1,9 +1,9 @@\n"));
    assert!(diff.contains("-line 4\n-line 5\n-line 6\n+LINE 4\n+LINE 5\n+LINE 6\n"));
    let file = file_entry(&repair, "a.txt");
    let submitted = std::fs::read(fixture.work.join("a.txt")).expect("worktree file");
    assert_eq!(text_of(&file, "beforeSha256"), sha(&submitted));
    assert_eq!(text_of(&file, "afterSha256"), sha(edited.as_bytes()));
    assert_eq!(file.get("changedLines"), Some(&n(6)));
    assert_eq!(
        object(review.get("artifact")).get("repairDiffSha256"),
        Some(&s(&diff_sha))
    );
    assert_eq!(
        outcome.patch_return,
        PatchReturnOutcome::Returned {
            artifact_ref: REVIEW_ID.to_string(),
            diff_sha256: diff_sha,
        }
    );
    assert!(!fixture.copy.root_dir.exists(), "copy removed after export");
    assert_eq!(
        fixture.task().fields.get("reviewCopy"),
        Some(&JsonValue::Null)
    );
}

#[test]
fn a2_untouched_copy_is_a_plain_pass() {
    let fixture = Fixture::new(&[("a.txt", "one\n")]);
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    let review = fixture.review();
    assert_eq!(review.get("outcome"), Some(&s("pass")));
    assert!(!review.contains_key("repair"));
    assert!(!review.contains_key("repairRefused"));
    assert_eq!(
        outcome.patch_return,
        PatchReturnOutcome::NoDiff(PatchSkip::Pass)
    );
    assert!(!fixture.copy.root_dir.exists());
}

fn a3_fixture(inserted: u32) -> Fixture {
    let fixture = Fixture::new(&[("a.txt", &lines(1..=30)), ("b.txt", &lines(1..=10))]);
    let a: String = (1..=30)
        .map(|line| {
            if (5..=24).contains(&line) {
                format!("changed {line}\n")
            } else {
                format!("line {line}\n")
            }
        })
        .collect();
    fixture.edit("a.txt", a.as_bytes());
    let mut b = lines(1..=5);
    b.push_str(
        &(1..=inserted)
            .map(|k| format!("new {k}\n"))
            .collect::<String>(),
    );
    b.push_str(&lines(6..=10));
    fixture.edit("b.txt", b.as_bytes());
    fixture
}

#[test]
fn a3_boundary_sixty_lines_accepted() {
    let fixture = a3_fixture(20);
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    let review = fixture.review();
    assert_eq!(review.get("outcome"), Some(&s("pass_with_repair")));
    let repair = object(review.get("repair"));
    assert_eq!(repair.get("changedLines"), Some(&n(60)));
    assert_eq!(repair.get("filesChanged"), Some(&n(2)));
    assert_eq!(
        file_entry(&repair, "a.txt").get("changedLines"),
        Some(&n(40))
    );
    assert_eq!(
        file_entry(&repair, "b.txt").get("changedLines"),
        Some(&n(20))
    );
    assert!(matches!(
        outcome.patch_return,
        PatchReturnOutcome::Returned { .. }
    ));
}

#[test]
fn a3_boundary_sixty_one_lines_refused() {
    let fixture = a3_fixture(21);
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert_refused(&fixture, &outcome, PatchRefusal::Lines, "lines");
}

#[test]
fn a4_three_existing_files_including_test_are_accepted() {
    let fixture = Fixture::new(&[
        ("a.txt", "a\n"),
        ("b.txt", "b\n"),
        ("unit_tests.rs", "old\n"),
    ]);
    fixture.edit("a.txt", b"edited\n");
    fixture.edit("b.txt", b"edited\n");
    fixture.edit("unit_tests.rs", "new\n".repeat(100).as_bytes());
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert!(matches!(
        outcome.patch_return,
        PatchReturnOutcome::Returned { .. }
    ));
    let repair = object(fixture.review().get("repair"));
    assert_eq!(repair.get("changedLines"), Some(&n(4)));
    assert_eq!(repair.get("filesChanged"), Some(&n(3)));
    assert_eq!(
        file_entry(&repair, "unit_tests.rs").get("changedLines"),
        Some(&n(101))
    );
}

#[test]
fn a4_four_changed_files_refused_even_with_tests() {
    let fixture = Fixture::new(&[
        ("a.txt", "a\n"),
        ("b.txt", "b\n"),
        ("c.txt", "c\n"),
        ("unit_tests.rs", "test\n"),
    ]);
    for name in ["a.txt", "b.txt", "c.txt", "unit_tests.rs"] {
        fixture.edit(name, b"edited\n");
    }
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert_refused(&fixture, &outcome, PatchRefusal::Files, "files");
}

/// What the reviewer adds (a build, a test) stays in the throw-away copy
/// and changes nothing about the verdict.
#[test]
fn a6_added_files_are_not_part_of_a_repair() {
    let fixture = Fixture::new(&[("a.txt", "a\n")]);
    fixture.edit("added.txt", b"new\n");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert!(
        matches!(outcome.patch_return, PatchReturnOutcome::NoDiff(_)),
        "{:?}",
        outcome.patch_return
    );
}

#[test]
fn a6_deleted_file_refused() {
    let fixture = Fixture::new(&[("a.txt", "a\n"), ("b.txt", "b\n")]);
    open_copy_path(&fixture.copy.dir, "b.txt");
    std::fs::remove_file(fixture.copy_file("b.txt")).expect("delete in copy");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert_refused(
        &fixture,
        &outcome,
        PatchRefusal::DeletedFile,
        "deleted_file",
    );
}

#[test]
fn a6_nul_byte_refused_as_binary() {
    let fixture = Fixture::new(&[("a.txt", "a\nb\n")]);
    fixture.edit("a.txt", b"a\n\0b\n");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert_refused(&fixture, &outcome, PatchRefusal::Binary, "binary");
}

#[cfg(unix)]
#[test]
fn a6_symlink_refused() {
    let fixture = Fixture::new(&[("a.txt", "a\n")]);
    open_copy_path(&fixture.copy.dir, "a.txt");
    std::fs::remove_file(fixture.copy_file("a.txt")).expect("remove in copy");
    review_copy_fakes::plant_link(Path::new("other"), &fixture.copy_file("a.txt"), false)
        .expect("plant link");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert_refused(&fixture, &outcome, PatchRefusal::Link, "link");
}

#[test]
fn a7_repair_uses_the_committed_blob_when_the_worker_edits_after_copy() {
    let fixture = Fixture::new(&[("a.txt", "one\ntwo\n")]);
    let work_file = fixture.work.join("a.txt");
    let worker_edit = "one\nworker edit\n";
    std::fs::write(&work_file, worker_edit).expect("worker edit");
    fixture.edit("a.txt", b"one\nreviewer fix\n");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert!(matches!(
        outcome.patch_return,
        PatchReturnOutcome::Returned { .. }
    ));
    let repair = object(fixture.review().get("repair"));
    let diff = text_of(&repair, "diff");
    assert!(diff.contains("-two\n+reviewer fix\n"), "{diff}");
    assert_eq!(std::fs::read_to_string(work_file).unwrap(), worker_edit);
}

#[test]
fn a8_fail_with_two_line_repair_stores_it_and_routes_rework() {
    let fixture = Fixture::new(&[("a.txt", &lines(1..=6))]);
    let edited = lines(1..=6)
        .replace("line 2\n", "fixed 2\n")
        .replace("line 3\n", "fixed 3\n");
    fixture.edit("a.txt", edited.as_bytes());
    let outcome = fixture.record(Verdict::Fail, false).expect("record fail");
    let review = fixture.review();
    assert_eq!(review.get("outcome"), Some(&s("fail")));
    assert_eq!(review.get("verdict"), Some(&s("FAIL")));
    let repair = object(review.get("repair"));
    assert_eq!(repair.get("changedLines"), Some(&n(4)));
    let diff_sha = text_of(&repair, "diffSha256");
    assert_eq!(
        outcome.patch_return,
        PatchReturnOutcome::Returned {
            artifact_ref: REVIEW_ID.to_string(),
            diff_sha256: diff_sha,
        }
    );
    let task = fixture.task();
    assert_eq!(task.fields.get("state"), Some(&s("IN_PROGRESS")));
    assert_eq!(task.fields.get("reworkRound"), Some(&n(1)));
    assert_eq!(task.fields.get("lastReworkFindings"), Some(&s("reviewed")));
    let rework = fixture
        .state
        .store
        .list(
            "messages",
            &|m| matches!(m.fields.get("to"), Some(JsonValue::String(t)) if t == "worker"),
        )
        .expect("list");
    assert_eq!(rework.len(), 1, "one rework request");
    assert!(!fixture.copy.root_dir.exists());
}

#[test]
fn a9_task_report_changes_are_ignored() {
    let fixture = Fixture::new(&[("a.txt", "a\n"), ("TASK_REPORT.md", "report\n")]);
    fixture.edit("TASK_REPORT.md", b"reviewer notes\n");
    fixture.edit("TASK_REPORT", b"new report\n");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    let review = fixture.review();
    assert_eq!(review.get("outcome"), Some(&s("pass")));
    assert!(!review.contains_key("repair"));
    assert!(!review.contains_key("repairRefused"));
    assert_eq!(
        outcome.patch_return,
        PatchReturnOutcome::NoDiff(PatchSkip::Pass)
    );
}

#[test]
fn a10_replay_returns_the_stored_repair() {
    let (fixture, _) = a1_fixture();
    let first = fixture.record(Verdict::Pass, false).expect("record");
    let stored = fixture.review();
    let replay = fixture
        .record(Verdict::Pass, false)
        .expect("identical replay");
    assert_eq!(fixture.reviews().len(), 1, "one stored review");
    assert_eq!(fixture.review(), stored, "the stored review is unchanged");
    assert_eq!(replay.patch_return, first.patch_return);
    assert!(matches!(
        replay.patch_return,
        PatchReturnOutcome::Returned { .. }
    ));
}

#[test]
fn a11_coordinator_returns_the_diff_and_refuses_unknown_ids() {
    let (fixture, _) = a1_fixture();
    fixture.record(Verdict::Pass, false).expect("record");
    let repair = object(fixture.review().get("repair"));
    let graph = wefton_feature_ports::compose::service_graph(1).expect("graph");
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let coordinator = wefton_review::review_assign::review_coordinator(
        fixture.state.clone(),
        fake_agents(),
        handles.clone(),
        Arc::new(copies_of(&fixture.state)),
        handles.clone(),
        handles,
        Arc::new(FakeClock),
        Arc::new(NoGit),
        Arc::new(AllSignedIn),
    );
    let patch = returned_patch(&coordinator, TASK, "human:lead", REVIEW_ID).expect("stored patch");
    assert_eq!(patch.diff_bytes, text_of(&repair, "diff").into_bytes());
    assert_eq!(patch.diff_sha256, text_of(&repair, "diffSha256"));
    assert_eq!(patch.review_id, REVIEW_ID);
    assert_eq!(patch.task_id, TASK);
    assert_eq!(patch.author_agent_id, "worker");
    assert_eq!(patch.changes.len(), 1);
    assert_eq!(patch.changes[0].path, "a.txt");
    assert_eq!(patch.changes[0].hunk_header, "@@ -1,9 +1,9 @@");
    let service_output = wefton_feature_ports::review::ReviewService::returned_patch(
        &coordinator,
        TASK,
        "human:lead",
        REVIEW_ID,
    )
    .expect("service patch");
    let service = object(Some(&service_output));
    assert_eq!(text_of(&service, "diff"), text_of(&repair, "diff"));
    assert_eq!(
        text_of(&service, "diffSha256"),
        text_of(&repair, "diffSha256")
    );
    let error =
        returned_patch(&coordinator, TASK, "human:lead", "task_1:rev:9").expect_err("unknown id");
    assert_eq!(reason_of(&error), "patch_unknown");

    fixture
        .state
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("state".into(), s("IN_PROGRESS"));
            let Some(JsonValue::Array(reviews)) = row.fields.get_mut("reviews") else {
                panic!("reviews")
            };
            let JsonValue::Object(record) = &mut reviews[0] else {
                panic!("review")
            };
            record.insert("repairNotApplied".into(), s("no worktree"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let worker_patch = || {
        wefton_review::review_record::worker_repair(
            fixture.state.as_ref(),
            PROJECT,
            "worker",
            TASK,
            REVIEW_ID,
        )
    };
    assert_eq!(worker_patch(), Some(text_of(&repair, "diff")));
    std::fs::write(fixture.data.join("red-list.txt"), "a.txt\n").unwrap();
    assert!(worker_patch().is_none());
    assert!(returned_patch(&coordinator, TASK, "human:lead", REVIEW_ID).is_err());

    let plain = Fixture::new(&[("a.txt", "a\n")]);
    plain.record(Verdict::Pass, false).expect("record");
    let plain_handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let plain_coordinator = wefton_review::review_assign::review_coordinator(
        plain.state.clone(),
        fake_agents(),
        plain_handles.clone(),
        Arc::new(copies_of(&plain.state)),
        plain_handles.clone(),
        plain_handles,
        Arc::new(FakeClock),
        Arc::new(NoGit),
        Arc::new(AllSignedIn),
    );
    let error = returned_patch(&plain_coordinator, TASK, "human:lead", REVIEW_ID)
        .expect_err("no repair on the review");
    assert_eq!(reason_of(&error), "patch_unknown");
}

#[test]
fn a12_read_only_review_attempts_no_export() {
    let (fixture, _) = a1_fixture();
    std::fs::remove_file(fixture.copy.root_dir.join("base-manifest.json")).expect("manifest");
    let outcome = fixture.record(Verdict::Pass, true).expect("record");
    let review = fixture.review();
    assert_eq!(review.get("outcome"), Some(&s("pass")));
    assert!(!review.contains_key("repair"));
    assert!(!review.contains_key("repairRefused"));
    assert_eq!(
        outcome.patch_return,
        PatchReturnOutcome::NoDiff(PatchSkip::Pass)
    );
    assert!(!fixture.copy.root_dir.exists(), "copy still removed");
}

#[test]
fn a12_reviewer_without_the_copy_exports_nothing() {
    let fixture = Fixture::with_reviewer(&[("a.txt", "a\n")], "other");
    fixture.edit("a.txt", b"edited\n");
    let error = fixture
        .record(Verdict::Pass, false)
        .expect_err("not the assigned reviewer");
    assert_eq!(reason_of(&error), "reviewer_not_assigned");
    assert!(fixture.reviews().is_empty());
    assert!(
        fixture.copy.root_dir.exists(),
        "the owner's copy is left alone"
    );
    assert_eq!(
        std::fs::read(fixture.copy_file("a.txt")).expect("copy file"),
        b"edited\n"
    );
}

include!("pm1_repair/copy.rs");

#[path = "pm1_repair/edges.rs"]
mod edges;

/// No runtime is signed out.
struct AllSignedIn;

impl wefton_execution_ports::runtime_sign_in::RuntimeSignInPort for AllSignedIn {
    fn signed_out(&self, _: &str) -> bool {
        false
    }
}

#[test]
fn a_replay_with_other_findings_is_refused_and_the_result_shows_no_copy() {
    use wefton_review::review::ledger::{Diagnosis, Finding, FindingFault};
    let finding = |id: &str| Finding {
        id: id.into(),
        text: id.into(),
        evidence_ref: "e".into(),
        dimension: None,
        severity: "major".into(),
        root_cause_class: "x".into(),
        fault: FindingFault::Worker,
        diagnosis: Diagnosis::Reported,
        actor: "rev".into(),
        quote: "q".into(),
        location: "a.txt".into(),
        rule_id: String::new(),
        acceptance: false,
        provenance: Vec::new(),
    };
    let fixture = Fixture::new(&[("a.txt", "one\n")]);
    let mut sent = request(Verdict::Pass, false);
    sent.findings = vec![finding("f1")];
    let first = record_review(&fixture.recorder(), &sent).expect("record");
    let shown = object(Some(&first.task));
    assert!(
        matches!(shown.get("reviewCopy"), None | Some(JsonValue::Null)),
        "{:?}",
        shown.get("reviewCopy")
    );
    sent.findings = vec![finding("f2")];
    assert!(record_review(&fixture.recorder(), &sent).is_err());
}

/// A112: above the 4,096-entry inventory cap the manifest is truncated, and a
/// repair of at most three files compares the changed files with the base
/// commit through git instead of refusing as incomplete.
fn big_repo(count: usize) -> Vec<(String, String)> {
    (0..count)
        .map(|n| (format!("f{n:05}.txt"), format!("line {n}\n")))
        .collect()
}

fn big_fixture(count: usize) -> (Fixture, Vec<(String, String)>) {
    let files = big_repo(count);
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(name, content)| (name.as_str(), content.as_str()))
        .collect();
    (Fixture::new(&refs), files)
}

#[cfg(target_os = "linux")]
#[test]
fn large_review_copy_keeps_a_repair_to_a_backslash_filename() {
    let mut files = big_repo(4100);
    files.push(("back\\slash.txt".into(), "before\n".into()));
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(name, content)| (name.as_str(), content.as_str()))
        .collect();
    let fixture = Fixture::new(&refs);
    fixture.edit("back\\slash.txt", b"after\n");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert!(matches!(
        outcome.patch_return,
        PatchReturnOutcome::Returned { .. }
    ));
    let review = fixture.review();
    let repair = object(review.get("repair"));
    assert_eq!(
        text_of(&file_entry(&repair, "back\\slash.txt"), "path"),
        "back\\slash.txt"
    );
}

#[test]
fn ordinary_dot_github_file_repair_is_not_lost_above_inventory_cap() {
    let mut files = big_repo(4100);
    files.push((".github".into(), "before\n".into()));
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(name, content)| (name.as_str(), content.as_str()))
        .collect();
    let fixture = Fixture::new(&refs);
    fixture.edit(".github", b"after\n");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert!(matches!(
        outcome.patch_return,
        PatchReturnOutcome::Returned { .. }
    ));
    let review = fixture.review();
    let repair = object(review.get("repair"));
    assert_eq!(text_of(&file_entry(&repair, ".github"), "path"), ".github");
}

#[test]
fn deleted_ordinary_dot_github_file_is_refused_above_inventory_cap() {
    let mut files = big_repo(4100);
    files.push((".github".into(), "before\n".into()));
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(name, content)| (name.as_str(), content.as_str()))
        .collect();
    let fixture = Fixture::new(&refs);
    open_copy_path(&fixture.copy.dir, ".github");
    std::fs::remove_file(fixture.copy_file(".github")).expect("delete in copy");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert_refused(
        &fixture,
        &outcome,
        PatchRefusal::DeletedFile,
        "deleted_file",
    );
}

#[test]
fn copytruth_a112_two_line_repair_above_inventory_cap_returns_a_patch() {
    let (fixture, _) = big_fixture(4100);
    fixture.edit("f00042.txt", b"line 42\nadded\n");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    let review = fixture.review();
    assert_eq!(review.get("outcome"), Some(&s("pass_with_repair")));
    let repair = object(review.get("repair"));
    assert_eq!(repair.get("changedLines"), Some(&n(1)));
    assert_eq!(
        text_of(&file_entry(&repair, "f00042.txt"), "path"),
        "f00042.txt"
    );
    let diff_sha = text_of(&repair, "diffSha256");
    assert_eq!(
        outcome.patch_return,
        PatchReturnOutcome::Returned {
            artifact_ref: REVIEW_ID.to_string(),
            diff_sha256: diff_sha,
        }
    );
}

#[test]
fn copytruth_a112_same_size_edit_above_cap_returns_a_patch() {
    // Same byte count before and after: only the bytes decide, not the size.
    let (fixture, _) = big_fixture(4100);
    fixture.edit("f00042.txt", b"LINE 42\n");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    let review = fixture.review();
    assert_eq!(review.get("outcome"), Some(&s("pass_with_repair")));
    let repair = object(review.get("repair"));
    assert_eq!(
        text_of(&file_entry(&repair, "f00042.txt"), "path"),
        "f00042.txt"
    );
    assert!(
        matches!(outcome.patch_return, PatchReturnOutcome::Returned { .. }),
        "{:?}",
        outcome.patch_return
    );
}

#[test]
fn copytruth_a112_four_changed_files_above_cap_refused_as_files() {
    let (fixture, _) = big_fixture(4100);
    fixture.edit("f00001.txt", b"one\nchanged\n");
    fixture.edit("f00002.txt", b"two\nchanged\n");
    fixture.edit("f00003.txt", b"three\nchanged\n");
    fixture.edit("f00004.txt", b"four\nchanged\n");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert_refused(&fixture, &outcome, PatchRefusal::Files, "files");
}

#[test]
fn copytruth_a112_deleted_file_above_cap_refused() {
    let (fixture, _) = big_fixture(4100);
    open_copy_path(&fixture.copy.dir, "f00042.txt");
    std::fs::remove_file(fixture.copy_file("f00042.txt")).expect("delete in copy");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert_refused(
        &fixture,
        &outcome,
        PatchRefusal::DeletedFile,
        "deleted_file",
    );
}

#[test]
fn copytruth_a112_added_file_above_cap_is_ignored() {
    // What the reviewer added stays in the throw-away copy, as below the cap.
    let (fixture, _) = big_fixture(4100);
    fixture.edit("added.txt", b"new\n");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    let review = fixture.review();
    assert_eq!(review.get("outcome"), Some(&s("pass")));
    assert!(!review.contains_key("repair"));
    assert!(!review.contains_key("repairRefused"));
    assert_eq!(
        outcome.patch_return,
        PatchReturnOutcome::NoDiff(PatchSkip::Pass)
    );
}

#[test]
fn copytruth_a112_file_where_commit_has_folder_above_cap_refused() {
    let mut files = big_repo(4100);
    files.push(("sub/file.txt".to_string(), "inner\n".to_string()));
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(name, content)| (name.as_str(), content.as_str()))
        .collect();
    let fixture = Fixture::new(&refs);
    open_copy_path(&fixture.copy.dir, "sub/file.txt");
    std::fs::remove_file(fixture.copy_file("sub/file.txt")).expect("remove inner");
    std::fs::remove_dir(fixture.copy_file("sub")).expect("remove dir");
    fixture.edit("sub", b"a file now\n");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert_refused(&fixture, &outcome, PatchRefusal::NewFile, "new_file");
}

#[cfg(unix)]
fn link_fixture() -> Fixture {
    // Above the cap, with a relative link and an escaping one (the copy
    // skips the latter).
    let mut files = big_repo(4100);
    files.push(("target.txt".to_string(), "target\n".to_string()));
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(name, content)| (name.as_str(), content.as_str()))
        .collect();
    let (base, data, work) = setup_tree(&[]);
    std::fs::create_dir_all(&work).expect("work dir");
    for (name, content) in &refs {
        let path = work.join(name);
        std::fs::write(&path, content).expect("fixture file");
    }
    review_copy_fakes::plant_link(Path::new("target.txt"), &work.join("good"), false)
        .expect("plant link");
    review_copy_fakes::plant_link(Path::new("/etc/hostname"), &work.join("escape"), false)
        .expect("plant escaping link");
    let state = make_state();
    seed_task(&state, "rev");
    seed_request(&state);
    std::fs::create_dir_all(&data).expect("data dir");
    let copy = create_ok(&state, &data, &work, "tmp_copy", "rev", 1);
    assert!(
        copy.left_out
            .iter()
            .any(|entry| entry.starts_with("escape")),
        "the escaping link is left out: {:?}",
        copy.left_out
    );
    attach(&state, "tmp_copy", &copy);
    let attached = task_record(&state, "tmp_copy")
        .fields
        .get("reviewCopy")
        .cloned()
        .expect("attached copy");
    state
        .store
        .update("tasks", TASK, None, &mut |current| {
            current
                .fields
                .insert("reviewCopy".to_string(), attached.clone());
            Ok(Some(current.clone()))
        })
        .expect("attach copy to the task");
    Fixture {
        _base: base,
        state,
        data,
        work,
        copy,
    }
}

#[cfg(unix)]
#[test]
fn copytruth_a112_untouched_links_above_cap_do_not_block_a_repair() {
    let fixture = link_fixture();
    fixture.edit("f00042.txt", b"line 42\nadded\n");
    let _outcome = fixture.record(Verdict::Pass, false).expect("record");
    let review = fixture.review();
    assert_eq!(review.get("outcome"), Some(&s("pass_with_repair")));
    let repair = object(review.get("repair"));
    assert_eq!(
        text_of(&file_entry(&repair, "f00042.txt"), "path"),
        "f00042.txt"
    );
}

/// A reviewer-added file whose name holds a newline
/// shifts every later `cat-file --batch-check` answer in its 1000-chunk by
/// one, so a file where the commit holds a folder is read as "missing"
/// (stays in the copy) instead of refused as new. Above the inventory cap
/// this must refuse as `new_file`, like below the cap.
#[test]
fn break_p1_a112_newline_name_hides_a_file_where_commit_has_folder() {
    // 1 + 997 + 1 + 3200 files: the manifest is truncated, and the copy
    // walk's first 1000-chunk is exactly
    // [m.txt, "m.txt\nevil", n0000..n0996, zsub].
    let mut files: Vec<(String, String)> = vec![("m.txt".to_string(), "m\n".to_string())];
    for n in 0..997 {
        files.push((format!("n{n:04}"), format!("filler {n}\n")));
    }
    files.push(("zsub/k".to_string(), "inner\n".to_string()));
    for n in 0..3200 {
        files.push((format!("nest/f{n:05}.txt"), format!("line {n}\n")));
    }
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(name, content)| (name.as_str(), content.as_str()))
        .collect();
    let fixture = Fixture::new(&refs);
    // The reviewer adds a newline-named scratch file (stays in the copy,
    // ignored) ...
    fixture.edit("m.txt\nevil", b"reviewer scratch\n");
    // ... and replaces the folder zsub/ with a file (must refuse as new).
    open_copy_path(&fixture.copy.dir, "zsub/k");
    std::fs::remove_file(fixture.copy_file("zsub/k")).expect("remove inner");
    std::fs::remove_dir(fixture.copy_file("zsub")).expect("remove dir");
    fixture.edit("zsub", b"a file now\n");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert_refused(&fixture, &outcome, PatchRefusal::NewFile, "new_file");
}

#[cfg(unix)]
#[test]
fn copytruth_a112_changed_link_above_cap_refused_as_link() {
    let fixture = link_fixture();
    open_copy_path(&fixture.copy.dir, "good");
    std::fs::remove_file(fixture.copy_file("good")).expect("remove link");
    review_copy_fakes::plant_link(Path::new("f00001.txt"), &fixture.copy_file("good"), false)
        .expect("retarget link");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert_refused(&fixture, &outcome, PatchRefusal::Link, "link");
}
