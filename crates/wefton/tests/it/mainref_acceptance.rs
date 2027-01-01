//! Acceptance tests for the project's configured main branch.
//!
//! Drives the real installed `wefton` CLI binary for `main`, `master`, and
//! `release/2.x`, branch rename + repair, legacy rows without `mainRef`, and
//! `project open` edge cases.

#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use serde_json::Value;
use wefton_code_index::generations::{GenerationPointer, RepoIndexPaths};
use wefton_code_index::structure::NoGrammarsExtractor;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

use crate::harness;

const HUMAN: &str = "human:operator";
const WORKER: &str = "agent_00000000000000000000000000000f01";
const REVIEWER: &str = "agent_00000000000000000000000000000f02";
const LEADER: &str = "agent_00000000000000000000000000000f03";
const WORKER_ACTOR: &str = "agent:agent_00000000000000000000000000000f01";
const REVIEWER_ACTOR: &str = "agent:agent_00000000000000000000000000000f02";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_owned())
}

fn open_store(dir: &Path) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: dir.to_path_buf(),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    })
}

fn put(store: &FileStore, collection: &str, id: &str, fields: Vec<(&str, JsonValue)>) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.to_owned(),
                fields: fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
            },
        )
        .unwrap();
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = wefton_testkit::git::command()
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Mainref Test",
            "-c",
            "user.email=mainref@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?} failed in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn git_try(dir: &Path, args: &[&str]) -> Output {
    wefton_testkit::git::command()
        .current_dir(dir)
        .args([
            "-c",
            "user.name=Mainref Test",
            "-c",
            "user.email=mainref@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .expect("spawn git")
}

fn commit_file(dir: &Path, rel: &str, body: &str, msg: &str) -> String {
    let full = dir.join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&full, body).unwrap();
    git(dir, &["add", "--", rel]);
    git(dir, &["commit", "-qm", msg]);
    git(dir, &["rev-parse", "HEAD"])
}

fn run_cli(data: &Path, cwd: &Path, args: &[&str]) -> Output {
    let mut cmd = harness::ext::wefton_command();
    cmd.current_dir(cwd)
        .env("WEFTON_LANG", "en")
        .env(harness::ext::RUNNER_AUTO_START_ENV, "0")
        .args(args)
        .arg("--data-dir")
        .arg(data);
    cmd.output().expect("run wefton")
}

fn run_cli_stdin(data: &Path, cwd: &Path, args: &[&str], stdin: &str) -> Output {
    use std::io::Write;
    let mut cmd = harness::ext::wefton_command();
    cmd.current_dir(cwd)
        .env("WEFTON_LANG", "en")
        .env(harness::ext::RUNNER_AUTO_START_ENV, "0")
        .args(args)
        .arg("--data-dir")
        .arg(data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("run wefton");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stdin.as_bytes())
        .expect("write stdin");
    child.wait_with_output().expect("wait wefton")
}

fn out_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn err_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn last_json(out: &Output) -> Value {
    let stdout = out_str(out);
    stdout
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .unwrap_or_else(|| {
            panic!(
                "expected JSON output (exit={}): stdout={stdout} stderr={}",
                out.status,
                err_str(out)
            )
        })
}

fn setup_data_dir(root: &Path, repo: &Path) -> PathBuf {
    let data = root.join("data");
    let sandbox = data.join("sandbox");
    fs::create_dir_all(&sandbox).unwrap();
    fs::write(
        data.join("sandbox.json"),
        r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
    )
    .unwrap();
    fs::write(
        sandbox.join("authority.json"),
        r#"{"backend":"bwrap","binary":"/usr/bin/bwrap"}"#,
    )
    .unwrap();
    harness::cli::seed_settled_sandbox_authorization(&data);
    let roots = serde_json::json!({"write": [root.to_str().unwrap()]});
    fs::write(sandbox.join("approved-roots.json"), roots.to_string()).unwrap();
    let meta = if git_try(repo, &["rev-parse", "--verify", "HEAD"])
        .status
        .success()
    {
        let head = git(repo, &["rev-parse", "HEAD"]);
        let sym = git_try(repo, &["symbolic-ref", "--short", "HEAD"]);
        let branch = if sym.status.success() {
            String::from_utf8_lossy(&sym.stdout).trim().to_owned()
        } else {
            String::new()
        };
        let common = git(
            repo,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        );
        if !branch.is_empty() {
            let top = repo.to_str().unwrap();
            let id = wefton_isolation::iso_init::git_identity(top, &common, &head, &branch);
            serde_json::json!({
                "git": true,
                "toplevel": top,
                "common_dir": common,
                "head": head,
                "branch": branch,
                "identity_sha256": id,
            })
        } else {
            serde_json::json!({"git": false})
        }
    } else {
        serde_json::json!({"git": false})
    };
    fs::write(sandbox.join("git-metadata.json"), meta.to_string()).unwrap();
    data
}

fn disable_auto_start_and_diversity(data: &Path, project_id: &str) {
    let store = open_store(data);
    store
        .update("projects", project_id, None, &mut |row| {
            let policy = row
                .fields
                .entry("policy".to_owned())
                .or_insert_with(|| JsonValue::Object(BTreeMap::new()));
            if let JsonValue::Object(policy) = policy {
                policy.insert(
                    "review".to_owned(),
                    JsonValue::Object(BTreeMap::from([("diversity".to_owned(), text("off"))])),
                );
                let limits = policy
                    .entry("limits".to_owned())
                    .or_insert_with(|| JsonValue::Object(BTreeMap::new()));
                if let JsonValue::Object(limits) = limits {
                    let runner = limits
                        .entry("runner".to_owned())
                        .or_insert_with(|| JsonValue::Object(BTreeMap::new()));
                    if let JsonValue::Object(runner) = runner {
                        runner.insert("auto_start".to_owned(), JsonValue::Bool(false));
                    }
                }
            }
            let next = row.version + 1;
            row.fields.insert(
                "policyRevision".to_owned(),
                JsonValue::Number(JsonNumber::Unsigned(next)),
            );
            Ok(None)
        })
        .unwrap();
}

fn seed_agents_and_catalog(data: &Path, project_id: &str, wt: &Path, base: &str) {
    let catalog: Vec<JsonValue> = ["gpt-5.6-terra", "gpt-5.6-sol"]
        .map(|model| {
            JsonValue::Object(BTreeMap::from([
                ("model".to_owned(), text(model)),
                ("cli".to_owned(), text("openai.codex")),
                ("cliId".to_owned(), text(model)),
                (
                    "efforts".to_owned(),
                    JsonValue::Array(vec![text("low"), text("high")]),
                ),
            ]))
        })
        .into();
    let global = open_store(data);
    if global.get("model-policy", "policy").unwrap().is_none() {
        put(
            &global,
            "model-policy",
            "policy",
            vec![("catalog", JsonValue::Array(catalog))],
        );
    }
    let proj_dir = data.join("projects").join(project_id);
    fs::create_dir_all(&proj_dir).unwrap();
    let pstore = open_store(&proj_dir);
    for (id, role, name, model) in [
        (WORKER, "worker", "worker", "gpt-5.6-terra"),
        (REVIEWER, "reviewer", "reviewer", "gpt-5.6-sol"),
        (LEADER, "leader", "leader", "gpt-5.6-terra"),
    ] {
        let mut fields = vec![
            ("projectId", text(project_id)),
            ("role", text(role)),
            ("name", text(name)),
            ("status", text("IDLE")),
            ("runtimePluginId", text("openai.codex")),
            ("modelId", text(model)),
            ("effort", text("high")),
            ("createdAt", text("2025-01-01T00:00:00.000Z")),
            (
                "modelSelection",
                JsonValue::Object(BTreeMap::from([
                    ("model".to_owned(), text("explicit")),
                    ("effort".to_owned(), text("explicit")),
                ])),
            ),
        ];
        if id == WORKER {
            fields.push(("worktree", text(wt.to_str().unwrap())));
            fields.push(("worktreePath", text(wt.to_str().unwrap())));
            fields.push(("base", text(base)));
        }
        put(&pstore, "agents", id, fields);
    }
    put(
        &pstore,
        "leases",
        project_id,
        vec![
            ("leaderId", text(LEADER)),
            ("expiresAt", text("2099-01-01T00:00:00.000Z")),
            ("epoch", JsonValue::Number(JsonNumber::Unsigned(1))),
        ],
    );
}

fn clone_seat(root: &Path, repo: &Path, project_id: &str, name: &str, base: &str) -> PathBuf {
    let wt = root.join("worktrees").join(project_id).join(name);
    if !wt.join(".git").exists() {
        fs::create_dir_all(wt.parent().unwrap()).unwrap();
        git(
            root,
            &["clone", "-q", repo.to_str().unwrap(), wt.to_str().unwrap()],
        );
    } else if wt.join(".git/shallow").exists() {
        git(&wt, &["fetch", "-q", "--unshallow", repo.to_str().unwrap()]);
    }
    let branch = wefton_projects::worktree_alloc::branch_name_for(Some(name), project_id).unwrap();
    git(&wt, &["checkout", "-q", "-B", &branch, base]);
    wt
}

fn push_worker_branch_to_repo(repo: &Path, wt: &Path, project_id: &str, name: &str) -> String {
    let branch = wefton_projects::worktree_alloc::branch_name_for(Some(name), project_id).unwrap();
    let tip = git(wt, &["rev-parse", "HEAD"]);
    git(
        repo,
        &[
            "fetch",
            "-q",
            wt.to_str().unwrap(),
            &format!("refs/heads/{branch}:refs/heads/{branch}"),
        ],
    );
    tip
}

fn full_run_for_branch(branch: &str) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", branch]);
    commit_file(&repo, "file.txt", "base\n", "initial");
    commit_file(&repo, "keep.txt", "keep\n", "keep");
    let base = git(&repo, &["rev-parse", "HEAD"]);
    let full_ref = format!("refs/heads/{branch}");
    assert_eq!(git(&repo, &["rev-parse", &full_ref]), base);

    let data = setup_data_dir(&root, &repo);

    // 1. REAL `wefton project open`
    let open = run_cli(
        &data,
        &repo,
        &[
            "project",
            "open",
            "--actor",
            HUMAN,
            "--name",
            "demo",
            "--repo",
            repo.to_str().unwrap(),
        ],
    );
    assert!(open.status.success(), "open failed: {}", err_str(&open));
    let opened = last_json(&open);
    let project_id = opened["id"].as_str().unwrap().to_owned();
    assert_eq!(opened["mainRef"], full_ref);
    assert_eq!(opened["mainBranch"], branch);
    let stored = open_store(&data)
        .get("projects", &project_id)
        .unwrap()
        .unwrap();
    assert_eq!(stored.fields.get("mainRef"), Some(&text(&full_ref)));

    disable_auto_start_and_diversity(&data, &project_id);
    let seat = clone_seat(&data, &repo, &project_id, "worker", &base);
    seed_agents_and_catalog(&data, &project_id, &seat, &base);

    // 2. REAL `wefton task create` — warns using `<branch>`, not hardcoded `main`.
    let brief = root.join("brief1.md");
    fs::write(
        &brief,
        "goal: edit file\nentries: file.txt; missing-entry.txt; new:created.txt\nacceptance: ok\nconstraints: local\n",
    )
    .unwrap();
    let create = run_cli(
        &data,
        &repo,
        &[
            "task",
            "create",
            "--brief-file",
            brief.to_str().unwrap(),
            "--request-id",
            "t1",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        create.status.success(),
        "create failed: {}",
        err_str(&create)
    );
    let create_out = out_str(&create);
    assert!(
        create_out.contains(&format!(
            "warning: entries path missing-entry.txt is not on {branch}"
        )),
        "expected branch-named warning, got: {create_out}"
    );
    assert!(
        !create_out.contains("file.txt is not on"),
        "existing entry must not warn: {create_out}"
    );
    let pstore = open_store(&data.join("projects").join(&project_id));
    let tasks = pstore.list("tasks", &|_| true).unwrap();
    assert_eq!(tasks.len(), 1);
    let task_id = tasks[0].id.clone();

    // Assign task to worker at `base`.
    let assign_task = pstore.update("tasks", &task_id, None, &mut |row| {
        row.fields.insert("state".to_owned(), text("ASSIGNED"));
        row.fields.insert("assignee".to_owned(), text(WORKER));
        row.fields.insert("assignedBase".to_owned(), text(&base));
        row.fields.insert(
            "ownerEpoch".to_owned(),
            JsonValue::Number(JsonNumber::Unsigned(1)),
        );
        Ok(None)
    });
    assert!(assign_task.is_ok());

    // 3. Worker commits and reports via REAL `wefton task report`.
    let worker_tip = commit_file(&seat, "file.txt", "worker\n", "worker change");
    let report = run_cli(
        &data,
        &repo,
        &[
            "task",
            "report",
            &task_id,
            "--project",
            &project_id,
            "--actor",
            WORKER_ACTOR,
            "--owner-epoch",
            "1",
            "--summary",
            &format!("TASK_REPORT {task_id}: COMPLETE tip={worker_tip} done"),
        ],
    );
    assert!(
        report.status.success(),
        "report failed: {}",
        err_str(&report)
    );

    // 4. REAL `wefton review assign`, `record PASS`, `verify`.
    let rev_assign = run_cli(
        &data,
        &repo,
        &[
            "review",
            "assign",
            &task_id,
            "--project",
            &project_id,
            "--reviewer",
            REVIEWER,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        rev_assign.status.success(),
        "review assign failed: {}",
        err_str(&rev_assign)
    );
    let req_id = last_json(&rev_assign)["review_request"]["message_id"]
        .as_str()
        .expect("review request message")
        .to_owned();
    let rec = run_cli(
        &data,
        &repo,
        &[
            "review",
            "record",
            &task_id,
            "--reviewer",
            REVIEWER,
            "--verdict",
            "PASS",
            "--request",
            &req_id,
            "--project",
            &project_id,
            "--actor",
            REVIEWER_ACTOR,
        ],
    );
    assert!(
        rec.status.success(),
        "review record failed: {}",
        err_str(&rec)
    );
    let verify = run_cli(
        &data,
        &repo,
        &[
            "review",
            "verify",
            "--task",
            &task_id,
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        verify.status.success(),
        "verify failed: {}",
        err_str(&verify)
    );
    assert!(
        err_str(&verify).contains(&format!("--expect-main {base}")),
        "verify next line must name expect-main={base}: stderr={}",
        err_str(&verify)
    );

    // 5. Advance `<branch>` with a conflicting commit, trigger join via REAL `review promote`.
    let moved_main = commit_file(&repo, "file.txt", "upstream\n", "upstream change");
    let worker_branch =
        wefton_projects::worktree_alloc::branch_name_for(Some("worker"), &project_id).unwrap();
    push_worker_branch_to_repo(&repo, &seat, &project_id, "worker");
    let promote_conflict = run_cli(
        &data,
        &repo,
        &[
            "review",
            "promote",
            "--task",
            &task_id,
            "--project",
            &project_id,
            "--actor",
            HUMAN,
            "--integration-ref",
            &format!("refs/heads/{worker_branch}"),
            "--expect-main",
            &moved_main,
        ],
    );
    assert!(
        !promote_conflict.status.success(),
        "conflict must trigger join"
    );
    let conflict_out = format!(
        "{}\n{}",
        out_str(&promote_conflict),
        err_str(&promote_conflict)
    );
    assert!(
        conflict_out.contains("join_sent") && conflict_out.contains(branch),
        "join_sent must name {branch}: {conflict_out}"
    );

    // Worker fetches `<branch>` and merges it, resolves, reports.
    git(&seat, &["fetch", "-q", repo.to_str().unwrap(), &full_ref]);
    let merge_res = git_try(&seat, &["merge", "--no-edit", "FETCH_HEAD"]);
    assert!(!merge_res.status.success(), "merge must conflict");
    fs::write(seat.join("file.txt"), "upstream\nworker\n").unwrap();
    git(&seat, &["add", "file.txt"]);
    git(&seat, &["commit", "-qm", "join with branch"]);
    let join_tip = git(&seat, &["rev-parse", "HEAD"]);
    let join_report = run_cli(
        &data,
        &repo,
        &[
            "task",
            "report",
            &task_id,
            "--project",
            &project_id,
            "--actor",
            WORKER_ACTOR,
            "--owner-epoch",
            "1",
            "--summary",
            &format!("TASK_REPORT {task_id}: COMPLETE tip={join_tip} joined"),
        ],
    );
    assert!(
        join_report.status.success(),
        "join report failed: stdout={} stderr={}",
        out_str(&join_report),
        err_str(&join_report)
    );

    // Join review PASS.
    let join_assign = run_cli(
        &data,
        &repo,
        &[
            "review",
            "assign",
            &task_id,
            "--project",
            &project_id,
            "--reviewer",
            REVIEWER,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        join_assign.status.success(),
        "join assign failed: {}",
        err_str(&join_assign)
    );
    let join_req_id = last_json(&join_assign)["review_request"]["message_id"]
        .as_str()
        .expect("join review request message")
        .to_owned();
    let join_rec = run_cli(
        &data,
        &repo,
        &[
            "review",
            "record",
            &task_id,
            "--reviewer",
            REVIEWER,
            "--verdict",
            "PASS",
            "--request",
            &join_req_id,
            "--project",
            &project_id,
            "--actor",
            REVIEWER_ACTOR,
        ],
    );
    assert!(
        join_rec.status.success(),
        "join record failed: {}",
        err_str(&join_rec)
    );

    // 6. REAL `wefton review promote` onto `refs/heads/<branch>`.
    push_worker_branch_to_repo(&repo, &seat, &project_id, "worker");
    let promoted = run_cli(
        &data,
        &repo,
        &[
            "review",
            "promote",
            "--task",
            &task_id,
            "--project",
            &project_id,
            "--actor",
            HUMAN,
            "--integration-ref",
            &format!("refs/heads/{worker_branch}"),
            "--expect-main",
            &moved_main,
        ],
    );
    assert!(
        promoted.status.success(),
        "promote failed: stdout={} stderr={}",
        out_str(&promoted),
        err_str(&promoted)
    );
    assert!(
        out_str(&promoted).contains(&format!(
            "Promoted {branch} from {moved_main} to {join_tip}"
        )),
        "promote output must name {branch}: {}",
        out_str(&promoted)
    );
    assert_eq!(git(&repo, &["rev-parse", &full_ref]), join_tip);
    if branch != "main" {
        assert!(
            !git_try(
                &repo,
                &["rev-parse", "--verify", "--quiet", "refs/heads/main"]
            )
            .status
            .success(),
            "refs/heads/main must never be created for branch {branch}"
        );
    }

    // 7. REAL `wefton task close` settles as merged into `<branch>`.
    let closed = run_cli(
        &data,
        &repo,
        &[
            "task",
            "close",
            &task_id,
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        closed.status.success(),
        "close failed: {}",
        err_str(&closed)
    );
    let closed_out = out_str(&closed);
    assert!(
        closed_out.contains("merged=true")
            && closed_out.contains(&format!("work has reached {branch}")),
        "close output must confirm merged into {branch}: {closed_out}"
    );

    // 8. Code index base build resolves `refs/heads/<branch>` even when HEAD is detached elsewhere.
    git(&repo, &["checkout", "-q", "--detach", &join_tip]);
    let _side_commit = commit_file(&repo, "side.txt", "side\n", "side branch");
    let index_ok = wefton::code_index_triggers::trigger_base_build_with(
        &data,
        &project_id,
        &repo,
        &NoGrammarsExtractor,
    );
    assert!(index_ok, "code index build must resolve {full_ref}");
    let paths = RepoIndexPaths::new(&data, &project_id).unwrap();
    let ptr = GenerationPointer::read_file(&paths.base_pointer_path()).unwrap();
    assert_eq!(
        ptr.commit, join_tip,
        "code index must track {full_ref}, not detached HEAD"
    );

    // Restore HEAD to `<branch>` before second task promotion.
    git(&repo, &["checkout", "-q", branch]);
    git(&repo, &["reset", "-q", "--hard", &join_tip]);

    // 9. Second task on the same `<branch>` end-to-end.
    let brief2 = root.join("brief2.md");
    fs::write(
        &brief2,
        "goal: second task\nentries: new:second.txt\nacceptance: ok\nconstraints: local\n",
    )
    .unwrap();
    let create2 = run_cli(
        &data,
        &repo,
        &[
            "task",
            "create",
            "--brief-file",
            brief2.to_str().unwrap(),
            "--request-id",
            "t2",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        create2.status.success(),
        "create2 failed: {}",
        err_str(&create2)
    );
    let tasks = pstore.list("tasks", &|_| true).unwrap();
    let task2_id = tasks
        .iter()
        .find(|t| t.id != task_id)
        .expect("second task")
        .id
        .clone();
    pstore
        .update("tasks", &task2_id, None, &mut |row| {
            row.fields.insert("state".to_owned(), text("ASSIGNED"));
            row.fields.insert("assignee".to_owned(), text(WORKER));
            row.fields
                .insert("assignedBase".to_owned(), text(&join_tip));
            row.fields.insert(
                "ownerEpoch".to_owned(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            Ok(None)
        })
        .unwrap();
    let tip2 = commit_file(&seat, "second.txt", "two\n", "second change");
    let rep2 = run_cli(
        &data,
        &repo,
        &[
            "task",
            "report",
            &task2_id,
            "--project",
            &project_id,
            "--actor",
            WORKER_ACTOR,
            "--owner-epoch",
            "1",
            "--summary",
            &format!("TASK_REPORT {task2_id}: COMPLETE tip={tip2} second done"),
        ],
    );
    assert!(rep2.status.success(), "rep2 failed: {}", err_str(&rep2));
    let assign2 = run_cli(
        &data,
        &repo,
        &[
            "review",
            "assign",
            &task2_id,
            "--project",
            &project_id,
            "--reviewer",
            REVIEWER,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        assign2.status.success(),
        "assign2 failed: {}",
        err_str(&assign2)
    );
    let req2 = last_json(&assign2)["review_request"]["message_id"]
        .as_str()
        .expect("review2 request message")
        .to_owned();
    let rec2 = run_cli(
        &data,
        &repo,
        &[
            "review",
            "record",
            &task2_id,
            "--reviewer",
            REVIEWER,
            "--verdict",
            "PASS",
            "--request",
            &req2,
            "--project",
            &project_id,
            "--actor",
            REVIEWER_ACTOR,
        ],
    );
    assert!(rec2.status.success(), "rec2 failed: {}", err_str(&rec2));
    push_worker_branch_to_repo(&repo, &seat, &project_id, "worker");
    let prom2 = run_cli(
        &data,
        &repo,
        &[
            "review",
            "promote",
            "--task",
            &task2_id,
            "--project",
            &project_id,
            "--actor",
            HUMAN,
            "--integration-ref",
            &format!("refs/heads/{worker_branch}"),
            "--expect-main",
            &join_tip,
        ],
    );
    assert!(prom2.status.success(), "prom2 failed: {}", err_str(&prom2));
    assert_eq!(git(&repo, &["rev-parse", &full_ref]), tip2);
    let close2 = run_cli(
        &data,
        &repo,
        &[
            "task",
            "close",
            &task2_id,
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        close2.status.success(),
        "close2 failed: {}",
        err_str(&close2)
    );
    assert!(out_str(&close2).contains("merged=true"));
}

#[test]
fn real_iso_mainref_full_run_main() {
    use crate::harness::sandbox_skip::skip_unmapped_root;
    if skip_unmapped_root() {
        return;
    }
    full_run_for_branch("main");
}

#[test]
fn real_iso_mainref_full_run_master() {
    use crate::harness::sandbox_skip::skip_unmapped_root;
    if skip_unmapped_root() {
        return;
    }
    full_run_for_branch("master");
}

#[test]
fn real_iso_mainref_full_run_release_slash() {
    use crate::harness::sandbox_skip::skip_unmapped_root;
    if skip_unmapped_root() {
        return;
    }
    full_run_for_branch("release/2.x");
}

#[test]
fn mainref_branch_renamed_and_repaired() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "master"]);
    let base = commit_file(&repo, "file.txt", "base\n", "initial");
    let data = setup_data_dir(&root, &repo);

    let open = run_cli(
        &data,
        &repo,
        &[
            "project",
            "open",
            "--actor",
            HUMAN,
            "--name",
            "demo",
            "--repo",
            repo.to_str().unwrap(),
        ],
    );
    assert!(open.status.success(), "open failed: {}", err_str(&open));
    let project_id = last_json(&open)["id"].as_str().unwrap().to_owned();
    disable_auto_start_and_diversity(&data, &project_id);
    let seat = clone_seat(&root, &repo, &project_id, "worker", &base);
    seed_agents_and_catalog(&data, &project_id, &seat, &base);

    // Create and report a task before renaming master -> trunk.
    let brief = root.join("brief.md");
    fs::write(
        &brief,
        "goal: rename test\nentries: file.txt\nacceptance: ok\nconstraints: local\n",
    )
    .unwrap();
    let create = run_cli(
        &data,
        &repo,
        &[
            "task",
            "create",
            "--brief-file",
            brief.to_str().unwrap(),
            "--request-id",
            "r1",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(create.status.success(), "{}", err_str(&create));
    let pstore = open_store(&data.join("projects").join(&project_id));
    let task_id = pstore.list("tasks", &|_| true).unwrap()[0].id.clone();
    let create_cancel = run_cli(
        &data,
        &repo,
        &[
            "task",
            "create",
            "--brief-file",
            brief.to_str().unwrap(),
            "--request-id",
            "r-cancel",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        create_cancel.status.success(),
        "{}",
        err_str(&create_cancel)
    );
    let cancel_id = pstore.list("tasks", &|row| row.id != task_id).unwrap()[0]
        .id
        .clone();
    let tip = commit_file(&seat, "file.txt", "work\n", "work");
    pstore
        .update("tasks", &task_id, None, &mut |row| {
            row.fields.insert("state".to_owned(), text("REPORTED"));
            row.fields.insert("assignee".to_owned(), text(WORKER));
            row.fields.insert("assignedBase".to_owned(), text(&base));
            row.fields.insert("tip".to_owned(), text(&tip));
            row.fields.insert(
                "reportRevision".to_owned(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            row.fields.insert(
                "reviews".to_owned(),
                JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([
                    ("id".to_owned(), text("rev_1")),
                    ("verdict".to_owned(), text("PASS")),
                    ("reviewedOid".to_owned(), text(&tip)),
                    ("reviewerAgentId".to_owned(), text(REVIEWER)),
                    (
                        "artifact".to_owned(),
                        JsonValue::Object(BTreeMap::from([("head".to_owned(), text(&tip))])),
                    ),
                    ("reviewer_tier".to_owned(), text("verified")),
                    (
                        "reportRevision".to_owned(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                ]))]),
            );
            Ok(None)
        })
        .unwrap();

    // Rename `master` -> `trunk` without updating project's `mainRef`.
    git(&repo, &["branch", "-m", "master", "trunk"]);

    let assert_one_refusal = |what: &str, msg: &str| {
        assert!(
            msg.contains("main_branch_missing")
                && msg.contains("master")
                && msg.contains("wefton project set-main-branch"),
            "{what} must return THE ONE refusal naming master and set-main-branch: {msg}"
        );
    };

    // 1. task create refuses and creates nothing.
    let before_count = pstore.list("tasks", &|_| true).unwrap().len();
    let bad_create = run_cli(
        &data,
        &repo,
        &[
            "task",
            "create",
            "--brief-file",
            brief.to_str().unwrap(),
            "--request-id",
            "r2",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(!bad_create.status.success());
    assert_one_refusal("task create", &err_str(&bad_create));
    assert_eq!(pstore.list("tasks", &|_| true).unwrap().len(), before_count);

    // 2. review promote refuses with THE ONE refusal.
    let worker_branch =
        wefton_projects::worktree_alloc::branch_name_for(Some("worker"), &project_id).unwrap();
    push_worker_branch_to_repo(&repo, &seat, &project_id, "worker");
    let bad_promote = run_cli(
        &data,
        &repo,
        &[
            "review",
            "promote",
            "--task",
            &task_id,
            "--project",
            &project_id,
            "--actor",
            HUMAN,
            "--integration-ref",
            &format!("refs/heads/{worker_branch}"),
            "--expect-main",
            &base,
        ],
    );
    assert!(!bad_promote.status.success());
    assert_one_refusal(
        "review promote",
        &format!("{}\n{}", out_str(&bad_promote), err_str(&bad_promote)),
    );

    // 3. task close refuses and leaves task REPORTED.
    let bad_close = run_cli(
        &data,
        &repo,
        &[
            "task",
            "close",
            &task_id,
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(!bad_close.status.success());
    assert_one_refusal("task close", &err_str(&bad_close));
    assert_eq!(
        pstore
            .get("tasks", &task_id)
            .unwrap()
            .unwrap()
            .fields
            .get("state"),
        Some(&text("REPORTED"))
    );

    // Force may cancel unfinished tasks, but a reported task closes as DONE.
    // A missing main branch must be reported before that state is committed.
    let forced_close = run_cli(
        &data,
        &repo,
        &[
            "task",
            "close",
            &task_id,
            "--force",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(!forced_close.status.success());
    assert_one_refusal("forced task close", &err_str(&forced_close));
    assert_eq!(
        pstore
            .get("tasks", &task_id)
            .unwrap()
            .unwrap()
            .fields
            .get("state"),
        Some(&text("REPORTED"))
    );
    let cancelled = run_cli(
        &data,
        &repo,
        &[
            "task",
            "close",
            &cancel_id,
            "--force",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(cancelled.status.success(), "{}", err_str(&cancelled));
    assert_eq!(
        pstore
            .get("tasks", &cancel_id)
            .unwrap()
            .unwrap()
            .fields
            .get("state"),
        Some(&text("CANCELLED"))
    );

    // 4. project checks refresh refuses with THE ONE refusal.
    let bad_refresh = run_cli(
        &data,
        &repo,
        &[
            "project",
            "checks",
            "refresh",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(!bad_refresh.status.success());
    assert_one_refusal("project checks refresh", &err_str(&bad_refresh));

    // 5. code_index_triggers refuses to build instead of falling back to HEAD.
    let global = open_store(&data);
    assert!(
        !wefton::code_index_triggers::trigger_base_build_with(
            &data,
            &project_id,
            &repo,
            &NoGrammarsExtractor,
        ),
        "code index build must refuse when mainRef is missing"
    );

    // 7. Reopen with different --main-branch refuses naming set-main-branch.
    let bad_reopen = run_cli(
        &data,
        &repo,
        &[
            "project",
            "open",
            "--actor",
            HUMAN,
            "--repo",
            repo.to_str().unwrap(),
            "--main-branch",
            "trunk",
        ],
    );
    assert!(!bad_reopen.status.success());
    assert!(
        err_str(&bad_reopen).contains("wefton project set-main-branch trunk"),
        "{}",
        err_str(&bad_reopen)
    );

    // 8. Worker cannot run set-main-branch; nonexistent branch is refused.
    let worker_set = run_cli(
        &data,
        &repo,
        &[
            "project",
            "set-main-branch",
            "trunk",
            "--project",
            &project_id,
            "--actor",
            WORKER_ACTOR,
        ],
    );
    assert!(
        !worker_set.status.success(),
        "worker must not change mainRef"
    );

    let missing_set = run_cli(
        &data,
        &repo,
        &[
            "project",
            "set-main-branch",
            "no-such-branch",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(!missing_set.status.success());
    assert!(
        err_str(&missing_set).contains("no-such-branch"),
        "{}",
        err_str(&missing_set)
    );

    // An open task still blocks the repair. Dropping it preserves the worker's commits.
    let blocked = run_cli(
        &data,
        &repo,
        &[
            "project",
            "set-main-branch",
            "trunk",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(!blocked.status.success() && err_str(&blocked).contains(&task_id));
    let drop_task = || {
        run_cli(
            &data,
            &repo,
            &[
                "task",
                "close",
                &task_id,
                "--drop",
                "--reason",
                "settle before changing branches",
                "--project",
                &project_id,
                "--actor",
                HUMAN,
            ],
        )
    };
    // Cannot say that the tip is unmerged until the configured branch can be read.
    let missing = drop_task();
    assert!(!missing.status.success());
    assert_one_refusal("drop", &err_str(&missing));
    git(&repo, &["branch", "master", &base]);
    let dropped = drop_task();
    assert!(dropped.status.success(), "{}", err_str(&dropped));
    assert_eq!(git(&seat, &["rev-parse", "HEAD"]), tip);

    let blocked_by_seat = run_cli(
        &data,
        &repo,
        &[
            "project",
            "set-main-branch",
            "trunk",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(!blocked_by_seat.status.success() && err_str(&blocked_by_seat).contains(WORKER));
    // The dropped commit remains on the pushed worker branch. Give the seat
    // a clean checkout before changing the project's branch.
    git(&seat, &["checkout", "--quiet", "--detach", &base]);
    assert_eq!(git(&repo, &["rev-parse", &worker_branch]), tip);

    // 9. The human repairs mainRef once the project is quiet.
    let repaired = run_cli(
        &data,
        &repo,
        &[
            "project",
            "set-main-branch",
            "trunk",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(repaired.status.success(), "{}", err_str(&repaired));
    let repaired_json = last_json(&repaired);
    assert_eq!(repaired_json["mainRef"], "refs/heads/trunk");
    assert_eq!(repaired_json["mainBranch"], "trunk");
    assert_eq!(repaired_json["previousMainRef"], "refs/heads/master");

    let after_row = global.get("projects", &project_id).unwrap().unwrap();
    assert_eq!(
        after_row.fields.get("mainRef"),
        Some(&text("refs/heads/trunk"))
    );
    assert_eq!(repaired_json["policyConfirmed"], false);
    assert!(!after_row.fields.contains_key("policyRevision"));

    // 10. Operations succeed again on trunk.
    let ok_create = run_cli(
        &data,
        &repo,
        &[
            "task",
            "create",
            "--brief-file",
            brief.to_str().unwrap(),
            "--request-id",
            "r3",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(ok_create.status.success(), "{}", err_str(&ok_create));
    assert!(wefton::code_index_triggers::trigger_base_build_with(
        &data,
        &project_id,
        &repo,
        &NoGrammarsExtractor,
    ));
    let ptr = GenerationPointer::read_file(
        &RepoIndexPaths::new(&data, &project_id)
            .unwrap()
            .base_pointer_path(),
    )
    .unwrap();
    assert_eq!(ptr.commit, base);
}

#[test]
fn mainref_legacy_project_without_field() {
    // Case A: legacy row without mainRef + repo WITH `main` works.
    {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        let base = commit_file(&repo, "a.txt", "a\n", "init");
        let data = setup_data_dir(&root, &repo);
        let project_id = "proj_000000000000000000000000000000a1";
        let global = open_store(&data);
        put(
            &global,
            "projects",
            project_id,
            vec![
                ("name", text("legacy-main")),
                ("repo", text(repo.to_str().unwrap())),
                ("openedBy", text(HUMAN)),
                ("createdAt", text("2025-01-01T00:00:00.000Z")),
                ("policy", JsonValue::Object(BTreeMap::new())),
                ("policyRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
            ],
        );
        fs::create_dir_all(data.join("projects").join(project_id)).unwrap();
        let brief = root.join("brief.md");
        fs::write(
            &brief,
            "goal: legacy\nentries: a.txt\nacceptance: ok\nconstraints: local\n",
        )
        .unwrap();
        let created = run_cli(
            &data,
            &repo,
            &[
                "task",
                "create",
                "--brief-file",
                brief.to_str().unwrap(),
                "--request-id",
                "leg1",
                "--project",
                project_id,
                "--actor",
                HUMAN,
            ],
        );
        assert!(created.status.success(), "{}", err_str(&created));
        assert!(wefton::code_index_triggers::trigger_base_build_with(
            &data,
            project_id,
            &repo,
            &NoGrammarsExtractor,
        ));
        let ptr = GenerationPointer::read_file(
            &RepoIndexPaths::new(&data, project_id)
                .unwrap()
                .base_pointer_path(),
        )
        .unwrap();
        assert_eq!(ptr.commit, base);
    }

    // Case B: legacy row without mainRef + repo with ONLY `master` refuses with THE ONE refusal,
    // and succeeds once repaired with `wefton project set-main-branch master`.
    {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "master"]);
        let base = commit_file(&repo, "a.txt", "a\n", "init");
        let data = setup_data_dir(&root, &repo);
        let project_id = "proj_000000000000000000000000000000a2";
        let global = open_store(&data);
        put(
            &global,
            "projects",
            project_id,
            vec![
                ("name", text("legacy-master")),
                ("repo", text(repo.to_str().unwrap())),
                ("openedBy", text(HUMAN)),
                ("createdAt", text("2025-01-01T00:00:00.000Z")),
                ("policy", JsonValue::Object(BTreeMap::new())),
                ("policyRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
            ],
        );
        fs::create_dir_all(data.join("projects").join(project_id)).unwrap();
        let brief = root.join("brief.md");
        fs::write(
            &brief,
            "goal: legacy\nentries: a.txt\nacceptance: ok\nconstraints: local\n",
        )
        .unwrap();
        let refused = run_cli(
            &data,
            &repo,
            &[
                "task",
                "create",
                "--brief-file",
                brief.to_str().unwrap(),
                "--request-id",
                "leg2",
                "--project",
                project_id,
                "--actor",
                HUMAN,
            ],
        );
        assert!(!refused.status.success());
        let err = err_str(&refused);
        assert!(
            err.contains("main_branch_missing")
                && err.contains("main")
                && err.contains("wefton project set-main-branch"),
            "{err}"
        );
        let set = run_cli(
            &data,
            &repo,
            &[
                "project",
                "set-main-branch",
                "master",
                "--project",
                project_id,
                "--actor",
                HUMAN,
            ],
        );
        assert!(set.status.success(), "{}", err_str(&set));
        let ok = run_cli(
            &data,
            &repo,
            &[
                "task",
                "create",
                "--brief-file",
                brief.to_str().unwrap(),
                "--request-id",
                "leg3",
                "--project",
                project_id,
                "--actor",
                HUMAN,
            ],
        );
        assert!(ok.status.success(), "{}", err_str(&ok));
        assert!(wefton::code_index_triggers::trigger_base_build_with(
            &data,
            project_id,
            &repo,
            &NoGrammarsExtractor,
        ));
        let ptr = GenerationPointer::read_file(
            &RepoIndexPaths::new(&data, project_id)
                .unwrap()
                .base_pointer_path(),
        )
        .unwrap();
        assert_eq!(ptr.commit, base);
    }
}

#[test]
fn mainref_open_edge_cases() {
    // 1. No commit yet -> refused with repair command, nothing left behind.
    {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "trunk"]);
        let data = setup_data_dir(&root, &repo);
        let wt = root.join("wt");
        let ev = root.join("ev");
        fs::create_dir_all(&ev).unwrap();
        let out = run_cli(
            &data,
            &repo,
            &[
                "project",
                "open",
                "--actor",
                HUMAN,
                "--repo",
                repo.to_str().unwrap(),
                "--worktree",
                wt.to_str().unwrap(),
                "--evidence-dir",
                ev.to_str().unwrap(),
            ],
        );
        assert!(!out.status.success());
        let err = err_str(&out);
        assert!(err.contains("git add -A && git commit -m first"), "{err}");
        assert!(
            open_store(&data)
                .list("projects", &|_| true)
                .unwrap()
                .is_empty()
        );
        assert!(!wt.exists());
        assert_eq!(fs::read_dir(&ev).unwrap().count(), 0);
    }

    // 2. Detached HEAD without --main-branch -> refused; with --main-branch master -> succeeds.
    {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "master"]);
        let master_tip = commit_file(&repo, "m.txt", "master\n", "master init");
        let side_tip = commit_file(&repo, "s.txt", "side\n", "side");
        git(&repo, &["checkout", "-q", "--detach", &side_tip]);
        git(&repo, &["branch", "-f", "master", &master_tip]);

        let data = setup_data_dir(&root, &repo);
        let wt = root.join("wt");
        let ev = root.join("ev");
        fs::create_dir_all(&ev).unwrap();

        let detached = run_cli(
            &data,
            &repo,
            &[
                "project",
                "open",
                "--actor",
                HUMAN,
                "--repo",
                repo.to_str().unwrap(),
                "--worktree",
                wt.to_str().unwrap(),
                "--evidence-dir",
                ev.to_str().unwrap(),
            ],
        );
        assert!(!detached.status.success());
        let err = err_str(&detached);
        assert!(
            err.contains("git switch <branch>") && err.contains("--main-branch"),
            "{err}"
        );
        assert!(
            open_store(&data)
                .list("projects", &|_| true)
                .unwrap()
                .is_empty()
        );
        assert!(!wt.exists());

        // Non-existent --main-branch refused, nothing left behind.
        let missing = run_cli(
            &data,
            &repo,
            &[
                "project",
                "open",
                "--actor",
                HUMAN,
                "--repo",
                repo.to_str().unwrap(),
                "--main-branch",
                "does-not-exist",
                "--worktree",
                wt.to_str().unwrap(),
                "--evidence-dir",
                ev.to_str().unwrap(),
            ],
        );
        assert!(!missing.status.success());
        assert!(err_str(&missing).contains("does-not-exist"));
        assert!(
            open_store(&data)
                .list("projects", &|_| true)
                .unwrap()
                .is_empty()
        );
        assert!(!wt.exists());

        // Explicit --main-branch master succeeds even while HEAD is detached at side_tip!
        let ok = run_cli(
            &data,
            &repo,
            &[
                "project",
                "open",
                "--actor",
                HUMAN,
                "--repo",
                repo.to_str().unwrap(),
                "--main-branch",
                "master",
            ],
        );
        assert!(ok.status.success(), "{}", err_str(&ok));
        let opened = last_json(&ok);
        assert_eq!(opened["mainRef"], "refs/heads/master");
        assert_eq!(opened["mainBranch"], "master");
        assert_eq!(opened["head"], master_tip);

        // Reopen with same --main-branch reuses.
        let reopen_same = run_cli(
            &data,
            &repo,
            &[
                "project",
                "open",
                "--actor",
                HUMAN,
                "--repo",
                repo.to_str().unwrap(),
                "--main-branch",
                "master",
            ],
        );
        assert!(reopen_same.status.success(), "{}", err_str(&reopen_same));
        assert_eq!(last_json(&reopen_same)["reused"], true);
    }
}

#[test]
fn real_iso_mainref_seat_refresh_and_base_index_for_release_branch() {
    use crate::harness::sandbox_skip::skip_unmapped_root;
    if skip_unmapped_root() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "release/2.x"]);
    let base = commit_file(&repo, "file.txt", "base\n", "initial");
    git(&repo, &["checkout", "-q", "-b", "dev"]);
    commit_file(&repo, "dev.txt", "dev\n", "dev");

    let data = setup_data_dir(&root, &repo);

    let open = run_cli(
        &data,
        &repo,
        &[
            "project",
            "open",
            "--actor",
            HUMAN,
            "--repo",
            repo.to_str().unwrap(),
            "--main-branch",
            "release/2.x",
        ],
    );
    assert!(open.status.success(), "{}", err_str(&open));
    let project_id = last_json(&open)["id"].as_str().unwrap().to_owned();
    assert_eq!(last_json(&open)["mainRef"], "refs/heads/release/2.x");
    assert_eq!(last_json(&open)["head"], base);

    // Base index tracks refs/heads/release/2.x even while HEAD is on `dev`.
    // `project open` builds the first index in the background and holds the
    // lock meanwhile.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let built = loop {
        let built = wefton::code_index_triggers::trigger_base_build_with(
            &data,
            &project_id,
            &repo,
            &NoGrammarsExtractor,
        );
        if built || std::time::Instant::now() >= deadline {
            break built;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    assert!(
        built,
        "code index build must resolve refs/heads/release/2.x while HEAD is on dev"
    );
    let paths = RepoIndexPaths::new(&data, &project_id).unwrap();
    let ptr_initial = GenerationPointer::read_file(&paths.base_pointer_path()).unwrap();
    assert_eq!(
        ptr_initial.commit, base,
        "base/CURRENT must point to release/2.x base"
    );

    // Advance release/2.x and verify seat_refresh::stand refreshes to release/2.x tip.
    git(&repo, &["checkout", "-q", "release/2.x"]);
    let seat = clone_seat(&data, &repo, &project_id, "worker", &base);
    let pstore_dir = data.join("projects").join(&project_id);
    fs::create_dir_all(&pstore_dir).unwrap();
    let pstore = open_store(&pstore_dir);
    put(
        &pstore,
        "agents",
        WORKER,
        vec![
            ("projectId", text(&project_id)),
            ("role", text("worker")),
            ("name", text("worker")),
            ("base", text(&base)),
            ("worktree", text(seat.to_str().unwrap())),
        ],
    );
    let new_main = commit_file(&repo, "next.txt", "next\n", "advance release/2.x");
    wefton::app_entry::seat_refresh_stand(&data, &project_id, WORKER, None)
        .expect("seat refresh onto release/2.x");
    let refreshed = pstore.get("agents", WORKER).unwrap().unwrap();
    assert_eq!(refreshed.fields.get("base"), Some(&text(&new_main)));
    let moved = match refreshed.fields.get("folderMoved") {
        Some(JsonValue::Object(map)) => map,
        other => panic!("expected folderMoved object, got {other:?}"),
    };
    assert_eq!(moved.get("main"), Some(&text(&new_main)));
    assert_eq!(moved.get("mainBranch"), Some(&text("release/2.x")));

    // Base index advances to `new_main` even when HEAD is back on `dev`.
    git(&repo, &["checkout", "-q", "dev"]);
    assert!(
        wefton::code_index_triggers::trigger_base_build_with(
            &data,
            &project_id,
            &repo,
            &NoGrammarsExtractor,
        ),
        "code index build must advance on refs/heads/release/2.x while HEAD is on dev"
    );
    let ptr_after = GenerationPointer::read_file(&paths.base_pointer_path()).unwrap();
    assert_eq!(
        ptr_after.commit, new_main,
        "base/CURRENT must point to updated release/2.x tip"
    );

    // Renaming release/2.x away makes seat_refresh refuse with THE ONE refusal (never Ok(())).
    git(&repo, &["branch", "-m", "release/2.x", "release/3.x"]);
    let stand_err = wefton::app_entry::seat_refresh_stand(&data, &project_id, WORKER, None)
        .expect_err("missing release/2.x must refuse");
    assert!(
        stand_err.details.get("reason") == Some(&text("main_branch_missing"))
            && stand_err.message.contains("release/2.x")
            && stand_err.message.contains("wefton project set-main-branch"),
        "seat_refresh must return THE ONE refusal naming release/2.x and set-main-branch: {stand_err:?}"
    );
}

#[test]
fn mainref_set_main_branch_during_running_work() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "trunk"]);
    let base = commit_file(&repo, "file.txt", "base\n", "initial");
    git(&repo, &["branch", "release", &base]);

    let data = setup_data_dir(&root, &repo);
    let open = run_cli(
        &data,
        &repo,
        &[
            "project",
            "open",
            "--actor",
            HUMAN,
            "--repo",
            repo.to_str().unwrap(),
        ],
    );
    assert!(open.status.success(), "{}", err_str(&open));
    let project_id = last_json(&open)["id"].as_str().unwrap().to_owned();
    assert_eq!(last_json(&open)["mainRef"], "refs/heads/trunk");

    let pstore_dir = data.join("projects").join(&project_id);
    fs::create_dir_all(&pstore_dir).unwrap();
    let pstore = open_store(&pstore_dir);

    // Seed a publishing batch mid-promote.
    put(
        &pstore,
        "integration-batches",
        "batch-pub-1",
        vec![
            ("projectId", text(&project_id)),
            ("state", text("publishing")),
            ("base", text(&base)),
            ("stackedTip", text(&base)),
            ("integrationRef", text("refs/heads/integration/batch-pub-1")),
            ("members", JsonValue::Array(vec![text("task-old-1")])),
        ],
    );

    // Seed a task reviewed against the old branch.
    let task_tip = {
        git(&repo, &["checkout", "-q", "-b", "task-branch", &base]);
        let oid = commit_file(&repo, "task.txt", "work\n", "task work");
        git(&repo, &["checkout", "-q", "trunk"]);
        oid
    };
    put(
        &pstore,
        "tasks",
        "task-old-1",
        vec![
            ("projectId", text(&project_id)),
            ("state", text("REPORTED")),
            ("assignedBase", text(&base)),
            ("tip", text(&task_tip)),
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
            (
                "reviews",
                JsonValue::Array(vec![JsonValue::Object(
                    [
                        ("id".into(), text("rev-1")),
                        ("verdict".into(), text("PASS")),
                        ("reviewedOid".into(), text(&task_tip)),
                        (
                            "reportRevision".into(),
                            JsonValue::Number(JsonNumber::Unsigned(1)),
                        ),
                        ("reviewerAgentId".into(), text("reviewer_1")),
                    ]
                    .into(),
                )]),
            ),
        ],
    );

    // Even after a rename, the publishing intent still holds the project.
    git(&repo, &["branch", "-m", "trunk", "renamed-trunk"]);
    let blocked = run_cli(
        &data,
        &repo,
        &[
            "project",
            "set-main-branch",
            "release",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        !blocked.status.success(),
        "set-main-branch must refuse while a batch is publishing: {}",
        out_str(&blocked)
    );
    let blocked_err = err_str(&blocked);
    assert!(
        blocked_err.contains("batch-pub-1") && blocked_err.contains("task-old-1"),
        "one refusal must name the publishing batch and the open task: {blocked_err}"
    );
    let global = open_store(&data);
    let proj_still = global.get("projects", &project_id).unwrap().unwrap();
    assert_eq!(
        proj_still.fields.get("mainRef"),
        Some(&text("refs/heads/trunk")),
        "refused set-main-branch must not change mainRef"
    );

    // A ready batch still points at the old branch: changing main is refused.
    let batch = pstore
        .get("integration-batches", "batch-pub-1")
        .unwrap()
        .unwrap();
    pstore
        .update(
            "integration-batches",
            "batch-pub-1",
            Some(batch.version),
            &mut |rec| {
                rec.fields.insert("state".into(), text("ready"));
                Ok(None)
            },
        )
        .unwrap();
    let ready_blocked = run_cli(
        &data,
        &repo,
        &[
            "project",
            "set-main-branch",
            "release",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        !ready_blocked.status.success(),
        "set-main-branch must refuse while a batch waits for promotion: {}",
        out_str(&ready_blocked)
    );
    let ready_err = err_str(&ready_blocked);
    assert!(
        ready_err.contains("batch-pub-1") && ready_err.contains("ready"),
        "refusal must name the waiting batch and its state: {ready_err}"
    );

    // Settle the batch, leave the PASS review waiting: still refused.
    let batch = pstore
        .get("integration-batches", "batch-pub-1")
        .unwrap()
        .unwrap();
    pstore
        .update(
            "integration-batches",
            "batch-pub-1",
            Some(batch.version),
            &mut |rec| {
                rec.fields.insert("state".into(), text("promoted"));
                Ok(None)
            },
        )
        .unwrap();
    let review_blocked = run_cli(
        &data,
        &repo,
        &[
            "project",
            "set-main-branch",
            "release",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        !review_blocked.status.success(),
        "set-main-branch must refuse while a review waits for promotion: {}",
        out_str(&review_blocked)
    );
    assert!(
        err_str(&review_blocked).contains("task-old-1"),
        "refusal must name the waiting review: {}",
        err_str(&review_blocked)
    );

    // Close the waiting review, then a legacy row without policyRevision.
    let task = pstore.get("tasks", "task-old-1").unwrap().unwrap();
    pstore
        .update("tasks", "task-old-1", Some(task.version), &mut |rec| {
            rec.fields.insert("state".into(), text("DONE"));
            rec.fields
                .insert("integratedBatch".into(), text("batch-pub-1"));
            Ok(None)
        })
        .unwrap();
    global
        .update(
            "projects",
            &project_id,
            Some(proj_still.version),
            &mut |rec| {
                rec.fields.remove("policyRevision");
                Ok(None)
            },
        )
        .unwrap();

    // Now set-main-branch succeeds and updates mainRef. An unconfirmed
    // policy stays unconfirmed: the change does not write policyRevision.
    let switched = run_cli(
        &data,
        &repo,
        &[
            "project",
            "set-main-branch",
            "release",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(switched.status.success(), "{}", err_str(&switched));
    assert_eq!(last_json(&switched)["mainRef"], "refs/heads/release");
    assert_eq!(last_json(&switched)["previousMainRef"], "refs/heads/trunk");

    let proj_after = global.get("projects", &project_id).unwrap().unwrap();
    assert_eq!(
        proj_after.fields.get("mainRef"),
        Some(&text("refs/heads/release"))
    );
    assert!(
        !proj_after.fields.contains_key("policyRevision"),
        "unconfirmed policyRevision must stay absent after the branch change"
    );

    // The task reviewed against the old branch keeps its fresh review.
    let task_after = pstore.get("tasks", "task-old-1").unwrap().unwrap();
    let freshness =
        wefton_feature_ports::review_freshness::compare(&task_after.fields, Some(&task_tip));
    assert_eq!(freshness.state(), "fresh");
}

#[test]
fn mainref_policy_unconfirmed_stays_unconfirmed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "trunk"]);
    let base = commit_file(&repo, "file.txt", "base\n", "initial");
    git(&repo, &["branch", "release", &base]);
    let data = setup_data_dir(&root, &repo);
    let open = run_cli(
        &data,
        &repo,
        &[
            "project",
            "open",
            "--actor",
            HUMAN,
            "--repo",
            repo.to_str().unwrap(),
        ],
    );
    assert!(open.status.success(), "{}", err_str(&open));
    let project_id = last_json(&open)["id"].as_str().unwrap().to_owned();
    let global = open_store(&data);
    let row = global.get("projects", &project_id).unwrap().unwrap();
    global
        .update("projects", &project_id, Some(row.version), &mut |rec| {
            rec.fields.remove("policyRevision");
            Ok(None)
        })
        .unwrap();
    let switched = run_cli(
        &data,
        &repo,
        &[
            "project",
            "set-main-branch",
            "release",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(switched.status.success(), "{}", err_str(&switched));
    let after = global.get("projects", &project_id).unwrap().unwrap();
    assert_eq!(
        after.fields.get("mainRef"),
        Some(&text("refs/heads/release"))
    );
    assert!(
        !after.fields.contains_key("policyRevision"),
        "absent policyRevision must stay absent"
    );

    // A revision equal to the next branch write's row version cannot confirm policy.
    let future = after.version + 2;
    global
        .update("projects", &project_id, Some(after.version), &mut |rec| {
            rec.fields.insert(
                "policyRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(future)),
            );
            Ok(None)
        })
        .unwrap();
    git(&repo, &["branch", "other", &base]);
    let switched_again = run_cli(
        &data,
        &repo,
        &[
            "project",
            "set-main-branch",
            "other",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        switched_again.status.success(),
        "{}",
        err_str(&switched_again)
    );
    let after_stale = global.get("projects", &project_id).unwrap().unwrap();
    assert!(
        !after_stale.fields.contains_key("policyRevision"),
        "branch change confirmed a future revision: {after_stale:?}"
    );
}

#[test]
fn mainref_open_join_refuses_branch_change() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "trunk"]);
    let base = commit_file(&repo, "file.txt", "base\n", "initial");
    git(&repo, &["branch", "release", &base]);
    let data = setup_data_dir(&root, &repo);
    let open = run_cli(
        &data,
        &repo,
        &[
            "project",
            "open",
            "--actor",
            HUMAN,
            "--repo",
            repo.to_str().unwrap(),
        ],
    );
    assert!(open.status.success(), "{}", err_str(&open));
    let project_id = last_json(&open)["id"].as_str().unwrap().to_owned();
    let pstore_dir = data.join("projects").join(&project_id);
    fs::create_dir_all(&pstore_dir).unwrap();
    let pstore = open_store(&pstore_dir);
    put(
        &pstore,
        "tasks",
        "task-join-1",
        vec![
            ("projectId", text(&project_id)),
            ("state", text("IN_PROGRESS")),
            ("assignedBase", text(&base)),
            ("tip", text(&base)),
            (
                "restack",
                JsonValue::Object(
                    [
                        ("kind".into(), text("join")),
                        ("state".into(), text("pending")),
                        ("target".into(), text(&base)),
                        ("reviewed".into(), text(&base)),
                        ("oldBase".into(), text(&base)),
                    ]
                    .into(),
                ),
            ),
        ],
    );
    let blocked = run_cli(
        &data,
        &repo,
        &[
            "project",
            "set-main-branch",
            "release",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        !blocked.status.success(),
        "open join must refuse the branch change: {}",
        out_str(&blocked)
    );
    let err = err_str(&blocked);
    assert!(
        err.contains("task-join-1") && err.contains("join"),
        "refusal must name the open join: {err}"
    );
    let still = open_store(&data)
        .get("projects", &project_id)
        .unwrap()
        .unwrap();
    assert_eq!(still.fields.get("mainRef"), Some(&text("refs/heads/trunk")));
}

fn open_trunk_project(root: &Path, repo: &Path) -> (PathBuf, String, String) {
    let data = setup_data_dir(root, repo);
    let open = run_cli(
        &data,
        repo,
        &[
            "project",
            "open",
            "--actor",
            HUMAN,
            "--repo",
            repo.to_str().unwrap(),
        ],
    );
    assert!(open.status.success(), "{}", err_str(&open));
    let project_id = last_json(&open)["id"].as_str().unwrap().to_owned();
    disable_auto_start_and_diversity(&data, &project_id);
    let base = git(repo, &["rev-parse", "HEAD"]);
    let seat = clone_seat(&data, repo, &project_id, "worker", &base);
    seed_agents_and_catalog(&data, &project_id, &seat, &base);
    (data, project_id, base)
}

#[test]
fn mainref_reserved_names_are_rejected_at_open_and_set() {
    for reserved in ["integration", "wefton"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "trunk"]);
        commit_file(&repo, "a.txt", "a\n", "init");
        git(&repo, &["branch", reserved]);
        let data = setup_data_dir(&root, &repo);
        let explicit = run_cli(
            &data,
            &repo,
            &[
                "project",
                "open",
                "--actor",
                HUMAN,
                "--repo",
                repo.to_str().unwrap(),
                "--main-branch",
                reserved,
            ],
        );
        assert!(
            !explicit.status.success(),
            "explicit {reserved}: {}",
            out_str(&explicit)
        );
        assert!(
            err_str(&explicit).contains("reserved"),
            "{}",
            err_str(&explicit)
        );
        assert!(
            open_store(&data)
                .list("projects", &|_| true)
                .unwrap()
                .is_empty()
        );

        git(&repo, &["checkout", "-q", reserved]);
        let inferred = run_cli(
            &data,
            &repo,
            &[
                "project",
                "open",
                "--actor",
                HUMAN,
                "--repo",
                repo.to_str().unwrap(),
            ],
        );
        assert!(
            !inferred.status.success(),
            "inferred {reserved}: {}",
            out_str(&inferred)
        );
        git(&repo, &["checkout", "-q", "trunk"]);
        let open = run_cli(
            &data,
            &repo,
            &[
                "project",
                "open",
                "--actor",
                HUMAN,
                "--repo",
                repo.to_str().unwrap(),
            ],
        );
        assert!(open.status.success(), "{}", err_str(&open));
        let project = last_json(&open)["id"].as_str().unwrap().to_owned();
        for spelling in [reserved.to_owned(), format!("refs/heads/{reserved}")] {
            let set = run_cli(
                &data,
                &repo,
                &[
                    "project",
                    "set-main-branch",
                    &spelling,
                    "--project",
                    &project,
                    "--actor",
                    HUMAN,
                ],
            );
            assert!(!set.status.success(), "set {spelling}: {}", out_str(&set));
            assert!(err_str(&set).contains("reserved"), "{}", err_str(&set));
        }
        let row = open_store(&data)
            .get("projects", &project)
            .unwrap()
            .unwrap();
        assert_eq!(row.fields.get("mainRef"), Some(&text("refs/heads/trunk")));
        let store = open_store(&data);
        store
            .update("projects", &project, None, &mut |row| {
                row.fields
                    .insert("mainRef".into(), text(&format!("refs/heads/{reserved}")));
                Ok(None)
            })
            .unwrap();
        let reopen = run_cli(
            &data,
            &repo,
            &[
                "project",
                "open",
                "--actor",
                HUMAN,
                "--repo",
                repo.to_str().unwrap(),
            ],
        );
        assert!(
            !reopen.status.success(),
            "reopened reserved {reserved}: {}",
            out_str(&reopen)
        );
        assert!(
            err_str(&reopen).contains("set-main-branch"),
            "{}",
            err_str(&reopen)
        );
        let repair = run_cli(
            &data,
            &repo,
            &[
                "project",
                "set-main-branch",
                "trunk",
                "--project",
                &project,
                "--actor",
                HUMAN,
            ],
        );
        assert!(repair.status.success(), "{}", err_str(&repair));

        // The command the refusal prints runs as it is pasted.
        let refusal = err_str(&reopen);
        let printed = refusal
            .split("with wefton ")
            .nth(1)
            .and_then(|rest| rest.split(" / ").next())
            .unwrap_or_else(|| panic!("no command: {refusal}"))
            .trim()
            .replace("<name>", "trunk");
        let repaired = harness::ext::wefton_command()
            .current_dir(&repo)
            .env("WEFTON_LANG", "en")
            .env(harness::ext::RUNNER_AUTO_START_ENV, "0")
            .env_remove("WEFTON_DATA_DIR")
            .args(printed.split_whitespace())
            .output()
            .expect("run the printed command");
        assert!(
            repaired.status.success(),
            "{printed}: {}",
            err_str(&repaired)
        );
    }
}

#[test]
fn mainref_review_unreadable_seat_needs_notice() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "trunk"]);
    commit_file(&repo, "base", "base\n", "initial");
    let (data, project, base) = open_trunk_project(&root, &repo);
    let seat = data.join("worktrees").join(&project).join("worker");
    let pstore = open_store(&data.join("projects").join(&project));
    put(
        &pstore,
        "tasks",
        "held",
        vec![
            ("projectId", text(&project)),
            ("state", text("IN_PROGRESS")),
            ("assignee", text(WORKER)),
            ("assignedBase", text(&base)),
        ],
    );
    fs::write(seat.join("untracked"), "keep me").unwrap();
    commit_file(&repo, "main-update", "advance\n", "advance");
    let refused = wefton::app_entry::seat_refresh_stand(&data, &project, WORKER, None);
    assert!(
        refused.is_err(),
        "refresh accepted the occupied seat: {refused:?}"
    );
    fs::rename(seat.join(".git"), seat.join(".git-unreadable")).unwrap();
    let error = wefton::app_entry::seat_refresh_stand(&data, &project, WORKER, None)
        .expect_err("an unreadable seat cannot be assigned");
    assert_eq!(error.details.get("reason"), Some(&text("seat_unreadable")));
    let same_task = wefton::app_entry::seat_refresh_stand(&data, &project, WORKER, Some("held"))
        .expect_err("an unreadable seat cannot resume the same task");
    assert_eq!(
        same_task.details.get("reason"),
        Some(&text("seat_unreadable"))
    );
    assert_eq!(
        fs::read_to_string(seat.join("untracked")).unwrap(),
        "keep me"
    );
    let agent = pstore.get("agents", WORKER).unwrap().unwrap();
    assert_eq!(agent.fields.get("base"), Some(&text(&base)));

    pstore
        .update("tasks", "held", None, &mut |row| {
            row.fields.insert("state".into(), text("CANCELLED"));
            Ok(None)
        })
        .unwrap();
    let error = wefton::app_entry::seat_refresh_stand(&data, &project, WORKER, None)
        .expect_err("an unreadable seat stays untouched even without an open task");
    assert_eq!(error.details.get("reason"), Some(&text("seat_unreadable")));
    assert_eq!(
        fs::read_to_string(seat.join("untracked")).unwrap(),
        "keep me"
    );
}

#[test]
fn mainref_review_new_tip_is_not_old_batch_tip() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "trunk"]);
    commit_file(&repo, "base", "base\n", "initial");
    let (data, project, base) = open_trunk_project(&root, &repo);
    let seat = data.join("worktrees").join(&project).join("worker");
    let tip = commit_file(&seat, "work", "new report\n", "work");
    let brief = root.join("brief.md");
    fs::write(
        &brief,
        "goal: edit work\nentries: work\nacceptance: ok\nconstraints: local\n",
    )
    .unwrap();
    let create = run_cli(
        &data,
        &repo,
        &[
            "task",
            "create",
            "--brief-file",
            brief.to_str().unwrap(),
            "--request-id",
            "new-tip",
            "--project",
            &project,
            "--actor",
            HUMAN,
        ],
    );
    assert!(create.status.success(), "{}", err_str(&create));
    let store = open_store(&data.join("projects").join(&project));
    let task = store.list("tasks", &|_| true).unwrap().remove(0);
    let batch = "batch-old";
    put(
        &store,
        "integration-batches",
        batch,
        vec![
            ("projectId", text(&project)),
            ("state", text("promoted")),
            ("stackedTip", text(&base)),
            ("members", JsonValue::Array(vec![text(&task.id)])),
            (
                "publishingMembers",
                JsonValue::Object(BTreeMap::from([(
                    task.id.clone(),
                    JsonValue::Array(vec![
                        text(&task.id),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                        text(&base),
                        text("old-review"),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ]),
                )])),
            ),
        ],
    );
    store
        .update("tasks", &task.id, Some(task.version), &mut |row| {
            row.fields.extend([
                ("state".into(), text("REPORTED")),
                ("assignee".into(), text(WORKER)),
                ("assignedBase".into(), text(&base)),
                ("tip".into(), text(&tip)),
                (
                    "reportRevision".into(),
                    JsonValue::Number(JsonNumber::Unsigned(2)),
                ),
                ("integratedBatch".into(), text(batch)),
            ]);
            Ok(None)
        })
        .unwrap();
    let close = run_cli(
        &data,
        &repo,
        &[
            "task",
            "close",
            &task.id,
            "--project",
            &project,
            "--actor",
            HUMAN,
            "--waive-review",
            "accept unmerged work",
        ],
    );
    assert!(close.status.success(), "{}", err_str(&close));
    assert!(
        out_str(&close).contains("merged=false"),
        "{}",
        out_str(&close)
    );
}

fn create_assign_report_pass(
    data: &Path,
    repo: &Path,
    project_id: &str,
    seat: &Path,
    base: &str,
    file: &str,
    body: &str,
) -> (String, String) {
    let brief = data.join(format!("brief-{file}.md"));
    fs::write(
        &brief,
        format!("goal: edit {file}\nentries: {file}\nacceptance: ok\nconstraints: local\n"),
    )
    .unwrap();
    let create = run_cli(
        data,
        repo,
        &[
            "task",
            "create",
            "--brief-file",
            brief.to_str().unwrap(),
            "--request-id",
            file,
            "--project",
            project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(create.status.success(), "{}", err_str(&create));
    let pstore = open_store(&data.join("projects").join(project_id));
    let tasks = pstore.list("tasks", &|_| true).unwrap();
    let task_id = tasks
        .iter()
        .find(|row| {
            matches!(row.fields.get("state"), Some(JsonValue::String(state)) if state != "DONE")
        })
        .map(|row| row.id.clone())
        .expect("open task");
    pstore
        .update("tasks", &task_id, None, &mut |row| {
            row.fields.insert("state".to_owned(), text("ASSIGNED"));
            row.fields.insert("assignee".to_owned(), text(WORKER));
            row.fields.insert("assignedBase".to_owned(), text(base));
            row.fields.insert(
                "ownerEpoch".to_owned(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            Ok(None)
        })
        .unwrap();
    let tip = commit_file(seat, file, body, "worker change");
    let report = run_cli(
        data,
        repo,
        &[
            "task",
            "report",
            &task_id,
            "--project",
            project_id,
            "--actor",
            WORKER_ACTOR,
            "--owner-epoch",
            "1",
            "--summary",
            &format!("TASK_REPORT {task_id}: COMPLETE tip={tip} done"),
        ],
    );
    assert!(report.status.success(), "{}", err_str(&report));
    let rev_assign = run_cli(
        data,
        repo,
        &[
            "review",
            "assign",
            &task_id,
            "--project",
            project_id,
            "--reviewer",
            REVIEWER,
            "--actor",
            HUMAN,
        ],
    );
    assert!(rev_assign.status.success(), "{}", err_str(&rev_assign));
    let req_id = last_json(&rev_assign)["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let rec = run_cli(
        data,
        repo,
        &[
            "review",
            "record",
            &task_id,
            "--reviewer",
            REVIEWER,
            "--verdict",
            "PASS",
            "--request",
            &req_id,
            "--project",
            project_id,
            "--actor",
            REVIEWER_ACTOR,
        ],
    );
    assert!(rec.status.success(), "{}", err_str(&rec));
    let verify = run_cli(
        data,
        repo,
        &[
            "review",
            "verify",
            "--task",
            &task_id,
            "--project",
            project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(verify.status.success(), "{}", err_str(&verify));
    (task_id, tip)
}

#[test]
fn real_iso_mainref_retry_promote_after_branch_change() {
    use crate::harness::sandbox_skip::skip_unmapped_root;
    if skip_unmapped_root() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "trunk"]);
    commit_file(&repo, "file.txt", "base\n", "initial");
    let (data, project_id, base) = open_trunk_project(&root, &repo);
    let seat = data.join("worktrees").join(&project_id).join("worker");
    let (task_id, tip) = create_assign_report_pass(
        &data,
        &repo,
        &project_id,
        &seat,
        &base,
        "work.txt",
        "landed\n",
    );
    let worker_branch =
        wefton_projects::worktree_alloc::branch_name_for(Some("worker"), &project_id).unwrap();
    push_worker_branch_to_repo(&repo, &seat, &project_id, "worker");
    let promoted = run_cli(
        &data,
        &repo,
        &[
            "review",
            "promote",
            "--task",
            &task_id,
            "--project",
            &project_id,
            "--actor",
            HUMAN,
            "--integration-ref",
            &format!("refs/heads/{worker_branch}"),
            "--expect-main",
            &base,
        ],
    );
    assert!(
        promoted.status.success(),
        "first promote failed: stdout={} stderr={}",
        out_str(&promoted),
        err_str(&promoted)
    );
    let close = run_cli(
        &data,
        &repo,
        &[
            "task",
            "close",
            &task_id,
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(close.status.success(), "{}", err_str(&close));
    git(&repo, &["branch", "release", &base]);
    let switched = run_cli(
        &data,
        &repo,
        &[
            "project",
            "set-main-branch",
            "release",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(switched.status.success(), "{}", err_str(&switched));
    let show = run_cli(
        &data,
        &repo,
        &[
            "task",
            "show",
            &task_id,
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    let show_text = format!("{}\n{}", out_str(&show), err_str(&show));
    assert!(
        show_text.contains("merged into trunk") && show_text.contains("promote"),
        "task show must say the work landed on trunk and name promote again: {show_text}"
    );
    assert!(
        !show_text.contains("integration/batch_"),
        "task show must name the older main branch, not the batch ref: {show_text}"
    );
    let retry = run_cli(
        &data,
        &repo,
        &[
            "review",
            "promote",
            "--task",
            &task_id,
            "--project",
            &project_id,
            "--actor",
            HUMAN,
            "--expect-main",
            &base,
        ],
    );
    let retry_text = format!("{}\n{}", out_str(&retry), err_str(&retry));
    assert!(
        !retry_text.contains("already promoted on release")
            && !retry_text.contains("already_promoted"),
        "retry must not claim the work is already on release: {retry_text}"
    );
    assert!(
        retry.status.success(),
        "retry promote onto release failed: {retry_text}"
    );
    assert_eq!(git(&repo, &["rev-parse", "refs/heads/release"]), tip);
    let _ = tip;
}

/// A replaced review (re-review after a FAIL, moved
/// reviewer) leaves its run queued with no verdict. The promotion
/// settles it, so the later `task close` needs no `--force`.
#[test]
fn livefinde_f5_promote_settles_replaced_review() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "trunk"]);
    commit_file(&repo, "file.txt", "base\n", "initial");
    let (data, project_id, base) = open_trunk_project(&root, &repo);
    let seat = data.join("worktrees").join(&project_id).join("worker");
    let (task_id, _tip) = create_assign_report_pass(
        &data,
        &repo,
        &project_id,
        &seat,
        &base,
        "work.txt",
        "landed\n",
    );
    // The replaced review's dangling rows, as env d held them: a
    // review_request message with no verdict and its run still queued.
    let pstore = open_store(&data.join("projects").join(&project_id));
    let dangle = "msg_livefinde_f5_dangling";
    put(
        &pstore,
        "messages",
        dangle,
        vec![
            ("project_id", text(&project_id)),
            ("task_id", text(&task_id)),
            ("delivery_state", text("ACKNOWLEDGED")),
            (
                "body",
                JsonValue::Object(
                    [("kind".to_owned(), text("review_request"))]
                        .into_iter()
                        .collect(),
                ),
            ),
        ],
    );
    put(
        &pstore,
        "runs",
        "run_livefinde_f5_dangling",
        vec![
            ("projectId", text(&project_id)),
            ("taskId", text(&task_id)),
            ("status", text("queued")),
            ("requestMessageId", text(dangle)),
        ],
    );
    drop(pstore);
    let worker_branch =
        wefton_projects::worktree_alloc::branch_name_for(Some("worker"), &project_id).unwrap();
    push_worker_branch_to_repo(&repo, &seat, &project_id, "worker");
    let promoted = run_cli(
        &data,
        &repo,
        &[
            "review",
            "promote",
            "--task",
            &task_id,
            "--project",
            &project_id,
            "--actor",
            HUMAN,
            "--integration-ref",
            &format!("refs/heads/{worker_branch}"),
            "--expect-main",
            &base,
        ],
    );
    assert!(
        promoted.status.success(),
        "promote failed: stdout={} stderr={}",
        out_str(&promoted),
        err_str(&promoted)
    );
    let pstore = open_store(&data.join("projects").join(&project_id));
    let run = pstore
        .get("runs", "run_livefinde_f5_dangling")
        .unwrap()
        .expect("dangling run row");
    assert_eq!(
        run.fields.get("status"),
        Some(&text("superseded")),
        "the promotion settles the replaced review's run"
    );
    drop(pstore);
    let close = run_cli(
        &data,
        &repo,
        &[
            "task",
            "close",
            &task_id,
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        close.status.success(),
        "close after a promoted rework needs no --force: {}",
        err_str(&close)
    );
}

#[test]
fn real_iso_mainref_planted_join_keeps_old_only_file() {
    use crate::harness::sandbox_skip::skip_unmapped_root;
    if skip_unmapped_root() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "trunk"]);
    commit_file(&repo, "shared", "base\n", "initial");
    let (data, project_id, base) = open_trunk_project(&root, &repo);
    let seat = data.join("worktrees").join(&project_id).join("worker");
    let (task_id, _) = create_assign_report_pass(
        &data,
        &repo,
        &project_id,
        &seat,
        &base,
        "shared",
        "worker\n",
    );
    git(&repo, &["checkout", "-q", "trunk"]);
    fs::write(repo.join("shared"), "old\n").unwrap();
    fs::write(repo.join("old-only"), "old-only\n").unwrap();
    git(&repo, &["add", "shared", "old-only"]);
    git(&repo, &["commit", "-qm", "old"]);
    let old = git(&repo, &["rev-parse", "HEAD"]);
    git(&repo, &["checkout", "-q", "-b", "release", &base]);
    commit_file(&repo, "new-only", "new-only\n", "new");
    git(&repo, &["checkout", "-q", "trunk"]);
    let worker_branch =
        wefton_projects::worktree_alloc::branch_name_for(Some("worker"), &project_id).unwrap();
    push_worker_branch_to_repo(&repo, &seat, &project_id, "worker");
    let join_ask = run_cli(
        &data,
        &repo,
        &[
            "review",
            "promote",
            "--task",
            &task_id,
            "--project",
            &project_id,
            "--actor",
            HUMAN,
            "--integration-ref",
            &format!("refs/heads/{worker_branch}"),
            "--expect-main",
            &old,
        ],
    );
    let join_text = format!("{}\n{}", out_str(&join_ask), err_str(&join_ask));
    assert!(
        join_text.contains("join_sent") || join_text.contains("join"),
        "promote must ask for a join: {join_text}"
    );
    let blocked = run_cli(
        &data,
        &repo,
        &[
            "project",
            "set-main-branch",
            "release",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
        ],
    );
    assert!(
        !blocked.status.success(),
        "open join must refuse branch change: {}",
        err_str(&blocked)
    );
    let global = open_store(&data);
    let row = global.get("projects", &project_id).unwrap().unwrap();
    global
        .update("projects", &project_id, Some(row.version), &mut |rec| {
            rec.fields
                .insert("mainRef".into(), text("refs/heads/release"));
            Ok(None)
        })
        .unwrap();
    git(
        &seat,
        &["fetch", "-q", repo.to_str().unwrap(), "refs/heads/trunk"],
    );
    let merge_res = git_try(&seat, &["merge", "--no-edit", "FETCH_HEAD"]);
    if !merge_res.status.success() {
        fs::write(seat.join("shared"), "old\nworker\n").unwrap();
        git(&seat, &["add", "shared"]);
        git(&seat, &["commit", "-qm", "join"]);
    }
    let join_tip = git(&seat, &["rev-parse", "HEAD"]);
    let report = run_cli(
        &data,
        &repo,
        &[
            "task",
            "report",
            &task_id,
            "--project",
            &project_id,
            "--actor",
            WORKER_ACTOR,
            "--owner-epoch",
            "1",
            "--summary",
            &format!("TASK_REPORT {task_id}: COMPLETE tip={join_tip} joined"),
        ],
    );
    assert!(
        !report.status.success(),
        "join report against the old target must refuse after the planted switch: {}",
        out_str(&report)
    );
    assert!(
        repo.join("old-only").exists()
            || git_try(&repo, &["cat-file", "-e", "refs/heads/trunk:old-only"])
                .status
                .success(),
        "old-only file must remain on the old branch"
    );
    assert!(
        !git_try(&repo, &["cat-file", "-e", "refs/heads/release:old-only"])
            .status
            .success(),
        "planted switch must not record the old-only file as merged onto release"
    );
}

#[test]
fn real_iso_mainref_promote_waits_lock_while_branch_changes() {
    use crate::harness::sandbox_skip::skip_unmapped_root;
    if skip_unmapped_root() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "trunk"]);
    commit_file(&repo, "file.txt", "base\n", "initial");
    let (data, project_id, base) = open_trunk_project(&root, &repo);
    git(&repo, &["branch", "release", &base]);
    let seat = data.join("worktrees").join(&project_id).join("worker");
    let (task_id, tip) = create_assign_report_pass(
        &data,
        &repo,
        &project_id,
        &seat,
        &base,
        "work.txt",
        "landed\n",
    );
    push_worker_branch_to_repo(&repo, &seat, &project_id, "worker");
    let plan = run_cli_stdin(
        &data,
        &repo,
        &[
            "review",
            "integrate",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
            "--json",
        ],
        &format!(
            "{{\"v\":1,\"op\":\"plan\",\"expectMain\":\"{base}\",\"task\":\"{task_id}\",\"key\":\"plan-lock-1\"}}"
        ),
    );
    assert!(plan.status.success(), "plan failed: {}", err_str(&plan));
    let planned = last_json(&plan);
    let batch = planned["batch"].as_str().expect("batch").to_owned();
    let version = planned["version"].as_u64().expect("version");
    let run = run_cli_stdin(
        &data,
        &repo,
        &[
            "review",
            "integrate",
            "--project",
            &project_id,
            "--actor",
            HUMAN,
            "--json",
        ],
        &format!(
            "{{\"v\":1,\"op\":\"run\",\"batch\":\"{batch}\",\"version\":{version},\"key\":\"run-lock-1\"}}"
        ),
    );
    assert!(
        run.status.success(),
        "run failed: {} {}",
        out_str(&run),
        err_str(&run)
    );
    let ready_batch = last_json(&run);
    let ready_version = ready_batch["version"].as_u64().unwrap_or(version);
    let pstore = open_store(&data.join("projects").join(&project_id));
    let held = wefton_state_ports::store::project_lock::ProjectLock::acquire(&pstore, &project_id)
        .unwrap();
    let probe = tempfile::tempdir().unwrap();
    let mut cmd = harness::ext::wefton_command();
    cmd.current_dir(&repo)
        .env("WEFTON_LANG", "en")
        .env(harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("WEFTON_TEST_PROMOTE_LOCK_PROBE", probe.path())
        .args([
            "review",
            "promote",
            "--task",
            &task_id,
            "--project",
            &project_id,
            "--actor",
            HUMAN,
            "--integration-ref",
            &format!("refs/heads/integration/{batch}"),
            "--version",
            &ready_version.to_string(),
            "--expect-main",
            &base,
            "--data-dir",
            data.to_str().unwrap(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let ready = std::time::Instant::now() + Duration::from_secs(120);
    while !probe.path().join("waiting").exists() {
        if std::time::Instant::now() >= ready || child.try_wait().unwrap().is_some() {
            let _ = child.kill();
            let out = child.wait_with_output().unwrap();
            panic!(
                "promotion never asked for the project lock: stdout={} stderr={}",
                out_str(&out),
                err_str(&out)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let global = open_store(&data);
    let row = global.get("projects", &project_id).unwrap().unwrap();
    global
        .update("projects", &project_id, Some(row.version), &mut |rec| {
            rec.fields
                .insert("mainRef".into(), text("refs/heads/release"));
            Ok(None)
        })
        .unwrap();
    drop(held);
    let out = child.wait_with_output().unwrap();
    let text = format!("{}\n{}", out_str(&out), err_str(&out));
    assert_eq!(
        git(&repo, &["rev-parse", "refs/heads/trunk"]),
        base,
        "promotion must not publish to the branch pinned before the lock: {text}"
    );
    if out.status.success() {
        assert_eq!(git(&repo, &["rev-parse", "refs/heads/release"]), tip);
    } else {
        assert!(
            text.contains("batch_snapshot_changed")
                || text.contains("release")
                || text.contains("expect"),
            "promotion after the branch change must decide on the new branch: {text}"
        );
    }
}

fn rvq_fixture(root: &Path) -> (PathBuf, PathBuf, String, String) {
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "trunk"]);
    commit_file(&repo, "base", "base\n", "initial");
    let (data, project, base) = open_trunk_project(root, &repo);
    (repo, data, project, base)
}

fn rvq_switch(repo: &Path, data: &Path, project: &str) -> Output {
    run_cli(
        data,
        repo,
        &[
            "project",
            "set-main-branch",
            "release",
            "--project",
            project,
            "--actor",
            HUMAN,
        ],
    )
}

fn rvq_ready_task(repo: &Path, data: &Path, project: &str) -> String {
    let brief = repo.parent().unwrap().join("brief.md");
    fs::write(
        &brief,
        "goal: edit file\nentries: base\nacceptance: ok\nconstraints: local\n",
    )
    .unwrap();
    let out = run_cli(
        data,
        repo,
        &[
            "task",
            "create",
            "--brief-file",
            brief.to_str().unwrap(),
            "--project",
            project,
            "--actor",
            HUMAN,
            "--json",
        ],
    );
    assert!(out.status.success(), "{}", err_str(&out));
    last_json(&out)["taskId"].as_str().unwrap().to_owned()
}

fn rvq_assign(repo: &Path, data: &Path, project: &str, task: &str) -> Output {
    run_cli(
        data,
        repo,
        &[
            "task",
            "hand-over",
            task,
            "--agent",
            WORKER,
            "--project",
            project,
            "--actor",
            HUMAN,
        ],
    )
}

fn seatback_extra_task(repo: &Path, data: &Path, project: &str, suffix: &str) -> String {
    let brief = repo
        .parent()
        .unwrap()
        .join(format!("seatback-{suffix}-brief.md"));
    fs::write(
        &brief,
        format!(
            "goal: inspect {suffix}\nentries: base\nacceptance: reviewed\nconstraints: local\n"
        ),
    )
    .unwrap();
    let out = run_cli(
        data,
        repo,
        &[
            "task",
            "create",
            "--brief-file",
            brief.to_str().unwrap(),
            "--project",
            project,
            "--actor",
            HUMAN,
            "--json",
        ],
    );
    assert!(out.status.success(), "{}", err_str(&out));
    last_json(&out)["taskId"].as_str().unwrap().to_owned()
}

/// The starter pins 0022; this child-only hook explicitly exercises 0002.
#[allow(unsafe_code)]
fn seat_assign_with_mask(
    repo: &Path,
    data: &Path,
    project: &str,
    task: &str,
    point: Option<&str>,
) -> Output {
    use std::os::unix::process::CommandExt;
    let mut cmd = harness::ext::wefton_command();
    let set_mask = libc::umask;
    // SAFETY: this runs after fork in the child and calls only umask.
    unsafe {
        cmd.pre_exec(move || {
            set_mask(0o002);
            Ok(())
        });
    }
    cmd.current_dir(repo)
        .env("WEFTON_LANG", "en")
        .env(harness::ext::RUNNER_AUTO_START_ENV, "0")
        .args([
            "task",
            "hand-over",
            task,
            "--agent",
            WORKER,
            "--project",
            project,
            "--actor",
            HUMAN,
            "--data-dir",
        ])
        .arg(data);
    if let Some(point) = point {
        cmd.env("WEFTON_TEST_SEAT_REFRESH_INTERRUPT", point);
    }
    cmd.output().unwrap()
}

#[test]
fn real_iso_handover_keeps_dirty_seat_with_an_integrated_join_in_progress() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (repo, data, project, base) = rvq_fixture(&root);
    let seat = data.join("worktrees").join(&project).join("worker");
    let store = open_store(&data.join("projects").join(&project));
    put(
        &store,
        "tasks",
        "held-join",
        vec![
            ("projectId", text(&project)),
            ("state", text("IN_PROGRESS")),
            ("assignee", text(WORKER)),
            ("assignedBase", text(&base)),
            ("integratedBatch", text("old-batch")),
            (
                "restack",
                JsonValue::Object(
                    [
                        ("kind".into(), text("join")),
                        ("state".into(), text("pending")),
                    ]
                    .into(),
                ),
            ),
        ],
    );
    fs::write(seat.join("unfinished"), "keep the join work").unwrap();
    commit_file(&repo, "advance", "new main\n", "advance");
    let task = rvq_ready_task(&repo, &data, &project);
    let out = rvq_assign(&repo, &data, &project, &task);
    assert!(
        !out.status.success() && err_str(&out).contains("seat_holds_work"),
        "{}",
        err_str(&out)
    );
    assert_eq!(
        fs::read_to_string(seat.join("unfinished")).unwrap(),
        "keep the join work"
    );
}

#[test]
fn real_iso_rvq_quiet_after_stacked_promotion() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (repo, data, project, base) = rvq_fixture(&root);
    let seat = data.join("worktrees").join(&project).join("worker");
    let tip = commit_file(&seat, "work", "new report\n", "work");
    // What the integrator does when another member went first: cherry-pick.
    commit_file(&repo, "other", "other\n", "other member");
    git(&repo, &["fetch", "-q", seat.to_str().unwrap(), "HEAD"]);
    git(&repo, &["cherry-pick", &tip]);
    let stacked = git(&repo, &["rev-parse", "HEAD"]);
    assert_ne!(tip, stacked);
    git(&repo, &["branch", "release"]);

    let out = rvq_switch(&repo, &data, &project);
    assert!(
        !out.status.success() && err_str(&out).contains("holds work"),
        "{}",
        err_str(&out)
    );
    let pstore = open_store(&data.join("projects").join(&project));
    let revision = |n| JsonValue::Number(JsonNumber::Unsigned(n));
    put(
        &pstore,
        "tasks",
        "landed",
        vec![
            ("projectId", text(&project)),
            ("state", text("DONE")),
            ("tip", text(&tip)),
            ("assignee", text(WORKER)),
            ("assignedBase", text(&base)),
            ("reportRevision", revision(2)),
            ("integratedBatch", text("batch")),
        ],
    );
    let binding = |n| {
        JsonValue::Object(
            [(
                "landed".into(),
                JsonValue::Array(vec![
                    text("landed"),
                    revision(n),
                    text(&tip),
                    text("review"),
                    revision(1),
                ]),
            )]
            .into(),
        )
    };
    put(
        &pstore,
        "integration-batches",
        "batch",
        vec![
            ("projectId", text(&project)),
            ("state", text("promoted")),
            ("stackedTip", text(&stacked)),
            ("publishingMembers", binding(1)),
        ],
    );
    let stale = rvq_switch(&repo, &data, &project);
    assert!(
        !stale.status.success() && err_str(&stale).contains("holds work"),
        "{}",
        err_str(&stale)
    );
    pstore
        .update("integration-batches", "batch", None, &mut |row| {
            row.fields.insert("publishingMembers".into(), binding(2));
            Ok(None)
        })
        .unwrap();

    fs::write(seat.join("local"), "uncommitted").unwrap();
    let dirty = rvq_switch(&repo, &data, &project);
    assert!(
        !dirty.status.success() && err_str(&dirty).contains("holds work"),
        "{}",
        err_str(&dirty)
    );
    // Every command the refusal prints is complete: it runs as printed.
    let refusal = err_str(&dirty);
    let printed: Vec<Vec<&str>> = refusal
        .split('`')
        .skip(1)
        .step_by(2)
        .filter_map(|command| command.strip_prefix("wefton "))
        .map(|words| {
            words
                .split(' ')
                .map(|word| word.trim_matches('\''))
                .collect()
        })
        .collect();
    assert!(printed.len() >= 2, "{refusal}");
    for words in &printed {
        assert!(
            words.contains(&"--actor") && words.contains(&"--project"),
            "{refusal}"
        );
    }
    fs::remove_file(seat.join("local")).unwrap();
    let landed = rvq_switch(&repo, &data, &project);
    assert!(landed.status.success(), "{}", err_str(&landed));
    let retire = printed
        .iter()
        .find(|words| words.starts_with(&["agent", "retire"]))
        .unwrap_or_else(|| panic!("the refusal names how to retire the seat: {refusal}"));
    let retired = run_cli(&data, &repo, retire);
    assert!(retired.status.success(), "{}", err_str(&retired));
}

#[test]
fn real_iso_rvq_exchange_under_working_process() {
    use std::io::Write;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (repo, data, project, _base) = rvq_fixture(&root);
    let seat = data.join("worktrees").join(&project).join("worker");
    let subdir = seat.join("subdir");
    fs::create_dir(&subdir).unwrap();
    commit_file(&repo, "main-update", "advance\n", "advance");
    git(&repo, &["branch", "release"]);
    fs::write(seat.join(".git/config"), "[broken\n").unwrap();

    // An ask or message turn can have no task row. Keep our child working in
    // the seat until both real entry points have answered.
    let mut child = std::process::Command::new("bash")
        .args(["-c", "read -r -t 60 line && echo later > late-work"])
        .current_dir(&subdir)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let switch = rvq_switch(&repo, &data, &project);
    let task = rvq_ready_task(&repo, &data, &project);
    let assign = rvq_assign(&repo, &data, &project, &task);
    let still_running = child.try_wait().unwrap().is_none();
    let sent = writeln!(child.stdin.take().unwrap(), "finish");
    let status = child.wait().unwrap();
    assert!(still_running && sent.is_ok() && status.success());
    for out in [&switch, &assign] {
        assert!(
            !out.status.success() && err_str(out).contains("process is using the folder"),
            "{}",
            err_str(out)
        );
        let error = err_str(out);
        assert!(error.contains("close any shell or editor"), "{error}");
        assert!(
            error.contains("關閉使用該資料夾的終端機或編輯器"),
            "{error}"
        );
    }
    assert!(subdir.join("late-work").is_file());
    let resumed = rvq_assign(&repo, &data, &project, &task);
    assert!(!resumed.status.success(), "unreadable seat must be refused");
    let command = format!("wefton agent retire {WORKER} --project {project} --actor {HUMAN}");
    assert!(
        err_str(&resumed).contains(&command),
        "{}",
        err_str(&resumed)
    );
    let retired = run_cli(
        &data,
        &repo,
        &[
            "agent",
            "retire",
            WORKER,
            "--project",
            &project,
            "--actor",
            HUMAN,
        ],
    );
    assert!(retired.status.success(), "{}", err_str(&retired));
}

#[test]
fn real_iso_mainref_active_run_or_runner_lease_blocks_branch_change() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, data, project, _) = rvq_fixture(&temp.path().canonicalize().unwrap());
    git(&repo, &["branch", "release"]);
    let pstore = open_store(&data.join("projects").join(&project));
    let lease = format!("{project}:{WORKER}");
    for (collection, id, cause) in [
        ("runs", "ask-run", "running session"),
        ("runner-running", lease.as_str(), "runner turn lease"),
    ] {
        put(
            &pstore,
            collection,
            id,
            vec![
                ("projectId", text(&project)),
                ("agentId", text(WORKER)),
                ("status", text("running")),
            ],
        );
        let out = rvq_switch(&repo, &data, &project);
        let err = err_str(&out);
        assert!(!out.status.success() && err.contains(cause), "{err}");
        assert!(err.contains("wefton project set-main-branch"), "{err}");
        pstore.delete(collection, id, None).unwrap();
    }
    let out = rvq_switch(&repo, &data, &project);
    assert!(out.status.success(), "{}", err_str(&out));
}

// Snapshot only the closed fixture, before starting any assignment.
// Restore the same paths (the rows contain absolute paths) with independent
// files on each pass. The registered repository stays at its original inode.
#[cfg(debug_assertions)]
fn fresh_assignment(data: &Path) -> impl Fn() + '_ {
    let saved = data.with_file_name("before-assignment");
    fs::rename(data, &saved).unwrap();
    move || {
        if data.exists() {
            fs::remove_dir_all(data).unwrap();
        }
        let mut copy = wefton_testkit::command_from("cp");
        copy.args(["-a", "--"]).arg(&saved).arg(data);
        let out = harness::ext::run_command_timeout(&mut copy, Duration::from_secs(10)).unwrap();
        assert!(out.status.success(), "{out:?}");
    }
}

#[cfg(debug_assertions)]
#[test]
fn real_iso_seat_refresh_recovers_each_interruption() {
    for missing in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (repo, data, project, _base) = rvq_fixture(&root);
        let seat = data.join("worktrees").join(&project).join("worker");
        fs::write(seat.join("own-work"), "keep").unwrap();
        if missing {
            fs::rename(&seat, root.join("original-seat")).unwrap();
        }
        let neighbour = seat.with_file_name(".new-worker");
        fs::create_dir(&neighbour).unwrap();
        fs::write(neighbour.join("strange"), "untouched").unwrap();
        let main = commit_file(&repo, "advanced", "advanced\n", "advance");
        let task = rvq_ready_task(&repo, &data, &project);
        let restore = fresh_assignment(&data);
        for point in [
            "recorded",
            "making",
            "prepared",
            "exchanged",
            "retained",
            "receipt",
        ] {
            if missing && point == "retained" {
                continue;
            }
            restore();
            let out = seat_assign_with_mask(&repo, &data, &project, &task, Some(point));
            assert_eq!(
                out.status.code(),
                Some(99),
                "{point} missing={missing}: {}",
                err_str(&out)
            );
            if missing && point != "receipt" {
                let closed = run_cli(
                    &data,
                    &repo,
                    &[
                        "task",
                        "close",
                        &task,
                        "--force",
                        "--drop",
                        "--reason",
                        "test-branch-switch",
                        "--project",
                        &project,
                        "--actor",
                        HUMAN,
                    ],
                );
                assert!(closed.status.success(), "{point}: {}", err_str(&closed));
                git(&repo, &["branch", "release"]);
                let switched = rvq_switch(&repo, &data, &project);
                assert!(switched.status.success(), "{point}: {}", err_str(&switched));
            }
            let retry = if point == "receipt" {
                seatback_extra_task(&repo, &data, &project, "receipt")
            } else if missing {
                seatback_extra_task(&repo, &data, &project, "branch")
            } else {
                task.clone()
            };
            let out = seat_assign_with_mask(&repo, &data, &project, &retry, None);
            assert!(
                out.status.success(),
                "{point} missing={missing}: {}",
                err_str(&out)
            );
            assert_eq!(git(&seat, &["rev-parse", "HEAD"]), main);
            if missing && point == "exchanged" {
                assert!(
                    err_str(&out).contains("Created missing seat")
                        && err_str(&out).contains("Uncommitted changes")
                        && err_str(&out).contains("未提交的修改可能已遺失"),
                    "{}",
                    err_str(&out)
                );
            }
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&seat).unwrap().permissions().mode() & 0o077, 0);
            assert_eq!(
                fs::read_to_string(neighbour.join("strange")).unwrap(),
                "untouched"
            );
            if missing {
                assert_eq!(
                    fs::read_to_string(root.join("original-seat/own-work")).unwrap(),
                    "keep"
                );
            } else {
                let parent = seat.parent().unwrap();
                assert!(
                    fs::read_dir(parent)
                        .unwrap()
                        .take(128)
                        .filter_map(Result::ok)
                        .any(|entry| {
                            fs::read_to_string(entry.path().join("own-work"))
                                .ok()
                                .as_deref()
                                == Some("keep")
                        }),
                    "{point}: old work was not kept"
                );
            }
            let pstore = open_store(&data.join("projects").join(&project));
            let (inbox, _) = wefton_state_ports::leader_inbox::peek(&pstore, &project);
            let notices: Vec<_> = inbox
                .iter()
                .filter(|n| n.kind == "seat_refresh_kept")
                .collect();
            let ids: std::collections::BTreeSet<_> = notices.iter().map(|n| &n.id).collect();
            assert_eq!(notices.len(), ids.len(), "{point}: duplicate notice");
            let expected = match (missing, point) {
                (true, "recorded" | "prepared" | "exchanged" | "receipt") => 0,
                (true, _) => 1,
                (false, "making" | "prepared") => 2,
                (false, _) => 1,
            };
            assert_eq!(
                notices.len(),
                expected,
                "{point} missing={missing}: {notices:?}"
            );
            let machine = open_store(&data);
            let remaining = machine
                .list_bounded(
                    "seat-refresh-operations",
                    &|row| {
                        row.fields.get("project") == Some(&text(&project))
                            && row.fields.get("seat") == Some(&text(WORKER))
                    },
                    128,
                    1_048_576,
                )
                .unwrap();
            assert!(
                matches!(remaining, wefton_state_ports::store::Bounded::Complete(rows) if rows.is_empty())
            );
            if missing && point != "receipt" {
                git(&repo, &["branch", "-d", "release"]);
            }
        }
    }
}

#[cfg(debug_assertions)]
#[test]
fn real_iso_interrupted_missing_seat_still_refuses_recorded_work() {
    for point in ["making", "prepared", "exchanged"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (repo, data, project, base) = rvq_fixture(&root);
        let seat = data.join("worktrees").join(&project).join("worker");
        fs::rename(&seat, root.join("original-seat")).unwrap();
        let task = rvq_ready_task(&repo, &data, &project);
        let interrupted = seat_assign_with_mask(&repo, &data, &project, &task, Some(point));
        assert_eq!(
            interrupted.status.code(),
            Some(99),
            "{point}: {}",
            err_str(&interrupted)
        );
        let store = open_store(&data.join("projects").join(&project));
        put(
            &store,
            "tasks",
            "held-report",
            vec![
                ("projectId", text(&project)),
                ("state", text("REPORTED")),
                ("assignee", text(WORKER)),
                ("reportedBy", text(WORKER)),
                ("assignedBase", text(&base)),
                ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
            ],
        );
        let out = seat_assign_with_mask(&repo, &data, &project, &task, None);
        assert!(
            !out.status.success() && err_str(&out).contains("held-report"),
            "{point}: {}",
            err_str(&out)
        );
        let close = run_cli(
            &data,
            &repo,
            &[
                "task",
                "close",
                "held-report",
                "--force",
                "--drop",
                "--reason",
                "missing-seat-work",
                "--project",
                &project,
                "--actor",
                HUMAN,
            ],
        );
        assert!(close.status.success(), "{point}: {}", err_str(&close));
        let out = seat_assign_with_mask(&repo, &data, &project, &task, None);
        assert!(out.status.success(), "{point}: {}", err_str(&out));
    }
}

#[test]
fn real_iso_full_inbox_does_not_block_seat_recovery() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (repo, data, project, _base) = rvq_fixture(&root);
    let seat = data.join("worktrees").join(&project).join("worker");
    fs::write(seat.join("own-work"), "keep").unwrap();
    commit_file(&repo, "advance", "later\n", "advance");
    let store = open_store(&data.join("projects").join(&project));
    let _ = store.delete("leader-inbox", &project, None);
    for n in 0..64 {
        let change = wefton_state_ports::leader_inbox::enqueue(
            &store,
            &project,
            wefton_state_ports::leader_inbox::Notice {
                id: format!("existing-{n}"),
                kind: "existing".into(),
                agent: WORKER.into(),
                text: "existing".into(),
                at_ms: 0,
            },
        )
        .unwrap();
        store.commit_batch(&[change]).unwrap();
    }
    let task = rvq_ready_task(&repo, &data, &project);
    let out = seat_assign_with_mask(&repo, &data, &project, &task, None);
    assert!(out.status.success(), "{}", err_str(&out));
    let (before, _) = wefton_state_ports::leader_inbox::peek(&store, &project);
    assert!(!before.iter().any(|n| n.kind == "seat_refresh_kept"));
    let while_full = seatback_extra_task(&repo, &data, &project, "busy");
    let out = seat_assign_with_mask(&repo, &data, &project, &while_full, None);
    assert!(out.status.success(), "{}", err_str(&out));
    // The store keeps every notice past the page: the recovery notice waits
    // beyond the full page, and the next wait delivers it. No retry round.
    let (page, rest) = wefton_state_ports::leader_inbox::peek(&store, &project);
    assert_eq!(page.len(), 64);
    assert!(
        rest >= 1,
        "the recovery notice waits past the full page, rest={rest}"
    );
    let mut writes = Vec::new();
    wefton_state_ports::leader_inbox::plan_seen(
        &store,
        &project,
        &page.iter().collect::<Vec<_>>(),
        rest,
        &[],
        &mut writes,
    )
    .unwrap();
    store.commit_batch(&writes).unwrap();
    let (retried, rest) = wefton_state_ports::leader_inbox::peek(&store, &project);
    assert_eq!(rest, 0);
    assert_eq!(
        retried
            .iter()
            .filter(|n| n.kind == "seat_refresh_kept")
            .count(),
        1
    );
    let next = seatback_extra_task(&repo, &data, &project, "clear");
    let out = seat_assign_with_mask(&repo, &data, &project, &next, None);
    assert!(out.status.success(), "{}", err_str(&out));
    let (after, _) = wefton_state_ports::leader_inbox::peek(&store, &project);
    assert_eq!(
        after
            .iter()
            .filter(|n| n.kind == "seat_refresh_kept")
            .count(),
        1
    );
}

#[test]
fn real_iso_refresh_syncs_non_utf8_files_without_following_links() {
    use std::os::unix::ffi::OsStrExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (repo, data, project, _base) = rvq_fixture(&root);
    let name = std::ffi::OsStr::from_bytes(b"non-utf8-\xff");
    fs::write(repo.join(name), b"work").unwrap();
    std::os::unix::fs::symlink("base", repo.join("project-link")).unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "non-utf8"]);
    let task = rvq_ready_task(&repo, &data, &project);
    let out = seat_assign_with_mask(&repo, &data, &project, &task, None);
    assert!(out.status.success(), "{}", err_str(&out));
    let seat = data.join("worktrees").join(&project).join("worker");
    assert_eq!(fs::read(seat.join(name)).unwrap(), b"work");
    assert_eq!(
        fs::read_link(seat.join("project-link")).unwrap(),
        Path::new("base")
    );
}

#[test]
fn real_iso_suffixed_worker_missing_folder_and_branch_change() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (repo, data, project, _base) = rvq_fixture(&root);
    let original = data.join("worktrees").join(&project).join("worker");
    let seat = original.with_file_name("worker-2");
    fs::rename(&original, &seat).unwrap();
    let store = open_store(&data.join("projects").join(&project));
    store
        .update("agents", WORKER, None, &mut |row| {
            row.fields
                .insert("worktree".into(), text(seat.to_str().unwrap()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    fs::write(seat.join("uncommitted"), "keep").unwrap();
    let main = commit_file(&repo, "advanced", "advanced\n", "advance");
    git(&repo, &["branch", "release"]);
    let blocked = rvq_switch(&repo, &data, &project);
    assert!(
        !blocked.status.success() && err_str(&blocked).contains("holds work"),
        "{}",
        err_str(&blocked)
    );
    fs::rename(&seat, root.join("old-seat")).unwrap();
    let switched = rvq_switch(&repo, &data, &project);
    assert!(switched.status.success(), "{}", err_str(&switched));
    let task = rvq_ready_task(&repo, &data, &project);
    let out = seat_assign_with_mask(&repo, &data, &project, &task, None);
    assert!(out.status.success(), "{}", err_str(&out));
    assert_eq!(git(&seat, &["rev-parse", "HEAD"]), main);
    assert_eq!(
        fs::read_to_string(root.join("old-seat/uncommitted")).unwrap(),
        "keep"
    );
}

#[test]
fn real_iso_seat_refresh_refuses_a_folder_outside_the_data_root() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (repo, data, project, _base) = rvq_fixture(&root);
    let outside = root
        .join("outside")
        .join("worktrees")
        .join(&project)
        .join("worker");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep"), "untouched").unwrap();
    let store = open_store(&data.join("projects").join(&project));
    store
        .update("agents", WORKER, None, &mut |row| {
            row.fields
                .insert("worktree".into(), text(outside.to_str().unwrap()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let task = rvq_ready_task(&repo, &data, &project);
    let out = seat_assign_with_mask(&repo, &data, &project, &task, None);
    assert!(
        !out.status.success() && err_str(&out).contains("outside the data root"),
        "{}",
        err_str(&out)
    );
    assert_eq!(
        fs::read_to_string(outside.join("keep")).unwrap(),
        "untouched"
    );
}

#[test]
fn real_iso_assignment_preserves_unrelated_seat_neighbour() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (repo, data, project, _base) = rvq_fixture(&root);
    let seat = data.join("worktrees").join(&project).join("worker");
    let neighbour = seat.with_file_name(".new-worker");
    fs::create_dir(&neighbour).unwrap();
    fs::write(neighbour.join("private-work"), "keep this").unwrap();
    let main = commit_file(&repo, "advance", "later\n", "advance");
    let task = rvq_ready_task(&repo, &data, &project);
    let out = seat_assign_with_mask(&repo, &data, &project, &task, None);
    assert!(out.status.success(), "{}", err_str(&out));
    assert_eq!(git(&seat, &["rev-parse", "HEAD"]), main);
    assert_eq!(
        fs::read_to_string(neighbour.join("private-work")).unwrap(),
        "keep this"
    );
}

#[test]
fn real_iso_rvq_missing_seat_folder() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (repo, data, project, _base) = rvq_fixture(&root);
    let seat = data.join("worktrees").join(&project).join("worker");
    fs::rename(&seat, root.join("moved-away")).unwrap();
    let main = commit_file(&repo, "next", "next\n", "advance");
    git(&repo, &["branch", "release"]);
    let out = rvq_switch(&repo, &data, &project);
    assert!(out.status.success(), "{}", err_str(&out));
    let task = rvq_ready_task(&repo, &data, &project);
    let out = rvq_assign(&repo, &data, &project, &task);
    assert!(out.status.success(), "{}", err_str(&out));
    assert!(
        err_str(&out).contains("Created missing seat")
            && err_str(&out).contains("Uncommitted changes")
            && err_str(&out).contains("未提交的修改可能已遺失"),
        "{}",
        err_str(&out)
    );
    assert_eq!(git(&seat, &["rev-parse", "HEAD"]), main);
    assert!(root.join("moved-away/.git").is_dir());
}

#[test]
fn real_iso_seat_missing_with_unpromoted_report_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (repo, data, project, base) = rvq_fixture(&root);
    let seat = data.join("worktrees").join(&project).join("worker");
    let store = open_store(&data.join("projects").join(&project));
    put(
        &store,
        "tasks",
        "held-report",
        vec![
            ("projectId", text(&project)),
            ("state", text("REPORTED")),
            ("assignee", text(WORKER)),
            ("reportedBy", text(WORKER)),
            ("assignedBase", text(&base)),
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
        ],
    );
    fs::remove_dir_all(&seat).unwrap();
    let task = rvq_ready_task(&repo, &data, &project);
    let out = rvq_assign(&repo, &data, &project, &task);
    assert!(
        !out.status.success(),
        "assignment accepted missing reported work"
    );
    assert!(err_str(&out).contains("held-report"), "{}", err_str(&out));
    assert!(!seat.exists());
    let command = format!(
        "wefton task close held-report --force --drop --reason missing-seat-work --project {project} --actor {HUMAN}"
    );
    assert!(err_str(&out).contains(&command), "{}", err_str(&out));
    let close = run_cli(
        &data,
        &repo,
        &[
            "task",
            "close",
            "held-report",
            "--force",
            "--drop",
            "--reason",
            "missing-seat-work",
            "--project",
            &project,
            "--actor",
            HUMAN,
        ],
    );
    assert!(close.status.success(), "{}", err_str(&close));
}

#[test]
fn real_iso_seat_missing_with_handover_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (repo, data, project, base) = rvq_fixture(&root);
    let seat = data.join("worktrees").join(&project).join("worker");
    let store = open_store(&data.join("projects").join(&project));
    put(
        &store,
        "tasks",
        "held-handover",
        vec![
            ("projectId", text(&project)),
            ("state", text("ASSIGNED")),
            ("assignee", text("agent_other")),
            ("assignedBase", text(&base)),
            ("handoverReminderPending", JsonValue::Bool(true)),
            (
                "handovers",
                JsonValue::Array(vec![JsonValue::Object(
                    [
                        ("fromSeat".into(), text(WORKER)),
                        ("toSeat".into(), text("agent_other")),
                        ("at".into(), text("2026-01-01T00:00:00Z")),
                        ("epochTo".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
                    ]
                    .into(),
                )]),
            ),
        ],
    );
    fs::remove_dir_all(&seat).unwrap();
    let task = rvq_ready_task(&repo, &data, &project);
    let out = rvq_assign(&repo, &data, &project, &task);
    assert!(
        !out.status.success() && err_str(&out).contains("held-handover"),
        "{}",
        err_str(&out)
    );
    assert!(!seat.exists());
    store
        .update("tasks", "held-handover", None, &mut |row| {
            row.fields.remove("handoverReminderPending");
            Ok(None)
        })
        .unwrap();
    let out = rvq_assign(&repo, &data, &project, &task);
    assert!(
        out.status.success(),
        "settled handover must not block: {}",
        err_str(&out)
    );
}

fn rvq_names(seat: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(seat.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[cfg(debug_assertions)]
#[test]
fn real_iso_rvq_routine_refresh_is_bounded() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (repo, data, project, _base) = rvq_fixture(&root);
    let seat = data.join("worktrees").join(&project).join("worker");
    for n in 0..3 {
        commit_file(&repo, &format!("adv{n}"), "advanced\n", "advance");
        let task = seatback_extra_task(&repo, &data, &project, &format!("r{n}"));
        let out = seat_assign_with_mask(&repo, &data, &project, &task, None);
        assert!(out.status.success(), "{}", err_str(&out));
    }
    let pstore = open_store(&data.join("projects").join(&project));
    let (inbox, _) = wefton_state_ports::leader_inbox::peek(&pstore, &project);
    let notices = inbox
        .iter()
        .filter(|n| n.kind == "seat_refresh_kept")
        .count();
    let entries = rvq_names(&seat);
    assert_eq!(entries, vec![".replaced-worker", "worker"]);
    assert_eq!(notices, 0, "{entries:?} {notices}");
}

#[cfg(debug_assertions)]
#[test]
fn real_iso_rvq_folder_removed_after_a_cut() {
    let mut bad = Vec::new();
    for (point, gone) in [
        ("prepared", "seat"),
        ("exchanged", "seat"),
        ("exchanged", "leftover"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (repo, data, project, _base) = rvq_fixture(&root);
        let seat = data.join("worktrees").join(&project).join("worker");
        commit_file(&repo, "advanced", "advanced\n", "advance");
        let task = rvq_ready_task(&repo, &data, &project);
        let out = seat_assign_with_mask(&repo, &data, &project, &task, Some(point));
        assert_eq!(out.status.code(), Some(99), "{}", err_str(&out));
        if gone == "seat" {
            fs::remove_dir_all(&seat).unwrap();
        } else {
            for name in rvq_names(&seat) {
                if name.starts_with(".new-") {
                    fs::remove_dir_all(seat.with_file_name(name)).unwrap();
                }
            }
        }
        for attempt in 0..2 {
            let out = seat_assign_with_mask(&repo, &data, &project, &task, None);
            if !out.status.success() {
                bad.push(format!(
                    "{point}/{gone} removed, attempt {attempt}: {}",
                    err_str(&out)
                ));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn real_iso_rvq_seats_parent_removed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (repo, data, project, _base) = rvq_fixture(&root);
    fs::remove_dir_all(data.join("worktrees").join(&project)).unwrap();
    commit_file(&repo, "advanced", "advanced\n", "advance");
    let task = rvq_ready_task(&repo, &data, &project);
    let out = seat_assign_with_mask(&repo, &data, &project, &task, None);
    assert!(out.status.success(), "{}", err_str(&out));
}

#[cfg(debug_assertions)]
#[test]
fn real_iso_seat_refresh_cut_then_removed() {
    let mut bad = Vec::new();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (repo, data, project, _base) = rvq_fixture(&root);
    let seat = data.join("worktrees").join(&project).join("worker");
    let main = commit_file(&repo, "advanced", "advanced\n", "advance");
    let task = rvq_ready_task(&repo, &data, &project);
    let restore = fresh_assignment(&data);
    for point in [
        "recorded",
        "making",
        "prepared",
        "exchanged",
        "retained",
        "receipt",
    ] {
        for gone in ["seat", "neighbour"] {
            restore();
            if matches!(point, "retained" | "receipt") {
                fs::write(seat.join("own-work"), "keep").unwrap();
            }
            let out = seat_assign_with_mask(&repo, &data, &project, &task, Some(point));
            assert_eq!(
                out.status.code(),
                Some(99),
                "{point}/{gone}: {}",
                err_str(&out)
            );
            if gone == "seat" {
                fs::remove_dir_all(&seat).unwrap();
            } else {
                for name in rvq_names(&seat) {
                    if name.starts_with(".new-seatrefresh_") || name.starts_with(".kept-") {
                        fs::remove_dir_all(seat.with_file_name(name)).unwrap();
                    }
                }
            }
            let retry = if point == "receipt" {
                seatback_extra_task(&repo, &data, &project, "retry")
            } else {
                task.clone()
            };
            let out = seat_assign_with_mask(&repo, &data, &project, &retry, None);
            if !out.status.success() {
                bad.push(format!("{point}/{gone}: {}", err_str(&out)));
                continue;
            }
            if git(&seat, &["rev-parse", "HEAD"]) != main {
                bad.push(format!("{point}/{gone}: seat not at main"));
            }
            let machine = open_store(&data);
            let remaining = machine
                .list_bounded(
                    "seat-refresh-operations",
                    &|row| {
                        row.fields.get("project") == Some(&text(&project))
                            && row.fields.get("seat") == Some(&text(WORKER))
                    },
                    128,
                    1_048_576,
                )
                .unwrap();
            if !matches!(
                remaining,
                wefton_state_ports::store::Bounded::Complete(rows) if rows.is_empty()
            ) {
                bad.push(format!("{point}/{gone}: operation record stayed open"));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");

    // Two consecutive interrupted leftovers keep at most one .kept-<seat> folder.
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (repo, data, project, _base) = rvq_fixture(&root);
    let seat = data.join("worktrees").join(&project).join("worker");
    for n in 0..2 {
        commit_file(&repo, &format!("cut{n}"), "cut\n", "advance");
        let task = seatback_extra_task(&repo, &data, &project, &format!("c{n}"));
        let cut = seat_assign_with_mask(&repo, &data, &project, &task, Some("making"));
        assert_eq!(cut.status.code(), Some(99), "cut {n}: {}", err_str(&cut));
        let out = seat_assign_with_mask(&repo, &data, &project, &task, None);
        assert!(out.status.success(), "recover {n}: {}", err_str(&out));
    }
    let kept: Vec<_> = rvq_names(&seat)
        .into_iter()
        .filter(|name| name.starts_with(".kept-"))
        .collect();
    assert_eq!(kept, vec![".kept-worker"]);
    let pstore = open_store(&data.join("projects").join(&project));
    let (inbox, _) = wefton_state_ports::leader_inbox::peek(&pstore, &project);
    let notices = inbox
        .iter()
        .filter(|n| n.kind == "seat_refresh_kept")
        .count();
    assert_eq!(notices, 2);
}

#[test]
fn real_iso_seat_missing_parent_unreadable_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (repo, data, project, _base) = rvq_fixture(&root);
    let worktrees = data.join("worktrees");
    fs::remove_dir_all(&worktrees).unwrap();
    commit_file(&repo, "advanced", "advanced\n", "advance");
    let task = rvq_ready_task(&repo, &data, &project);
    let out = seat_assign_with_mask(&repo, &data, &project, &task, None);
    assert!(!out.status.success(), "{}", err_str(&out));
}

/// A seat whose old clone holds a link must be refreshed again and again.
#[test]
fn real_iso_seat_refresh_replaces_an_old_clone_with_links() {
    for kind in ["symlink", "hardlink"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (repo, data, project, _base) = rvq_fixture(&root);
        let seat = data.join("worktrees").join(&project).join("worker");
        for n in 0..3 {
            commit_file(&repo, &format!("{kind}{n}"), "advanced\n", "advance");
            // Build output that git ignores, as package managers and cargo make it.
            fs::create_dir_all(seat.join(".git/info")).unwrap();
            fs::write(seat.join(".git/info/exclude"), "out/\n").unwrap();
            let out_dir = seat.join("out");
            fs::create_dir_all(&out_dir).unwrap();
            fs::write(out_dir.join("a"), "x").unwrap();
            if kind == "symlink" {
                std::os::unix::fs::symlink("a", out_dir.join("b")).unwrap();
            } else {
                fs::hard_link(out_dir.join("a"), out_dir.join("b")).unwrap();
            }
            let task = seatback_extra_task(&repo, &data, &project, &format!("{kind}{n}"));
            let out = seat_assign_with_mask(&repo, &data, &project, &task, None);
            assert!(out.status.success(), "{kind} {n}: {}", err_str(&out));
        }
    }
}

#[test]
fn real_iso_cleanup_preview_counts_only_removable_linked_worktrees() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let (repo, data, project, _) = rvq_fixture(&root);
    let seat = data.join("worktrees").join(&project).join("worker");
    let retired = run_cli(
        &data,
        &repo,
        &[
            "agent",
            "retire",
            WORKER,
            "--project",
            &project,
            "--actor",
            HUMAN,
        ],
    );
    assert!(retired.status.success(), "{}", err_str(&retired));
    let check = |removable: bool| {
        let mut args = vec![
            "maintenance",
            "--only",
            "cleanup",
            "--kind",
            "worktree",
            "--actor",
            HUMAN,
            "--project",
            &project,
            "--dry-run",
        ];
        for preview in [true, false] {
            let out = run_cli(&data, &repo, &args);
            assert!(out.status.success(), "{out:?}");
            let result: Value =
                serde_json::from_str(out_str(&out).lines().next().unwrap()).unwrap();
            assert_eq!(result["removed"], u64::from(removable), "{result}");
            assert_eq!(result["skipped"], u64::from(!removable), "{result}");
            assert_eq!(result["failed"], 0);
            assert_eq!(seat.exists(), preview || !removable);
            args.pop();
        }
    };
    // An independent seat clone has its own retention and recovery path.
    check(false);
    fs::rename(&seat, root.join("original")).unwrap();
    git(
        &repo,
        &[
            "worktree",
            "add",
            "--detach",
            seat.to_str().unwrap(),
            "HEAD",
        ],
    );
    check(false); // HEAD has no remote-tracking branch.
    git(&repo, &["update-ref", "refs/remotes/fixture/trunk", "HEAD"]);
    fs::write(seat.join("local"), "uncommitted").unwrap();
    check(false);
    assert_eq!(
        fs::read_to_string(seat.join("local")).unwrap(),
        "uncommitted"
    );
    fs::remove_file(seat.join("local")).unwrap();
    check(true);
}
