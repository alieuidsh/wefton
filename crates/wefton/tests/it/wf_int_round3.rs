//! Acceptance tests (Tasks 1–6).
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

const PROJECT: &str = "proj_0000000000000000000000000000030a";
const OTHER_PROJECT: &str = "proj_0000000000000000000000000000030b";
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
    let mut record = fields(value);
    if collection == "tasks" {
        record
            .entry("mod".into())
            .or_insert_with(|| wefton_mods::core::builtin_selection().to_json());
    }
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: record,
            },
        )
        .unwrap();
}

fn transcript(output: &Output) -> String {
    format!(
        "status={:?}\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

// Promoting a batch needs every member past the required-checks gate;
// these fixtures carry no task-level evidence, so the test seats the
// conventional leader and waives each member first.
const GATE_WAIVE_LEADER: &str = "agent_00000000000000000000000000000004";

fn waive_members_for_promote(fixture: &Fixture, tasks: &[&str]) {
    if fixture
        .project
        .get("agents", GATE_WAIVE_LEADER)
        .unwrap()
        .is_none()
    {
        insert(
            &fixture.project,
            "agents",
            GATE_WAIVE_LEADER,
            json!({"projectId":PROJECT,"role":"leader","name":"leader","status":"IDLE","runtimePluginId":"test.cli","modelId":"gpt-5.6-terra","vendor":"openai","effort":"high","createdAt":"2025-01-01T00:00:00.000Z","modelSelection":{"model":"explicit","effort":"explicit"}}),
        );
    }
    if fixture.project.get("leases", PROJECT).unwrap().is_some() {
        fixture
            .project
            .update("leases", PROJECT, None, &mut |row| {
                row.fields.extend(fields(json!({
                    "leaderId": GATE_WAIVE_LEADER,
                    "epoch": 2,
                    "expiresAt": "2099-01-01T00:00:00.000Z"
                })));
                Ok(None)
            })
            .unwrap();
    } else {
        insert(
            &fixture.project,
            "leases",
            PROJECT,
            json!({"leaderId": GATE_WAIVE_LEADER, "epoch": 1, "expiresAt": "2099-01-01T00:00:00.000Z"}),
        );
    }
    for task in tasks {
        let out = wefton_testkit::command_from(test_binary())
            .args([
                "task",
                "waive-checks",
                task,
                "--actor",
                &format!("agent:{GATE_WAIVE_LEADER}"),
                "--reason",
                "promote gate: batch checks cover this member",
                "--data-dir",
            ])
            .arg(&fixture.data)
            .env_remove("META_API_KEY")
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", transcript(&out));
    }
}

fn parse_json(output: &Output) -> Value {
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().last().unwrap_or("");
    serde_json::from_str(line).unwrap_or_else(|_| panic!("not JSON: {}", transcript(output)))
}

struct Fixture {
    _dir: crate::harness::review_loop::TempRoot,
    data: PathBuf,
    repo: PathBuf,
    project: FileStore,
    base: String,
}

impl Fixture {
    fn new(policy: Value) -> Self {
        let dir = crate::harness::review_loop::TempRoot(
            tempfile::Builder::new()
                .prefix("wfint-r3-")
                .tempdir()
                .unwrap(),
        );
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
                "name": "WF-INT round3 fixture",
                "repo": repo.to_string_lossy(),
                "openedBy": HUMAN,
                "createdAt": "2025-01-01T00:00:00.000Z",
                "policy": policy,
                "policyRevision": 1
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

    fn init_sandbox(&self) {
        fs::create_dir_all(self.data.join("sandbox")).unwrap();
        fs::write(
            self.data.join("sandbox.json"),
            r#"{"kind":"container","runtime":"bubblewrap","executable":"/usr/bin/bwrap","image":"wefton/agent:1","network":"none"}"#,
        )
        .unwrap();
        fs::write(
            self.data.join("sandbox/authority.json"),
            r#"{"backend":"bwrap","binary":"/usr/bin/bwrap"}"#,
        )
        .unwrap();
    }

    fn op(&self, request: &Value) -> Output {
        self.op_as(HUMAN, &[], request)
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

    fn make_worker_commits(&self, leaf: &str, commits: &[(&str, String)]) -> (PathBuf, String) {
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
        for (file, body) in commits {
            let path = wt.join(file);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(path, body).unwrap();
            git(&["add", "--all"]);
            git(&["commit", "--message", &format!("edit {file}")]);
        }
        let tip = git(&["rev-parse", "HEAD"]);
        (wt, tip)
    }

    fn make_passed_task(
        &self,
        task: &str,
        agent: &str,
        leaf: &str,
        commits: &[(&str, String)],
    ) -> String {
        let (wt, tip) = self.make_worker_commits(leaf, commits);
        insert(
            &self.project,
            "agents",
            agent,
            json!({
                "projectId": PROJECT, "role": "worker", "status": "IDLE", "name": leaf,
                "runtimePluginId": "meta.muse", "effort": "high",
                "modelSelection": {"model": "explicit", "effort": "explicit"},
                "permissions": [], "refs": [],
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
                    "reviewerAgentId": "agent_r3_reviewer", "reviewedOid": tip}]
            }),
        );
        tip
    }

    fn make_inflight_task(
        &self,
        task: &str,
        agent: &str,
        leaf: &str,
        commits: &[(&str, String)],
        extra: Value,
    ) -> String {
        let (wt, tip) = self.make_worker_commits(leaf, commits);
        insert(
            &self.project,
            "agents",
            agent,
            json!({
                "projectId": PROJECT, "role": "worker", "status": "BUSY", "name": leaf,
                "runtimePluginId": "meta.muse", "effort": "high",
                "modelSelection": {"model": "explicit", "effort": "explicit"},
                "permissions": [], "refs": [],
                "createdAt": "2025-01-01T00:00:00.000Z",
                "base": self.base, "worktree": wt.to_string_lossy()
            }),
        );
        let mut obj = json!({
            "projectId": PROJECT, "state": "IN_PROGRESS",
            "assignee": agent, "assignedBase": self.base
        });
        if let (Some(dst), Some(src)) = (obj.as_object_mut(), extra.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        insert(&self.project, "tasks", task, obj);
        tip
    }

    fn op_as(&self, actor: &str, bound_env: &[(&str, &str)], request: &Value) -> Output {
        let mut cmd = wefton_testkit::command_from(test_binary());
        cmd.args([
            "review",
            "integrate",
            "--project",
            PROJECT,
            "--actor",
            actor,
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
        for (k, v) in bound_env {
            cmd.env(k, v);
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

#[path = "wf_int_grant.rs"]
mod grant;

const TASK_CONFLICT: &str = "task_c1000000000000000000000000000001";
const TASK_CLEAN: &str = "task_c2000000000000000000000000000002";
const TASK_LARGE: &str = "task_c3000000000000000000000000000003";
const TASK_LARGE_NO_TIP: &str = "task_c4000000000000000000000000000004";

#[test]
fn int_r3_protect_inflight_large_work_defers_and_reports_in_status() {
    let fixture = Fixture::new(json!({
        "integration": { "lineBudget": 100 }
    }));
    // Large in-flight task (IN_PROGRESS, not PASSed): edits shared.txt and adds 150 lines (> 100 budget).
    let big_body: String = (0..150).map(|i| format!("large line {i}\n")).collect();
    fixture.make_inflight_task(
        TASK_LARGE,
        "agent_r3_large_worker",
        "worker-large",
        &[
            ("shared.txt", "large worker version of shared\n".into()),
            ("big.txt", big_body),
        ],
        json!({}),
    );

    // Ready PASSed row 1: edits shared.txt differently (clean on main, conflicts with TASK_LARGE).
    fixture.make_passed_task(
        TASK_CONFLICT,
        "agent_r3_conflict_worker",
        "worker-conflict",
        &[("shared.txt", "small worker conflicting shared\n".into())],
    );
    // Ready PASSed row 2: adds unrelated.txt (clean on main AND clean against TASK_LARGE).
    fixture.make_passed_task(
        TASK_CLEAN,
        "agent_r3_clean_worker",
        "worker-clean",
        &[("unrelated.txt", "completely unrelated\n".into())],
    );

    let plan_out = fixture.op(&json!({
        "v": 1, "op": "plan", "expectMain": fixture.base, "key": "plan-protect-1"
    }));
    assert!(
        plan_out.status.success(),
        "plan should allow unrelated row through: {}",
        transcript(&plan_out)
    );
    let plan = parse_json(&plan_out);
    assert_eq!(plan["reason"], "batch_planned", "{plan}");
    // TASK_CONFLICT must be held/deferred; TASK_CLEAN proceeds.
    assert_eq!(plan["members"], json!([TASK_CLEAN]), "{plan}");
    let deferred = plan["deferred"]
        .as_array()
        .expect("plan must include deferred array");
    assert!(
        deferred.iter().any(|d| {
            d["task"] == TASK_CONFLICT
                && d["reason"] == "protect_large"
                && d["against"] == TASK_LARGE
        }),
        "expected protect_large deferral against {TASK_LARGE}, got: {plan}"
    );
    let batch = plan["batch"].as_str().unwrap().to_string();

    // Batch status must truthfully report the protect_large deferral and protected row.
    let batch_status = parse_json(&fixture.op(&json!({"v": 1, "op": "status", "batch": batch})));
    assert!(
        batch_status["deferred"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|d| {
                d["task"] == TASK_CONFLICT
                    && d["reason"] == "protect_large"
                    && d["against"] == TASK_LARGE
            })),
        "batch status must show protect_large deferral: {batch_status}"
    );
    assert!(
        batch_status["protectedLarge"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|id| id == TASK_LARGE)),
        "batch status must list protected large task: {batch_status}"
    );

    // Queue status (no batch) must also list protected large work.
    let queue_status = parse_json(&fixture.op(&json!({"v": 1, "op": "status"})));
    assert!(
        queue_status["protectedLarge"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|id| id == TASK_LARGE)),
        "queue status must list protected large task: {queue_status}"
    );

    // A reserved large row with no committed checkpoint must hold planning with `large_tip_unknown`.
    fixture.make_inflight_task(
        TASK_LARGE_NO_TIP,
        "agent_r3_large_notip",
        "worker-large-notip",
        &[],
        json!({ "largeWork": true }),
    );
    let hold_out = fixture.op(&json!({
        "v": 1, "op": "plan", "expectMain": fixture.base, "key": "plan-protect-2"
    }));
    assert!(
        !hold_out.status.success(),
        "must hold when reserved large row has no tip"
    );
    let hold = parse_json(&hold_out);
    assert_eq!(hold["reason"], "large_tip_unknown", "{hold}");
}

const TASK_OWED: &str = "task_d1000000000000000000000000000001";

#[test]
fn real_iso_int_r3_owed_platform_check_records_runs_and_reopens_fix_row() {
    let fixture = Fixture::new(json!({
        "requiredChecks": ["test"],
        "sandbox_checks": {
            "test": {"argv": ["sh", "./test.sh"], "wall_s": 30}
        },
        "integration": {
            "nonBlockingPlatforms": ["windows"],
            "owedChecks": [
                {"id": "test", "platform": "linux", "argv": ["sh", "./test.sh"], "timeout_s": 30},
                {"id": "win-gate", "platform": "windows", "argv": ["sh", "./win.sh"], "timeout_s": 30},
                {"id": "post-linux-fail", "platform": "linux", "postPromotion": true, "argv": ["sh", "./post_fail.sh"], "timeout_s": 30},
                {"id": "post-linux-ok", "platform": "linux", "argv": ["sh", "./post_ok.sh"], "timeout_s": 30}
            ]
        }
    }));
    // Commit check scripts on main.
    fs::write(fixture.repo.join("test.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    fs::write(
        fixture.repo.join("post_fail.sh"),
        "#!/bin/sh\necho broken >&2\nexit 1\n",
    )
    .unwrap();
    fs::write(fixture.repo.join("post_ok.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    fixture.git_repo(&["add", "--all"]);
    fixture.git_repo(&["commit", "--message", "add check scripts"]);
    let main_base = fixture.git_repo(&["rev-parse", "main"]);
    let fixture = Fixture {
        base: main_base,
        ..fixture
    };
    fixture.init_sandbox();

    fixture.make_passed_task(
        TASK_OWED,
        "agent_r3_owed_worker",
        "worker-owed",
        &[("feature.txt", "owed test feature\n".into())],
    );

    let plan = parse_json(&fixture.op(&json!({
        "v": 1, "op": "plan", "expectMain": fixture.base, "key": "owed-plan-1"
    })));
    assert_eq!(plan["reason"], "batch_planned", "{plan}");
    let batch = plan["batch"].as_str().unwrap().to_string();
    let version = plan["version"].as_u64().unwrap();

    // Gate runs blocking Linux check and records owed checks without blocking.
    let run_out = fixture.op(&json!({
        "v": 1, "op": "run", "batch": batch, "version": version, "key": "owed-run-1"
    }));
    assert!(
        run_out.status.success(),
        "gate must not block on owed checks: {}",
        transcript(&run_out)
    );
    let run = parse_json(&run_out);
    assert_eq!(run["reason"], "batch_ready", "{run}");
    let tip = run["tip"].as_str().unwrap().to_string();
    let owed = run["owedChecks"]
        .as_array()
        .expect("run must return owedChecks");
    assert!(
        owed.iter().any(|o| o["platform"] == "windows"
            && o["checkId"] == "win-gate"
            && o["state"] == "owed"),
        "expected owed windows check in run: {run}"
    );
    let win_owed_id = owed.iter().find(|o| o["checkId"] == "win-gate").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let fail_owed_id = owed
        .iter()
        .find(|o| o["checkId"] == "post-linux-fail")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let ok_owed_id = owed
        .iter()
        .find(|o| o["checkId"] == "post-linux-ok")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Status must expose the owed checks.
    let status = parse_json(&fixture.op(&json!({"v": 1, "op": "status", "batch": batch})));
    assert!(
        status["owedChecks"].as_array().is_some_and(|arr| arr
            .iter()
            .any(|o| o["id"] == win_owed_id && o["state"] == "owed")),
        "status must list owed windows check: {status}"
    );

    // Detach main and promote without waiting for owed checks.
    waive_members_for_promote(&fixture, &[TASK_OWED]);
    fixture.git_repo(&["checkout", "--detach", "HEAD"]);
    let promote = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args([
            "review",
            "promote",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--batch",
            &batch,
            "--expect-main",
            &fixture.base,
            "--version",
            &status["version"].to_string(),
            "--expect-tip",
            &tip,
            "--data-dir",
        ])
        .arg(&fixture.data)
        .env_remove("META_API_KEY")
        .output()
        .unwrap();
    assert!(
        promote.status.success(),
        "promotion must not block on owed checks: {}",
        transcript(&promote)
    );

    let inbox = wefton_testkit::command_from(test_binary())
        .args([
            "inbox",
            "--actor",
            HUMAN,
            "--project",
            PROJECT,
            "--json",
            "--data-dir",
        ])
        .arg(&fixture.data)
        .output()
        .unwrap();
    assert!(inbox.status.success(), "{}", transcript(&inbox));
    assert!(
        transcript(&inbox).contains(
            "required checks that owedChecks names for this platform still run in the batch: test"
        ),
        "{}",
        transcript(&inbox)
    );

    // Running the Windows owed check on Linux must hold as platform unavailable.
    let win_run = fixture.op(&json!({
        "v": 1, "op": "run_owed", "owed": win_owed_id, "key": "owed-win-1"
    }));
    assert!(!win_run.status.success());
    let replay =
        fixture.op(&json!({"v": 1, "op": "run_owed", "owed": win_owed_id, "key": "owed-win-1"}));
    assert_eq!(replay.status, win_run.status);
    assert_eq!(replay.stdout, win_run.stdout);
    let win_body = parse_json(&win_run);
    assert_eq!(
        win_body["reason"], "owed_platform_unavailable",
        "{win_body}"
    );

    // Running the passing Linux owed check after promotion marks it passed.
    let ok_run = fixture.op(&json!({
        "v": 1, "op": "run_owed", "owed": ok_owed_id, "key": "owed-ok-1"
    }));
    assert!(
        ok_run.status.success(),
        "passing owed check failed: {}",
        transcript(&ok_run)
    );
    let ok_body = parse_json(&ok_run);
    assert_eq!(ok_body["reason"], "owed_check_passed", "{ok_body}");
    assert_eq!(ok_body["state"], "passed", "{ok_body}");

    // Running the failing Linux owed check after promotion fails and opens/reopens a fix row.
    let fail_run = fixture.op(&json!({
        "v": 1, "op": "run_owed", "owed": fail_owed_id, "key": "owed-fail-1"
    }));
    assert!(!fail_run.status.success());
    let replay =
        fixture.op(&json!({"v":1,"op":"run_owed","owed":fail_owed_id,"key":"owed-fail-1"}));
    assert_eq!(
        (fail_run.status, &fail_run.stdout),
        (replay.status, &replay.stdout)
    );
    let fail_body = parse_json(&fail_run);
    assert_eq!(fail_body["reason"], "owed_check_failed", "{fail_body}");
    let fix_id = fail_body["fixTaskId"]
        .as_str()
        .expect("failing owed check must return fixTaskId")
        .to_string();
    assert!(
        wefton_foundation::core_ids::is_task_id(&fix_id),
        "fixTaskId must be a valid task id: {fix_id}"
    );
    let fix_task = fixture
        .project
        .get("tasks", &fix_id)
        .unwrap()
        .expect("fix task must be persisted in tasks collection");
    assert_eq!(
        fix_task.fields.get("state"),
        Some(&JsonValue::String("READY".into()))
    );
    assert_eq!(
        fix_task.fields.get("kind"),
        Some(&JsonValue::String("owed_check_fix".into()))
    );

    // Status reflects both the passed and failed (with fixTaskId) owed checks.
    let final_status = parse_json(&fixture.op(&json!({"v": 1, "op": "status", "batch": batch})));
    let final_owed = final_status["owedChecks"].as_array().unwrap();
    assert!(
        final_owed
            .iter()
            .any(|o| o["id"] == fail_owed_id && o["state"] == "failed" && o["fixTaskId"] == fix_id),
        "status must show failed owed check and fixTaskId: {final_status}"
    );
    assert!(
        final_owed
            .iter()
            .any(|o| o["id"] == ok_owed_id && o["state"] == "passed"),
        "status must show passed owed check: {final_status}"
    );

    // If the fix row is closed (DONE) and the owed check fails again, it reopens
    // the same fix row rather than creating a duplicate.
    for state in ["IN_PROGRESS", "REPORTED"] {
        let before = fixture
            .project
            .update("tasks", &fix_id, None, &mut |r| {
                r.fields
                    .extend(fields(json!({"state":state,"assignee":"worker"})));
                Ok(Some(r.clone()))
            })
            .unwrap()
            .value;
        let retry = fixture.op(&json!({"v":1,"op":"run_owed","owed":fail_owed_id,"key":state}));
        assert_eq!(parse_json(&retry)["fixTaskId"], fix_id);
        assert_eq!(
            before.fields,
            fixture
                .project
                .get("tasks", &fix_id)
                .unwrap()
                .unwrap()
                .fields
        );
    }
    let v = fixture
        .project
        .get("tasks", &fix_id)
        .unwrap()
        .unwrap()
        .version;
    fixture
        .project
        .update("tasks", &fix_id, Some(v), &mut |rec| {
            rec.fields
                .insert("state".into(), JsonValue::String("DONE".into()));
            Ok(Some(rec.clone()))
        })
        .unwrap();
    let fail_again = fixture.op(&json!({
        "v": 1, "op": "run_owed", "owed": fail_owed_id, "key": "owed-fail-2"
    }));
    assert!(!fail_again.status.success());
    let fail_again_body = parse_json(&fail_again);
    assert_eq!(fail_again_body["fixTaskId"], fix_id, "{fail_again_body}");
    let reopened = fixture.project.get("tasks", &fix_id).unwrap().unwrap();
    assert_eq!(
        reopened.fields.get("state"),
        Some(&JsonValue::String("READY".into()))
    );
    assert_eq!(
        reopened.fields.get("reopenCount"),
        Some(&JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(1)
        ))
    );
}

#[path = "wf_int_crash.rs"]
mod crash;
#[path = "wf_int_flake.rs"]
mod flake;

fn test_binary() -> PathBuf {
    std::env::var_os("WEFTON_R4_BINARY")
        .map(PathBuf::from)
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_wefton").into())
}
#[path = "wf_int_round4.rs"]
mod round4;

#[test]
fn real_iso_batchlead_plan_prints_resumable_run() {
    let fixture = Fixture::new(json!({}));
    fixture.make_passed_task(
        "task_11000000000000000000000000000000",
        "agent_wa",
        "alpha",
        &[("a", "a".into())],
    );
    fixture.make_passed_task(
        "task_22000000000000000000000000000000",
        "agent_wb",
        "beta",
        &[("b", "b".into())],
    );
    let plan = parse_json(
        &fixture.op(&json!({"v":1,"op":"plan","expectMain":fixture.base,"key":"leader-plan"})),
    );
    assert_eq!(plan["members"].as_array().unwrap().len(), 2);
    assert!(
        plan["command"]
            .as_str()
            .is_some_and(|v| v.contains("review integrate")),
        "{plan}"
    );
    let stopped = wefton_testkit::command_from(test_binary())
        .args([
            "review",
            "promote",
            "--project",
            PROJECT,
            "--actor",
            HUMAN,
            "--task",
            "task_11000000000000000000000000000000",
            "--expect-main",
            &fixture.base,
            "--data-dir",
        ])
        .arg(&fixture.data)
        .output()
        .unwrap();
    let shown = transcript(&stopped);
    assert!(
        !stopped.status.success() && shown.contains("batch_active"),
        "{shown}"
    );
    assert!(
        shown.contains("review integrate") && !shown.contains("next: wefton task show"),
        "{shown}"
    );
}
