//! The whole story through the real commands and a real
//! runner with the stand-in program.
//!
//! Five tests, each with its own data directory, project, seats, and
//! runner daemon (all spawned by the test; the daemon is stopped again at
//! the end):
//! - story A: the review judges the worker's report against the
//!   leader's added words, which ride with the task's text.
//! - handover and waiting words: unanswered words ride one handover,
//!   marked; two waiting words.
//! - word while working: a mid-work word is not taken, then heard.
//! - story B: three rework rounds go through, the fourth FAIL spends the
//!   budget, then the leader's return opens one more round and `review
//!   assign` works again.
//! - drop in every state, with a runner restart in between.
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

struct StressLoad {
    stopped: std::sync::Arc<std::sync::atomic::AtomicBool>,
    workers: Vec<std::thread::JoinHandle<()>>,
}

impl StressLoad {
    fn start() -> Self {
        use std::sync::atomic::{AtomicBool, Ordering};
        let stopped = std::sync::Arc::new(AtomicBool::new(false));
        let mut workers = Vec::new();
        // Nextest sets this to "none" during ordinary runs.
        if std::env::var("NEXTEST_STRESS_CURRENT")
            .is_ok_and(|iteration| iteration.parse::<u64>().is_ok())
        {
            let cpus = std::thread::available_parallelism().unwrap().get();
            let count = cpus * 2;
            eprintln!(
                "leadwords stress: {} beside {count} load threads for {cpus} CPUs",
                wefton_bin().display()
            );
            for _ in 0..count {
                let stopped = stopped.clone();
                workers.push(std::thread::spawn(move || {
                    while !stopped.load(Ordering::Relaxed) {
                        std::hint::spin_loop();
                    }
                }));
            }
        }
        Self { stopped, workers }
    }
}

impl Drop for StressLoad {
    fn drop(&mut self) {
        self.stopped
            .store(true, std::sync::atomic::Ordering::Relaxed);
        for worker in self.workers.drain(..) {
            worker.join().expect("load thread");
        }
    }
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
    worker2: String,
    reviewer: String,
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
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }

    /// Ledger writers (`task report`, `task return`, `review assign`,
    /// `review record`) collide with a turn that settles in the same
    /// moment; the loser says "already exists". Retry those, fail on
    /// anything else.
    fn run_ledger_ok(&self, args: &[&str]) -> std::process::Output {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let output = self.run(args);
            if output.status.success() {
                return output;
            }
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            if Instant::now() < deadline && stderr.contains("already exists") {
                std::thread::sleep(Duration::from_millis(300));
                continue;
            }
            panic!("wefton {args:?} failed: {stderr}");
        }
    }

    /// Like [`Rig::run_ledger_ok`], but a genuine refusal (anything but a
    /// collision) comes back for the caller to inspect.
    fn run_ledger(&self, args: &[&str]) -> std::process::Output {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let output = self.run(args);
            if output.status.success() {
                return output;
            }
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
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
        assert!(
            ok,
            "no {at_least} replies for {what} (have {}):\n{}",
            self.worker_replies(task).len(),
            self.diagnose_queue(task),
        );
    }

    /// Debug dump: every message queued for this task's worker seat, and
    /// the runner's view.
    fn diagnose_queue(&self, task: &str) -> String {
        use wefton_state_ports::store::StorePort;
        let mut lines = Vec::new();
        lines.push(format!("worker={} reviewer={}", self.worker, self.reviewer));
        let shown = self.task_show(task);
        for key in [
            "state",
            "reworkRound",
            "assignee",
            "reworkLimitReached",
            "reviewerAgentId",
        ] {
            lines.push(format!("task.{key}={:?}", shown.get(key)));
        }
        lines.push(format!(
            "task.workerTurnReplies={:?}",
            shown.get("workerTurnReplies")
        ));
        if let Ok(Some(row)) = self.project_store().get("review_fix_loops", task) {
            lines.push(format!(
                "loop status={:?} charged={:?} next={:?} base={:?}",
                row.fields.get("status"),
                row.fields.get("charged"),
                row.fields.get("next_round"),
                row.fields.get("base_round"),
            ));
        } else {
            lines.push("loop: none under fix-loops".to_owned());
        }
        for row in self.messages() {
            let ours = row.get("task_id").and_then(|v| v.as_str()) == Some(task);
            if !ours {
                continue;
            }
            let text = row
                .get("body")
                .and_then(|b| b.get("text"))
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .chars()
                .take(100)
                .collect::<String>();
            lines.push(format!(
                "to={:?} kind={:?} state={:?} id={:?} text={text:?}",
                row.get("to"),
                row.get("kind")
                    .or_else(|| row.get("body").and_then(|b| b.get("kind"))),
                row.get("delivery_state"),
                row.get("message_id"),
            ));
        }
        lines.push(format!("settled replies: {}", self.settled_count()));
        let mut by_message: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        for row in self
            .project_store()
            .list("settled-replies", &|_| true)
            .unwrap_or_default()
        {
            let msg = row
                .fields
                .get("message_id")
                .and_then(|v| match v {
                    wefton_foundation::core_error::JsonValue::String(text) => Some(text.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            let reply = row
                .fields
                .get("reply")
                .and_then(|v| match v {
                    wefton_foundation::core_error::JsonValue::String(text) => Some(text.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            let agent = row
                .fields
                .get("agent_id")
                .and_then(|v| match v {
                    wefton_foundation::core_error::JsonValue::String(text) => Some(text.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            by_message.entry(msg).or_default().push(format!(
                "{agent}: {:?}",
                reply.chars().take(60).collect::<String>()
            ));
        }
        for (msg, replies) in &by_message {
            lines.push(format!("settled for {msg}: {} turn(s)", replies.len()));
            for reply in replies {
                lines.push(format!("  {reply}"));
            }
        }
        lines.join("\n")
    }

    fn settled_count(&self) -> usize {
        use wefton_state_ports::store::StorePort;
        self.project_store()
            .list("settled-replies", &|_| true)
            .expect("list settled replies")
            .len()
    }

    /// Before a ledger command, let the runner finish five quiet rounds
    /// (including any follow-up nudges) and check that no turn is running.
    /// A stalled daemon or a replacement cannot satisfy the window.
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
                let replies = self.settled_count();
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

    fn project_store(&self) -> wefton_storage::st_store::FileStore {
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: self.data.join("projects").join(&self.proj),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 1024 * 1024,
        })
    }

    /// Messages of this project, newest last.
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

    /// The stored request as its seat sees it: its own text, led by
    /// the frame the carried ids make — through the real display path.
    fn shown_request(&self, id: &str) -> String {
        use wefton_state_ports::store::StorePort;
        let store = self.project_store();
        let row = store
            .get("messages", id)
            .expect("read message")
            .unwrap_or_else(|| panic!("message {id} not found"));
        wefton_messages::task_message::shown_text(&store, &row.fields).expect("shown")
    }

    /// The seat's worktree HEAD (what a report must name).
    fn worktree_tip(&self, seat: &str) -> String {
        let dir = self.data.join("worktrees").join(&self.proj).join(seat);
        git(&["rev-parse", "HEAD"], &dir)
    }

    fn write_script(&self, text: &str, delay_ms: u64) {
        std::fs::write(
            &self.reply_script,
            serde_json::json!({"text": text, "exit_code": 0, "delay_ms": delay_ms}).to_string(),
        )
        .expect("write stub script");
    }

    fn stop_runner(&self) {
        let base = self.base();
        let mut args: Vec<&str> = vec!["runner", "stop"];
        let refs: Vec<&str> = base.iter().map(String::as_str).collect();
        args.extend(refs);
        let _ = self.run(&args);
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

fn json_from(value: &wefton_foundation::core_error::JsonValue) -> serde_json::Value {
    use wefton_foundation::core_error::{JsonNumber, JsonValue};
    match value {
        JsonValue::Null => serde_json::Value::Null,
        JsonValue::Bool(flag) => serde_json::Value::Bool(*flag),
        JsonValue::Number(JsonNumber::Unsigned(n)) => (*n).into(),
        JsonValue::Number(JsonNumber::Signed(n)) => (*n).into(),
        JsonValue::Number(JsonNumber::Float(_)) => serde_json::Value::Null,
        JsonValue::String(text) => serde_json::Value::String(text.clone()),
        JsonValue::Array(items) => items.iter().map(json_from).collect(),
        JsonValue::Object(fields) => fields
            .iter()
            .map(|(key, value)| (key.clone(), json_from(value)))
            .collect(),
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.stop_runner();
    }
}

/// A fresh project with leader, two worker seats, and a reviewer seat,
/// the stand-in registered READY, and a running runner daemon.
fn setup() -> Rig {
    setup_project(true)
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
    // No `setup` run: test hosts have no container runtime, and the rig
    // needs only the sandbox roots file (the stand-in runs unsandboxed).
    // Same shape `setup` writes, with this rig's roots added.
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
    // Leader-driven reviews, as the stories assume: no automatic review
    // may assign behind the leader's back. Same file `setup` writes,
    // read by `project open`.
    std::fs::write(
        data.join("context.json"),
        serde_json::json!({"answers": {"reviewMode": "off"}}).to_string(),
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
            "leadwords",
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

    // The vendor does not matter to a words test: answer off so the
    // reviews assign instead of asking.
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
    let worker2 = spawn(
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
            "w2",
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
        worker2,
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

impl Rig {
    fn create_task(&self, goal: &str) -> String {
        self.create_dependent(goal, None)
    }

    fn create_dependent(&self, goal: &str, upstream: Option<&str>) -> String {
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
        if let Some(upstream) = upstream {
            args.extend(["--depends-on", upstream]);
        }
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

    fn hand_over(&self, task: &str, agent: &str) {
        let base = self.base();
        let mut args: Vec<&str> = vec!["task", "hand-over", task, "--agent", agent];
        let refs: Vec<&str> = base.iter().map(String::as_str).collect();
        args.extend(refs);
        self.run_ok(&args);
    }

    /// `message send` as the leader seat, returning the message id from
    /// its output.
    fn send_word(&self, agent: &str, task: &str, text: &str) -> String {
        let lead_actor = format!("agent:{}", self.lead);
        let data_arg = self.data.display().to_string();
        let args: Vec<&str> = vec![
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
        ];
        let output = stdout_text(&self.run_ok(&args));
        output
            .split_whitespace()
            .find_map(|word| {
                let trimmed =
                    word.trim_matches(|c: char| c == '(' || c == ')' || c == '.' || c == ',');
                trimmed.strip_prefix("msg_").map(|_| trimmed.to_owned())
            })
            .unwrap_or_else(|| panic!("message id in {output:?}"))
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

    fn report(&self, task: &str, seat: &str, agent: &str) {
        let tip = self.worktree_tip(seat);
        let summary = format!("TASK_REPORT {task}: COMPLETE did it tip={tip}");
        let data_arg = self.data.display().to_string();
        let actor = format!("agent:{agent}");
        let epoch = self
            .task_show(task)
            .get("ownerEpoch")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            .to_string();
        let out = self.run_ledger(&[
            "task",
            "report",
            task,
            "--actor",
            &actor,
            "--summary",
            &summary,
            "--owner-epoch",
            &epoch,
            "--data-dir",
            &data_arg,
        ]);
        assert!(
            out.status.success(),
            "report failed: {}\n{}",
            String::from_utf8_lossy(&out.stderr),
            self.diagnose_worktree(seat, agent),
        );
        assert_eq!(self.task_state(task), "REPORTED", "report did not stick");
    }

    /// Debug dump for a refused report: the agent's recorded worktree,
    /// the branch, and the canonical/metadata facts the guard checks.
    fn diagnose_worktree(&self, seat: &str, agent: &str) -> String {
        use wefton_state_ports::store::StorePort;
        let mut lines = Vec::new();
        let dir = self.data.join("worktrees").join(&self.proj).join(seat);
        lines.push(format!("seat dir: {}", dir.display()));
        lines.push(format!("seat dir exists: {}", dir.is_dir()));
        lines.push(format!("seat dir canonical: {:?}", dir.canonicalize()));
        let agent_row = self.project_store().get("agents", agent).ok().flatten();
        let recorded = agent_row
            .as_ref()
            .and_then(|row| row.fields.get("worktree").cloned())
            .unwrap_or(wefton_foundation::core_error::JsonValue::Null);
        lines.push(format!("agent worktree field: {recorded:?}"));
        lines.push(format!(
            "agent name/project: {:?}/{:?}",
            agent_row.as_ref().and_then(|row| row.fields.get("name")),
            agent_row
                .as_ref()
                .and_then(|row| row.fields.get("projectId")),
        ));
        let repo = {
            use wefton_state_ports::store::StorePort;
            let store = wefton_storage::st_store::open_file_store(
                wefton_storage::st_store::FileStoreOptions {
                    dir: self.data.clone(),
                    lock_timeout: Duration::from_secs(5),
                    max_cache_bytes: 1024 * 1024,
                },
            );
            store
                .get("projects", &self.proj)
                .ok()
                .flatten()
                .and_then(|row| row.fields.get("repo").cloned())
        };
        lines.push(format!("project repo field: {repo:?}"));
        let repo_path = match repo.as_ref() {
            Some(wefton_foundation::core_error::JsonValue::String(text)) => text.as_str(),
            _ => "",
        };
        for path in [dir.as_path(), Path::new(repo_path)] {
            let pin = wefton_host_state::fs_identity::checked_path(path, false);
            lines.push(format!(
                "checked_path({}): {:?}",
                path.display(),
                pin.is_ok()
            ));
            if let Ok(pin) = pin {
                use wefton_state_ports::filesystem::PinnedEntry;
                lines.push(format!(
                    "  kind={:?} check_parents={:?} check={:?}",
                    pin.identity().map(|identity| identity.kind),
                    pin.check_parents().is_ok(),
                    pin.check().is_ok(),
                ));
            }
        }
        // The guard's own git path, with its env: any error here is
        // the true cause the guard maps to unconfirmed.
        {
            use wefton_execution_ports::process::GitRunPort;
            let adapter = wefton_process::worktree_git::GitRunAdapter;
            let env: std::collections::BTreeMap<String, String> = [
                ("GIT_DIR".into(), ".git".into()),
                ("GIT_OPTIONAL_LOCKS".into(), "0".into()),
                ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
                ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
                ("GIT_NO_REPLACE_OBJECTS".into(), "1".into()),
                ("GIT_NO_LAZY_FETCH".into(), "1".into()),
            ]
            .into_iter()
            .collect();
            let args: Vec<String> = ["-c", "protocol.allow=never", "rev-parse", "--show-toplevel"]
                .into_iter()
                .map(str::to_owned)
                .collect();
            let fresh = wefton_foundation::git_repo::GitRepo::wefton_made();
            match adapter.run_git(&dir, &args, &env, None, &fresh) {
                Ok(output) => lines.push(format!(
                    "guard git: rc={} out={:?} err={:?}",
                    output.exit_code,
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr),
                )),
                Err(error) => lines.push(format!(
                    "guard git FAILED: {} / {:?}",
                    error.message, error.details,
                )),
            }
        }
        for args in [
            vec!["symbolic-ref", "--quiet", "HEAD"],
            vec![
                "rev-parse",
                "--path-format=absolute",
                "--show-toplevel",
                "--git-common-dir",
                "--verify",
                "HEAD^{commit}",
            ],
            vec!["status", "--porcelain=v1", "-z"],
        ] {
            let output = std::process::Command::new("git")
                .args(&args)
                .current_dir(&dir)
                .output();
            match output {
                Ok(output) => lines.push(format!(
                    "git {:?}: rc={:?} out={:?}",
                    args,
                    output.status.code(),
                    String::from_utf8_lossy(&output.stdout),
                )),
                Err(error) => lines.push(format!("git {args:?}: {error}")),
            }
        }
        lines.join("\n")
    }

    fn review_assign(&self, task: &str, note: &str) -> serde_json::Value {
        let lead_actor = format!("agent:{}", self.lead);
        let mut args: Vec<&str> = vec![
            "review",
            "assign",
            task,
            "--reviewer",
            &self.reviewer,
            "--note",
            note,
        ];
        let data_arg = self.data.display().to_string();
        args.extend([
            "--project",
            &self.proj,
            "--actor",
            &lead_actor,
            "--data-dir",
            &data_arg,
        ]);
        let out = self.run_ledger(&args);
        assert!(
            out.status.success(),
            "assign failed: {}\n{}",
            String::from_utf8_lossy(&out.stderr),
            self.diagnose_queue(task),
        );
        json_obj(&out)
    }

    /// The next reviewer turn reads this verdict line. Verdicts come
    /// from the reviewer's own turns, never from `review record`: a CLI
    /// record would race the turn the request itself started.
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

    /// The task's current worker: seat name and agent id. Follows the
    /// fresh-worker swap.
    fn current_worker(&self, task: &str) -> (String, String) {
        use wefton_state_ports::store::StorePort;
        let shown = self.task_show(task);
        let agent = shown
            .get("assignee")
            .and_then(|v| v.as_str())
            .expect("assignee")
            .to_owned();
        let seat = self
            .project_store()
            .get("agents", &agent)
            .ok()
            .flatten()
            .and_then(|row| match row.fields.get("name") {
                Some(wefton_foundation::core_error::JsonValue::String(name)) => Some(name.clone()),
                _ => None,
            })
            .expect("seat name");
        (seat, agent)
    }

    /// FAIL round N landed: the task round climbs (rounds 1-3); the
    /// fourth FAIL spends the budget instead of climbing. The reviews
    /// list keeps one entry per reviewer, so it cannot count rounds.
    fn wait_fail_round(&self, task: &str, round: u32) {
        if round <= 3 {
            let ok = wait_until(Duration::from_secs(180), || {
                self.task_show(task)
                    .get("reworkRound")
                    .and_then(|v| v.as_u64())
                    == Some(u64::from(round))
            });
            assert!(
                ok,
                "FAIL round {round} never landed:\n{}",
                self.diagnose_queue(task)
            );
        } else {
            let ok = wait_until(Duration::from_secs(180), || {
                self.task_show(task)
                    .get("reworkLimitReached")
                    .and_then(|v| v.as_bool())
                    == Some(true)
            });
            assert!(
                ok,
                "round budget never spent:\n{}",
                self.diagnose_queue(task)
            );
        }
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
        assert!(ok, "loop never passed:\n{}", self.diagnose_queue(task));
    }

    /// The worker repairs: a new commit in its worktree.
    fn commit_repair(&self, seat: &str, round: u32) {
        let dir = self.data.join("worktrees").join(&self.proj).join(seat);
        let file = dir.join("work.txt");
        let mut text = std::fs::read_to_string(&file).unwrap_or_default();
        text.push_str(&format!("repair round {round}\n"));
        std::fs::write(&file, text).unwrap();
        git(&["config", "user.email", "t@t"], &dir);
        git(&["config", "user.name", "t"], &dir);
        git(&["add", "."], &dir);
        git(&["commit", "-qm", &format!("repair {round}")], &dir);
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

fn agent_command(rig: &Rig, args: &[&str]) -> serde_json::Value {
    let base = rig.base();
    let mut words = vec!["agent"];
    words.extend_from_slice(args);
    words.push("--json");
    words.extend(base.iter().map(String::as_str));
    let output = rig.run(&words);
    let answer = json_obj(&output);
    assert_eq!(output.status.success(), answer["ok"] != false, "{answer}");
    answer
}

fn project_counts(rig: &Rig) -> [usize; 5] {
    use wefton_state_ports::store::{Bounded, StorePort};
    let store = rig.project_store();
    ["agents", "spawn-claims", "tasks", "runs", "messages"].map(|collection| {
        let Bounded::Complete(rows) = store.list_bounded(collection, &|_| true, 32, 32).unwrap()
        else {
            panic!("unexpectedly many {collection}")
        };
        rows.len()
    })
}

#[test]
fn real_iso_spawn_and_ask_refuse_blank_choices_before_writing() {
    let rig = setup_project(false);
    let task = rig.create_task("check choices");
    let before = project_counts(&rig);
    for (flag, blank) in [
        ("--model", "　"),
        ("--effort", " "),
        ("--request-id", ""),
        ("--from", " "),
    ] {
        let asked = agent_command(
            &rig,
            &["ask", "--agent", "w1", "--task", &task, flag, blank],
        );
        assert_eq!(asked["ok"], false, "{flag}: {asked}");
        assert!(
            asked["message"].as_str().unwrap().contains(&flag[2..]),
            "{asked}"
        );
    }
    for flag in [
        "--model",
        "--effort",
        "--runtime",
        "--request-id",
        "--from",
        "--role",
        "--task-text",
        "--tier",
        "--author-runtime",
    ] {
        let mut args = vec![
            "spawn",
            "--name",
            "工程師",
            "--task-title",
            "工作",
            flag,
            "　",
        ];
        if flag != "--runtime" {
            args.extend(["--runtime", "test.stub"]);
        }
        if flag != "--model" {
            args.extend(["--model", MODEL]);
        }
        let refused = agent_command(&rig, &args);
        assert_eq!(refused["ok"], false, "{flag}: {refused}");
        assert!(
            refused["message"].as_str().unwrap().contains(&flag[2..]),
            "{refused}"
        );
    }
    let blank_name = agent_command(
        &rig,
        &["spawn", "--seat", "--role", "leader", "--name", " "],
    );
    assert!(
        blank_name["message"].as_str().unwrap().contains("--name"),
        "{blank_name}"
    );
    assert_eq!(project_counts(&rig), before);
    let seat = agent_command(
        &rig,
        &[
            "spawn",
            "--seat",
            "--name",
            "工程師",
            "--runtime",
            "test.stub",
            "--model",
            MODEL,
        ],
    );
    assert_eq!(seat["seat"], true, "{seat}");
}

#[cfg(not(feature = "stall-zero-a"))]
#[test]
fn real_iso_spawn_and_ask_validate_the_complete_message_key_before_writing() {
    let rig = setup_project(false);
    let task = rig.create_task("request id");
    let ask = |id: &str| {
        agent_command(
            &rig,
            &["ask", "--agent", "w1", "--task", &task, "--request-id", id],
        )
    };
    let before = project_counts(&rig);
    let longest = "x".repeat(128 - format!("ask:{}:", rig.proj).len());
    let too_long = format!("{longest}x");
    for id in ["接手二", "two words", too_long.as_str()] {
        let spawned = agent_command(
            &rig,
            &[
                "spawn",
                "--name",
                "接手",
                "--runtime",
                "test.stub",
                "--model",
                MODEL,
                "--request-id",
                id,
                "--task-title",
                "工作",
                "--task-text",
                "檢查 報告",
            ],
        );
        assert_eq!(spawned["reason"], "ask_request_id_invalid", "{spawned}");
        let asked = ask(id);
        assert_eq!(asked["reason"], "ask_request_id_invalid", "{asked}");
    }
    assert_eq!(project_counts(&rig), before);
    let accepted = ask(&longest);
    assert!(accepted["runId"].is_string(), "{accepted}");
    assert_eq!(ask(&longest)["runId"], accepted["runId"]);
}

#[cfg(not(feature = "stall-zero-a"))]
#[test]
fn real_iso_spawn_and_ask_colliding_request_does_not_claim_a_new_seat() {
    let rig = setup_project(false);
    let task = rig.create_task("previous ask");
    let asked = agent_command(
        &rig,
        &[
            "ask",
            "--agent",
            "w1",
            "--task",
            &task,
            "--request-id",
            "clash",
        ],
    );
    assert!(asked["runId"].is_string(), "{asked}");
    let before = project_counts(&rig);
    let spawn = |id: &str| {
        agent_command(
            &rig,
            &[
                "spawn",
                "--name",
                "接手",
                "--runtime",
                "test.stub",
                "--model",
                MODEL,
                "--request-id",
                id,
                "--task-title",
                "工作",
                "--task-text",
                "檢查 報告",
            ],
        )
    };
    let refused = spawn("clash");
    assert_eq!(refused["reason"], "request_id_reused", "{refused}");
    assert_eq!(project_counts(&rig), before);
    let made = spawn("fresh");
    assert!(made["runId"].is_string(), "{made}");
    assert_eq!(spawn("fresh")["runId"], made["runId"]);
}

#[cfg(not(feature = "stall-zero-a"))]
#[test]
fn real_iso_spawn_retry_by_leader_name_replays_the_same_run() {
    let rig = setup_project(false);
    let spawn = |actor: &str| {
        let output = rig.run(&[
            "agent",
            "spawn",
            "--data-dir",
            &rig.data.display().to_string(),
            "--project",
            &rig.proj,
            "--actor",
            actor,
            "--name",
            "w9",
            "--runtime",
            "test.stub",
            "--model",
            MODEL,
            "--request-id",
            "idx-1",
            "--task-title",
            "工作",
            "--task-text",
            "檢查報告",
            "--json",
        ]);
        let answer = json_obj(&output);
        assert_eq!(output.status.success(), answer["ok"] != false, "{answer}");
        answer
    };
    let first = spawn("agent:lead");
    assert!(first["runId"].is_string(), "{first}");
    let after = project_counts(&rig);
    for actor in ["agent:lead", &format!("agent:{}", rig.lead)] {
        let retry = spawn(actor);
        for field in ["runId", "taskId", "agentId"] {
            assert_eq!(retry[field], first[field], "{actor}: {retry}");
        }
    }
    assert_eq!(spawn(LEADER_ACTOR)["reason"], "spawn_claim_actor");
    assert_eq!(project_counts(&rig), after);
}

#[cfg(not(feature = "stall-zero-a"))]
#[test]
fn real_iso_spawn_and_ask_bad_senders_leave_request_ids_free() {
    let rig = setup_project(false);
    let spawn = |from: &str, name: &str, id: &str| {
        agent_command(
            &rig,
            &[
                "spawn",
                "--name",
                name,
                "--runtime",
                "test.stub",
                "--model",
                MODEL,
                "--from",
                from,
                "--request-id",
                id,
                "--task-title",
                "工作",
                "--task-text",
                "檢查 報告",
            ],
        )
    };
    let first = spawn("w2", "first", "first");
    let task = first["taskId"].as_str().expect("assigned task");
    let ask = |from: &str, id: &str| {
        agent_command(
            &rig,
            &[
                "ask",
                "--agent",
                "first",
                "--from",
                from,
                "--task",
                task,
                "--request-id",
                id,
            ],
        )
    };
    let queued = ask("w2", "before-retirement");
    assert!(queued["runId"].is_string(), "{queued}");
    let retired = agent_command(&rig, &["retire", "w2"]);
    assert_eq!(retired["status"], "RETIRED", "{retired}");
    let before = project_counts(&rig);
    assert_eq!(spawn("w2", "first", "first")["runId"], first["runId"]);
    assert_eq!(ask("w2", "before-retirement")["runId"], queued["runId"]);
    assert_eq!(
        spawn("w2", "接手", "spawn-retry")["reason"],
        "ask_sender_unresolved"
    );
    for sender in ["w2", "missing"] {
        assert_eq!(ask(sender, "retry")["reason"], "ask_sender_unresolved");
    }
    assert_eq!(project_counts(&rig), before);
    let made = spawn("lead", "接手", "spawn-retry");
    assert!(made["runId"].is_string(), "{made}");
    let asked = ask("lead", "retry");
    assert!(asked["runId"].is_string(), "{asked}");
    assert_eq!(spawn("lead", "接手", "spawn-retry")["runId"], made["runId"]);
    assert_eq!(ask("lead", "retry")["runId"], asked["runId"]);
    let [agents, claims, tasks, runs, messages] = before;
    assert_eq!(
        project_counts(&rig),
        [agents + 1, claims + 1, tasks + 1, runs + 2, messages + 2]
    );
}

/// Story (a): the worker hears the leader's words before its report
/// counts, and the review judges the report against the added words,
/// which ride with the task's text.
#[test]
fn real_iso_leadwords_story_a_worker_words_stay_with_the_worker() {
    let _load = StressLoad::start();
    let rig = setup();
    let task = rig.create_task("story-a");
    let worker_words = "workerword-alpha: this task is yours again, check your worktree and report";
    rig.ask(&rig.worker, &task);
    assert_eq!(rig.task_state(&task), "ASSIGNED");
    let worker_word = rig.send_word(&rig.worker, &task, worker_words);
    // A real leader word to the worker: the worker must hear both
    // before its report counts, and the review judges them below.
    let omega = rig.send_word(
        &rig.worker,
        &task,
        "workerword-omega: the leader's own line to the worker",
    );
    rig.wait_replies(&task, 1, "worker turn");
    // The stand-in takes no steer: the next turn carries both words.
    rig.ask(&rig.worker, &task);
    rig.wait_delivery(&worker_word, "ACKNOWLEDGED");
    rig.wait_delivery(&omega, "ACKNOWLEDGED");

    // The assignment takes the stored brief, and the worker's own word
    // stays with the worker. The stored assignment is never framed.
    let worker_request = rig
        .messages()
        .into_iter()
        .find(|row| {
            row.get("task_id").and_then(|v| v.as_str()) == Some(task.as_str())
                && row.get("to").and_then(|v| v.as_str()) == Some(rig.worker.as_str())
                && row.get("type").and_then(|v| v.as_str()) == Some("TASK_ASSIGN")
        })
        .expect("worker assignment");
    assert!(
        !message_text(&worker_request).contains("The leader's words"),
        "the stored assignment is never framed"
    );
    assert!(
        rig.shown_request(&worker_word).contains("workerword-alpha"),
        "the leader's message carries the words for this worker"
    );

    rig.report(&task, "w1", &rig.worker);
    assert_eq!(rig.task_state(&task), "REPORTED");
    rig.wait_quiet();
    rig.write_verdict("PASS", "good");
    let review_note = "reviewnote-beta: judge the work, not the worker";
    let assigned = rig.review_assign(&task, review_note);
    let request_id = assigned
        .get("review_request")
        .and_then(|request| request.get("message_id"))
        .and_then(|id| id.as_str())
        .expect("review request id")
        .to_owned();
    rig.wait_delivery(&request_id, "ACKNOWLEDGED");
    rig.wait_quiet();
    let review_request = rig.message(&request_id);
    assert!(
        !message_text(&review_request).contains("The leader's words"),
        "the stored review request is never framed"
    );
    let review_text = rig.shown_request(
        review_request
            .get("id")
            .and_then(|v| v.as_str())
            .expect("request row id"),
    );
    assert!(
        review_text.contains("reviewnote-beta"),
        "review request carries its note: {review_text}"
    );
    assert!(
        review_text.contains("workerword-alpha"),
        "review request carries the added words: {review_text}"
    );
    assert!(
        review_text.contains("workerword-omega"),
        "review request carries the leader's worker words: {review_text}"
    );
    rig.wait_pass(&task);
}

/// A task handed to another seat: unanswered words ride once, marked as
/// said to the seat before; two waiting words arrive exactly once.
#[test]
fn real_iso_leadwords_handover_and_waiting_words() {
    let rig = setup();
    let task = rig.create_task("handover");

    // Freeze the runner: the old seat must be idle for the hand-over, and
    // the carried word must still be unanswered when it happens. An ask
    // never assigns, so the old seat takes the task by hand-over first.
    rig.stop_runner();
    rig.hand_over(&task, &rig.worker);
    rig.ask(&rig.worker, &task);
    let carried = rig.send_word(&rig.worker, &task, "carryme-gamma: remember the blue door");
    assert_eq!(rig.delivery(&carried), "QUEUED");
    assert_eq!(
        rig.message(&carried)
            .get("forWorkOf")
            .and_then(|v| v.as_str()),
        Some(task.as_str()),
        "leader word to current holder is stamped forWorkOf"
    );
    // An ask never moves a task; the seat takes it by hand-over, and
    // the first request after that carries the old seat's words.
    rig.hand_over(&task, &rig.worker2);
    let shown = rig.task_show(&task);
    assert_eq!(
        shown.get("assignee").and_then(|v| v.as_str()),
        Some(rig.worker2.as_str()),
        "task moved seats"
    );
    assert!(
        shown
            .get("heldBy")
            .and_then(|v| v.as_array())
            .is_some_and(|v| v
                .iter()
                .any(|item| item.as_str() == Some(rig.worker.as_str()))),
        "heldBy records previous holder: {shown}"
    );
    assert!(
        shown
            .get("handovers")
            .and_then(|v| v.as_array())
            .is_some_and(|v| !v.is_empty()),
        "handover recorded"
    );
    rig.ask(&rig.worker2, &task);
    // The old seat's word rides the hand-over assignment to the new
    // seat, marked — in the shown request, never in the stored text.
    let new_request = rig
        .messages()
        .into_iter()
        .find(|row| {
            row.get("task_id").and_then(|v| v.as_str()) == Some(task.as_str())
                && row.get("to").and_then(|v| v.as_str()) == Some(rig.worker2.as_str())
                && row.get("type").and_then(|v| v.as_str()) == Some("TASK_ASSIGN")
        })
        .expect("new seat assignment");
    assert!(
        !message_text(&new_request).contains("seat before you"),
        "the stored assignment is never framed"
    );
    let new_id = new_request
        .get("id")
        .and_then(|v| v.as_str())
        .expect("request row id")
        .to_owned();
    let new_text = rig.shown_request(&new_id);
    assert!(
        new_text.contains("carryme-gamma"),
        "carried word rides: {new_text}"
    );
    assert!(
        new_text.contains("seat before you"),
        "carried word is marked: {new_text}"
    );

    // Thaw: the new seat answers the carried word.
    let base = rig.base();
    let mut args: Vec<&str> = vec!["runner", "start", "--interval", "0.1", "--daemon"];
    let refs: Vec<&str> = base.iter().map(String::as_str).collect();
    args.extend(refs);
    rig.run_ok(&args);
    rig.wait_replies(&task, 1, "new seat turn");
    // Both seats' turns run, but the hand-over bumped the task epoch,
    // so the old seat's stale turn takes no new sentences: the original
    // word waits on, never taken. It is heard through the carry above;
    // re-driving or withdrawing it on hand-over is the hand-over's own
    // design (SHARED in the report), not this goal's.
    rig.wait_quiet();
    assert_eq!(rig.worker_replies(&task).len(), 2, "both seats' turns ran");
    assert_eq!(
        rig.delivery(&carried),
        "QUEUED",
        "orphaned original waits on"
    );
    rig.wait_delivery(&new_id, "ACKNOWLEDGED");

    // Two waiting words while the new seat is idle.
    let wait_a = rig.send_word(&rig.worker2, &task, "waiting-delta: first");
    let wait_b = rig.send_word(&rig.worker2, &task, "waiting-epsilon: second");
    rig.ask(&rig.worker2, &task);
    let second_request = rig
        .messages()
        .into_iter()
        .find(|row| {
            row.get("task_id").and_then(|v| v.as_str()) == Some(task.as_str())
                && row.get("to").and_then(|v| v.as_str()) == Some(rig.worker2.as_str())
                && row.get("type").and_then(|v| v.as_str()) == Some("TASK_ASSIGN")
                && row.get("id").and_then(|v| v.as_str()) != Some(new_id.as_str())
        })
        .expect("second seat assignment");
    let second_id = second_request
        .get("id")
        .and_then(|v| v.as_str())
        .expect("second request row id")
        .to_owned();
    assert!(
        !rig.shown_request(&second_id).contains("carryme-gamma"),
        "w2 hears carried word once, never twice"
    );
    rig.wait_delivery(&wait_a, "ACKNOWLEDGED");
    rig.wait_delivery(&wait_b, "ACKNOWLEDGED");
    // Exactly once: consumed words ack; a word sent into a failed turn
    // comes back marked, so an unmarked ack went in once.
    for id in [&wait_a, &wait_b] {
        assert!(
            !message_text(&rig.message(id)).starts_with("This sentence was already sent"),
            "waiting word {id} delivered exactly once"
        );
    }
}

/// A word said while the seat works: the stand-in cannot take a steer
/// into its running turn, so the word waits and rides the next turn.
#[test]
fn real_iso_leadwords_word_while_working() {
    let rig = setup();
    let task = rig.create_task("midwork");
    let gate = rig.root.join("midwork-gate");
    std::fs::create_dir(&gate).unwrap();
    std::fs::write(
        &rig.reply_script,
        serde_json::json!({"text": "slow reply", "exit_code": 0, "gate_dir": gate}).to_string(),
    )
    .unwrap();
    rig.ask(&rig.worker, &task);
    assert!(
        wait_until(Duration::from_secs(60), || gate.join("entered").exists()),
        "the stand-in did not enter its turn"
    );
    let mid = rig.send_word(&rig.worker, &task, "midwork-zeta: while you work");
    std::fs::write(gate.join("release"), b"release").unwrap();
    rig.wait_replies(&task, 1, "slow turn");
    // Not taken into the running turn ...
    assert_eq!(
        rig.message(&mid)
            .get("steer_not_taken")
            .and_then(|v| v.as_bool()),
        Some(true),
        "mid-work word is marked not taken"
    );
    // ... but heard by the next one.
    rig.write_script("stand-in reply", 0);
    rig.ask(&rig.worker, &task);
    rig.wait_delivery(&mid, "ACKNOWLEDGED");
}

/// Story (b): three rework rounds go through; the fourth FAIL spends
/// the budget, and then the review cannot be assigned any more; `task
/// show` and the refusal name the same next step, and it works: the
/// leader's `task return` opens exactly one more round.
#[test]
fn real_iso_leadwords_story_b_round_limit_has_a_way_on() {
    let rig = setup();
    let task = rig.create_task("story-b");
    let data_arg = rig.data.display().to_string();

    // One ask; every further worker turn is the rework the FAIL itself
    // routes (a new ask would reset the round count to zero). The
    // reviewer's own turns give the verdicts, each reading the script
    // the test set for its round. Three rounds go through; the fourth
    // FAIL spends the budget: no rework is routed, the task stays
    // REPORTED, the loop needs the owner. Sync is by verdicts and a
    // quiet runner, never by counting worker replies: turns that end
    // without a registrable report are asked once more, and those
    // answers would desync a counter.
    rig.ask(&rig.worker, &task);
    for round in 1..=4u32 {
        rig.wait_quiet();
        // Whoever holds the task now (round 3 swaps in a fresh worker).
        let (seat, agent) = rig.current_worker(&task);
        rig.commit_repair(&seat, round);
        rig.report(&task, &seat, &agent);
        rig.wait_quiet();
        rig.write_verdict("FAIL", &format!("bad-{round}"));
        rig.review_assign(&task, &format!("look {round}"));
        rig.wait_fail_round(&task, round);
    }
    rig.wait_quiet();
    assert_eq!(rig.task_state(&task), "REPORTED");
    // A seat that is not the leader cannot open the round: the refusal
    // names the way on.
    let worker_actor = format!("agent:{}", rig.worker);
    let reviewer = rig.reviewer.clone();
    let out = rig.run_ledger(&[
        "review",
        "assign",
        &task,
        "--reviewer",
        &reviewer,
        "--project",
        &rig.proj,
        "--actor",
        &worker_actor,
        "--data-dir",
        &data_arg,
    ]);
    assert!(!out.status.success(), "assign refuses at the limit");
    let refusal = format!(
        "{}\n{}",
        stdout_text(&out),
        String::from_utf8_lossy(&out.stderr)
    );
    let step = refusal
        .split('`')
        .find(|part| part.starts_with("wefton task return "))
        .unwrap_or_else(|| panic!("refusal names the return step, got: {refusal}"))
        .to_owned();

    // The text form of `task show` names the SAME next step on stdout.
    let show_text = {
        let base = rig.base();
        let mut args: Vec<&str> = vec!["task", "show", &task];
        let refs: Vec<&str> = base.iter().map(String::as_str).collect();
        args.extend(refs);
        let out = rig.run_ok(&args);
        format!(
            "{}\n{}",
            stdout_text(&out),
            String::from_utf8_lossy(&out.stderr)
        )
    };
    assert!(
        show_text.contains(&step),
        "show names the same step: {show_text}"
    );

    // The owner notice names the SAME next step.
    let notice = rig
        .messages()
        .into_iter()
        .find(|row| {
            row.get("task_id").and_then(|v| v.as_str()) == Some(task.as_str())
                && row
                    .get("kind")
                    .or_else(|| row.get("body").and_then(|b| b.get("kind")))
                    .and_then(|v| v.as_str())
                    == Some("rework_limit")
        })
        .expect("rework limit notice");
    assert!(
        message_text(&notice).contains(&step),
        "notice names the same step: {}",
        message_text(&notice)
    );

    // The printed step works: one more round, by the leader. The count
    // goes on (4 of 3) and the state changes with it.
    let mut step_args: Vec<&str> = step.split_whitespace().skip(1).collect();
    step_args.extend(["--data-dir", &data_arg]);
    let out = rig.run_ledger_ok(&step_args);
    let returned = format!(
        "{}\n{}",
        stdout_text(&out),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        returned.contains("opened round 4 of 3 by the leader"),
        "the count goes on, by the leader: {returned}"
    );
    assert_eq!(rig.task_state(&task), "IN_PROGRESS");

    // And the round is real: the return dispatches rework, so the extra
    // turn comes on its own; repair, report, assign, pass.
    rig.wait_quiet();
    let (seat, agent) = rig.current_worker(&task);
    rig.commit_repair(&seat, 5);
    rig.report(&task, &seat, &agent);
    rig.wait_quiet();
    rig.write_verdict("PASS", "good");
    rig.review_assign(&task, "final look");
    rig.wait_pass(&task);
}

/// Drop in every state, with a runner restart in between: nothing merges,
/// the commit is kept and named, live work ends, dependents are told.
#[test]
fn real_iso_leadwords_drop_in_every_state_with_runner_restart() {
    let _load = StressLoad::start();
    let rig = setup();
    let t_ready = rig.create_task("drop-ready");
    let t_assigned = rig.create_task("drop-assigned");
    rig.ask(&rig.worker, &t_assigned);
    rig.wait_replies(&t_assigned, 1, "assigned turn");
    let t_reported = rig.create_task("drop-reported");
    rig.ask(&rig.worker, &t_reported);
    rig.wait_replies(&t_reported, 1, "reported turn");
    rig.commit_repair("w1", 1);
    rig.report(&t_reported, "w1", &rig.worker);
    let reported_tip = rig.worktree_tip("w1");
    // A dependent that waits for the reported one.
    let brief = rig.root.join("brief-dep.txt");
    std::fs::write(&brief, "goal: dep\nacceptance: done\nconstraints: none\n").unwrap();
    let base = rig.base();
    let brief_arg = brief.display().to_string();
    let mut args: Vec<&str> = vec![
        "task",
        "create",
        "--brief-file",
        &brief_arg,
        "--depends-on",
        &t_reported,
    ];
    let refs: Vec<&str> = base.iter().map(String::as_str).collect();
    args.extend(refs);
    let text = stdout_text(&rig.run_ok(&args));
    let t_dependent = text
        .split_whitespace()
        .find(|word| word.starts_with("task_"))
        .expect("dependent id")
        .to_owned();

    // Freeze the runner so the words below stay queued, then drop.
    rig.stop_runner();
    let queued_word = rig.send_word(&rig.worker, &t_assigned, "word-theta: queued at drop");
    assert_eq!(rig.delivery(&queued_word), "QUEUED");
    for task in [&t_ready, &t_assigned, &t_reported] {
        let out = rig.run_ok(&[
            "task",
            "close",
            task,
            "--drop",
            "--reason",
            "no longer wanted",
            "--project",
            &rig.proj,
            "--actor",
            LEADER_ACTOR,
            "--data-dir",
            &rig.data.display().to_string(),
        ]);
        let text = stdout_text(&out);
        assert!(text.contains("CANCELLED"), "drop says so: {text}");
        assert!(text.contains("commit="), "drop names the commit: {text}");
        assert_eq!(rig.task_state(task), "CANCELLED");
    }
    // Its commit is kept and named.
    let shown = rig.task_show(&t_reported);
    assert_eq!(
        shown.get("droppedCommit").and_then(|v| v.as_str()),
        Some(reported_tip.as_str()),
        "dropped commit kept"
    );
    assert_eq!(
        shown.get("dropReason").and_then(|v| v.as_str()),
        Some("no longer wanted"),
    );
    // Live work of it ends.
    assert_eq!(rig.delivery(&queued_word), "WITHDRAWN");
    assert_eq!(
        rig.message(&queued_word)
            .get("withdrawnReason")
            .and_then(|v| v.as_str()),
        Some("task_dropped"),
    );
    // The leader sees the decision while the dependent is still pending.
    assert_eq!(rig.task_state(&t_dependent), "PENDING");
    let data = rig.data.display().to_string();
    let status = stdout_text(&rig.run_ok(&["status", "--json", "--data-dir", &data]));
    assert!(
        status.contains(&format!(
            "waive-dependency {t_dependent} --depends-on {t_reported}"
        )),
        "{status}"
    );

    // The runner restarts and work goes on.
    let base = rig.base();
    let mut args: Vec<&str> = vec!["runner", "start", "--interval", "0.1", "--daemon"];
    let refs: Vec<&str> = base.iter().map(String::as_str).collect();
    args.extend(refs);
    rig.run_ok(&args);
    let survivor = rig.create_task("survivor");
    rig.ask(&rig.worker, &survivor);
    rig.wait_replies(&survivor, 1, "turn after restart");
    rig.report(&survivor, "w1", &rig.worker);
    assert_eq!(rig.task_state(&survivor), "REPORTED");
}

fn interrupt_paused_runner(rig: &Rig) {
    let base = rig.base();
    let mut runner = wefton_testkit::wefton_command_from(wefton_bin());
    runner
        .args(["runner", "start", "--daemon", "--no-restart", "--paused"])
        .args(&base)
        .env("HOME", &rig.home)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    wefton_testkit::test_lang::pin_child_lang(&mut runner);
    let mut child = runner.spawn().unwrap();
    let pid = child.id();
    assert!(pid > 1);
    let mut status = vec!["runner", "status", "--json"];
    status.extend(base.iter().map(String::as_str));
    let owned = wait_until(Duration::from_secs(20), || {
        let output = rig.run(&status);
        output.status.success()
            && serde_json::from_slice::<serde_json::Value>(&output.stdout)
                .is_ok_and(|value| value["daemon"]["pid"] == pid)
    });
    if child.try_wait().unwrap().is_none() {
        child.kill().unwrap();
    }
    assert!(wait_until(Duration::from_secs(5), || child
        .try_wait()
        .unwrap()
        .is_some()));
    assert!(owned, "the test's runner never acquired its lock");
}

#[test]
fn real_iso_dependson_ten_tasks_start_once_at_main_after_promotion() {
    use wefton_state_ports::store::StorePort;
    let rig = setup_project(false);
    let repo = rig.root.join("proj");
    let main_branch = git(&["symbolic-ref", "--short", "HEAD"], &repo);
    let old_main = git(&["rev-parse", &main_branch], &repo);
    let mut tasks = Vec::new();
    let base = rig.base();
    let base_args: Vec<&str> = base.iter().map(String::as_str).collect();
    let round = || {
        let mut args = vec!["runner", "run", "--once"];
        args.extend(&base_args);
        rig.run(&args)
    };
    let once = || {
        let output = round();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
    };
    let assignment_turns = |task: &str| {
        let requests = rig
            .messages()
            .into_iter()
            .filter(|row| row["task_id"] == task && row["type"] == "TASK_ASSIGN")
            .map(|row| row["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        let store = rig.project_store();
        store.list("settled-replies", &|row| {
            matches!(row.fields.get("message_id"), Some(wefton_foundation::core_error::JsonValue::String(id)) if requests.contains(id))
        }).unwrap().len()
    };
    let mut main = old_main.clone();
    let prepare = |task: &str, worker: &str, seat: &str, file: &str| {
        let copy = rig.data.join("worktrees").join(&rig.proj).join(seat);
        std::fs::write(copy.join(file), format!("worker changed {file}")).unwrap();
        git(&["add", file], &copy);
        git(
            &[
                "-c",
                "user.name=fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                file,
            ],
            &copy,
        );
        rig.report(task, seat, worker);
        rig.write_verdict("PASS", "read the work");
        rig.review_assign(task, "chain report");
        once();
    };
    let promote = |task: &str, main: &str| {
        let mut args = vec![
            "review",
            "promote",
            "--task",
            task,
            "--expect-main",
            main,
            "--no-check-reason",
            "The stand-in project has no integration check command",
        ];
        args.extend(&base_args);
        rig.run_ok(&args);
        git(&["rev-parse", &main_branch], &repo)
    };
    let independent = rig.create_task("independent promotion");
    rig.ask(&rig.worker2, &independent);
    for index in 0..10 {
        let id = rig.create_dependent(&format!("chain {index}"), tasks.last().map(String::as_str));
        let worker = if index % 2 == 0 {
            &rig.worker
        } else {
            &rig.worker2
        };
        rig.ask(worker, &id);
        tasks.push(id);
    }
    assert!(rig.task_show(&tasks[1])["assignedBase"].is_null());
    once();
    rig.wait_replies(&independent, 1, &independent);
    rig.wait_replies(&tasks[0], 1, &tasks[0]);
    prepare(&independent, &rig.worker2, "w2", "independent.txt");
    for (index, task) in tasks.iter().enumerate() {
        let (worker, seat) = if index % 2 == 0 {
            (&rig.worker, "w1")
        } else {
            (&rig.worker2, "w2")
        };
        rig.write_script("step completed", 0);
        if index == 1 {
            std::thread::scope(|scope| {
                let other = scope.spawn(round);
                let outputs = [round(), other.join().unwrap()];
                assert!(outputs.iter().any(|output| output.status.success()));
                for output in outputs.iter().filter(|output| !output.status.success()) {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    assert!(stderr.contains("runner_already_running"), "{stderr}");
                }
            });
        } else {
            once();
        }
        rig.wait_replies(task, 1, task);
        assert_eq!(
            assignment_turns(task),
            1,
            "chain item {index}: {}",
            rig.diagnose_queue(task)
        );
        if index > 0 {
            assert_eq!(rig.worktree_tip(seat), main);
            assert_eq!(rig.task_show(task)["assignedBase"], main);
        }
        if let Some(next) = tasks.get(index + 1) {
            assert!(rig.worker_replies(next).is_empty());
        }
        if index == 9 {
            break;
        }
        prepare(task, worker, seat, &format!("part-{index}.txt"));
        let promoted = promote(task, &main);
        assert_ne!(promoted, main);
        main = promoted;
        assert_eq!(rig.task_state(task), "REPORTED");
        if index == 0 {
            git(&["reset", "--hard", &old_main], &repo);
            once();
            assert!(
                rig.worker_replies(&tasks[1]).is_empty(),
                "a receipt alone cannot release work"
            );
            git(&["merge", "--ff-only", &main], &repo);
            let second = promote(&independent, &main);
            assert_ne!(second, main);
            main = second;
            assert_ne!(rig.worktree_tip("w2"), main);
        }
        if index == 1 {
            let parent = rig.data.join("worktrees").join(&rig.proj);
            let fresh = parent.join(".new-w1");
            let old = parent.join(".replaced-w1");
            let seat = parent.join("w1");
            let earlier = rig.worktree_tip("w1");
            let branch = git(&["symbolic-ref", "--short", "HEAD"], &seat);
            git(
                &[
                    "clone",
                    "--no-local",
                    "-b",
                    &main_branch,
                    repo.to_str().unwrap(),
                    fresh.to_str().unwrap(),
                ],
                &parent,
            );
            git(&["branch", "-m", &branch], &fresh);
            // Leave the two folders where stand leaves them after its first rename.
            std::fs::rename(seat, &old).unwrap();
            interrupt_paused_runner(&rig);
            assert!(rig.worker_replies(&tasks[2]).is_empty());
            once();
            assert_eq!(git(&["rev-parse", "HEAD"], &old), earlier);
        }
    }
    once();
    assert!(tasks.iter().all(|id| assignment_turns(id) == 1));
}
