#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use crate::harness::git_repo;
use std::{fs, path::Path, process::Command, time::Duration};
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

#[test]
#[ignore = "needs working bubblewrap; run on a Linux host with WEFTON_TEST_REAL_CHECK=1"]
fn real_iso_installed_sh_check_records_bad_and_fixed_source() {
    let bwrap = "/usr/bin/bwrap";
    if std::env::var_os("WEFTON_TEST_REAL_CHECK").is_none() {
        assert!(
            wefton_testkit::command_from(bwrap)
                .args([
                    "--ro-bind",
                    "/",
                    "/",
                    "--unshare-pid",
                    "--unshare-net",
                    "--",
                    "/usr/bin/true",
                ])
                .status()
                .is_ok_and(|status| status.success()),
            "real_iso check requires a working {bwrap} on this host; install bubblewrap or set WEFTON_TEST_REAL_CHECK=1 to run without the preflight"
        );
    }
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = data.path();
    // The report guard only confirms a private git copy on the assigned
    // worker branch with a clean tip, so the worktree is a real repo.
    let worktree = work.path().canonicalize().unwrap();
    let source = worktree.join("n01-fixture/n01-check.sh");
    fs::create_dir(source.parent().unwrap()).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(&worktree)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", &worktree)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    };
    git(&["init", "-q", "--initial-branch=main"]);
    git(&["config", "user.name", "n01-fixture"]);
    git(&["config", "user.email", "n01-fixture@example.invalid"]);
    git(&["config", "commit.gpgsign", "false"]);
    git(&["commit", "-q", "--allow-empty", "-m", "base"]);
    git(&["checkout", "-q", "-b", "wefton/project_00000000/worker-1"]);
    fs::create_dir(root.join("sandbox")).unwrap();
    fs::write(
        root.join("sandbox.json"),
        serde_json::json!({"kind":"container","runtime":"bubblewrap","executable":bwrap,"image":"wefton/agent:1","network":"none"}).to_string(),
    ).unwrap();
    fs::write(
        root.join("sandbox/authority.json"),
        serde_json::json!({"backend":"bwrap","binary":bwrap}).to_string(),
    )
    .unwrap();

    let open = |dir: &Path| {
        open_file_store(FileStoreOptions {
            dir: dir.into(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        })
    };
    let insert = |store: &dyn StorePort, collection, id: &str, body: serde_json::Value| {
        let value = wefton_storage::st_state_files::parse_json_text(&body.to_string()).unwrap();
        let JsonValue::Object(fields) = value else {
            unreachable!()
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
    };
    let project = "project_00000000000000000000000000000001";
    let repo = root.canonicalize().unwrap().join("repo");
    fs::create_dir(&repo).unwrap();
    git_repo::init_git_repo_with_commit(&repo);
    insert(
        &open(root),
        "projects",
        project,
        serde_json::json!({
            "repo":repo,
            "policy":{
                "required_checks":["n01-sh-check"],
                "sandbox_checks":{"n01-sh-check":{"argv":["sh","-n","n01-fixture/n01-check.sh"]}}
            }
        }),
    );
    let store = open(&root.join("projects").join(project));
    insert(
        &store,
        "agents",
        "worker-1",
        serde_json::json!({
            "projectId":project,"name":"worker-1","role":"worker","runtimePluginId":"runtime","status":"IDLE",
            "createdAt":"2025-01-01T00:00:00.000Z","modelSelection":{"model":"route","effort":"route"},
            "worktree":worktree
        }),
    );
    for (task, script, expected) in [
        ("bad", "if then\n", 2),
        ("fixed", "if true; then :; fi\n", 0),
    ] {
        fs::write(&source, script).unwrap();
        // The guard needs a clean tip: commit the script (and anything the
        // previous report left in the worktree) before reporting.
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", task]);
        let tip = git(&["rev-parse", "HEAD"]);
        let tip = String::from_utf8(tip.stdout).unwrap();
        let summary = format!("done tip={}", tip.trim());
        insert(
            &store,
            "tasks",
            task,
            serde_json::json!({
                "projectId":project,"state":"ASSIGNED","assignee":"worker-1"
            }),
        );
        let output = crate::harness::ext::wefton_command()
            .args([
                "task",
                "report",
                task,
                "--actor",
                "agent:worker-1",
                "--summary",
                &summary,
                "--data-dir",
            ])
            .arg(root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}; owner rows: {:?}",
            String::from_utf8_lossy(&output.stderr),
            store
                .list("verification-check-launches", &|_| true)
                .unwrap()
                .into_iter()
                .map(|row| row.fields)
                .collect::<Vec<_>>()
        );
        let row: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            row["state"],
            if expected == 0 {
                "REPORTED"
            } else {
                "IN_PROGRESS"
            }
        );
        let persisted = store.get("tasks", task).unwrap().unwrap();
        let checks = wefton_storage::st_audit_log::canonical_json(&persisted.fields["checks"]);
        let checks: serde_json::Value = serde_json::from_str(&checks).unwrap();
        assert_eq!(checks[0]["exitCode"], expected);
        for field in ["logSha256", "sourceHash"] {
            assert_eq!(checks[0][field].as_str().map(str::len), Some(64));
        }
        let evidence =
            wefton_storage::st_audit_log::canonical_json(&persisted.fields["runnerEvidence"]);
        let evidence: serde_json::Value = serde_json::from_str(&evidence).unwrap();
        assert_eq!(evidence["reportRevision"], row["reportRevision"]);
    }
}

/// A sandbox that cannot be built is not a failed check: the stand-in
/// bind below plays the part of a host-only target the image lacks (like
/// /lib32 on some hosts). Through the real `task report` with a required
/// check, the run is recorded as could-not-run with the wrapper's own
/// sentence, never as exit 1 of the check; nothing goes back to the
/// worker. A check that really exits 1 stays a failed check.
#[test]
#[ignore = "needs working bubblewrap; run on a Linux host with WEFTON_TEST_REAL_CHECK=1"]
fn real_iso_sandbox_setup_failure_is_could_not_run() {
    let bwrap = "/usr/bin/bwrap";
    if std::env::var_os("WEFTON_TEST_REAL_CHECK").is_none() {
        assert!(
            wefton_testkit::command_from(bwrap)
                .args([
                    "--ro-bind",
                    "/",
                    "/",
                    "--unshare-pid",
                    "--unshare-net",
                    "--",
                    "/usr/bin/true",
                ])
                .status()
                .is_ok_and(|status| status.success()),
            "real_iso check requires a working {bwrap} on this host; install bubblewrap or set WEFTON_TEST_REAL_CHECK=1 to run without the preflight"
        );
    }
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let root = data.path();
    let worktree = work.path().canonicalize().unwrap();
    let source = worktree.join("n01-fixture/n01-check.sh");
    fs::create_dir(source.parent().unwrap()).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(&worktree)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", &worktree)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    };
    git(&["init", "-q", "--initial-branch=main"]);
    git(&["config", "user.name", "n01-fixture"]);
    git(&["config", "user.email", "n01-fixture@example.invalid"]);
    git(&["config", "commit.gpgsign", "false"]);
    git(&["commit", "-q", "--allow-empty", "-m", "base"]);
    git(&["checkout", "-q", "-b", "wefton/project_00000000/worker-1"]);
    fs::create_dir(root.join("sandbox")).unwrap();
    fs::write(
        root.join("sandbox.json"),
        serde_json::json!({"kind":"container","runtime":"bubblewrap","executable":bwrap,"image":"wefton/agent:1","network":"none"}).to_string(),
    ).unwrap();
    fs::write(
        root.join("sandbox/authority.json"),
        serde_json::json!({"backend":"bwrap","binary":bwrap}).to_string(),
    )
    .unwrap();

    let open = |dir: &Path| {
        open_file_store(FileStoreOptions {
            dir: dir.into(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        })
    };
    let insert = |store: &dyn StorePort, collection, id: &str, body: serde_json::Value| {
        let value = wefton_storage::st_state_files::parse_json_text(&body.to_string()).unwrap();
        let JsonValue::Object(fields) = value else {
            unreachable!()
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
    };
    let project = "project_00000000000000000000000000000001";
    let repo = root.canonicalize().unwrap().join("repo");
    fs::create_dir(&repo).unwrap();
    git_repo::init_git_repo_with_commit(&repo);
    insert(
        &open(root),
        "projects",
        project,
        serde_json::json!({
            "repo":repo,
            "policy":{
                "required_checks":["n01-sh-check"],
                "sandbox_checks":{"n01-sh-check":{"argv":["sh","n01-fixture/n01-check.sh"]}}
            }
        }),
    );
    let store = open(&root.join("projects").join(project));
    insert(
        &store,
        "agents",
        "worker-1",
        serde_json::json!({
            "projectId":project,"name":"worker-1","role":"worker","runtimePluginId":"runtime","status":"IDLE",
            "createdAt":"2025-01-01T00:00:00.000Z","modelSelection":{"model":"route","effort":"route"},
            "worktree":worktree
        }),
    );
    // A check that passes when the sandbox stands: the setup failure is
    // the sandbox's, never this script's.
    fs::write(&source, "exit 0\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "blocked"]);
    let tip = git(&["rev-parse", "HEAD"]);
    let tip = String::from_utf8(tip.stdout).unwrap();
    insert(
        &store,
        "tasks",
        "blocked",
        serde_json::json!({
            "projectId":project,"state":"ASSIGNED","assignee":"worker-1"
        }),
    );
    let output = crate::harness::ext::wefton_command()
        .args([
            "task",
            "report",
            "blocked",
            "--actor",
            "agent:worker-1",
            "--summary",
            &format!("done tip={}", tip.trim()),
            "--data-dir",
        ])
        .arg(root)
        .env(
            "WEFTON_TEST_CHECK_EXTRA_BIND",
            "/usr/bin:/checkfit-no-such-mount",
        )
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && stderr.contains("required_checks_unavailable"),
        "a check that could not run must hold the report, not pass it: {stderr}"
    );
    let persisted = store.get("tasks", "blocked").unwrap().unwrap();
    // The check record carries no exit code: the wrapper's exit is the
    // sandbox failing, never the check failing.
    let checks = wefton_storage::st_audit_log::canonical_json(&persisted.fields["checks"]);
    let checks: serde_json::Value = serde_json::from_str(&checks).unwrap();
    assert_eq!(checks[0]["exitCode"], serde_json::Value::Null);
    let spawn = checks[0]["spawnError"].as_str().unwrap_or("");
    assert!(
        spawn.contains("could not run") && spawn.contains("Can't mkdir /checkfit-no-such-mount"),
        "the wrapper's own sentence must be recorded: {spawn}"
    );
    assert_eq!(checks[0]["infraError"], true);
    let evidence =
        wefton_storage::st_audit_log::canonical_json(&persisted.fields["runnerEvidence"]);
    let evidence: serde_json::Value = serde_json::from_str(&evidence).unwrap();
    assert_eq!(evidence["outcome"], "unavailable");
    // Nothing goes back to the worker: no rework round, no pending return.
    assert!(
        matches!(persisted.fields.get("state"), Some(JsonValue::String(state)) if state == "REPORTED"),
        "a check that could not run stages no rework"
    );
    assert!(
        !persisted.fields.contains_key("requiredCheckReturn"),
        "no return staged for a check that could not run"
    );
    // Tried once more, then recorded once, and released: no launch row
    // survives its run (the retry itself is pinned where it lives, at
    // review level, by counting backend runs).
    let launches = store
        .list("verification-check-launches", &|_| true)
        .unwrap();
    assert!(
        launches.is_empty(),
        "released runs leave no rows: {:?}",
        launches.iter().map(|row| &row.id).collect::<Vec<_>>()
    );

    // The control: the same check, really exiting 1, stays a failed check.
    fs::write(&source, "exit 1\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "failed"]);
    let tip = git(&["rev-parse", "HEAD"]);
    let tip = String::from_utf8(tip.stdout).unwrap();
    insert(
        &store,
        "tasks",
        "failed",
        serde_json::json!({
            "projectId":project,"state":"ASSIGNED","assignee":"worker-1"
        }),
    );
    let output = crate::harness::ext::wefton_command()
        .args([
            "task",
            "report",
            "failed",
            "--actor",
            "agent:worker-1",
            "--summary",
            &format!("done tip={}", tip.trim()),
            "--data-dir",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let row: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(row["state"], "IN_PROGRESS");
    let persisted = store.get("tasks", "failed").unwrap().unwrap();
    let checks = wefton_storage::st_audit_log::canonical_json(&persisted.fields["checks"]);
    let checks: serde_json::Value = serde_json::from_str(&checks).unwrap();
    assert_eq!(checks[0]["exitCode"], serde_json::json!(1));
}

mod required {
    mod acceptance;
    mod dead_ends;
    use super::*;
    use crate::harness::{self, ext, git_repo, review_loop as fixture};
    use fixture::{AUTHOR as WORKER, LEADER, PROJECT, REVIEWER, TASK, TASK_LIMIT};
    use serde_json::{Value, json};
    use wefton_contracts::{
        proto_envelope::EnvelopeInput,
        proto_vocab::{ContextPolicy, MessageType},
    };
    use wefton_feature_ports::messages::MessageService;
    use wefton_feature_ports::{commands::GlobalContext, review::ReviewService};
    use wefton_state_ports::store::StoredRecord;
    use wefton_storage::{st_audit_log::canonical_json, st_state_files::parse_json_text};

    struct CheckProject {
        prod: harness::Prod,
        work: std::path::PathBuf,
        main: String,
    }
    fn json_value(value: &Value) -> JsonValue {
        parse_json_text(&value.to_string()).unwrap()
    }

    fn fields(value: Value) -> std::collections::BTreeMap<String, JsonValue> {
        let JsonValue::Object(fields) = json_value(&value) else {
            panic!("expected a JSON object");
        };
        fields
    }

    fn insert(store: &dyn StorePort, collection: &str, id: &str, value: Value) {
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

    fn wire(row: &StoredRecord) -> Value {
        serde_json::from_str(&canonical_json(&JsonValue::Object(row.fields.clone()))).unwrap()
    }

    fn stdout(output: ext::CliOutput) -> Value {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn refused(output: ext::CliOutput, reason: &str) {
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success() && err.contains(reason), "{err}");
    }

    impl CheckProject {
        fn new(argv: &[&str], timeout: u64, script: &str, with_leader: bool) -> Self {
            let prod = harness::Prod::new();
            let data = prod.data_dir();
            let work = data.join("worker");
            fs::create_dir(&work).unwrap();
            git_repo::init_git_repo_with_commit(&work);
            let main = Command::new("git")
                .current_dir(&work)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap();
            assert!(main.status.success());
            let main = String::from_utf8(main.stdout).unwrap().trim().to_owned();
            git_repo::git(
                &work,
                &[
                    "checkout",
                    "-qb",
                    &git_repo::worker_branch(PROJECT, "worker"),
                ],
            );
            fs::write(work.join("check.sh"), script).unwrap();
            git_repo::init_git_repo_with_commit(&work);
            fs::create_dir_all(data.join("sandbox")).unwrap();
            let bwrap = "/usr/bin/bwrap";
            fs::write(
                data.join("sandbox.json"),
                json!({
                    "kind":"container", "runtime":"bubblewrap", "executable":bwrap,
                    "image":"wefton/agent:1", "network":"none"
                })
                .to_string(),
            )
            .unwrap();
            fs::write(
                data.join("sandbox/authority.json"),
                json!({"backend":"bwrap","binary":bwrap}).to_string(),
            )
            .unwrap();
            let root = prod.state_inputs().state.store();
            insert(
                root,
                "projects",
                PROJECT,
                json!({
                    "repo": work,
                    "openedBy": "human:operator",
                    "policy": {
                        "review": {"mode":"t3-only", "max_rework_rounds": 1, "diversity": "off"},
                        "required_checks": ["configured-check"],
                        "sandbox_checks": {"configured-check": {"argv":argv, "wall_s":timeout}}
                    }
                }),
            );
            insert(
                root,
                "model-policy",
                "policy",
                json!({
                    "catalog":[{"model":"gpt-5.6-terra", "cli":"openai.codex", "cliId":"gpt-5.6-terra", "efforts":["high"]}]
                }),
            );
            let project = Self { prod, work, main };
            project.agent(WORKER, "worker");
            project.agent(REVIEWER, "reviewer");
            if with_leader {
                project.agent(LEADER, "leader");
            }
            project
        }

        fn private_worker_copy(&mut self) -> std::path::PathBuf {
            // A seat as a spawn makes it: its own clone under the data folder.
            let repo = self.work.clone();
            let seat = self
                .prod
                .data_dir()
                .join("worktrees")
                .join(PROJECT)
                .join("worker");
            fs::create_dir_all(seat.parent().unwrap()).unwrap();
            git_repo::git(
                &repo,
                &["clone", "-q", "--no-hardlinks", ".", seat.to_str().unwrap()],
            );
            self.work = seat.clone();
            // What a seat and a dispatch pin: the commit the work started from.
            self.store()
                .update("agents", WORKER, None, &mut |row| {
                    row.fields
                        .insert("base".into(), json_value(&json!(self.main)));
                    row.fields
                        .insert("worktree".into(), json_value(&json!(seat)));
                    Ok(Some(row.clone()))
                })
                .unwrap();
            repo
        }

        fn store(&self) -> &dyn StorePort {
            self.prod
                .state_inputs()
                .state
                .project_store(PROJECT)
                .unwrap()
        }

        fn agent(&self, id: &str, role: &str) {
            let vendor = if role == "reviewer" {
                "another"
            } else {
                "openai"
            };
            insert(
                self.store(),
                "agents",
                id,
                json!({
                    "projectId":PROJECT, "role":role, "name":role, "status":"IDLE",
                    "runtimePluginId":"openai.codex", "modelId":"gpt-5.6-terra", "effort":"high",
                    "vendor":vendor,
                    "modelSelection":{"model":"explicit","effort":"explicit"},
                    "createdAt":"2025-01-01T00:00:00.000Z", "worktree":self.work
                }),
            );
        }

        fn task(&self, id: &str, review: &str) {
            insert(
                self.store(),
                "tasks",
                id,
                json!({
                    "projectId":PROJECT, "assignee":WORKER, "state":"ASSIGNED", "description":"Fix the file",
                    "tier": if review == "full" { "T3" } else { "T0" },
                    "creator":format!("agent:{LEADER}"), "dispatchedBy":LEADER,
                    "reviewPlan":{"review":review}
                }),
            );
            self.store()
                .update("tasks", id, None, &mut |row| {
                    row.fields.insert(
                        "mod".into(),
                        wefton_mods::core::builtin_selection().to_json(),
                    );
                    Ok(Some(row.clone()))
                })
                .unwrap();
        }

        fn queue(&self, task: &str) -> String {
            self.prod
                .send(&EnvelopeInput {
                    project_id: PROJECT.into(),
                    from: LEADER.into(),
                    to: WORKER.into(),
                    message_type: MessageType::Question,
                    body: [("text".into(), fixture::text("Please finish the task"))].into(),
                    idempotency_key: format!("assignment:{task}"),
                    task_id: Some(task.into()),
                    thread_id: Some("original-conversation".into()),
                    correlation_id: None,
                    priority: None,
                    response_required: Some(true),
                    message_id: None,
                    context_policy: Some(ContextPolicy::Continue),
                })
                .unwrap()
                .message_id
        }

        fn cli(&self, args: &[&str]) -> ext::CliOutput {
            let out = ext::run_wefton(self.prod.data_dir(), args);
            eprintln!(
                "wefton {args:?} -> {} {}",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            );
            out
        }

        fn report(&self, task: &str) -> Value {
            let summary = git_repo::worker_report(&self.work, task, "finished");
            stdout(self.cli(&[
                "task",
                "report",
                task,
                "--actor",
                &format!("agent:{WORKER}"),
                "--summary",
                &summary,
            ]))
        }

        fn report_through_services(&self, task: &str) -> Value {
            let summary = git_repo::worker_report(&self.work, task, "finished");
            let epoch = self.row(task)["ownerEpoch"].as_u64().unwrap_or(0);
            let row = self
                .prod
                .handles()
                .report_task_at_epoch(
                    task,
                    &format!("agent:{WORKER}"),
                    &[],
                    &[],
                    Some(&summary),
                    epoch,
                )
                .unwrap();
            serde_json::from_str(&canonical_json(&row)).unwrap()
        }

        fn review(&self, task: &str, verdict: &str) -> Value {
            let handles = self.prod.handles();
            let assigned = handles
                .assign_review(task, "human:operator", REVIEWER, None, false, None)
                .unwrap();
            let assigned: Value = serde_json::from_str(&canonical_json(&assigned)).unwrap();
            let request = assigned["review_request"]["message_id"].as_str().unwrap();
            let recorded = handles
                .record_review(
                    task,
                    &format!("agent:{REVIEWER}"),
                    REVIEWER,
                    verdict,
                    None,
                    Some(request),
                )
                .unwrap();
            serde_json::from_str(&canonical_json(&recorded)).unwrap()
        }

        fn run_handler(
            &self,
            args: &[&str],
        ) -> Result<(), wefton_foundation::core_error::WeftonError> {
            let context = GlobalContext {
                data_dir: self.prod.data_dir().to_path_buf(),
                data_source: "test".into(),
                project: None,
                actor: None,
                json_output: false,
                platform: "linux".into(),
            };
            let handler = wefton::n01_commands::handlers()
                .into_iter()
                .find(|(group, _)| *group == args[0])
                .unwrap()
                .1;
            let argv = args.iter().copied().map(str::to_owned).collect::<Vec<_>>();
            let exit = handler(&argv, &context, &mut Vec::new())?;
            assert_eq!(exit, wefton_cli::cli_output::ExitCode::Success);
            Ok(())
        }

        fn row(&self, task: &str) -> Value {
            wire(&self.store().get("tasks", task).unwrap().unwrap())
        }

        fn messages(&self, task: &str, kind: &str) -> Vec<Value> {
            self.store()
                .list("messages", &|row| {
                    row.fields.get("task_id") == Some(&fixture::text(task))
                })
                .unwrap()
                .iter()
                .map(wire)
                .filter(|row| row["body"]["kind"] == kind)
                .collect()
        }

        fn deliveries(&self, task: &str) -> usize {
            self.store()
                .list("messages", &|row| {
                    row.id.starts_with(&format!("auto-review:{task}:"))
                        && row.id.ends_with(":delivery")
                })
                .unwrap()
                .len()
        }

        fn runner(&self) {
            let out = self.cli(&["runner", "run", "--once", "--project", PROJECT]);
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    fn red_project(with_leader: bool) -> CheckProject {
        CheckProject::new(
            &["sh", "./check.sh"],
            300,
            "printf 'check failed at the end\n' >&2\nexit 7\n",
            with_leader,
        )
    }

    #[test]
    fn real_iso_report_at_limit_without_leader_explains_the_hold() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        let project = red_project(false);
        project.task(TASK_LIMIT, "full");
        project
            .store()
            .update("tasks", TASK_LIMIT, None, &mut |row| {
                row.fields.insert("reworkRound".into(), fixture::number(1));
                Ok(Some(row.clone()))
            })
            .unwrap();
        let report = project.report_through_services(TASK_LIMIT);
        assert_eq!(report["state"], "REPORTED");
        assert_eq!(
            project.row(TASK_LIMIT)["requiredCheckReturn"]["sent"],
            false
        );
        let summary = git_repo::worker_report(&project.work, TASK_LIMIT, "finished again");
        let result = project.cli(&[
            "task",
            "report",
            TASK_LIMIT,
            "--actor",
            &format!("agent:{WORKER}"),
            "--summary",
            &summary,
        ]);
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            !result.status.success()
                && error.contains("rework limit")
                && error.contains("waive-checks")
                && error.contains("重工"),
            "{error}"
        );
        assert_eq!(
            project.row(TASK_LIMIT)["requiredCheckReturn"]["sent"],
            false
        );
    }

    #[test]
    fn real_iso_required_check_returns_to_same_worker_and_green_report_delivers() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        let project = red_project(true);
        project.task(TASK, "none");
        project
            .store()
            .update("tasks", TASK, None, &mut |row| {
                row.fields.insert("ownerEpoch".into(), fixture::number(7));
                Ok(Some(row.clone()))
            })
            .unwrap();
        let assignment = project.queue(TASK);
        let report = project.report_through_services(TASK);
        assert_eq!(project.deliveries(TASK), 0);
        assert_eq!(report["state"], "IN_PROGRESS");
        let row = project.row(TASK);
        assert_eq!(row["assignee"], WORKER);
        assert_eq!(row["reworkRound"], 1);
        assert_eq!(row["runnerEvidence"]["outcome"], "failed");
        assert_eq!(row["checks"][0]["exitCode"], 7);
        // A command-less task records which commit its evidence checked.
        assert!(!row["tip"].as_str().unwrap_or_default().is_empty());
        assert_eq!(row["runnerEvidence"]["checkedCommit"], row["tip"]);
        let rework = project.messages(TASK, "rework_request");
        assert_eq!(rework.len(), 1, "{rework:?}");
        assert_eq!(rework[0]["to"], WORKER);
        assert_eq!(rework[0]["ownerEpoch"], 7);
        assert_eq!(rework[0]["thread_id"], "original-conversation");
        assert_eq!(rework[0]["correlation_id"], assignment);
        assert_eq!(rework[0]["contextPolicy"], "continue");
        let body = rework[0]["body"]["text"].as_str().unwrap();
        assert!(
            body.contains("configured-check") && body.contains("check failed at the end"),
            "{body}"
        );
        refused(
            project.cli(&["task", "close", TASK, "--actor", "human:operator"]),
            "required_checks_failed",
        );

        fs::write(project.work.join("check.sh"), "exit 0\n").unwrap();
        assert_eq!(
            stdout(project.cli(&[
                "leader",
                "acquire",
                "--project",
                PROJECT,
                "--agent",
                LEADER,
                "--actor",
                "human:operator",
            ]))["leaderId"],
            LEADER
        );
        assert_eq!(project.deliveries(TASK), 0);
        let fixed = project.report_through_services(TASK);
        assert_eq!(fixed["runnerEvidence"]["outcome"], "passed");
        assert_eq!(project.deliveries(TASK), 1);
        assert!(project.row(TASK)["reportDeliveries"]["2"].is_object());
    }

    /// No precheck: the host's run at the report is what the promotion's gate
    /// reads, for the very commit that was reported and reviewed.
    #[test]
    fn real_iso_report_without_precheck_reaches_main_through_review_and_one_promote() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        let mut project = CheckProject::new(&["sh", "./check.sh"], 300, "exit 0\n", true);
        project.task(TASK, "full");
        let repo = project.private_worker_copy();
        project
            .store()
            .update("tasks", TASK, None, &mut |row| {
                row.fields
                    .insert("assignedBase".into(), json_value(&json!(project.main)));
                Ok(Some(row.clone()))
            })
            .unwrap();
        let reported = project.report_through_services(TASK);
        assert_eq!(reported["state"], "REPORTED");
        assert_eq!(reported["runnerEvidence"]["outcome"], "passed");
        let tip = project.row(TASK)["tip"].as_str().unwrap().to_owned();
        assert_eq!(reported["runnerEvidence"]["checkedCommit"], tip);
        let shown = project.cli(&[
            "task",
            "show",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ]);
        let stdout = String::from_utf8(shown.stdout).unwrap();
        assert!(
            shown.status.success()
                && stdout.contains(&format!(
                    "Checks / 檢查: ran configured-check (sh ./check.sh) on {tip}"
                )),
            "{stdout}"
        );
        assert_eq!(
            project.review(TASK, "PASS")["recorded_review"]["verdict"],
            "PASS"
        );
        let promoted = project.cli(&[
            "review",
            "promote",
            "--task",
            TASK,
            "--project",
            PROJECT,
            "--expect-main",
            &project.main,
            "--actor",
            "human:operator",
        ]);
        assert!(
            promoted.status.success(),
            "{}{}",
            String::from_utf8_lossy(&promoted.stdout),
            String::from_utf8_lossy(&promoted.stderr)
        );
        let head = Command::new("git")
            .current_dir(&repo)
            .args(["rev-parse", "refs/heads/main"])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&head.stdout).trim(), tip);
        assert_ne!(tip, project.main);
    }

    #[test]
    fn real_iso_review_repair_rechecks_before_close() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        record_repair(true);
    }

    #[test]
    fn real_iso_plain_record_delivers_rechecked_repair_without_confirmation() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        record_repair(false);
    }

    fn record_repair(close: bool) {
        let mut project = CheckProject::new(
            &["sh", "./check.sh"],
            300,
            "IFS= read -r line < work.txt\nprintf '%s\\n' \"$line\"\n",
            true,
        );
        project.task(TASK, "full");
        if !close {
            let mut files = wefton_mods::builtin::embedded_files();
            let manifest = String::from_utf8(files.remove("mod.toml").unwrap())
                .unwrap()
                .replace("id = \"builtin\"", "id = \"repair-test\"")
                .replace("confirm_repair = true", "confirm_repair = false");
            files.insert("mod.toml".into(), manifest.into_bytes());
            let settings = wefton_mods::load_embedded(files).unwrap();
            wefton_mods::install(
                &wefton_host_state::mod_store::FileModStore,
                project.prod.data_dir(),
                &settings,
                std::time::SystemTime::now(),
                std::process::id(),
            )
            .unwrap();
            project
                .store()
                .update("tasks", TASK, None, &mut |row| {
                    row.fields
                        .insert("mod".into(), settings.selection().to_json());
                    Ok(Some(row.clone()))
                })
                .unwrap();
        }
        let repo = project.private_worker_copy();
        project
            .store()
            .update("agents", WORKER, None, &mut |row| {
                row.fields.insert("paused".into(), JsonValue::Bool(true));
                Ok(Some(row.clone()))
            })
            .unwrap();
        fs::write(project.work.join("work.txt"), "workr line\n").unwrap();
        git_repo::init_git_repo_with_commit(&project.work);
        project
            .store()
            .update("tasks", TASK, None, &mut |row| {
                row.fields
                    .insert("assignedBase".into(), fixture::text(&project.main));
                Ok(Some(row.clone()))
            })
            .unwrap();
        let report = project.report_through_services(TASK);
        assert_eq!(report["runnerEvidence"]["outcome"], "passed");
        assert!(
            report["checks"].to_string().contains("workr line"),
            "{report}"
        );
        let assigned = project
            .prod
            .handles()
            .assign_review(TASK, "human:operator", REVIEWER, None, false, None)
            .unwrap();
        let assigned: Value = serde_json::from_str(&canonical_json(&assigned)).unwrap();
        let request = assigned["review_request"]["message_id"].as_str().unwrap();
        let message = project.store().get("messages", request).unwrap().unwrap();
        let message = wire(&message);
        let copy = message["body"]["artifact"]["copyDir"].as_str().unwrap();
        fs::write(Path::new(copy).join("work.txt"), "worker line\n").unwrap();
        if !close {
            stdout(project.cli(&[
                "leader",
                "acquire",
                "--project",
                PROJECT,
                "--agent",
                LEADER,
                "--actor",
                "human:operator",
            ]));
            assert_eq!(project.deliveries(TASK), 0);
        }
        let output = ext::wefton_command()
            .args([
                "review",
                "record",
                TASK,
                "--project",
                PROJECT,
                "--actor",
                &format!("agent:{REVIEWER}"),
                "--reviewer",
                REVIEWER,
                "--verdict",
                "PASS",
                "--request",
                request,
                "--summary",
                "repaired spelling\nCHECK unit: exit 0",
            ])
            .args(close.then_some("--close"))
            .arg("--data-dir")
            .arg(project.prod.data_dir())
            .env("WEFTON_ACTOR", "human:operator")
            .output()
            .unwrap();
        if !close {
            assert!(output.status.success(), "{output:?}");
            let row = project.row(TASK);
            assert!(row["checks"].to_string().contains("worker line"), "{row}");
            assert_eq!(project.deliveries(TASK), 1, "{row}");
            assert!(row["reportDeliveries"]["1"].is_object(), "{row}");
            return;
        }
        assert!(
            !output.status.success(),
            "a repair awaiting confirmation closed the task"
        );
        let waiting = project.row(TASK);
        assert_eq!(waiting["state"], "REPORTED", "{waiting}");
        assert_eq!(waiting["runnerEvidence"]["outcome"], "passed", "{waiting}");
        assert!(
            waiting["checks"].to_string().contains("worker line"),
            "{waiting}"
        );
        let waived = project.cli(&[
            "task",
            "close",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--waive-review",
            "approve the repair",
        ]);
        assert!(
            !waived.status.success(),
            "closing still requires confirmation"
        );
        assert_eq!(project.row(TASK)["state"], "REPORTED");
        let confirmed = project.cli(&[
            "review",
            "record",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            REVIEWER,
            "--verdict",
            "PASS",
            "--summary",
            "CONFIRM",
            "--close",
        ]);
        assert!(
            !confirmed.status.success()
                && String::from_utf8_lossy(&confirmed.stderr).contains("review_close_refused"),
            "{}",
            String::from_utf8_lossy(&confirmed.stderr)
        );
        let row = project.row(TASK);
        assert_eq!(row["state"], "REPORTED", "{row}");
        assert_eq!(row["runnerEvidence"]["outcome"], "passed", "{row}");
        assert!(row["checks"].to_string().contains("worker line"), "{row}");
        assert!(!row["checks"].to_string().contains("workr line"), "{row}");
        assert_eq!(
            fs::read_to_string(project.work.join("work.txt")).unwrap(),
            "workr line\n"
        );
        let promoted = project.cli(&[
            "review",
            "promote",
            "--task",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--expect-main",
            &project.main,
        ]);
        assert!(
            promoted.status.success(),
            "{}{}",
            String::from_utf8_lossy(&promoted.stdout),
            String::from_utf8_lossy(&promoted.stderr)
        );
        let closed = project.cli(&[
            "task",
            "close",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ]);
        assert!(
            closed.status.success(),
            "{}",
            String::from_utf8_lossy(&closed.stderr)
        );
        assert_eq!(project.row(TASK)["state"], "DONE");
        let output = Command::new("git")
            .current_dir(repo)
            .args(["rev-parse", "refs/heads/main"])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            row["tip"].as_str().unwrap()
        );
    }

    #[test]
    fn real_iso_required_check_delivery_paths() {
        use wefton_feature_ports::compose::compose_dispatch::compose_auto_review::{
            AutoReviewOutcome, after_verdict,
        };

        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        let project = red_project(true);
        project.task(TASK_LIMIT, "full");
        project
            .store()
            .update("tasks", TASK_LIMIT, None, &mut |row| {
                row.fields.insert("reworkRound".into(), fixture::number(1));
                Ok(Some(row.clone()))
            })
            .unwrap();
        assert_eq!(
            project.report_through_services(TASK_LIMIT)["state"],
            "REPORTED"
        );
        let pass = project.review(TASK_LIMIT, "PASS");
        assert_eq!(pass["recorded_review"]["verdict"], "PASS");
        let reviewer = format!("agent:{REVIEWER}");
        assert!(matches!(
            after_verdict(&project.prod.handles(), TASK_LIMIT, &reviewer, REVIEWER).unwrap(),
            AutoReviewOutcome::Waiting(_)
        ));
        assert_eq!(project.deliveries(TASK_LIMIT), 0);
        refused(
            project.cli(&[
                "review",
                "verify",
                "--task",
                TASK_LIMIT,
                "--project",
                PROJECT,
                "--actor",
                "human:operator",
            ]),
            "required_checks_failed",
        );
        refused(
            project.cli(&[
                "task",
                "close",
                TASK_LIMIT,
                "--actor",
                "human:operator",
                "--waive-review",
                "approved",
            ]),
            "required_checks_failed",
        );
        let branch = format!("refs/heads/{}", git_repo::worker_branch(PROJECT, "worker"));
        let promote = [
            "review",
            "promote",
            "--task",
            TASK_LIMIT,
            "--project",
            PROJECT,
            "--integration-ref",
            &branch,
            "--expect-main",
            &project.main,
            "--actor",
            "human:operator",
        ];
        let promotion_refused = project.run_handler(&promote).unwrap_err();
        assert!(promotion_refused.message.contains("Required checks failed"));
        let verify = project.cli(&[
            "review",
            "verify",
            "--task",
            TASK_LIMIT,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ]);
        assert!(
            String::from_utf8_lossy(&verify.stderr).contains("必要檢查失敗"),
            "{}",
            String::from_utf8_lossy(&verify.stderr)
        );
        refused(verify, "required_checks_failed");
        let limited = project.messages(TASK_LIMIT, "rework_limit");
        assert_eq!(limited.len(), 1, "{limited:?}");
        assert_eq!(limited[0]["to"], LEADER);
        assert_eq!(project.row(TASK_LIMIT)["reworkRound"], 1);
        assert!(project.messages(TASK_LIMIT, "rework_request").is_empty());
    }

    #[test]
    fn real_iso_required_check_waiver_requires_the_leader_and_appears_in_status() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        let project = red_project(true);
        project.task(TASK, "none");
        assert_eq!(
            project.report_through_services(TASK)["state"],
            "IN_PROGRESS"
        );
        let leader = format!("agent:{LEADER}");
        refused(
            project.cli(&["task", "waive-checks", TASK, "--actor", &leader]),
            "說明豁免原因",
        );
        for actor in [
            "human:operator",
            &format!("agent:{REVIEWER}"),
            &format!("agent:{WORKER}"),
        ] {
            refused(
                project.cli(&[
                    "task",
                    "waive-checks",
                    TASK,
                    "--actor",
                    actor,
                    "--reason",
                    "accepted risk",
                ]),
                "required_check_waiver_forbidden",
            );
        }
        refused(
            project.cli(&[
                "task",
                "waive-checks",
                TASK,
                "--actor",
                &format!("agent:{WORKER}"),
                "--reason",
                "accepted risk",
            ]),
            "wefton leader acquire",
        );
        let worker = format!("agent:{WORKER}");
        let err = String::from_utf8_lossy(
            &project
                .cli(&[
                    "task",
                    "waive-checks",
                    TASK,
                    "--actor",
                    &worker,
                    "--reason",
                    "accepted risk",
                ])
                .stderr,
        )
        .into_owned();
        assert!(
            err.contains(&format!(
                "wefton leader acquire --agent {WORKER} --project {PROJECT} --actor {worker}"
            )),
            "{err}"
        );
        let empty_reason = project.cli(&[
            "task",
            "waive-checks",
            TASK,
            "--actor",
            &leader,
            "--reason",
            " ",
        ]);
        assert!(String::from_utf8_lossy(&empty_reason.stderr).contains("豁免原因"));
        refused(empty_reason, "required_check_waiver_reason");
        let waived = stdout(project.cli(&[
            "task",
            "waive-checks",
            TASK,
            "--actor",
            &leader,
            "--reason",
            "accepted risk",
        ]));
        let waiver = &waived["requiredCheckWaiver"];
        assert_eq!(
            waiver,
            &json!({"actor":leader,"reason":"accepted risk","reportRevision":1})
        );
        let shown =
            stdout(project.cli(&["task", "show", TASK, "--actor", "human:operator", "--json"]));
        assert_eq!(&shown["requiredCheckWaiver"], waiver);
        assert_eq!(shown["runnerEvidence"]["outcome"], "failed");
        assert_eq!(project.deliveries(TASK), 0);
        assert_eq!(
            stdout(project.cli(&[
                "leader",
                "acquire",
                "--project",
                PROJECT,
                "--agent",
                LEADER,
                "--actor",
                "human:operator",
            ]))["leaderId"],
            LEADER
        );
        assert_eq!(project.deliveries(TASK), 1);
        // Waiving the check lets the report through, but its change still has to land.
        refused(
            project.cli(&["task", "close", TASK, "--actor", "human:operator"]),
            "task_close_unmerged",
        );
        git_repo::git(
            &project.work,
            &["update-ref", "refs/heads/main", "HEAD", &project.main],
        );
        assert!(
            project
                .cli(&["task", "close", TASK, "--actor", "human:operator"])
                .status
                .success()
        );
        let closed = project.cli(&[
            "task",
            "waive-checks",
            TASK,
            "--actor",
            &leader,
            "--reason",
            "accepted risk",
        ]);
        assert!(String::from_utf8_lossy(&closed.stderr).contains("目前報告"));
        refused(closed, "required_check_waiver_inapplicable");
    }

    #[test]
    fn real_iso_required_check_and_review_fail_share_the_rework_limit() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        let project = CheckProject::new(&["sh", "./check.sh"], 300, "exit 0\n", true);
        project.task(TASK_LIMIT, "full");
        assert_eq!(
            project.report_through_services(TASK_LIMIT)["runnerEvidence"]["outcome"],
            "passed"
        );
        let review = project.review(TASK_LIMIT, "FAIL");
        assert_eq!(review["reworkRound"], 1);
        assert_eq!(project.messages(TASK_LIMIT, "rework_request").len(), 1);

        fs::write(project.work.join("check.sh"), "exit 7\n").unwrap();
        let limited = project.report_through_services(TASK_LIMIT);
        assert_eq!(limited["state"], "REPORTED");
        assert_eq!(limited["runnerEvidence"]["outcome"], "limit_reached");
        assert_eq!(project.row(TASK_LIMIT)["reworkRound"], 1);
        project
            .run_handler(&["runner", "run", "--once", "--project", PROJECT])
            .unwrap();
        assert_eq!(project.messages(TASK_LIMIT, "rework_request").len(), 1);
        let notices = project.messages(TASK_LIMIT, "rework_limit");
        assert_eq!(notices.len(), 1);
        let id = notices[0]["message_id"].as_str().unwrap();
        let earlier = archive_check_notice(project.store(), id);
        project
            .store()
            .update("tasks", TASK_LIMIT, None, &mut |row| {
                let JsonValue::Object(pending) = row.fields.get_mut("requiredCheckReturn").unwrap()
                else {
                    panic!("missing check return");
                };
                pending.remove("sent");
                Ok(Some(row.clone()))
            })
            .unwrap();
        project
            .run_handler(&["runner", "run", "--once", "--project", PROJECT])
            .unwrap();
        assert_eq!(project.row(TASK_LIMIT)["requiredCheckReturn"]["sent"], true);
        assert!(project.messages(TASK_LIMIT, "rework_limit").is_empty());
        assert_eq!(
            project
                .store()
                .get("messages-archive", id)
                .unwrap()
                .unwrap()
                .fields,
            earlier.fields
        );
    }

    fn archive_check_notice(store: &dyn StorePort, id: &str) -> StoredRecord {
        let mut earlier = store.get("messages", id).unwrap().unwrap();
        let JsonValue::Object(body) = earlier.fields.get_mut("body").unwrap() else {
            panic!("missing notice body");
        };
        body.insert("text".into(), fixture::text("Earlier check notice."));
        store
            .insert(
                "messages-archive",
                &InsertRecord {
                    id: id.into(),
                    fields: earlier.fields.clone(),
                },
            )
            .unwrap();
        store.delete("messages", id, Some(earlier.version)).unwrap();
        earlier
    }

    #[test]
    fn real_iso_required_check_unavailable_holds_report() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        for (argv, script, outcome, detail) in [
            (
                &["sh", "./check.sh"][..],
                "fixture-missing-check-tool\n",
                "unavailable",
                "fixture-missing-check-tool",
            ),
            (
                &["sh", "./check.sh"][..],
                "kill -STOP \"$$\"\n",
                // The wall clock stops it: could not finish, never failed.
                "unfinished",
                "could not finish",
            ),
        ] {
            let project = CheckProject::new(
                argv,
                if outcome == "unfinished" { 1 } else { 300 },
                script,
                true,
            );
            project.task(TASK, "none");
            let row = project.report_through_services(TASK);
            assert_eq!(row["state"], "REPORTED");
            assert_eq!(row["runnerEvidence"]["outcome"], outcome);
            assert_eq!(project.deliveries(TASK), 0);
            assert!(project.messages(TASK, "rework_request").is_empty());
            refused(
                project.cli(&["task", "close", TASK, "--actor", "human:operator"]),
                detail,
            );
        }
    }

    #[test]
    fn real_iso_optional_check_recovery_keeps_the_recorded_result() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        let project = red_project(true);
        project.task(TASK, "none");
        let evidence = json!({"reportRevision":1, "outcome":"unavailable", "sourceHash":null});
        project
            .store()
            .update("tasks", TASK, None, &mut |row| {
                row.fields.extend(fields(json!({
                    "state":"REPORTED", "reportRevision":1, "requiredCheckNames":[],
                    "meta":{"checks":["configured-check"]}, "runnerEvidence":evidence,
                    "checkRecoveryError":"check unavailable"
                })));
                Ok(Some(row.clone()))
            })
            .unwrap();

        project.runner();
        let row = project.row(TASK);
        assert!(row.get("checkRecoveryError").is_none(), "{row}");
        assert_eq!(row["runnerEvidence"], evidence);
        assert!(row["checks"].is_null(), "{row}");
    }

    #[test]
    fn real_iso_required_check_notice_recovery_keeps_the_archived_notice() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        let project = CheckProject::new(
            &["sh", "./check.sh"],
            300,
            "fixture-missing-check-tool\n",
            true,
        );
        project.task(TASK, "none");
        assert_eq!(
            project.report_through_services(TASK)["runnerEvidence"]["outcome"],
            "unavailable"
        );
        let notices = project.messages(TASK, "required_check_unavailable");
        assert_eq!(notices.len(), 1);
        let id = notices[0]["message_id"].as_str().unwrap();
        let store = project.store();
        let earlier = archive_check_notice(store, id);
        store
            .update("tasks", TASK, None, &mut |row| {
                row.fields.insert(
                    "checkRecoveryError".into(),
                    fixture::text("Retry the check hold."),
                );
                Ok(Some(row.clone()))
            })
            .unwrap();

        project
            .run_handler(&["runner", "run", "--once", "--project", PROJECT])
            .unwrap();

        assert!(project.row(TASK).get("checkRecoveryError").is_none());
        assert!(
            project
                .messages(TASK, "required_check_unavailable")
                .is_empty()
        );
        assert_eq!(
            store.get("messages-archive", id).unwrap().unwrap().fields,
            earlier.fields
        );
    }

    #[test]
    fn real_iso_required_check_return_resumes_in_a_new_process() {
        if harness::sandbox_skip::skip_unmapped_root() {
            return;
        }
        let project = CheckProject::new(
            &["sh", "./check.sh"],
            300,
            "echo tail
exit 7
",
            false,
        );
        project.task(TASK, "none");
        let before = project.report(TASK);
        assert_eq!(before["runnerEvidence"]["outcome"], "failed");
        assert_eq!(before["requiredCheckReturn"]["sent"], false);
        assert_eq!(before["reworkRound"], 1);
        assert!(project.messages(TASK, "rework_request").is_empty());

        project.agent(LEADER, "leader");
        project.runner();
        assert_eq!(project.messages(TASK, "rework_request").len(), 1);
        project
            .store()
            .update("tasks", TASK, None, &mut |row| {
                let Some(JsonValue::Object(pending)) = row.fields.get_mut("requiredCheckReturn")
                else {
                    panic!("missing persisted return");
                };
                pending.insert("sent".into(), JsonValue::Bool(false));
                Ok(Some(row.clone()))
            })
            .unwrap();
        let summary = git_repo::worker_report(&project.work, TASK, "finished again");
        refused(
            project.cli(&[
                "task",
                "report",
                TASK,
                "--actor",
                &format!("agent:{WORKER}"),
                "--summary",
                &summary,
            ]),
            "退回通知仍在排隊",
        );
        project
            .run_handler(&["runner", "run", "--once", "--project", PROJECT])
            .unwrap();
        let after = project.row(TASK);
        assert_eq!(after["requiredCheckReturn"]["sent"], true);
        assert_eq!(after["reportRevision"], before["reportRevision"]);
        assert_eq!(after["checks"], before["checks"]);
        assert_eq!(after["reworkRound"], 1);
        assert_eq!(project.messages(TASK, "rework_request").len(), 1);
        assert_eq!(project.deliveries(TASK), 0);
    }
}
