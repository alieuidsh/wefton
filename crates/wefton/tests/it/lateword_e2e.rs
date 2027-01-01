//! A word added to a running task is never passed over.
//!
//! Through the real `wefton` program, a real runner daemon, and the
//! stand-in vendor program (wefton gives it words in its next turn):
//! - (a) word mid-turn, worker reports done without having seen it;
//! - (b) word between the report and the start of the review;
//! - (c) word while the review runs;
//! - (d) word after a PASS, before the merge;
//! - (e) worker was given the word in the running turn, report ignores it.
//!
//! Plus: withdraw takes a word back, information-only words hold nothing,
//! a word for a closed task is refused, and a worker that cannot go on
//! gives the known notice.
//!
//! r2 repairs three review findings: a word for a merged task is refused
//! with the follow-up command (the reopen commits with the message under
//! the project lock); a handed-over task reports once the new seat's
//! assignment carried the waiting word; a reviewer word promises no
//! merge wait.
#![cfg(feature = "test-runtime")]
#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const LEADER_ACTOR: &str = "human:leader";
const MODEL: &str = "test-model";
const CLI_TIMEOUT: Duration = Duration::from_secs(60);

fn wefton_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wefton"))
}

fn stub_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wefton-test-stub"))
}

/// One CLI run, bounded. Auto-start stays off so the only runner is the
/// one the test starts on purpose.
fn cli(home: &Path, args: &[&str]) -> std::process::Output {
    let mut command = wefton_testkit::wefton_command_from(wefton_bin());
    command.args(args);
    command.env("HOME", home);
    crate::harness::ext::run_command_timeout(&mut command, CLI_TIMEOUT)
        .unwrap_or_else(|error| panic!("run wefton {args:?}: {error}"))
}

fn stdout_text(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_text(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The first JSON object line (some commands print warnings first).
fn json_obj(output: &std::process::Output) -> serde_json::Value {
    let text = stdout_text(output);
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('{') {
            return serde_json::from_str(trimmed)
                .unwrap_or_else(|error| panic!("parse {trimmed:?}: {error}"));
        }
    }
    panic!(
        "no JSON in {text:?} / {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn wait_until(deadline: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < deadline {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    done()
}

/// What `setup` seeds for effect authorization: without this record
/// `project open` cannot authorize the worker copy. Same collection,
/// same id, same values as a real setup.
fn seed_effect_authorization(data: &Path) {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.to_owned(),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 1024 * 1024,
        });
    if store
        .get("effect-authorization", "current")
        .unwrap()
        .is_none()
    {
        store
            .insert(
                "effect-authorization",
                &InsertRecord {
                    id: "current".into(),
                    fields: [
                        (
                            "authorizationRevision".to_owned(),
                            JsonValue::Number(JsonNumber::Unsigned(1)),
                        ),
                        (
                            "roleGrants".to_owned(),
                            JsonValue::Object(Default::default()),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
}

fn git(args: &[&str], cwd: &Path) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap_or_else(|error| panic!("run git {args:?}: {error}"));
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

struct Rig {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    data: PathBuf,
    proj: String,
    reply_script: PathBuf,
    lead: String,
    worker: String,
    reviewer: String,
}

fn setup_project(start_runner: bool) -> Rig {
    let tmp = tempfile::tempdir().expect("temp dir");
    let root = tmp.path().canonicalize().expect("canonical root");
    let home = root.join("home");
    let data = root.join("data");
    let proj_dir = root.join("proj");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&proj_dir).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    git(&["init", "-q"], &proj_dir);
    git(&["config", "user.email", "t@t"], &proj_dir);
    git(&["config", "user.name", "t"], &proj_dir);
    std::fs::write(proj_dir.join("f.txt"), "hi\n").unwrap();
    git(&["add", "."], &proj_dir);
    git(&["commit", "-qm", "init"], &proj_dir);

    let data_arg = data.display().to_string();
    let sandbox = data.join("sandbox");
    std::fs::create_dir_all(&sandbox).unwrap();
    let roots_path = sandbox.join("approved-roots.json");
    std::fs::write(
        &roots_path,
        serde_json::json!({
            "read_only": ["/etc", "/usr", "/usr/bin", "/usr/lib", "/usr/lib64", "/usr/sbin"],
            "write": [&data_arg, &proj_dir.display().to_string(), &root.display().to_string()],
        })
        .to_string(),
    )
    .unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&roots_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    seed_effect_authorization(&data);
    // Reviews are required to close (mode standard), and every
    // review here is assigned by hand: plain tasks carry no review
    // plan, so no automatic review assigns behind the test.
    std::fs::write(
        data.join("context.json"),
        serde_json::json!({"answers": {"reviewMode": "standard"}}).to_string(),
    )
    .unwrap();

    let out = cli(
        &home,
        &[
            "project",
            "open",
            "--data-dir",
            &data_arg,
            "--name",
            "lateword",
            "--repo",
            &proj_dir.display().to_string(),
            "--actor",
            LEADER_ACTOR,
        ],
    );
    assert!(
        out.status.success(),
        "project open: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let proj = json_obj(&out)
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap()
        .to_owned();

    let out = cli(
        &home,
        &[
            "settings",
            "set",
            "review.diversity",
            "off",
            "--project",
            &proj,
            "--actor",
            LEADER_ACTOR,
            "--data-dir",
            &data_arg,
        ],
    );
    assert!(
        out.status.success(),
        "settings set review.diversity: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let reply_script = root.join("reply.json");
    std::fs::write(
        &reply_script,
        r#"{"text":"stand-in reply","exit_code":0,"delay_ms":0}"#,
    )
    .unwrap();
    std::fs::create_dir_all(data.join("runtimes")).unwrap();
    std::fs::write(
        data.join("runtimes").join("registry.json"),
        serde_json::json!({
            "version": 1,
            "runtimes": [
                {"id": "test.stub", "state": "READY", "path": stub_bin().display().to_string(),
                 "plugin_version": "0.1.0", "stub_script": reply_script.display().to_string()},
                {"id": "openai.codex", "state": "READY", "path": "/usr/bin/codex",
                 "plugin_version": "0.1.0"},
            ],
        })
        .to_string(),
    )
    .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::PermissionsExt::set_mode(
        &mut std::fs::metadata(data.join("runtimes").join("registry.json"))
            .unwrap()
            .permissions(),
        0o600,
    );

    let spawn = |home: &Path, args: &[&str]| -> String {
        let out = cli(home, args);
        assert!(
            out.status.success(),
            "spawn {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        json_obj(&out)
            .get("agentId")
            .and_then(|v| v.as_str())
            .unwrap()
            .to_owned()
    };
    let lead = spawn(
        &home,
        &[
            "agent",
            "spawn",
            "--data-dir",
            &data_arg,
            "--project",
            &proj,
            "--actor",
            LEADER_ACTOR,
            "--role",
            "leader",
            "--seat",
            "--name",
            "lead",
            "--model",
            MODEL,
        ],
    );
    let worker = spawn(
        &home,
        &[
            "agent",
            "spawn",
            "--data-dir",
            &data_arg,
            "--project",
            &proj,
            "--actor",
            LEADER_ACTOR,
            "--role",
            "worker",
            "--runtime",
            "test.stub",
            "--seat",
            "--name",
            "w1",
            "--from",
            &lead,
            "--model",
            MODEL,
        ],
    );
    let reviewer = spawn(
        &home,
        &[
            "agent",
            "spawn",
            "--data-dir",
            &data_arg,
            "--project",
            &proj,
            "--actor",
            LEADER_ACTOR,
            "--role",
            "reviewer",
            "--runtime",
            "test.stub",
            "--name",
            "r1",
            "--from",
            &lead,
            "--model",
            MODEL,
        ],
    );

    let rig = Rig {
        _tmp: tmp,
        root,
        home,
        data,
        proj,
        reply_script,
        lead,
        worker,
        reviewer,
    };
    if start_runner {
        rig.stop_runner();
        let base = rig.base();
        let mut args: Vec<&str> = vec!["runner", "start", "--interval", "0.1", "--daemon"];
        let refs: Vec<&str> = base.iter().map(String::as_str).collect();
        args.extend(refs);
        rig.run_ok(&args);
    }
    rig
}

fn setup() -> Rig {
    setup_project(true)
}

impl Rig {
    fn run(&self, args: &[&str]) -> std::process::Output {
        cli(&self.home, args)
    }

    fn run_ok(&self, args: &[&str]) -> std::process::Output {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "wefton {args:?} failed: {}",
            stderr_text(&output)
        );
        output
    }

    /// Ledger writers collide with a turn that settles in the same
    /// moment; the loser says "already exists". Retry those, fail on
    /// anything else.
    fn run_ledger(&self, args: &[&str]) -> std::process::Output {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let output = self.run(args);
            if output.status.success() {
                return output;
            }
            let stderr = stderr_text(&output);
            if Instant::now() < deadline && stderr.contains("already exists") {
                std::thread::sleep(Duration::from_millis(300));
                continue;
            }
            return output;
        }
    }

    fn base(&self) -> Vec<String> {
        vec![
            "--project".into(),
            self.proj.clone(),
            "--actor".into(),
            LEADER_ACTOR.into(),
            "--data-dir".into(),
            self.data.display().to_string(),
        ]
    }

    fn task_show(&self, task: &str) -> serde_json::Value {
        let base = self.base();
        let mut args: Vec<&str> = vec!["task", "show", task, "--json"];
        let refs: Vec<&str> = base.iter().map(String::as_str).collect();
        args.extend(refs);
        json_obj(&self.run_ok(&args))
    }

    fn task_state(&self, task: &str) -> String {
        self.task_show(task)
            .get("state")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_owned()
    }

    fn create_task(&self, goal: &str) -> String {
        let brief = self.root.join(format!("brief-{goal}.txt"));
        std::fs::write(
            &brief,
            format!("goal: {goal}\nacceptance: done\nconstraints: none\n"),
        )
        .unwrap();
        let base = self.base();
        let mut args: Vec<&str> = vec!["task", "create", "--brief-file"];
        let brief_arg = brief.display().to_string();
        args.push(&brief_arg);
        let refs: Vec<&str> = base.iter().map(String::as_str).collect();
        args.extend(refs);
        let text = stdout_text(&self.run_ok(&args));
        text.split_whitespace()
            .find(|word| word.starts_with("task_"))
            .unwrap_or_else(|| panic!("task id in {text:?}"))
            .to_owned()
    }

    fn ask(&self, agent: &str, task: &str) {
        let base = self.base();
        let mut args: Vec<&str> = vec!["agent", "ask", "--agent", agent, "--task", task];
        let refs: Vec<&str> = base.iter().map(String::as_str).collect();
        args.extend(refs);
        self.run_ok(&args);
    }

    /// `message send` as the leader seat: the full stdout plus the id.
    fn send_word_full(&self, agent: &str, task: Option<&str>, text: &str) -> (String, String) {
        let lead_actor = format!("agent:{}", self.lead);
        let data_arg = self.data.display().to_string();
        let mut args: Vec<&str> = vec!["message", "send", agent, text];
        if let Some(task) = task {
            args.extend(["--task", task]);
        }
        args.extend([
            "--project",
            &self.proj,
            "--actor",
            &lead_actor,
            "--data-dir",
            &data_arg,
        ]);
        let output = self.run_ok(&args);
        let stdout = stdout_text(&output);
        let id = stdout
            .split_whitespace()
            .find_map(|word| {
                let trimmed =
                    word.trim_matches(|c: char| c == '(' || c == ')' || c == '.' || c == ',');
                trimmed.strip_prefix("msg_").map(|_| trimmed.to_owned())
            })
            .unwrap_or_else(|| panic!("message id in {stdout:?}"));
        (id, stdout)
    }

    fn send_word(&self, agent: &str, task: &str, text: &str) -> String {
        self.send_word_full(agent, Some(task), text).0
    }

    fn try_send_word(&self, agent: &str, task: &str, text: &str) -> std::process::Output {
        let lead_actor = format!("agent:{}", self.lead);
        let data_arg = self.data.display().to_string();
        self.run(&[
            "message",
            "send",
            agent,
            text,
            "--task",
            task,
            "--project",
            &self.proj,
            "--actor",
            &lead_actor,
            "--data-dir",
            &data_arg,
        ])
    }

    fn withdraw(&self, id: &str) {
        let lead_actor = format!("agent:{}", self.lead);
        let data_arg = self.data.display().to_string();
        self.run_ok(&[
            "message",
            "withdraw",
            id,
            "--actor",
            &lead_actor,
            "--data-dir",
            &data_arg,
        ]);
    }

    fn project_store(&self) -> wefton_storage::st_store::FileStore {
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: self.data.join("projects").join(&self.proj),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 1024 * 1024,
        })
    }

    /// Messages of this project.
    fn messages(&self) -> Vec<serde_json::Value> {
        use wefton_state_ports::store::StorePort;
        self.project_store()
            .list("messages", &|_| true)
            .expect("list messages")
            .into_iter()
            .map(|row| record_json(&row))
            .collect()
    }

    fn message(&self, id: &str) -> serde_json::Value {
        self.messages()
            .into_iter()
            .find(|row| row.get("message_id").and_then(|v| v.as_str()) == Some(id))
            .unwrap_or_else(|| panic!("message {id} not found"))
    }

    fn delivery(&self, id: &str) -> String {
        self.message(id)
            .get("delivery_state")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_owned()
    }

    fn wait_delivery(&self, id: &str, state: &str) {
        assert!(
            wait_until(Duration::from_secs(90), || self.delivery(id) == state),
            "message {id} never reached {state}"
        );
    }

    /// Replies the host registered for this task (from `task show`).
    fn worker_replies(&self, task: &str) -> Vec<(String, String)> {
        self.task_show(task)
            .get("workerTurnReplies")
            .and_then(|value| value.as_array())
            .map(|replies| {
                replies
                    .iter()
                    .filter_map(|reply| {
                        Some((
                            reply.get("turnId")?.as_str()?.to_owned(),
                            reply.get("reply")?.as_str()?.to_owned(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn wait_replies(&self, task: &str, at_least: usize, what: &str) {
        let ok = wait_until(Duration::from_secs(90), || {
            self.worker_replies(task).len() >= at_least
        });
        assert!(ok, "no {at_least} replies for {what}");
    }

    fn try_report(&self, task: &str, agent: &str, summary: &str) -> std::process::Output {
        let data_arg = self.data.display().to_string();
        let actor = format!("agent:{agent}");
        let epoch = self
            .task_show(task)
            .get("ownerEpoch")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            .to_string();
        self.run_ledger(&[
            "task",
            "report",
            task,
            "--actor",
            &actor,
            "--summary",
            summary,
            "--owner-epoch",
            &epoch,
            "--data-dir",
            &data_arg,
        ])
    }

    fn report(&self, task: &str, seat: &str, agent: &str) {
        let tip = self.worktree_tip(seat);
        let summary = format!("TASK_REPORT {task}: COMPLETE did it tip={tip}");
        let out = self.try_report(task, agent, &summary);
        assert!(out.status.success(), "report failed: {}", stderr_text(&out));
        assert_eq!(self.task_state(task), "REPORTED", "report did not stick");
    }

    fn try_review_assign(&self, task: &str, note: &str) -> std::process::Output {
        let lead_actor = format!("agent:{}", self.lead);
        let data_arg = self.data.display().to_string();
        self.run_ledger(&[
            "review",
            "assign",
            task,
            "--reviewer",
            &self.reviewer,
            "--note",
            note,
            "--project",
            &self.proj,
            "--actor",
            &lead_actor,
            "--data-dir",
            &data_arg,
        ])
    }

    fn review_assign(&self, task: &str, note: &str) -> serde_json::Value {
        let out = self.try_review_assign(task, note);
        assert!(out.status.success(), "assign failed: {}", stderr_text(&out));
        json_obj(&out)
    }

    fn try_close(&self, task: &str) -> std::process::Output {
        let base = self.base();
        let mut args: Vec<&str> = vec!["task", "close", task];
        let refs: Vec<&str> = base.iter().map(String::as_str).collect();
        args.extend(refs);
        self.run_ledger(&args)
    }

    fn close_ok(&self, task: &str) {
        let out = self.try_close(task);
        assert!(out.status.success(), "close failed: {}", stderr_text(&out));
        assert_eq!(self.task_state(task), "DONE");
    }

    fn hand_over(&self, task: &str, agent: &str) {
        let base = self.base();
        let mut args: Vec<&str> = vec!["task", "hand-over", task, "--agent", agent];
        let refs: Vec<&str> = base.iter().map(String::as_str).collect();
        args.extend(refs);
        self.run_ok(&args);
    }

    /// A second worker seat (the rig starts with one).
    fn spawn_worker(&self, name: &str) -> String {
        let data_arg = self.data.display().to_string();
        let out = self.run_ok(&[
            "agent",
            "spawn",
            "--data-dir",
            &data_arg,
            "--project",
            &self.proj,
            "--actor",
            LEADER_ACTOR,
            "--role",
            "worker",
            "--runtime",
            "test.stub",
            "--seat",
            "--name",
            name,
            "--from",
            &self.lead,
            "--model",
            MODEL,
        ]);
        json_obj(&out)
            .get("agentId")
            .and_then(|v| v.as_str())
            .unwrap()
            .to_owned()
    }

    /// The repo's main HEAD (what a promote must expect).
    fn repo_tip(&self) -> String {
        git(&["rev-parse", "HEAD"], &self.root.join("proj"))
    }

    /// A PASS through the installed command, for the live request.
    fn record_pass(&self, task: &str, request: &str) {
        let signer = format!("agent:{}", self.reviewer);
        let data_arg = self.data.display().to_string();
        self.run_ok(&[
            "review",
            "record",
            task,
            "--project",
            &self.proj,
            "--actor",
            &signer,
            "--reviewer",
            &self.reviewer,
            "--verdict",
            "PASS",
            "--request",
            request,
            "--summary",
            "reviewed the whole range; task work only",
            "--data-dir",
            &data_arg,
        ]);
    }

    fn promote(&self, task: &str, expect_main: &str) {
        let base = self.base();
        let mut args: Vec<&str> = vec!["review", "promote", "--task", task];
        let refs: Vec<&str> = base.iter().map(String::as_str).collect();
        args.extend(["--expect-main", expect_main]);
        args.extend(refs);
        self.run_ok(&args);
    }

    /// The next reviewer turn reads this verdict line.
    fn write_verdict(&self, verdict: &str, reason: &str) {
        std::fs::write(
            &self.reply_script,
            serde_json::json!({
                "text": format!("VERDICT {verdict}: {reason}"),
                "exit_code": 0,
                "delay_ms": 0,
            })
            .to_string(),
        )
        .expect("write verdict script");
    }

    fn write_script(&self, text: &str, delay_ms: u64) {
        std::fs::write(
            &self.reply_script,
            serde_json::json!({"text": text, "exit_code": 0, "delay_ms": delay_ms}).to_string(),
        )
        .expect("write stub script");
    }

    fn write_gated_script(&self, text: &str, gate: &Path) {
        std::fs::write(
            &self.reply_script,
            serde_json::json!({"text": text, "exit_code": 0, "gate_dir": gate}).to_string(),
        )
        .expect("write gated script");
    }

    fn wait_pass(&self, task: &str) {
        use wefton_state_ports::store::StorePort;
        let ok = wait_until(Duration::from_secs(180), || {
            self.project_store()
                .get("review_fix_loops", task)
                .ok()
                .flatten()
                .and_then(|row| match row.fields.get("status") {
                    Some(wefton_foundation::core_error::JsonValue::String(status)) => {
                        Some(status.clone())
                    }
                    _ => None,
                })
                .as_deref()
                == Some("passed")
        });
        assert!(ok, "loop never passed");
    }

    /// The seat's worktree HEAD (what a report must name).
    fn worktree_tip(&self, seat: &str) -> String {
        let dir = self.data.join("worktrees").join(&self.proj).join(seat);
        git(&["rev-parse", "HEAD"], &dir)
    }

    /// A new commit in the seat's worktree.
    fn commit_work(&self, seat: &str, label: &str) {
        let dir = self.data.join("worktrees").join(&self.proj).join(seat);
        assert!(dir.is_dir(), "seat worktree missing: {}", dir.display());
        let file = dir.join("work.txt");
        let mut text = std::fs::read_to_string(&file).unwrap_or_default();
        text.push_str(&format!("work {label}\n"));
        std::fs::write(&file, text).unwrap();
        git(&["config", "user.email", "t@t"], &dir);
        git(&["config", "user.name", "t"], &dir);
        git(&["add", "."], &dir);
        git(&["commit", "-qm", &format!("work {label}")], &dir);
    }

    fn stop_runner(&self) {
        let base = self.base();
        let mut args: Vec<&str> = vec!["runner", "stop"];
        let refs: Vec<&str> = base.iter().map(String::as_str).collect();
        args.extend(refs);
        let _ = self.run(&args);
    }

    fn start_runner(&self) {
        self.stop_runner();
        let base = self.base();
        let mut args: Vec<&str> = vec!["runner", "start", "--interval", "0.1", "--daemon"];
        let refs: Vec<&str> = base.iter().map(String::as_str).collect();
        args.extend(refs);
        self.run_ok(&args);
    }

    fn wait_quiet(&self) {
        let base = self.base();
        let mut args = vec!["runner", "status", "--json"];
        args.extend(base.iter().map(String::as_str));
        let mut window = None;
        assert!(
            wait_until(Duration::from_secs(180), || {
                let status = json_obj(&self.run_ok(&args));
                let daemon = &status["daemon"];
                if daemon["alive"] != true || !status["running"].as_array().unwrap().is_empty() {
                    window = None;
                    return false;
                }
                let pid = daemon["pid"].as_u64().unwrap();
                let rounds = daemon["rounds_done"].as_u64().unwrap();
                let replies: usize = self
                    .messages()
                    .iter()
                    .filter(|row| {
                        row.get("delivery_state").and_then(|v| v.as_str()) == Some("ACKNOWLEDGED")
                    })
                    .count();
                match window {
                    Some((owner, count, start)) if owner == pid && count == replies => {
                        rounds >= start + 5
                    }
                    _ => {
                        window = Some((pid, replies, rounds));
                        false
                    }
                }
            }),
            "runner never drained"
        );
    }

    /// The stored task row (unprojected).
    fn stored_task(&self, task: &str) -> serde_json::Value {
        use wefton_state_ports::store::StorePort;
        let row = self
            .project_store()
            .get("tasks", task)
            .unwrap()
            .unwrap_or_else(|| panic!("task {task} not stored"));
        record_json(&row)
    }

    /// A PASS recorded for the current report revision (the fix loop
    /// keeps its old "passed" across rounds, so the row itself is the
    /// wait).
    fn wait_fresh_pass(&self, task: &str) {
        let revision = self
            .stored_task(task)
            .get("reportRevision")
            .and_then(|v| v.as_u64());
        let ok = wait_until(Duration::from_secs(180), || {
            self.stored_task(task)
                .get("reviews")
                .and_then(|v| v.as_array())
                .is_some_and(|reviews| {
                    reviews.iter().any(|row| {
                        row.get("verdict").and_then(|v| v.as_str()) == Some("PASS")
                            && row.get("reportRevision").and_then(|v| v.as_u64()) == revision
                    })
                })
        });
        assert!(ok, "fresh PASS never landed:\n{}", self.diagnose(task));
    }

    /// Overwrite the task's reviews (fault injection: a verdict that
    /// lands after the re-report, at the old revision).
    fn set_reviews(&self, task: &str, reviews: &serde_json::Value) {
        use wefton_state_ports::store::StorePort;
        let reviews = to_core(reviews);
        self.project_store()
            .update("tasks", task, None, &mut |row| {
                row.fields.insert("reviews".into(), reviews.clone());
                Ok(Some(row.clone()))
            })
            .unwrap();
    }

    /// Debug dump: the task row's report fields plus every message of
    /// the task (kind, state, id).
    fn diagnose(&self, task: &str) -> String {
        let mut lines = Vec::new();
        let shown = self.task_show(task);
        for key in [
            "state",
            "assignee",
            "reportRevision",
            "tip",
            "workerReportFailure",
            "workerReportMessage",
            "reviewerAgentId",
        ] {
            lines.push(format!("task.{key}={:?}", shown.get(key)));
        }
        lines.push(format!("task.reviews={:?}", shown.get("reviews")));
        for row in self.messages() {
            if row.get("task_id").and_then(|v| v.as_str()) != Some(task) {
                continue;
            }
            let text = message_text(&row).chars().take(80).collect::<String>();
            lines.push(format!(
                "to={:?} kind={:?} state={:?} id={:?} text={text:?}",
                row.get("to"),
                row.get("body").and_then(|b| b.get("kind")),
                row.get("delivery_state"),
                row.get("message_id"),
            ));
        }
        lines.join("\n")
    }
}

/// A stored record as JSON (fields plus the id).
fn record_json(row: &wefton_state_ports::store::StoredRecord) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    map.insert("id".into(), serde_json::Value::String(row.id.clone()));
    for (key, value) in &row.fields {
        map.insert(key.clone(), json_from(value));
    }
    serde_json::Value::Object(map)
}

fn to_core(value: &serde_json::Value) -> wefton_foundation::core_error::JsonValue {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    match value {
        serde_json::Value::Null => JsonValue::Null,
        serde_json::Value::Bool(value) => JsonValue::Bool(*value),
        serde_json::Value::Number(value) => JsonValue::Number(
            value
                .as_u64()
                .map(JsonNumber::Unsigned)
                .or_else(|| value.as_i64().map(JsonNumber::Signed))
                .or_else(|| value.as_f64().map(JsonNumber::Float))
                .expect("number"),
        ),
        serde_json::Value::String(value) => JsonValue::String(value.clone()),
        serde_json::Value::Array(items) => JsonValue::Array(items.iter().map(to_core).collect()),
        serde_json::Value::Object(fields) => JsonValue::Object(
            fields
                .iter()
                .map(|(key, value)| (key.clone(), to_core(value)))
                .collect(),
        ),
    }
}

fn json_from(value: &wefton_foundation::core_error::JsonValue) -> serde_json::Value {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    match value {
        JsonValue::Null => serde_json::Value::Null,
        JsonValue::Bool(value) => serde_json::Value::Bool(*value),
        JsonValue::String(value) => serde_json::Value::String(value.clone()),
        JsonValue::Number(JsonNumber::Unsigned(value)) => (*value).into(),
        JsonValue::Number(JsonNumber::Signed(value)) => (*value).into(),
        JsonValue::Number(JsonNumber::Float(value)) => (*value).into(),
        JsonValue::Array(items) => items.iter().map(json_from).collect(),
        JsonValue::Object(fields) => fields
            .iter()
            .map(|(key, value)| (key.clone(), json_from(value)))
            .collect(),
    }
}

fn message_text(message: &serde_json::Value) -> String {
    message
        .get("body")
        .and_then(|body| body.get("text"))
        .and_then(|text| text.as_str())
        .unwrap_or_default()
        .to_owned()
}

/// (a) The word comes while the turn runs; the stand-in cannot take a
/// steer, so the worker reports done without having seen it. That
/// report must not count: the worker is asked again in the same
/// conversation, hears the word, reports again, and only then is the
/// task reported.
#[test]
fn real_iso_lateword_a_word_mid_turn_is_heard_before_report_counts() {
    let rig = setup();
    let task = rig.create_task("late-a");
    let gate = rig.root.join("late-a-gate");
    std::fs::create_dir(&gate).unwrap();
    rig.write_gated_script(
        &format!("slow work\nTASK_REPORT {task}: COMPLETE did it"),
        &gate,
    );
    rig.ask(&rig.worker, &task);
    assert!(
        wait_until(Duration::from_secs(60), || gate.join("entered").exists()),
        "the stand-in did not enter its turn"
    );
    let (word, send_out) = rig.send_word_full(
        &rig.worker,
        Some(&task),
        "lateword-alpha: also paint the fence",
    );
    assert!(
        send_out.contains("will not be merged"),
        "send names the merge promise: {send_out:?}"
    );
    rig.commit_work("w1", "a");
    std::fs::write(gate.join("release"), b"release").unwrap();
    rig.wait_replies(&task, 1, "first turn");
    // The first report must not count: the word still waits.
    assert_eq!(
        rig.task_state(&task),
        "ASSIGNED",
        "report with a waiting word must not finish the task"
    );
    assert_ne!(
        rig.delivery(&word),
        "ACKNOWLEDGED",
        "the worker has not heard the word yet"
    );
    // The worker is asked again in the SAME conversation ...
    rig.wait_replies(&task, 2, "re-ask turn");
    let followups: Vec<serde_json::Value> = rig
        .messages()
        .into_iter()
        .filter(|row| {
            row.get("task_id").and_then(|v| v.as_str()) == Some(task.as_str())
                && row
                    .get("body")
                    .and_then(|b| b.get("kind"))
                    .and_then(|v| v.as_str())
                    == Some("worker_completion")
        })
        .collect();
    assert!(
        followups
            .iter()
            .any(|row| { row.get("contextPolicy").and_then(|v| v.as_str()) == Some("continue") }),
        "re-ask continues the same conversation: {:?}\n{}",
        followups
            .iter()
            .map(|row| row.get("contextPolicy"))
            .collect::<Vec<_>>(),
        rig.diagnose(&task)
    );
    // ... hears the word, and only then does the report stick.
    rig.wait_delivery(&word, "ACKNOWLEDGED");
    assert!(
        wait_until(Duration::from_secs(90), || rig.task_state(&task)
            == "REPORTED"),
        "the second report never stuck"
    );
}

/// (b) The word comes between the report and the start of the review.
/// The task is reopened, the word waits for the worker's own next
/// turn in the same conversation, and neither review nor close can
/// pass the old tip.
#[test]
fn real_iso_lateword_b_word_between_report_and_review_reopens() {
    let rig = setup();
    let task = rig.create_task("late-b");
    rig.ask(&rig.worker, &task);
    rig.wait_replies(&task, 1, "worker turn");
    rig.wait_quiet();
    rig.stop_runner();
    rig.report(&task, "w1", &rig.worker);
    let (word, send_out) =
        rig.send_word_full(&rig.worker, Some(&task), "lateword-beta: also fix the gate");
    assert!(
        send_out.contains("will not be merged"),
        "send names the merge promise: {send_out:?}"
    );
    assert!(
        send_out.contains("reopened"),
        "send names the reopen: {send_out:?}"
    );
    assert_eq!(
        rig.task_state(&task),
        "ASSIGNED",
        "a REPORTED task with a waiting word must reopen"
    );
    let stored = rig.message(&word);
    assert_eq!(
        stored.get("delivery_state").and_then(|v| v.as_str()),
        Some("QUEUED")
    );
    assert_eq!(
        stored.get("contextPolicy").and_then(|v| v.as_str()),
        Some("continue"),
        "the word's own turn continues the same conversation"
    );
    let review = rig.try_review_assign(&task, "judge it");
    assert!(
        !review.status.success(),
        "review must not start on the reopened task"
    );
    let close = rig.try_close(&task);
    assert!(
        !close.status.success(),
        "close must not pass a task with a waiting word"
    );
    // The runner returns: the word's own turn carries it, the worker
    // reports again, and only then is the task reported.
    rig.start_runner();
    rig.wait_delivery(&word, "ACKNOWLEDGED");
    rig.report(&task, "w1", &rig.worker);
    assert_eq!(rig.task_state(&task), "REPORTED");
}

/// (c) The word comes while the review runs. The task reopens; the
/// running review judges the old tip and its PASS (if it lands) does
/// not count for the new report; a re-assign withdraws the old
/// request and the fresh round closes the task.
#[test]
fn real_iso_lateword_c_word_during_review_reopens_and_stales_pass() {
    let rig = setup();
    let task = rig.create_task("late-c");
    rig.ask(&rig.worker, &task);
    rig.wait_replies(&task, 1, "worker turn");
    rig.wait_quiet();
    rig.stop_runner();
    rig.report(&task, "w1", &rig.worker);
    let first_tip = rig
        .task_show(&task)
        .get("tip")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_owned();
    assert!(!first_tip.is_empty());
    let gate = rig.root.join("late-c-gate");
    std::fs::create_dir(&gate).unwrap();
    rig.write_gated_script("VERDICT PASS: good", &gate);
    let assigned = rig.review_assign(&task, "judge it");
    let request_id = assigned
        .get("review_request")
        .and_then(|request| request.get("message_id"))
        .and_then(|id| id.as_str())
        .expect("review request id")
        .to_owned();
    rig.start_runner();
    assert!(
        wait_until(Duration::from_secs(60), || gate.join("entered").exists()),
        "the reviewer did not enter its turn"
    );
    rig.send_word(&rig.worker, &task, "lateword-gamma: also oil the hinge");
    assert_eq!(
        rig.task_state(&task),
        "ASSIGNED",
        "a task with a running review and a waiting word must reopen"
    );
    // The running review judges the old tip.
    let reviewed = rig
        .task_show(&task)
        .get("reviewerAgentId")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_owned();
    assert!(
        !reviewed.is_empty(),
        "the review assignment stays while the worker goes back"
    );
    std::fs::write(gate.join("release"), b"release").unwrap();
    rig.wait_delivery(&request_id, "ACKNOWLEDGED");
    rig.write_script("stand-in reply", 0);
    // The worker hears the word through its own turn, then reports anew.
    rig.wait_replies(&task, 2, "worker turn for the word");
    rig.wait_quiet();
    rig.stop_runner();
    rig.commit_work("w1", "c2");
    rig.report(&task, "w1", &rig.worker);
    let second_tip = rig
        .task_show(&task)
        .get("tip")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_owned();
    assert_ne!(first_tip, second_tip, "the new report names a new tip");
    // The old review judged the old tip and stands as history, but the
    // re-report clears it: it cannot count for the new tip.
    assert_eq!(
        rig.delivery(&request_id),
        "ACKNOWLEDGED",
        "the old review ran to its end:\n{}",
        rig.diagnose(&task)
    );
    assert_eq!(
        rig.stored_task(&task).get("reviews"),
        Some(&serde_json::Value::Array(Vec::new())),
        "the re-report clears the old review:\n{}",
        rig.diagnose(&task)
    );
    // No merge yet: the new tip needs its own review.
    let close = rig.try_close(&task);
    assert!(
        !close.status.success(),
        "close must refuse until the new tip is reviewed:\n{}",
        rig.diagnose(&task)
    );
    assert!(
        stderr_text(&close).contains("task_close_review_required"),
        "the refusal names the review gate: {:?}",
        stderr_text(&close)
    );
    // The fresh PASS permits promotion, then close.
    rig.write_verdict("PASS", "fresh");
    rig.review_assign(&task, "judge the new tip");
    rig.start_runner();
    rig.wait_fresh_pass(&task);
    rig.promote(&task, &rig.repo_tip());
    rig.close_ok(&task);
}

/// (d) The word comes after a PASS, before the merge. The task
/// reopens, the old PASS does not count for the new report, and the
/// fresh round closes the task.
#[test]
fn real_iso_lateword_d_word_after_pass_blocks_merge_until_fresh() {
    let rig = setup();
    let task = rig.create_task("late-d");
    rig.ask(&rig.worker, &task);
    rig.wait_replies(&task, 1, "worker turn");
    rig.wait_quiet();
    rig.stop_runner();
    rig.report(&task, "w1", &rig.worker);
    rig.write_verdict("PASS", "good");
    rig.review_assign(&task, "judge it");
    rig.start_runner();
    rig.wait_pass(&task);
    rig.wait_quiet();
    rig.stop_runner();
    let word = rig.send_word(&rig.worker, &task, "lateword-delta: also sweep the floor");
    assert_eq!(
        rig.task_state(&task),
        "ASSIGNED",
        "a passed task with a waiting word must reopen"
    );
    assert_eq!(rig.delivery(&word), "QUEUED");
    // No turn runs while the runner is stopped: the report cannot pass
    // the waiting word, and neither can the close.
    rig.commit_work("w1", "d2");
    let tip = rig.worktree_tip("w1");
    let summary = format!("TASK_REPORT {task}: COMPLETE did more tip={tip}");
    let report = rig.try_report(&task, &rig.worker, &summary);
    assert!(
        !report.status.success(),
        "a report with a waiting word must not count"
    );
    assert!(
        stderr_text(&report).contains("leader_words_waiting"),
        "the refusal names the reason: {:?}",
        stderr_text(&report)
    );
    let close = rig.try_close(&task);
    assert!(
        !close.status.success(),
        "close must not pass a task with a waiting word"
    );
    // The runner returns: the word's own turn carries it, the worker
    // reports anew, and the OLD pass does not count for the new tip.
    rig.write_script("stand-in reply", 0);
    rig.start_runner();
    rig.wait_delivery(&word, "ACKNOWLEDGED");
    rig.wait_replies(&task, 2, "worker turn for the word");
    rig.wait_quiet();
    rig.stop_runner();
    // The old PASS is on record; the re-report clears it by design.
    let old_pass = rig.stored_task(&task).get("reviews").cloned();
    assert!(
        old_pass
            .as_ref()
            .and_then(|v| v.as_array())
            .is_some_and(|reviews| reviews
                .iter()
                .any(|row| row.get("verdict").and_then(|v| v.as_str()) == Some("PASS"))),
        "the old PASS is recorded:\n{}",
        rig.diagnose(&task)
    );
    rig.report(&task, "w1", &rig.worker);
    assert_eq!(
        rig.stored_task(&task).get("reviews"),
        Some(&serde_json::Value::Array(Vec::new())),
        "the re-report clears the old review:\n{}",
        rig.diagnose(&task)
    );
    // A verdict that lands after the re-report, at the old revision,
    // does not count either.
    rig.set_reviews(&task, old_pass.as_ref().expect("saved PASS"));
    let close = rig.try_close(&task);
    assert!(
        !close.status.success(),
        "the old PASS must not count for the new report:\n{}",
        rig.diagnose(&task)
    );
    assert!(
        stderr_text(&close).contains("task_close_review_required"),
        "the refusal names the review gate: {:?}",
        stderr_text(&close)
    );
    rig.set_reviews(&task, &serde_json::Value::Array(Vec::new()));
    rig.write_verdict("PASS", "fresh");
    rig.review_assign(&task, "judge the new tip");
    rig.start_runner();
    rig.wait_fresh_pass(&task);
    rig.promote(&task, &rig.repo_tip());
    rig.close_ok(&task);
}

/// (e) The worker was given the word in the running turn but its
/// report does not mention it. The review gets the added words
/// together with the task's text, so the miss is judged.
#[test]
fn real_iso_lateword_e_review_gets_words_worker_ignored() {
    let rig = setup();
    let task = rig.create_task("late-e");
    rig.ask(&rig.worker, &task);
    rig.wait_replies(&task, 1, "worker turn");
    let word = rig.send_word(
        &rig.worker,
        &task,
        "lateword-epsilon: also water the plants",
    );
    rig.ask(&rig.worker, &task);
    rig.wait_delivery(&word, "ACKNOWLEDGED");
    rig.wait_quiet();
    rig.stop_runner();
    // Heard words hold nothing: the report goes through.
    rig.report(&task, "w1", &rig.worker);
    let assigned = rig.review_assign(&task, "judge it");
    let request_id = assigned
        .get("review_request")
        .and_then(|request| request.get("message_id"))
        .and_then(|id| id.as_str())
        .expect("review request id")
        .to_owned();
    let text = message_text(&rig.message(&request_id));
    assert!(
        text.contains("lateword-epsilon"),
        "the review request carries the added words: {text:?}"
    );
}

/// A word the leader takes back holds nothing: the report goes through.
#[test]
fn real_iso_lateword_withdrawn_word_holds_nothing() {
    let rig = setup();
    let task = rig.create_task("late-w");
    rig.ask(&rig.worker, &task);
    rig.wait_replies(&task, 1, "worker turn");
    let word = rig.send_word(&rig.worker, &task, "lateword-zeta: forget this");
    rig.withdraw(&word);
    assert_eq!(rig.delivery(&word), "WITHDRAWN");
    rig.wait_quiet();
    rig.report(&task, "w1", &rig.worker);
}

/// A word that is only information (not for this task) holds nothing.
#[test]
fn real_iso_lateword_info_word_holds_nothing() {
    let rig = setup();
    let task = rig.create_task("late-i");
    rig.ask(&rig.worker, &task);
    rig.wait_replies(&task, 1, "worker turn");
    rig.wait_quiet();
    let (info, _) = rig.send_word_full(&rig.worker, None, "fyi: the kitchen moves");
    assert_eq!(rig.delivery(&info), "QUEUED");
    assert!(
        rig.message(&info).get("forWorkOf").is_none(),
        "information carries no task stamp"
    );
    rig.report(&task, "w1", &rig.worker);
}

/// A word for a closed task can never be read: the send is refused.
#[test]
fn real_iso_lateword_send_to_closed_task_is_refused() {
    let rig = setup();
    let task = rig.create_task("late-x");
    rig.ask(&rig.worker, &task);
    rig.wait_replies(&task, 1, "worker turn");
    rig.wait_quiet();
    rig.stop_runner();
    rig.report(&task, "w1", &rig.worker);
    rig.write_verdict("PASS", "good");
    rig.review_assign(&task, "judge it");
    rig.start_runner();
    rig.wait_pass(&task);
    rig.close_ok(&task);
    let out = rig.try_send_word(&rig.worker, &task, "too late");
    assert!(
        !out.status.success(),
        "a word for a closed task must be refused"
    );
    assert!(
        stderr_text(&out).contains("answers bind only open tasks"),
        "the refusal names the bind rule: {:?}",
        stderr_text(&out)
    );
}

/// Nothing waits forever: when the worker is asked once for waiting
/// words and still cannot report, the known notice reaches the leader
/// instead of a third turn. The planted settled re-ask is the spent
/// first ask: the turn below is refused, finds no re-ask to send, and
/// notifies. (A word's own turn would heal the wait by itself; the
/// second gate parks it so the test watches the refusal path only.)
#[test]
fn real_iso_lateword_second_refusal_notifies_leader() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let rig = setup();
    let task = rig.create_task("late-n");
    let gate1 = rig.root.join("late-n-gate1");
    let gate2 = rig.root.join("late-n-gate2");
    std::fs::create_dir(&gate1).unwrap();
    std::fs::create_dir(&gate2).unwrap();
    rig.write_gated_script(
        &format!("slow work\nTASK_REPORT {task}: COMPLETE did it"),
        &gate1,
    );
    rig.ask(&rig.worker, &task);
    assert!(
        wait_until(Duration::from_secs(60), || gate1.join("entered").exists()),
        "the stand-in did not enter its turn"
    );
    rig.send_word(&rig.worker, &task, "lateword-eta: also mind the gap");
    rig.commit_work("w1", "n");
    // The re-ask for revision 0 is already spent: a settled row with
    // its exact id, so the refusal below finds no re-ask to send.
    let spent = format!(
        "msg_{}",
        &wefton_foundation::sha256_hex(format!("worker-completion:{task}:0").as_bytes())[..32]
    );
    rig.project_store()
        .insert(
            "messages",
            &InsertRecord {
                id: spent,
                fields: [
                    (
                        "delivery_state".to_owned(),
                        JsonValue::String("ACKNOWLEDGED".into()),
                    ),
                    ("project_id".to_owned(), JsonValue::String(rig.proj.clone())),
                ]
                .into(),
            },
        )
        .unwrap();
    // Later turns park here, after the asserts below.
    rig.write_gated_script(
        &format!("slow again\nTASK_REPORT {task}: COMPLETE did it"),
        &gate2,
    );
    std::fs::write(gate1.join("release"), b"release").unwrap();
    rig.wait_replies(&task, 1, "first turn");
    assert_eq!(
        rig.task_state(&task),
        "ASSIGNED",
        "the report with a waiting word must not count:\n{}",
        rig.diagnose(&task)
    );
    let noticed = || {
        rig.messages().into_iter().any(|row| {
            row.get("body")
                .and_then(|body| body.get("kind"))
                .and_then(|kind| kind.as_str())
                == Some("worker_report_unregistered")
                && row.get("task_id").and_then(|v| v.as_str()) == Some(task.as_str())
                && message_text(&row).contains("leader_words_waiting")
        })
    };
    assert!(
        wait_until(Duration::from_secs(90), noticed),
        "the known notice never reached the leader:\n{}",
        rig.diagnose(&task)
    );
}

/// Two words where the second takes back the first: both hold the
/// report until the worker hears them, and the review sees both in
/// send order, so only the second counts.
#[test]
fn real_iso_lateword_takeback_pair_review_sees_both_in_order() {
    let rig = setup();
    let task = rig.create_task("late-t");
    rig.ask(&rig.worker, &task);
    rig.wait_replies(&task, 1, "worker turn");
    rig.wait_quiet();
    rig.stop_runner();
    let first = rig.send_word(&rig.worker, &task, "lateword-theta-one: paint the gate red");
    let second = rig.send_word(
        &rig.worker,
        &task,
        "lateword-theta-two: take that back, paint the gate blue, never red",
    );
    // Both wait: the report must not count.
    let tip = rig.worktree_tip("w1");
    let summary = format!("TASK_REPORT {task}: COMPLETE did it tip={tip}");
    let refused = rig.try_report(&task, &rig.worker, &summary);
    assert!(
        !refused.status.success(),
        "two waiting words must hold the report"
    );
    assert!(
        stderr_text(&refused).contains("leader_words_waiting"),
        "the refusal names the reason: {:?}",
        stderr_text(&refused)
    );
    // The worker hears both through its own turn ...
    rig.start_runner();
    rig.wait_delivery(&first, "ACKNOWLEDGED");
    rig.wait_delivery(&second, "ACKNOWLEDGED");
    rig.wait_quiet();
    rig.stop_runner();
    // ... and then the report goes through.
    rig.report(&task, "w1", &rig.worker);
    let assigned = rig.review_assign(&task, "judge it");
    let request_id = assigned
        .get("review_request")
        .and_then(|request| request.get("message_id"))
        .and_then(|id| id.as_str())
        .expect("review request id")
        .to_owned();
    let text = message_text(&rig.message(&request_id));
    let one = text
        .find("lateword-theta-one")
        .expect("the review quotes the first word");
    let two = text
        .find("lateword-theta-two")
        .expect("the review quotes the takeback");
    assert!(
        one < two,
        "the review sees both in send order, so only the second counts: {text:?}"
    );
}

/// A word for a task already merged to main is refused
/// with the follow-up command; the task stays REPORTED and still
/// closes. (Before, the send reopened the merged task and promised no
/// merge, wedging `task close` both ways.)
#[test]
fn real_iso_lateword_promoted_task_word_refused_with_followup() {
    let rig = setup();
    let task = rig.create_task("late-p");
    rig.ask(&rig.worker, &task);
    rig.wait_replies(&task, 1, "worker turn");
    rig.wait_quiet();
    rig.stop_runner();
    rig.commit_work("w1", "p1");
    rig.report(&task, "w1", &rig.worker);
    let assigned = rig.review_assign(&task, "judge it");
    let request_id = assigned
        .get("review_request")
        .and_then(|request| request.get("message_id"))
        .and_then(|id| id.as_str())
        .expect("review request id")
        .to_owned();
    rig.record_pass(&task, &request_id);
    let main = rig.repo_tip();
    rig.promote(&task, &main);
    assert_eq!(
        rig.task_state(&task),
        "REPORTED",
        "promote leaves REPORTED until close"
    );
    assert!(
        rig.stored_task(&task)
            .get("integratedBatch")
            .and_then(|v| v.as_str())
            .is_some(),
        "promote stamps the batch:\n{}",
        rig.diagnose(&task)
    );
    let before = rig.messages().len();
    let out = rig.try_send_word(&rig.worker, &task, "lateword-pi: one more thing");
    assert!(
        !out.status.success(),
        "a word for a merged task must be refused"
    );
    let stderr = stderr_text(&out);
    assert!(
        stderr.contains("follow-up task") && stderr.contains("task create"),
        "the refusal names the follow-up command: {stderr:?}"
    );
    assert_eq!(
        rig.task_state(&task),
        "REPORTED",
        "the refused word reopens nothing"
    );
    assert_eq!(
        rig.messages().len(),
        before,
        "the refused word stores nothing"
    );
    rig.close_ok(&task);
}

/// A word that waits while the task is handed over rides
/// the new seat's assignment, and the new holder's report counts.
/// (Before, every report was refused with leader_words_waiting forever.)
#[test]
fn real_iso_lateword_handover_after_waiting_word_reports() {
    let rig = setup();
    let worker2 = rig.spawn_worker("w2");
    let task = rig.create_task("late-h");
    rig.stop_runner();
    rig.hand_over(&task, &rig.worker);
    rig.ask(&rig.worker, &task);
    let word = rig.send_word(&rig.worker, &task, "lateword-eta: mind the gap");
    assert_eq!(rig.delivery(&word), "QUEUED");
    rig.hand_over(&task, &worker2);
    assert_eq!(
        rig.task_show(&task)
            .get("assignee")
            .and_then(|v| v.as_str()),
        Some(worker2.as_str()),
        "task moved seats"
    );
    rig.ask(&worker2, &task);
    // The new seat's assignment carries the waiting word.
    let assign = rig
        .messages()
        .into_iter()
        .find(|row| {
            row.get("task_id").and_then(|v| v.as_str()) == Some(task.as_str())
                && row.get("to").and_then(|v| v.as_str()) == Some(worker2.as_str())
                && row.get("type").and_then(|v| v.as_str()) == Some("TASK_ASSIGN")
        })
        .expect("new seat assignment");
    assert!(
        assign
            .get("carriedWordIds")
            .and_then(|v| v.as_array())
            .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(word.as_str()))),
        "the assignment carries the waiting word: {assign:?}"
    );
    let assign_id = assign
        .get("id")
        .and_then(|v| v.as_str())
        .expect("assign row id")
        .to_owned();
    rig.start_runner();
    rig.wait_delivery(&assign_id, "ACKNOWLEDGED");
    rig.wait_quiet();
    rig.stop_runner();
    assert_eq!(
        rig.delivery(&word),
        "QUEUED",
        "the orphaned original waits on"
    );
    rig.commit_work("w2", "h1");
    rig.report(&task, "w2", &worker2);
    assert_eq!(rig.task_state(&task), "REPORTED");
}

/// A word to the reviewer mid-review promises no merge
/// wait (it holds nothing) and the review still lands. (Before, the
/// send promised "will not be merged" while review, merge and close
/// all stayed unblocked.)
#[test]
fn real_iso_lateword_word_to_reviewer_promises_no_merge() {
    let rig = setup();
    let task = rig.create_task("late-r");
    rig.ask(&rig.worker, &task);
    rig.wait_replies(&task, 1, "worker turn");
    rig.wait_quiet();
    rig.stop_runner();
    rig.report(&task, "w1", &rig.worker);
    let gate = rig.root.join("late-r-gate");
    std::fs::create_dir(&gate).unwrap();
    rig.write_gated_script("VERDICT PASS: good", &gate);
    let assigned = rig.review_assign(&task, "judge it");
    let request_id = assigned
        .get("review_request")
        .and_then(|request| request.get("message_id"))
        .and_then(|id| id.as_str())
        .expect("review request id")
        .to_owned();
    rig.start_runner();
    assert!(
        wait_until(Duration::from_secs(60), || gate.join("entered").exists()),
        "the reviewer did not enter its turn"
    );
    let (word, send_out) = rig.send_word_full(&rig.reviewer, Some(&task), "lateword-rho: be kind");
    assert!(
        !send_out.contains("will not be merged"),
        "a reviewer word promises no merge wait: {send_out:?}"
    );
    assert!(
        rig.message(&word).get("forWorkOf").is_none(),
        "a reviewer word holds no task"
    );
    std::fs::write(gate.join("release"), b"release").unwrap();
    rig.wait_delivery(&request_id, "ACKNOWLEDGED");
    rig.wait_fresh_pass(&task);
    rig.close_ok(&task);
    // Read or still waiting, the word blocked nothing: the review
    // judged without it and the task closed.
    assert!(
        !message_text(&rig.message(&request_id)).contains("lateword-rho"),
        "the review judges without the reviewer word"
    );
}
