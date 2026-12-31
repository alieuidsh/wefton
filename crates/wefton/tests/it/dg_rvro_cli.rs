#![cfg(target_os = "linux")]

use crate::harness::review_loop::*;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

const PROJECT: &str = "project_00000000000000000000000000000041";
const TASK: &str = "task_00000000000000000000000000000042";
const AUTHOR: &str = "agent_00000000000000000000000000000043";
const REVIEWER: &str = "agent_00000000000000000000000000000044";
const LEADER: &str = "agent_00000000000000000000000000000045";
const SOURCE: &str = "work.txt";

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

fn git(worktree: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(worktree)
        .args(args)
        .status()
        .expect("git spawn");
    assert!(status.success(), "git {args:?} failed");
}

fn git_commit(worktree: &Path, message: &str, files: &[(&str, &str)]) {
    for (name, content) in files {
        let path = worktree.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("fixture parent dir");
        }
        std::fs::write(&path, content).expect("fixture file");
    }
    git(worktree, &["add", "-A"]);
    git(
        worktree,
        &[
            "-c",
            "user.email=rvro-cli@example.invalid",
            "-c",
            "user.name=rvro-cli",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            message,
        ],
    );
}

fn git_head(worktree: &Path) -> String {
    let output = Command::new("git")
        .current_dir(worktree)
        .args(["rev-parse", "HEAD"])
        .output()
        .expect("git rev-parse spawn");
    assert!(output.status.success(), "git rev-parse failed");
    String::from_utf8(output.stdout)
        .expect("head utf8")
        .trim()
        .to_string()
}

fn successful(output: Output, argv: &[&str]) -> Output {
    assert!(
        output.status.success(),
        "{argv:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn seed_runner_evidence(store: &FileStore, revision: u64, exit: i32) {
    let row = serde_json::json!({
        "checks": [{
            "name": "n01-sh-check",
            "argv": ["sh", "-n", SOURCE],
            "exitCode": exit,
            "logSha256": revision.to_string().repeat(64),
            "sourceHash": (revision + 2).to_string().repeat(64),
            "stdoutTail": "runner log should not enter the prompt"
        }],
        "runnerEvidence": {
            "reportRevision": revision,
            "outcome": if exit == 0 { "passed" } else { "failed" }
        },
        "reportedChecks": [{"name": "forged-check", "exitCode": 0}]
    });
    let JsonValue::Object(fields) =
        wefton_storage::st_state_files::parse_json_text(&row.to_string()).unwrap()
    else {
        panic!("runner evidence fixture must be an object")
    };
    store
        .update("tasks", TASK, None, &mut |task| {
            task.fields.extend(fields.clone());
            Ok(Some(task.clone()))
        })
        .unwrap();
}

struct Case {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
    worktree: PathBuf,
}

fn setup() -> Case {
    let tmp = tempfile::Builder::new()
        .prefix("dg rvro 審查-")
        .tempdir()
        .expect("space+CJK tempdir");
    let dir = tmp.path().to_path_buf();
    std::fs::write(dir.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let worktree = dir.join("repo");
    std::fs::create_dir(&worktree).expect("worktree dir");
    git(&worktree, &["init", "-b", "main"]);
    Case {
        _tmp: tmp,
        dir,
        worktree,
    }
}

fn seed_store(case: &Case, extra_task_fields: Vec<(String, JsonValue)>) {
    // The vendor question is answered yes: these tests are about what
    // the reviewer left behind, not the wait.
    put(
        &bind(&case.dir),
        "projects",
        PROJECT,
        [(
            "policy",
            JsonValue::Object(
                [(
                    "review".into(),
                    JsonValue::Object([("diversity".into(), text("off"))].into()),
                )]
                .into(),
            ),
        )],
    );
    let catalog = ["gpt-5.6-terra", "gpt-5.6-sol"].map(|model| {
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
        &bind(&case.dir),
        "model-policy",
        "policy",
        [("catalog", JsonValue::Array(catalog.into()))],
    );
    let store = bind(&case.dir.join("projects").join(PROJECT));
    for (id, role, model) in [
        (AUTHOR, "worker", "gpt-5.6-terra"),
        (REVIEWER, "reviewer", "gpt-5.6-sol"),
        (LEADER, "leader", "gpt-5.6-terra"),
    ] {
        put(
            &store,
            "agents",
            id,
            [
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
                    JsonValue::Object(
                        [
                            ("model".into(), text("explicit")),
                            ("effort".into(), text("explicit")),
                        ]
                        .into(),
                    ),
                ),
                ("worktree", text(case.worktree.to_str().unwrap())),
            ],
        );
    }
    let mut fields: Vec<(String, JsonValue)> = vec![
        ("projectId".to_string(), text(PROJECT)),
        ("assignee".to_string(), text(AUTHOR)),
        ("state".to_string(), text("REPORTED")),
        ("description".to_string(), text("repair the file")),
        ("summary".to_string(), text("original report")),
        (
            "mod".to_string(),
            wefton_mods::core::builtin_selection().to_json(),
        ),
        (
            "reportRevision".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(1)),
        ),
    ];
    fields.extend(extra_task_fields);
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: TASK.into(),
                fields: fields.into_iter().collect(),
            },
        )
        .expect("seed task");
    seed_runner_evidence(&store, 1, 2);
}

fn assign(case: &Case) -> serde_json::Value {
    let argv = ["review", "assign"];
    let output = crate::harness::ext::wefton_command()
        .arg("review")
        .arg("assign")
        .arg(TASK)
        .arg("--project")
        .arg(PROJECT)
        .arg("--actor")
        .arg("human:operator")
        .arg("--reviewer")
        .arg(REVIEWER)
        .arg("--json")
        .arg("--data-dir")
        .arg(&case.dir)
        .output()
        .expect("spawn wefton review assign");
    let output = successful(output, &argv);
    serde_json::from_slice(&output.stdout).expect("assign stdout is JSON")
}

fn record_fail(case: &Case, request: &str) -> serde_json::Value {
    let argv = ["review", "record"];
    let signer = format!("agent:{REVIEWER}");
    let output = crate::harness::ext::wefton_command()
        .arg("review")
        .arg("record")
        .arg(TASK)
        .arg("--project")
        .arg(PROJECT)
        .arg("--actor")
        .arg(&signer)
        .arg("--reviewer")
        .arg(REVIEWER)
        .arg("--verdict")
        .arg("FAIL")
        .arg("--request")
        .arg(request)
        .arg("--data-dir")
        .arg(&case.dir)
        .output()
        .expect("spawn wefton review record");
    let output = successful(output, &argv);
    serde_json::from_slice(&output.stdout).expect("record stdout is JSON")
}

fn copy_dir(assigned: &serde_json::Value) -> PathBuf {
    PathBuf::from(
        assigned["reviewCopy"]["dir"]
            .as_str()
            .expect("assigned review copy dir"),
    )
}

fn copy_root_dir(assigned: &serde_json::Value) -> PathBuf {
    PathBuf::from(
        assigned["reviewCopy"]["rootDir"]
            .as_str()
            .expect("assigned review copy root dir"),
    )
}

fn copy_tmp_dir(assigned: &serde_json::Value) -> PathBuf {
    PathBuf::from(
        assigned["reviewCopy"]["tmpDir"]
            .as_str()
            .expect("assigned review copy tmp dir"),
    )
}

fn request_id(assigned: &serde_json::Value) -> String {
    assigned["review_request"]["message_id"]
        .as_str()
        .expect("assigned review request id")
        .to_string()
}

fn log_paths(case: &Case, what: &str, copy: &Path) {
    eprintln!(
        "rvro_cli {what}: data_dir={} worktree={} copy={}",
        case.dir.display(),
        case.worktree.display(),
        copy.display()
    );
}

#[test]
fn rvro_cli_untracked_file_absent() {
    let case = setup();
    git_commit(
        &case.worktree,
        "base",
        &[(SOURCE, "base"), ("tracked.txt", "tracked")],
    );
    std::fs::write(case.worktree.join("extra.txt"), "untracked").expect("untracked file");
    seed_store(&case, vec![]);
    let assigned = assign(&case);
    let copy = copy_dir(&assigned);
    log_paths(&case, "untracked", &copy);
    assert!(!copy.join("extra.txt").exists(), "untracked file copied");
    assert_eq!(
        std::fs::read_to_string(copy.join("tracked.txt")).expect("copy read"),
        "tracked"
    );
    record_fail(&case, &request_id(&assigned));
    assert!(!copy.exists(), "copy left behind after record");
}

#[test]
fn rvro_cli_ignored_target_absent() {
    let case = setup();
    git_commit(
        &case.worktree,
        "base",
        &[
            (SOURCE, "base"),
            (".gitignore", "/target/\n"),
            ("src/main.rs", "fn main() {}"),
        ],
    );
    std::fs::create_dir_all(case.worktree.join("target")).expect("target dir");
    std::fs::write(case.worktree.join("target").join("out.txt"), "build output")
        .expect("ignored file");
    seed_store(&case, vec![]);
    let assigned = assign(&case);
    let copy = copy_dir(&assigned);
    log_paths(&case, "ignored", &copy);
    assert!(!copy.join("target").exists(), "ignored target/ copied");
    assert_eq!(
        std::fs::read_to_string(copy.join("src/main.rs")).expect("copy read"),
        "fn main() {}"
    );
    record_fail(&case, &request_id(&assigned));
    assert!(!copy.exists(), "copy left behind after record");
}

#[test]
fn rvro_cli_git_dir_absent() {
    let case = setup();
    git_commit(
        &case.worktree,
        "base",
        &[(SOURCE, "base"), ("tracked.txt", "tracked")],
    );
    seed_store(&case, vec![]);
    let assigned = assign(&case);
    let copy = copy_dir(&assigned);
    log_paths(&case, "git-dir", &copy);
    assert!(!copy.join(".git").exists(), ".git copied");
    record_fail(&case, &request_id(&assigned));
    assert!(!copy.exists(), "copy left behind after record");
}

#[test]
fn rvro_cli_commit_content_wins_over_worktree_edit() {
    let case = setup();
    git_commit(
        &case.worktree,
        "v1",
        &[(SOURCE, "base"), ("tracked.txt", "v1")],
    );
    std::fs::write(case.worktree.join("tracked.txt"), "v2-uncommitted").expect("worktree edit");
    seed_store(&case, vec![]);
    let assigned = assign(&case);
    let copy = copy_dir(&assigned);
    log_paths(&case, "commit-wins", &copy);
    assert_eq!(
        std::fs::read_to_string(copy.join("tracked.txt")).expect("copy read"),
        "v1",
        "copy holds the reviewed commit content"
    );
    record_fail(&case, &request_id(&assigned));
    assert!(!copy.exists(), "copy left behind after record");
}

/// The copy is the reviewer's to build and edit in; the commit is what is
/// judged, and nothing done to the copy reaches the repository.
#[test]
fn rvro_cli_writable_copy_and_nothing_flows_back() {
    let case = setup();
    git_commit(
        &case.worktree,
        "base",
        &[(SOURCE, "base"), ("a.txt", "a"), ("sub/b.txt", "b")],
    );
    let head = git_head(&case.worktree);
    let config = std::fs::read(case.worktree.join(".git/config")).expect("config");
    seed_store(&case, vec![]);
    let assigned = assign(&case);
    let copy = copy_dir(&assigned);
    log_paths(&case, "writable", &copy);
    for name in ["a.txt", "sub/b.txt", "added_test.sh"] {
        std::fs::write(copy.join(name), "reviewer").expect(name);
    }
    // A repository of the reviewer's own, with a commit, a ref and a hook.
    git(&copy, &["init", "-q", "-b", "main"]);
    git_commit(&copy, "reviewer's", &[("own.txt", "own")]);
    std::fs::write(copy.join(".git/hooks/post-commit"), "#!/bin/sh\n").expect("hook");

    let recorded = record_fail(&case, &request_id(&assigned));
    assert!(
        recorded.to_string().contains(&head),
        "the verdict names the commit: {recorded}"
    );
    assert!(!copy.exists(), "copy left behind after record");
    assert_eq!(git_head(&case.worktree), head);
    assert_eq!(
        std::fs::read_to_string(case.worktree.join("a.txt")).expect("source"),
        "a"
    );
    assert!(!case.worktree.join("added_test.sh").exists());
    assert!(!case.worktree.join("own.txt").exists());
    assert!(!case.worktree.join(".git/hooks/post-commit").exists());
    assert_eq!(
        std::fs::read(case.worktree.join(".git/config")).expect("config"),
        config
    );
}

#[test]
fn rvro_cli_tmp_dir_writable() {
    let case = setup();
    git_commit(&case.worktree, "base", &[(SOURCE, "base"), ("a.txt", "a")]);
    seed_store(&case, vec![]);
    let assigned = assign(&case);
    let copy = copy_dir(&assigned);
    log_paths(&case, "tmp-writable", &copy);
    let tmp = copy_tmp_dir(&assigned);
    std::fs::write(tmp.join("notes.txt"), "scratch").expect("tmp write");
    assert_eq!(
        std::fs::read_to_string(tmp.join("notes.txt")).expect("tmp read"),
        "scratch"
    );
    record_fail(&case, &request_id(&assigned));
    assert!(!copy.exists(), "copy left behind after record");
}

/// Whatever a reviewer leaves there, the copy goes at the end, and no link
/// takes anything outside it along.
#[test]
fn rvro_cli_removal_of_what_a_reviewer_left() {
    use std::os::unix::fs::PermissionsExt;
    let case = setup();
    git_commit(
        &case.worktree,
        "base",
        &[(SOURCE, "base"), ("a.txt", "a"), ("sub/b.txt", "b")],
    );
    seed_store(&case, vec![]);
    let assigned = assign(&case);
    let copy = copy_dir(&assigned);
    let root = copy_root_dir(&assigned);
    log_paths(&case, "removal", &copy);
    let outside = case.dir.join("outside");
    std::fs::create_dir(&outside).expect("outside folder");
    std::fs::write(outside.join("keep.txt"), "keep").expect("outside file");
    std::os::unix::fs::symlink(&outside, copy.join("out")).expect("link out");
    std::fs::hard_link(outside.join("keep.txt"), copy.join("hard")).expect("hard link");
    git(&copy, &["init", "-q"]);
    let status = Command::new("mkfifo")
        .arg(copy.join("pipe"))
        .status()
        .expect("mkfifo spawn");
    assert!(status.success());
    let mut deep = copy.join("deep");
    for _ in 0..200 {
        deep.push("d");
    }
    std::fs::create_dir_all(&deep).expect("deep tree");
    for (folder, mode) in [("closed", 0o000), ("frozen", 0o555)] {
        let folder = copy.join(folder);
        std::fs::create_dir_all(folder.join("inner")).expect("folder");
        std::fs::write(folder.join("inner/file"), "x").expect("file");
        for path in [folder.join("inner"), folder] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
                .expect("permissions");
        }
    }
    record_fail(&case, &request_id(&assigned));
    assert!(!root.exists(), "envelope left behind: {}", root.display());
    assert_eq!(
        std::fs::read_to_string(outside.join("keep.txt")).expect("outside kept"),
        "keep"
    );
}

#[test]
fn rvro_cli_descriptor_records_commit() {
    let case = setup();
    git_commit(&case.worktree, "base", &[(SOURCE, "base"), ("a.txt", "a")]);
    let head = git_head(&case.worktree);
    assert!(head.len() >= 40, "no head recorded");
    seed_store(&case, vec![]);
    let assigned = assign(&case);
    let copy = copy_dir(&assigned);
    log_paths(&case, "descriptor", &copy);
    let descriptor = std::fs::read_to_string(copy_root_dir(&assigned).join("isolation.json"))
        .expect("descriptor read");
    assert!(
        descriptor.contains(&head),
        "descriptor misses the commit: {descriptor}"
    );
    record_fail(&case, &request_id(&assigned));
    assert!(!copy.exists(), "copy left behind after record");
}

#[test]
fn rvro_cli_symlink_rules() {
    let case = setup();
    git_commit(
        &case.worktree,
        "base",
        &[(SOURCE, "base"), ("real.txt", "reviewer")],
    );
    std::os::unix::fs::symlink("real.txt", case.worktree.join("in_link")).expect("in-tree link");
    std::os::unix::fs::symlink("/etc/hostname", case.worktree.join("out_link"))
        .expect("outside link");
    std::os::unix::fs::symlink(".git/HEAD", case.worktree.join("git_link")).expect("git link");
    git(&case.worktree, &["add", "-A"]);
    git(
        &case.worktree,
        &[
            "-c",
            "user.email=rvro-cli@example.invalid",
            "-c",
            "user.name=rvro-cli",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "links",
        ],
    );
    seed_store(&case, vec![]);
    let assigned = assign(&case);
    let copy = copy_dir(&assigned);
    log_paths(&case, "symlinks", &copy);
    assert_eq!(
        std::fs::read_to_string(copy.join("in_link")).expect("link read"),
        "reviewer",
        "in-tree link broken"
    );
    assert!(
        std::fs::symlink_metadata(copy.join("out_link")).is_err(),
        "outside link copied"
    );
    assert!(
        std::fs::symlink_metadata(copy.join("git_link")).is_err(),
        "git-escaping link copied"
    );
    let mut skipped: Vec<String> = assigned["reviewCopy"]["skippedSymlinks"]
        .as_array()
        .expect("skipped symlinks")
        .iter()
        .map(|value| value.as_str().expect("skipped name").to_string())
        .collect();
    skipped.sort();
    assert_eq!(
        skipped,
        vec!["git_link".to_string(), "out_link".to_string()]
    );
    record_fail(&case, &request_id(&assigned));
    assert!(!copy.exists(), "copy left behind after record");
}

#[test]
fn rvro_cli_recorded_commit_used() {
    let case = setup();
    git_commit(
        &case.worktree,
        "first",
        &[(SOURCE, "base"), ("tracked.txt", "first")],
    );
    let first = git_head(&case.worktree);
    git_commit(
        &case.worktree,
        "second",
        &[(SOURCE, "base"), ("tracked.txt", "second")],
    );
    let second = git_head(&case.worktree);
    let reviews_text = format!("[{{\"artifact\": {{\"format\": 2, \"head\": \"{first}\"}}}}]");
    let reviews =
        wefton_storage::st_state_files::parse_json_text(&reviews_text).expect("reviews json");
    seed_store(&case, vec![("reviews".to_string(), reviews)]);
    let assigned = assign(&case);
    let copy = copy_dir(&assigned);
    log_paths(&case, "recorded-commit", &copy);
    assert_eq!(
        std::fs::read_to_string(copy.join("tracked.txt")).expect("copy read"),
        "second",
        "copy misses the assigned commit content"
    );
    let descriptor = std::fs::read_to_string(copy_root_dir(&assigned).join("isolation.json"))
        .expect("descriptor read");
    assert!(
        descriptor.contains(&second),
        "descriptor misses the assigned commit: {descriptor}"
    );
    record_fail(&case, &request_id(&assigned));
    assert!(!copy.exists(), "copy left behind after record");
}

#[test]
fn rvro_cli_size_cap_on_archive() {
    let case = setup();
    git_commit(
        &case.worktree,
        "base",
        &[(SOURCE, "base"), ("tracked.txt", "tracked content")],
    );
    seed_store(&case, vec![]);
    let policy = JsonValue::Object(
        [(
            "review".into(),
            JsonValue::Object(
                [
                    (
                        "copy_max_bytes".into(),
                        JsonValue::Number(JsonNumber::Unsigned(16)),
                    ),
                    ("diversity".into(), text("off")),
                ]
                .into(),
            ),
        )]
        .into(),
    );
    bind(&case.dir)
        .update("projects", PROJECT, None, &mut |project| {
            project.fields.insert("policy".into(), policy.clone());
            Ok(Some(project.clone()))
        })
        .expect("project policy");
    let output = crate::harness::ext::wefton_command()
        .arg("review")
        .arg("assign")
        .arg(TASK)
        .arg("--project")
        .arg(PROJECT)
        .arg("--actor")
        .arg("human:operator")
        .arg("--reviewer")
        .arg(REVIEWER)
        .arg("--data-dir")
        .arg(&case.dir)
        .output()
        .expect("spawn wefton review assign");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        !output.status.success(),
        "oversize archive accepted: {stderr}"
    );
    assert!(
        stderr.contains("files exceed the 16 byte limit"),
        "size-cap refusal missing: {stderr}"
    );
    assert!(
        stderr.contains("review_copy_too_large"),
        "size-cap reason missing: {stderr}"
    );
    let copies_root = case.dir.join("review-copies");
    let left = std::fs::read_dir(&copies_root).map_or(0, |entries| entries.count());
    assert_eq!(left, 0, "failed copy left an envelope");
}
