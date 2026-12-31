//! Queue admission, priority, line budget, whole-range
//! stacking, and conflict restack through the installed JSON bridge.
#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

const PROJECT: &str = "proj_00000000000000000000000000000abc";
const HUMAN: &str = "human:operator";

fn store(path: &Path) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: path.into(),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 0,
    })
}

fn fields(value: Value) -> BTreeMap<String, JsonValue> {
    match wefton_storage::st_state_files::parse_json_text(&value.to_string()).unwrap() {
        JsonValue::Object(fields) => fields,
        _ => panic!("fixture must be an object"),
    }
}

fn insert(store: &FileStore, collection: &str, id: &str, value: Value) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields(value),
            },
        )
        .unwrap();
}

fn transcript(output: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn parse_json(output: &Output) -> Value {
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().last().unwrap_or("");
    serde_json::from_str(line).unwrap_or_else(|_| panic!("not JSON: {}", transcript(output)))
}

struct Fixture {
    _dir: tempfile::TempDir,
    data: PathBuf,
    repo: PathBuf,
    project: FileStore,
    base: String,
}

impl Fixture {
    fn new(policy: Value) -> Self {
        let dir = tempfile::Builder::new()
            .prefix("wfint-r2-")
            .tempdir()
            .unwrap();
        let data = dir.path().join("data");
        let repo = dir.path().join("repo");
        let project_path = data.join("projects").join(PROJECT);
        fs::create_dir_all(project_path.join("locks")).unwrap();
        fs::create_dir_all(data.join("locks")).unwrap();
        fs::create_dir_all(data.join("worktrees").join(PROJECT)).unwrap();
        fs::create_dir_all(&repo).unwrap();
        let project = store(&project_path);
        insert(
            &store(&data),
            "projects",
            PROJECT,
            json!({
                "name": "WF-INT round2 fixture",
                "repo": repo.to_string_lossy(), "openedBy": "human:operator",
                "createdAt": "2025-01-01T00:00:00.000Z", "policy": policy
            }),
        );
        let git = |cwd: &Path, args: &[&str]| -> String {
            let output = Command::new("git")
                .args(args)
                .current_dir(cwd)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(output.status.success(), "git {args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        };
        git(&repo, &["init", "--initial-branch=main"]);
        git(&repo, &["config", "user.name", "fixture"]);
        git(&repo, &["config", "user.email", "fixture@example.invalid"]);
        git(&repo, &["config", "commit.gpgsign", "false"]);
        fs::write(repo.join("base.txt"), "base\n").unwrap();
        git(&repo, &["add", "--all"]);
        git(&repo, &["commit", "--message", "base"]);
        let base = git(&repo, &["rev-parse", "HEAD"]);
        Self {
            _dir: dir,
            data,
            repo,
            project,
            base,
        }
    }

    fn git_repo(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(&self.repo)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    /// Create a private worker repo with `commits` (file, lines) commits
    /// on top of the base, and report it as a fresh-PASS task.
    fn make_task(&self, task: &str, agent: &str, leaf: &str, commits: &[(&str, usize)]) -> String {
        let wt = self.data.join("worktrees").join(PROJECT).join(leaf);
        let output = Command::new("git")
            .args([
                "clone",
                "--quiet",
                self.repo.to_str().unwrap(),
                wt.to_str().unwrap(),
            ])
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(output.status.success(), "clone: {output:?}");
        let branch = format!("wefton/{}/{leaf}", &PROJECT[..16]);
        let git = |args: &[&str]| -> String {
            let out = Command::new("git")
                .args(args)
                .current_dir(&wt)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(out.status.success(), "worker git {args:?}: {out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        git(&["config", "user.name", "fixture"]);
        git(&["config", "user.email", "fixture@example.invalid"]);
        git(&["config", "commit.gpgsign", "false"]);
        git(&["checkout", "-B", &branch, &self.base]);
        for (file, lines) in commits {
            let mut body = String::new();
            for i in 0..*lines {
                body.push_str(&format!("{file} line {i}\n"));
            }
            fs::write(wt.join(file), body).unwrap();
            git(&["add", "--all"]);
            git(&["commit", "--message", &format!("add {file}")]);
        }
        let tip = git(&["rev-parse", "HEAD"]);
        insert(
            &self.project,
            "agents",
            agent,
            json!({
                "projectId": PROJECT, "role": "worker", "status": "IDLE", "name": leaf,
                "runtimePluginId": "meta.muse", "effort": "high",
                "createdAt": "2025-01-01T00:00:00.000Z",
                "base": self.base, "worktree": wt.to_string_lossy()
            }),
        );
        insert(
            &self.project,
            "tasks",
            task,
            json!({
                "projectId": PROJECT, "state": "REPORTED", "reportRevision": 1,
                "assignee": agent, "assignedBase": self.base, "tip": tip,
                "reviews": [{"id": "review-fixture", "verdict": "PASS", "reportRevision": 1,
                    "reviewerAgentId": "agent_r2_reviewer", "reviewedOid": tip}]
            }),
        );
        tip
    }

    fn op(&self, request: &Value) -> Output {
        let mut cmd = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
        cmd.args([
            "review",
            "integrate",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--json",
            "--data-dir",
        ])
        .arg(&self.data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        cmd.env_remove("META_API_KEY");
        for name in ["WEFTON_AGENT", "WEFTON_AGENT_ID", "WEFTON_PRINCIPAL"] {
            cmd.env_remove(name);
        }
        let mut child = cmd.spawn().unwrap();
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(request.to_string().as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }
}

const TASK_A: &str = "task_a000000000000000000000000000000a";
const TASK_B: &str = "task_b000000000000000000000000000000b";
const TASK_C: &str = "task_c000000000000000000000000000000c";

#[test]
fn int_r2_priority_budget_and_multi_commit_stack() {
    let fixture = Fixture::new(json!({}));
    // A: two commits (100 + 50 lines). B: priority, 200 lines. C: 3900 lines.
    fixture.make_task(
        TASK_A,
        "agent_r2_worker_a",
        "worker-a",
        &[("a1.txt", 100), ("a2.txt", 50)],
    );
    fixture.make_task(TASK_B, "agent_r2_worker_b", "worker-b", &[("b.txt", 200)]);
    fixture.make_task(TASK_C, "agent_r2_worker_c", "worker-c", &[("c.txt", 3900)]);

    let status = parse_json(&fixture.op(&json!({"v": 1, "op": "status"})));
    assert_eq!(status["reason"], "queue_status", "{}", status);
    assert_eq!(status["queue"].as_array().unwrap().len(), 3);

    let priority = parse_json(&fixture.op(&json!({
        "v": 1, "op": "priority","version":0, "task": TASK_B, "priority": true, "key": "prio-1"
    })));
    assert_eq!(priority["reason"], "priority_updated", "{}", priority);

    let base = fixture.base.clone();
    let plan = parse_json(&fixture.op(&json!({
        "v": 1, "op": "plan", "expectMain": base, "key": "plan-1"
    })));
    assert_eq!(plan["reason"], "batch_planned", "{}", plan);
    // Priority row first, then A fills the budget; C (3900) overflows.
    assert_eq!(
        plan["members"],
        json!([TASK_B, TASK_A]),
        "members: {}",
        plan
    );
    let batch = plan["batch"].as_str().unwrap().to_string();
    let version = plan["version"].as_u64().unwrap();

    let run = fixture.op(&json!({
        "v": 1, "op": "run", "batch": batch, "version": version, "key": "run-1"
    }));
    let run_body = parse_json(&run);
    // No checks configured: the gate must hold, never pass empty.
    assert_eq!(run_body["reason"], "batch_no_checks", "{}", run_body);
    assert!(!run.status.success());

    // The retained integration stack keeps every commit of both members.
    let integration = format!("refs/heads/integration/{batch}");
    let subjects = fixture.git_repo(&["log", "--format=%s", &integration]);
    for subject in ["add b.txt", "add a1.txt", "add a2.txt", "base"] {
        assert!(subjects.contains(subject), "subjects: {subjects}");
    }
    let files = fixture.git_repo(&["ls-tree", "--name-only", &integration]);
    for file in ["b.txt", "a1.txt", "a2.txt"] {
        assert!(files.contains(file), "files: {files}");
    }

    let status = parse_json(&fixture.op(&json!({"v": 1, "op": "status", "batch": batch})));
    assert_eq!(status["state"], "held", "{}", status);
}

#[test]
fn int_r2_conflicting_row_restacks_to_same_worker() {
    let fixture = Fixture::new(json!({}));
    fixture.make_task(
        TASK_A,
        "agent_r2_worker_a",
        "worker-a",
        &[("shared.txt", 3)],
    );
    // Advance main with a conflicting edit of the same file.
    fs::write(fixture.repo.join("shared.txt"), "main version\n").unwrap();
    fixture.git_repo(&["add", "--all"]);
    fixture.git_repo(&["commit", "--message", "main edits shared"]);
    let main = fixture.git_repo(&["rev-parse", "main"]);

    let base = fixture.base.clone();
    let plan = fixture.op(&json!({
        "v": 1, "op": "plan", "expectMain": main, "key": "plan-conflict-1"
    }));
    let body = parse_json(&plan);
    assert_eq!(body["reason"], "plan_nothing_fits", "{}", body);
    let deferred = body["deferred"].as_array().unwrap();
    assert!(
        deferred
            .iter()
            .any(|d| d["task"] == TASK_A && d["reason"] == "join_sent"),
        "deferred: {deferred:?}"
    );
    let task = fixture.project.get("tasks", TASK_A).unwrap().unwrap();
    let state = match task.fields.get("state") {
        Some(JsonValue::String(s)) => s.clone(),
        _ => String::new(),
    };
    assert_eq!(state, "IN_PROGRESS");
    let restack = match task.fields.get("restack") {
        Some(JsonValue::Object(map)) => map.clone(),
        _ => panic!("restack request missing"),
    };
    assert_eq!(
        restack.get("target"),
        Some(&JsonValue::String(main.clone()))
    );
    assert_eq!(
        restack.get("state"),
        Some(&JsonValue::String("pending".into()))
    );
    // Same owner kept.
    assert_eq!(
        task.fields.get("assignee"),
        Some(&JsonValue::String("agent_r2_worker_a".into()))
    );
    assert_eq!(
        fixture.project.list("messages", &|_| true).unwrap().len(),
        1
    );
    assert_eq!(fixture.project.list("runs", &|_| true).unwrap().len(), 1);
    let _ = base;
}
